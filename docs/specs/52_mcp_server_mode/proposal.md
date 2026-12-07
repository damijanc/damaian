# Feature Spec: MCP Server Mode

Status: Done 2026-12-07 (planned 2026-12-03 as a folder spec, started 2026-12-03; all nine tasks in [tasks.md](tasks.md); the full seven-check gate passed in CI on 2026-12-07, in the v0.88.0 DMG run)
Order: 52 of 53
Plan: `docs/PLAN/04_phase_4_customization_and_extensibility.md`, Phase 4,
Work Package 6 (Could). That directory is local-only and not committed, so the
reference is a name rather than a link; this spec is self-contained. The code
survey and the owner's decisions are in [context.md](context.md).
Depends on: [#31](../31_permission_profiles/proposal.md) (the profile the exposed set
narrows) — built (Done 2026-10-06); [#33](../33_mcp_management_and_deferred_discovery/proposal.md)
(the MCP runtime) — built (Done 2026-11-30). Both were built before this spec
started. While it was in progress some tasks shared files with
[#37](../37_pull_request_creation/proposal.md) (`config.rs`, `profile.rs`,
`chat/`, `app.js`, `style.css`); tasks.md's order rule kept them apart.
Everything else named below is a cross-reference, not a prerequisite.
Related implementation specs:
[`06_mcp_support.md`](../06_mcp_support.md) (the client half, whose protocol
constants and redaction helpers this reuses),
[`33_mcp_management_and_deferred_discovery/proposal.md`](../33_mcp_management_and_deferred_discovery/proposal.md)
(client-side management; the mirror-image rules in §5.6 come from it),
[`31_permission_profiles/proposal.md`](../31_permission_profiles/proposal.md) (the profile a server
process narrows and can never widen),
[`34_repository_config_trust_boundary.md`](../34_repository_config_trust_boundary.md)
(the scope rules that decide who chooses the repository),
[`47_agent_working_capability/proposal.md`](../47_agent_working_capability/proposal.md) (the read
tools this exposes),
[`60_worktree_aware_read_tools/proposal.md`](../60_worktree_aware_read_tools/proposal.md)
(the `worktree` argument and the worktree tools, exposed here under the same rules),
[`24_repository_map_and_monorepo_boundaries/proposal.md`](../24_repository_map_and_monorepo_boundaries/proposal.md)
and [`25_symbol_and_relationship_index/proposal.md`](../25_symbol_and_relationship_index/proposal.md)
(the map and symbol index the two server-only tools read),
[`53_session_search_and_export/proposal.md`](../53_session_search_and_export/proposal.md)
(whose `Session.origin` stub this fills),
[`46_process_registry_and_orphan_sweep/proposal.md`](../46_process_registry_and_orphan_sweep/proposal.md),
[`14_developer_id_signing_and_notarization.md`](../14_developer_id_signing_and_notarization.md)
(the signing path the bundled CLI joins). See also [`SECURITY.md`](../../../SECURITY.md).

## 1. Motivation

Damaian knows things about a repository that nothing else does: an indexed
semantic search ([spec 02](../02_semantic_search.md)), redaction that is applied on
every read path, a path policy, a repository map
([spec 24](../24_repository_map_and_monorepo_boundaries/proposal.md)) and a symbol
index ([spec 25](../25_symbol_and_relationship_index/proposal.md)). All of it is
reachable only from Damaian's own window.

A user who spends part of their day in another tool has two options today:
switch windows, or give that tool raw filesystem access and lose every guarantee
in the list above. The roadmap deliberately defers "broad IDE replacement", and
that deferral is right; but it leaves the question of how Damaian's
understanding of a repository reaches anywhere else, and the answer should not
be "it does not".

MCP is already in the codebase as a client ([spec 06](../06_mcp_support.md)). The
same protocol runs in the other direction. The cost is small; the constraint is
that a server has no user interface, and therefore no way to ask for
permission — which is what makes this a read-only feature and Could-tier rather
than a larger one.

## 2. Current State

Summarised; [context.md](context.md) §Survey has the file references.

- **`mcp.rs` is client-only.** `McpClient`, `McpRuntime` and the stdio and HTTP
  transports consume servers. Nothing reads JSON-RPC from stdin or answers
  `initialize`, `tools/list` or `tools/call`.
- **A read-only classification already exists, and it is exhaustive.**
  `action_effect` (`chat/tools.rs`) maps every `ToolAction` variant, with no
  wildcard arm, to `ReadOnly`, `WritesRepository`, `ShapesTurn` or `Notes`.
  Eight variants are `ReadOnly`: `read_file`, `list_directory`,
  `search_content`, `search_codebase`, `read_git_status`, `read_git_diff`,
  `list_worktrees` and `read_git_log`. Today it decides batching; this spec
  makes it load-bearing for a security property.
- **The read paths are already safe and shared.** `dispatch_read_only_action`
  (`chat/actions.rs`) is the single dispatcher for those eight tools. It
  resolves `worktree` through spec 60's `resolve_worktree`, applies the
  session's path restriction, and calls `FileAccessController`,
  `NavigationService` and `GitService`, which resolve through `PathPolicy`,
  redact through `SecretScanner` and write `file_read`, `directory_listed`,
  `content_searched` and git audit events. Those events carry
  `actor: "assistant"`; nothing records a transport or a process id.
- **Profiles do not gate reads.** `profile_permits` returns no limit for any
  read tool, in every built-in profile; no capability says whether a
  repository may be served to another tool.
- **The map and symbols are CLI-only.** `WorkspaceEngine::repository_map` and
  `find_symbols` back `damaian repo-map` and `damaian symbols`; neither is a
  model tool. Symbol *references* come only from a language server.
- **`Session.origin` exists and is always `"user"`.** Spec 53 added it as a
  stub for this spec; session search already skips non-user sessions, the
  session list does not.
- **The packaged app does not ship the CLI.** The Tauri bundle has no
  `externalBin`; a user who installed the DMG has no `damaian` command.
- **Every CLI command migrates the data directory and sweeps orphans first.**
  `main` runs `ensure_data_dir_schema` and spec 46's orphan sweep before
  dispatching any subcommand.
- **Approval requires a human.** Every approval surface in the product is a
  dialog in the desktop shell. There is no headless approval.

## 3. Requirements

1. `damaian mcp-serve --repository <path>` runs Damaian as an MCP server over
   stdio, exposing a **read-only** tool set (§5.2). It never writes to the
   repository, runs no command, starts no model turn and calls no model.
2. The repository a server process serves is fixed at launch by whoever
   launched it. A connected client can never choose, change or widen it. A
   client may read the git worktrees registered for that repository under
   [spec 60](../60_worktree_aware_read_tools/proposal.md)'s rules, exactly as
   the in-app agent may, and nothing else.
3. The exposed set is computed, not listed: the intersection of the tools
   classified read-only, the tools the repository's effective
   [spec 31](../31_permission_profiles/proposal.md) profile permits, and the
   new `allow_mcp_server` capability. A tool added later is excluded until it
   is classified, and no setting can add a tool to the set.
4. Every call passes through the same decoding, path policy, worktree
   resolution, redaction and audit as the equivalent call inside the app.
5. Requests from a connected client are untrusted data and are never treated
   as instructions to Damaian. Nothing a client sends reaches a model, and
   nothing it sends is logged unredacted.
6. A server process's activity is visible and attributable afterwards in the
   app: a session of origin `mcp_server` per connection, and an audit record
   per call tagged with transport, process id and client name.
7. Server sessions are left out of the default session list and session
   search; the user can show them, and cannot start a turn in one.
8. Running as a server changes nothing about the app: no exclusive lock, no
   writes to the user's own sessions, no schema migration, no orphan sweep, and
   no contention with a desktop session on the same repository.
9. `allow_mcp_server` is on by default, off in the OfflinePrivate profile, and
   restrict-only from repository and profile configuration.
10. Two tools exist only in the server: `repository_map` and `find_symbol`.
    They read the stored or freshly derived map and symbol index and start no
    language server.
11. The packaged app ships the `damaian` CLI inside its bundle, signed and
    notarized with it, so a user who installed only the DMG can launch the
    server.
12. `docs/USER_GUIDE.md` documents launching the server, a client
    configuration example, what it exposes, and that it cannot write or run
    anything.

## 4. Non-goals

- **Exposing anything that writes.** No `propose_patch`, `edit_file`,
  `run_command`, `fetch_url`, browser diagnostic, MCP call, configuration
  change or commit. A write needs an approval, an approval needs a human, and a
  server has none. This is the boundary that makes the spec small, and it is
  not an interim limitation to relax later — a writing MCP server would need
  its own approval channel, which is a different spec.
- **Exposing the agent itself.** The server offers Damaian's *knowledge of a
  repository*, not a "run an agent task" tool. A client that could start a turn
  would be starting a billed, mutating process with no approval surface.
- **Symbol references and implementations.** They come from a language server,
  which is a configured process the server would have to start, and some
  language servers build the project (writing into the repository's build
  directory). Deferred; see context Q1.
- **Remote transports.** Stdio only. An HTTP server is a listening socket with
  an authentication story, and there is no reason to open one to reach a local
  tool.
- **Multiple repositories per process.** One process, one repository
  (requirement 2). A client wanting two starts two.
- **MCP resources, prompts, sampling, roots and elicitation.** The server
  advertises only `tools`. It never sends a request to the client, so it can
  never ask the client's model anything.
- **Replacing the desktop app or the CLI.**
- **Any change to the client half.** [Spec 06](../06_mcp_support.md) and
  [spec 33](../33_mcp_management_and_deferred_discovery/proposal.md) are untouched.

## 5. Design

### 5.1 Entry point and launch

`damaian mcp-serve --repository <path>`, a subcommand of the existing CLI rather
than a fourth binary — it shares configuration loading, engine construction and
the audit log, and a separate binary would duplicate all three (context D1).
The packaged app carries the same binary at `Damaian.app/Contents/MacOS/damaian`
(§5.8).

The repository comes from the launching argument. It is not in the protocol,
there is no tool that sets it, and the `roots` a client may announce are
ignored. It is canonicalised through `PathPolicy::canonical_root`, so a
repository outside a non-empty `allowed_roots` is refused at launch.

Launch differs from the other subcommands in what it does *not* do (context
D9): it refuses to start when the data directory's schema is not current rather
than migrating it, skips spec 46's orphan sweep (a process another tool
started is not the one to kill Damaian's orphans), resolves no model
credential and never touches the Keychain. Stdout carries protocol messages
only; every diagnostic goes to stderr.

Configuration loads with the repository's own scope rules intact
([spec 34](../34_repository_config_trust_boundary.md)). If the effective
`allow_mcp_server` is off, the process prints why to stderr and exits non-zero
before answering `initialize`. The configuration report's refused repository
keys are printed to stderr and audited.

### 5.2 The exposed set

| Tool | Source | Why it is safe to expose |
|---|---|---|
| `read_file` | in-app, [spec 47](../47_agent_working_capability/proposal.md) | Read-only, path-policed, redacted |
| `list_directory` | in-app, spec 47 | Read-only, path-policed |
| `search_content` | in-app, spec 47 | Read-only, path-policed, redacted |
| `search_codebase` | in-app, [spec 02](../02_semantic_search.md) | Read-only, path-policed, redacted snippets |
| `read_git_status`, `read_git_diff`, `read_git_log` | in-app | Read-only; diff and log are redacted. [Spec 35](../35_commit_preparation/proposal.md)'s warning about redacted diffs concerns *committing* from one, which this cannot do |
| `list_worktrees` | in-app, [spec 60](../60_worktree_aware_read_tools/proposal.md) | Read-only; lists only worktrees registered for this repository |
| `repository_map` | server-only, [spec 24](../24_repository_map_and_monorepo_boundaries/proposal.md) | Read-only, derived from the index |
| `find_symbol` | server-only, [spec 25](../25_symbol_and_relationship_index/proposal.md) | Read-only, derived from the index; no language server |

The in-app rows are not a list in code. The set is computed from the in-app
tool definitions: a definition is a candidate when the `ToolAction` it decodes
to has `action_effect == ReadOnly` (context D2). `action_effect` is an
exhaustive `match` with no wildcard, so a new `ToolAction` variant cannot
compile until someone classifies it, and a new read-only tool is still held
back by a pinned-set test (§6) until someone decides it belongs in the server.
The two server-only tools are variants of a `ServerOnlyTool` enum with the same
exhaustive classification.

The candidates are then narrowed, never widened:

- by `profile_permits` for the repository's effective profile (reads have no
  limit today; a future profile limit on reads applies here automatically);
