# Spec 52 tasks

**Started:** 2026-12-03 — **Done:** 2026-12-07 (planned 2026-12-03)

Implementation plan for [`proposal.md`](proposal.md). The code survey, the
owner's decisions (D1, D4, D5, D10) and the design decisions (D2, D3, D6–D9,
D11, D12) are in [`context.md`](context.md).

## Global constraints

- One task, one session (AGENTS.md).
- **Security boundaries hold.** The server is read-only: it never writes to the
  repository, runs no command (no hook, no language server, no MCP server, no
  `curl`), starts no turn and calls no model. The exposed set is computed —
  read-only (`action_effect`, D2) ∩ profile-permitted ∩ `allow_mcp_server` ∩
  not matched by a `before_tool` hook — and no setting can add a tool to it. The
  repository is fixed at launch; a client reaches only that repository and the
  worktrees git has registered for it, under spec 60's rules. Every returned
  text and every audited value goes through `SecretScanner`; every path through
  `PathPolicy`. There are no approvals, so nothing that needs one is reachable.
- **Client input is data.** Arguments, `clientInfo` and any other client text
  are values: redacted before they are stored or audited, never placed in a
  prompt, never used to pick a repository, profile or configuration value.
- **Repository config only tightens.** `allow_mcp_server` is restrict-only from
  repository and profile scope, with an explicit overlay classification (no
  wildcard).
- **The server is passive at launch (D9).** No data-directory migration, no
  orphan sweep, no Keychain access, nothing but protocol on stdout.
- **No network, no real client in automated tests.** Tests drive the protocol
  over in-memory pipes or the built `damaian` binary with a temporary
  `DAMAIAN_DATA_DIR`; semantic search tests never download a model. A test
  that needs a real MCP client or the user's checkout is `#[ignore]` with a doc
  comment saying how to run it. Agents never push and never build a release.
- **Order (file overlap).** Tasks run in number order, one at a time.
  - Task 1 edits `config.rs` and `profile.rs`, which spec 37 Task 1 also
    edits: never run the two at once.
  - Task 3 edits `chat/` (visibility and thin wrappers only): it never runs
    beside another spec's `chat/` task (the README's pairing rule), including
    spec 37 Task 7. Task 4 as built needed no `chat/` change; its two
    server-only tools call `WorkspaceEngine` directly.
  - Task 5 edits `session.rs`: it does not run beside another spec's task that
    edits `session.rs`.
  - Task 7 edits `app.js` and `style.css`: it waits until spec 37 Task 6 is
    done, or until no other spec's task holds those files.
  - Tasks 2, 6 and 8 touch no file another in-flight spec holds today.
- **Checks:** scoped checks per task, listed in each task. The workspace
  clippy and test suite stay with CI (AGENTS.md).
- **UI changes** are checked in the running app with
  `serves_the_ui_for_manual_inspection` on its own port
  (`DAMAIAN_UI_INSPECTION_PORT`, never 4765) and its own data directory,
  stopped by PID. Never write to the user's data directory.

