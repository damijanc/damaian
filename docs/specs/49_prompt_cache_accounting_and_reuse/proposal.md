# Feature Spec: Prompt Cache Accounting and Reuse

Status: Done 2026-12-04. Split into a folder and planned on 2026-09-18. The
accounting slice (requirements 1, 2, 3, 6 and 8, plus requirement 5's guard)
was finished on 2026-09-23; see [`tasks.md`](tasks.md) for the ten tasks and
their tests. Requirement 4 (the reuse slice) was reassessed on 2026-12-04 and
**withdrawn**. #26 had already built the order it asks for, #55 had replaced
the window it was blocked on, and live use measures 91–97% of a long turn's
input as cached. §5.9 is withdrawn with it. The owner closed the spec on that
evidence (§5.8).
Order: 49 of 56
Plan: `docs/PLAN/01_phase_1_trust_and_recovery.md`, Phase 1, Work Package 8
(Should). That directory is local-only and not committed, so the reference is a
name rather than a link; this spec is self-contained. It is the **last
unstarted Phase 1 work package**.
Depends on: [#19](../19_token_and_cost_accounting/proposal.md) (the `TokenUsage`
it extends) — built. Phase 1 WP3 (provider capability validation) was listed
here until 2026-12-04 and dropped at closure: the accounting slice shipped
without it, and requirement 4 was withdrawn (§5.8). Everything else named below
is a cross-reference, not a prerequisite.
Background and the corrections found while planning:
[`context.md`](context.md).
Related implementation specs:
[`19_token_and_cost_accounting/proposal.md`](../19_token_and_cost_accounting/proposal.md)
(owns `TokenUsage`, the measured/estimated distinction and `estimated_cost`;
this spec extends it additively and changes none of its rules),
[`18_local_evaluation_harness/proposal.md`](../18_local_evaluation_harness/proposal.md)
(gains one metric), [`26_context_assembly/proposal.md`](../26_context_assembly/proposal.md) (owns
the ordering this spec depends on),
[`55_conversation_compaction/proposal.md`](../55_conversation_compaction/proposal.md) (owns the
eight-message window §5.8 is blocked on, and recorded the ordering problem
first),
[`21_task_plan_progress_and_budget/proposal.md`](../21_task_plan_progress_and_budget/proposal.md)
(owns the per-turn ceiling the saved tokens are counted against), and
[`48_provider_limits_and_backpressure/proposal.md`](../48_provider_limits_and_backpressure/proposal.md)
(sibling work package reading the same response metadata).

## 1. Motivation

See [`context.md`](context.md) §1. In one line: `estimated_cost` bills every
input token at the uncached rate, so for a provider that caches automatically
and reports the split, the figures #19 made honest are already overstated, and
the overstatement grows with the conversation.

## 2. Current State

See [`context.md`](context.md) §2, where every claim is checked against the code
with file and line.

## 3. Requirements

Unchanged from the flat spec. What changed is which slice each lands in.

1. `TokenUsage` records how many of its input tokens the provider served from
   cache, distinguishing "the provider did not say" from "none were cached".
2. Cost accounts for cached tokens at their own rate where the user has
   configured one. Where cached tokens are reported and no cached rate is
   configured, the figure is computed at the full input rate and labelled an
   upper bound — never presented as exact.
3. Cache hit counts are **measured only**. There is no estimated cache hit; an
   estimate that invented one would be #19's cardinal error in a new place.
4. The stable part of a request — system prompt, tool definitions, repository
   context — is assembled in a deterministic order and placed ahead of the
   volatile part, so a cache has something to hit.
5. Nothing that changes every request may appear in the stable prefix. A clock
   value, a run id or a round counter in the system prompt makes every request a
   miss.
6. Cache support is detected per provider from what it reports, never assumed
   from its name, and recorded the way #19 records usage support.
7. Where a provider requires explicit cache breakpoints rather than caching
   automatically, the capability is declared and off by default, and adding it
   changes no behaviour for providers that cache automatically.
8. Per-task cache hit rate is visible to the user and emitted by the
   [#18](../18_local_evaluation_harness/proposal.md) harness as a metric.

## 4. Non-goals

- **Caching responses locally.** A local response cache answers a question with
  a previous answer — a different feature with a different risk (a stale answer
  about changed code), and this spec does not open it.
- **Guaranteeing cache hits.** Providers expire cached prefixes on their own
  schedule. This spec makes hits possible and measures them; no acceptance
  criterion asserts a hit rate.
- **A built-in cache price table.** #19 §4's reasoning is unchanged.
- **Restructuring context assembly.** #26 owns that.
- **Replacing the eight-message conversation window.** #55 owned that and
  replaced it on 2026-10-26; §5.8 records what that meant for requirement 4.
- **Cross-session or on-disk caching of prompts.** The cache lives at the
  provider.
- **Changing the estimate for providers that report no usage at all.**

## 5. Design

### 5.1 The two slices

**Slice 1 — accounting.** Requirements 1, 2, 3, 6 and 8, plus requirement 5's
guard test and requirement 7's dormant flag. Additive and self-contained: it
touches the parse boundary, the cost function, the per-task aggregation, the
surfaces that render a figure, and the harness. It changes no request and no
assembly, so it cannot regress a turn. It fixes a number that is wrong today,
and it produces the before-measurement §7 asks for.

**Slice 2 — reuse.** Requirement 4. Withdrawn on 2026-12-04: the ordering
was built by #26 and #55, and no further work was planned; see §5.8.

The slices are in this order because the reverse cannot be checked. Changing
assembly first would mean reordering a prefix with no measurement of what the
current order achieves — which is the mistake
[#47](../47_agent_working_capability/proposal.md) §7.2 records the cost of.

### 5.2 One field, and why it is an `Option`

```rust
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// How many of `input_tokens` the provider served from its prompt cache.
    /// A subset of `input_tokens`, never additional to it.
    ///
    /// `None` means the provider did not report a cache split — not that
    /// nothing was cached. `Some(0)` means it reported a split and none hit.
    /// Collapsing the two would turn silence into a measured zero, which is
    /// the error #19 exists to prevent.
    pub cached_input_tokens: Option<u64>,
    pub source: UsageSource,
}
```

`cached_input_tokens` is a **subset** of `input_tokens`. Providers differ —
some report a total prompt count alongside a hit count, others report hit and
miss counts that sum to the total — so `extract_usage` normalises to the subset
form at the parse boundary, where the invariant
`cached_input_tokens <= input_tokens` is asserted. A provider that violates it
is reporting something this spec does not understand, and the value is dropped
to `None` rather than recorded as a number whose meaning is unknown.

`TokenUsage::estimated` sets `None`: there is no way to estimate a cache hit
from payload size, and requirement 3 forbids inventing one.
`TokenUsage::measured_zero` sets `Some(0)`, because no request was sent and
"nothing was cached" is then as much a fact as "nothing was billed".

**Migration.** `TokenUsage` is serialised into the session log. The new field is
`#[serde(default)]`, so every existing event reads back as `None` — correct,
since those calls predate any cache measurement — and no log is rewritten. The
same read-side default [#17](../17_durable_task_state_and_crash_recovery/proposal.md)
established for added fields.

### 5.3 Cost

`ModelProviderConfig` gains `price_per_million_cached_input_tokens:
Option<f64>`, and `Config::estimated_cost` becomes:

| Configured | Cache reported | Result |
|---|---|---|
| Input + output rates, cached rate set | Yes | `(input − cached) × input_rate + cached × cached_rate + output × output_rate`, exact within #19's existing labelling |
| Input + output rates, cached rate unset | Yes | Full input rate on all input tokens, **labelled an upper bound** |
| Input + output rates | No (`None`) | Exactly as today |
| Either rate missing | Either | `None`, as today |

The upper-bound row is a deliberate softening of #19's "both rates or nothing"
rule, and the reason it is safe is the direction of the error: without a cached
rate the figure can only be too high, and a cost shown as "at most $0.04" is
useful where a silent blank is not. A figure that could be too *low* would get
#19's treatment instead, which is to show nothing.

The label travels with the number to every surface that renders it, the same way
`UsageSource` does. #19's `toFixed(4)` finding applies unchanged: a sub-$0.0001
figure must not render as `$0.0000`, and `formatCost` in `app.js` already
handles that — the upper-bound label composes with it rather than replacing it.

### 5.4 Capability detection

`extract_usage` reports whether the usage object carried a cache split.
`OpenAICompatibleAdapter` records the answer per provider, exactly as
`supports_usage` is recorded: observed once, reused for the process, never
inferred from the provider's name. A provider that reports no split is not
retried, probed or nagged — its `cached_input_tokens` stays `None` and every
surface says "not reported" rather than "0".

### 5.5 Explicit breakpoints, declared and dormant

`ModelProviderConfig` gains `supports_explicit_cache_breakpoints: bool`,
defaulting to false, and the request emits a marker only when it is true.
Declared now because declaring it costs nothing and adding it later is a
config-schema change across persisted provider settings — the same argument
[#22](../22_findings_model_and_panel/proposal.md) makes for declaring
`FindingSource::LanguageServer` early. No configured provider requires it, so
nothing turns it on.

### 5.6 Reporting

Per task, alongside #19's existing totals: cached input tokens, and the hit rate
as a percentage of input tokens over the task. Where every run reported `None`,
the surface says the provider does not report cache usage — **never 0%**, which
reads as "caching is broken" when the truth is "we cannot see it".

#18's metric set gains `cache_hit_rate`, sourced from the same
`read_task_usage` the session surface reads, so the two cannot drift — the
property #19 established and this spec inherits rather than re-derives. It
reports `notApplicable` for providers that report no split, a shape the harness
already has.

### 5.7 What makes a prefix stable

A prompt cache matches on an exact prefix, so request assembly should order the
body from least to most volatile:

1. System prompt — constant for the session.
2. Tool definitions — constant unless the enabled tool set changes.
3. Repository context items — stable within a turn, changing between turns.
4. Conversation messages — append-only.
5. Plan and progress text, and the current round's tool results — volatile.

Two obligations fall out, and **both are testable in slice 1 without touching
assembly**, because both are assertions about what assembly already produces:

- **Deterministic ordering of context items.** Two assemblies over an unchanged
  repository with unchanged inputs must produce byte-identical context. Nothing
  asserts this today. #26 decides the ordering; this spec contributes the
  assertion.
- **No clock in the prefix.** A timestamp, a run id, a session id or a round
  counter anywhere in sections 1–3 makes every request a miss and the feature
  silently does nothing. `context.md` §3.1 confirms the system prompt is clean
  today, so this test passes on the day it is written and exists to fail the day
  someone adds "Current time:" to it.

### 5.8 Requirement 4: withdrawn, its ordering built by #26 and #55

**What this section said when the spec was planned (2026-09-18).**
`build_model_prompt` wrote conversation, then the user request, then repository
context, which is the reverse of §5.7. The conversation was a sliding window of
the last eight messages, so it changed at its first byte on every turn. The
slice was blocked until #55 or #26 decided what would replace the window.
`context.md` §3.2–§3.3 keep the evidence.

**What changed.** #26 (Done 2026-10-25) made the user seed
`Repository context:` → `Recent conversation:` → `User request:`
(#26 §5.10). #55 (Done 2026-10-26) replaced the window with a token budget and
an append-only summary, and compacts only at turn boundaries. Together with the
static system prompt (Task 8's guard) and the separate tool field, requests now
follow §5.7's order. That satisfies requirement 4's first acceptance criterion
without any work here.

**Whether more reuse work would pay off.** `context.md` §3.5 checks this against
the code. In short:

- Inside a turn, every request repeats the previous one as its prefix. This is
  where most of a long turn's input is, and it is cacheable today. The owner's
  live use, read off slice 1's per-task line, measured **97% cached** over a
  40-call turn (#103, 2026-11-11) and **91%** over an 11-call turn (#68 §1).
- Between turns, the shared prefix ends at the first repository-context item
  that differs, because retrieval follows the new request. A different order
  could reach only the first call of each turn, and would have to reverse #26's
  decision to do it.
- The rest of the uncached 3–9% comes from mechanisms other specs own: #65's
  notes block sits ahead of the rounds, #103's window-share compaction rewrites
  old results, the count cut (§5.9) applies only to a model whose window is
  unknown, and the tool list changes on the forced-final call and when a
  deferred MCP tool is named. Each of these trades cache reuse against
  something else (memory of the turn, fitting the window, ending the turn), and
  the spec that owns each one owns that trade.

At a cache-hit price of 1/10 to 1/50 of a miss, the most a further reordering
could save is a few percent of a turn's input cost. Measuring even that would
need the live A/B that the second slice-2 criterion asks for, and the change it
would measure has already been built.

**Decision (2026-12-04).** On this evidence the owner closed the spec as
**Done**:

- requirement 4 is withdrawn: #26 and #55 built the ordering it asked for, and
  the live figures above replace its second acceptance criterion;
- §5.9 is withdrawn (see its note);
- the `Depends on:` line drops Phase 1 WP3, which neither slice needed;
- `CHANGELOG.md`'s Unreleased line "Order each request so the provider's
  prompt cache can serve more of it" is removed, since the ordering shipped
  with #26.

If a later measurement shows one of the in-turn breaks costing real money,
fix it in the spec that owns the mechanism, not by reopening this one.

### 5.9 The same problem inside a turn: stepped cutting

Added 2026-10-19, moved here from
[#65](../65_exploration_memory_within_a_turn/proposal.md). Not a requirement yet; an
idea for the reuse slice to measure.

Inside a turn, `bounded_messages` keeps the newest rounds that fit
`agent_max_turn_messages`. Once the window is full, every new round drops the
oldest one, so everything after the seed sits at a new position in every
request — the in-turn version of the sliding window above. A long turn (#59's
allowance, #61's continuations up to 64 rounds) makes many such calls.

**The idea.** Cut in steps: when the tail goes over the window, drop rounds
until it is at most half full, keep that cut position in the loop, and move it
again only when the window fills. Between cuts, consecutive requests share
their whole prefix up to the newest round. `bounded_messages` stays pure, with
the cut position passed in and returned, and `model_request_prepared` records
`elidedThrough` and `cutMoved` so the effect is measurable.

**The cost, which is why #65 dropped it.** A full window holds about seven
rounds today. With steps the model sees about seven just before a cut, three
just after, and about five on average — less history, never more. #65 exists
to make the agent remember more of a long investigation, so it cannot also
make it forget sooner.

**What would justify it.** Slice 1's `cache_hit_rate` on long turns, before and
after, on a provider that caches automatically, weighed against #65's live
measure of answers that use pre-cut findings. Only a clear cache gain with no
loss on that measure would. A gentler step (cutting to two thirds) is the
first variant to try. It belongs with requirement 4, because it is the same
question — what makes a prefix stable — asked of the in-turn array instead of
`build_model_prompt`.

**Withdrawn (2026-12-04).** Since spec 33 Task 1's change on
2026-11-10, `build_turn_request` cuts by message count only when the model's
context window is unknown. With a known window, #103's window-share compaction
bounds the turn instead. That leaves the count cut on a fallback path, which is
not worth trading memory for. The measured hit rates in §5.8 already cover
long turns without stepped cutting.

## 6. Acceptance Criteria

### Slice 1 — accounting

- A usage object reporting a cache split parses into `cached_input_tokens` as a
  subset of `input_tokens`, for both the hit-count and hit-plus-miss reporting
  shapes.
- A usage object reporting a cached count greater than the input count yields
  `None`, not a recorded value — asserted by test.
- A provider reporting no split yields `None`, and every surface renders "not
  reported" rather than zero.
- An estimated `TokenUsage` always has `cached_input_tokens: None`.
- Cost with a configured cached rate splits the input tokens across two rates;
  cost without one is computed at the full rate and carries the upper-bound
  label to every surface that renders it.
- Existing session-log events without the field read back as `None` and no log
  is rewritten.
- Per-task cache hit rate is reported, and the harness emits `cache_hit_rate`
  read through `read_task_usage`.
- Two context assemblies over an unchanged repository produce byte-identical
  request prefixes through the context section.
- Two requests assembled a measurable interval apart have identical prefixes —
  the test that fails if a clock value enters the system prompt.
- Turning `supports_explicit_cache_breakpoints` on changes the request body;
  leaving it off produces a body byte-identical to today's.

### Slice 2 — reuse

Withdrawn on 2026-12-04 (§5.8). How each criterion stood:

- The request body orders system prompt, tool definitions and repository context
  ahead of conversation and volatile content. **Met by #26** (§5.10): the
  system prompt, then the tools field, then `Repository context:` →
  `Recent conversation:` → `User request:`.
- The measured hit rate over a representative multi-round task is recorded
  before and after the reordering, against the same provider. **Not met as
  written; replaced at closure.** The reordering shipped in #26 before
  anyone took a measurement on one provider before and after it. The figures
  taken since are recorded in §5.8 and `context.md` §3.5 (97% and 91% cached).
  The one earlier figure, from #59, mixes the old order with the old window.

### Both

- Every quality-gate command from `AGENTS.md` passes.

## 7. Implementation Notes

To be completed during implementation. Record:

- Which configured providers reported a cache split, in which shape, and the
  measured hit rate over a representative multi-round task. This is the number
  that says whether §5.7's ordering work would pay for itself, and it is the
  reason slice 1 comes first.
- Whether anything in the stable prefix had to be moved or removed to make hits
  possible, and what it was. A finding here is worth more than the feature.
- The measured cost difference on a representative task before and after, since
  the accounting change alone may move the reported figure without any caching
  behaviour changing at all.

Slice 1 recorded its notes in [`tasks.md`](tasks.md) Task 10. That slice made
no live call; its cost example was illustrative. Live hit rates have since come
from the owner's use and are recorded in `context.md` §3.5: OpenRouter's
DeepSeek upstream reported a cache split in OpenAI's
`prompt_tokens_details.cached_tokens` shape (#19), and two long turns read 97%
and 91% cached. Nothing in the stable prefix had to be moved or removed for
those hits.
