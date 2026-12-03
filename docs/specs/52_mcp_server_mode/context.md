# Spec 52 context: survey, decisions and open questions

Background for [proposal.md](proposal.md). It records what the code offered on
2026-12-03, when spec 52 was planned as a folder spec, and the owner's
decisions. Line numbers are as of that date; search for the names if they have
moved.

## Survey: what exists today

### The MCP client (spec 06, spec 33)

- `crates/workspace-engine/src/mcp.rs` is client-only. `McpClient::connect`
  (≈:279) spawns or dials a server, sends `initialize` with
  `PROTOCOL_VERSION = "2025-06-18"` (≈:37) and `notifications/initialized`;
  `list_tools` (≈:314) and `call_tool` (≈:324) build JSON-RPC 2.0 requests by
  hand with `serde_json::json!`. `parse_mcp_tool` reads
  `annotations.readOnlyHint`; `flatten_tool_result` reads `content` blocks and
  `isError`. The transports are behind a private `RpcTransport` trait (≈:449)
  with `StdioTransport` and `HttpTransport`.
- Reusable for the server: the protocol version constant, the JSON-RPC shapes
  (as a reference, not shared code — client and server sides differ),
  `redact_json_text` (≈:180) for redacting argument JSON before it is logged,
  and `namespaced_tool_name`, which the server does **not** need (it serves its
  own names unprefixed).
- No code reads JSON-RPC requests from stdin or writes responses.

### Tools and the read-only classification

- `ToolAction` (`chat/tools.rs` ≈:68) is the decoded form of every model tool
  call. `action_effect` (≈:201) is an exhaustive `match` with no wildcard:
  `ReadOnly` for `ReadFile`, `ListDirectory`, `SearchContent`,
  `SearchCodebase`, `ReadGitStatus`, `ReadGitDiff`, `ListWorktrees`,
  `ReadGitLog`; `WritesRepository` for `Command`, `WebDiagnostic`, `McpCall`,
  `FetchUrl`; `ShapesTurn` for `ProposePatch`, `ProposePlan`, `CompleteStep`,
  `EditFile`, `AskUser`; `Notes` for `TurnNotes`, `ProposeMemory`,
  `McpToolSearch`. It currently decides batching
  (`action_is_batchable_read_only`, ≈:241) and the read-only dispatch branch
  in `agentic_turn.rs` (≈:1573).
- Tool definitions are functions in `chat/tool_definitions.rs`
  (`read_file_tool_definition` ≈:75, `list_directory…` ≈:118,
  `search_content…` ≈:126, `search_codebase…` ≈:142, `read_git_status…`
  ≈:150, `read_git_diff…` ≈:158, `list_worktrees…` ≈:166, `read_git_log…`
  ≈:174), all `pub(super)`. `ToolDefinition` (`model.rs` ≈:148) is
  `{ name, description, parameters_json }`; it carries no read-only flag.
- Decoding: `tool_action_from_call` (`chat/tool_decoding.rs` ≈:8) turns a
  `ToolCall` into a `ToolAction` with the agent's validation and bounds.
- Dispatch: `ChatEngine::dispatch_read_only_action` (`chat/actions.rs` ≈:334,
  `pub(super)`) is the single dispatcher for the eight read tools, shared by
  the sequential path and `run_read_only_batch`. It needs a `Session` and a
  `Task`. It resolves `worktree` with `resolve_worktree`
  (`worktree_access.rs` ≈:211), applies the session's spec 27 path
  restriction, and returns `(summary, content, ActionOutcome)`. Its
  `unreachable!` arm for non-read actions makes calling it with anything else a
  panic, so the server must filter first.
- Mode and profile: `mode_permits` (`mode.rs`) allows the eight reads in every
  mode; `profile_permits` (`mode.rs`) returns no limit for them in any profile.
  `ProfileCapabilities` (`profile.rs` ≈:171) has `allow_file_edits`,
  `command_access`, `allow_browser_diagnostics`, `allow_mutating_mcp_tools`,
  `allow_git_commits`, `allow_git_branches`, `mcp_enabled` — nothing about
  serving. Built-in profiles: ReadOnly, SafeLocal, Full, OfflinePrivate.
- Hooks: `before_tool` hooks (`hooks.rs`) run a user command before a tool
  call, in the agentic loop (`agentic_turn.rs` ≈:1360 records a hook refusal).

### Read paths: policy, redaction, audit

- `PathPolicy` (`path_policy.rs` ≈:15): `canonical_root` (≈:41) refuses a root
  outside a non-empty `allowed_roots`; `resolve_existing` (≈:69) and
  `assert_not_restricted` (≈:153) police every read.