| Task | State | Durable result |
|---|---|---|
| 1 · `allow_mcp_server` capability (req 3, 9; D11) | Done 2026-12-03 | `allow_mcp_server` (default `true`) in `Config`, `ConfigOverlay` and `ProfileCapabilities`, printed by `Config::to_policy_text` (and so `config-show` and the CLI) and named in `rule_label`; restrict-only in the merge beside `allow_git_branches` and carried by `split_profile_keys`, so a repository or profile can deny it and never grant it. `Some(false)` in OfflinePrivate only, with a comment citing this spec: content read through the server can leave through the client's model; ReadOnly, SafeLocal and Full keep the default. Docs: `docs/CONFIGURATION.md` row for the key (required by `config_reference`, and the only file outside the task's list). Tests: profile table gains a `server` column; a weakening case joins `every_capability_key_resists_weakening_from_repository_scope`; deny/grant and the policy text; a user `false` survives Full, which leaves it unset; `allow_mcp_servers` is reported as an unparsable repository key rather than accepted. Checks: `cargo clippy -p workspace-engine -p damaian-cli --all-targets --locked -- -D warnings` clean; `cargo nextest run -p workspace-engine --lib --test permission_profiles --test repository_config_trust --test config_reference`: 1011 passed, 7 skipped; `scripts/quality-gate.sh fmt node lint typos deny` ok; `npm run specs:check -- --strict` passed. Workspace clippy and tests are left to CI. |
| 2 · Stdio JSON-RPC server core (req 1, 5; D12) | Done 2026-12-03 | `crates/workspace-engine/src/mcp_server/{mod.rs,protocol.rs}`: `serve<R: BufRead, W: Write, H: ToolHandler>(reader, &mut writer, &mut handler) -> io::Result<()>` reads one JSON-RPC 2.0 message per line, ignores blank lines, caps a line at `MAX_LINE_BYTES` (1 MiB, newline excluded; a longer line is answered `-32600` with a null id and discarded unparsed), answers `-32700` for malformed JSON, `-32600` for an invalid envelope or params, `-32601` for every request method except `initialize`, `ping`, `tools/list`, `tools/call`, and never answers a notification (no id) of any method. `initialize` negotiates the client's version when it is in `SUPPORTED_PROTOCOL_VERSIONS` (`2025-06-18`, `2025-03-26`, `2024-11-05`), else `PROTOCOL_VERSION` (`2025-06-18`, now `pub` in `mcp.rs` so the server reuses it), answers `capabilities: { tools: { listChanged: false } }` and `serverInfo`, and hands `clientInfo.name` redacted then truncated to 80 chars to `ToolHandler::initialized`. `tools/call` before `initialize` is `-32600`; a missing name or non-object arguments are `isError: true` results; a handler `CallOutcome::Error` is a result, never a protocol error. Trait: `list(&self) -> Vec<ServedTool>`, `call(&mut self, name, arguments: Value) -> CallOutcome`, default `initialized(&mut self, name)` and default `redact(&self, text)` using `SecretScanner::default()`; `ServedTool` adds `annotations.readOnlyHint: true` on the way out because every served tool is read-only. Tests in `tests/mcp_server.rs` (16, all pass) cover the handshake and version fallback, redaction then truncation, the list shape, a call round trip and a failure result, each error code, invalid UTF-8, the 1 MiB boundary and oversized discard, notification silence, the five unadvertised capabilities (`roots/list`, `resources/list`, `prompts/list`, `sampling/createMessage`, `completion/complete`) as `-32601`, exact out-of-order id echo, and clean EOF including a partial final message. Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings` clean; `cargo nextest run -p workspace-engine --test mcp_server`: 16 passed; `scripts/quality-gate.sh fmt node lint typos deny` ok; `npm run specs:check -- --strict` passed. Workspace clippy and tests are left to CI. Deviations: made `crate::mcp::PROTOCOL_VERSION` public (a one-line visibility change outside the task's file list) instead of repeating the literal; added the default `initialized` and `redact` trait hooks so the protocol layer can hand over the client name and a configured handler can add the repository's secret patterns; chose `-32600` for an oversized line because the task named no code. Task 3: implement `ToolHandler` in this module; `list` supplies the schemas unchanged and the protocol adds only `readOnlyHint`; `call` receives a JSON object and must return `CallOutcome::Error` for refusals; this layer holds no session, audit or profile state beyond the `initialized` boolean and the client name passed to the handler. |
| 3 · The computed read set and its dispatch (req 2–4; D2, D4, D7, D8) | Done 2026-12-03 | `chat/`: `ActionEffect`/`action_effect` and `ActionOutcome` are `pub(crate)`; `action_effect`'s doc comment now says it decides MCP server exposure. `read_only_tool_definitions(shell)` builds the in-app universe and keeps a definition only when its schema-generated placeholder call decodes through `tool_action_from_call` to a `ReadOnly` action — the filter is derived, never a read-only name list. `decode_tool_call` and `decoded_action_for_definition` are `pub(crate)` wrappers; `ChatOrchestrator::dispatch_mcp_read_only_action` refuses a non-`ReadOnly` action and otherwise calls `dispatch_read_only_action`, so path policy, worktrees, redaction and audit are the in-app ones. `ChatOrchestrator` gained a default-false `mcp_server_mode` flag set only on the server's clone. `mcp_server/catalogue.rs`: `ToolCatalogue::for_repository` = decoded in-app reads ∩ `profile_permits` for the effective profile ∩ `allow_mcp_server` ∩ no active `before_tool` hook; `ServerHandler` implements `ToolHandler`, serves the in-app schemas unchanged (protocol adds `readOnlyHint`), decodes a call's real arguments, admits it by decoded-action variant (not name), dispatches, and returns the in-app text through the configured `SecretScanner`. Semantic no-download: `EmbeddingModel::load_if_present` verifies files without creating or downloading, `shared_model_if_present` caches that attempt separately, and `VectorIndexCache::semantic_search_allowed_without_download` returns whether embeddings ranked the result; the server adds a one-line note when they did not. Tests: 11 new cases in `tests/mcp_server.rs` (pinned eight; every write/turn/notes/fetch/web/MCP name absent and refused; outside paths, `../` and absolute paths; restricted path; registered and unregistered worktrees; seeded secrets in `read_file`, `search_content`, `read_git_diff`; active hook; `allow_mcp_server = false`; semantic fallback with `models/` never created). Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings` clean; `cargo nextest run -p workspace-engine --test mcp_server` 27 passed; `cargo nextest run -p workspace-engine --lib` 859 passed, 6 skipped; `cargo run -p eval-harness -- run --tier deterministic` completed; `scripts/quality-gate.sh fmt node lint typos deny` ok; `npm run specs:check -- --strict` passed. Workspace clippy and tests are left to CI. Deviation/implementation discovery: hooks have no declarative matcher — every enabled `before_tool` hook sees every call — so an *active* hook removes **all** candidates, not just `read_file`; a repository hook that is pending review, declined or changed since review is not active and does not narrow, matching what would run in the app. Task 4: add a `ServerOnlyTool` enum and its exhaustive classification to `mcp_server/`, extend `ToolCatalogue`/`ServerHandler::call` under the same profile/allow/hook narrowing, and add the two names to the pinned test. Task 5: `ServerHandler::new` currently takes the `Session` and `Task`; replace that with creation on the first `tools/call` (origin `mcp_server`), use the stored scanner/client name for redaction and audit, and record each call and its outcome. |
| 4 · `repository_map` and `find_symbol` (req 10; D10) | Done 2026-12-04 | `mcp_server/server_tools.rs`: `ServerOnlyTool` (`RepositoryMap`, `FindSymbol { query, limit }`) with an exhaustive `effect` returning `ActionEffect::ReadOnly` (a new variant must be classified), server-only schemas and descriptions, and decoding that trims `query`, rejects an empty one, defaults `limit` to 50 and caps it at the CLI's 50. Text formatters for the map (`MapLoad` header, roots, exclusions) and symbol matches (`name kind path:line root provenance`, no source text) live in the same module. `catalogue.rs` gives each entry a `CatalogueTool` (`InApp(ToolAction)` or `ServerOnly(ServerOnlyTool)`); the server-only tools join `for_repository` after the `allow_mcp_server`/hook early return, with the profile axis asked through a read-class probe (`ListDirectory`/`SearchContent`, placeholder arguments never dispatched), and admission stays by discriminant. `ServerHandler` now holds a cloned `WorkspaceEngine`, dispatches `repository_map` through `WorkspaceEngine::repository_map` and `find_symbol` through `find_symbols` (never `symbol_search`), and sends both results through the configured `SecretScanner`. The pinned list is renamed `PINNED_TOOLS` and gains both names after the eight in-app reads. Tests in `tests/mcp_server.rs` (5 new, 32 in the file, plus the renamed pinned-set test): a map and symbol match from a fixture; a secret on a symbol's source line and in its path is redacted with `REDACTED` visible; a configured fake `language_server.rust` that would touch a marker is never started by either tool; a `secrets/**` file's symbol is not returned while another symbol still is; and malformed `find_symbol` arguments are a tool error. The pinned set now holds ten names. Two unit tests in `server_tools.rs` cover the limit default/cap and the empty-query refusal. No `chat/`, `workspace_engine.rs` or CLI change was needed: the two tools call `WorkspaceEngine` directly, and the CLI's formatters were not moved, so the map text duplicates `damaian repo-map`'s and `find_symbol` omits the CLI's load header because `find_symbols` returns matches only. Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings` clean; `cargo nextest run -p workspace-engine --test mcp_server`: 32 passed; `cargo nextest run -p workspace-engine --lib mcp_server::server_tools`: 2 passed; `scripts/quality-gate.sh fmt node lint typos deny` ok; `npm run specs:check -- --strict` passed. Workspace clippy and tests are left to CI. Task 5: `ServerHandler::new` still takes the `Session` and `Task`; create them on the first `tools/call`, keep the same engine/root/scanner for both server-only tools, and record each of the ten tools' calls. The server-only calls write no per-call read audit event of their own beyond the map/symbol store's events, so Task 5's `mcp_server_call` is their attribution record. |
| 5 · Server sessions and audit (req 6, 7; D5, D6) | Done 2026-12-04 | `SessionStore::create_session_with_origin` (with `create_session` delegating to `USER_ORIGIN`); new `OriginFilter` (`UserOnly` default, `All`) and `list_sessions_filtered_by_origin`, with `list_sessions_filtered`/`list_sessions` keeping their signatures but defaulting to `UserOnly`. `USER_ORIGIN`/`MCP_SERVER_ORIGIN` exported. `ServerHandler::new` is now `(engine, repository_root, refused_repository_keys) -> Result<Self>`: it records `mcp_server_started` (repository id, pid, exposed tool names, refused keys) and keeps the engine/root/scanner plus the redacted client name from `initialized`. On the first `tools/call` it creates one `mcp_server` session titled `MCP server: <client>` (or `MCP server connection`) and one task for the connection; a list-only connection creates nothing. Each call records the dispatcher's one-line summary as an `assistant` message and the redacted result as a `tool` message, then writes one `mcp_server_call` audit event (tool, arguments redacted then bounded to 4000 chars, outcome `success`/`error`, sessionId, taskId, `transport: "stdio"`, pid, clientName, repositoryId). A new default `ToolHandler::finished` hook, called by `serve` only on a clean EOF, marks the connection task `complete` and writes `mcp_server_stopped`; a killed server leaves the task `created`, and because the launch sweep (`classify_all`) lists only `user` origins through the default filter, it never becomes an interrupted-user-work card. No new message kind was needed; proposal §7 records that. Crash recovery needed no `recovery.rs` change: `classify_session` called directly on a server session would still classify its open task, but no production path does that (the launch sweep and the shell sweep both use `list_sessions`, now origin-filtered). Tests: 5 new in `tests/mcp_server.rs` (list-only connection leaves no session; a call creates one hidden `mcp_server` session with summary and result recorded and search absent; `mcp_server_started`/`mcp_server_call` tags, pid and client name with a seeded secret redacted in arguments; clean EOF completes the task and audits the stop; a killed connection leaves no dangling action marker and no recovery card while a user task still is recovered) and 2 new in `tests/session_origin.rs` (server origin round trip plus default-hidden/All-visible; filter parsing). Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings` clean; `cargo nextest run -p workspace-engine --test mcp_server --test session_origin --test session_search_export --test crash_recovery` 93 passed, 2 skipped; `scripts/quality-gate.sh fmt node lint typos deny` ok; `npm run specs:check -- --strict` passed. Workspace clippy and tests are left to CI. Deviations: added the `ToolHandler::finished` hook to the protocol layer (explicit clean-EOF signal rather than `Drop`, which cannot distinguish a clean end from a killed process); `new` takes the refused keys and returns `Result` so a failed `mcp_server_started` audit is not silent; `initialized` redacts/truncates the client name again so a direct handler caller is bounded too; the connection task records provider/name `mcp_server`/`none` because it is not a model turn. Task 6: construct with `ServerHandler::new(&engine, &repository_root, report.rejected_key_names().into_iter().map(str::to_string).collect())?` after the `allow_mcp_server`/`allowed_roots` checks, then pass it to `serve`; started/stopped, the session, and per-call audit are already handled here, so the subcommand must not write duplicates. |
| 6 · `damaian mcp-serve` (req 1, 2, 8; D1, D9) | Done 2026-12-04 | `crates/damaian-cli/src/mcp_serve.rs` (new) plus `main.rs`: `main` recognises `mcp-serve` after an optional leading `--no-color` and before `verify_data_dir_schema`/`start_process_cleanup`, so the server neither migrates the data directory nor runs spec 46's sweep. `mcp_serve::run` parses `--repository <path>` (and `--repository=<path>`), loads `Config::load_for_repository_reporting`, refuses a schema marker that is not current without writing it, refuses `allow_mcp_server = false`, builds the engine (no credential or Keychain resolution), canonicalises through `PathPolicy::canonical_root`, prints refused repository keys to stderr, constructs `ServerHandler::new(&engine, &root, refused)` exactly as Task 5's note said, and hands `stdin.lock()`/`stdout.lock()` to `serve`. Every diagnostic goes to stderr; nothing else writes to stdout. `usage()` lists the subcommand. Tests in `tests/mcp_serve.rs` (8) spawn `CARGO_BIN_EXE_damaian` with a temp `DAMAIAN_DATA_DIR` and fixture repo: handshake/list/`read_file`/`search_content` end to end with every stdout line parsed as a JSON-RPC response (the stdout guard); schema markers `0` and `999` refused and left byte-identical; a missing marker refused; `allow_mcp_server=false` and a repository outside `allowed_roots` exit before reading a request with empty stdout; `roots/list`, unknown methods and an unknown tool leave user config, repository config and the repository byte-identical; a live server and an in-process `WorkspaceEngine` write to the same data directory at once, then both sessions and a parseable audit log containing `in_process_event`, `mcp_server_started`, `mcp_server_call`, `file_read` and `mcp_server_stopped` are read back; `--help` lists the subcommand. Three inline unit tests cover command recognition, both repository argument forms, and marker parsing. Checks: `cargo clippy -p damaian-cli --all-targets --locked -- -D warnings` clean; `cargo nextest run -p damaian-cli --locked`: 28 passed; `scripts/quality-gate.sh fmt node lint typos deny` ok; `npm run specs:check -- --strict` passed. Workspace clippy and tests are left to CI. Deviations: the non-migrating schema check reads `schema.conf` in the CLI module (copying the engine's small marker parser) instead of adding a read-only entry point to `workspace-engine`, because Task 6's file list is CLI-only; a missing marker is refused rather than initialized, because a server launched by another tool must create nothing (D9) and can tell the user to run any other command once. Added `serde_json` to `damaian-cli`'s `[dev-dependencies]` (already in `Cargo.lock` through `workspace-engine`; the lock gains one dependency line) so the tests can assert the stdout guard; that is the only file outside the task's list apart from `Cargo.lock`. Tasks 7 and 8: Task 7 needs no CLI change — server sessions already carry `origin: "mcp_server"` and the default origin filter hides them; the shell route and sidebar only need the filter and the read-only view. Task 8 bundles this same binary; the client command is `damaian mcp-serve --repository <path>` (the bundled path in Task 9's docs). |
| 7 · Server sessions in the desktop app (req 7) | Done 2026-12-04 | `/api/sessions` parses `origin=user|all` through the engine's `OriginFilter` (default `UserOnly`) and refuses any other value, so `mcp_server` sessions are hidden unless the caller asks for `all`. The sidebar has a persistent **Show MCP server sessions** toggle (`localStorage` key `damaian:showMcpServerSessions`, off by default) built in `app.js` and appended to `.projects-panel`; `fetchProjectSessions` adds `origin=all` only while it is on, and turning it off while a server session is open returns to a new session. A server session opens read-only: `loadSession` records its origin/title, the thread header gains `.thread-mcp-meta` naming the client from the `MCP server: <client>` title, and `body.mcp-server-session` hides the prompt box, composer actions and status slot. The composer is also disabled through `syncComposerLock` and `sendChatPrompt` refuses with a stated message. The turn-starting routes refuse non-user origins through `refuse_mcp_server_turn` in ask/ask-stream, continue-task, continue-worker-result, verify, continue-repair and fetch-decision, after the engine is built and before an adapter or task is created. `session_json` already carried `origin`, so `json.rs` needed no change. The style guide gains an **MCP server sessions** specimen (header, sidebar toggle, call rows); the inspection harness seeds a `MCP server: Claude Code` session with one summary and one tool row and prints its id. Tests: 1 route test (default hidden, `all` shown with origin, `user` explicit, invalid refused), 1 turn-refusal test (`/api/ask` refuses before any message starts), and 1 app-source test (origin query, remembered toggle, textContent header, read-only send/lock, CSS hiding). Checks: `cargo clippy -p desktop-shell --all-targets --locked -- -D warnings` clean; `cargo nextest run -p desktop-shell --locked`: 420 passed, 28 skipped; `scripts/quality-gate.sh fmt node lint typos deny` ok; `node --check` and `npm run lint:web` ok (one pre-existing non-descending-specificity warning). Live check on the inspection harness at port 4901 with its temp data directory: `/api/sessions` omitted the seeded server session by default and returned it with `origin=all`, `/api/session` returned its `origin: "mcp_server"` and the two recorded rows, a hand-sent `/api/ask` was refused 500 with the read-only message, and the served `app.js`/`style.css` contained the toggle and read-only rules. The browser click itself was not driven (no browser driver available); the app-source test covers that wiring. Deviation: `turn_api.rs` is outside Task 7's file list but is the only place the turn-starting routes live. Records: `proposal.md`'s Status line and the `docs/specs/README.md` row now say Tasks 1–8; `npm run specs:check -- --strict` passed. Workspace clippy and tests are left to CI. |
| 8 · Bundle the CLI in the app (req 11; D1) | Done 2026-12-04 | `crates/desktop-app/tauri.bundle.conf.json` (new) carries the only `bundle.externalBin: ["binaries/damaian"]`; it is merged by the DMG build, not by `tauri.conf.json`, because a missing sidecar genuinely breaks ordinary builds. Verified directly: with `TAURI_CONFIG` holding the setting and no file present, `cargo clippy -p desktop-app` panicked in `build.rs` with `resource path 'binaries/damaian-aarch64-apple-darwin' doesn't exist`; with a temporary dummy file at that path the same command succeeded and `tauri-build` copied it to `target/debug/damaian` (dummy then removed), and plain clippy passed again. `.github/workflows/macos-dmg.yml` builds `cargo build -p damaian-cli --release --locked --target aarch64-apple-darwin` before the Tauri build and copies it to `crates/desktop-app/binaries/damaian-aarch64-apple-darwin`; bundle verification now fails unless `Contents/MacOS/damaian` is executable, runs `codesign --verify --strict` on it, keeps `codesign --verify --deep --strict` on the app, and in the stable branch compares the CLI's first `Authority=` line with the app's (preview is ad-hoc, so it gets the verify and the presence check only). `docs/DEVELOPMENT.md` (Build a macOS DMG) documents the staging step and why the setting is bundle-only; `.gitignore` ignores `crates/desktop-app/binaries/`. Deviation: `package.json`'s `desktop:build` and `desktop:build:preview` gained `--config tauri.bundle.conf.json` (outside the task's file list) so the local npm path and the workflow use the same config; without it a local DMG would silently omit the CLI. Updated the stale "Tasks 1–6 of nine done" phrase in `proposal.md`'s Status line and the `docs/specs/README.md` row to "1–6 and 8", and spec 14 §5.3's `package.json` snippet so it still shows the current script text. Checks: `cargo clippy -p desktop-app --all-targets --locked -- -D warnings` clean (baseline, with the dummy sidecar plus bundle config, and after cleanup); `cargo nextest run -p desktop-app --locked`: 2 passed; `scripts/quality-gate.sh fmt node lint typos deny` ok. The DMG itself, its signing, notarization and stapling were **not** checked locally: they need Apple signing identities and the Tauri CLI, so the bundle is left to the owner's DMG workflow run. Workspace clippy and tests are left to CI. |
| 9 · Documentation, client check and close-out (req 12) | Done 2026-12-07 | **Landed (agent, 2026-12-06):** `docs/USER_GUIDE.md` gains **MCP Server Mode** (after MCP Servers, in Contents): launching, the bundled path, a generic client configuration with `/Applications/Damaian.app/Contents/MacOS/damaian mcp-serve --repository <path>`, the ten tools, how the set is computed (profile, `allow_mcp_server`, hooks: an active `before_tool` hook hides every tool), the semantic no-download fallback, `allow_mcp_server`, the hidden sessions and audit events, and that it cannot write or run anything; **The Command-Line Tool** no longer says the CLI is absent from the app; the Safety Model gains a line. `docs/TROUBLESHOOTING.md` gains **MCP server mode will not start, or a client sees no tools** (every launch refusal with its stderr text, the stdout-is-protocol rule, why tools are missing, where sessions and audit events are, with `jq`) and two symptom-index rows. `SECURITY.md` gains **MCP Server Mode** and a bullet under Data That Leaves Your Machine. **Scripted client check** (not a real client) passed and is recorded in proposal §7: a Python script drove the built `damaian mcp-serve` over stdio against a `$TMPDIR` repository with the fake key `AKIAIOSFODNN7EXAMPLE`, its own `DAMAIAN_DATA_DIR` and `allowed_roots`; initialize, tools/list (ten tools), `read_file`, `search_content`, `search_codebase` (semantic fell back with its note; keyword), `repository_map`, `find_symbol`, outside paths, `run_command` and an unregistered worktree. The key was redacted everywhere and absent from the data directory, the outside paths were refused with the in-app text, a list-only connection left no session, and the calls appear in one `mcp_server` session and as eleven `mcp_server_call` audit events with pid and client name. Proposal §7 also records D2's marker, the semantic fallback and server-session rendering. **Not done:** `docs/PLAN/OBSERVATIONS.md` could not be written from the agent's sandbox, so Q1 and Q3 are not recorded there yet (the rows were handed to the owner). **Real-client check (2026-12-07):** passed against the installed app (server 0.88.0, the bundled `Contents/MacOS/damaian`, signed with team `2U557HMVJG`); proposal §7 *Clients tested* records it. opencode 2.4.3 made every call: redaction, `find_symbol`, `repository_map`, and refusal of both outside paths, with the session and `mcp_server_call` audit events written. Claude Code 2.1.220 completed the handshake and `tools/list` only, because the headless run's own sign-in had expired. opencode probes `server/discover` (answered `-32601`) before `initialize`. A background OpenCode service keeps a server alive while it holds stdin. Sidebar visibility was not rechecked (separate data directory). **Close-out (2026-12-07):** Q1 and Q3 were already in OBSERVATIONS (rows 114 and 115, added 2026-12-06), so that box is ticked without a new row. The v0.88.0 DMG run succeeded and the installed app holds the signed `Contents/MacOS/damaian`, which closes Task 8's open proof. The full seven-check gate passed in CI on 2026-12-07, as the Quality jobs of the v0.88.0 DMG run (the standalone Quality run on the same commit was cancelled). Status, this header, the README row and **What to build next** say Done; the CHANGELOG `Unreleased` line "Let another tool read your repository through Damaian…" is removed. No spec's `Depends on:` names #52, so nothing is promoted. USER_GUIDE and TROUBLESHOOTING already describe the feature (Task 9, 2026-12-06). **Checks (2026-12-06):** `scripts/quality-gate.sh fmt node lint typos deny`: fmt, node, lint and typos ok; deny ok when rerun outside the sandbox, which cannot lock the advisory database; `npm run specs:check -- --strict` passed. Docs only, so no Rust check was needed; the workspace clippy and test suite are left to CI. |

## Task 1 · `allow_mcp_server` capability (req 3, 9; D11)

- [x] `allow_mcp_server: bool` in `Config`, `ConfigOverlay` and
      `ProfileCapabilities`; default `true`. Restrict-only from repository and
      profile scope, classified explicitly beside `allow_git_branches`; a
      repository overlay setting it to `true` over a `false` is refused and
      appears in `RepositoryConfigReport`.
- [x] Built-in profiles: `Some(false)` in OfflinePrivate, with a comment citing
      this spec (content read through the server can leave through the
      client's model). ReadOnly, SafeLocal and Full keep the default.
- [x] `config-show` / the policy text prints it with the other capabilities.
- [x] Tests: profile values; the restrict-only refusal and its report; user
      config `false` wins over a profile that leaves it unset; an unknown
      repository key near the name (`allow_mcp_servers`) is reported, not
      silently accepted.

Files: `crates/workspace-engine/src/{config.rs,profile.rs}` and their tests.
Checks: `cargo clippy -p workspace-engine -p damaian-cli --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --lib` plus the profile and
repository-config integration tests.

## Task 2 · Stdio JSON-RPC server core (req 1, 5; D12)

- [x] New module `crates/workspace-engine/src/mcp_server/` (`mod.rs`,
      `protocol.rs`) with `serve<R: BufRead, W: Write>(reader, writer,
      handler)`: one JSON-RPC 2.0 message per line; a 1 MiB line cap (an
      oversized line gets an error response and is discarded unparsed);
      `-32700` for malformed JSON, `-32600` for an invalid request, `-32601`
      for any method other than `initialize`, `ping`, `tools/list`,
      `tools/call`; notifications (`notifications/initialized`,
      `notifications/cancelled`, anything else) are accepted and never
      answered. EOF ends the loop cleanly.
- [x] `initialize`: negotiates the protocol version (the client's when this
      server supports it, else the client half's `2025-06-18`), answers
      `capabilities: { tools: { listChanged: false } }` and `serverInfo`, and
      hands `clientInfo.name` (redacted, truncated to 80 chars) to the handler.
      `tools/call` before `initialize` is an error.
- [x] A `ToolHandler` trait (`list() -> Vec<ServedTool>`, `call(name,
      arguments) -> CallOutcome`) so the protocol layer knows no tool; a tool
      failure is a result with `isError: true`, never a protocol error. The
      server never writes a request to the client.
- [x] Tests over in-memory pipes with a stub handler: handshake and version
      negotiation; list and call round trip; each error code; oversized line;
      a notification gets no response; `roots/list`, `resources/list`,
      `prompts/list`, `sampling/createMessage` and `completion/complete` are
      `-32601`; out-of-order ids are echoed exactly; EOF mid-stream exits
      without a panic.

Files: `crates/workspace-engine/src/{mcp_server/,lib.rs}`,
`crates/workspace-engine/tests/mcp_server.rs` (new).
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test mcp_server`.

## Task 3 · The computed read set and its dispatch (req 2–4; D2, D4, D7, D8)

- [x] In `chat/`, only what the server needs, without changing agent
      behaviour: a `pub(crate)` function returning the in-app tool definitions
      whose decoded action is `ActionEffect::ReadOnly` (derived by decoding,
      not by a name list), a `pub(crate)` decode entry over
      `tool_action_from_call`, and a `pub(crate)` `ChatEngine` method that
      refuses any non-`ReadOnly` action and otherwise calls
      `dispatch_read_only_action`. A doc comment on `action_effect` says it now
      decides what MCP server mode exposes.
- [x] `mcp_server/catalogue.rs`: the exposed set = candidates ∩
      `profile_permits` for the repository's effective profile ∩
      `allow_mcp_server` ∩ not matched by an enabled `before_tool` hook for the
      repository. Served with the in-app schemas (including `worktree`, D4)
      and `annotations: { readOnlyHint: true }`.
- [x] Dispatch: decode → refuse if not in the set (by decoded action, not by
      name) → dispatch; the result text is what the agent would see.
- [x] Semantic search never downloads (D8): a load-only-if-present path for
      the embedding model; without the model, fall back to the index's own
      ranking with a one-line note in the result.
- [x] Tests: the exposed names equal a pinned list (the eight in-app reads),
      and the test's failure message says to review a new read-only tool for
      server exposure before adding it; every write-class, turn-shaping,
      notes, fetch, web and MCP tool name is absent, and calling one by name
      is refused; a path outside the repository returns the in-app refusal
      text; `../` and an absolute path are refused; an unregistered
      `worktree` returns spec 60's refusal naming the reachable worktrees, a
      registered one is read; a seeded secret is redacted in `read_file`,
      `search_content` and `read_git_diff`; a restricted path is refused; a
      `before_tool` hook matching `read_file` removes it from the list;
      `allow_mcp_server = false` yields an empty set; semantic mode with no
      model on disk falls back without network (no download attempted).

Files: `crates/workspace-engine/src/chat/{tools.rs,tool_definitions.rs,tool_decoding.rs,actions.rs}`
(visibility and thin wrappers only), `crates/workspace-engine/src/mcp_server/catalogue.rs`,
`crates/workspace-engine/src/{vector_index.rs,embeddings.rs}` (load-only path),
`crates/workspace-engine/tests/mcp_server.rs`.
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test mcp_server --lib`;
`cargo run -p eval-harness -- run --tier deterministic` (the agent's tool
dispatch is touched).

## Task 4 · `repository_map` and `find_symbol` (req 10; D10)

- [x] A `ServerOnlyTool` enum (`RepositoryMap`, `FindSymbol { query, limit }`)
      with an exhaustive classification `match`, schemas and decoding in
      `mcp_server/`. `find_symbol` takes `query` and an optional `limit`
      (capped as the CLI caps it).
- [x] Dispatch through `WorkspaceEngine::repository_map` and `find_symbols` —
      never `symbol_search`, `symbol_references` or anything that touches
      `LanguageServerHub`. Text output (engine-side formatting; the CLI's
      formatters may move into the engine if that avoids a duplicate) goes
      through `SecretScanner`.
- [x] Both join the computed set under the same narrowing as Task 3; the
      pinned list gains the two names.
- [x] Tests: a map and a symbol match from a fixture repository; a symbol
      whose source line holds a seeded secret is redacted; with a
      `language_server.<language>` configured to a fake executable that writes
      a marker file, neither tool starts it (marker absent); a restricted file's
      symbols are not returned.

Files: `crates/workspace-engine/src/{mcp_server/,workspace_engine.rs (formatting only, if moved)}`,
`crates/damaian-cli/src/main.rs` (only if its formatters move),
`crates/workspace-engine/tests/mcp_server.rs`.
Checks: `cargo clippy -p workspace-engine -p damaian-cli --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test mcp_server`.

## Task 5 · Server sessions and audit (req 6, 7; D5, D6)

- [x] `SessionStore::create_session_with_origin` (or an origin parameter);
      `"mcp_server"` sessions titled for the client. Created on the first
      `tools/call` of a connection, with one task for the connection; the
      task is finished when the connection ends cleanly.
- [x] Each call recorded in that session as the agent's tool rounds are (a
      summary line and the redacted result, through the existing message
      events); record in proposal §7 whether a new message kind was needed.
- [x] `ArchivedFilter`'s neighbour: an origin filter for `list_sessions_filtered`
      whose default admits `"user"` only; every existing caller keeps its
      current result.
- [x] Audit: `mcp_server_call` per call (tool, redacted arguments, outcome,
      session, task, `transport: "stdio"`, pid, client name);
      `mcp_server_started` (repository id, pid, exposed tool names, refused
      repository keys) and `mcp_server_stopped`.
- [x] Crash recovery: a server task left open by a killed server is not
      reported as interrupted user work (read tools leave no dangling action
      marker; prove it with a test rather than assuming).
- [x] Tests: a list-only connection creates no session; a call creates one
      `mcp_server` session with the call recorded; it is absent from the default
      list and from search, present with the filter; audit events carry the
      tags and no unredacted argument (seeded fake secret in an argument); a
      killed server leaves no recovery card.

Files: `crates/workspace-engine/src/{session.rs,mcp_server/,recovery.rs (only if needed)}`,
`crates/workspace-engine/tests/mcp_server.rs`.
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test mcp_server --test session_origin --test session_search_export --test crash_recovery`.

## Task 6 · `damaian mcp-serve` (req 1, 2, 8; D1, D9)

- [x] `damaian mcp-serve --repository <path>` (a `mcp_serve.rs` module in the
      CLI). `main` recognises it before `verify_data_dir_schema` and
      `start_process_cleanup`: it checks the schema without migrating
      (refusing with the version found unless current), runs no sweep, and
      installs no shutdown handler beyond a clean exit.
- [x] Builds the engine from `Config::load_for_repository_reporting` without
      resolving model credentials or touching the Keychain; canonicalises the
      repository through `PathPolicy::canonical_root`; stops before
      `initialize` with a stderr message and non-zero exit when
      `allow_mcp_server` is off or the root is not allowed; prints refused
      repository keys to stderr.
- [x] Wires stdin/stdout into Task 2's `serve` with the Task 3–5 handler. A
      guard (test) that nothing else writes to stdout during a session.
- [x] `usage()` lists the subcommand.
- [x] Tests (spawning the built binary, `CARGO_BIN_EXE_damaian`, with a
      temporary `DAMAIAN_DATA_DIR` and fixture repository, as
      `tests/data_schema_refusal.rs` already does): handshake, list,
      a file read and a search end to end; every stdout line parses as
      JSON-RPC; an outdated schema marker is refused and left unmigrated;
      `allow_mcp_server = false` and a repository outside `allowed_roots` exit
      before `initialize`; no protocol message changes repository, profile or
      configuration (config files byte-identical after a session that sends
      `roots`, unknown methods and unknown tools); a server and an in-process
      engine writing a user session to the same data directory run at once
      with both logs and the audit log parseable afterwards.

Files: `crates/damaian-cli/src/{main.rs,mcp_serve.rs}`,
`crates/damaian-cli/tests/mcp_serve.rs` (new).
Checks: `cargo clippy -p damaian-cli -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p damaian-cli`.

## Task 7 · Server sessions in the desktop app (req 7)

- [x] The shell's session list route passes the origin filter: `mcp_server`
      sessions are hidden by default and returned with an explicit parameter.
- [x] The session sidebar gets a "Show MCP server sessions" toggle (off by
      default, remembered like other list toggles).
- [x] A server session opens read-only: its calls render with the existing
      rows, a one-line header says which client read the repository through
      MCP server mode, and there is no composer, mode picker or turn action.
      The route that starts a turn refuses an `mcp_server` session.
- [x] Style-guide specimen for the server-session header.
- [x] Live check on the inspection harness with a seeded server session:
      hidden by default, shown with the toggle, no composer, a typed message
      cannot be sent.

Files: `crates/desktop-shell/src/{session_api.rs,routes.rs,json.rs}`,
`crates/desktop-shell/static/{app.js,style.css}`, `docs/ui-style-guide.html`,
route tests and the harness seed in `crates/desktop-shell/src/tests.rs`.
Checks: `cargo clippy -p desktop-shell --all-targets --locked -- -D warnings`;
`cargo nextest run -p desktop-shell`; `scripts/quality-gate.sh node lint`.

## Task 8 · Bundle the CLI in the app (req 11; D1)

- [x] The DMG workflow builds `damaian` (`-p damaian-cli --release`, target
      `aarch64-apple-darwin`) before the Tauri build and places it where
      Tauri's `externalBin` expects it (`binaries/damaian-aarch64-apple-darwin`).
- [x] Add `externalBin` without breaking ordinary builds: first check whether
      `tauri-build` fails a plain `cargo build -p desktop-app` when the sidecar
      file is missing. If it does, put `externalBin` in a bundle-only config
      merged by the DMG workflow (`tauri build --config …`) rather than in
      `tauri.conf.json`, so `cargo clippy --workspace` in CI never needs the
      binary. Record which in the progress row.
- [x] The workflow's verification lists `Contents/MacOS/damaian`, checks it is
      signed with the app's identity, and the existing
      `codesign --verify --deep --strict` still passes.
- [x] `docs/DEVELOPMENT.md` (Build a macOS DMG): the extra build step for a
      local DMG.
- [x] The built-binary path is git-ignored.

Files: `crates/desktop-app/{tauri.conf.json or a bundle-only config}`,
`.github/workflows/macos-dmg.yml`, `.gitignore`, `docs/DEVELOPMENT.md`.
Checks: `cargo clippy -p desktop-app --all-targets --locked -- -D warnings`
(proves ordinary builds still work); `scripts/quality-gate.sh typos`. The
bundle itself is verified by the owner's DMG workflow run, recorded in the
progress row; agents do not build or publish a release.

## Task 9 · Documentation, client check and close-out (req 12)

- [x] `docs/USER_GUIDE.md`, `docs/TROUBLESHOOTING.md` and `SECURITY.md` per
      proposal §5.9, including a client configuration example with the
      bundled path `/Applications/Damaian.app/Contents/MacOS/damaian` and the
      `--repository` argument.
- [x] Client check (owner, context Q2; a scripted stdio check passed on
      2026-12-06 and is in proposal §7, but it is not a client): connect one or two real MCP clients to
      a scratch repository with a seeded fake secret; read a file, search,
      the map and a symbol; confirm the secret is redacted, a path outside the
      repository is refused, and the calls show in the hidden session and the
      audit log. Record clients and any non-portable behaviour in proposal §7.
- [x] Proposal §7 implementation notes (D2's marker, the semantic fallback,
      server-session rendering).
- [x] Record context Q1 (symbol references) and Q3 (service audit actors) in
      OBSERVATIONS if still open.
- [x] Close out: Status, the README row, **What to build next**, the
      CHANGELOG `Unreleased` line, every `Depends on:` naming this spec,
      `npm run specs:check -- --strict`.

Checks: `scripts/quality-gate.sh fmt node lint typos deny`.
