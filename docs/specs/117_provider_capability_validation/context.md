# Spec 117 context: survey, decisions and open questions

Background for [proposal.md](proposal.md). It records what the code offered on
2026-12-04, when spec 117 was specified, the decisions taken then, and the
owner's decisions taken the same day. Line numbers are as of that date; search for the
names if they have moved.

## Survey: what exists today

### Provider declarations (`crates/workspace-engine/src/config.rs`)

- `ModelProviderConfig` (≈:731) carries `id`, `label`, `base_url`,
  `api_key_env`, `models`, `supports_native_tools`, `max_output_tokens`,
  `context_token_budget`, `context_window`, `provider_reports_usage`, three
  user prices and `supports_explicit_cache_breakpoints`. Every field is per
  provider.
- `ModelProviderConfigOverlay` (≈:841) mirrors it with `Option`s;
  `present_fields` (≈:1266) destructures it exhaustively, so a new field cannot
  go unattributed.
- Built-in providers come from `builtin_model_provider_config` (≈:6201):
  `openai` (`gpt-4.1`, `gpt-4.1-mini`, `o4-mini`), `deepseek`
  (`deepseek-v4-flash`, `deepseek-v4-pro`), `openrouter` (ten upstream models)
  and `openai-compatible`. All four declare `supports_native_tools: true` and
  `provider_reports_usage: true`. **There is no built-in Ollama provider.**
- Per-model knowledge is three private tables: `builtin_model_output_tokens`
  (≈:6312), `builtin_model_context_budget` (≈:6360) and
  `builtin_context_window` (≈:6353). All three know only DeepSeek's models.
- Resolution: `Config::supports_native_tools` (≈:2849), `max_output_tokens`
  (≈:3015), `context_token_budget` (≈:3028) and `context_window` (≈:3042) each
  read the provider entry, then the built-in. The user can set
  `model_provider.<id>.<field>`, never a per-model value.
- `ConfigOverlay::set_model_provider_config` (≈:5310) splits the key with
  `rsplit_once('.')` and calls `normalize_model_provider` on the left part. A
  key carrying a model name (`gpt-4.1`, `anthropic/claude-sonnet-5.5`,
  `qwen3-coder:480b`) would split inside the name. This is why a per-model key
  syntax needs its own design (proposal §5.7).
- **Repository scope.** The overlay classification table (≈:4725) marks
  `model_provider`, `model_name`, `model_base_url`, `model_api_key_env`,
  `model_reasoning_level` and `model_providers` as `Capability`. In the merge
  (≈:1808) a repository's `model_providers` entry is rejected as forbidden
  without reading its fields. A repository cannot change any provider value
  today, and nothing in this spec adds a key.

### The model adapter (`crates/workspace-engine/src/model.rs`)

- `ModelTransport` (≈:637): `send`, a default `send_stream`, and
  `last_response_meta`. There is no GET or metadata call.
- `CurlModelTransport` (≈:660) posts to `/v1/chat/completions` with `curl`,
  registered in the process registry. Its `session_id` doc comment names "a
  settings-screen connection test" as a caller with no session; none exists.
- `MockModelTransport` (≈:1040) records every request body and answers from a
  response, a sequence, or a sequence with statuses and `Retry-After`. It was
  extended for spec 19's two-pass probe and can express every probe step.
- `OpenAICompatibleAdapter` (≈:1137) holds `supports_usage: Option<bool>`, the
  spec 19 probe result, once per process. Its doc comment: "Phase 1 WP3's
  capability profile is the durable home for this observation; the shape is
  chosen so WP3 can adopt it rather than rediscover it." `reports_cache_split`
  (spec 49) is the same shape and needs no extra request.
- `model_request_json` (≈:1577) builds the body: `max_tokens`, `stream_options`
  when usage is requested on a stream, the effort field, `tools`, and the
  dormant `cache_control`.
- **Reasoning effort.** `supported_reasoning_levels(provider)` (≈:1642) is a
  per-provider table (`openai`/`openai-compatible`, `deepseek`, `openrouter`);
  `api_reasoning_effort` (≈:1653) sends a level only if the table lists it.
  `app.js` duplicates the table as `providerReasoningLevels` (≈:141). The
  plan's "model-name check at `model.rs:808`" has been replaced by this table;
  the per-model gap remains (every OpenAI model, reasoning or not, is offered
  four levels).
- **Reasoning content.** `ModelMessage.reasoning_content` and
  `ModelRun.reasoning_content` carry DeepSeek's `reasoning_content` and
  OpenRouter's reasoning fields; DeepSeek's thinking mode rejects a follow-up
  that omits it after a tool call, so Damaian always replays it.
