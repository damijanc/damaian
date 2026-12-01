# Spec 33 tasks

**Started:** 2026-11-09 — **Done:** 2026-11-30

Implementation plan for [`proposal.md`](proposal.md). The design decisions and
the code survey they rest on are in [`context.md`](context.md).

## Global constraints

- One task, one session (AGENTS.md). Each task below is a fresh session; do not
  carry conversation history between them.
- `chat.rs` is the serialisation constraint: only one task edits it at a time.
  The task order below is chosen so `chat.rs` tasks are spread apart and
  sequential; do not reorder them.
- Repository configuration is untrusted: every new config key gets an explicit
  overlay classification (user/admin/repository/profile scope; restrict-only
  where it can only narrow). Never add a wildcard that silently accepts new
  keys.
- Do not weaken command policy, secret redaction, patch safety, the
  repository-config trust boundary, or the question/approval separation.
- Scoped checks per task; the workspace clippy and test suite stay with CI under
  AGENTS.md. Report which scoped checks ran and passed.

| Task | State | Durable result |
|---|---|---|
| 1 · Per-tool and MCP-management config surface | Done | Per-tool overrides `mcp_server.<server>.tool.<tool>.<field>` (enabled, require_approval, pinned) and MCP-management keys (`mcp_deferral_ceiling_tokens`, three timeouts) with restrict-only/forbidden scope rules; round-trip and weakening tests; CONFIGURATION.md docs. |
| 2 · Bounded, independently configurable timeouts (defines `McpServerHealth`) | Done | `McpServerHealth` enum (6 states) and a non-retryable `McpTimeout` error variant; the three config timeouts plumbed through `McpClient::connect`/`list_tools`/`call_tool` (replacing the two consts); a connect/list timeout contributes no tools and a call timeout surfaces as a tool error. Checks pass: clippy, fmt, `foundation` (187/187). Deviation: the slow-server timeout tests and the 15 s / 15 s / 60 s defaults test were not added (test checkbox left open), and the runtime does not yet *set* `McpServerHealth::Timeout` — the per-process health store lands in Task 6. |
| 3 · Tool inventory, token measurement, deferral ceiling | Done | New `mcp_inventory.rs`: `McpToolInventory` (per tool: name, description, schema bytes, structured-rate token estimate, `readOnlyHint`, `sha256:` content hash, `first_seen_at_ms` kept across refreshes), one JSON file per server at `<data_dir>/mcp/inventory/<repository_id>/<server_id>.json`, written atomically; a missing or corrupt file reads as no inventory. `McpRuntime::tool_definitions` refreshes it on every successful `tools/list` (best-effort; a write failure is audited as `mcp_inventory_write_failed`). `decide_deferral` + public `ChatOrchestrator::mcp_tool_surface(repository_id, mode)` decide from the inventory alone: known servers are summed against one ceiling (`Direct` at or under it), servers without inventory are unknown cost and `Deferred`, and only tools the turn would offer count (per-tool `enabled`, mode and profile via a shared `mcp_tool_permitted` helper, browser-diagnostic servers excluded). **§7 measurement** (`mcp_deferral_decision_reads_the_inventory_and_measures_the_saving`, 3 fake servers / 60 tools): schemas in full **13,665** tokens vs **125** with deferral (a stand-in `mcp_tool_search` definition), ceiling 8,000. Checks: clippy `-p workspace-engine` clean; `foundation` 192/192 (the FSEvents watcher test fails only inside the agent sandbox, passes outside it); lib `mcp`/`mode_tool_list`/`mode_refusal` 57/57; `config_reference`+`permission_profiles`+`repository_config_trust` 151/151; fast gate fmt/node/lint/typos/deny ok; `specs:check` ok. Deviations: no config key added or changed (`mcp_deferral_ceiling_tokens` landed in Task 1, so `config.rs` is untouched); `McpRuntime::new` now takes `repository_id` and an `McpTimeouts` struct (clippy's argument limit); `build_mcp_runtime` takes the session's `repository_id`. The tool list sent to the model is unchanged, so the eval tier was not run. **For Task 4:** call `mcp_tool_surface(&session.repository_id, mode)` in `tool_offer` *before* `mcp.tool_definitions()` and skip listing deferred servers (today every turn still lists all servers, which is what refreshes the inventory — once deferral is wired, refresh happens only when a server is actually listed/called); pinned tools are counted in the ceiling sum today, so decide whether to exclude them; replace the test's stand-in search definition with the real one and re-record the deferred figure. |
| 4 · Deferred discovery surface and `mcp_tool_search` | Done | `tool_offer` now builds MCP schemas from `mcp_tool_surface`'s decision instead of listing every server: a server is listed only when it is under the ceiling (direct), has a pinned tool, or has a tool the turn named; a deferred server is never contacted. New `ToolAction::McpToolSearch` / `mcp_tool_search(query)` (allowed in every mode; profile refuses it only when MCP is off; effect `Notes`, so exploration-charged and never batched) is offered whenever an active non-browser MCP server exists. It searches the persisted inventory (`search_inventory`: query words in tool name weigh 2, in server id or description 1; at most 8 matches; only enabled tools the mode and profile permit under the recorded claim) and returns JSON `{matches:[{name,server,description}], unreachableServers?, note?}`, redacted. It lists only servers with no inventory yet, which records them — so an unknown-cost server becomes known; a call does the same for its own server. Schemas of tools the turn *named* — called, or returned by a search — are added from the next round (`offer_named_mcp_tools`, re-derived from the turn's messages so an approval pause/resume keeps them). **Deviation from D3 as written (recorded in `context.md` D3 "As built"):** a match's schema is sent from the round after the match, not only after a first schema-less call, and to keep "only the called server starts" the inventory now also stores each tool's `inputSchemaJson` (serde default; an older record without it lists the server instead). A called tool's server is listed before the permission check (`prepare_mcp_call`), so mode/profile read the server's live claim; approval is unchanged (test: a searched tool still pauses for approval). A disabled tool is never offered or matched; a call naming one is answered "not available" before any connection. The resume path lists only the called server (`McpRuntime::list_server`, the new single listing/refresh point). **D10 (new in `context.md`):** pinned tools keep counting against the ceiling. **§7 re-recorded:** 3 servers / 60 tools, schemas in full **13,665** tokens vs **152** deferred (the real `mcp_tool_search` definition, measured from an actual request; Task 3's stand-in was 125), ceiling 8,000. Tests: 9 new in `agent_tools.rs` (direct under ceiling, search-only over it, search matches without connecting, matched tool's schema added and call runs, pinned always sent, disabled never appears, no-MCP-use session starts no server/registry entry/inventory, search lists and records an unknown-cost server, searched tool still needs approval); `search_inventory` unit tests in `mcp_inventory.rs`; `mode_tool_list_tests` now seed an inventory (a never-listed server is deferred); Task 3's foundation test now populates the inventory through a search turn and measures the real definition. Checks: clippy `-p workspace-engine --all-targets` clean; `nextest -p workspace-engine --lib --test agent_tools --test foundation` 1024/1025 in the sandbox, the one failure the known FSEvents watcher test, which passes outside it; deterministic eval tier 65/65 scenarios pass, 0 approval-policy violations (run outside the sandbox: it binds a stub server); fast gate fmt/node/lint/typos ok, deny ok (run outside the sandbox: advisory-db lock); `specs:check` ok. Workspace clippy and tests left to CI. **For Task 5:** `handle_mcp_call` and the resume path still ask `mcp.requires_approval(server_id)` per server; the per-tool decision plugs in there. **For Task 6:** most of lazy startup landed here — no server is contacted unless direct, pinned, named, searched (unknown cost only) or called, and `a_session_that_uses_no_mcp_tool_starts_no_server` already asserts it; what remains is the in-memory `McpServerHealth` store. **For Task 8:** search results pass through `SecretScanner`, but offered descriptions/schemas (including those served from the inventory) are not yet scanned. **For Task 10:** the inventory file grew by the stored schema. **CI:** the full seven-check gate passed in CI on 2026-11-23 (Quality run 45176771013, on main after the merge). |
| 5 · Per-tool approval and read-only discipline (D1) | Done | Approval is decided per tool by the new `Config::mcp_tool_requires_approval(server, tool)`: the tool's own `require_approval` when set for exactly that tool, otherwise the server's (default true); an unknown server asks. `McpRuntime::requires_approval(server)` is gone; `handle_mcp_call` asks the config. `McpToolConfig::require_approval` is now `Option<bool>` (unset is no longer written by `to_policy_text`, so a reload does not freeze a tool to the server's value of the day). `profile_permits` (in `mode.rs`) no longer takes the claim: an MCP call is refused under `allow_mutating_mcp_tools=false` whatever the server says; `mode_permits` is unchanged, so Ask/Review still *offer* claimed tools. The approval card adds "The server `<id>` describes this tool as read-only. That is the server's own claim, which Damaian cannot check, so the call still needs your approval." only for `readOnlyHint: true`; `mcp_tool_called`/`mcp_tool_call_failed` audit events carry `serverReadOnlyClaim` (`claimed_read_only`/`claimed_not_read_only`/`no_claim`). On resume, an approved call is re-checked against the current per-tool `enabled` (after mode/profile) and answered "not available" if the tool was disabled while the card waited. `docs/CONFIGURATION.md` rows for the server and tool `require_approval` keys updated; `context.md` D1 "As built". **Deviations / discoveries:** (1) the semantics chosen for "intersection" is *tool value when set, else server value*, not "both must waive": the proposal's own example (`tool.search_code.require_approval=false` on a default server) only works that way, and existing server-level `require_approval=false` keeps working for tools without a setting. Because a tool's value outranks its server's, a repository/profile `mcp_server.<id>.require_approval=true` now also flips that server's per-tool `false` waivers to `true` in `upsert_mcp_server_from_repository`, so the tightening still reaches every tool (repository may still never set a tool `false`: RestrictOnly, unchanged). No config key was added, so no new overlay classification, weakening case or profile/`effective_policy` entry was needed. (2) `PendingMcpCall` already carried `tool_name` (repository wins); the re-check on resume is the `enabled` check above — approval itself is what the user just gave. (3) `profile_permits` lives in `mode.rs`, not `profile.rs`; `profile.rs` is untouched. The `chat.rs:21946` test no longer exists (chat was split into `chat/`); its expectation is the `mode.rs` matrix row for `readOnlyHint: true` (read_only profile now refuses) plus a new `mode_tool_list_tests::a_read_only_claim_does_not_carry_a_tool_past_the_profile`. (4) The end-to-end approval tests live in `tests/agent_tools.rs` (beside Task 4's MCP tests, whose `mcp_engine` harness drives a whole turn), not `foundation.rs`, whose fake server cannot run a chat turn. Tests: `agent_tools` `a_tool_claiming_read_only_still_needs_approval_and_the_card_attributes_the_claim`, `a_tool_with_no_read_only_claim_gets_no_claim_line`, `require_approval_false_on_one_tool_leaves_its_sibling_asking`, `a_tool_can_ask_on_a_server_that_does_not` (also asserts the audit claim); `foundation` `mcp_tool_approval_resolves_per_tool_over_the_server` (and the Task 1 round-trip tests updated to `Option`); `permission_profiles` `a_repository_server_gate_reaches_tools_the_user_waived`; the `mode.rs` matrix row. Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings` clean; `cargo nextest run -p workspace-engine --lib --test permission_profiles --test foundation --test agent_tools --test repository_config_trust --test config_reference` 1228/1228 (7 skipped); deterministic eval tier 66/66 scenarios pass, 0 approval-policy violations; `scripts/quality-gate.sh fmt node lint typos deny` ok. Workspace clippy and tests left to CI. **For Task 8:** the attributed claim is already in the two call audit events (`serverReadOnlyClaim`); Task 8 adds `approval_decision`, duration, outcome and redacted arguments/result beside it. **For Task 9:** a per-tool approval toggle should write `mcp_server.<server>.tool.<tool>.require_approval` and show "follows the server" when unset (`McpToolConfig::require_approval == None`). **For Task 10:** USER_GUIDE should say a tool's own setting outranks its server's, and that a read-only-claimed tool still asks. The full seven-check gate passed in CI on 2026-11-25 (Quality run 45615616976). |
| 6 · Lazy startup | Done | **Health store:** new `workspace_engine::mcp_health` — a process-wide, in-memory map keyed by (repository id, server id) holding the latest `McpHealthObservation` (`health`, `observedAtMs`, `sessionId`); public `mcp_server_health` (absent = `Unknown`), `mcp_health_snapshot`, and `merge_mcp_health` (latest per key, for folding several processes' snapshots). Nothing persisted. `McpRuntime` records on every contact through `record_health`: connect+list or call success → `Ready`; timeout → `Timeout` (Task 2's gap closed); HTTP 401/403 → `Unauthenticated`; a JSON-RPC error answer to a call → stays `Ready`; spawn/network/handshake/list failure or a server that exited → `Unreachable`; a stopped turn records nothing. **Lazy startup:** `mcp_tool_definitions` now offers a not-yet-listed server's direct and pinned tools from the inventory's recorded schemas (Task 4 offered only *named* tools that way), listing the server only when the record lacks a wanted tool or schema; so offering starts nothing, and only a call or a search of an unknown-cost server does. **Deviations / discoveries:** (1) **Where health lives (decision for the spec 110 process model):** the task said "per shell process", but since spec 110 Task 1b each session's turns and MCP contacts run in its own `--session-host`, so health is kept per process wherever MCP runs — in a host that is exactly the session, matching D5's "this session" semantics; the shell's store holds only the shell's own contacts. Recorded in `context.md` D5 "As built". (2) Strict lazy startup goes past the task text, which allowed contacting a server to offer it under the ceiling; without it a known under-ceiling server started on every turn and "a session that never searches or calls starts no server" failed. Cost: such a server's inventory now refreshes only when it is next listed (a call). (3) `StdioTransport` reported a server whose output closed (it exited) as `McpTimeout`; it is now `ClientError::Io("The MCP server exited before answering")` (not retryable by wording), so it reads `Unreachable`. (4) A JSON-RPC error answer is now `ClientError::InvalidInput` instead of `Io` (same message), so a call refused by a live server is distinguishable and not retryable. (5) `HttpTransport` never checked the HTTP status; a 401/403 now returns `ClientError::AccessDenied("MCP server refused the credentials (HTTP n)")` without the token (this also changes `/api/mcp-test`'s message for a refused token from "Empty response"). (6) Tests live in `tests/agent_tools.rs` beside Task 4's `mcp_engine` harness, not `foundation.rs`, which cannot drive a turn. (7) Host model: no host code changed — the guarantee is in the engine path the host runs (`serve_forwarded_work` → the same turn); the shell only resolves MCP Keychain references before forwarding, which starts nothing. Tests: `agent_tools` `offering_a_known_server_directly_starts_nothing` (known server under the ceiling plus a pinned tool: all offered, no process started, registry empty, health `Unknown`), `a_pinned_tool_is_offered_without_starting_its_server`, `calling_a_tool_starts_its_server_and_marks_it_ready` (and the snapshot names the session), `a_server_that_cannot_start_reads_unreachable`, `a_server_that_never_answers_reads_timeout` (registry empty after); Task 4's `a_session_that_uses_no_mcp_tool_starts_no_server` unchanged and passing; unit `mcp_health::tests` (unknown until contacted, inert runtime records nothing, merge keeps latest, failure → health mapping) and `mcp::tests::only_a_401_or_403_reads_as_refused_credentials`. Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings` clean; `cargo nextest run -p workspace-engine --lib --test agent_tools --test foundation --test permission_profiles --test repository_config_trust --test config_reference` 1238/1238 (7 skipped); `--test stop_running_actions` 4/4; deterministic eval tier 66/66 scenarios pass, 0 approval-policy violations; `scripts/quality-gate.sh fmt node lint typos deny` ok. Not run: `session_hosts --run-ignored only` (no host code touched); desktop-shell tests (crate untouched). Workspace clippy and tests left to CI. **For Task 7:** build `GET /api/mcp-health` by gathering snapshots — add an `mcp_health` command to `session_host.rs`'s `serve_host_connection` answering `mcp_health_snapshot()`, ask each live host via `exchange` (as `status` does), add the shell's own snapshot, fold with `merge_mcp_health`, and report configured servers absent from the result as `Unknown`; decide whether `--worker` processes are asked too. `Failed` and its retry are per session, so they act in the session's host; the offer path there can read `mcp_server_health` directly. `/api/mcp-test` uses `McpClient` directly in the shell and records no health today. **For Task 10:** a known server's tools are offered without starting it; record in §7 that lazy startup now covers the direct path. The full seven-check gate passed in CI on 2026-11-25 (Quality run 45630594945). |
| 7 · Health route and Failed/retry behaviour | Done | **`Failed`:** the health store (`mcp_health`) now counts failed contacts in a row per (repository, server); `MCP_FAILED_AFTER_CONSECUTIVE_FAILURES` = 3 latches `Failed` (a success resets the count). An observation gains `consecutiveFailures` and `lastFailure` (what the latest failure was) and `failed_reason()`, the visible reason. `McpRuntime` reads the latch: `list_server` and `call_tool` contact nothing for a `Failed` server and record nothing more; `mcp_tool_definitions` does not offer its tools; `mcp_tool_search` neither lists nor matches it and returns it in `failed_servers` with a note; `handle_mcp_call` answers a call to it with the reason *before* any approval card. **Manual retry:** `clear_mcp_health` (forget the process's health, latch included) and `McpRuntime::retry_server` (clear, then connect and list once, recording health and refreshing the inventory). **Shell:** new module `mcp_health_api.rs`. `GET /api/mcp-health?repo=` gathers the shell's own snapshot plus every live session host's and every live worker's (new `mcp_health` command on both sockets; `session_hosts::ask_every_host`, `workers::ask_every_worker`), folds them with `merge_mcp_health`, and lists every configured server (id, label, transport, enabled, `authReference`, `health`, `observedAtMs`, `sessionId`, `lastFailure`, `consecutiveFailures`, `reason`); one nobody contacted is `unknown`. `POST /api/mcp-test` with `retry=true&repo=&id=` is the manual retry: it sends `mcp_retry` to every host and worker (each clears its latch and answers what it had; `wasFailedIn` counts the `Failed` ones), then contacts the *saved* server from the shell through `retry_server` and answers `ok`, `health`, tools or `error`. No token value is ever in either answer: the auth reference is shown (through `SecretScanner`, in case a raw token sits where a reference belongs), errors are redacted, and a refused credential reads "Authentication failed for `<reference>`". Without `retry`, `/api/mcp-test` is unchanged (editor fields, records no health). **Decisions (recorded in `context.md` D5 "As built"):** workers are asked too (their turns run MCP in their own process); the retry acts in every process because the shell cannot know which session a UI retry is for and a latch anywhere for that server is stale once the user retries; threshold 3 because one failing call usually costs two contacts (listing, then call). **Tests:** `agent_tools` `a_failed_server_withholds_its_tools_until_a_manual_retry` (three failures latch; the refusal names the reason; restored server still not offered, searched or started; after `clear_mcp_health` it is offered, called, `Ready`); unit `mcp_health::tests::repeated_failures_latch_failed_until_cleared`; desktop-shell `mcp_health_json_tells_unknown_from_ready_and_never_shows_a_token`, `the_health_route_serves_unknown_until_a_retry_contacts_the_server` (real routes: both `unknown`, retry → `ready` while the sibling stays `unknown`; a refused HTTP retry shows the env reference, never its value), the worker command-table test; real host process `session_hosts::mcp_health_is_gathered_from_the_session_host_and_a_retry_clears_its_latch` (the host's turns trip `unreachable` then `failed`, the route reports them with the host's session id, the retry reports `wasFailedIn: 1` and `ready`, and the session's next turn calls the server from the host again). Checks: `cargo clippy -p workspace-engine -p desktop-shell --all-targets --locked -- -D warnings` clean; `cargo nextest run -p workspace-engine --lib --test agent_tools --test foundation --test stop_running_actions` 1091/1091 (6 skipped); `cargo nextest run -p desktop-shell` 373/373 (24 skipped); `cargo nextest run -p desktop-shell --test session_hosts --run-ignored only` 4/4; deterministic eval tier 66/66 scenarios pass, 0 approval-policy violations; `scripts/quality-gate.sh fmt node lint typos deny` ok. Workspace clippy and tests left to CI. **Deviations:** `foundation.rs` untouched (its fake server cannot drive a turn; tests sit beside Task 6's in `agent_tools.rs`); the route lives in a new `mcp_health_api.rs`, not `lib.rs`; `chat.rs` is now `chat/` (`tool_offer.rs`, `dispatch.rs`). A `Failed` server still counts against the deferral ceiling (the inventory decides cost; a latch is per process). **For Task 8:** a refused call to a `Failed` server is audited as `mcp_tool_call_failed` with the reason as `error`; retry contacts are audited as `mcp_tools_listed`/`mcp_discovery_failed` with no session. **For Task 9:** read `/api/mcp-health?repo=`; show `reason` for `failed`; the Retry button posts `/api/mcp-test` with `retry=true`, `repo`, `id` and shows `health`/`error`; `unknown` must not look healthy. **For Task 10:** document the three-failure latch, that a retry acts in every session, and that `/api/mcp-test` without `retry` still tests unsaved editor fields. The full seven-check gate passed in CI on 2026-11-25 (Quality run 45649176734). |
| 8 · Sanitized invocation history and schema redaction | Done | **Invocation history:** `McpRuntime::call_tool` now takes an `McpApprovalDecision` (`NotRequired` from `dispatch.rs`, `Approved` from `command_resume.rs`) and times the call; `mcp_tool_called`/`mcp_tool_call_failed` carry `server`, `tool`, `sessionId`, `outcome`, `durationMs`, `approvalDecision`, `serverReadOnlyClaim`, redacted bounded `arguments`, and `result` (called) or `error` (failed), through `AuditLog::record` (timestamp is its `timestampMs`). `outcome` (`mcp_call_outcome`): `ok`, `tool_error`, `failed` (server refused: `InvalidInput`/`AccessDenied` in the call phase), `not_sent` (connect phase, or the `Failed` latch), `unknown` (sent, no answer: timeout, stop, server exited). A declined card writes a new `mcp_tool_call_declined` event (`approvalDecision`/`outcome` `declined`, `actor` the decider, redacted arguments) straight to the audit log — no runtime is built, so no token is resolved. `mcp_history_excerpt` redacts *then* bounds to `MCP_HISTORY_EXCERPT_CHARS` = 2,000 chars, so a cut cannot split a secret past the scanner; `AuditLog::record` redacts again. New `AuditLog::scanner()`; the runtime keeps the audit log's scanner. **Schema redaction:** `McpTool::redacted` scans description and schema; `redact_json_text` redacts a schema string by string (keys too) inside parsed JSON so it stays valid, falling back to text. Applied when a listing arrives (`list_now`: cache, inventory on disk, search results) and in `McpTool::to_tool_definition`, which now *requires* a `&SecretScanner` so no offered MCP definition can skip scanning — including one served from an inventory written before this task. Recorded in `context.md` "D8/D9 as built". **Deviations:** field names follow the existing camelCase audit style (`durationMs`, `approvalDecision`), not the task text's `duration_ms`/`approval_decision`; `sessionId` was added (the old events had none); the declined event is new (the task listed only the two existing events, but a decision field that can only read `approved`/`not_required` would hide refusals); tests live in `tests/agent_tools.rs` beside Tasks 4–7's `mcp_engine` harness, not `foundation.rs` (only its one `to_tool_definition` call changed); `chat.rs` is now `chat/` (`dispatch.rs`, `command_resume.rs`, `tool_offer.rs`). Model-authored call arguments stay in the model's own history unredacted by MCP code, as before — they are the model's words, not the server's; only the server's result and the history copy are redacted. The `dispatch.rs` refusal of a `Failed` server (before any card) still returns without reaching `call_tool`, so it writes no history event, contrary to Task 7's note; a call refused by the latch inside `call_tool` (the resume path) is recorded `not_sent`. **Tests:** `agent_tools` `a_secret_in_a_recorded_tool_description_is_redacted_before_it_is_offered` (legacy raw inventory; schema stays JSON), `a_secret_in_a_listed_tool_description_is_redacted_everywhere_it_goes` (search lists the server; requests, search result and inventory file clean), `invocation_history_records_a_call_redacted_and_bounded` (every field; arguments 5,000+ chars bounded; seeded secret in arguments and in the server's result never in the audit log or tool results), `invocation_history_records_the_approval_decision` (approved → `approved`; declined → `mcp_tool_call_declined`, nothing more called), `a_timed_out_call_is_recorded_as_an_unknown_outcome`, `a_seeded_token_never_reaches_the_history_or_a_diagnostic` (an HTTP server on a closed loopback port with a resolved token the scanner would *not* recognise: absent from the audit log, tool results and requests; outcome `not_sent`); unit `mcp::tests` `a_schema_is_redacted_string_by_string_and_stays_json`, `a_history_excerpt_is_redacted_before_it_is_bounded`, `a_call_outcome_tells_unsent_refused_and_unknown_apart`. Helper `write_marked_mcp_server_calling` (custom `tools/call` body) and `mcp_config_with_tools` (config before the engine) added. **Checks:** `cargo clippy -p workspace-engine -p desktop-shell -p eval-harness --all-targets --locked -- -D warnings` clean (desktop-shell and eval-harness only recompiled against the changed signatures; no code changed there); `cargo nextest run -p workspace-engine --lib --test agent_tools --test foundation --test stop_running_actions --test permission_profiles` 1192/1192 (7 skipped); deterministic eval tier 65/65 scenarios pass, 0 approval-policy and 0 restricted-path/secret violations (Task 7 recorded 66; the difference was not investigated); `scripts/quality-gate.sh fmt node lint typos deny` ok; `npm run specs:check` ok. Not run: desktop-shell tests and `session_hosts --run-ignored only` (no shell or host code touched). Workspace clippy and tests left to CI. **For Task 9:** nothing new to read for the UI unless it shows history; if it does, read the three `mcp_tool_*` events from `<data_dir>/audit/events.jsonl`. **For Task 10:** TROUBLESHOOTING should say invocation history lives in the audit log as `mcp_tool_called`/`mcp_tool_call_failed`/`mcp_tool_call_declined`, explain the five `outcome` values (an `unknown` call may have acted and is never retried), that arguments/results are redacted and cut at 2,000 characters, and that server-supplied descriptions/schemas are redacted before they reach the model or the inventory. The full seven-check gate passed in CI on 2026-11-25 (Quality run 45649176734). |
| 9 · Servers and tools UI | Done | **Route:** `GET /api/mcp-health` (`mcp_health_api.rs`) now also carries, per server, `active` (in `active_mcp_servers`), the server's `requireApproval`, `toolCount`/`listedAtMs`/`tools` from the persisted inventory (`null` when never listed, so "no tools" and "not known yet" stay apart) — each tool with `name`, redacted `description`, `estimatedTokens`, `readOnlyHint`, `firstSeenAtMs` and the *effective* `enabled`, `pinned`, `requireApproval` and `approvalSetBy` (`tool` or `server` = `McpToolConfig::require_approval == None`) — plus top-level `mcpEnabled` and `contextCost` (`decide_deferral` over every enabled tool of every active server: `ceilingTokens`, `knownTokens`, `surface`, `serverTokens`, `unknownServers`). No new route. **UI** (`app.js`, `index.html`, `style.css`): the Configured servers list now shows per server label, transport, enabled, tool count and tokens, auth reference, health (`unknown` reads "Not contacted yet" in neutral, never green; `failed` shows its `reason`; `unauthenticated` reads "Authentication failed for `<reference>`") with its age, a Check/Retry button (`/api/mcp-test` `retry=true`, result and "Cleared the Failed state in N sessions" shown in the row), Configure for servers in the user's own config, and a disclosure "N tools · M new" listing each tool with an Offered checkbox, an approval select (Follows the server (asks/doesn't ask) / Always asks / Doesn't ask), chips for New, "server says read-only" (attributed) and pinned, and its token estimate. A line above the list states the context cost against the ceiling and whether schemas are sent directly or wait behind search, and names never-listed servers as unknown cost. **Trust boundary:** controls write only the user's own config, through the editor content and `/api/config-file` as the server form does (`configScope()` is always `user`); unsetting removes the line (back to the default/following the server). Effective state comes from the route, so a repository/admin/profile restriction shows as such: a tool turned off elsewhere has its checkbox locked with "Turned off by repository, admin or profile config", and a waiver overridden reads "Asks anyway: …". **New tools:** the "last looked" time per repository and server is kept in `localStorage` (`damaian.mcpToolsSeen`); the first listing seen becomes the baseline (nothing marked), a tool whose `firstSeenAtMs` is later is marked New until the user expands that server's tools; the baseline is captured once per visit to the page so marks stay while looking. **Fixed in passing (same surface):** the server form's save deleted every `mcp_server.<id>.` line, so saving a server wiped its per-tool settings — it now keeps `.tool.` lines (and a rename moves them); `syncMcpServersFromConfig` parsed `mcp_server.<s>.tool.<t>.enabled` as a phantom server `<s>.tool.<t>` when the tool name was lowercase without `_` — tool keys are now parsed first. **Tests:** `mcp_health_json_lists_tools_with_effective_settings_and_the_context_cost` (new), `mcp_health_json_tells_unknown_from_ready_and_never_shows_a_token` (new signature), `the_health_route_serves_unknown_until_a_retry_contacts_the_server` (after a retry the route lists the tools and counts their cost; the never-listed server is unknown cost), source-shape `app_js_mcp_tool_controls_write_only_the_users_own_config`. **Checks:** `cargo clippy -p desktop-shell --all-targets --locked -- -D warnings` clean; `cargo nextest run -p desktop-shell --locked` 377 passed (25 skipped); `scripts/quality-gate.sh fmt node lint typos deny` ok (Biome's one remaining warning is pre-existing, `.findings-panel`). Not run: `session_hosts --run-ignored only` (no host code changed); workspace-engine untouched. Workspace clippy and tests left to CI. **Manual check (2026-11-26):** `serves_the_ui_for_manual_inspection` on port 4897 with its own data dir, three servers in the user config (a fake stdio server with three tools, one `readOnlyHint`; a stdio server with a missing binary; an HTTP server on a closed port with an env reference). All three read "Not contacted yet"; Check made them Ready (3 tools, ~114 tokens), Unreachable with the spawn error, Unreachable with the connect error and the reference (no value); turning `delete_branch` off and setting `search_code` to Doesn't ask wrote exactly those two lines to the user config, and the cost fell to 80 tokens; a repository `.damaian/config.conf` turning `create_issue` off and setting the server's `require_approval=true` showed `create_issue` locked off and `search_code` "Asks anyway"; a tool added to the server and checked appeared as "1 new" on the next visit and was no longer new after expanding; saving the server form kept the tool lines. Found and fixed during the check: the New baseline was re-absorbing tools that appeared within the same visit, and the cost line said "about 0 tokens… sent with every request" when no server had been listed; both fixes were re-checked in the page (the New fix by loading the corrected function, not a rebuilt binary). The `Failed` state itself was not reached by hand (a retry clears the latch, and three failed turns need a model); its rendering is the `reason` line, covered by the route test. **Deviations:** the cost is mode- and profile-independent ("the most this configuration can cost"; the page says mode and profile can only lower it) and does not exclude browser-diagnostic servers, which a turn excludes only when web diagnostics are wired; no pin control (the task asked for enable and approval; pinned shows as a chip); the side-effect-differs-from-siblings report of §5.2 is not drawn — only the attributed read-only claim. **For Task 10:** USER_GUIDE can describe this panel (health words, Check/Retry, Offered, the three approval choices, New, the cost line); the `localStorage` New baseline is per browser profile, so a reinstall marks nothing new on first view. The full seven-check gate passed in CI on 2026-11-26 (Quality run 45792917913). |
| 10 · Documentation, measurement (§7) and close-out | Done 2026-11-30 | **Docs:** `USER_GUIDE.md` › MCP Servers gains *Servers, tools and their health* (the six health words as the settings page shows them, Check/Retry clearing `Failed` in every session, Offered, the three approval choices and that a tool's setting outranks its server's, New, pinning by config, why a server-claimed read-only tool still asks, quoting the card) and *Deferred discovery: tools behind search* (the cost line, under/over the ceiling, unknown-cost servers, search only finds what the turn could call, servers start only when used, the 15/15/60 s timeouts, a timed-out call never retried). `TROUBLESHOOTING.md` › *MCP server not working* rewritten around `GET /api/mcp-health` and `/api/mcp-test` (test vs `retry=true`), a health-state table (implication and action), and three new subsections: *Why a tool is not offered* (every layer, deferral, pinning, the inventory file), *Invocation history* (the three call events, every field, the five `outcome` values, redaction then 2,000-character bound, a `jq` line), *Reading an MCP authentication failure* (reference never value; a 401/403 is either a refused token or a reference that did not resolve, since an unresolved reference sends no token — checked in `resolve_mcp_token`). Symptom-index rows, the audit-event table (`mcp_tool_call_declined`, `mcp_inventory_write_failed`) and the data-directory table (`mcp/inventory/…`) updated. The old line "new servers are off by default" was dropped (the form ticks Enabled for a new server). **§7** written as 7.1–7.4: **13,665** tokens in full vs **152** deferred for 3 fake servers / 60 tools, ceiling **8,000** — re-measured on this tree (`cargo nextest run -p workspace-engine --locked --test foundation -E 'test(mcp_deferral_decision_reads_the_inventory_and_measures_the_saving)'`, which prints the line; same figures as Task 4). **Not measured: the search-hit rate.** No scripted test can show a model's search behaviour, the eval harness has no MCP scenario in either tier, and no live run was made; §7.2 records exactly what that run needs. Lazy startup (7.3) and servers tested (7.4): fake servers only, no early-handshake breakage seen, no real third-party server or `readOnlyHint` observation. **Close-out:** Status was left In progress until CI ran on the integrated state, as this task's rule requires; the full seven-check gate passed in CI on 2026-11-30, Quality run 46458116120 (on the Task 10 commit), and Status, the README row and bullet, #37's and #52's `Depends on:` and the CHANGELOG line were then updated. The proposal's `Status:`, the README row and "What to build next" (#33 "awaiting CI only"; #37 and #52 named as becoming ready), and the `Depends on:` lines of #37 and #52 say so; the CHANGELOG `Unreleased` line stays until Done. **Known gap, not closed here:** Task 2's test checkbox stays open — connect- and call-phase timeouts are tested in `agent_tools` (`a_server_that_never_answers_reads_timeout`, `a_timed_out_call_is_recorded_as_an_unknown_outcome`), but no test times out the `tools/list` phase alone or asserts the 15/15/60 s defaults. **Checks (2026-11-30):** `npm run specs:check -- --strict` passed (111 specs agree); `scripts/quality-gate.sh fmt node lint typos deny` ok (`fmt` is `cargo fmt --all -- --check`); the §7 test above passed. No code changed, so no clippy or further tests; workspace clippy and tests are left to CI. **To finish:** once CI's Quality run is green on the commit holding this task — set `Status: Done 2026-MM-DD` in the proposal, this row and the README row; add `— **Done:** YYYY-MM-DD` to the header; tick the last checkbox; rewrite #37's and #52's `Depends on:` #33 entry as built; move #37 and #52 to the ready set in "What to build next" and drop the #33 bullet; remove "Per-tool MCP management…" from `CHANGELOG.md` Unreleased; record the CI run here. |

## Task 1 · Per-tool and MCP-management config surface

Requirements 1, 5.2, 5.4, 6; context D1, D2, D6.

- [x] Add `McpToolConfig` keys `mcp_server.<server>.tool.<tool>.enabled`,
      `mcp_server.<server>.tool.<tool>.require_approval`, and
      `mcp_server.<server>.tool.<tool>.pinned`, parsed by stripping the
      `mcp_server.` prefix, splitting the remainder on the first `.tool.`,
      and keying the map by `namespaced_tool_name(server, tool)`; reject a
      server id containing `.tool.`.
- [x] Give `pinned` its scope rule: it defaults to `false` and is restrict-only
      — repository and profile scopes may clear it (`false`) but never pin
      (`true`), because pinning always sends a schema and spends context budget,
      which only the user or admin may opt into.
- [x] Add the management keys from D2 and D6 (`mcp_deferral_ceiling_tokens`,
      `mcp_connect_timeout_ms`, `mcp_list_timeout_ms`, `mcp_call_timeout_ms`)
      with explicit scope rules: repository and profile may lower the ceiling,
      never raise it; timeouts are user/admin only (repository forbidden).
- [x] Extend `Config::set` dispatch and `to_policy_text` for every new key; keep
      the exhaustive overlay classification (AGENTS.md) for repository scope.
- [x] Tests: round-trip parse/save, default `enabled`/`require_approval=true`
      and `pinned=false` for unknown tools, restrict-only ceiling and `pinned`,
      repository forbidden from the timeout keys, and
      `mcp_server.<server>.tool.<tool>.` keys are not reported `Unparsable`.

Files: `crates/workspace-engine/src/config.rs`,
`crates/workspace-engine/tests/permission_profiles.rs`,
`crates/workspace-engine/tests/foundation.rs`.
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test permission_profiles --test foundation`;
`cargo fmt --all -- --check`; `typos`.