- by `allow_mcp_server` (all or nothing);
- by hooks: a candidate an enabled `before_tool` hook
  ([spec 32](../32_hooks/proposal.md)) would match is left out, because the
  server runs no commands and therefore cannot run the hook (context D7).

The in-app schemas are served as they are, `worktree` argument included
(context D4), with `annotations: { readOnlyHint: true }`. The descriptions are
the in-app ones; a wording that tells the model what the *app* does (for example
"it needs no approval") is acceptable to a client.

`search_codebase` in semantic mode uses the embedding model only when it is
already on disk; the server never downloads one. Without it, semantic mode
falls back to the index's own ranking and says so in the result (context D8).

### 5.3 Protocol

JSON-RPC 2.0 over stdio, one message per line, as MCP's stdio transport
specifies. The server answers `initialize` (protocol version negotiated: the
client's when supported, else `2025-06-18`, the version the client half
speaks; capabilities `{ tools: { listChanged: false } }`), `ping`,
`tools/list` and `tools/call`, and accepts `notifications/initialized` and
`notifications/cancelled`. Every other method is answered with
`-32601 Method not found`; a malformed message with `-32700` or `-32600`.
A line longer than a fixed cap (1 MiB) is answered with an error and
discarded without being parsed. Requests are handled one at a time, in order.

