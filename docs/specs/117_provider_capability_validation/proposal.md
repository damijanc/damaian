# Feature Spec: Provider Capability Validation

Status: In progress (specified 2026-12-04 as a folder spec, started 2026-12-04; Tasks 1–7 of eight done; eight tasks in [tasks.md](tasks.md))
Order: 117 of 117
Plan: `docs/PLAN/01_phase_1_trust_and_recovery.md`, Phase 1, Work Package 3,
"Provider Capability Validation" (Should). That directory is local-only and not
committed, so the reference is a name rather than a link; this spec is
self-contained. The code survey, the decisions taken while specifying and the
owner's decisions (O1–O6, all taken 2026-12-04) are in [context.md](context.md).
Depends on: [#18](../18_local_evaluation_harness/proposal.md) (the live tier
the provider axis extends) — built (Done); [#19](../19_token_and_cost_accounting/proposal.md)
(the usage probe this spec makes durable) — built (Done, with one measurement
outstanding, which this spec's Task 8 takes); [#26](../26_context_assembly/proposal.md)
(the `Observed` limit source a profile was designed to feed) — built (Done
2026-10-25). **Nothing here is unbuilt, so this spec is ready to start.**
Everything else named below is a cross-reference, not a prerequisite.
Related implementation specs:
[`54_image_input`](../54_image_input/proposal.md) (needed this spec's Tasks 1–2,
which are Done; §5.8 names exactly what it needs from it),
[`49_prompt_cache_accounting_and_reuse/proposal.md`](../49_prompt_cache_accounting_and_reuse/proposal.md)
(Done 2026-12-04 with its reuse slice withdrawn; it no longer depends on
this spec, see §5.8),
[`79_context_window_and_turn_budget.md`](../79_context_window_and_turn_budget.md)
(the `context_window` field whose per-provider scope §5.7 leaves to a separate
spec), [`71_provider_editor_shows_token_defaults.md`](../71_provider_editor_shows_token_defaults.md)
(the provider editor the test button joins),
[`81_thinking_phase_while_the_model_reasons.md`](../81_thinking_phase_while_the_model_reasons.md)
(the reasoning stream the probe reads),
[`34_repository_config_trust_boundary.md`](../34_repository_config_trust_boundary.md)
(why a repository can never reach any of this),
[`03_structured_tool_calling.md`](../03_structured_tool_calling.md) (the native contract
and the `DAMAIAN_COMMAND_V1` text envelope a user can select instead).

## 1. Motivation

**Every capability Damaian relies on in a provider is a guess that nobody
checks.**

`ModelProviderConfig` declares what a provider does: `supports_native_tools`,
`provider_reports_usage`, `max_output_tokens`, `context_window`. Those values
come from a built-in table or from the user, and nothing in the product ever
compares them with what the provider actually does. The one exception is spec
19's usage probe, and it forgets its answer when the process exits.

A wrong declaration does not fail loudly; it degrades quietly. On 2026-10-16 the
built-in DeepSeek entry had `supports_native_tools: false`. Every command went
through the `DAMAIAN_COMMAND_V1` text envelope, whose parser kept only the
`COMMAND:` line, and a here-doc that should have written a README truncated it
to empty (fixed 2026-12-03). Nobody had decided DeepSeek lacked native tools;
the value had simply never been tested. The same class of error hides in the
other fields:

- **Reasoning effort is chosen per provider, but supported per model.**
  `supported_reasoning_levels("openai")` offers four levels for every OpenAI
  model, including `gpt-4.1`, which is not a reasoning model.
- **Token limits are per provider, but real per model.** A user's
  `model_provider.openrouter.max_output_tokens` pins one ceiling across the
  dozens of models OpenRouter serves, and the same holds for Ollama.
- **Ollama may silently truncate.** Its OpenAI-compatible endpoint applies the
  model's `num_ctx`, which can be far below what Damaian packs. If it truncates
  without an error, the agent reasons from a request whose start it never saw.
  This is suspected, not measured.
- **OpenAI's own API has never been tested.** DeepSeek was measured live on
  2026-09-10 and OpenRouter on 2026-10-25; the provider that is Damaian's
  built-in default has not been called once.

Phase 1 is the phase that makes Damaian's behaviour trustworthy. A provider
capability that is assumed rather than observed undermines the guarantees built
on top of it, and the failure is always discovered by a user, mid-task.

## 2. Current State

[context.md](context.md) holds the full survey with file references. In short:

- **Declarations live in `config.rs`.** Four built-in providers (`openai`,
  `deepseek`, `openrouter`, `openai-compatible`), each a `ModelProviderConfig`.
  Per-model knowledge exists only as three private built-in tables
  (`builtin_model_output_tokens`, `builtin_model_context_budget`,
  `builtin_context_window`), which know DeepSeek's models and nothing else. The
  user can set fields per provider, never per model.
- **The Ollama presets live only in `app.js`.** `ollama-local` and
  `ollama-cloud` are user-defined providers created from a preset, with
  `supports_native_tools` left at its default `true`.
- **Reasoning effort** is a per-provider table, `supported_reasoning_levels`
  in `model.rs`, duplicated as `providerReasoningLevels` in `app.js`. The
  plan's "hard-coded model-name check" has since become this table; the
  per-model problem is unchanged.
- **Spec 19's usage probe** lives in `OpenAICompatibleAdapter.supports_usage`:
  once per process, never stored. Its doc comment names this work package as
  "the durable home for this observation".
- **Spec 26's `LimitSource::Observed`** and `EffectiveLimit::observed` exist,
  but nothing constructs an observed limit: every limit is `Declared`.
- **There is no provider connection test.** `/api/mcp-test` tests an MCP
  server; nothing tests a model provider. `CurlModelTransport`'s doc comment
  anticipates "a settings-screen connection test" that was never built.
- **The eval harness's live tier already has a provider axis:**
  `DAMAIAN_EVAL_PROVIDER` and `DAMAIAN_EVAL_MODEL` select the provider and
  model, the same scenario files and `[assert]` blocks run, and the baseline
  is compared per provider and model. But `live_config` **forces native tools
  on** for every run, deliberately, so the live tier measures a fixed
  capability set rather than what a user of that provider gets.
- **Repository configuration cannot reach providers.** `model_providers`,
  `model_provider`, `model_name`, `model_base_url`, `model_api_key_env` and
  `model_reasoning_level` are all `Capability` keys that a repository overlay
  is refused (spec 34).

## 3. Requirements

1. **A capability probe.** One run sends a fixed set of small synthetic
   requests to one provider and model and records, for each capability,
   whether it was observed: connectivity and authentication; streaming; usage
   reporting; a native tool call; tool-result replay; more than one tool call
   in one response; reasoning-effort acceptance; reasoning content returned and
   replayed; and the context and output limits the provider publishes, where it
   publishes them.
2. **Run by the user, from three places.** The desktop provider editor (a
   **Test** button beside the provider, modelled on the MCP server editor's
   test), the CLI (`damaian provider-check`), and the eval harness. The user can
   rerun it at any time.
3. **A stored, versioned capability profile per provider and model.** Each
   capability is held in one of four states, kept distinct: **declared** (from
   configuration, untested), **observed** (tested, works), **unsupported**
   (tested, fails, with the reason), **unknown** (neither declared nor tested).
   The profile records when it was taken, against which base URL, and by which
   probe version.
4. **Observation is used, not just shown.** Where a profile exists for the
   active provider and model:
   - a model observed **unsupported** for native tool calls gets a **warning,
     and nothing else**: the provider editor and the composer say that this
     model cannot make native tool calls and that Damaian works poorly without
     them, naming the probe that found it. The effective
     `supports_native_tools` is unchanged and no turn calls tools differently,
     whether or not the user set the flag (decided 2026-12-04, context.md O1);
   - a model observed **unsupported** for reasoning effort is sent no effort
     field, and the composer offers only *Default* for it;
   - the adapter starts from the stored usage-reporting observation instead of
     re-probing every process.
   Where no profile exists, behaviour is exactly today's.
5. **Observation never widens a user's choice.** A probe that observes native
   tools working does not turn them on for a user who turned them off; it says
   so. A profile can narrow the reasoning-effort field and the usage request,
   or inform the user; it never changes the tool mode, and never overrides an
   explicit user setting toward more capability.
6. **No repository content.** The probe's requests are built from constants.
   It takes no repository, reads no file, assembles no context, and runs the
   same whether or not a repository is open — asserted by test.
7. **No credentials anywhere.** No API key, `Authorization` header or raw
   response header reaches the profile, the audit log, stdout, stderr or the UI
   — asserted by test. Provider error bodies are redacted and truncated before
   they are stored as a reason.
8. **The text-envelope path stays intact.** `supports_native_tools: false`
   continues to work exactly as today, and only the user's own setting selects
   it. The probe never selects it.
9. **Repository configuration cannot widen or forge a profile.** The profile
   lives in the data directory, is not a configuration key, and no overlay of
   any scope can write it. Every provider key stays refused from repository
   scope.
10. **Ollama truncation is established, not assumed.** For a loopback Ollama
    endpoint, the probe reads the model's context length and `num_ctx` from
    Ollama's own API and checks whether an over-length request is truncated
    silently. The answer is recorded in the profile and, if it truncates, shown
    as a warning naming the limit.
11. **The eval harness can run the live tier with the capabilities a user
    gets.** Besides today's forced set, the live tier can run with the
    provider's declared configuration plus its stored profile, and each record
    says which set produced it.
12. **The first live measurements are recorded.** The probe is run against
    DeepSeek, OpenRouter (several upstream models), OpenAI's own API and local
    Ollama, and the results are recorded in §7, including where a built-in
    declaration was wrong.

## 4. Non-goals

- **Per-model token limits in configuration.** A `model_provider.<id>.models.<model>.…`
  layer, its key syntax, its settings UI and the window source order of
  OBSERVATIONS 80 belong to a separate spec; §5.7 says why. This spec only
  *records* the limits a provider publishes.
- **Discovering limits by trial.** No binary search with oversized requests:
  it costs real money against a remote provider and proves little. Limits are
  read from metadata endpoints or left unknown. The one exception is the
  Ollama truncation check on a loopback endpoint, which is free.
- **Image input.** The probe gains an image step only through
  [#54](../54_image_input/proposal.md), which owns `supports_image_input` and the image
  request shape (§5.8).
- **Structured JSON output (`response_format`).** Damaian never sends it, so
  probing it would measure a capability nothing uses.
- **Cancellation.** Stopping a call is the client's behaviour (killing `curl`,
  spec 109), not the provider's, and is already covered by transport tests.
- **A built-in price table** or any probe of cost: spec 19 §4 rules it out.
- **Probing automatically in the background.** Every probe is a user action
  (plus a one-time prompt after a provider or model is saved; context.md O2). A probe
  spends the user's money and must never surprise them.
- **A second evaluation harness.** The provider axis extends spec 18's live
  tier (decided 2026-09-09).
- **Choosing a provider or a tool mode for the user.** The profile reports; it
  never switches provider, model or the native-tools setting (spec 56's consent
  rule; context.md O1).

## 5. Design

### 5.1 The profile

A new engine module, `provider_capabilities.rs`:

```rust
pub enum Capability {
    Connect,             // reachable and authenticated
    Streaming,
    UsageReporting,      // spec 19: accepts stream_options and reports usage
    NativeToolCall,
    ToolResultReplay,
    ParallelToolCalls,
    ReasoningEffort,
    ReasoningContent,    // returns reasoning and accepts it replayed
}

pub enum Observation {
    Observed,                       // tested and worked
    Unsupported { reason: String }, // tested and failed; redacted, ≤ 300 chars
    Inconclusive { reason: String },// tested, but the result proves nothing
    NotTested,
}

pub struct ModelCapabilityProfile {
    pub provider: String,
    pub model: String,
    pub base_url: String,          // the endpoint it was taken against
    pub probe_version: u32,
    pub probed_at: String,         // RFC 3339, UTC
    pub damaian_version: String,
    pub results: BTreeMap<Capability, Observation>,
    pub limits: PublishedLimits,   // §5.4
}
```

The four states of requirement 3 are derived rather than stored twice:
**declared** is the configuration's value when the observation is `NotTested`;
**observed** and **unsupported** are the observation; **unknown** is
`NotTested` with nothing declared. `Inconclusive` exists because some results
prove nothing: a model that answered with one tool call when asked for two has
not shown it cannot make two, so `ParallelToolCalls` is never `Unsupported`.

Stored as `provider-capabilities.json` under the data directory, one file,
`{ "version": 1, "profiles": [...] }`, written atomically (temp file and
rename), keyed by `(provider, model, base_url)`. Keying by base URL matters
because a user-defined `openai-compatible` entry can be repointed at a
different server: a profile taken against the old one is not about the new one
and is ignored, not reused. A profile whose `probe_version` is older than the
running probe's is shown as *stale* and still used until the user reruns it
(context.md O4).

`Config` gains no key for any of this. The loader reads the file once into a
`Config` field that no overlay can name, the same way `data_dir`-derived state
is read today, and the field is listed explicitly where the overlay
classification would otherwise look for it.

### 5.2 The probe

A new engine module, `provider_probe.rs`, drives `OpenAICompatibleAdapter`
over any `ModelTransport`, so the same code runs against `CurlModelTransport`
in the product and `MockModelTransport` in tests. Steps, in order, each with
its fixed prompt:

| Step | Request | Observed when |
|---|---|---|
| Connect | one streamed one-word prompt | a 2xx answer; a 401/403 is `Unsupported` with "authentication failed" and stops the run |
| Streaming | the same call | content arrives as SSE chunks |
| Usage | the same call, through the existing two-pass usage logic | a `usage` object is parsed |
| Native tool call | one tool, `probe_echo(value)`, and a prompt to call it with a fixed token | a `tool_calls` entry with that name and token; a textual call recovered by `recover_textual_tool_calls` counts as **unsupported**, because recovery is a rescue, not native tool calling |
| Tool-result replay | the call above plus its tool result, asking for the token back | the answer contains the token and the provider accepted the replayed message array |
| Parallel tool calls | a prompt asking for two `probe_echo` calls | two calls in one response; one call is `Inconclusive` |
| Reasoning effort | the cheapest level the provider table offers | 2xx; a 400 naming the field is `Unsupported`; skipped when the table offers nothing |
| Reasoning content | the tool-call step's response | `reasoning_content` (or OpenRouter's reasoning fields) arrived **and** the replay that carried it back was accepted |

The steps need at most seven requests, each with a prompt under a hundred
tokens and a `max_tokens` of 1,024: a model that
thinks first spends it on thinking too, and 64 cut `deepseek-v4-pro` off before
its tool call (changed 2027-01-01). An answer cut off by that ceiling is
`Inconclusive` with that reason, never `Unsupported`. The editor states the
number of requests before the first run, and opens on the conversation's model.
A failed step never aborts the rest, except Connect.

### 5.3 What uses the profile

The resolution order for every consumer the profile changes is the same:
**explicit user setting → observed profile → built-in declaration → today's
default.** Native tool calling is not one of them. Concretely:

- **Native tools: a warning only (context.md O1).** `Config::supports_native_tools()`
  does not read the profile. A `NativeToolCall: Unsupported` result produces a
  warning, exposed by a separate `Config` method so `chat/tool_offer.rs` and the
  harness are untouched: "This model can't make native tool calls. Damaian
  works poorly without them." with the probe's date and reason. The provider
  editor and the composer show it. The owner's reason: a model that cannot call
  tools cannot be used with Damaian efficiently, so silently moving it to the
  text envelope would hide the real problem rather than solve it.
- Reasoning effort: a new `Config` resolver returns the level to send, `None`
  when the profile says the model rejects effort. `model_request_json` is
  unchanged; the three call sites that copy `model_reasoning_level` into a
  `ModelRequest` (`chat/turn_request.rs`, `edit.rs` and the commit-message
  draft in `desktop-shell/src/git_api.rs`) call the resolver instead.
  The composer reads the offered levels from the server instead of from
  `providerReasoningLevels`, so the two tables cannot disagree.
- Usage: `OpenAICompatibleAdapter` is constructed with the stored observation
  in `supports_usage`, and writes nothing back on its own: a live call is not a
  probe, and only a probe changes the profile.

### 5.4 Published limits

Where a provider publishes per-model limits, the probe reads them with one GET
and records them in `PublishedLimits { context_window, max_output_tokens,
source, truncation }` (`truncation` is §5.5's result):

- **OpenRouter:** `GET /api/v1/models` gives `context_length` and
  `top_provider.max_completion_tokens` per model.
- **Ollama:** `POST /api/show` gives the model's context length, and its
  `parameters` give any `num_ctx` set on the model.
- **OpenAI, DeepSeek:** `/models` lists names only. Limits stay unknown and
  the built-in tables remain the source.

`ModelTransport` gains a default-`None` metadata method so the mock can answer
it and other transports are unaffected. The recorded limits are **shown** in
the provider editor beside the configured ones and are **not consumed** by
context assembly in this spec (§5.7; context.md O3).

### 5.5 Ollama truncation

On a loopback base URL whose `/api/show` answers (that is, Ollama), the probe
sends one request of a known estimated size above the reported `num_ctx` (or
Ollama's documented default when none is set), with a marker at the start and a
question about it at the end, and compares the provider-reported prompt tokens
with the estimate. Truncation is recorded when the reported count is clamped
at the context size or the marker is not answered. It never runs against a
non-loopback URL. The result is a typed `TruncationCheck` (`NotTruncated`,
`TruncatedSilently { limit }` or `Inconclusive { reason }`) in
`PublishedLimits::truncation`. Whether Ollama actually behaves this way is unverified until
Task 8's live run; if it errors instead of truncating, the check records that
and the warning is not shown.

### 5.6 The surfaces

- **Desktop.** `POST /api/provider-test` runs the probe for the provider and
  model in the form, using the key the editor already resolves (Keychain or
  environment), and returns the profile. The provider editor shows one row per
  capability: state, a one-line reason, and for an unsupported or declared
  value that disagrees with the observation either the warning (native tool
  calls, §5.3) or what Damaian now does (*Reasoning levels hidden for this
  model*). No row offers to change the tool mode. Rerunnable; shows the
  profile's age and marks a stale one. The composer shows the native-tools
  warning while the active model has one.
- **CLI.** `damaian provider-check [--provider <id>] [--model <name>]
  [--image] [--key-env <variable>]`, defaults
  the active provider and model, prints the same table, exits non-zero when
  Connect fails. `--image` adds #54's image step; it also runs without the
  option when the stored profile has an image result, which the new profile
  would otherwise drop. An unknown option is refused before anything is sent.
  The CLI reads keys from environment variables only, so for a key kept in the
  Keychain `--key-env` names a variable to use instead.
- **Saving.** A run whose Connect step was not observed is shown and audited
  but not saved, by any surface: being offline or using a wrong key says
  nothing about the model, and would replace what an earlier run found.
- **Audit.** Each run writes one `provider_probe_run` event: provider, model,
  base-URL host, probe version and each capability's state. Never a key, a
  header, a prompt, a response body or a reason, which is the provider's text.

### 5.7 Token limits: why the per-model layer is a separate spec

The per-model configuration layer (`model_provider.<id>.models.<model>.…`) was
agreed as the direction, and it is not built here:

1. **It is a different job.** This spec observes and records; the layer is
   about what a user configures and how a limit is resolved. Mixing them would
   make one spec own both the measurement and the policy it informs.
2. **Its key syntax is a design problem of its own.** `set_model_provider_config`
   splits `model_provider.<id>.<field>` with `rsplit_once('.')`, and model ids
   contain dots, slashes and colons (`gpt-4.1`, `anthropic/claude-sonnet-5.5`,
   `qwen3-coder:480b`), while `models` is already the list key. The syntax, its
   quoting and its migration in spec 71's editor need their own decision.
3. **Its resolution order is already a separate open item.** OBSERVATIONS 80
   (local) proposes the window source order — user override, provider metadata,
   built-in table, learned from a rejection, conservative default — and the
   compaction threshold that follows from it, and the owner asked for that as
   one small spec planned with multi-provider support.
4. **#54 does not need it.** #54 needs per-model *capability*, which this
   profile gives (§5.8), not per-model token configuration.

This spec supplies that layer's "provider metadata" source (§5.4) and stops
there. Spec 26's `EffectiveLimit::observed` stays unconstructed (context.md
O3).

### 5.8 What #54 needs, and why #49 does not

**#54 (image input)** needs four things, and only four:

1. **A per-model capability slot.** Image support differs per model on
   OpenRouter and Ollama, so a per-provider `supports_image_input` alone would
   repeat the `max_output_tokens` mistake. #54 adds `Capability::ImageInput`
   to §5.1's enum; the profile is already keyed per model.
2. **The probe's step list as an extension point.** #54 adds an image step that
   sends **one fixed, generated image** (never a user's) and asks a question
   only a model that saw it can answer. This answers #54 §5.2's objection to
   probing: the failure mode it feared was a rejected request carrying the
   user's screenshot, and a synthetic image carries nothing. The step runs only
   when the provider declares `supports_image_input` or the user asks.
3. **The combination rule.** An image may be attached for a provider and model
   when the image capability is **observed**, or **declared and not observed
   unsupported**. Unknown is no. This keeps #54 requirement 3 ("detected or
   declared, never assumed").
4. **A calibration figure.** The image step records the provider-reported
   prompt tokens of its fixed image, which is the measurement #54 §7 asks for
   to check its image-token rule.

Items 1–3 exist once this spec's Tasks 1 and 2 are done; #54 does not need
the UI, CLI, harness or live tasks. #54's `Depends on:` line names this spec.

**#54 finished on 2027-01-01.** Its probe step, calibration figure and token
rule are built. The owner's live run on DeepSeek `deepseek-v4-flash` observed
image input and measured the 256×256 synthetic image at 184 tokens (249 with
the image, 65 without). The calibration prompted a lower bound on
`image_token_rule` (`min_tokens`) and the provider editor now warns when the
measured test image differs from the rule's estimate by more than a quarter;
#54's proposal §7 has the measurements.

**#49 (prompt cache accounting and reuse)** needs nothing. It was closed as
Done on 2026-12-04 with its reuse slice (requirement 4) withdrawn, and its
`Depends on:` line no longer names Phase 1 WP3. The cache-split observation
stays where #49 put it (`reports_cache_split`, per process), and
`supports_explicit_cache_breakpoints` stays declared-only here.

### 5.9 The eval harness provider axis

Decided 2026-09-09: a provider axis on spec 18's credential-gated live tier,
not a second harness. Most of the axis exists; this spec adds three things:

1. `damaian-eval probe`: runs §5.2 for `DAMAIAN_EVAL_PROVIDER` and
   `DAMAIAN_EVAL_MODEL` and writes the profile as JSON beside the report.
2. `DAMAIAN_EVAL_CAPABILITIES=forced|profile`. `forced` (the default) is
   today's `live_config`, native tools on, so earlier reports stay comparable.
   `profile` uses the provider's declared configuration, including its own
   `supports_native_tools`, resolved through a profile the run probes first,
   which is what a user of that provider gets.
3. Each `RunRecord` records the capability set (`forced` or `profile`, the
   probe version, and the effort decision and warnings it produced), extending
   today's `native_tools` field, so a report states which capabilities
   produced it.

### 5.10 Documentation

`docs/USER_GUIDE.md`: testing a provider, what each row means, what it costs.
`docs/TROUBLESHOOTING.md`: where the profile is stored, how to rerun it, what a
stale profile is, and the Ollama truncation warning. `docs/CONFIGURATION.md`
gains no key, but its provider section says a profile can narrow the
reasoning-effort field and warn about native tools, and never changes the tool
mode.

## 6. Acceptance Criteria

- Running the probe against a provider (mocked in tests) produces a stored
  profile with every §5.2 capability in a defined state, keyed by provider,
  model and base URL.
- A provider that declares native tools and fails the probe is recorded
  `unsupported`; the effective `supports_native_tools` is unchanged, a turn's
  request is byte-identical to one without the profile, whether or not the user
  set the flag, and the warning appears in the provider editor and the
  composer naming the probe (asserted by test).
- A model observed to reject reasoning effort is sent no effort field, and the
  composer offers only *Default* for it.
- A profile that observes native tools working never turns them on against a
  user's explicit `supports_native_tools=false`.
- With no profile, every request body is byte-identical to today's (asserted
  by test).
- The probe sends no repository content: with a fixture repository containing a
  sentinel open, no probe request body contains the sentinel, and every body
  matches the probe's fixed set (asserted by test).
- No key or authorization header appears in the profile file, the audit log,
  stdout or stderr, with a sentinel key (asserted by test).
- A repository overlay naming any provider key is refused, and no overlay can
  write or alter the profile (asserted by test).
- A profile taken against one base URL is not applied after the base URL
  changes.
- The probe, the CLI and the desktop test button produce the same profile for
  the same transport.
- The live tier runs in `profile` mode, and each record names its capability
  set.
- No automated test calls a real provider; the live checks are `#[ignore]`d
  with a doc comment giving the command.
- §7 records live probe results for DeepSeek, OpenRouter, OpenAI and local
  Ollama, including OpenAI's usage measurement owed by spec 19.
- The user guide and troubleshooting guide describe the test, the profile and
  the Ollama warning.
- Every quality-gate command from `AGENTS.md` passes (the workspace-wide
  checks on CI).

## 7. Implementation Notes

To be completed during implementation. Record:

- Any later change to the owner's decisions O1–O6 in [context.md](context.md)
  (all taken 2026-12-04), with the date.
- Each live probe result (Task 8), and every built-in declaration it showed to
  be wrong, with what changed.
- Whether Ollama truncates silently at `num_ctx`, and at what size.
- OpenAI's first live measurement: usage reporting, cached tokens, and how far
  spec 19's estimate was from the reported figure.
