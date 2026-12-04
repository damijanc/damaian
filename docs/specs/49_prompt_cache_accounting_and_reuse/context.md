# Prompt Cache Accounting and Reuse — Context

Background for [`proposal.md`](proposal.md): why this work exists, what the code
looks like today, and what planning against the code found that the original
flat spec did not know. The proposal is the decision; this is the ground it
stands on.

## 1. Motivation

**This is not a future problem. The cost figures Damaian reports today are
already wrong for any configured provider that caches automatically and reports
the split.**

`Config::estimated_cost` (`config.rs:909`) applies one rate to every input
token:

```rust
let input_rate = provider.price_per_million_input_tokens?;
let output_rate = provider.price_per_million_output_tokens?;
Some(
    (usage.input_tokens as f64 / 1_000_000.0) * input_rate
        + (usage.output_tokens as f64 / 1_000_000.0) * output_rate,
)
```

A cache hit is commonly billed at a fraction of an uncached input token — around
a tenth — and the providers that do it report the split in the usage object. So
the figure [#19](../19_token_and_cost_accounting/proposal.md) worked to make
honest is measured on one axis and assumed on another, and the overstatement
grows with the conversation, because the cached prefix is the part that grows.

The second half is the opportunity. An agentic turn re-sends a growing prefix on
every round of the tool loop, and that prefix is the largest, most repetitive
part of the request. Nothing in the pipeline is designed to keep it stable, so
any hit today is an accident.

## 2. Current state, verified against the code

Everything the flat spec's §2 claimed was checked and holds:

- **`TokenUsage` has three fields** — `input_tokens`, `output_tokens`, `source`
  (`model.rs:198`) — and no notion of a cached subset. `UsageSource` is
  `Measured` / `Estimated` (`model.rs:172`).
- **`extract_usage(raw) -> Option<(u64, u64, Option<f64>)>`** (`model.rs:1407`)
  pulls prompt tokens, completion tokens and cost. Nothing parses a cache field.
- **`ModelProviderConfig` carries two rates**, both `Option<f64>`, and
  `estimated_cost` returns `None` unless both are set.
- **No built-in price table**, deliberately (#19 §4). This spec adds none.
- **The usage probe is the precedent for capability detection**: observed once,
  recorded per provider, never inferred from the provider's name.
- **`TaskUsage`** (`session.rs:283`) aggregates per task and is read through the
  single `SessionStore::read_task_usage` (`session.rs:812`) that the shell, the
  turn result and the eval harness all share. #19's rule is that no second count
  may exist, and this spec inherits it.

## 3. What planning found

### 3.1 Requirement 5 is already satisfied, and its test is a guard rather than a fix

`system_prompt()` (`chat.rs:2846`) returns a static string: no timestamp, no
session id, no run id, no round counter. It is `messages[0]`
(`chat.rs:698`), so §5.3's section 1 is already exactly where the design wants
it and already stable.

The test the flat spec asks for — two requests assembled a measurable interval
apart, identical prefixes — therefore passes the day it is written. That is not
a reason to skip it. It is the cheapest possible guard on a property that is
easy to destroy accidentally and silent when destroyed, and writing it now costs
one test.

### 3.2 The prefix is one string, and its internal order is the reverse of §5.3's

`build_model_prompt` (`chat.rs:2851`) concatenates, in this order:

1. `Recent conversation:` — the last eight messages, each truncated to 2,000
   characters
2. `User request:` — the current prompt
3. `Repository context:` — the assembled items

The stable part is last and the most volatile part is first, so the cacheable
prefix ends at the end of the system prompt. Everything the feature exists to
cache sits behind two volatile sections.

**This was already recorded by [#55](../55_conversation_compaction/proposal.md) §2**,
which found it while surveying the same function and explicitly assigned
resolving it to this spec or [#26](../26_context_assembly/proposal.md). Two specs
arriving at it independently is worth noting: it is a real property of the code,
not an artifact of one reading.

§5.3 of the flat spec assumes the sections are separately orderable. They are
concatenated into a single `ModelMessage::user`, so "reorder the sections" is an
edit to one string builder — small in itself, and not the hard part.

### 3.3 The eight-message window is the hard part, and no spec owns it yet

```rust
let recent_messages = prior_messages.iter().rev().take(8).collect::<Vec<_>>()
    .into_iter().rev().collect::<Vec<_>>();
```

This is a **sliding window**. Past the eighth message, every new turn drops the
oldest one, so the conversation section changes *at its first byte* on every
turn. Reordering the sections does not fix that: it moves the instability
later in the prefix, which helps only if the sections ahead of it are large
enough to be worth caching on their own.

#55 knows this window as silent context loss and proposes replacing it with
compaction. Nobody has written down that it is also what makes prefix reuse
impossible past eight messages. Both specs want the same code changed, for
reasons that do not conflict, and neither can be done well without deciding what
replaces the window.

**Consequence for this spec:** requirement 4 is not the "obligation, not a
redesign" the flat spec calls it. Ordering is one edit; a stable conversation
section is a design decision that belongs with #55 or #26.

> **Superseded on 2026-12-04.** §3.2 and §3.3 describe the code as it was when
> this spec was planned. #26 reversed the order and #55 replaced the window;
> §3.5 checks the reuse slice against the code as it is now.

### 3.4 Measuring first is cheap and currently nobody knows the number

§7 asks for the hit rate over a representative multi-round task, and no such
measurement exists. The accounting half produces it. Building the reuse half
first would mean changing assembly with no before-number to compare against —
the mistake [#47](../47_agent_working_capability/proposal.md) §7.2 was written
to avoid repeating.

### 3.5 The reuse slice reassessed (2026-12-04)

Both things §5.8 was blocked on have shipped, so the reuse slice was planned
again against today's code. The finding is that there is no reordering left to
do, and what the cache still misses is small and owned by other specs.

**The order is already §5.7's.** A request is `[system, user seed, rounds…]`,
with the tool definitions in their own field ahead of the messages.

1. The system prompt (`chat/prompt.rs`, `system_prompt_for_session`) is built
   from the mode, the question route and the shell, with no clock, id or
   counter in it. Task 8's guard still holds.
2. The tool definitions are fixed for a turn, with two exceptions listed below.
3. The user seed is rendered by `build_model_prompt_with_conversation`
   (`chat/prompt.rs`) as `Repository context:` → `Recent conversation:`
   (#55's summary, then the windowed messages) → `User request:` → an optional
   `command_result`. This is #26 §5.10's stable-to-volatile order, built on
   2026-10-25. It is the order §5.7 asks for, and requirement 4's first
   acceptance criterion already holds.
4. #55 replaced the eight-message window with a token budget
   (`compaction::window_slice`) and an append-only summary, and compacts only
   at a turn boundary, never between rounds (#55 §5.5).

**What changes, and where.**

- **Between rounds of one turn**, nothing ahead of the newest round changes in
  the ordinary case. The seed is built once per turn and the rounds are
  appended, so each request repeats the previous one as its prefix. This is
  where almost all of a long turn's input tokens are, and it is already
  cacheable without any change.
- **Between turns**, the seed is rebuilt. The shared prefix runs through the
  system prompt, the tools and the repository-context items that come out the
  same. It stops at the first item that differs, and retrieval depends on the
  new request, so an item usually does. A different order could not lengthen
  it much: the only candidate is putting the conversation ahead of repository
  context, which reverses #26's decision and gains, at most, one first call per
  turn. A provider's cache may also have expired while the user was writing.
- **Within a turn, the prefix breaks in four places**, none of them in
  `build_model_prompt`:
  - *The notes block.* With `agent_max_turn_notes_chars` on (8,000 by default),
    `bounded_messages` puts #65's notes right after the seed, ahead of every
    round. A round that changes the notes changes the next request from that
    point on. This is #65's design.
  - *Window-share compaction.* Past `conversation_window_share`, #103 Task 4
    turns old results into manifests, which rewrites the middle of the
    request. This is #103's design, and it runs only on requests that would
    otherwise not fit.
  - *The count cut, §5.9.* `bounded_messages` cuts by message count only when
    the model's context window is unknown. `build_turn_request`
    (`chat/turn_request.rs`) passes `usize::MAX` whenever a window is
    configured or built in, which has been the case since spec 33 Task 1's
    2026-11-10 change. So §5.9 now concerns only a model whose window is
    unknown.
  - *The tool list.* The forced-final call sends no tools
    (`chat/agentic_turn.rs`, `force_final`), and naming a deferred MCP tool
    adds one mid-turn (`chat/tool_offer.rs`, `offer_named_mcp_tools`). Because
    tools come before the messages, either one costs a miss on one request.

**What the accounting slice measured.** No eval number applies: the
deterministic tier runs `MockModelAdapter`, so `cache_hit_rate` is
`notApplicable (no-cache-report)` (#26's 2026-10-25 acceptance run against `evals/baseline.json`). Live figures from
the owner's own use, read off this slice's per-task line, are recorded in
other specs:

| Where recorded | Turn | Measured |
|---|---|---|
| [#103](../103_bounded_worker_continuation.md), 2026-11-11 entry | An ordinary Code turn on this repository, 40 calls | 2.9M input tokens, **97% cached** |
| [#68](../68_ui_chrome_and_command_activity/proposal.md) §1 | One turn, 11 calls | 817,439 tokens, **91% cached** |
| [#19](../19_token_and_cost_accounting/proposal.md), OpenRouter, 2026-10-25 | DeepSeek, a turn's second call | 3,264–7,168 of about 7,265 input tokens cached |
| [#59](../59_exploration_round_allowance/context.md) §1, before #26 | 9 calls, 67k → 141k input | The last call's hit fell to 256 tokens |

The #59 figure is the one data point from before #26 and #55. It was taken with
the old order and the old eight-message cut, and nothing in the record says
which of them caused it. The two later figures were taken after both shipped.

**What the headroom is.** At 91–97% cached, 3–9% of a long turn's input is
uncached. That remainder includes the first call of each turn, plus the four
in-turn breaks above. A reordering of the seed could only reach the first call,
so it could save at most part of that remainder. At the cache-hit price, which
is 1/10 to 1/50 of the miss price (§1, #19), that is a few percent of the
turn's input cost, possibly less. The cost of finding out is a live A/B on a
provider that caches automatically, and the slice's second acceptance criterion
asks for exactly that. It would measure a change that has already been built.

**Conclusion.** Requirement 4 is met by #26's order and #55's window. The rest
of the reuse question sits in #65 (where the notes go), #103 (when to compact)
and #33/#47 (the tool list on the final and discovery calls). Each of those
specs owns its own trade-off between memory and cache, and §5.9 already showed
that the cache does not win that trade on its own. On this evidence the owner
closed the spec as Done on 2026-12-04, with requirement 4 withdrawn rather than
planned as a slice; see [`proposal.md`](proposal.md) §5.8.

## 4. What this does not touch

- **Response caching.** Answering a question with a previous answer is a
  different feature with a different risk, and this spec does not open it.
- **A built-in cache price table.** #19 §4's reasoning is unchanged: rates move,
  and a stale table reports confident wrong numbers.
- **The estimate for providers that report no usage at all.** They stay exactly
  as #19 left them.
- **Context assembly's packing rules.** #26 owns them. This spec asks assembly
  for determinism and asserts it; it does not redesign it.
- **The eight-message window itself.** Named here as the blocker it was, and
  replaced by #55 on 2026-10-26.