A tool call's failure — a refused path, a refused worktree, an unknown tool,
bad arguments — is a `tools/call` result with `isError: true` and the same
message the in-app agent would get, not a protocol error. Closing stdin ends
the process cleanly.

### 5.4 Dispatch

`tools/call` decodes the name and arguments with the same decoder the agent's
tool calls use, so validation and bounds are identical, then:

- the eight in-app tools go through `dispatch_read_only_action`, the single
  dispatcher the agent uses, on the server session and task (§5.5). A
  `worktree` is resolved there by spec 60's rules; a refusal names the
  reachable worktrees exactly as in the app.
- `repository_map` and `find_symbol` call `WorkspaceEngine::repository_map` and
  `find_symbols`, never `symbol_search` (which starts a language-server
  definition pass). Their text output goes through `SecretScanner` before it
  is returned.

Nothing else is reachable: a decoded action that is not in the computed set is
refused before dispatch, whatever its name.

### 5.5 Visibility and audit

On the first `tools/call` of a connection the server creates a session of its
own: `origin: "mcp_server"`, titled for the client (`clientInfo.name`, redacted
and truncated), with one task for the connection (context D5). A connection
that only lists tools creates no session, so clients that connect at startup
and never call do not leave empty sessions behind. Each call is recorded in that
session the way the agent's tool rounds are: a one-line summary and the
redacted result, through the existing session events, so the existing session
view renders it.