- `FileAccessController::read_file_in` (`file_access.rs` ≈:124) redacts with
  `SecretScanner` (≈:231) and audits `file_read` (≈:248) with
  `actor: "assistant"`, `taskId`, `repositoryId`, `worktree`.
- `NavigationService` (`navigation.rs`) redacts matches and audits
  `directory_listed` (≈:171) and `content_searched` (≈:323), also
  `actor: "assistant"`.
- `GitService` (`git_service.rs`) redacts diffs (≈:887) and logs (≈:1330).
  Status and worktree listings are paths only.
- Search snippets come from the index, which is built from redacted text
  (`indexer.rs`).
- `AuditLog::record` (`audit.rs` ≈:49) redacts every field value and appends one
  `write_all` per event to `<data_dir>/audit/events.jsonl`, already shared by
  the shell, every session host and every worker (spec 110 D4). No event has a
  transport or process-id field.

### Semantic search, map and symbols

- `search_codebase` uses `IndexCache::get_or_build` (process-wide, in memory,
  with an optional FSEvents watcher). Semantic mode with
  `enable_semantic_search` goes through `VectorIndexCache` (`vector_index.rs`),
  whose model loading (`embeddings.rs`) **downloads** the embedding model from
  huggingface.co or the release mirror when it is not on disk, and saves
  vectors with `shared_file::write_replacing`.
- `WorkspaceEngine::repository_map` (`workspace_engine.rs` ≈:322) and
  `symbol_index` / `find_symbols` (≈:334, ≈:349) load or rebuild the stored
  map and symbol index under the data directory (atomic `write_replacing`,
  `repository_map.rs` ≈:875, `symbol_index.rs` ≈:738). `load_stored_map`
  (`repository_map.rs` ≈:897) reads without writing. `symbol_search` (≈:367)
  additionally starts a language-server definition pass;
  `symbol_references` / `symbol_implementations` (≈:396, ≈:429) wait on a
  language server. The CLI exposes `repo-map`, `symbols` and
  `symbol-references` (`damaian-cli/src/main.rs` ≈:314–370).

### Sessions

- `Session.origin` (`session.rs` ≈:46) exists, always `"user"`
  (`create_session` ≈:968 sets it), serialised in `session_json` (≈:5823) and
  by the shell (`desktop-shell/src/json.rs` ≈:733). This is spec 53's
  forward-looking stub; it resolved the local planning observation that spec
  53's requirement 7 waited on a field only this spec would add.
- `search_sessions` skips `origin != "user"` (≈:5359). `list_sessions` /
  `list_sessions_filtered` (≈:1405) do not filter on origin, and neither does
  the shell's session list.
- Agent tool rounds are recorded as an `assistant` summary message plus a
  `tool` message (`append_message`, `agentic_turn.rs` ≈:1365–1386);
  `append_message_with_kind` (≈:1349) tags engine status lines (spec 116).

### The CLI and packaging

- `damaian-cli/src/main.rs`: `main` (≈:63) runs `verify_data_dir_schema`
  (which may migrate) and `start_process_cleanup` (spec 46's sweep and
  shutdown handler) before `run`, which matches on the first argument.
  `engine_for_repo` (≈:848) builds a `WorkspaceEngine` from
  `Config::load_for_repository_reporting`. Many subcommands print to stdout.
- The Tauri bundle (`crates/desktop-app/tauri.conf.json`) has no
  `externalBin`. The DMG is built, signed, notarized and verified with
  `codesign --verify --deep --strict` in `.github/workflows/macos-dmg.yml`.

### Tests

- Mock MCP *servers* exist as shell scripts for the client tests
  (`tests/agent_tools.rs`, `desktop-shell/src/tests.rs`). Nothing drives a
  server from the client side over stdio in-process.
- `ChatEngine` tests reach `dispatch_read_only_action` directly
  (`chat/tests/evidence_tests.rs` ≈:492).

## Decisions

The owner decided D1, D4, D5 and the v1 tool scope (D10) on 2026-12-03. D5 is
the recommended option; D1, D4 and D10 are the owner's choice over the
recommendation, which was respectively the CLI without bundling, the launched
checkout only, and the in-app read tools only.
D2, D3 and D6–D9 are design choices made in writing the spec; each follows
from an answer, an existing rule or a precedent.

- **D1. The CLI hosts the server, and the app bundles the CLI.** `damaian
  mcp-serve --repository <path>`. (Recommended was the CLI only, with bundling
  as a follow-up; the alternative was a headless flag on `damaian-desktop`.)
  A DMG-only user has no `damaian` today, so the owner chose to ship it inside
  the bundle as a Tauri `externalBin`, signed and notarized with the app
  (proposal §5.8). Nothing is put on `PATH`.