- **Textual tool calls.** `recover_textual_tool_calls` turns DeepSeek's
  separator markup back into `tool_calls` (spec 18 §7, observation #43). The
  probe treats a recovered call as *not* a native call.

### Consumers of the declarations

- `Config::supports_native_tools()` is read by `chat/tool_offer.rs` (three
  places) and by the eval harness. No other code reads the field, so changing
  the resolver changes every consumer at once and touches no `chat/` file.
- `model_reasoning_level` is copied into a `ModelRequest` in
  `chat/turn_request.rs` (≈:340) and `edit.rs` (≈:684); other request builders
  pass `None` or a fixed level.
- `context_manager.rs` (≈:200–240) defines `LimitSource::{Observed, Declared}`
  and `EffectiveLimit::observed(window, margin)`, which reserves the margin
  from the **window** and lets the categories divide the rest. Nothing calls
  it. Called with a 1M window it would pack about 900k tokens, against the
  built-in packing budget of 64k that spec 26 §5.7 explains on purpose.

### The desktop shell

- The MCP server editor's **Test** button posts to `/api/mcp-test`
  (`routes.rs` ≈:347, `config_api.rs` `handle_mcp_test` ≈:381,
  `mcp_test_connection` ≈:728): it builds a config from the form, connects
  with a 15 s timeout and returns the tool list or an error. It is the model
  for `/api/provider-test`.
- The provider editor resolves keys through the Keychain cache
  (`cached_model_api_key`, `config_api.rs` ≈:756) and treats a loopback base
  URL as key-optional (`model_endpoint_is_loopback`, `config.rs` ≈:2873).
- `app.js` presets (≈:147) include `ollama-local`
  (`http://localhost:11434`, `llama3.1`, `qwen2.5-coder`) and `ollama-cloud`;
  neither sets `supports_native_tools`, so both default to `true`.

### The eval harness (`crates/eval-harness`)

- `runner.rs` `run_live` (≈:635) reads `DAMAIAN_EVAL_PROVIDER` and
  `DAMAIAN_EVAL_MODEL`, refuses without them, and drives the same scenario
  through `drive` with a `CurlModelTransport`.
- `live_config` (≈:690) pushes a provider entry with
  `supports_native_tools: true`, deliberately, "so a result does not change
  with that default"; `RunRecord::native_tools` records it.
- `lib.rs` `selected_for`: the live tier runs every scenario (the `tier` field
  says where a scenario is defined, not a filter). 66 scenarios declare
  `deterministic`, one `live`.
- Records carry `provider` and `model`; spec 18 §5 compares a run with a
  baseline for the same provider and model. That comparison is the axis
  already; what is missing is a probe and a way to run with a provider's own
  capabilities.
- Live history: DeepSeek on 2026-09-10 (reports usage; `len / 4` ran 2.5–6.3%
  high), OpenRouter on 2026-10-25 (three upstream models, usage and cost
  reported). OpenAI's own API has never been called (spec 19's outstanding
  measurement).

### Known failures this would have caught

- **OBSERVATIONS 37 (local; fixed 2026-12-03).** On 2026-10-16 the built-in
  DeepSeek entry had `supports_native_tools: false` (flipped to `true` on
  2026-10-24). Commands went through the text envelope, whose parser kept only
  the `COMMAND:` line, so a here-doc emptied a file. The parser is fixed; the
  wrong declaration was never caught by anything but a ruined file.
- **OBSERVATIONS 80 (local; undecided).** Damaian knows a context window only
  for the two built-in DeepSeek models. The proposed source order (user,
  provider metadata, built-in, learned from a rejection, conservative default)
  is the per-model token spec's to settle; this spec provides the metadata
  source.

## Decisions taken while specifying

**D1 — One probe in the engine, three callers.** The probe lives in
`workspace-engine` and runs over `ModelTransport`, so the desktop shell, the
CLI and the eval harness cannot disagree about what a capability means, and
`MockModelTransport` tests cover all three. The harness is a caller, not a
second implementation (decided 2026-09-09: a provider axis, not a second
harness).

**D2 — The profile is keyed by provider, model and base URL.** Model, because
capability is per model on OpenRouter and Ollama. Base URL, because a
user-defined entry can be repointed and a profile is about a server, not a
name.

**D3 — Four states, and `Inconclusive`.** Requirement 3's four states are
derived from the configuration plus an `Observation`. `Inconclusive` keeps a
non-result (one tool call when two were asked for) from being recorded as a
failure.