Every call also writes one `mcp_server_call` audit event through
`AuditLog::record` with the tool, the redacted arguments, the outcome, the
session and task, `transport: "stdio"`, the process id and the client name
(context D6). The underlying read events (`file_read`, …) are still written by
the services and carry the same `taskId`. A process writes
`mcp_server_started` (repository id, pid, the exposed tool names) and
`mcp_server_stopped`. A user who wonders what read their repository at 14:20
finds it in the same place they would find anything else.

The session list hides `mcp_server` sessions by default, as search already
does ([spec 53](../53_session_search_and_export/proposal.md) §5.6); a toggle
shows them. Opening one shows its calls with no composer, so no turn can start
in it.

### 5.6 The client is untrusted, in both directions

[Spec 33](../33_mcp_management_and_deferred_discovery/proposal.md) establishes that a remote
MCP server's claims about itself cannot lower an approval requirement. The
mirror image holds here and is easy to forget: **a connected client's requests
are data.**

Concretely — a tool call's arguments are values, never instructions; a client
cannot cause Damaian to read outside the repository and its registered
worktrees, start a turn, spend a token, run a command, or write a file; text a
client sends is never appended to a prompt; and a client-supplied name or
description never reaches a model, because the server process never calls one.

Nothing is logged that a client sends without redaction, because a client can
send anything, including something that looks like a credential.

### 5.7 Isolation from a running app

Requirement 8. The server takes no exclusive lock. What it writes under the
data directory is limited to: its own session log, audit events through the
append path that already tolerates concurrent writers, and the derived index,
map and symbol caches through the same atomic `write_replacing` the desktop
shell, session hosts and workers already share (context D3). It writes nothing
to the repository and nothing to any other session.