- **D2. Read-only is derived from `action_effect`.** A tool is a candidate when
  its decoded `ToolAction` is `ActionEffect::ReadOnly`. No new marker on
  `ToolDefinition`: `action_effect` is already exhaustive, so a new variant
  cannot compile unclassified. Because the same function decides batching, a
  pinned-set test (the expected tool names) stands beside it, so a new
  read-only tool reaches the server only when someone adds it to that list on
  purpose. The two server-only tools have their own exhaustive classification.
- **D3. Derived caches are written as the app writes them.** The server may
  rebuild the in-memory index and write the map, symbol and vector caches
  through the atomic `write_replacing` the shell, session hosts and workers
  already share. Writing nothing at all would need no-write variants of three
  stores for no safety gain: the caches are derived from the repository, live
  in the data directory, and are already written concurrently. It writes
  nothing to the repository or to any other session.
- **D4. Worktrees are reachable as in the app.** (Recommended was the launched
  checkout only.) The in-app schemas are served with their `worktree` argument,
  and `list_worktrees` is exposed. Spec 60's rules bound it: only worktrees git
  has registered for the launched repository, inside the repository root or
  `allowed_roots`. Requirement 2 is worded accordingly: the *repository* is
  fixed, and a client can never name another one.
- **D5. A hidden session per connection, plus audit.** `origin:
  "mcp_server"`; created on the first `tools/call` (not at `initialize`), so
  clients that connect at startup and never call leave nothing; left out of
  the default list and search; opened without a composer. (Alternatives: audit
  only; sessions shown in the list.)
- **D6. One `mcp_server_call` audit event per call carries the attribution.**
  Rather than threading an actor and transport through `FileAccessController`,
  `NavigationService` and `GitService`, the server writes its own event
  (tool, redacted arguments, outcome, session, task, `transport: "stdio"`,
  pid, client name). The services' own events still say `actor: "assistant"`
  and link through `taskId`. Whether to give those events a truthful actor is
  context Q3.
- **D7. Hooks narrow; they never run.** The server runs no command, so it
  cannot run a `before_tool` hook. A read tool an enabled hook would match is
  left out of the set rather than served unhooked — a hook is a user-installed
  control, and bypassing it would widen.
- **D8. Semantic search never downloads.** The server uses the embedding model
  only when it is already on disk. Otherwise semantic mode falls back to the
  index's own ranking and the result says so. A client-launched process must
  not reach the network.
- **D9. Launch is passive.** `mcp-serve` refuses to start unless the data
  directory's schema is current (no migration by a process another tool
  started), skips spec 46's sweep (killing orphans is the app's or an
  interactive CLI's job, and the server's only children are short-lived
  `git` reads), resolves no model credential and never reads the Keychain
  (which could prompt with no window to answer it), and writes nothing but
  protocol to stdout.
- **D10. v1 adds `repository_map` and `find_symbol`.** (Recommended was the
  in-app read tools only.) Both read through `WorkspaceEngine` without
  `symbol_search`'s definition pass. The owner's choice also named symbol
  references; they are deferred (Q1) because they need a language server,
  which the server would have to start, and some language servers build the
  project into the repository.
- **D11. A new capability, `allow_mcp_server`.** Default on; off in
  OfflinePrivate, whose promise is that repository content does not leave
  Damaian's control — a client tool may forward what it reads to its own model.
  Restrict-only from repository and profile scope with an explicit overlay
  classification (no wildcard). It switches the whole server; there is no
  per-tool setting, so no setting can add a tool.
- **D12. Stdio only, tools only.** As the spec always said: no HTTP listener,
  no resources, prompts, sampling or elicitation, and `roots` ignored. The
  server never sends a request to the client.

## Open questions

- **Q1. Symbol references for a client.** Serving `symbol_references` needs a
  language server. Either a server process may start one (a configured user
  process, registered and killed by the server, with a note that some write
  build output), or references stay app-only. Decide before a follow-up spec;
  v1 excludes them.
- **Q2. Which client proves it.** Task 9's conformance check needs one or two
  real MCP clients the owner uses. Record which, and any protocol behaviour
  that was not portable, in proposal §7.
- **Q3. Truthful actors in the services' audit events.** `file_read`,
  `directory_listed` and `content_searched` hard-code `actor: "assistant"`,
  which is wrong for a server call (and for the CLI's `read`). D6 avoids
  changing them; a follow-up could pass the actor through. Record in
  OBSERVATIONS if it is still open at close-out.