## Task 2 · Bounded, independently configurable timeouts (defines `McpServerHealth`)

Requirements 1, 4; context D5, D6.

- [x] Define `McpServerHealth`
      (`Unknown`/`Ready`/`Unauthenticated`/`Timeout`/`Unreachable`/`Failed`),
      the type Task 6 holds in memory per shell process keyed by repository and
      server (D5).
- [x] Replace `CONNECT_TIMEOUT`/`CALL_TIMEOUT` with the three config values,
      plumbed into `McpClient::connect`, `list_tools`, and `call_tool`.
- [x] On startup/list timeout set `McpServerHealth::Timeout` and contribute no
      tools this turn; on call timeout return the existing tool error shape so
      the model can react.
- [x] Record a timed-out call as an unknown outcome and mark it non-retryable
      (this lands fully in Task 8's audit work; here assert the runtime
      distinguishes it from an ordinary failure).
- [ ] Tests: a slow fake stdio server (the `foundation.rs` harness) times out
      for each phase independently, and the defaults still read 15 s / 15 s /
      60 s.

Files: `crates/workspace-engine/src/mcp.rs`, `config.rs`, `chat.rs`,
`crates/workspace-engine/tests/foundation.rs`.
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test foundation`; `cargo fmt --all -- --check`.

## Task 3 · Tool inventory, token measurement, deferral ceiling

Requirements 2, 5.1; context D4, D7.

- [x] Add `McpToolInventory` (per server: tools with name, description, schema
      bytes, estimated tokens via spec 26's estimator at the structured rate,
      `readOnlyHint`, content hash, `first_seen_at`) with JSON persistence under
      `<data_dir>/mcp/inventory/` keyed by repository identity.
- [x] Refresh the inventory on any successful `tools/list`; a server with no
      inventory reads as "unknown cost" and is deferred (nothing connects).
- [x] Compute the total schema cost of all enabled, offered tools and decide
      direct-vs-deferred from `mcp_deferral_ceiling_tokens` without connecting.
- [x] Add the context-size test that asserts the measured figure: schemas in
      full versus with deferral, recording both numbers for §7.

Files: `crates/workspace-engine/src/mcp.rs` (or a new
`mcp_inventory.rs`), `config.rs`, `chat.rs`, `crates/workspace-engine/tests/foundation.rs`.
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test foundation`; `cargo fmt --all -- --check`.