[Spec 46](../46_process_registry_and_orphan_sweep/proposal.md) governs process
lifetime. A server started by another tool is that tool's child and is not in
Damaian's registry — it is not Damaian's to sweep, and killing a process the app
did not start is precisely the mistake spec 46 exists to prevent. The server
spawns only short-lived `git` reads, never a language server or an MCP server.

### 5.8 The bundled CLI

The DMG build compiles `damaian` for `aarch64-apple-darwin` and adds it to the
app bundle as a Tauri `externalBin`, so it lands in `Contents/MacOS/` and is
signed, notarized and stapled with the app; the workflow's
`codesign --verify --deep --strict` check covers it. The updater replaces the
whole bundle, so the CLI updates with the app. The user guide gives the bundled
path for a client's configuration; nothing is installed onto `PATH`.

### 5.9 Documentation

`docs/USER_GUIDE.md`: how to launch it, the bundled path, a worked configuration
for a generic MCP client, what it exposes, `allow_mcp_server`, and explicitly
that it cannot write or run anything. `docs/TROUBLESHOOTING.md`: the launch
refusals (schema, `allow_mcp_server`, `allowed_roots`), where server sessions
and audit events are, and that anything written to stdout other than protocol
breaks the client. `SECURITY.md`: the server boundary.

## 6. Acceptance Criteria

- An MCP client connects over stdio, lists tools, and reads a file, a search
  result, the repository map and a symbol from the configured repository.
- The advertised tool list equals the pinned expected set and contains no tool
  that can write, run a command, fetch, call an MCP server or start a turn —
  asserted against the computed set, so a newly classified read-only tool
  fails the test until it is deliberately added.
- A tool call with a path outside the repository is refused by `PathPolicy`,
  with the in-app refusal text; a `worktree` that is not registered for the
  repository is refused with spec 60's message.
- A file containing a seeded secret is returned redacted, in `read_file`,
  `search_content`, `read_git_diff` and `find_symbol` output alike.
- No protocol message can change the repository, the profile or any
  configuration value; `roots`, unknown methods and unknown tools change
  nothing.
- `allow_mcp_server = false` in the profile or user config stops the process
  before `initialize`; a repository config setting it to `true` over a
  profile's `false` is refused and reported; OfflinePrivate starts no server.
- A read tool matched by an enabled `before_tool` hook is not advertised.
- Every call appears in the audit log tagged with transport, process id and
  client name, and in a hidden `mcp_server` session that opens without a
  composer.
- A server process and a desktop session can run against the same repository
  at once without either failing or corrupting state.
- The DMG contains `Contents/MacOS/damaian`, and the signing verification in
  the DMG workflow passes with it.
- The local checks from `AGENTS.md` pass, and the full seven-check gate passes
  in CI.

## 7. Implementation Notes

To be completed during implementation. Record:

- Which clients were tested against, and any protocol assumption that turned out
  not to be portable.
- That the read-only intersection in §5.2 is derived from `action_effect`
  (context D2), which is now load-bearing for a security property: a change to
  any arm's class changes what another tool can read.
- Whether semantic search's fallback (§5.2) fired in practice.
- How server sessions render in the existing view, and any session event that
  needed a new kind. As built (Task 5), **no new event kind was needed**: a
  call is recorded with the existing `message_appended` events as an
  `assistant` summary followed by a `tool` result, the same pair an agent tool
  round writes. `origin: "mcp_server"` plus the default origin filter keep the
  session out of the session list and search.

### Clients tested (context Q2)

**Done 2026-12-07** against the installed app (server `0.88.0`, the bundled
`/Applications/Damaian.app/Contents/MacOS/damaian`, signed with team
`2U557HMVJG`). Setup matched the scripted check below: a scratch Git
repository with `AKIAIOSFODNN7EXAMPLE` in `src/lib.rs`, a file beside it, its
own `DAMAIAN_DATA_DIR` with `allowed_roots=<repository>`, and a wrapper script
that logged both directions of stdio. Each client was configured only for that
run, without changing its own settings.

