# Spec 117 tasks

**Started:** 2026-12-04 (planned 2026-12-04)

Implementation plan for [`proposal.md`](proposal.md). The code survey, the
decisions taken while specifying (D1–D10) and the owner's decisions (O1–O6,
all taken 2026-12-04) are in [`context.md`](context.md).

## Global constraints

- One task, one session (AGENTS.md).
- **No real provider in automated tests.** Every probe test drives
  `MockModelTransport` (extended where a step needs it). A test that calls a
  real provider, or a local Ollama, is `#[ignore]` with a doc comment giving the
  exact command, the environment variables it needs (provider, model, the
  provider's key variable or a Keychain reference) and what it writes. Such
  tests use a temporary `DAMAIAN_DATA_DIR`, never the user's.
- **Security boundaries hold.**
  - The probe's requests are built from constants. It takes no repository
    argument, reads no file, assembles no context and runs no command.
  - No API key, `Authorization` header or raw response header reaches the
    profile, the audit log, stdout, stderr or the UI. Provider error text is
    passed through `SecretScanner`, then truncated, before it becomes a
    reason.
  - The profile is a data-directory file, not a configuration key. No overlay
    of any scope can write it, and every provider key stays refused from
    repository scope (spec 34). Do not add a provider key in this spec.
  - Observation never widens an explicit user setting (D5).
  - **A probe never changes the tool mode (O1).** An observed `unsupported`
    native-tools result only warns; the effective `supports_native_tools` is
    whatever the user and the built-ins say, with no automatic switch and no
    switch behind a flag. The `supports_native_tools: false` text-envelope path
    keeps working unchanged and is selected only by the user.
- **No profile, no change.** With no stored profile, every request body is
  byte-identical to today's. Each task that changes a consumer adds the
  assertion.
- **Decisions.** O1–O6 were all decided on 2026-12-04 (context.md). Build
  them as recorded there; a task that finds one unworkable stops and asks
  rather than choosing another answer.
- **Order (file overlap).** Tasks run in number order, one at a time, except
  where stated.
  - Tasks 1–3 touch only new engine modules plus `lib.rs` and `model.rs`'s
    transport trait; they can run beside any other spec's task that does not
    edit `model.rs`.
  - Task 4 edits `config.rs`, `model.rs`, `edit.rs` and one line in
    `chat/turn_request.rs`. It never runs beside a task of another spec that
    edits `config.rs` or `chat/` (spec 37, spec 52 Task 1-class work); the
    README's pairing rule applies.
  - Task 5 edits `crates/damaian-cli/src/main.rs`: not beside spec 52 Task 6
    (`damaian mcp-serve`), which edits the same file.
  - Task 6 edits `app.js` and `style.css`: not beside spec 37 Task 6 or spec
    52 Task 7, or any task holding those files.
  - Task 7 touches only `crates/eval-harness`.
  - Task 8 is the owner's live run and close-out; it needs credentials and runs
    last.
- **Checks:** scoped checks per task, listed in each task, plus
  `scripts/quality-gate.sh fmt node lint typos deny` and
  `npm run specs:check -- --strict`. The workspace clippy and test suite stay
  with CI (AGENTS.md).
- **UI changes** are checked in the running app with
  `serves_the_ui_for_manual_inspection` on its own port
  (`DAMAIAN_UI_INSPECTION_PORT`, never 4765) and its own data directory,
  stopped by PID. Never write to the user's data directory.

| Task | State | Durable result |
|---|---|---|
| 1 · Capability profile and store (req 3, 9; D2, D3, D9; O4) | Done | New engine module `provider_capabilities.rs`: `Capability`, `Observation`, a private `Reason`, `PublishedLimits`, `ModelCapabilityProfile`, the derived `CapabilityState`, and `CapabilityStore`. The store writes `<data_dir>/provider-capabilities.json` atomically through `shared_file::write_replacing`, refuses an unknown file version, and keys by normalised `(provider, model, base_url)`; `ModelCapabilityProfile::is_stale` follows O4. `Config::provider_capabilities` is filled by `load_scoped` from the final `data_dir` and has no overlay entry, with the reason recorded at `classify_overlay_fields!`. Reasons are redacted by `SecretScanner` then cut to 300 chars at construction, and deserialisation re-sanitises. Deviations: a private `Reason` newtype makes the redaction impossible to bypass; duplicate keys collapse on load; `Inconclusive` derives as `Unknown` (its reason stays on `Observation::reason()`). Owner review fix: a corrupt or newer-version profile no longer fails `Config::load_scoped`; the loader treats it as an empty store and records the clear message in `RepositoryConfigReport::warnings` (never stdout), and `CapabilityStore::save` refuses to overwrite a file whose version is newer than the running build. **For Task 6:** nothing reads `RepositoryConfigReport::warnings` yet, so the ignored-profile warning is not visible anywhere; the provider editor should show it. Scoped checks passed: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`; `cargo nextest run -p workspace-engine --test provider_capabilities --test repository_config_trust` (69 passed); `cargo nextest run -p workspace-engine --lib config::` (8 passed); `scripts/quality-gate.sh fmt node lint typos deny`; `npm run specs:check -- --strict`. Workspace clippy and tests are left to CI. |
| 2 · The probe over `ModelTransport` (req 1, 6, 7; D1, D4) | Done | New engine module `provider_probe.rs`: `PROBE_VERSION: u32 = 1`, `PROBE_TOKEN`, the public `probe(provider, model, base_url, &mut transport, &Config)` and `ProbeStep` (one variant per capability; `ProbeStep::ALL` seeds every capability `NotTested` and `capability()` maps each to its `Capability`, so #54 adds a variant). It drives `OpenAICompatibleAdapter` over a private `ProbeTransport` wrapper that borrows the caller's transport and captures the last raw body, so request building, streaming, textual recovery and spec 19's two-pass usage logic stay the product's. Five requests: Connect/Streaming/Usage share one SSE call; the native tool step offers only `probe_echo` with a fixed token; the replay carries the call, its result and `reasoning_content`; the parallel step asks for two calls; the effort step sends the cheapest level `supported_reasoning_levels` offers. A 401/403 records `Connect: Unsupported("authentication failed")` and stops after one request; every other failure is recorded and the run continues. A recovered textual call is `NativeToolCall: Unsupported("answered with a textual tool call")` and is not replayed (D4); one call when two were asked for is `Inconclusive`; a tool response with no reasoning is `Inconclusive`; an effort failure naming `reasoning_effort` is `Unsupported`, any other effort failure `Inconclusive`. `base_url` is stored normalised; `probed_at` is RFC 3339 via the existing `external_reference::format_utc_timestamp` (visibility widened to `pub(crate)`); `damaian_version` is `CARGO_PKG_VERSION`. Deviations: `probe` takes `&mut T` rather than `T` so tests can inspect `MockModelTransport::requests`, which the private wrapper makes possible without adding a `ModelTransport` impl for `&mut T`; `config` is deliberately not read (an observation must not be shaped by the declaration it checks) and is documented as the shared caller entry point; `model.rs` was not touched. The no-repository test proves the fixed bodies by two byte-identical runs (with a sentinel fixture and without) rather than a literal body snapshot. Tests (10 passed, 1 ignored live): every step observed (all 8, 5 requests); auth stops after Connect; rejected `tools` leaves replay `NotTested`; textual call `Unsupported`; one-for-two `Inconclusive`; effort 400 `Unsupported`; reasoning returned and replayed `Observed` (the replay body carries `reasoning_content`); `ProbeStep`/`Capability` coverage; no repository content and identical fixed bodies; a sentinel bearer key redacted from the profile JSON and every reason. Scoped checks passed: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`; `cargo nextest run -p workspace-engine --test provider_probe --locked` (10 passed, 1 ignored); `scripts/quality-gate.sh fmt node lint typos deny`; `npm run specs:check -- --strict`. The full seven-check gate passed in CI on 2026-12-06. |
| 3 · Published limits and the Ollama check (req 1, 10; D6) | Done | `ModelTransport::fetch_metadata(&MetadataRequest) -> Option<String>` defaults to `None`; `MetadataRequest::{OpenRouterModels, OllamaShow}`. `CurlModelTransport` performs the GET/POST over `--config -`, so the key never reaches argv, with `--fail` and a short metadata timeout; `MockModelTransport` gains `metadata_response` and `metadata_requests` so tests can inspect the endpoint choice. `provider_probe` reads OpenRouter `/api/v1/models` (`context_length`, `top_provider.max_completion_tokens` for the named model) and Ollama `/api/show` (`model_info.*.context_length`, `parameters num_ctx`). Unknown/missing fields stay `None`, never zero. On a loopback base URL whose `/api/show` answered, one over-length request carries a fixed marker at the start and a question at the end; a clamped `prompt_tokens` below the estimate or a missing marker records silent truncation at the effective `num_ctx` (Ollama's documented 4096 default when none is set), a provider error records `Inconclusive`. Tests cover both parsers, unknown shapes, loopback/answered gating, and clamped-count truncation. Two `#[ignore]`d live tests run against a local Ollama and OpenRouter's models endpoint. Deviations: the truncation outcome is a typed `PublishedLimits::truncation: Option<TruncationCheck>` (`NotTruncated { estimated_tokens }`, `TruncatedSilently { limit }`, `Inconclusive { reason }`, serialised with an `outcome` tag and omitted when absent), which touches `provider_capabilities.rs` outside the task's file list, and `provider_probe::ollama_truncation_warning` reads it for Task 6. The first version wrote the outcome as a sentence into `source` and found it again by matching `truncated silently at`; the owner's review on 2026-12-11 replaced that, because a persisted fact must not depend on wording, and added `an_over_length_request_that_errors_is_inconclusive_and_warns_nothing`; `parse_openrouter_limits` is public only so the ignored live test can parse without a completion; the Ollama default is 4096 because the FAQ documents that lower bound and a larger VRAM-tiered runtime window only makes a no-truncation result safer. Scoped checks passed: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`; `cargo nextest run -p workspace-engine --test provider_probe --locked` (17 passed, 3 ignored); `cargo nextest run -p workspace-engine --lib model:: --locked` (89 passed); `scripts/quality-gate.sh fmt node lint typos` and `npm run specs:check -- --strict` passed. `cargo deny check` fails only on new RUSTSEC-2026-0649 and RUSTSEC-2026-0650 advisories against `serde_json 1.0.150`; `Cargo.lock` is untouched, so this is pre-existing and left for a dependency update. After rebasing onto main and the review fix: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`; `cargo nextest run -p workspace-engine --locked` (3098 passed, 36 skipped, before the fix); `cargo nextest run -p workspace-engine --test provider_probe --test provider_capabilities` (31 passed, 3 skipped, after it). Workspace clippy and tests are left to CI. The full seven-check gate passed in CI on 2026-12-11 (the Quality run on the merged Task 3s, with the owner's review fixes). |
| 4 · Use the profile: native-tools warning, effort, usage (req 4, 5, 8; D5; O1) | Done 2026-12-23 | `Config` gains `native_tools_warning()` (`Option<String>` with the exact warning sentence, the probe date and the redacted reason; warning only, `supports_native_tools()` untouched and never reads the profile), `request_reasoning_level()` (`None` for an `Unsupported` `ReasoningEffort` profile, otherwise `model_reasoning_level`), `offered_reasoning_levels()` (always `default` first, then the provider table, or only `default` when effort is unsupported), `stored_usage_reporting(provider, model)` (only `Observed` → `Some(true)` and `Unsupported` → `Some(false)`; `Inconclusive`/`NotTested`/absent → `None`), and `openai_compatible_adapter(transport)`. `image_input` now uses the same private `capability_profile`/`provider_base_url` helper (active `model_base_url` for the active provider, provider `base_url` otherwise) with behaviour unchanged. `chat/turn_request.rs` and `edit.rs` call `request_reasoning_level()`. `OpenAICompatibleAdapter::with_capability_profile(config)` seeds `supports_usage` from a conclusive stored observation; `Config::openai_compatible_adapter` builds the adapter through it and every product construction path now calls it so the provider, model and base URL are the ones the adapter really serves: CLI (`ask`, `propose-edit`, `cli_model_adapter`), desktop shell (`chat_model_adapter`, fallback adapter, `resume_chat_command`, `edit_api`) and the eval live runner. The probe still constructs its adapter directly with `with_provider`, so it is never seeded. Deviations: files outside the task's list were edited for seeding — `crates/damaian-cli/src/main.rs`, `crates/desktop-shell/src/{turn_api.rs,edit_api.rs,lib.rs}`, `crates/eval-harness/src/runner.rs` (the eval deterministic tier does not use the live adapter, so it is unchanged). No new configuration key. Tests in `crates/workspace-engine/tests/provider_capabilities.rs` cover no-profile byte-identical native-tools, envelope and effort bodies; the unsupported native-tools warning with the flag unset and explicit user `true`, unchanged `supports_native_tools` and identical body; observed/inconclusive native tools warn nothing and explicit user `false` stays false; unsupported effort drops the effort field and offers only `default` (inconclusive/observed/untested and another model or base URL do not narrow; the active `model_base_url` is used); a repository overlay cannot change or forge profile decisions. Unit tests in `model.rs` cover seeding through the real `Config::openai_compatible_adapter` construction path (`Unsupported` → no `stream_options`, one request; `Inconclusive`/`NotTested`/absent seed nothing). **For Task 5:** build the probe's own adapter directly as `provider_probe::probe` does; do not seed the probe. **For Task 6:** serve `Config::offered_reasoning_levels()` and `Config::native_tools_warning()`; the warning string carries the date and reason, and the UI adds how to rerun. Scoped checks passed: `cargo clippy -p workspace-engine -p damaian-cli -p desktop-shell -p eval-harness --all-targets --locked -- -D warnings`; `cargo nextest run -p workspace-engine --lib --locked` (883 passed, 6 skipped); `cargo nextest run -p workspace-engine --test provider_capabilities --test repository_config_trust --locked` (88 passed); `cargo nextest run -p damaian-cli --locked` (28 passed); `cargo nextest run -p desktop-shell --locked` (422 passed, 28 skipped; no flaky rerun needed); `cargo nextest run -p eval-harness --locked` (151 passed, 2 skipped); `cargo run -p eval-harness -- run --tier deterministic` (all scenarios pass); `scripts/quality-gate.sh fmt node lint typos deny` (all ok, after `npm ci`); `npm run specs:check -- --strict`. Workspace clippy and tests are left to CI. Review fixes, 2026-12-23: the plan named two places that copy `model_reasoning_level` into a request, but `desktop-shell/src/git_api.rs` (commit-message drafts) is a third, and now calls `request_reasoning_level()` too, with a test that failed first; `a_real_turn_and_a_real_edit_send_no_effort_to_a_model_that_rejects_it` checks the request the adapter receives from a chat turn and an edit, because the first tests built their own body and would have passed with either call undone. |
| 5 · `damaian provider-check` and the audit event (req 2, 7) | Done 2026-12-24 | **Landed:** the command in a new `crates/damaian-cli/src/provider_check.rs`; `provider_probe::run_provider_test` (the probe plus its one `provider_probe_run` audit event) and `store_provider_test` (reads the file again under a lock, then saves); `Capability::as_str`, `Observation::as_str`, `ModelCapabilityProfile::observation`, `url_host`, and `Config::capability_profile` made public. **Deviations** (proposal §5.6): a run that never connected is not saved, because its failures would replace an earlier result and could start a false native-tools warning; the image step runs by itself when the stored profile has an image result; `--key-env` was added, because the CLI does not read the Keychain and the command would be unusable with a key kept there; an unknown option or a missing value is refused, so a typing mistake cannot start a paid run. The audit event has no reasons, since they are provider text. **Tests:** `crates/damaian-cli/tests/provider_check.rs` (7) runs the real binary and `curl` against a stub on an ephemeral loopback port, because one `DAMAIAN_MOCK_MODEL_RESPONSE` cannot express the sequence; four more in `tests/provider_probe.rs`. **For Task 6:** call `run_provider_test` and `store_provider_test`; the second returns `false` when nothing was saved, and the editor should say so. After a save the running shell's `Config` has to be loaded again, or updated with `provider_capabilities.upsert`. **Checks:** clippy for `workspace-engine`, `damaian-cli` and `desktop-shell` is clean; the 322 tests of the CLI crate and of the engine areas touched (probe, profiles, images, config, repository trust, web diagnostics, model) pass; the fast checks and `specs:check -- --strict` pass. The workspace clippy and test suite are left to CI. Not run against a real provider. |
| 6 · Desktop test button and composer levels (req 2, 4; O2, O4) | Done 2026-12-30 | **Landed:** a new `provider_test_api.rs`. `POST /api/provider-test` makes the form's provider, model and base URL active in memory only, resolves the key (typed in the form, else the editor's Keychain/environment path), and runs `run_provider_test` and `store_provider_test`. `GET /api/model-support` sends nothing and answers the offered effort levels, the native-tools warning, the stored result, its staleness and an ignored result file. Limits: 120 s per request, 5 minutes per run; three connection failures before any answer end the attempts; one test at a time in the shell process (409). The key is replaced by `[redacted]` in provider answers and errors before the probe reads them, and an unset key reference is not repeated in the error. The editor has a model selector, the image checkbox, the button, the cost line, one row per capability, age and *stale*, warnings, and published beside configured limits. The composer takes its levels from the shell (`providerReasoningLevels` is gone) and shows the warning with a **Test again…** button. **Test this model…** appears beside the reason when an image is refused; it opens the editor on that model with the image checkbox ticked and focused, and starts nothing. A finished test refreshes the levels, the warning and the image permission, so no restart is needed. **Deviations:** the routes are in their own module and test file, not in `config_api.rs` and `tests.rs`, and `lib.rs` dispatches them; a run that reached the 5-minute limit is not saved, because the steps it never sent would be stored as failures; a run that never connected shows only its Connection row. **Tests:** `provider_test_route_tests.rs` (10). **Checked in the running page** against a local stand-in server, at 1211 and 760 px: every row state, a refused key, an unreachable address, rerun, a double click, Settings closed during a run, a stale result, effort levels before and after, the warning in both places, published limits, and an image refused before the test and accepted after it, by keyboard. The key was in none of the files written. **Not checked:** a real provider, a key kept in the Keychain, the packaged app, and the Ollama truncation warning in the page. **Checks:** clippy for `desktop-shell`; `cargo nextest run -p desktop-shell --locked` (610 passed, 39 skipped; outside the command sandbox); `node --check`, `npm run lint:web`, the fast checks and `specs:check -- --strict`. The workspace clippy and test suite are left to CI. **For Task 8:** run the test from Settings for each real provider with the image box ticked, once with a Keychain key; `docs/USER_GUIDE.md` describes the button ("Testing what a model supports") and `docs/TROUBLESHOOTING.md` the image test; the profile file, the Ollama warning and the rest of the troubleshooting text are left, and the changelog is unchanged. Review, 2026-12-30: the image checkbox is now ticked when the user comes from a refused image, because the test skipped the very question they came with. |
| 7 · Eval harness provider axis (req 11; D10) | Done 2026-12-30 | **Landed:** `damaian-eval probe` in `main.rs` (`runner::probe`): reads `DAMAIAN_EVAL_PROVIDER` and `DAMAIAN_EVAL_MODEL` through the same refusal as the live tier (`eval_target`), probes into a fresh temporary evaluation data directory with `run_provider_test`, stores the profile there with `store_provider_test` when Connect was observed, prints the profile JSON to stdout, and exits non-zero when it did not connect. `DAMAIAN_EVAL_CAPABILITIES=forced|profile` (`CapabilityMode::parse`/`from_env`): unset or `forced` returns today's `live_config` unchanged; `profile` builds the provider's declared entry through `apply_model_provider_defaults` and the profiles in the data directory (`profile_config`), probing first into the scenario's data directory in `run_live` and refusing to run when Connect was not observed; any other value is refused. `RunRecord` gains `capabilities: CapabilitySet { mode, probeVersion?, effort, warnings }` beside `native_tools`; `effort` is the configured level or `omitted` when the profile marks effort unsupported, and warnings carry `Config::native_tools_warning()` plus the Ollama truncation warning where present. The deterministic tier records mode `forced` and no probe version; `report::to_text` prints `capabilities: ...` in the header (distinct sets joined if a hand-built report mixes them). **Tests:** in `tests/harness.rs` `forced_mode_is_the_existing_live_config` compares the full `Config` equal to `live_config` and pins its entry fields; `profile_mode_keeps_declared_native_tools_and_records_the_warning` stores a mock profile marking native tools and effort unsupported, asserts declared native tools and the warning on the config, the record JSON and the report header; `an_unknown_capability_mode_is_refused`; `the_probe_refuses_without_the_variables`; one `#[ignore]`d live test `probe_and_profile_mode_run_against_a_real_provider` with its command and data-directory note in the doc comment (not run). **Deviations:** `damaian-eval` has no report file, so "writes the profile JSON beside the report" is implemented as profile JSON on stdout plus the engine's profile file under the temporary run data directory (path on stderr); the probe keeps the live tier's API-key variable requirement (no loopback exception added here). `profile` mode's probe runs before the scenario overlay and uses the declared entry, not a user config file (the eval live tier never loaded user config). **Checks:** `cargo fmt --all -- --check`; `cargo clippy -p eval-harness --all-targets --locked -- -D warnings`; `cargo nextest run -p eval-harness --locked` (157 passed, 3 skipped); `cargo run -p eval-harness -- run --tier deterministic` (exit 0, all scenarios pass); `typos`; `npm run -s specs:check` (passed). Workspace clippy and tests are left to CI. **For Task 8:** run `damaian-eval probe` and a live-tier scenario with `DAMAIAN_EVAL_CAPABILITIES=profile` (unset is forced) against each real provider; the ignored test `probe_and_profile_mode_run_against_a_real_provider` runs both via `cargo test -p eval-harness --locked -- --ignored probe_and_profile_mode`, needs the provider's API-key variable and `DAMAIAN_EVAL_SCENARIO` optionally, and writes only to temporary harness data directories. |
| 8 · Live runs, documentation and close-out (req 12; O5) | Not started | |

**CI (2026-12-24):** the full seven-check gate passed in CI on 2026-12-24 for the
`main` push that contains Tasks 1 to 5 (Quality run 51564105303). Rows above that
leave the workspace checks to CI were written before that run.

## Task 1 · Capability profile and store (req 3, 9; D2, D3, D9; O4)

- [x] New module `crates/workspace-engine/src/provider_capabilities.rs`:
      `Capability` (proposal §5.1, `#[non_exhaustive]` is **not** used: a new
      variant must be handled everywhere), `Observation`
      (`Observed`, `Unsupported { reason }`, `Inconclusive { reason }`,
      `NotTested`), `ModelCapabilityProfile` and `PublishedLimits`, serde
      camelCase.
- [x] A derived view: `CapabilityState::{Declared, Observed, Unsupported,
      Unknown}` from a profile entry plus the configuration's declared value,
      so callers never re-derive the four states.
- [x] Store: `<data_dir>/provider-capabilities.json`,
      `{ "version": 1, "profiles": [...] }`, keyed by `(provider, model,
      base_url)` with the base URL normalised the way `CurlModelTransport`
      normalises it (trailing `/` and `/v1`). Atomic write (temp file and
      rename). Load tolerates a missing file (no profiles) and refuses an
      unknown `version` with a clear error rather than guessing.
- [x] Reasons are redacted with `SecretScanner` and truncated to 300 chars at
      construction, so no caller can store an unredacted reason.
- [x] Staleness (O4): `is_stale(current_probe_version)`; a
      profile for a different base URL is not returned by a lookup at all.
- [x] `Config` gains a field holding the loaded profiles, filled by the loader
      from `data_dir`, absent from `ConfigOverlay`; a comment at the overlay
      classification says why it has no entry. The existing exhaustive overlay
      and repository-weakening tests still pass unchanged.
- [x] Tests: round trip; atomic write leaves the old file on a failed write;
      lookup by all three key parts; a changed base URL misses; a newer probe
      version marks stale; an unknown file version is refused; a reason
      containing a seeded secret is stored redacted; the derived state for each
      of the four cases.

Files: `crates/workspace-engine/src/{provider_capabilities.rs,lib.rs,config.rs}`
(the loader and the new field only),
`crates/workspace-engine/tests/provider_capabilities.rs` (new).
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test provider_capabilities --test repository_config_trust`.

## Task 2 · The probe over `ModelTransport` (req 1, 6, 7; D1, D4)

- [x] New module `crates/workspace-engine/src/provider_probe.rs`:
      `probe(provider, model, base_url, transport, &Config) -> ModelCapabilityProfile`,
      driving `OpenAICompatibleAdapter` so request building, streaming,
      textual-call recovery and spec 19's usage logic are the product's own.
      `PROBE_VERSION: u32 = 1`.
- [x] The steps of proposal §5.2, in order, each a fixed prompt constant and a
      fixed `max_tokens`. `probe_echo` is the only tool offered. A 401/403 at
      Connect stops the run with `Unsupported("authentication failed")`; every
      other failed step is recorded and the run continues.
- [x] D4: a tool call recovered from text is `NativeToolCall: Unsupported`
      with the reason "answered with a textual tool call".
- [x] One `ProbeStep` enum lists the steps and maps each to its `Capability`,
      so #54 adds its image step by adding a variant (proposal §5.8).
- [x] Tests, all on `MockModelTransport` sequences (one per step outcome):
      every step observed; auth failure stops after Connect; a provider that
      rejects `tools` gives `NativeToolCall: Unsupported` and
      `ToolResultReplay: NotTested`; a textual call is `Unsupported`; one call
      for two is `Inconclusive`; a 400 naming `reasoning_effort` is
      `Unsupported`; reasoning returned and accepted on replay is `Observed`.
- [x] **No repository content (req 6):** a test opens a fixture repository
      containing a sentinel string, runs the probe, and asserts no recorded
      request body contains it and every body is one of the probe's fixed
      bodies (snapshot).
- [x] **No credentials (req 7):** a test with a sentinel key asserts the key
      is absent from the profile JSON and from every reason.
- [x] An `#[ignore]`d test `probe_runs_against_a_real_provider`, doc comment
      giving the command (`DAMAIAN_PROBE_PROVIDER`, `DAMAIAN_PROBE_MODEL`, the
      provider's key variable, a temporary `DAMAIAN_DATA_DIR`).

Files: `crates/workspace-engine/src/{provider_probe.rs,lib.rs}`,
`crates/workspace-engine/src/model.rs` (only if `MockModelTransport` needs a
new response shape; none was needed), `crates/workspace-engine/tests/provider_probe.rs`
(new), `crates/workspace-engine/src/external_reference.rs` (the timestamp
helper's visibility only).
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test provider_probe`.

## Task 3 · Published limits and the Ollama check (req 1, 10; D6)

- [x] `ModelTransport` gains a default method for one metadata request (a GET
      or Ollama's `POST /api/show`) returning `Option<String>`; the default is
      `None`, so existing transports and tests are unaffected.
      `CurlModelTransport` implements it with the same key handling as
      `send`; `MockModelTransport` answers it from a configured body.
- [x] Parsers: OpenRouter `/api/v1/models` (`context_length`,
      `top_provider.max_completion_tokens` for the model) and Ollama
      `/api/show` (context length from `model_info`, `num_ctx` from
      `parameters`). Unknown shapes leave the limits unknown, never zero.
- [x] The Ollama truncation check of proposal §5.5, only when the base URL is
      loopback and `/api/show` answered. Records `Observed`, `Unsupported`
      (truncates silently, with the limit), or `Inconclusive`.
- [x] Tests on the mock: each parser against a recorded body (bodies checked
      into the test, trimmed to the fields read); an unparsable body leaves
      limits unknown; the truncation check never runs against a non-loopback
      URL; a clamped prompt-token count is reported as truncation.
- [x] An `#[ignore]`d test against a local Ollama (doc comment: install a
      small model, the command, the expected output), and one against
      OpenRouter's models endpoint.

Files: `crates/workspace-engine/src/{model.rs,provider_probe.rs}`,
`crates/workspace-engine/tests/provider_probe.rs`.
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test provider_probe`;
`cargo nextest run -p workspace-engine --lib model::`.

## Task 4 · Use the profile: native-tools warning, effort, usage (req 4, 5, 8; D5; O1)

- [x] Native tools, warning only (O1). `Config::supports_native_tools()` is
      **not changed** and does not read the profile; there is no automatic
      switch and no switch behind a flag. A new `Config` method returns the
      native-tools warning for the active provider and model when the profile
      marks `NativeToolCall` unsupported: "This model can't make native tool
      calls. Damaian works poorly without them.", plus the probe's date and
      reason. Task 6 shows it; nothing in `chat/` reads it.
- [x] A `Config` resolver for the reasoning level to send: `None` when the
      profile marks `ReasoningEffort` unsupported for the active model,
      otherwise today's level. `chat/turn_request.rs` and `edit.rs` call it
      instead of cloning `model_reasoning_level`.
- [x] A `Config` method for the levels to offer (the provider table, or only
      `default` when the profile says unsupported), for Task 6 to serve.
- [x] `OpenAICompatibleAdapter` construction seeds `supports_usage` from the
      profile where one exists; nothing writes back from a live call.
- [x] Tests: no profile → request bodies byte-identical to today's for a
      native-tools turn, an envelope turn and an effort turn; **an
      `Unsupported` native-tools profile leaves the effective
      `supports_native_tools` unchanged** (both with the flag unset and with
      an explicit user `true`), the turn's request body is byte-identical to
      the no-profile body, and the warning method returns the warning; an
      `Observed` profile returns no warning; an explicit user `false` with an
      `Observed` profile stays `false`; an unsupported effort → no effort
      field; a stored usage
      observation of `false` → no `stream_options` on the first call and no
      extra probe request; a repository overlay cannot change any of it.

Files: `crates/workspace-engine/src/{config.rs,model.rs,edit.rs,chat/turn_request.rs}`,
tests beside them or in `tests/provider_capabilities.rs`.
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --lib`;
`cargo nextest run -p workspace-engine --test provider_capabilities --test repository_config_trust`;
`cargo run -p eval-harness -- run --tier deterministic` (the deterministic
tier's mock provider has no profile, so every scenario must be unchanged).

## Task 5 · `damaian provider-check` and the audit event (req 2, 7)

- [x] `damaian provider-check [--provider <id>] [--model <name>]`: defaults to
      the active provider and model, resolves the key the way the CLI's live
      path does (a loopback endpoint may have none), runs the probe, stores the
      profile, prints one line per capability (state and reason) and the
      published limits, exits non-zero when Connect fails. `--help` says it
      sends up to seven small billed requests and no repository content.
- [x] One `provider_probe_run` audit event per run, written by the engine (so
      Task 6 gets it too): provider, model, base-URL host only, probe version,
      each capability's state. No key, header, prompt or body.
- [x] Tests: the CLI over a mock transport (the existing CLI test seam, or
      `DAMAIAN_MOCK_MODEL_RESPONSE` if it can express the sequence) prints the
      table and stores the profile; the audit event carries the fields and a
      sentinel key appears nowhere in stdout, stderr, the audit log or the
      profile.
- [x] Offer #54's image step (its Task 3 is Done and left this to this task):
      `--image` runs `probe_with_options` with `ProbeOptions { image: true }`.
      Storing a run without the step replaces the whole profile, so it would
      erase an earlier image result: run the step by default when the stored
      profile has one, or keep that result. The help text's request count
      rises by two with `--image`. Record it in both tasks.md files.

Files: `crates/damaian-cli/src/main.rs` and its tests,
`crates/workspace-engine/src/provider_probe.rs` (the audit call).
Checks: `cargo clippy -p damaian-cli -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p damaian-cli`;
`cargo nextest run -p workspace-engine --test provider_probe`.

## Task 6 · Desktop test button and composer levels (req 2, 4; O2, O4)

- [x] `POST /api/provider-test` (`routes.rs`, `config_api.rs`), modelled on
      `/api/mcp-test`: builds the provider from the form, resolves the key with
      the editor's existing Keychain/environment path, runs the probe with no
      session, stores the profile and returns it. Timeout per step; the whole
      run is bounded.
- [x] Provider editor: a **Test** button and, before the first run, the cost
      line from O2. One row per capability: state, reason, and where a
      declaration disagrees with the observation, the native-tools warning or
      what Damaian now does (proposal §5.6). No row offers to change the tool
      mode. The profile's age, and *stale* per O4. Rerunnable. The published
      limits shown beside the configured ones (display only, O3).
- [x] A checkbox beside **Test** runs #54's image step (its Task 3 is Done and
      left this to this task), on by default when the provider declares
      `supports_image_input: true` or the stored profile already has an image
      result, which a run without the step would erase.
- [x] The composer's effort menu reads the offered levels from the server
      (Task 4's method) instead of `providerReasoningLevels`; the table in
      `app.js` is removed, so the two cannot disagree.
- [x] The native-tools warning (O1, Task 4's method) in the provider editor
      and in the composer while the active model has one: this model can't
      make native tool calls and Damaian works poorly without them, naming
      the probe, its date and how to rerun it. It changes nothing about how
      turns call tools.
- [x] Tests: the route over a mock transport returns the profile and stores
      it; a sentinel key never appears in the response; the levels endpoint
      returns only `default` for an unsupported model; the warning is served for
      a model whose profile marks native tools unsupported. Manual check in the
      running app (inspection harness, own port and data directory): the
      button, the rows, rerun, a stale profile, the composer levels, the
      native-tools warning in both places.

Files: `crates/desktop-shell/src/{routes.rs,config_api.rs,tests.rs}`,
`crates/desktop-shell/static/{app.js,index.html,style.css}`.
Checks: `cargo clippy -p desktop-shell --all-targets --locked -- -D warnings`;
`cargo nextest run -p desktop-shell`; `node --check crates/desktop-shell/static/app.js`;
`npm run lint:web`.

## Task 7 · Eval harness provider axis (req 11; D10)

- [x] `damaian-eval probe`: reads `DAMAIAN_EVAL_PROVIDER` and
      `DAMAIAN_EVAL_MODEL`, refuses without them exactly as the live tier
      does, runs the engine probe into the run's data directory and writes the
      profile JSON beside the report.
- [x] `DAMAIAN_EVAL_CAPABILITIES=forced|profile` on the live tier. `forced`
      (default) is today's `live_config`. `profile` builds the configuration
      from the provider's declared entry, probes first, and resolves
      capabilities through that profile. Anything else is refused.
- [x] `RunRecord` gains the capability set: mode, probe version, the effort
      decision and any warnings it produced, beside `native_tools`;
      the report prints it in the header.
- [x] Tests without credentials: `profile` mode with a stored mock profile
      marking native tools unsupported keeps the provider's declared native
      tools and records the warning; `forced` mode is byte-identical to
      today's `live_config`; an unknown mode is refused; `probe` refuses without the variables. One
      `#[ignore]`d test runs `probe` and one scenario in `profile` mode against
      a real provider, doc comment giving the command.

Files: `crates/eval-harness/src/{main.rs,runner.rs,record.rs,report.rs}`,
`crates/eval-harness/tests/harness.rs`.
Checks: `cargo clippy -p eval-harness --all-targets --locked -- -D warnings`;
`cargo nextest run -p eval-harness`;
`cargo run -p eval-harness -- run --tier deterministic`.

## Task 8 · Live runs, documentation and close-out (req 12; O5)

The owner runs the live parts; they need credentials and spend money.

- [ ] Run `damaian provider-check` against: DeepSeek (`deepseek-v4-flash`,
      `deepseek-v4-pro`); OpenRouter (at least one Anthropic, one OpenAI and
      one DeepSeek upstream model); OpenAI's own API (`gpt-4.1`, `o4-mini`);
      local Ollama with a model that supports tools; Ollama Cloud
      (`https://ollama.com`, the owner's key, at least one model that supports
      tools; added 2026-12-11). Record each table in proposal §7, including
      whether Ollama Cloud answers `/api/show` with published limits.
- [ ] Run one live-tier scenario in `profile` mode for each provider, and
      record OpenAI's usage figures against spec 19's estimate (spec 19's
      outstanding measurement; update its §7 and its README row).
- [ ] Record whether Ollama truncates silently at `num_ctx`, and at what size.
- [ ] Apply O5's answer to any built-in declaration the runs showed wrong,
      with the evidence in proposal §7.
- [ ] Docs: `docs/USER_GUIDE.md` (testing a provider, the rows, the cost),
      `docs/TROUBLESHOOTING.md` (the profile file, rerunning, staleness, the
      native-tools and Ollama warnings), `docs/CONFIGURATION.md` (a profile
      can drop a rejected effort field and warn about native tools, never
      changes the tool mode; no new key).
- [ ] Close-out per AGENTS.md "When a spec becomes Done": this spec's status
      lines, README row and **What to build next**, the `Depends on:` lines
      naming this spec (#54), CHANGELOG `Unreleased`, and
      `npm run specs:check -- --strict`.

Files: `docs/specs/117_provider_capability_validation/`, `docs/specs/README.md`,
`docs/specs/54_image_input/`, `docs/specs/19_token_and_cost_accounting/`,
`docs/{USER_GUIDE.md,TROUBLESHOOTING.md,CONFIGURATION.md}`, `CHANGELOG.md`,
and `config.rs` only if O5 changes a built-in.
Checks: the ignored live tests run by hand; `scripts/quality-gate.sh fmt node lint typos deny`;
`npm run specs:check -- --strict`; the full gate on CI.