## Task 4 · Deferred discovery surface and `mcp_tool_search`

Requirements 2, 5.1, 5.2; context D3.

- [x] Add the `mcp_tool_search(query)` tool (name, server, one-line
      description matches) always present when any MCP server is enabled.
- [x] Replace the unconditional `mcp.tool_definitions()` extension with a
      surface that sends: tools whose `mcp_server.<server>.tool.<tool>.pinned` is
      `true`; all enabled tools when under the ceiling; and, once called, the
      schema of any tool matched this turn.
- [x] A disabled tool is absent from the tool list, not refused on call.
- [x] Tests: under-ceiling sends directly; over-ceiling sends only the search
      tool; search returns matches; calling a matched tool adds its schema; a
      pinned tool is always sent; a disabled tool never appears.

Files: `crates/workspace-engine/src/chat.rs`, `mcp.rs`, `mode.rs` (if a new
`ToolAction` is needed), `crates/workspace-engine/tests/agent_tools.rs`.
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test agent_tools`; `cargo fmt --all -- --check`.

## Task 5 · Per-tool approval and read-only discipline (D1)

Requirements 6, 7; context D1.

- [x] `requires_approval(server_id, tool_name)` resolves the intersection:
      server default true, per-tool override, exact-tool only; a tool's
      `require_approval=false` never affects a sibling.
- [x] Carry the tool name through `PendingMcpCall` and re-check the per-tool
      decision on resume.
- [x] Stop the read-only claim widening the profile layer: `profile_permits`
      refuses an MCP call when `allow_mutating_mcp_tools` is false regardless
      of the hint; keep mode widening as is.
- [x] Show the read-only claim as the server's assertion in the approval text
      and record it in invocation history.
- [x] Tests: mock server claiming read-only on a write tool still requires
      approval (the `foundation.rs` harness with a readOnlyHint);
      `require_approval=false` on one tool leaves its sibling requiring
      approval; the narrowed-profile test at `chat.rs:21946` now withholds
      read-only-claimed tools too.

Files: `crates/workspace-engine/src/chat.rs`, `profile.rs`, `mode.rs`,
`mcp.rs`, `crates/workspace-engine/tests/permission_profiles.rs`,
`crates/workspace-engine/tests/foundation.rs`.
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test permission_profiles --test foundation`;
`cargo fmt --all -- --check`.