| | Claude Code 2.1.220 | opencode 2.4.3 (`deepseek/deepseek-flash`) |
|---|---|---|
| Asked for | `2025-11-25`; server answered `2025-06-18`, accepted | First a `server/discover` probe (`2026-07-28` in `_meta`), answered `-32601`; then `initialize` with `2025-11-25`, answered `2025-06-18`, accepted |
| Capabilities sent | `roots` (`listChanged: true`), `elicitation` | `roots`, `elicitation` (form, url), `extensions.io.modelcontextprotocol/events` |
| `roots/list` | Never needed: the server does not ask | Same |
| Calls made | Handshake and `tools/list` only: the headless run then failed on its own expired sign-in, before any model turn | `read_file`, `search_content`, `search_codebase`, `repository_map`, `find_symbol`, and `read_file` with `../outside.txt` and its absolute path |
| `isError` results | Not reached | Shown to the model as errors (opencode wraps tools in a code-mode `execute`; a refusal threw) |
| `-32600` | None | None |

What opencode saw: the key as `[REDACTED_AWS_ACCESS_KEY_…]` in `read_file`,
`search_content` and `search_codebase`; `find_symbol` gave
`retry_with_backoff function src/lib.rs:3 . heuristic`; `repository_map` one
root `.` (`Cargo.toml`); both outside paths came back `isError` with "Path
resolves outside the selected repository". A `search_content` call with the
wrong argument name (`query` for `pattern`) was rejected by opencode's own
schema check and never reached the server. Afterwards: the raw key appeared
nowhere under the data directory or in the server's stdout; `git status` was
empty; stderr was empty; one session `MCP server: opencode` with
`origin: "mcp_server"`; and in the audit log, `mcp_server_call` per call with
`clientName`, outcome `success` or `error`, the services' `file_read` and
`content_searched`, and a `mcp_server_started`/`mcp_server_stopped` pair per
process. The session's place in the app's sidebar (the **Show MCP server
sessions** toggle) was not rechecked, because the check used its own data
directory; Task 7's route test and live check cover it.

Not portable, but handled: opencode's `server/discover` probe before
`initialize` (the `-32601` answer is what it expects, and it falls back), and a
long-lived client host. `opencode mcp list` without `--standalone` handed the
configuration to the user's background OpenCode service, which started a
server and held its stdin open after the CLI exited. The server stayed up, as
it should while its client holds the pipe, and logged `mcp_server_stopped`
when stdin closed. A user who points a background service at Damaian should
expect one server process per repository for as long as that service runs.