**D4 — A textual tool call is not a native one.** If the provider answers the
tool-call step with markup that `recover_textual_tool_calls` recovers, native
tool calling is `Unsupported`: recovery is a rescue, not tool calling, and the
user is warned as for any other unsupported result (O1).

**D5 — Observation narrows or informs, never widens.** Requirement 5. A user's
explicit `false` beats an observed `true`, and per O1 an observed `false` only
warns. Combined with spec 34, it means
nothing a repository controls can make Damaian use more of a provider than the
user configured.

**D6 — No probe by trial for limits.** Limits come from metadata endpoints or
stay unknown. The Ollama check is the one behavioural test, because on a
loopback endpoint it costs nothing.

**D7 — The per-model token layer is a separate spec** (proposal §5.7). This
spec records published limits and shows them; it does not consume them in
context assembly, does not add per-model keys, and does not settle
OBSERVATIONS 80. The owner can fold the layer back in; the reasons for keeping
it apart are the key syntax, the separate resolution-order decision, and that
#54 does not need it.

**D8 — #54 gets a capability slot and an extension point, not an image
probe.** The image step, `supports_image_input` and the image-token rule stay
in #54 (proposal §5.8). The probe's synthetic image answers #54 §5.2's reason
for not probing.

**D9 — The profile is not configuration.** It is a data-directory file read
into a `Config` field that no overlay can name, so the repository trust
boundary needs no new classification, and the exhaustive overlay tests show
nothing new became overridable.

**D10 — The harness keeps `forced` as its default.** Earlier live reports stay
comparable; `profile` mode is opt-in (requirement 11).

## The owner's decisions (all taken 2026-12-04)

These were open when the spec was written. O1 was decided against the
recommendation; O2–O5 were accepted as recommended; O6 resolved itself when #49
closed.

**O1 — An observed `unsupported` native-tools result produces a warning and
never changes the tool mode.** Decided 2026-12-04. The question was whether
such a result should switch the chat loop to the `DAMAIAN_COMMAND_V1` text
envelope on its own (the plan's acceptance criterion said yes; the
recommendation was to switch when the user had not set the flag). The owner's
answer: "don't let damaian switch automatically, just issue a warning. I don't
think that a model can be used with damaian efficiently if it does not support
tool calling". So: the effective `supports_native_tools` is never changed by a
profile, whether or not the user set the flag, there is no switch behind a
setting either, and the provider editor and the composer warn that this model
can't make native tool calls and that Damaian works poorly without them,
naming the probe. The text envelope remains reachable only through the user's
own `supports_native_tools=false`. A transient failure during a probe can
therefore cost a misleading warning, never a changed turn. Affects Tasks 4
and 6.

**O2 — A probe runs only when the user asks.** Accepted as recommended,
2026-12-04. On the user's click (provider editor, CLI, harness), plus a
one-line prompt in the editor after a provider or model is saved: "Test what
this model supports (7 small requests)". Never in the background, never on
launch. Affects Task 6.

**O3 — An observed context window is displayed, not packed to.** Accepted as
recommended, 2026-12-04. Spec 26's `EffectiveLimit::observed` would pack 90%
of the window, which for a 1M-token model replaces a deliberate 64k packing
budget with 900k. No probe constructs it; the per-model token spec may feed a
published window into `context_window` (the clamp) only, and amend spec 26
§5.7 then. In this spec the figure is only displayed (Task 3's data, Task 6's
editor).

**O4 — A profile is stale when the probe version changes or the base URL
differs.** Accepted as recommended, 2026-12-04. No time-based expiry: a stale
profile is shown with its age and still used until rerun, because discarding
it would silently restore the guess it replaced. Affects Tasks 1 and 6.

**O5 — Live results correct a built-in declaration only for a documented,
stable property of the model.** Accepted as recommended, 2026-12-04. If Task 8
finds a built-in model that fails a step (for example a reasoning level
OpenAI rejects for `gpt-4.1`), the built-in table is corrected when the
failure is documented and stable; transient or account-specific results stay
in the profile. Affects Task 8.

**O6 — #49's dependency. Resolved 2026-12-04.** #49 was closed as Done on
2026-12-04 with its reuse slice (requirement 4) withdrawn, and its
`Depends on:` line no longer names Phase 1 WP3. Nothing in #49 waits on this
spec, and this spec names #49 only as a cross-reference.

## Follow-ups this spec creates

- **Per-model token limits** (D7): a spec for the per-model configuration
  layer, its key syntax, the window source order and compaction threshold from
  OBSERVATIONS 80, fed by §5.4's published limits.
- **#54's image step**, added to this probe by #54 itself.