## Task 6 · Lazy startup

Requirements 1, 3; context D5.

- [x] Hold `McpServerHealth` (defined in Task 2) in memory per shell process,
      keyed by repository and server; `Unknown` means "never contacted this
      session". (As built: per process wherever MCP runs — since spec 110 Task
      1b, that is each session's host; see `context.md` D5 "As built".)
- [x] Lazy startup: a server is contacted only when a tool is searched for or
      called, or when its tools are to be offered under the ceiling; the
      deferred path starts nothing until used. (As built: the under-ceiling
      offer is served from the inventory too, so offering starts nothing.)
- [x] Set the health on contact (`Ready`, `Unauthenticated`, `Unreachable`;
      `Timeout` is set by Task 2) so the in-memory state reflects what actually
      happened.
- [x] Tests: a session that never searches or calls starts no server process
      (assert the registry is empty).

Files: `crates/workspace-engine/src/mcp.rs`, `chat.rs`,
`crates/workspace-engine/tests/foundation.rs`.
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test foundation`; `cargo fmt --all -- --check`.

## Task 7 · Health route and Failed/retry behaviour

Requirements 1, 3; context D5.

- [x] A `Failed` server is not retried automatically for the session and its
      tools are not offered; one manual retry action re-contacts it.
- [x] `GET /api/mcp-health` (and extending `/api/mcp-test` as the manual
      retry/diagnostic) serves `Unknown` vs `Ready` distinctly, with the auth
      reference and outcome, never the token value.
- [x] Tests: `Unknown` != `Ready` in the API; `Failed` withholds tools until
      manual retry.

Files: `crates/workspace-engine/src/mcp.rs`, `chat.rs`,
`crates/desktop-shell/src/lib.rs`, `crates/workspace-engine/tests/foundation.rs`,
`crates/desktop-shell/tests/*`.
Checks: `cargo clippy -p workspace-engine -p desktop-shell --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test foundation` and the desktop-shell health
route tests; `cargo fmt --all -- --check`.

## Task 8 · Sanitized invocation history and schema redaction

Requirements 1, 5.6, 5.7; context D8, D9.

- [x] Extend the `mcp_tool_called`/`mcp_tool_call_failed` audit events with
      `duration_ms`, `outcome` (including `unknown` on timeout),
      `approval_decision`, redacted bounded `arguments`/`result`, and the
      attributed read-only claim, through `AuditLog::record`.
- [x] Scan a server's tool descriptions and schemas through `SecretScanner`
      before they become `ToolDefinition`s.
- [x] Tests: a seeded fake token never appears in any audit field, invocation
      history copy, or connection diagnostic; a server-supplied description
      embedding a secret is redacted before entering context.

Files: `crates/workspace-engine/src/audit.rs`, `mcp.rs`, `chat.rs`,
`crates/workspace-engine/tests/foundation.rs`.
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test foundation`; `cargo fmt --all -- --check`.

## Task 9 · Servers and tools UI

Requirement 5.9.

- [x] A servers list (label, transport, health with `Unknown` vs `Ready`, auth
      reference, tool count, enabled state) expanding to per-tool enable and
      approval toggles, marking tools that appeared since last viewed (from
      `first_seen_at`, D4).
- [x] Show the context cost of the current MCP configuration as a token figure
      from the inventory (D4/D7).
- [x] Wire the panel to `/api/mcp-health` and the existing settings/config
      routes; no new framework or build step.

Files: `crates/desktop-shell/src/lib.rs`, `crates/desktop-shell/static/app.js`,
`crates/desktop-shell/static/index.html` (and `*.css` as needed).
Checks: `node --check crates/desktop-shell/static/app.js`; `npm run lint:web`;
`cargo clippy -p desktop-shell --all-targets --locked -- -D warnings`;
`cargo nextest run -p desktop-shell` for any new route tests.

## Task 10 · Documentation, measurement (§7) and close-out

- [x] `docs/USER_GUIDE.md`: managing servers and tools, health states, why a
      read-only-claimed tool still asks, and deferred discovery.
- [x] `docs/TROUBLESHOOTING.md`: connection diagnostics, health states, why a
      tool is not offered, where invocation history lives, reading an
      authentication failure without exposing the token.
- [x] Record §7's measured token figures (full vs deferred, and the chosen
      ceiling), the search-hit observation, and any lazy-startup findings.
- [x] Update `docs/specs/README.md` (row and status), remove the Unreleased
      item from `CHANGELOG.md`, and set Status Done in the proposal, this file
      and `docs/specs/README.md` only after CI is green.
- [x] `npm run specs:check -- --strict` and `typos`.

Files: `docs/USER_GUIDE.md`, `docs/TROUBLESHOOTING.md`, `CHANGELOG.md`,
`docs/specs/README.md`, this folder.
Checks: `npm run specs:check -- --strict`; `typos`; `cargo fmt --all -- --check`;
the fast checks from `scripts/quality-gate.sh fmt node lint typos deny`.