To repeat it: point the client at
`/Applications/Damaian.app/Contents/MacOS/damaian mcp-serve --repository <scratch repo>`
(the user guide's configuration example), with a scratch repository holding a
seeded fake secret such as `AKIAIOSFODNN7EXAMPLE` (AWS's documented example
key). Read a file, search, ask for the repository map and a symbol, and try a
path outside the repository. Confirm the secret shows as `[REDACTED_…]`, the
outside path is refused, and the calls appear in the hidden `mcp_server`
session (sidebar toggle) and as `mcp_server_call` in the audit log. Record: the
client and version, the protocol version it asked for, whether it sent
`roots`, whether it shows `isError` results as errors, and anything it did that
the server answered `-32601` or `-32600`.

### Scripted client check (2026-12-06)

A script, not a real client, drove the built `target/debug/damaian mcp-serve`
over stdio with one JSON-RPC message per line. Setup: a throwaway Git
repository under `$TMPDIR` whose `src/lib.rs` holds
`pub const KEY: &str = "AKIAIOSFODNN7EXAMPLE";` and a `retry_with_backoff`
function; a file beside it, outside the repository; its own
`DAMAIAN_DATA_DIR`, initialised by running `damaian --help` once (the server
itself refuses a directory without a schema marker); user config
`allowed_roots=<repository>` and `enable_semantic_search=true`. Nothing
contacted the network, and no model was on disk.

| Step | Result |
|---|---|
| `initialize` (`2025-06-18`, `clientInfo.name` `spec52-scripted-check`) | Answered `2025-06-18`, `capabilities: { tools: { listChanged: false } }`, `serverInfo: damaian` |
| `tools/list` | The ten pinned tools, each with `readOnlyHint: true`; in-app schemas include `worktree` |
| A connection that only listed tools | No session created; only `mcp_server_started` and `mcp_server_stopped` audited |
| `read_file src/lib.rs` | Content with `[REDACTED_AWS_ACCESS_KEY_…]` in place of the key |
| `search_content` for `AKIA` | One match, redacted the same way |
| `search_codebase`, semantic mode | Index ranking plus the note "Semantic ranking was unavailable because the embedding model is not on disk, and MCP server mode does not download it"; no `models/` or `vector-index/` directory was created |
| `search_codebase`, keyword mode | The function's chunk, redacted |
| `repository_map` | `map built (none stored)`, one root `.` (`Cargo.toml`), languages markdown, rust, toml |
| `find_symbol` `retry` and `KEY` | `retry_with_backoff function src/lib.rs:3`, `KEY constant src/lib.rs:1`, provenance `heuristic`; no source text |
| `read_file ../outside.txt` and its absolute path | `isError: true`, "Path resolves outside the selected repository" |
| `run_command` | `isError: true`, "No tool named `run_command` is available in MCP server mode." |
| `read_file` with an unregistered `worktree` | `isError: true`, spec 60's refusal ("not a registered worktree … no reachable worktrees") |
| Close stdin | Exit 0; no stray stdout; nothing on stderr |

Afterwards: one session, `origin: "mcp_server"`, titled
`MCP server: spec52-scripted-check`, with a `mcp_server`/`none` connection task
that ended `complete`, and an `assistant` summary plus `tool` result per call
(refusals included). The audit log held `mcp_server_started` (pid, the ten tool
names, no refused keys), eleven `mcp_server_call` events with `transport:
"stdio"`, pid, client name, outcome `success` or `error` and the redacted
arguments, the services' `file_read` and `content_searched` with the same
`taskId`, and `mcp_server_stopped`. The raw key appeared nowhere under the
data directory. The repository stayed clean (`git status` empty), and the
`run_command` call created nothing. Whether the session is hidden from the
sidebar was not re-checked here; Task 7's route test and live check cover
that. One launch first failed with "Unknown config key: enable_index_watcher"
on stderr and exit 1: that key is not a user config key, and the server, like
the app, refuses a user config it cannot load. The troubleshooting table lists
it.

### D2's marker: `action_effect` is load-bearing

The exposed set is derived, as context D2 decided. `read_only_tool_definitions`
decodes each in-app tool definition's schema-generated placeholder call
through `tool_action_from_call` and keeps the definition only when
`action_effect` says `ReadOnly`; there is no name list. So `action_effect`
(`chat/tools.rs`) now decides what another tool can read, not only batching,
and its doc comment says so. Changing any arm's class changes the server's
surface. Two guards stand beside it: the match has no wildcard, so a new
`ToolAction` cannot compile unclassified, and `PINNED_TOOLS` in
`tests/mcp_server.rs` fails until a new read-only tool is added on purpose.
`ServerOnlyTool::effect` gives the two server-only tools the same exhaustive
treatment. Admission at call time is by decoded action variant, not by name.

### Semantic fallback (D8)

The fallback fires whenever semantic mode is asked for and the embedding model
is not already in the data directory: `EmbeddingModel::load_if_present` checks
the files without creating or downloading anything, and the result ends with
the one-line note. It fired in the scripted check, which had no model on disk.
With the model present (the app downloaded it earlier into the same data
directory), semantic ranking is used and there is no note; that path is
covered by the shared vector index code, not exercised here. A real client's
use will mostly depend on whether the user has semantic search on in the app.

### Server-session rendering

No new event kind was needed (Task 5). A call is a `message_appended` pair: an
`assistant` one-line summary from the dispatcher ("Read `src/lib.rs`",
"Find symbols matching `KEY`.", "Attempted to call `run_command`.") and a
`tool` message with the redacted result or refusal. The existing session view
renders these as an agent's tool rounds. Task 7 added only the read-only
frame: the sidebar toggle **Show MCP server sessions** (`origin=all`), a
header line naming the client from the `MCP server: <client>` title, no prompt
box or composer actions, and turn routes that refuse a non-user origin. The
connection task is recorded with provider `mcp_server` and model `none`
because it is not a model turn.

### Still open after Task 9

- Context **Q1** (symbol references for a client) and **Q3** (truthful actors
  in the services' audit events) are still open, and recorded in the local
  planning observations; neither changes v1.
- The bundled CLI inside a signed DMG: verified 2026-12-07. The v0.88.0 DMG
  run succeeded, and the installed app holds `Contents/MacOS/damaian` signed
  with team `2U557HMVJG`; *Clients tested* above used it.
