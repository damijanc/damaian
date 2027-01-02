# Troubleshooting

This is the full reference for diagnosing problems with Damaian, for users and
developers alike: where state is written, what is logged and what is not, what
each failure means, and how to reproduce one outside the UI. The
[User Guide](USER_GUIDE.md) explains how to use the app; building, testing and
releasing it, including a slow local quality gate, are in
[Development](DEVELOPMENT.md); repository conventions for contributors and
coding agents are in [AGENTS.md](../AGENTS.md).

## Contents

- [Symptom index](#symptom-index)
- [Conventions](#conventions)
- [Triage order](#triage-order)
- [Process model](#process-model)
- [Where state lives](#where-state-lives)
- [Logs](#logs)
- [Turns, recovery and workers](#turns-recovery-and-workers)
- [Inspecting configuration](#inspecting-configuration)
- [Reproducing outside the UI](#reproducing-outside-the-ui)
- [Common failures](#common-failures)
- [Resetting state](#resetting-state)
- [What to collect for a bug report](#what-to-collect-for-a-bug-report)

## Symptom index

| Symptom | Section |
|---------|---------|
| The app refuses to start: port 4765 is in use | [Port 4765](#port-4765) |
| The data directory is refused at startup | [The data directory is refused at startup](#the-data-directory-is-refused-at-startup) |
| macOS blocks the first launch | [The packaged app will not launch](#the-packaged-app-will-not-launch) |
| Something works from Terminal but not from the app (a key, a command, an MCP server) | [The app does not see your shell's environment](#the-app-does-not-see-your-shells-environment) |
| Model calls fail | [Model calls fail](#model-calls-fail) |
| No Thinking row, or an engine line ("I've prepared a patch…") drawn as a full answer bubble | [Thinking rows and status rows](#thinking-rows-and-status-rows) |
| The provider refused a call (rate limit, quota, auth) | [Provider refusal classifications](#provider-refusal-classifications) |
| A refusal offered no switch to another provider | [A refusal offered no switch to my other provider](#a-refusal-offered-no-switch-to-my-other-provider) |
| Damaian looks stopped: nothing seems to happen, or a baseline runs for minutes | [Damaian looks stopped](#damaian-looks-stopped) |
| A turn stopped early, or asks *Answer now* / *Continue* | [A turn stopped early](#a-turn-stopped-early-which-budget-ran-out) |
| A worker stopped on its task budget, a full request, or no progress | [A worker stopped on its approved task budget](#a-worker-stopped-on-its-approved-task-budget-a-full-request-or-no-progress) |
| An older decision card disappeared, or a waiting task became cancelled | [An older decision card is gone](#an-older-decision-card-is-gone) |
| A crash-recovery card, or a task marked unknown outcome | [After a crash: what recovery decided](#after-a-crash-what-recovery-decided) |
| A push or pull request was refused, failed, or its outcome is unknown | [A push or pull request was refused, or its outcome is unknown](#a-push-or-pull-request-was-refused-or-its-outcome-is-unknown) |
| Processes left over after a crash | [After a crash: what was still running](#after-a-crash-what-was-still-running) |
| **Add image** is greyed out, **Send** stays off, or an image is refused | [Images in a message](#images-in-a-message) |
| A worker won't start | [A worker will not start](#a-worker-will-not-start) |
| A worker shows *Interrupted* or *Ended* | [A worker shows Interrupted, or Ended](#a-worker-shows-interrupted-or-ended) |
| The worker board stops updating | [The board or the control strip stops updating](#the-board-or-the-control-strip-stops-updating) |
| No *Start worker* or *Work here instead* button on handoff prompts | [An answer has handoff prompts but no Start worker](#an-answer-has-handoff-prompts-but-no-start-worker) |
| Worktrees left over after a crash | [Leftover worktrees after a crash](#leftover-worktrees-after-a-crash) |
| Rewind did not restore a file, or reports a conflict | [Checkpoints and rewind](#checkpoints-and-rewind) |
| The assistant replies but never proposes a patch | [The assistant replies but never proposes a patch](#the-assistant-replies-but-never-proposes-a-patch) |
| Applying a patch fails with a conflict, "Target file changed after patch generation", or a line reads **Files changed since this patch · reworked** | [Patch apply fails with a conflict](#patch-apply-fails-with-a-conflict) |
| A patch is refused as modifying a protected task path, and there is no panel to change it | [A patch was refused because a task path is protected](#a-patch-was-refused-because-a-task-path-is-protected) |
| "This session is already working: …", or a request refused with 409 `session_working` | [This session is already working](#this-session-is-already-working-409-session_working) |
| Archive or delete refused: "This session is working (…). Stop it first" | [This session is already working](#this-session-is-already-working-409-session_working) |
| A message sent during a turn was not taken, or came back into the prompt box | [A message sent while Damaian works](#a-message-sent-while-damaian-works) |
| "This session's process stopped unexpectedly" | [A session host stopped](#a-session-host-stopped) |
| Two sessions working at once: is shared state safe? | [What several processes share](#what-several-processes-share) |
| A session or worker is missing from the sidebar or the Workers board | [A session is missing from the sidebar](#a-session-is-missing-from-the-sidebar) |
| A plan was declined with changes, but no revised plan came back | [Declining a plan with changes](#declining-a-plan-with-changes) |
| An `edit_file` proposal is refused | [An `edit_file` proposal is refused](#an-edit_file-proposal-is-refused) |
| `Refused: …` from a mode, a profile or the command policy | [The assistant was refused](#the-assistant-was-refused-the-session-mode-the-permission-profile-or-the-command-policy) |
| `Refused by hook …`, or a hook blocked, warned, timed out or did not run | [A hook refused, blocked, or did not run](#a-hook-refused-blocked-or-did-not-run) |
| A skill is not offered, is refused, is pending or invalid, or stopped working | [A skill is not offered, was refused, or stopped working](#a-skill-is-not-offered-was-refused-or-stopped-working) |
| A command that used to run unasked now asks | [A command that used to run unasked now asks](#a-command-that-used-to-run-unasked-now-asks) |
| A command I approved for this session asks again | [A command approved for this session asks again](#a-command-approved-for-this-session-asks-again) |
| A setting will not stick, or a repository config key has no effect | [Configuration layers](#configuration-layers), [Why a rule is in force](#why-a-rule-is-in-force) |
| Memory will not save, a project's memory is missing (including a shallow clone), or the store was refused | [Memory](#memory) |
| A memory was or was not recalled, is marked "may be out of date", or disappeared from recall | [Memory](#memory) |
| Damaian did not remember what you decided, or remembers something wrong | [What you decide and how you work](#what-you-decide-and-how-you-work) |
| Damaian did not remember how the code works, a note is not shown, or a note file cannot be read | [Notes about how the code works](#notes-about-how-the-code-works) |
| A sentence I deleted or edited in Settings is still in a file | [The old text of a sentence is still on disk](#the-old-text-of-a-sentence-is-still-on-disk) |
| A permission profile key has no effect | [A permission profile key had no effect](#a-permission-profile-key-had-no-effect) |
| A file read or search result was cut short | [A file read or search result was truncated](#a-file-read-or-search-result-was-truncated) |
| A page the agent tried to read was not fetched, or a fetch approval did not appear after a reload | [A fetch was refused](#a-fetch-was-refused) |
| A file is missing from the model's context | [A file the model should see is missing from context](#a-file-the-model-should-see-is-missing-from-context) |
| Why a file was not consulted, or a pin or restriction is not taking effect | [The context inspector: why a file was not consulted](#the-context-inspector-why-a-file-was-not-consulted) |
| Why a file or search hit was excluded, or what a turn's context actually held | [Reading a turn's context manifest](#reading-a-turns-context-manifest) |
| A `worktree` argument is refused | [A `worktree` argument is refused](#a-worktree-argument-is-refused) |
| `list_worktrees` shows none from a worktree session | [`list_worktrees` shows no worktrees from a worktree session](#list_worktrees-shows-no-worktrees-from-a-worktree-session) |
| A project root is missing or wrong, or a command ran in the wrong directory | [Repository roots and the repository map](#repository-roots-and-the-repository-map) |
| Symbol search shows only `likely` results, or a configured language server will not start | [Symbol search shows only likely results, or a language server will not start](#symbol-search-shows-only-likely-results-or-a-language-server-will-not-start) |
| A language-server diagnostic never appears | [Symbol search shows only likely results, or a language server will not start](#symbol-search-shows-only-likely-results-or-a-language-server-will-not-start) |
| Findings are missing, stale, or cannot be opened | [Findings](#findings) |
| A browser diagnostic looks wrong | [Browser diagnostics](#browser-diagnostics) |
| Command output looks cut short | [Command output](#command-output) |
| `damaian mcp-serve` exits at once, or an MCP client lists no Damaian tools | [MCP server mode will not start, or a client sees no tools](#mcp-server-mode-will-not-start-or-a-client-sees-no-tools) |
| What another tool read through MCP server mode | [Where a server's activity is recorded](#where-a-servers-activity-is-recorded) |
| MCP server not working, or its health reads Failed, Unreachable or Timed out | [MCP server not working](#mcp-server-not-working) |
| An MCP tool is not offered to the assistant, or only `mcp_tool_search` is | [Why a tool is not offered](#why-a-tool-is-not-offered) |
| What an MCP server's tools actually did | [Invocation history](#invocation-history) |
| An MCP server reads "Authentication failed" | [Reading an MCP authentication failure](#reading-an-mcp-authentication-failure) |
| A Docker command fails | [Docker command problems](#docker-command-problems) |
| Semantic search does nothing | [Semantic search does nothing](#semantic-search-does-nothing) |
| The terminal panel fails to start | [Terminal panel problems](#terminal-panel-problems) |
| A command in an answer has no **Play** button, **Play** stays off, or its result is missing | [Play is missing or shows no result](#play-is-missing-or-shows-no-result) |
| Damaian says it cannot read the terminal, or a card asks before reading it | [Damaian cannot read the terminal](#damaian-cannot-read-the-terminal) |
| Token figures always read "estimated", or are missing | [Token figures are always "estimated"](#token-figures-are-always-estimated), [A turn shows no token line at all](#a-turn-shows-no-token-line-at-all) |
| Cache hit rate reads "not reported", or seems low | [Cache hit rate](#cache-hit-rate-reads-not-reported-or-seems-low) |
| The app forgot my projects | [Web UI state (localStorage)](#web-ui-state-localstorage) |
| `curl` against `/api/*` is refused | [The API token blocks curl](#the-api-token-blocks-curl) |
| A `Desktop API unavailable` banner | [Debugging the web UI](#debugging-the-web-ui) |
| The quality gate is slow locally (contributors) | [Development](DEVELOPMENT.md#the-quality-gate-is-slow-locally) |

## Conventions

The recipes below use these shell variables. Set the ones a recipe needs
first:

```bash
# The data directory: $DAMAIAN_DATA_DIR if you set it, otherwise the default.
DATA_DIR="${DAMAIAN_DATA_DIR:-$HOME/Library/Application Support/DamaianClient}"

# One conversation's session log; this picks the most recently written one.
SESSION_FILE=$(ls -t "$DATA_DIR"/sessions/*.jsonl | grep -v '\.progress\.jsonl$' | head -1)

# The repository you are working in. CLI examples write it as /path/to/repo.
REPO=/path/to/repo
```

- `REPO_ID` — the repository's id, the directory name under
  `$DATA_DIR/checkpoints/` and `$DATA_DIR/repository-map/` and the
  `repositoryId` field on audit events. `ls "$DATA_DIR/checkpoints"` lists the
  repositories that have checkpoints.
- `CHECKPOINT_ID` — one checkpoint, named by the files under
  `$DATA_DIR/checkpoints/$REPO_ID/manifests/` and by the `checkpointId` field on
  `checkpoint_created` audit events.
- `TOKEN` — the API token for `curl`. Only the manual-inspection server accepts
  one from outside the app, and its token is fixed:
  `TOKEN=damaian-ui-inspection-token` (see
  [The API token blocks curl](#the-api-token-blocks-curl)).

Audit events are flat objects, and **every field value is a string**, numbers
and booleans included (`AuditLog::record` in
[audit.rs](../crates/workspace-engine/src/audit.rs)). Compare with
`"true"`, not `true`, and convert with `tonumber` before arithmetic, as the
timeline recipe in [Audit log](#audit-log) does with `timestampMs`.

## Triage order

Work top to bottom. Each step is cheap and rules out a whole class of causes.

1. **Reproduce with the process attached to a terminal.** The app has no log
   file — see [Logs](#logs). If you cannot see stderr, you are guessing.
2. **Read the audit log tail.** `$DATA_DIR/audit/events.jsonl`
   records every consequential action with a timestamp. It tells you how far the
   turn got before it failed.
3. **Read the session log** for the affected conversation. It holds the actual
   prompts, replies, and task status transitions.
4. **Dump the effective config.** Three files overlay each other; the value you
   are looking at in one may be overridden by another. Use `config-show`.
5. **Reproduce with the CLI.** `damaian-cli` drives the same engine without the
   HTTP shell, the webview, or the Tauri wrapper. If the CLI reproduces it, the
   bug is in `workspace-engine`. If it does not, the bug is in the shell or UI.

## Process model

Five kinds of process can be involved, and knowing which one owns a symptom
saves most of the time. In the packaged app the first two are one process: the
shell runs as a thread (`damaian-shell`) inside `damaian-desktop`, so a shell
panic or a shell message shows up under `damaian-desktop`.

| Process | Binary | Role |
|---------|--------|------|
| Native wrapper | `damaian-desktop` | Tauri app: window, menus, folder picker, Keychain, updater, PTY terminal. Spawns the shell in a background thread. |
| Local shell | `damaian-desktop-shell` standalone; a thread inside `damaian-desktop` in the app | HTTP server on `127.0.0.1:4765` serving the web UI and the `/api/*` surface. |
| CLI | `damaian` | Same workspace engine, no HTTP, no UI. |
| Worker | `damaian-desktop --worker` (or `damaian-desktop-shell --worker` in development) | One per running worker session ([spec 57](specs/57_worker_sessions/proposal.md)): the app's own binary re-launched by the shell, with no window and no HTTP server. See [Worker sessions](#worker-sessions). |
| Session host | `damaian-desktop --session-host --session <id> --data-dir <dir>` (or `damaian-desktop-shell --session-host …` in development) | One per session that has had work since launch ([spec 110](specs/110_responsive_shell_during_work/proposal.md)): the session's turns, commands, checks, baselines, verification, patches and rewind run here, in the session's own checkout; the shell only serves the UI and forwards that work. See [Session hosts: several sessions at once](#session-hosts-several-sessions-at-once). |

The shell serves each connection on a thread of its own, so the UI keeps
answering while sessions work; it never runs a turn itself.

The webview loads `http://127.0.0.1:4765/` — the UI is a normal web page talking
to a local HTTP server, so browser-side debugging applies (see
[Debugging the web UI](#debugging-the-web-ui)).

> **Never `pkill -f damaian-desktop-shell`** or match any Damaian binary by
> name. The user's own running app shares those names. Track the PID you
> spawned and kill that one.

Each of them spawns children of its own — MCP stdio servers, `curl` model
calls, PTY shells, shell commands, hook executables, worker processes and
language servers — and records them under `processes/` so a crash cannot leak
them. That registry is the mechanical form of the rule above:
it kills by PID and start time, never by name. See
[After a crash: what was still running](#after-a-crash-what-was-still-running).

## Where state lives

### Global data directory

Default location, resolved in `Config::default_data_dir()`
([config.rs](../crates/workspace-engine/src/config.rs)):

```text
~/Library/Application Support/DamaianClient
```

`DAMAIAN_DATA_DIR` overrides it wholesale. Everything below is relative to that
root, so a session run with `DAMAIAN_DATA_DIR=.damaian` writes a parallel,
isolated tree — that is the intended way to test without touching real data.

| Path | Contents | Written by |
|------|----------|------------|
| `config/user.conf` | User-scope config overlay | `Config::user_config_path` ([config.rs](../crates/workspace-engine/src/config.rs)) |
| `config/admin.conf` | Admin-scope overlay (highest precedence) | `Config::admin_config_path` ([config.rs](../crates/workspace-engine/src/config.rs)) |
| `audit/events.jsonl` | Append-only audit trail, secret-redacted | `AuditLog::record` ([audit.rs](../crates/workspace-engine/src/audit.rs)) |
| `sessions/<session-id>.jsonl` | Per-conversation event log: sessions, tasks, messages, and session-scope memory (`memory_recorded`) | `SessionStore` ([session.rs](../crates/workspace-engine/src/session.rs)) |
| `memory/schema.conf` | The memory store's own schema version (`schema_version=1`), separate from the data-directory marker | `MemoryStore` ([memory.rs](../crates/workspace-engine/src/memory.rs)) |
| `memory/project/<project-key>.jsonl` | Append-only project memory, one record per line. **Not safe to share** | `MemoryStore` ([memory.rs](../crates/workspace-engine/src/memory.rs)) |
| `memory/user.jsonl` | User-scope memory, present only after the scope is enabled. **Not safe to share** | `MemoryStore` ([memory.rs](../crates/workspace-engine/src/memory.rs)) |
| `memory/working/project/<project-key>/<id>.md`, `memory/working/user/<id>.md` | What you decided or explained, for one project or for all. `versions/` and `held/` beside them are as for notes. **Not safe to share** | `WorkingMemoryStore` ([working_memory.rs](../crates/workspace-engine/src/working_memory.rs)) |
| `memory/notes/<note-id>.md` | A note about how the code works. **Not safe to share** | `CodeNoteStore` ([code_notes.rs](../crates/workspace-engine/src/code_notes.rs)) |
| `memory/notes/versions/<note-id>/<n>.md` | Up to five earlier versions of a note, for **Undo** | `CodeNoteStore` ([code_notes.rs](../crates/workspace-engine/src/code_notes.rs)) |
| `memory/notes/held/<note-id>.md` | Damaian's newer version of a note you edited, until you choose | `CodeNoteStore` ([code_notes.rs](../crates/workspace-engine/src/code_notes.rs)) |
| `images/<sha256>.<ext>` | Images attached to messages, as they were sent. **Not** secret-scanned. An empty `<sha256>.captured` beside one marks a screenshot Damaian took. **Not safe to share** | `ImageStore` ([images.rs](../crates/workspace-engine/src/images.rs)) |
| `patches/pending/` | Proposed patches awaiting approval | `PatchStore::save` ([edit.rs](../crates/workspace-engine/src/edit.rs)) |
| `patches/rejected/` | Rejected patches, kept for inspection | `PatchStore::mark_rejected` ([edit.rs](../crates/workspace-engine/src/edit.rs)) |
| `rollback/<patch-id>/` | Pre-edit file copies backing patch rollback, **unredacted** | `PatchEngine::apply_patch` ([patch_engine.rs](../crates/workspace-engine/src/patch_engine.rs)) |
| `commits/<prepare-id>.json` | A prepared commit’s record: candidates, exact blob ids, expected old `HEAD`, prepared commit, hooks and state. Redacted diffs only, no file content | `CommitEngine::save_record` ([commit.rs](../crates/workspace-engine/src/commit.rs)) |
| `commits/<prepare-id>/` | The private index and message file used for one attempt; removed after a known outcome | `CommitEngine` ([commit.rs](../crates/workspace-engine/src/commit.rs)) |
| `branches/<prepare-id>.json` | A prepared branch create, switch or delete: the exact `GitMutation`, expected refs, the reviewed state and outcome. No commit bodies | `BranchEngine` ([branch.rs](../crates/workspace-engine/src/branch.rs)) |
| `delivery/<prepare-id>.json` | A prepared push or pull request: the exact `ExternalWrite`, the base and its evidence, the state (`prepared`, `applying`, `pushed`, `already_pushed`, `created`, `existing`, `not_created`, `failed`), the composed draft, and the pull request the transport reported. Never a token | `DeliveryEngine` ([delivery/mod.rs](../crates/workspace-engine/src/delivery/mod.rs)) |
| `chat/pull_request_proposals/` | Pull requests the assistant proposed with `propose_pull_request`, waiting for their card to be settled | [chat/pull_request.rs](../crates/workspace-engine/src/chat/pull_request.rs) |
| `checkpoints/<repo-id>/objects/` | Session checkpoint content, a Damaian-owned Git object store, **unredacted** | [checkpoint.rs](../crates/workspace-engine/src/checkpoint.rs) |
| `checkpoints/<repo-id>/manifests/<checkpoint-id>.json` | What one checkpoint covers: paths, hashes, origins. No file content | [checkpoint.rs](../crates/workspace-engine/src/checkpoint.rs) |
| `commands/pending/<id>.dcmd` | Command proposals awaiting approval | `CommandStore::save_proposal` ([validation.rs](../crates/workspace-engine/src/validation.rs)) |
| `commands/output/<exec-id>/` | `stdout.log`, `stderr.log`, `summary.dcmd` per execution | `CommandStore::save_execution` ([validation.rs](../crates/workspace-engine/src/validation.rs)) |
| `commands/rejected/<id>.dcmd` | Rejected command proposals | `CommandStore::mark_rejected` ([validation.rs](../crates/workspace-engine/src/validation.rs)) |
| `commands/executed/<id>.dcmd` | One per proposal that has started running, written before the run: a second approval of the same proposal is refused with "has already run" and runs nothing. Removing it would let that proposal run again | `CommandStore::claim_run` ([validation.rs](../crates/workspace-engine/src/validation.rs)) |
| `chat/pending/<proposal-id>.json` | Suspended chat turn awaiting a command decision. Resuming first renames it to `<proposal-id>.<take-id>.taking`, so exactly one process resumes it; a leftover `.taking` file is a resume interrupted between the rename and the read | `PendingCommandStore` ([chat/pending.rs](../crates/workspace-engine/src/chat/pending.rs)) |
| `chat/after-patch/<session-id>.json` | The request of the session's last turn that stopped on a patch, secret-redacted. The turn after the patch goes on from it, so the model keeps what it has read. Replaced by the next patch, deleted with the session; without it the task goes on from a new request | [chat/after_patch.rs](../crates/workspace-engine/src/chat/after_patch.rs) |
| `chat/pending-notes/<session-id>.json` | Messages sent during a turn that paused before taking them, waiting for that session's next turn | [lanes.rs](../crates/desktop-shell/src/lanes.rs) |
| `sessions/locks/<session-id>.lock` | Advisory lock that orders appends to one session log across processes. Empty; safe to leave | `SessionStore` ([session.rs](../crates/workspace-engine/src/session.rs)) |
| `locks/patch-<repo-id>.lock` | Advisory lock held from a patch's hash check to its last write, so two processes never apply or roll back patches in one checkout at once. Empty; never placed in your repository | `PatchEngine` ([patch_engine.rs](../crates/workspace-engine/src/patch_engine.rs)) |
| `sessions/<session-id>.progress.jsonl` | A worker's live progress, the board's and control strip's source. Secret-redacted, truncated when the worker starts, deleted with the session | [worker_progress.rs](../crates/workspace-engine/src/worker_progress.rs) |
| `workers/<hash>.sock` | A running worker's control socket (`0600` in a `0700` directory), removed when it exits cleanly | [worker.rs](../crates/desktop-shell/src/worker.rs) |
| `hosts/<hash>.sock` | A session host's socket (`0600` in a `0700` directory), named by the first 16 hex digits of the SHA-256 of its session id; removed when it exits cleanly | [host.rs](../crates/desktop-shell/src/host.rs) |
| `skills/<name>/` | Your own skills, each a copy of the folder you added or of a popular skill. `skills/.popular.json` records which version of a popular skill a copy came from | `add_user_skill` ([skills.rs](../crates/workspace-engine/src/skills.rs)) |
| `mcp/inventory/<repository-id>/<server-id>.json` | The tools an MCP server listed last time: redacted descriptions and schemas, token estimates, `readOnlyHint`, first-seen times. Decides deferral without contacting the server | `McpToolInventory` ([mcp_inventory.rs](../crates/workspace-engine/src/mcp_inventory.rs)) |
| `processes/<pid>-<start-time-us>.json` | One live child process this instance spawned, written **before** the child is returned to its caller and unlinked on clean exit | `ProcessRegistry::register` ([process_registry.rs](../crates/workspace-engine/src/process_registry.rs)) |
| `web-diagnostics/<session-id>/<task-id>/run-<ms>/` | Browser diagnostic screenshots, copied out of the browser server's own output. Images are **not** secret-scanned; they show whatever the page showed | `materialize_browser_artifacts` ([desktop-shell/src/lib.rs](../crates/desktop-shell/src/lib.rs)) |
| `repository-map/<repo-id>.json` | The repository map: roots, their evidence and commands, and excluded paths. Derived, safe to delete | `RepositoryMapStore` ([repository_map.rs](../crates/workspace-engine/src/repository_map.rs)) |
| `symbol-index/<repo-id>.json` | The symbol index: declarations, relations, per-file hashes and the on-demand reference cache. Derived, safe to delete | `SymbolIndexStore` ([symbol_index.rs](../crates/workspace-engine/src/symbol_index.rs)) |
| `vector-index/<repo-id>.bin` | Semantic-search embeddings cache | `vector_index_path` ([vector_index.rs](../crates/workspace-engine/src/vector_index.rs)) |
| `models/all-MiniLM-L6-v2/` | Downloaded embedding model (semantic search only) | `EmbeddingModel::load` ([embeddings.rs](../crates/workspace-engine/src/embeddings.rs)) |

Not on disk: the **repository index** is an in-memory cache with a file watcher
([index_cache.rs](../crates/workspace-engine/src/index_cache.rs)), rebuilt on a
5-minute full-rescan interval. Restarting the app clears it — which is why a
restart "fixes" stale-index symptoms.

### Configuration layers

Three files overlay onto the built-in defaults, then the repository's
permission profile, applied in this order. Later wins — **except at repository
and profile scope**. Repository scope is untrusted because that file arrives
with a clone, and a profile exists only to narrow, so both can only make the
policy stricter:

| Order | Scope | Path | Can weaken? | Override |
|-------|-------|------|-------------|----------|
| 1 | User | `<data-dir>/config/user.conf` | yes | — |
| 2 | Repository | `<repo>/.damaian/config.conf` | **no** | — |
| 3 | Admin | `<data-dir>/config/admin.conf` | yes | `DAMAIAN_ADMIN_CONFIG` |
| 4 | Profile | built in, or `<data-dir>/config/profiles/<name>.conf` | **no** | selected by `permission_profile.<repository_id>` in user config |

With no profile selected, nothing is applied at step 4 (Full repository
development).

A missing file is skipped silently, not an error. The format is flat
`key=value`, one per line; blank lines and `#` comments are ignored
(`ConfigOverlay::parse` in
[config.rs](../crates/workspace-engine/src/config.rs)). List-valued keys use
`|` as the separator. Nested keys are dotted:

```conf
model_provider=deepseek
model_provider.deepseek.base_url=https://api.deepseek.com
model_provider.deepseek.supports_native_tools=true
model_provider.deepseek.max_output_tokens=8192
mcp_server.playwright-mcp.enabled=true
command_allowlist=npm test|cargo test
```

Provider and MCP-server entries are **upserted by id**, so a repo-scope file can
change one field of a provider defined at user scope without restating the rest.

The desktop Settings UI only ever writes **user** scope
(`desktop_settings_config_path` in
[lib.rs](../crates/desktop-shell/src/lib.rs)). If a setting will not stick,
something at admin scope is overriding it, or repository scope is adding a
restriction on top of it.

#### A repository config key had no effect

That is usually deliberate. Repository config may add restrictions but never
remove one
([SECURITY.md](../SECURITY.md#repository-config-trust-boundary), spec
[34](specs/34_repository_config_trust_boundary.md)):

| Key | In repository config |
|-----|----------------------|
| `shell`, `command_path_from_interactive_shell`, `data_dir`, `allowed_roots`, `secret_patterns`, `audit_enabled`, `block_generated_secrets`, `enable_worker_sessions`, `language_server.<lang>`, `checkpoint_retention_days`, `checkpoint_max_total_bytes`, `checkpoint_census_max_paths`, `semantic_search_max_chunks`, any `model_*` (including `model_provider.<id>.*`) | Ignored, audited, reported to the user once per repository |
| `command_allowlist`, `command_allowlist.<repo_id>`, `permission_profile.<repo_id>`, `hook_review.<repo_id>.<hook_id>` | Never honoured: they are the user's decisions, and `Allow Always` writes user scope instead |
| `hook.<id>.*` | A new hook is kept, and runs only after you review it; one that names a hook you or an admin defined is ignored |
| `restricted_patterns`, `ignore_patterns`, `command_blocklist` | Added to the user's list, never replacing it |
| `require_approval_for_*` | May be set `true`, never `false` |
| `allow_file_edits`, `allow_browser_diagnostics`, `allow_mutating_mcp_tools`, `command_access` | May be turned down, never up |
| `mcp_enabled`, `mcp_server.<id>.enabled`, `code_memory_enabled`, `working_memory_enabled`, `working_memory_all_projects_enabled` | May be turned off, never on |
| `mcp_server_allowlist` | May be narrowed, never widened |
| `mcp_server.<id>.*` for a server the user already configured | Ignored: it would redirect a process the user trusts |
| `command_timeout_secs`, `max_read_lines`, `max_list_entries`, `max_search_matches`, `max_match_line_chars`, `repository_map_max_tokens`, `agent_max_task_tokens`, `agent_max_turn_messages`, `agent_max_exploration_rounds`, `worker_preplan_exploration_rounds`, `agent_max_turn_notes_chars`, `worker_task_budget_action_rounds`, `worker_task_budget_exploration_rounds`, `worker_task_budget_input_tokens`, `worker_task_budget_output_tokens`, `worker_task_budget_max_action_rounds`, `worker_task_budget_max_exploration_rounds`, `worker_task_budget_max_input_tokens`, `worker_task_budget_max_output_tokens` | May be lowered, never raised |
| Everything else (`max_file_bytes`, `max_command_output_bytes`, `audit_retention_days`, `enable_semantic_search`, `agent_max_tool_rounds`, `agent_web_debug_max_tool_rounds`, `agent_tool_retry_limit`, `agent_max_questions_per_turn`, `project_roots_added`, `project_roots_removed`) | Applied as written |

Ask which keys a repository asked for and did not get — this also records them
in the audit log, so it answers once per repository and then reports nothing
new:

```bash
cargo run -p damaian-cli -- config-review /path/to/repo
```

`config-set repo` prints the same note immediately after writing a key that
repository scope will ignore.

#### Why a rule is in force

Read the attributed view rather than the raw files. In the desktop app it is
`Settings` › `General` › `Effective policy` with the repository open; from the
CLI:

```bash
cargo run -p damaian-cli -- config-show --sources /path/to/repo
```

The desktop table names each rule in plain words with its config key
underneath; the CLI prints the key only. Every rule names its source:
`default`, `user config`, `repository config`,
`admin config`, `profile: <id>`, or `this repository (Allow Always)`. List keys
name a source per entry. When two scopes agree, the source is the last one
whose value holds, so a repository that repeats your own restriction takes the
attribution. `widened by admin config` marks a rule an admin value loosened. An
admin value on a key with no direction (`audit_enabled`, `allowed_roots`,
`secret_patterns`, `block_generated_secrets`, `command_allowlist`, …) shows
`admin config` as its source and is never tagged.

If a command, edit or diagnostic is refused and the message names a setting,
for example `(command_access=local)`, find that key in the view: its source says
whether the profile, your config, the repository or admin set it. The view
describes the loaded config. A provider you pick in the composer for one
request is not reflected.

#### A permission profile key had no effect

A profile only narrows. A profile key has no effect when:

- **It would loosen what is already in force.** For example `command_access=all`
  in a custom profile over a user config that set `local`. Nothing is reported
  for this at load; import lists such keys under "Written but no effect here".
- **A profile may not carry it.** `shell`, `command_path_from_interactive_shell`,
  `data_dir`, `allowed_roots`,
  `secret_patterns`, `audit_enabled`, `block_generated_secrets`, every `model_*`
  key, the preference keys (`max_file_bytes`, `enable_semantic_search`, the
  `agent_*` round limits, …), `command_allowlist`, a
  `permission_profile.<id>` selection, and an MCP server definition. These
  appear in the view as `Refused: the permission profile tried to change
  “<rule>” (<key>). …`, or in `config-show --sources` as `refused: the
  permission profile asked to set <key> (<class>)`. Each is audited once per
  key per profile.

If the selected custom profile's file is missing, the load fails with an error
naming it rather than silently running as Full. Pick another profile, or
restore the file.

`local` blocks every `npm`, `pnpm` and `yarn` command, validation scripts
included, because it matches command names. That is expected, not a
misclassification; see the user guide's "What `local` and Offline private
cannot promise".

#### Where `Allow Always` entries live

In **user** config, keyed by repository:

```conf
command_allowlist.repo_sha256:9f2c1a7b=cargo test|npm ci
```

The id is derived from the working folder's canonical path, so a grant does not
carry over to another clone of the same project. The plain `command_allowlist`
key still works at user and admin scope and applies to every repository.

If a repository already carried a `command_allowlist` when you opened it, the
app lists those commands once and asks which to keep; nothing from that list
runs without approval until you answer. The CLI equivalent — no commands means
discard everything:

```bash
cargo run -p damaian-cli -- config-allowlist-keep /path/to/repo "cargo test"
```

Either way the repository's own file is left exactly as it is.

### Memory

This section is about the sentences you confirmed. What Damaian saves by itself has its own
sections: [what you decide and how you work](#what-you-decide-and-how-you-work) and
[notes about how the code works](#notes-about-how-the-code-works).

Memory is a small, local, append-only store of confirmed one-sentence facts. It
lives under `<data dir>/memory/`, and the directory and its `project/`
subdirectory are mode `0700`.

```text
memory/schema.conf                  schema_version=1
memory/project/<project-key>.jsonl  project scope
memory/user.jsonl                   user scope, only after enabling it
```

Session-scope memory is not here: it is `memory_recorded` events in that
session's log, so it is deleted with the session.

**Read one.** Each line is a complete record; the last record for an `id` wins,
which is how an edit, supersession, expiry or deletion is represented without
rewriting the file. A torn final line is ignored on read. A line in the middle
that does not parse is skipped and the count is recorded in the
`memory_records_unreadable` audit event; it is not repaired automatically,
because the record's intent is unreadable. That is how a corrupted delete record
brings the entry it deleted back as active. Re-appending a complete record with
the same `id` and the intended `state` restores the decision, since replay is
last-wins. **Settings › Memory** lists the current entries under **Things you
confirmed**. To see those of all projects at once:

```bash
jq -rs 'reduce .[] as $e ({}; .[$e.id] = $e) | .[] | select(.state=="active") | "\(.category)\t\(.statement)"' "$DATA_DIR"/memory/project/*.jsonl
```

The fields are the entry `id`, `scope`, `projectKey`, `sessionId`, `category`,
`statement`, `provenance`, `verification`, `sensitivity`, `state`,
`createdAtMs`, `updatedAtMs`, `supersedes` and `expiry`. `provenance` is
one of `userRequest`, `suggestedAndConfirmed` or `repositoryEvidence`; there is
no provenance for an unconfirmed model inference, so one cannot be stored.

**Which project a file belongs to.** The file name is the `project_key`, and its
prefix names the tier that produced it:

| Prefix | Resolved from | Survives |
|---|---|---|
| `root_<40-hex>` | the lexicographically smallest root commit (`git rev-list --max-parents=0 HEAD`, sorted) | clone, move, rename, remote change, fork |
| `remote_<16-hex>` | normalized `origin` URL (host + path) hashed | clone, move; not a remote rename |
| `path_repo_sha256_<hex>` | the existing path-derived `repository_id`, with its colon mapped to `_` | nothing; per-checkout fallback |

The root commit is preferred because it belongs to the repository's history
rather than to where it sits. A repository can have several roots — a
`git subtree add`, a merge of unrelated histories, an orphan branch — and Git
reports them in commit-time order, so the key uses the lexicographically
smallest of them: the same set of roots always resolves to the same key, no
matter which one was merged last. **A history rewrite that removes a root
changes the key**, and memory written under the old key is not seen under the
new one; that is the price of deriving identity from history. A fork shares its
upstream's roots and therefore its memory — deliberate, since the conventions
usually still apply.

A **shallow clone** (`git clone --depth 1`) has no true root: Git reports the
grafted boundary, whose value depends on the depth and changes on
`git fetch --unshallow`, so the root-commit tier is skipped and the remote is
used. Two shallow clones of one repository therefore share through `origin`,
and a shallow clone with no portable remote falls to the path hash. A `file:`
remote is a local path with no portable host and also falls through — two
unrelated repositories can share a path tail, so treating it as identity would
over-share. A repository with no commit and no remote falls to the path hash,
and the failure mode there is isolation, not sharing. The UI reports the tier
rather than the raw key.

**Why a memory was not created.** A proposal that is not in the card list was
refused before it could be shown, not lost. The audit log has the reason:

| Audit event | Meaning |
|---|---|
| `memory_proposal_created` | The candidate became a card. It is still not an entry. |
| `memory_proposal_refused` | No card was shown. `reason` is `secret`, `instruction_shaped`, `evidence_restricted`, `evidence_ignored`, `evidence_not_relative`, `statement_too_long` or `suggestion_cap_reached`. A `path` field is present only when the candidate cited evidence. |
| `memory_proposal_confirmed` | You pressed Remember and the entry was written. |
| `memory_proposal_dismissed` | You dismissed the card. Nothing was written. |
| `memory_proposal_failed` | The proposal could not be recorded at all, or an explicit request's statement was over the 280-character ceiling before a proposal existed (`reason=statement_too_long`); the turn continued and the conversation states why. |
| `memory_records_unreadable` | A stored memory file has lines that do not parse. `scope`, `source` and `unreadable` (the count) are recorded once per run. |

A non-user suggestion is capped at three per task. The fourth produces
`reason=suggestion_cap_reached` rather than a card. An explicit "remember that…"
from you is not capped. A refused explicit request is shown in the conversation
as a plain refusal line, so it no longer looks as if your request was ignored.

The pending cards themselves are session-log events, `memory_proposal_proposed`
and `memory_proposal_decided`, so a reload or restart shows what is still
undecided and a dismissed proposal stays visible in the log as history. A
proposal never enters the memory files and never enters the model's
conversation.

**A refused secret write.** A statement (or an evidence path) that the secret
scanner recognises is refused with *"That looks like a credential; Damaian will
not store it."* Nothing is written — not even a `[REDACTED_…]` placeholder,
because a redacted memory is recalled forever and records that a credential
exists. The same path refuses evidence under `restricted_patterns` or excluded
by a `.gitignore`, with a message naming which of the two applied but not the
protected path.

Pattern matching cannot see every credential. That is why the confirmation step
shows the exact sentence that will persist, and why a stored memory is redacted
again on its way into a request and into the context panel. A credential edited
into a memory file by hand is replaced by the redaction marker in both places;
the line in the file is left as it is, so delete it there.

**Why a memory was or was not recalled.** Each turn, recall reads the active
entries of this session, this project's `project_key` and — only when
`memory_user_scope_enabled=true` — user scope. It scores each entry by the words
its statement shares with your message and the paths you named, ignoring common
words; an entry with no shared word is not recalled. An `environment` or
`command` entry ranks higher when the task is about running something, a
`convention` or `decision` entry when it is about editing; that boost changes
rank only and never makes an unrelated entry eligible. The top
`memory_max_entries` (default 5) are offered to context assembly, which may
still drop them when the `memory` share runs out — memory is the last category
and the first dropped.

| What you see | Why |
|---|---|
| The entry is in the context panel with `matched docker, tests` | Those statement words were in the prompt or a named path. `category fitted the task` means the boost applied. |
| The entry is in the store but not in the panel | No shared word; another entry ranked higher under the cap; the `memory` share was used up (a `category_budget_exhausted` record); or one of the cases below. |
| It is gone from recall and the store says `"state":"expired"` | Its own `expiry` or `memory_retention_days` passed. Recall marks it expired and records `memory_expired`. |
| It is not recalled but is still `active` in the store | Its evidence path is now under `restricted_patterns` or ignored by a `.gitignore`. See *withdrawn* below. |
| Removed at send with `memory_no_longer_active` in the manifest | It was deleted, superseded, expired or withdrawn between assembly and send — for example while the pre-send review was paused. It was not sent. |

Recall is audited:

| Audit event | Meaning |
|---|---|
| `memory_recalled` | The entry was in the request that was actually sent — once per entry per send. A declined review, a removal and a budget drop record nothing. This answers "when was this last used?". |
| `memory_verification_changed` | An entry derived from a file changed state: `fromVerification` and `toVerification` are `evidence_current` or `evidence_stale`. |
| `memory_recall_withdrawn` | An entry was skipped because its evidence is no longer readable by policy. `reason` is `evidence_restricted`, `evidence_ignored` or `evidence_not_relative`, with the `path`. Recorded once per entry and reason per app run. |

**Staleness.** An entry derived from a repository file records that file's
content hash. Every time recall is about to use the entry it hashes the file
again: a different hash, or a deleted or unreadable file, makes it
`evidence_stale`; the same hash (including after a revert) makes it
`evidence_current` again. The check runs at recall rather than on file-watcher
events, so a missed watcher event cannot leave a stale entry looking current. A
stale entry is still recalled, with *may be out of date — that file has changed
since* in the text the model reads and a **stale** count on the panel's Memory
line. If the fact is still true, nothing needs doing; if it is not, remove it
from the turn in the pre-send review, and edit or delete the entry in
**Settings › Memory**.

**Withdrawn, not stale.** An evidence path that becomes protected or ignored is
a different event: you told Damaian to stay out of that file, so a statement
derived from it is not sent at all, not even with a marker. The entry stays
`active` in the store and returns as soon as the rule is narrowed. No file
changed, so this is checked at recall too.

**Retention.** `memory_retention_days` in your user config (default `0`, no
expiry) expires entries older than that many days the next time recall reads
them. A repository and a permission profile cannot set it. An entry's own
`expiry` applies regardless of the setting.

**A newer schema.** Opening a store written by a newer build fails with the
marker path and both versions and changes nothing. Upgrade Damaian, or point
`DAMAIAN_DATA_DIR` somewhere else. An older store (files with no marker) is
migrated by appending normalized records and then writing the marker; the
pre-migration lines stay for audit.

**Lifecycle events** appear in `audit/events.jsonl` as `memory_created`,
`memory_confirmed`, `memory_recalled`, `memory_edited`, `memory_superseded`,
`memory_expired`, `memory_deleted` and `memory_state_changed`, plus
`memory_schema_migrated` for the version boundary. They carry the entry id,
scope, category, provenance type, sensitivity and the state transition. The
statement appears only for `Ordinary` sensitivity: a personal or environmental
statement in a retained audit line is the exposure this rule prevents.

**Memory files are not safe to share.** They can name a machine, a path, a port
or a personal preference, exactly like a session log. Do not attach them to a
bug report or a shared diagnostic bundle.

#### The old text of a sentence is still on disk

When you delete or edit a sentence in **Settings › Memory**, Damaian stops using the
old text. The text itself stays on your Mac, because the memory file only grows: the
change is a new line, and the old lines stay above it.

The old text can be in these places:

| Place | When |
|---|---|
| `memory/project/<project-key>.jsonl` | The sentence was for a project |
| `memory/user.jsonl` | The sentence was for all your projects |
| `sessions/<session-id>.jsonl` | Always for the conversation where you confirmed it, and for a sentence that belonged to that conversation |
| `audit/events.jsonl` | When the sentence names nothing personal and nothing about your Mac |

To remove it:

1. Quit Damaian.
2. Find the files, with some words of the old sentence in place of `old words`:

   ```bash
   grep -rlF "old words" "$DATA_DIR"/memory "$DATA_DIR"/sessions "$DATA_DIR"/audit
   ```

3. For a memory file, open it in a text editor and find the line with the old text. Note
   its `"id"`.
4. If you **deleted** the sentence, delete **every** line with that `id`. The last line is
   the one that says the sentence is deleted. If you remove only that one, the sentence
   is back.
5. If you **edited** the sentence, delete the lines with that `id` that hold the old text.
   Keep the last line: it holds the new text.
6. For a session file, delete the conversation in Damaian. That removes its file.
7. For the audit log, delete the lines that hold the old text in a text editor.

Then start Damaian again.

### What you decide and how you work

These are the memories that Damaian saves from your own words
([User Guide](USER_GUIDE.md#what-you-decide-and-how-you-work)).

**Where they are.** Each memory is one text file in the data directory:

```text
memory/working/project/<project-key>/w_7e07b656.md   for one project
memory/working/user/w_2b6d01fa.md                    for all projects
memory/working/…/versions/w_7e07b656/1.md            up to five earlier versions, for Undo
memory/working/…/held/w_7e07b656.md                  Damaian's newer version beside one you edited
```

The part between the two `---` lines belongs to Damaian. Below it is the text, which you can
edit by hand. Do not share these files. The sentence of yours that a memory rests on is not
in them: it is in the log of the conversation that saved it.

**A memory is wrong.** Say so in the conversation, and Damaian corrects it. You can also press
**Undo** on its line, or use **Edit** or **Delete** in **Settings › Memory**. **Delete** also
removes the earlier versions.

**Why was something not saved?**

| Check | What it means |
|---|---|
| **Settings › Memory**, the first switch | Off means that nothing is saved or used. The page says when the opened folder, a profile or an administrator turned it off. |
| *Memory is full* in the conversation | There are 200 memories for this project, or for all projects. Delete some. |
| The rule was in a file, on a page or in a command's output | Only what you typed is saved. Say the rule in your own words. |
| It sounded like a request for this task only | Begin the message with "Remember that …". |
| You pressed **Undo** | Damaian does not save the same again in that session. A new session can. |
| Damaian saved three already | That is the most for one task. |
| You work in a worker | A worker uses memories and saves none. |
| The model has no tool support | Only "Remember that …" saves something with such a model. |

The audit log has the reason for a refusal, never the text:

```bash
jq -c 'select(.eventType=="working_memory_refused")' "$DATA_DIR/audit/events.jsonl"
```

| `reason` | Why |
|---|---|
| `secret` | A text holds a detected credential. |
| `permission` | A text gives Damaian a permission or skips a question. |
| `quote_not_found`, `quote_length` | The quoted sentence is not in a message you typed in this session, or is shorter than 8 or longer than 300 characters. |
| `same_subject` | There is a memory about this already. Damaian usually updates that one. |
| `too_long`, `empty` | The memory does not fit the limits. Damaian usually tries again. |
| `full`, `task_limit`, `taken_back`, `off`, `worker` | As in the table above. |
| `all_projects_off` | **Memory for all projects** is off. |

The other events are `working_memory_created`, `working_memory_updated`,
`working_memory_edited`, `working_memory_moved`, `working_memory_undone`,
`working_memory_deleted` and `working_memory_held`. They carry ids and counts.

**It was saved, but Damaian did not follow it.** Look at its project: a memory for one project
is not used in another. In **Settings › Memory** choose **All projects** to see those that
apply everywhere. With many memories the list that Damaian sees is cut at about 1,000 tokens.
Name the subject in your message, so that Damaian looks it up.

**A file cannot be read.** The page names such a file below the list, with the reason. Damaian
does not use it and does not change it. Usually it was edited by hand. The reasons are the
same as for [notes](#files-damaian-cannot-read).

### Notes about how the code works

These are the notes that Damaian saves by itself
([User Guide](USER_GUIDE.md#notes-about-how-your-code-works)). They are not the
sentences you confirmed, and not the
[assistant's notes within a conversation](#notes-what-the-assistant-kept-and-why-a-later-turn-knows-something).

**Where they are.** All projects share one folder, `memory/notes/` in the data
directory. Each note is one text file:

```text
memory/notes/n_3f2a91c0.md                 the note
memory/notes/versions/n_3f2a91c0/1.md      up to five earlier versions, for Undo
memory/notes/held/n_3f2a91c0.md            Damaian's newer version beside one you edited
```

The part between the two `---` lines belongs to Damaian: dates, repositories, files,
line numbers, and a hash of the lines. Below it is the text for you. It holds no code.
The files can name your projects and files, so do not share them.

**Remove a note completely.** Use **Delete** in **Settings › Memory**. It also removes the
earlier versions and the one beside it. If you delete the file by hand, remove
`versions/<note-id>/` and `held/<note-id>.md` too, since Damaian leaves them. The
conversations that saved or used the note keep their lines and answers.

#### Why did it not remember

| Check | What it means |
|---|---|
| **Settings › Memory**, the switch | Off means that no note is saved or used. The page says when the opened folder, a profile or an administrator turned it off. |
| **Settings › Memory**, *Memory is full* in the conversation | A repository can have 200 notes. Delete some to make room. |
| Is the note in the list? | If not, Damaian did not save one. It saves a note only when it had to read several files, and at most three new ones for each task. |
| The note is listed but was not used | Name its subject in your message, or ask Damaian to look in its memory. Notes that share words with your message come first. |
| You pressed **Undo** | Damaian does not save the same again in that session. A new session can. |
| You work in a worker | A worker uses notes and saves none. |
| The model has no tool support | Damaian cannot save or open notes with such a model. |
| You opened another folder | A note is shown when the folder holds at least one of its repositories. For files that are in no Git repository, the note depends on the folder's path: after you move or rename that folder, it is not found. |

Damaian also refuses to save some notes. The conversation then shows *Attempted to save
to memory* with the reason, for example that a file was not read in this session. When
the text itself was refused, the audit log has the reason too, never the text:

```bash
jq -c 'select(.eventType=="code_note_refused")' "$DATA_DIR/audit/events.jsonl"
```

| `reason` | Why |
|---|---|
| `secret` | A text holds a detected credential. |
| `instruction_shaped` | A text reads like an instruction to an assistant. |
| `too_long`, `empty`, `step_count` | The note does not fit the limits. Damaian usually tries again with a shorter one. |
| `repository_full` | The repository has 200 notes. |

The other events are `code_note_created`, `code_note_updated`, `code_note_edited`,
`code_note_undone`, `code_note_deleted`, `code_note_held`, `code_note_held_resolved` and
`code_note_protection_changed`. They carry the note's id and counts.

#### Notes that are not shown

**Settings › Memory** can say *1 more note is not shown and not used, because it names a
file that Damaian may not read.* At least one file in that note is now protected: it
matches `restricted_patterns`, or a `.gitignore` or `ignore_patterns` excludes it.
Damaian then leaves out the whole note, since its text came from that file. The note is
kept, and comes back when the rule is gone.

To see which files these are:

```bash
grep -rh -B5 '"protected": true' "$DATA_DIR"/memory/notes/*.md | grep '"path"' | sort -u
```

The paths start at the top of their repository. The list covers all projects. Then
either narrow the rule, or delete the note's file by hand.

A conversation that is limited to some paths also leaves out notes about other files.
That holds in this conversation only, and Settings does not count it.

A note can cover a repository that is not in the opened folder. For that one, Damaian
uses the result of its last check. After you add or remove a rule, open the folder that
holds all the repositories and look at **Settings › Memory** once. Damaian then checks
again.

#### Files Damaian cannot read

**Settings › Memory** lists such files under **Files Damaian cannot read**, for all
projects, since nobody can tell which project they belong to. Damaian does not use them
and does not change them. Usually the file was edited by hand.

| Reason on the page | What to do |
|---|---|
| *its head cannot be read* | The part between the `---` lines is damaged. |
| *its title is missing* | The text must begin with `# ` and a title. |
| *its steps are not numbered in order* | The headings must be `## 1`, `## 2` and so on. |
| *its steps do not match its head* | A step was added or removed. Only the texts can be changed. |
| *its name is not one Damaian gives*, *its name and its id differ* | The file was renamed or copied. Give it the name from `"id"` in the file, with `.md`. |
| *it is a link*, *its folder is a link* | Damaian follows no links here. Put the file itself in the folder. |
| *another version of Damaian wrote it* | Update Damaian. |
| *it is not text*, *it is too large*, *it cannot be opened* | The file is not a note, or its permissions are wrong. |

If you cannot repair it, press **Show in Finder** and delete it. For a note that has
earlier versions, you can also copy the newest file from `versions/<note-id>/` over it.

### Secrets

API keys live in the macOS Keychain under service `DamaianClient`
(`KEYCHAIN_SERVICE` in [keychain.rs](../crates/desktop-shell/src/keychain.rs)).
Config holds only a reference: `keychain:<account>`, or the name of an
environment variable — never a raw key.

A loopback endpoint such as Ollama (local) does not need a key. When the
reference resolves to nothing on a loopback endpoint, Damaian sends no
`Authorization` header instead of refusing the request. A missing key is
tolerated only for a loopback endpoint; every remote provider still requires
one.

```bash
security find-generic-password -s DamaianClient -a model-api-key -w
```

That prints the secret, so prefer checking existence only. The UI's
`/api/model-key-status` and the Settings `Model API Key` field report `Saved`
without revealing the value. If `model_api_key_env` names an environment
variable instead, the variable must be set **in the environment the app was
launched from**; see
[The app does not see your shell's environment](#the-app-does-not-see-your-shells-environment).

#### What is not safe to share

Two places under the data directory hold your files **exactly as they were**,
credentials included, because their whole job is to put a file back byte for
byte (`docs/specs/16_session_checkpoints_and_rewind.md` §5.2):

- `checkpoints/<repo-id>/objects/` — session checkpoint content.
- `rollback/<patch-id>/` — pre-apply copies backing patch rollback.

Redaction covers what leaves your control — model context, command output,
diffs, the audit log — and deliberately does not cover these. Do not attach
either to a bug report. Session logs are not safe to share either: they hold
prompts, answers, and file content. The same goes for `images/`, which holds the
images you attached.

Checkpoint *manifests* are safe by design: they carry paths, hashes, and counts,
never content.

### Web UI state (localStorage)

Project list, last folder, and per-repo preferences are browser state, not
config. Keys (the `…StorageKey` and `…StoragePrefix` constants in
[`app.js`](../crates/desktop-shell/static/app.js)):

| Key | Contents |
|-----|----------|
| `damaian:projects` | Known project paths |
| `damaian:lastRepository` | Folder restored on launch |
| `damaian:projectDisplayNames` | Renamed projects |
| `damaian:expandedProjects`, `damaian:projectsCollapsed` | Sidebar UI state |
| `damaian:lastSession:<repo>` | Last open conversation per repo |
| `damaian:pinnedContextFiles:<repo>:<session>` | Pinned context files (`draft` before a session exists) |
| `damaian:chatModelPrefs:<repo>` | Selected provider/model per repo (`global` with no repository open) |
| `damaian:dismissedWorkers` | Finished workers dismissed from the board, by session id. The sessions themselves stay |

Physically stored in the WebKit data store for the bundle id, not in the data
directory:

```text
~/Library/WebKit/com.damaian.client
```

A "the app forgot my projects" report is almost always this store, not
`user.conf`. It is also why a fresh `DAMAIAN_DATA_DIR` still shows the old
project list.

### Repository roots and the repository map

The map of a repository's project roots
([User Guide](USER_GUIDE.md#repository-roots)) is stored per repository:

```text
$DATA_DIR/repository-map/<repository_id>.json
```

`<repository_id>` is the same `repo_…` id as `command_allowlist.<repository_id>`.
The map is derived from the in-memory index plus config. The stored file is
reused only while its `fingerprint` still matches the inputs: the indexed
paths, the content of every manifest and `AGENTS.md`, the root overrides, the
command allowlist and blocklist, the repositories in a parent folder, and the
excluded paths. Anything else
rebuilds it: a changed manifest, a new grant, an unreadable file, or another
schema version. **To force a rebuild, delete the file.** It is built again on
the next request or map read. A deleted file is rebuilt silently. A stale,
corrupt or version-mismatched one is rebuilt with an audit event.

Read it without the UI. `--json` prints `{"load":{…},"map":{…}}`, the same
shape the Settings section reads from `/api/repository-map`:

```bash
DAMAIAN_DATA_DIR=/tmp/damaian-debug cargo run -p damaian-cli -- repo-map /path/to/repo
DAMAIAN_DATA_DIR=/tmp/damaian-debug cargo run -p damaian-cli -- repo-map /path/to/repo --json | jq '.map.roots[] | {path, detectedBy, userOverride}'
```

The first line of the summary says what happened: `map reused (inputs
unchanged)`, `map built (none stored)`, or `map rebuilt: …` with the reason.
In the JSON, `load.outcome` is `reused`, `built` or `rebuilt`, and a rebuild
carries `reason` (`corrupt`, `schemaMismatch` with `foundSchemaVersion`, or
`stale`).

**Reading `detectedBy`.** Each root says why it is one:

| `detectedBy.kind` | Meaning |
|---|---|
| `repositoryRoot` | The working folder, which is always a root, holding none of the known manifests |
| `manifest` | `detectedBy.path` names the manifest that made it a root. With several in one directory, the first of `package.json`, `pyproject.toml`, `pytest.ini`, `pom.xml`, `build.gradle`, `build.gradle.kts`, `go.mod`, `Cargo.toml` is named, so a root with `package.json` and `Cargo.toml` reads `package.json` |
| `repository` | A repository without a manifest, in a parent folder that is not in Git. Every such repository, with a manifest or without, also has `subproject: true` |
| `userOverride` | Added by `project_roots_added`, with no manifest of its own |

`userOverride` on a root (`added` or `removed`) records a correction. A
removed root keeps its manifest evidence. Its lists are empty, it proposes no
commands, and it is not shown to the model. Its files belong to the nearest
enclosing root.

**Reading `excluded`.** Only three kinds of path are listed. Other ignored
paths were never candidates and are not listed:

| `reason` | Meaning |
|---|---|
| `vendor` | A `node_modules`, `bower_components`, `vendor`, `target`, `dist`, `build`, `.venv` or `venv` directory. Never a root, even when indexed |
| `belowDepthCeiling` | A manifest directory more than 6 segments deep (`packages/api` is 2). Not a root. If it should be one, add it: added roots are not held to the ceiling |
| `invalidOverride` | A `project_roots_added` or `project_roots_removed` entry that was not applied. Possible causes: it is not a directory holding an indexed file; it is absolute or contains `..`; it is under a vendor directory or a `restricted_patterns` match; it is in both lists; it removes the repository root; or it removes a directory that is not a root. Fix or delete the entry |

**A root is missing.** Check, in order:

1. Does the directory hold one of the eight manifests? A `setup.py` alone is not one.
2. Is it `.gitignore`d, under an `ignore_patterns` match, or under a vendor directory?
3. Is it listed in `excluded`?
4. Is it a repository in a parent folder? It counts only when the parent is not
   in a Git work tree (`git rev-parse --is-inside-work-tree` fails there) and its
   `.git` is a directory, not a file. One cloned while Damaian is running can
   take up to five minutes to appear.
5. Has an override removed it? The override can come from the repository's own
   `.damaian/config.conf`, which may be committed, or from your
   `config/user.conf`, where the keys apply to every repository.
   `config-show` prints both lists.

The index is in memory and updated by the file watcher. A manifest created a
moment ago may need the watcher to catch up, or a restart.

**A directory is wrongly a root.** The usual cause is a stray manifest in an
example or a fixture. Remove it in Settings › General › Repository roots, or
from the CLI:

```bash
cargo run -p damaian-cli -- repo-root /path/to/repo remove examples/demo
```

`add` and `clear` work the same way. All three write
`<repo>/.damaian/config.conf`, which `git status` then shows. If that file
already has a line the parser rejects, the write is refused with the parse
error and the file is left alone.

**A root has no commands, or not the expected ones.** Commands come only from
the `package.json` scripts named exactly `test`, `lint`, `typecheck`, `build`
or `format`, and from one fixed command per other manifest. A script named
`lint:web` is not picked up. A Cargo workspace root and each member all show
`cargo test`, each in its own directory.

**A command ran in the wrong directory.** The approval card's **Runs in**
line shows where a command runs. So do `workingDirectory` and `repositoryRoot`
in the stored proposal (`commands/pending/<id>.dcmd`, or
`/api/command-proposal`). A proposal written before roots existed has no
`REPOSITORY_ROOT` line and is read as running at the repository root.

**The audit event.** A rebuild of a stored map writes
`repository_map_rebuilt` with `repositoryId`, `reason` (`corrupt`,
`schemaMismatch` or `stale`) and, for a mismatch, `foundSchemaVersion`. A
first build and a reuse write nothing.

```bash
jq -c 'select(.eventType=="repository_map_rebuilt")' "$DATA_DIR/audit/events.jsonl"
```

**What the model saw.** The map reaches the model as one context item of
kind `repository_map`. It is limited by `repository_map_max_tokens`: the
default is 800, `0` turns it off, and a repository may only lower it. When the
map is cut to fit, its last line starts `Abridged to fit:` and says what was
dropped. If the map cannot be stored, for example because the data directory
is read-only, it is left out of the request and the turn goes on.

### Symbol search shows only likely results, or a language server will not start

**Check the index first.** The symbol index is stored per repository:

```text
$DATA_DIR/symbol-index/<repository_id>.json
```

`<repository_id>` is the same `repo_…` id as `command_allowlist.<repository_id>`
and `repository-map/`. The file is derived from the in-memory index. **To force a
rebuild, delete it**; the next symbol search builds it again. A missing file is
built silently. A stale, corrupt, version-mismatched or foreign file is rebuilt
and audited as `symbol_index_rebuilt` with `repositoryId`, `reason` (`corrupt`,
`schemaMismatch` with `foundSchemaVersion`, or `stale`), `fileCount`,
`totalFiles` and `durationMs`. A first build and a reuse write nothing.

```bash
jq -c 'select(.eventType=="symbol_index_rebuilt")' "$DATA_DIR/audit/events.jsonl"
```

**Read it without the UI.** Each command takes a scratch `DAMAIAN_DATA_DIR` so
they do not touch your real state:

```bash
DAMAIAN_DATA_DIR=/tmp/damaian-debug cargo run -p damaian-cli -- symbols /path/to/repo upload_retry
DAMAIAN_DATA_DIR=/tmp/damaian-debug cargo run -p damaian-cli -- symbols /path/to/repo upload_retry --json | jq '.matches[] | {name: .symbol.name, path: .symbol.path, line: .symbol.line}'
DAMAIAN_DATA_DIR=/tmp/damaian-debug cargo run -p damaian-cli -- symbol-references /path/to/repo src/upload.rs:42 upload_retry
```

`symbols` prints `name  kind  path:line  root  provenance` and says whether the
index was built, reused or rebuilt. `symbol-references` prints either the
unavailable reason, or each `path:line  name  kind  provenance`. Neither prints a
heuristic result without `provenance`.

**A configured server shows `idle`, `unavailable` or `crashed`.**
Settings › General › Language servers lists every configured language;
`GET /api/language-servers?repo=…` returns the same. `idle` means configured but
not started. `ready` carries the PID. `unavailable` carries the reason: the spawn
failed, or `initialize` failed or timed out. `crashed` carries `restarts`; after
the one restart it stays down until the entry expires or Damaian restarts.

- **The command is not found.** A GUI app does not inherit your shell's `PATH`.
  Use an absolute path in `language_server.<language>`, and test that exact
  command from Terminal with the repository as the working directory. Damaian's
  spawn sends the server's stderr to `/dev/null`, so the app keeps no server
  log; run the command yourself to see its errors.
- **The command exists but exits at once.** Two common causes, both covered
  in the [user guide](USER_GUIDE.md#language-servers):
  `~/.cargo/bin/rust-analyzer` is rustup's launcher and prints
  `Unknown binary 'rust-analyzer'` until `rustup component add rust-analyzer`
  has run; and a server installed with npm under nvm (or another Node version
  manager) starts with `#!/usr/bin/env node`, which finds no `node` in an app
  opened from the Dock. Running the command from Terminal hides the second
  one, because Terminal has the version manager's `PATH`; try
  `env -i /absolute/path/to/server --stdio` to see what the app sees.
- **The key has no effect.** It must be in user config, not
  `.damaian/config.conf`: a repository's value is ignored and audited as
  `repository_config_key_rejected`. A typo in the language name, or an empty
  command, is a parse error naming the key. A permission profile cannot carry
  it.
- **Which processes are ours.** A running server has one
  `processes/<pid>-<start-time-us>.json` entry with
  `"kind":"language_server"`. On a sweep, an entry whose recorded start time no
  longer matches is refused rather than killed, and the refusal is audited as
  `orphan_process_kill_refused` with `"kind":"language_server"`. Damaian never
  kills a process by name, so your editor's own `rust-analyzer` is not at risk.

**Why results stay `likely`.** The first symbol search for a repository starts
the background pass, but answers from the snapshot it read, so that response is
heuristic. A later search after the pass finishes shows the server's
definitions. If results are still `likely`, check the reason in Settings ›
General › Language servers: `idle` means no search has started the server yet,
and `unavailable`/`crashed` carry why. A configured server can also leave a file
heuristic when it reports nothing for it, when the file is restricted, or when
its language has no configured server. Diagnostics appear after a search has let
the server open files, on the next findings refresh.

## Logs

**There is no application log file.** Nothing writes a rolling log. Diagnostics
come from four separate places, and confusing them wastes time:

| Source | Contains | Persistent |
|--------|----------|------------|
| stdout / stderr | Startup, bind failures, shell/navigation errors, panics; workers' and session hosts' lines too, since they share the shell's stderr | No |
| `audit/events.jsonl` | What happened, with metadata — not message bodies | Yes |
| `sessions/*.jsonl` | Prompts, replies, task status transitions | Yes |
| `commands/output/*/` | Full stdout and stderr of executed commands | Yes |

### Capturing stdout and stderr

Every runtime error the wrapper reports goes to stderr via `eprintln!` (in
`main` and its `setup` closure,
[desktop-app/src/main.rs](../crates/desktop-app/src/main.rs)) and is lost if
nothing is attached to the process.

Development — output appears in the terminal:

```bash
DAMAIAN_REPO=/path/to/repo npm run desktop:dev
```

Packaged app — launch the binary directly instead of double-clicking. The
executable is the `damaian-desktop` Cargo binary, not the product name:

```bash
/Applications/Damaian.app/Contents/MacOS/damaian-desktop
```

Already-running GUI instance — read the unified log, which captures stderr from
GUI-launched processes:

```bash
log show --predicate 'process == "damaian-desktop"' --last 30m --info
```

Standalone shell, no Tauri wrapper, on a port of your own so you do not collide
with the user's app:

```bash
DAMAIAN_DATA_DIR=/tmp/damaian-debug cargo run -p desktop-shell -- --repo /path/to/repo --port 4900
```

Messages worth recognising on startup. The shell's own lines come from
`run_server_with_ready` and the functions it calls in
[desktop-shell/src/lib.rs](../crates/desktop-shell/src/lib.rs), and are printed
to stdout; the wrapper's come from the `setup` closure in
[desktop-app/src/main.rs](../crates/desktop-app/src/main.rs), on stderr:

| Message | Meaning |
|---------|---------|
| `Damaian desktop shell listening at http://127.0.0.1:<port>` | Shell is up (stdout) |
| `Default repository: <path>` | The repository the shell was started with (stdout) |
| `Data directory <path> adopted at schema version 1` | An existing data directory with no `schema.conf` was marked as the current layout; see [The data directory is refused at startup](#the-data-directory-is-refused-at-startup) |
| `Orphan sweep: killed <n>, refused <m> on a start-time mismatch` | The launch sweep cleaned up after a crash; see [After a crash: what was still running](#after-a-crash-what-was-still-running). Printed only when it killed or refused something |
| `Damaian cannot use its data directory: <error>` | The data directory's schema marker is one this build cannot read. The app also shows a dialog and quits |
| `...refuses to start because 127.0.0.1:4765 is already in use` | Port conflict; see [Port 4765](#port-4765) |
| `Damaian shell server stopped: bind 127.0.0.1:<port>: <error>` together with `Damaian shell did not start: …` | The shell could not bind its port, or failed another startup step before it was ready |
| `Damaian shell did not report readiness` | Shell did not bind within the 2-second startup timeout |
| `Damaian shell server stopped: <error>` | Server thread died after startup |

### Audit log

Append-only JSONL, one event per line, every field passed through the secret
scanner before being written (`AuditLog::record` in
[audit.rs](../crates/workspace-engine/src/audit.rs)).
Records **metadata about actions** — file paths, commands, exit codes, token
estimates, provider and model names, status — deliberately **not** prompt or
response bodies. Disabled entirely when `audit_enabled=false`.

Retention (`AuditLog::cleanup_retention`) runs before every append. It deletes
each file in `audit/` whose mtime is older than `audit_retention_days`
(default 90); `0` turns pruning off. It deletes whole files and never trims one.
While Damaian is in use, `events.jsonl` is appended to and its mtime stays
current, so the active log grows without bound. After an idle period longer
than `audit_retention_days`, though, its mtime is past the cutoff, and the next
event deletes the **whole** `events.jsonl` before starting a new one. Copy the
file first if you need history from before a long break.

Every line carries `eventId`, `timestampMs`, `userId` (`local_user`), and
`eventType`.

A repository-sourced config key that was refused appears as
`repository_config_key_rejected` with `key` and `class`
(`forbidden`, `restrict_only`, or `user_owned`) — never the refused value,
which is repository-controlled text:

```bash
jq -r 'select(.eventType=="repository_config_key_rejected") | "\(.repositoryId) \(.key) \(.class)"' "$DATA_DIR/audit/events.jsonl"
```

Permission profiles leave three events, none of which carries a refused or
imported value:

- `permission_profile_set` — a selection, with `repositoryId`,
  `repositoryPath`, `from` and `to`.
- `permission_profile_key_rejected` — a key the selected profile may not carry,
  with `profileId`, `repositoryId`, `key` and `class`. Once per key per profile;
  replacing a custom profile by import resets that, so the new file's refusals
  are audited afresh.
- `permission_profile_imported` — with `profileId`, `replaced`, and the counts
  and key names of what was not carried and what would loosen.

```bash
jq -c 'select(.eventType|startswith("permission_profile"))' "$DATA_DIR/audit/events.jsonl"
```

How a command or browser diagnostic refused by the session mode or the profile
is recorded is in
[The assistant was refused](#the-assistant-was-refused-the-session-mode-the-permission-profile-or-the-command-policy).

```bash
tail -20 "$DATA_DIR/audit/events.jsonl" | jq .
```

Last 50 events as a readable timeline:

```bash
jq -r '"\(.timestampMs|tonumber/1000|strftime("%H:%M:%S")) \(.eventType) \(.status // .exitCode // .files // "")"' "$DATA_DIR/audit/events.jsonl" | tail -50
```

Which event types have ever fired, and how often:

```bash
jq -r .eventType "$DATA_DIR/audit/events.jsonl" | sort | uniq -c | sort -rn
```

Event types grouped by what they tell you:

| Area | Event types |
|------|-------------|
| Model turn | `context_assembled`, `model_request_prepared`, `model_response_completed`, `edit_model_request_prepared`, `chat_turn_cancelled`, `model_usage_reporting_unsupported`, `model_tool_call_markup_recovered`, `model_upstream_provider`, `turn_continued` |
| Round budget | `round_budget_paused`, `round_budget_decision`, `turn_budget_extended`, `ordinary_continuation`, `ordinary_continuation_declined` |
| Worker suggestion | `worker_suggested` |
| Plan review | `plan_review_decision` |
| Pending decisions | `pending_decision_superseded` ([An older decision card is gone](#an-older-decision-card-is-gone)) |
| Patches | `patch_proposed`, `edit_patch_ready_for_approval`, `edit_failed`, `patch_applied`, `patch_hunks_rejected`, `patch_rollback_started`, `patch_rolled_back`, `stored_patch_applied`, `stored_patch_files_rejected`, `stored_patch_rejected`, `stored_patch_rolled_back`, `patch_superseded` ([Patch apply fails with a conflict](#patch-apply-fails-with-a-conflict)) |
| Commands | `command_proposed`, `command_proposal_stored`, `command_executed`, `stored_command_executed`, `stored_command_rejected`, `command_allowlisted`, `command_rule_override`, `repository_allowlist_migrated` |
| Terminal | `terminal_read` ([Damaian cannot read the terminal](#damaian-cannot-read-the-terminal)) |
| Files & repo | `file_read`, `file_modified`, `file_restored`, `directory_listed`, `content_searched`, `repository_indexed`, `repository_map_rebuilt`, `symbol_index_rebuilt`, `git_status_read`, `git_diff_read`, `git_log_read`, `git_worktrees_listed` |
| Checkpoints | `checkpoint_created`, `checkpoint_creation_failed`, `checkpoint_files_skipped`, `checkpoint_paths_added`, `checkpoint_restored`, `checkpoint_conflicted`, `checkpoint_cleanup` |
| MCP | `mcp_tools_listed`, `mcp_tool_called`, `mcp_tool_call_failed`, `mcp_tool_call_declined`, `mcp_discovery_failed`, `mcp_inventory_write_failed` ([Invocation history](#invocation-history)) |
| Provider refusals | `provider_refusal`, `provider_fallback_offered`, `provider_fallback_decision` |
| Browser diagnostics | `browser_diagnostic_approval_decision`, `browser_diagnostic_session_approval_used` |
| Hooks | `hook_invoked`, `hook_widening_attempt`, `hook_depth_exceeded`, `hook_command_refused`, `hook_reviewed` |
| Config and profiles | `repository_config_key_rejected`, `permission_profile_set`, `permission_profile_key_rejected`, `permission_profile_imported` |
| Crash recovery | `task_recovered`, `task_recovery_decision`, `session_log_truncated_tail`, `pending_approval_unavailable`, `reattached_approval_resolved`, `task_usage_recorded_for_lost_call` |
| Workers | `worker_spawned`, `worker_spawn_failed`, `worker_restarted`, `worker_terminated`, `worker_worktree_removed` |
| Session hosts | `session_host_exited` ([A session host stopped](#a-session-host-stopped)) |
| Orphan sweep | `orphan_process_killed`, `orphan_process_kill_refused`, `orphan_process_already_exited`, `process_registry_entry_unreadable` |

Useful reads:

- `model_request_prepared` carries `contextFiles`, `tokenEstimate`,
  `toolRound`/`toolRoundLimit` and `explorationRounds`/`explorationLimit` —
  the fastest way to confirm what the model actually saw, how many action and
  read-only rounds a turn took, and where its budget stood.
- `model_response_completed.status` distinguishes `complete`,
  `complete_with_command`, `command_approval_required`, and
  `patch_proposal_ready`. A turn that "did nothing" usually ended `complete`
  when you expected `patch_proposal_ready`.
- `model_tool_call_markup_recovered` means a provider wrote a complete tool call
  as DeepSeek text (`function<｜tool▁sep｜>name` plus a fenced JSON object) rather
  than into `tool_calls`, and Damaian recovered it. `model_upstream_provider`
  names the route OpenRouter used (for example `Darkbloom`), which is how a
  route-specific quirk is told apart from a prompt or model one. The engine
  writes one of the two for each model call that has something to say — every
  round of a chat turn and the edit path's call — so the CLI and the desktop
  app log them alike; a recovered call carries `upstreamProvider` on its own
  event instead of a separate `model_upstream_provider`.
- `command_proposed` carries `risk` and `requiresApproval` — check here before
  assuming the command policy is wrong.
- `command_proposal_stored` carries `causes`, the approval reasons as variant
  names in classifier order, comma-joined (`unknown,outside_repository`), with
  the `command` they explain. This is the field to read when asking why a prompt
  appeared; it is written when the proposal is stored, before any decision.
- A `patch_proposed` with no following `patch_applied` means the user never
  approved, or apply failed on a hash conflict.
- An `edit_model_request_prepared` followed by `edit_failed` is a proposal that
  died after the model answered: `edit_failed.status` and `.error` say why. The
  common causes are a patch naming a path in `restricted_patterns` (asking for a
  `.env` does this) and a model that replied in prose instead of the
  `DAMAIAN_EDIT_V1` envelope. An `edit_model_request_prepared` with *neither*
  `edit_failed` nor `edit_patch_ready_for_approval` means the process died
  mid-request.
- `git_status_read` rows come in pairs: every `/api/git-status` request (each
  repo-bar refresh) runs `git status` and then the repo-bar summary, which is
  marked `scope: summary`. The summary row never records the remote URL. In a
  folder that is not a repository both rows read `status: failed` with git's
  exit code, and the bar shows the folder alone; that is expected, not an
  error. To check the bar's `+N −M`, compare it with
  `git diff --numstat HEAD` plus the line counts of untracked text files
  (files over 1 MiB or with a NUL byte in the first 8 KiB are not counted).
- `context_assembled` is the one event that says what a turn's context held and
  what it left out: [Reading a turn's context manifest](#reading-a-turns-context-manifest).

### The context inspector: why a file was not consulted

The first place to look when an answer missed a file is the **Context** control
in the conversation header, not the audit log. It opens the panel described in
the [user guide](USER_GUIDE.md#inspecting-and-controlling-context) and shows the
same manifest, without a shell.

- **Expand Excluded.** It holds one row per omitted item with the reason. The
  common answers are `restricted_path` (the path policy refused it),
  `category_budget_exhausted` (its category was full), `too_large`,
  `path_not_selected` (the session's path restriction does not include it) and
  `missing` (a pinned file no longer reads).
- **A pin is not in the request.** Look under Excluded for that path. A pin that
  became restricted or whose file was deleted stays pinned and appears there
  with the reason; restoring the file restores the pin. A pin whose path is not
  in Excluded was included — expand **Pinned** to confirm.
- **Only a few files are being considered.** Check the line under the pin list
  that says the session is restricted to N paths, and clear it with **Clear
  paths** if that was not what you meant. An entry selects a file, or a
  directory with a trailing slash and everything under it. The restriction never
  overrides `restricted_patterns`, so selecting a restricted path does not
  include it. It filters what is assembled and sent, and the file-content tools
  enforce it too: a read, directory listing or diff outside the selection is
  refused as a tool result, and searches count only admitted matches. An
  auto-approved shell command such as `ls -R`, and the path lists from
  `read_git_status`, `read_git_log` and `list_worktrees`, are not filtered. The
  symbols row and the repository map are still built from the whole repository.
- **An item you removed is still listed.** On a paused turn, an item removed in
  the panel appears under Excluded as `user_removed` and the token total falls.
  Removal is per turn; a pin or restriction is what changes later turns.
- **Something is missing from the panel.** `Required` cannot be removed by
  design: it is your own message and Damaian's required context, and the API
  refuses its removal even if a client asks. `AGENTS.md` is removable for a
  paused turn, but a path restriction does not remove it — repository
  instructions are policy, not one of the content files a restriction selects.
- **An earlier turn.** Each assistant message with a recorded manifest has a
  **Context · N tokens** link. It opens the read-only view of what that turn
  actually sent, including any removal made before it was sent. The post-send
  record is an audit event: with `audit_enabled=false`, or after audit retention
  has removed it, an old turn has no link. The live pre-send view is unaffected.

### Reading a turn's context manifest

Each model turn records one `context_assembled` event before its first
`model_request_prepared`, and each one-shot edit records one before
`edit_model_request_prepared`. A turn that goes on with an earlier request, after
a command or after a patch, records none: it still holds the context of the turn
it goes on from. The event carries the manifest — every included item by
path, range and owning root, every item left out with a reason, and what each
context category was allowed and used. **The manifest holds no file content**, so
it is safe to paste into a bug report.

```bash
# The latest turn's manifest, pretty-printed.
jq -c 'select(.eventType=="context_assembled")' "$DATA_DIR/audit/events.jsonl" \
  | tail -1 | jq -r '.manifest | fromjson'
```

All fields can be read straight off the event:

```bash
jq -r 'select(.eventType=="context_assembled")
  | "\(.timestampMs) task=\(.taskId) tokens=\(.tokenEstimate)"' "$DATA_DIR/audit/events.jsonl" | tail -5
```

The event itself holds `actor` (`system`), `sessionId`, `repositoryId`,
`taskId`, `tokenEstimate` (the manifest's `totalTokens`) and `manifest`, the
whole manifest as a JSON string. Every audit field value is a string, so the
manifest is parsed with `fromjson` rather than read field by field.

Inside the manifest:

| Field | Meaning |
|---|---|
| `repositoryId`, `taskId` | Which checkout and which task the assembly was for. |
| `assembledAtMs` | When it was assembled. The only time-dependent field; it never reaches the prompt. |
| `limit` | The token limit categories divided, and where it came from — see [Declared and observed limits](#declared-and-observed-limits). |
| `totalTokens` | Sum of the included items' estimated tokens. |
| `categories` | One entry per category **in budget order**: `category`, `allocated` (after redistribution from earlier categories, plus anything the end-of-pass backfill gave its dropped items), `used`, `items`, `truncated`, `estimated`. `estimated` is always `true` for assembly: the figure is the estimator's, never a provider measurement. |
| `included` | One entry per item: `category`, `kind`, `path`, `lineRange`, `tokens`, `rootPath`, `provenance`. `kind` is the source label the prompt header shows (`explicit_file`, `retrieved_file`, `agent_instruction`, `project_rule`, `hook_context`, `repository_map`, `symbols`, `plan_state`, `code_note_index`, `memory`); your own message is listed as `user_prompt` with no path. `category` is the budget bucket, which is not always the same thing: a search hit is `kind: retrieved_file` but `category: search_results`. The entry records where the item came from and how big it was, never its text. |
| `excluded` | One entry per item left out or shortened: `reason`, `path`, `lineRange`, `category`, `detail`. |
| `conversationSummary` | The #55 summary this turn sent, when it has one: `tokens`, `messages`, `throughSeq`, `factsOnly`. It is not an `included` item because it travels inside `Recent conversation:`; `null` when there is no summary. |
| `symbolProvenance` | For the symbols block, `total`, `languageServer` and `heuristic`. The one `included` entry for the block can only carry the weakest provenance; these are the counts behind "12 symbols (4 heuristic)". |
| `memory` | One row per recalled memory the request carries, in the order of the `memory` items: `entryId`, `matchReason` (`matchedTerms`, `categoryBoost`) and `verification` at recall. **Never the statement** — the panel resolves the id against the store when it displays the row. A dropped or removed memory has no row. See [Memory](#memory). |

`rootPath` is the repository root that owns the path: `""` means the repository
root itself, `"packages/api"` a nested root from the repository map. It is
`null` for content with no file identity (the map and symbols blocks, hook
context, a carried plan) and for a file whose owning root could not be resolved,
including when no repository map could be loaded.

`lineRange` is set on a search hit and on a pinned range, and `null` for a
whole file and for path-less blocks. A search hit is the lines of the index
chunk it matched, and hits in one file merge into one range, each merged part
leaving a `deduplicated_into_range` record. Files you name in the prompt and
instruction files are still collected whole.

`provenance` is the weakest source behind an included item: `language_server`
when a language server supplied the symbols the block shows, `heuristic` when
only source-text matching did, and `null` otherwise. Only the symbols block
carries one today; a file item, an instruction file and hook context are `null`.

#### Exclusion reasons

| Reason | What it means | Produced today? |
|---|---|---|
| `restricted_path` | The path matched `restricted_patterns`, at collection or at read time. It was never opened. | Yes |
| `category_budget_exhausted` | The item did not fit what was left of its category's share, and no unspent budget remained at the end of the pass to take it in. Only that item is dropped: smaller, lower-priority items after it are still tried, so the dropped set can be a scatter. | Yes |
| `truncated` | The item **is** included, but shorter: the repository map or the symbols block was re-rendered at a smaller ceiling to fit the category's share. `detail` names the ceiling. | Yes |
| `too_large` | A whole-file read was refused because the file exceeds `max_file_bytes`. | Yes |
| `binary` | A whole-file read was refused because the file looks binary. | Yes |
| `deduplicated_into_range` | A line range was merged into another range for the same path, or absorbed by a whole-file item. | Yes: search hits in one file, and pinned ranges |
| `user_removed` | You removed an optional item in a paused pre-send review, or removed the conversation summary. It applies to that turn only. | Yes, spec 27 |
| `path_not_selected` | The session's path restriction admits only selected paths, and this one is not among them. `AGENTS.md` is exempt by design. | Yes, spec 27 |
| `missing` | A pinned file no longer reads: it was deleted or became unreadable. The pin stays in the session. | Yes, spec 27 |
| `memory_no_longer_active` | A recalled memory was deleted, superseded, expired or withdrawn between assembly and send, so it was taken out of the request. `detail` names the entry id, never the statement. | Yes, spec 30 |

`secret_bearing` and `total_budget_exhausted` are not produced by this version;
they arrive with the stages that generate them. A file that is simply missing or
unreadable, and a path that resolves outside the repository root, produce **no**
record unless it is a pin — the enum has no reason for an ordinary missing file,
and inventing one would be worse than the omission. A pinned file is different:
its absence is the user's standing request failing, so it is recorded as
`missing`.

#### Declared and observed limits

`limit.source` says how `limit.tokens` was decided:

- `declared` — `context_token_budget` for the selected provider and model, used
  unchanged (clamped to the model's window when one is known): `safetyMarginBps`
  is `0`, and `window` is the model's `context_window` when one is configured
  or built in, else `null` (spec 79). **This is what every turn records
  today.** `context_token_budget` is a packing budget, not a
  provider's context window, so subtracting a safety margin from it would only
  shrink a number that is already well below the window.
- `observed` — a measured provider window: `window` is the window, and
  `limit.tokens` is that window minus `safetyMarginBps` of it
  (`context_budget.safety_margin`, 10% by default). No capability profile is
  measured yet, so nothing produces this.

The limit bounds the assembled repository context and your message only. The
system prompt, the tool definitions and the `Recent conversation:` block are
added outside it, so the request body the provider sees can be larger than
`limit.tokens`. A chat turn records two of those beside the limit, estimated at
`len / 4`: `conversationTokens` and `systemPromptTokens`. The context panel's
overview adds them to `totalTokens` and measures the sum against `window`.

#### Every turn sends hundreds of thousands of tokens

Read `limit` in the turn's manifest. If `limit.tokens` is near the model's
window, the per-turn budget has been set to the window: assembly packs to the
budget, so it fills it with whole large files whatever the question. Move the
number to **Model context window** (`model_provider.<id>.context_window`) and
leave **Context per turn** blank for the built-in default, or set it to a small
fraction of the window.

#### When content is `category_budget_exhausted`

That reason means the category ran out of its share, not that the file was
refused, and that the whole context had no unspent budget left over to take
the item in afterwards. Check `categories` first: if that category's `used`
equals its `allocated`, the share is what bound it; if `allocated` is already
above the category's nominal percentage, earlier categories released their
remainder, or the end-of-pass backfill added to it, and it still was not
enough.

Any of these changes it, in the order that is usually cheapest:

1. **Name the file in the prompt.** A file that search found is
   `category: search_results`; naming it (or adding it with **+**) collects it
   as `category: file_ranges`, which has its own, larger share. This is the one
   fix that needs no config edit.
2. **Raise that category's share** in your user config, lowering another by the
   same amount so the shares still sum to at most `1.00`. A repository can only
   lower a share and raise the margin, so this edit belongs in your own config,
   not in `.damaian/config.conf`.
3. **Raise `context_token_budget`** for the provider and model. This raises
   every share proportionally, and it raises what every turn costs, because the
   context is re-sent and re-billed each turn.
4. **Set a share to `0`** to turn a category off deliberately. Its items then
   appear as `category_budget_exhausted` and its whole share is released to the
   categories after it.

If the dropped item is an `AGENTS.md` file, remember the truncation order: the
most specific nested file is kept and the root file or a root project rule is
dropped first, because nested instructions override broader ones. If it is a
semantic search hit, expect it to be dropped before a keyword hit.

### Session logs

One JSONL file per conversation, `sessions/<session-id>.jsonl`, appended as
events. This is where **message content** lives.

Event types: `session_created`, `session_renamed`, `task_created`,
`task_status_updated`, `task_superseded`, `task_usage_recorded`,
`message_appended`, `task_protected_paths`, `steering_note_added`,
`action_started`, `action_finished`,
`browser_diagnostics_approval_updated`, `conversation_rewound`, `plan_created`,
`plan_revised`, `plan_resumed`, `plan_step_updated`, `plan_approved`,
`question_asked`, `question_answered`, `provider_fallback`,
`session_mode_set`, `web_diagnostic_recorded`, `finding_recorded`,
`finding_status_changed`, `worker_spawned`, `worker_returned`,
`worker_return_consumed`, `worker_plan_handed`, `session_archived`,
`session_unarchived`, `plan_changes_requested`, `patch_superseded`, `patch_rolled_back`,
`model_thinking_recorded` (see
[Thinking rows and status rows](#thinking-rows-and-status-rows)).

Every event carries a monotonic `seq`. Events written before that field existed
are numbered by line order on read, which is their append order, so old
sessions need no rewrite.

Find the most recently touched session:

```bash
ls -t "$DATA_DIR"/sessions/*.jsonl | grep -v '\.progress\.jsonl$' | head -1
```

Replay a conversation:

```bash
jq -r 'select(.eventType=="message_appended") | "[\(.payload.role)] \(.payload.content)"' "$SESSION_FILE"
```

List the tools the assistant called, with each call's reference (a path, a
pattern, a query). A `search_codebase` reference ending in ` mode=semantic` was
an embedding search; a bare query was a keyword search. Sessions written before
that suffix existed do not record which mode ran:

```bash
jq -r 'select(.eventType=="action_started") | "\(.payload.action) \(.payload.ref)"' "$SESSION_FILE"
```

Follow task state, which is how you spot a turn that died mid-flight — a task
whose last status is not `complete`, `failed`, `cancelled`,
`tool_budget_exhausted` or `token_budget_exhausted` never finished. The
exception is `waiting_for_approval`: a task paused on a proposal (a command, a
plan review, a provider fallback, a question the assistant asked, or a
`round_budget` pause whose file is `chat/pending/roundbudget_…`, see
[A turn stopped early](#a-turn-stopped-early-which-budget-ran-out)) is waiting
for you, not dead:

```bash
jq -r 'select(.eventType=="task_status_updated") | "\(.payload.task.status // .payload.status) \(.payload.task.id // .payload.id)"' "$SESSION_FILE"
```

The `.task //` fallbacks are not defensive padding: `task_status_updated`
genuinely appears in two shapes. `await_approval` wraps the task alongside the
proposal it is waiting for, and the plain status write does not. Both are
current.

**A waiting question reads as a different link, not a different status.** Both
an approval and a question leave the task in `waiting_for_approval`; the newest
status event says which by the key it carries. `pendingApproval` has `kind` and
`proposalId`, where `kind` is `command`, `patch`, `plan`, `browser_diagnostic`,
`mcp_tool`, `provider_fallback` or `round_budget`. `pendingQuestion` has only
`questionId`, and nothing else. A
question never writes `pendingApproval`, and `/api/run-command` or
`/api/reject-command` with a question id runs nothing:

```bash
jq -r 'select(.eventType=="task_status_updated") | .payload |
  if .pendingQuestion then "question \(.pendingQuestion.questionId)"
  elif .pendingApproval then "approval \(.pendingApproval.kind) \(.pendingApproval.proposalId)"
  else "nothing" end' "$SESSION_FILE"
```

The question itself lives in two events, not in the status link.
`question_asked` is written once where the card appears and carries
`questionId`, the question, `options` and `allowFreeText`; `question_answered`
is written once with `answer` and `selectedOption` (absent for free text). An
asked question with no answer event is open; an answered pair is never re-asked,
and a second answer is refused. Both are read through the active events, so a
rewind past the question drops them:

```bash
jq -r 'select(.eventType=="question_asked" or .eventType=="question_answered") |
  "\(.seq) \(.eventType) \(.payload.questionId)"' "$SESSION_FILE"
```

**A worker's waiting question is also visible in its progress file.** The
worker writes one `question` line carrying `questionId` and the redacted
question text, then a `status` line whose payload has `state:
"waiting_for_approval"`, `taskStatus: "waiting_for_approval"` and
`questionId`. There is no `approval` line for it. That status key is what makes
the board say **Needs your answer** instead of **Needs your decision**. The
answer travels over the worker's control socket as `answer_question`, never
through `approve` or `reject`:

```bash
# From the worker's progress file.
jq -c 'select(.kind=="question" or
               (.kind=="status" and .payload.questionId))
       | {kind: .kind, questionId: .payload.questionId}' \
  "$DATA_DIR/sessions/<worker-session-id>.progress.jsonl"

# The durable question and answer.
jq -r 'select(.eventType=="question_asked" or .eventType=="question_answered") |
  "\(.seq) \(.eventType) \(.payload.questionId)"' \
  "$DATA_DIR/sessions/<worker-session-id>.jsonl"
```

A restarted worker reattaches an unanswered question without a model call; an
already-answered question is not re-asked.


Every line is parsed as JSON on read, and a line that does not parse is
**discarded rather than half-read** — a truncated tail cannot turn into a
phantom message. The count of discarded lines is available
(`SessionStore::unreadable_event_count`) and the recovery classifier audits it
as `session_log_truncated_tail`, so a torn write shows up as evidence of the
crash rather than as silent corruption. `list_sessions` still returns an empty
list rather than failing when the directory is unreadable
(`SessionStore::list_sessions` in
[session.rs](../crates/workspace-engine/src/session.rs)), so an
unreadable *directory* is the case that stays quiet. To check a file yourself:

```bash
jq -e . "$SESSION_FILE" > /dev/null
```

### Thinking rows and status rows

**Where thinking lives.** A model round's reasoning is not a message. It is its
own `model_thinking_recorded` event in the session log, written right after the
first message that round appended (an action summary, a request or the
answer). Its payload is `taskId`, `messageId` (the `id` of that
`message_appended` event), `round`, `text`, `chars` and `truncated`. `text` has
already been through `SecretScanner` and is capped at
`MAX_STORED_THINKING_CHARS` (32,000 characters, an engine constant, not a
config key). `chars` is the redacted length before the cap, and `truncated`
says whether the cap cut it. On read, `SessionStore::read_messages` attaches the
record to its message as `thinking`, which is what `/api/session` and a turn's
`done` payload carry. No model request, compaction, summary or memory reads it.
Session search skips the event. Export (Markdown under `#### Thinking`, JSON as
`thinking`) runs the scanner over it again. Because the event follows its
message, a rewind to before that message drops it too:

```bash
jq -r 'select(.eventType=="model_thinking_recorded") | .payload |
  "\(.messageId) round \(.round) \(.chars) chars truncated=\(.truncated)"' "$SESSION_FILE"
```

**No Thinking row.** One of these is true. The provider returned no reasoning
for that round (only reasoning providers such as DeepSeek and OpenRouter
return it, and DeepSeek's effort **Off** turns it off). The round appended no
message, because it was stopped or failed mid-stream. Or the session was
written before thinking was stored: old logs have no such events, and nothing
fills them in. The live "Thinking · N chars" count is a separate, live-only
signal ([spec 81](specs/81_thinking_phase_while_the_model_reasons.md)), so a
count while the turn ran does not guarantee a stored row. The Activity's
Thinking rows appear only when the conversation is next drawn, with the
Activity itself; only the answer's row is drawn from the `done` payload.

**Why something is a status row.** The client draws a message as a status row
only when its `message_appended` payload carries one of these `kind` values,
never by matching its words. The engine sets them where it writes the line:

| `kind` | Line |
| --- | --- |
| `patch_prepared` | "I've prepared a patch (`patch_…`)…" |
| `checks_need_approval` | The check or build-check "…needs your approval before verification can continue." |
| `baseline_offer` | The offer to run a failed check on the files as they were before the task |
| `question_paused` | "I need an answer from you before continuing." |
| `approval_request` | A command's approval request ("Asks first: …"). An approved one folds into its Activity step |
| `plan_proposal` | "Before going further, here is the plan: …" |
| `plan_decision` | The plan approval or decline, written with role `user` |
| `verification_report` | A verification report's stored text |

The constants are in `session::message_kind`
([session.rs](../crates/workspace-engine/src/session.rs)). Older kinds
(`plan_reminder`, `memory_refusal`, `protected_path_refusal`) draw as system
lines, as before. The new kinds are presentation only. `is_engine_notice` in
`compaction.rs` leaves them out, so the model sees these lines exactly as it
did before they were tagged. To list a session's tagged lines:

```bash
jq -r 'select(.eventType=="message_appended" and .payload.kind) |
  "\(.seq) \(.payload.kind) \(.payload.content | split("\n")[0])"' "$SESSION_FILE"
```

**An engine line drawn as a full bubble.** A message with no `kind` is drawn as
before, as a bubble. Sessions written before these lines were tagged keep their
bubbles; Damaian does not rewrite logs or recognise the sentences. During a
running turn, a status line first streams into an ordinary reply, because the
`done` payload carries no `kind`. It becomes a row the next time the
conversation is drawn (a session switch, a reload, a rewind). Two engine lines
stay untagged on purpose: a command refused by local policy ("Blocked by local
policy…"), which is a refusal and not a request, and the fetch, MCP-call and
browser-diagnostic approval lines.

**A long tool result.** The Activity previews a result of more than 13 lines
(the first 10, plus a command stream's last 3) behind **Show all N lines**.
This is presentation only: the stored text is unchanged and is exactly what the
model saw. A command result keeps at most 8,000 characters of stdout and 4,000
of stderr, and a cut stream ends in `\n[truncated]`. Nothing beyond that was
kept, so "Output was cut before the model saw it; the rest was not kept."
cannot be recovered from the session log. Re-run the command to see it all.

### Plans and step evidence

A turn that needed more than one piece of work writes a plan. Five event types
carry it, and reading them in order is how you reconstruct what the panel
showed:

| Event | Written when |
|-------|--------------|
| `plan_created` | the model proposed the plan |
| `plan_revised` | the user edited it at the review gate |
| `plan_resumed` | a plan was carried onto a new task: after a token stop, a tool-budget stop, or a crash-recovery `Continue`; onto a typed Code-mode turn while the session's latest plan has open steps (spec 83); or onto a verification turn |
| `plan_step_updated` | one step changed status or gained evidence |
| `plan_approved` | the user cleared the review gate |

The full-plan events carry the whole step list; `plan_step_updated` carries one
step under `.payload.step`. On replay the step list comes **only** from the
first three — an update naming a step the plan does not have is ignored, so the
log cannot grow a plan nobody wrote.

See every plan event in order:

```bash
jq -r 'select(.eventType | startswith("plan_")) | "\(.seq) \(.eventType)"' "$SESSION_FILE"
```

Read the final state of each step, which is what the panel renders:

```bash
jq -r 'select(.eventType=="plan_step_updated") | "\(.payload.step.id) \(.payload.step.status) evidence=\(.payload.step.evidence | length)"' "$SESSION_FILE"
```

A step's `evidence` array is what Damaian itself observed, never what the model
claimed. Four kinds:

- `{"kind":"commandExit","markerId":…,"exitCode":0}` — a command ran. **A
  missing `exitCode` is not a zero**: the process was killed or signalled and
  reported no code, which is never a pass. `purpose` says what the command was
  for: a failed `check` blocks the step, a failed `exploration` or `other`
  command does not.
- `{"kind":"patchApplied","markerId":…,"files":[{"path":…,"appliedHash":…}]}` —
  a patch landed. `appliedHash` is what was actually written, which differs
  from the proposal's hash when the user accepted only some hunks.
- `{"kind":"fileRead","path":…,"hash":…}` — a file was read.
- `{"kind":"findings","refs":[…],"failing":2}` — the findings a check produced
  (see [Findings](#findings)), recorded beside the `commandExit` it explains.
  `failing` counts the `error` ones. It never decides the step's status; the
  exit code does.

`markerId` ties evidence back to the `action_started` / `action_finished` pair
for that call, so you can find the command's stored output under
`commands/output/`.

A step showing `"status":"completed"` with `"evidence":[]` is **completed
unverified** — it finished with nothing observable behind it. That is a
reported outcome, not a missing record. A step showing `"status":"blocked"` had
a check that did not succeed; the steps after it stay `pending` on purpose.
A `CommandExit` carries `commandHash`, the SHA-256 of the exact command line,
and only the latest run of each command decides: an exit followed by another
run with the same `commandHash` no longer blocks. So a blocked step that later
shows `"status":"completed"` with a failing `check` exit in its evidence is one
that was rerun and passed, unless its evidence also holds
`{"kind":"acceptedByUser"}`: then you accepted the step as done on the Task
outcome card, which settles the failures before it and none after it. The audit
log has the click as `plan_step_accepted`. `{"kind":"failedBeforeTask"}` means
that the check with this `commandHash` failed the same way before the task, so it
does not hold the step; it is not counted as passed. Until
2026-12-31 a failed `other` command blocked a step as well; a step recorded that
way clears when the assistant next closes it. Evidence written
before 2026-10-29 has no `commandHash`, and each of its exits still counts on
its own.

Rewinding takes plans and approvals with it: `read_task_plan` and
`read_plan_approved` both read only events after the last
`conversation_rewound`, unlike token usage, which is read from every event
because what was billed was billed regardless of where the conversation now
sits.

### Verification: which checks ran, and why one was skipped

After a patch is applied in Code mode, the verification loop writes these
session events:

| Event | Meaning |
|-------|---------|
| `verification_due` | a settled Code-mode patch needs verification; names the task and patch |
| `verification_started` | one attempt, with its number and the selected checks |
| `verification_check` | one check's outcome, or its skip reason, plus the hash of every changed file when it ran |
| `verification_build` | one build check after a change, run or reused: its command, root and result; never a check result (spec 109 D10) |
| `verification_reused` | a check not run because its recorded run covered exactly the current files; the original `verification_check` stays the evidence |
| `verification_deferred` | a check this run left to its open plan step, with the step |
| `verification_deferred_to_completion` | a detected or plan check this run left to task completion |
| `verification_baseline` | one check's failure-time baseline on the task-start files: `passed`, `failed` with a redacted fingerprint, `declined`, or `unavailable` with the reason; `tests` names the tests a narrowed rerun covered (absent: the whole check) |
| `verification_isolated_rerun` | after a narrowed baseline passed, the same failing tests rerun alone on the current files (spec 114): `tests`, `passedAlone` (absent when none) and `outcome` `ran`, `skipped` (it would have needed approval), `cancelled` or `unavailable` |
| `verification_provenance` | one post-patch classification (`new_regression`, `pre_existing`, `worsened`, `unchanged_failure`, `passes_alone`, `environment_failure`, `uncertain`, `unknown_provenance`) with the redacted evidence and introduced delta |
| `verification_repair_state` | one repair attempt's comparable state: failure fingerprint, proposed-patch digest and task-diff digest, all hashes or digests rather than content |
| `verification_repair_stalled` | the terminal no-progress stop, with the same state and the typed reason (`identical_state`, `repeated_failure`, `equivalent_patch`, `unchanged_task_diff`, `oscillation`); the state folds this to the `repair_stalled` outcome |
| `verification_finished` | the attempt's outcome (`passed`, `nothing_verified` when every check was skipped (spec 78) or deferred, `build_failed` when the build check failed and nothing else ran, `failed`, `repair_limit_exhausted`, `no_repair_applied`, `no_checks_available`, `only_documentation_changed`) |

A stall writes only `verification_repair_stalled`, not a `verification_finished`
event: the one terminal event carries the state and the stop, so replay cannot
see half of them. The report's `repair_stalled` outcome therefore comes from the
folded `verification_repair_stalled` event.

A check is identified by its command and root, so `cargo test` at the repository
root and in `crates/engine` are two checks. Each appears in exactly one of
passed, failed, skipped or stale in the report; **an unrun check is never
passed**.

**A patch ran only the crate's checks, not the workspace's.** In a Code-mode
chat task with no plan, the first patch writes a `planless_task_continues`
session event for the task. From then on each patch is verified per change (the
owning root only) and the task continues after it; the full completion set,
including the repository root, runs once when the assistant answers. A patch
from the one-shot patch flow writes no such event and still runs the full set
each time.

**Reading the verdict.** Every report since spec 114 starts with an engine
verdict (`verdict.kind`, `headline`, `detail` in the report JSON; the first
line of a reloaded report's text after the one-line summary). It is computed
once, from the report's own provenance groups, in this order — the first that
applies wins:

| `kind` | Applies when |
|---|---|
| `build_failed` | the outcome is `build_failed` |
| `caused_by_task` | any check is `new_regression` or `worsened`; N counts those checks |
| `cause_unknown` | otherwise, any check is `environment_failure`, `uncertain` or `unknown_provenance` |
| `not_caused_by_task` | otherwise, every failure is `pre_existing`, `unchanged_failure` or `passes_alone` |
| `not_verified` | nothing failed with a classification, but a check was skipped, stale or failed with no provenance entry (it did not finish), verification is still due, or there were no checks / only documentation changed |
| `passed` | none of the above |

So one `pre_existing` and one `new_regression` check give `caused_by_task`: a
verdict never hides a failure the task caused behind one it did not. The
verdict changes no status: whether the task is `complete`, `incomplete` or
`failed` is still the completion gate's decision. A report written before spec
114 has no verdict, and replay does not invent one; the card then reads
"Verification report". The model-facing summary line (the first line of the
stored text) is unchanged from before spec 114.

**A failure reads "not caused by this task".** That is `not_caused_by_task`,
and it rests on a baseline: the same check, run on the task-start files,
failed the same way (`pre_existing`, `unchanged_failure`), or the failing
tests passed alone both then and now (`passes_alone`). Each failed check's
details line says which ("Before this task's changes: failed the same way",
"…the 3 failing tests passed when run alone, and on the current files too").
Where the baseline is missing, declined or could not run, the verdict is
`cause_unknown` instead, never `not_caused_by_task`. If you believe the task
did cause it, check the baseline it compared against:

```bash
jq -c 'select(.eventType=="verification_baseline")
       | {check: .payload.check, baseline: .payload.baseline,
          tests: .payload.tests}' "$SESSION_FILE"
```

One known way to get a wrong `not_caused_by_task`: a file the task never
changed is copied into the baseline tree as it is now, so an edit you made
yourself mid-task counts as task-start state (below).

**A check is `passes_alone`.** The failing tests of a `cargo test` / `cargo
nextest run` check failed in the whole run, a narrowed baseline passed them,
and rerunning the same narrowed command on the current files passed them too.
They fail only together with other tests (order-dependent tests, shared state),
so the task did not cause it: no repair, action
`review_order_dependent_tests`, and the completion gate accepts the check into
`acceptedFailures` naming the tests. A check where only some tests passed alone
stays `new_regression`, and repair receives only the others. To see what the
rerun did:

```bash
# Which tests were rerun alone, which passed, and whether it ran at all.
jq -c 'select(.eventType=="verification_isolated_rerun")
       | {task: .payload.taskId, check: .payload.check,
          tests: .payload.tests, passedAlone: .payload.passedAlone,
          outcome: .payload.outcome}' "$SESSION_FILE"

# The audit log has the same run, with counts only.
jq -c 'select(.eventType=="verification_isolated_rerun")' \
  "$DATA_DIR/audit/events.jsonl"
```

**An order-dependent failure still reads as caused by the task.** Look for the
rerun's `outcome`. `skipped` means the narrowed command would have needed an
approval card, and the rerun never adds one. With *Ask before test, build and
lint commands* on, approving `cargo test` (even **for this session**, which is
exact) does not cover `cargo test -- --exact tests::a`, so the rerun is skipped
and the failure stays `new_regression`, as it was before spec 114. A command
rule that lets the narrowed command run, or turning that setting off, lets it
run. `cancelled` means you pressed **Stop** while it ran; `unavailable` means
it could not run. No event at all means no rerun applied: the baseline was not
narrowed (a compile error, a doctest, a failure without a test name, a
non-Rust check) or did not pass every failing test.

**A check failed before the task too.** The report calls it `pre_existing` and
starts no repair. The baseline ran the same check on the task-start files and
recorded a matching redacted fingerprint (or, for a narrowed Rust test rerun,
the same tests failed then). Fix it separately if you want it addressed; the
task did not cause it.

**A check could not run at all.** A missing executable, a process that could not
be started, a policy refusal or unavailable test infrastructure is
`environment_failure`, not a code result. The report names the termination and
offers **Fix the environment**; no repair turn is sent. The same rule applies to
a command that exits 127: it is recorded as `missing_executable`.

**"It found no test to run."** The tests picked for the change match none that the
command knows, so nothing was checked. It is not a failure of the change, and the
task is not reported as complete. Run the full suite from the report, or ask Damaian
to run the tests that fit.

**The failure is `unknown_provenance`.** No usable baseline exists: you skipped
or cancelled it, it could not run, the task-start files could not be rebuilt
exactly, or the log predates this feature. The files cannot be rebuilt when the
repository is not a Git checkout or has submodules, when a file the task changed
has no recorded pre-change bytes (a command changed it without checkpoint
coverage, for example in a working tree over `checkpoint_census_max_paths`), or
when the recorded bytes no longer match their hash; the audit log's
`verification_baseline_unavailable` names which. In those cases no baseline
command runs at all. The failure can still fail completion, but Damaian will not
assume the task introduced it and starts no repair.

**A card asks "A check failed: is the failure new?".** Since spec 109 there is
no baseline before a patch. A baseline is taken only after a check fails with a
code result, once per check per task, on a temporary copy of the files as they
were when the task started (under `baselines/trees/` in the data directory,
removed when it ends; your checkout and its `.git` are not touched). The card
is its own command decision, recorded as `verification_baseline_paused` and
`verification_baseline_resumed` in the audit log. A baseline you stopped with
**Cancel** writes `verification_baseline_cancelled`, and its checks — the one
that was running and every approved one not yet started — are recorded as
`declined` baselines, the same record skipping leaves. That is why a later
failure in such a check is `unknown_provenance`. A later failure of the same
check reuses the first baseline, unless that one ran only some tests and the new
failure is in others; then a baseline of all of them runs and replaces it.

**The baseline ran only some tests.** For `cargo test` and `cargo nextest run`,
when every error of the failed run is a named test, the baseline is the check's
command plus `-- --exact <names>` (nextest also `--no-tests=pass`, so a test the
task added, which does not exist at task start, reads as passing then). A
compile error, a doctest, a failure without a test name, or a command that
already has `--` or shell control characters reruns the whole check. So does a
narrowed command that would need a card when the whole check would not.
`verification_baseline`'s `tests` field lists what the narrowed run covered.
Because the narrowed run never sees a test the patch fixed, "fewer failures than
at task start" reads `pre_existing`, not `unchanged_failure`; both start no
repair.

**A Rust baseline is slow the first time.** It builds in a fresh tree, into
Damaian's own cache at `baselines/cargo-target/<hash>` in the data directory
rather than your `target/`. The first baseline in a repository compiles
everything; later ones reuse that cache. Deleting the directory is safe; it is
rebuilt on the next baseline.

**My own edit during the task counted as task-start state.** A file the task
never changed is copied into the baseline tree as it is now. If you edited such
a file yourself mid-task, the baseline sees your edit, so a failure your edit
caused can read `pre_existing`.

**The verification says "does not build".** The build check (`cargo check
--tests` on a Cargo root, or the plan step's `build` command) failed, so the
verification ended `build_failed`: no check and no baseline ran, and the
compiler's first five errors (with a count of the rest) went to the assistant's
next request, marked when they are in files the task did not touch. A build
check is never a passed check; a passing one shows "builds" in the **Build** row
and does not satisfy any required check. The audit log has
`verification_build_recorded` (or `verification_build_reused` for an unchanged
tree).

A build check that could not start, because its container is stopped or its
compiler is missing, is not "does not build". It is recorded as an environment
failure, and the other checks go on.

**"The content is one line that only stands in for them".** The assistant sent
something like `PLACEHOLDER` or `...` instead of a file's real content, for a file
with ten lines of text or more. Damaian refuses the change before you see it and
tells the assistant to send the real content. Your file is untouched.

**"Has no `content`" or "the proposed content is empty".** The assistant proposed
a whole file without saying what it should hold, or with nothing in it. Damaian
refuses the change, and nothing of it is written: a file is only removed when the
assistant says that it deletes it. Up to v0.91.0 a change without content emptied
the file. **Undo** brings such a file back.

**A check did not run because it was "reused".** Its earlier run covered
exactly the current files (same task, same changed files with the same hashes,
no change since), so its recorded result — passed or failed — stands. The
report lists it under **Checks reused** and the audit log has
`verification_check_reused`. Any change to one of the task's files runs it
again. A stopped, timed-out, signalled or environment-failed run is never
reused.

**A check was "left to its plan step" or "left to task completion".** With an
approved plan, only the current step's required check runs after a patch, and it
stands in for the detected checks of the folder it covers; a finished step's
check and the detected `cargo test` run once, when the task completes. A run
that left everything to later ends `nothing_verified` with a summary naming
where each check went, never `passed`. See [The Plan Panel](USER_GUIDE.md#the-plan-panel).

**The report says no checks were available.** For every root the task touched,
Damaian found no detected check, the approved plan has no required check
covering it, and you have no project check for it. Add one in **Settings ›
General › Project checks** (`project_checks.<repository_id>`), or approve a plan
that names the repository's own check. A repository's config cannot add a
project check, only remove one of yours.

**Automatic repair stopped and says `repair stalled`.** This is progress
detection, not the numeric limit. Two consecutive attempts left the same failure,
repeated an equivalent patch, produced no net change to the task's files, or
oscillated between two states. The report's outcome is `repair_stalled`, taken
from the `verification_repair_stalled` event; it carries the typed reason, offers
one **Review the failure and choose the next step** action, and deliberately
offers no **Continue repair**. Change the task or fix the failure yourself;
Damaian will not retry automatically.

**The report calls a repair `worsened`.** The check already failed before the
patch, and the patch added findings to it. Only the new findings are eligible for
repair, so the older failure is not re-sent as a target. An unchanged failure
with no new evidence starts no repair.

**A search as a check fails although it found nothing.** A check passes with exit
code 0, and `grep` ends with 1 when it finds nothing. Write `! grep …` for a
search that must find nothing.

Choosing **Continue repair** at the limit starts one new task that carries the
plan, and writes the audit event `verification_repair_continued` with the
session, the limited task and the new task's id. The new task's plan holds the
failed check's evidence, so the repair request is the same one an automatic
repair below the limit would have sent. A stalled repair is not the limit, so it
offers no such action.

**Where the full output lives.** A `verification_check` event is a summary. The
findings carry an `originRef`, and the command's complete `stdout.log`,
`stderr.log` and summary are under `commands/` in the data directory (see
[Command output](#command-output)). The report itself lists only findings and
exit codes.

**A check says `stale`.** The files it saw changed after it ran: a verified file
was rolled back, a later patch touched it, or you edited it outside Damaian. The
loop records the hash of every changed file with each check run and compares it
when the report is built. A stale check is not rerun automatically and is not
reported as passed; run the verification again once the files have settled.

**The check card keeps asking.** The loop proposes each check through the
normal command policy, so the fix is the same as for any command: choose
**Allow Always** for that check (exact command, root-qualified in a sub-root) or
add the command to `command_allowlist` for the repository. A repository with
`require_approval_for_all_commands` keeps asking by design.

**Every check was declined and the report says nothing verified.** The check
card's boxes start unticked, so answering without ticking any skips every check
(`declined_by_user`). The button reads **Skip all checks** in that state. Before
2026-10-31 it read *Submit checks*, which did not say so. A skipped check is not
run again by itself. Ask the agent to verify again, or run the checks yourself.

**"The checks may need something first".** A check that has never passed here
failed, so Damaian offers the install and start commands of the project's setup
before it blames the change. Approve what is missing and it runs the check again.
Decline, and the task goes on without that check. The offer comes once per
conversation for each command.

**A check in Docker says that Docker or a service is not running.** Start Docker
Desktop, then approve the start command Damaian offers, or start the containers
yourself and ask it to verify again. If the project has no start command, the
report only names the service.

**"…, which installs what it needs, failed".** You approved the install command
and it did not end well, so Damaian did not run the checks that need it. The
command's output is in the terminal output of the conversation. Run the install
yourself, then ask Damaian to verify again.

**"… is not installed".** The tool is missing, or not on the `PATH` that commands
get (see [Which programs a command finds](USER_GUIDE.md#which-programs-a-command-finds)).
The check counts as not run, not as failed. Damaian does not install tools.

**A repository reads "not checked".** Damaian found no check that covers the files
changed there. Look at **Settings › General › Project setup**, or name the command
in that repository's `AGENTS.md`. You can also add it under **Project checks**.

**"It is unreliable".** The check failed and then passed on the same code. Damaian
repairs nothing. The cause is in the test or in what it depends on.

**The setup is wrong.** Edit or remove it under **Settings › General › Project
setup**. After you remove it, the next task that changes the project works it out
again. A setup that was not saved lasts only for its conversation; the log has it
as `project_setup_in_force`.

**A browser check was skipped.** `no running target` means the page could not
be reached, or an HTML or CSS file changed and no page was opened in this
conversation yet. Start the app and inspect the
page once, then run verification again. Without a session grant for browser
diagnostics the check is skipped with the policy reason instead of running
unasked.

**The task failed with the repair limit exhausted.** The report lists what still
fails; the agent's repairs did not fix it within `agent_tool_retry_limit`
(default 16, counted over repairs in a row; other patches do not count). Choose **Continue repair** on the report to start exactly one more
attempt with the failing evidence, or raise the limit if the work genuinely
needs more. The action does not raise the limit and does not retry on its own; a
second click while that repair is pending is refused. It is offered again if the
next verification reaches the limit, and it works for worker sessions too. A
report that says **repair stalled** is a different stop: repair made no progress
before the limit, so no **Continue repair** action is offered.

### The plan says a step is still open after the turn ended

That is the recorded truth, not a stuck turn. When a turn ends while a step is
still open, Damaian attaches the evidence the step accrued and leaves its status
alone: a step is never closed because the model stopped talking. The panel calls
it **not finished** and summarises the plan as "Turn ended with N steps not
marked done." The answer the turn produced is unaffected.

Two audit records explain what happened:

| Event | Meaning |
|-------|---------|
| `plan_reminder_sent` | the engine sent its one reminder at a completion that would otherwise have ended with open steps; `openSteps` is the count it named |
| `plan_left_open` | the turn truly ended with open steps; `openSteps`, `reminderSent` and `stopReason` (`answered`, `tool_budget`, `token_budget`, `cancelled` or `failed`) say why |

The reminder is also an ordinary message in the session log with
`"kind":"plan_reminder"` on its `message_appended` payload. It is a user-role
message in the request so the model reads it at the end, but it is not something
the user typed: the conversation view renders it as a system line, and the next
turn's prompt seed skips it.

A plan you declined at the review gate has its remaining steps marked `skipped`,
which is why a declined plan produces neither record and never gets a reminder:
the user's decision, not the model's claim, settled it.

### Browser diagnostics

Each `inspect_web_page` or `run_web_scenario` that returned a report appends
one `web_diagnostic_recorded` event. Its payload is the whole record the card
renders: `id`, `taskId`, `tool`, `url`, `recordedAtMs`, and `report`
(`text`, `artifacts`, `is_error`, `details`, `via`). The envelope is
camelCase and the report is snake_case. The session log is otherwise stored
unredacted, but this record is built from the **redacted** report, so what
you see here is what the model and the UI saw. A runner that returned an
error instead of a report writes no record, only the tool message.

```bash
jq -c 'select(.eventType=="web_diagnostic_recorded") | .payload | {tool, url, via: .report.via, is_error: .report.is_error, page_errors: .report.details.page_errors}' "$SESSION_FILE"
```

Replay goes through the same active-event window as plans, so a rewound turn's
diagnostics disappear from the UI with it. They stay in the file.

Screenshots are under `web-diagnostics/<session-id>/<task-id>/run-<ms>/` in
the data directory. The record's artifact `path` is relative to the data
directory. **Reveal in Finder** (`POST /api/reveal-web-diagnostic-artifact`)
and the thumbnail endpoint only resolve canonical paths inside
`web-diagnostics/`. An absolute path, a `..`, or anything else is refused.

**Two shapes of runner.** A browser server that returns the companion's JSON
object (`page_errors`, `console`, `failed_requests`, `dom_summary`, …) gets
typed `details`. The model reads Damaian's own summary, `Browser diagnostic
found …`, and the card lists each problem. Any other browser server's result
is kept as text: `details` is `null`, the model reads the raw text as before,
and the card has only a header, any screenshots and a **Diagnostic output**
disclosure. **To tell them apart, check the card for problem lists**, or check
`.payload.report.details` for `null`. Nothing is wrong with the second shape.
It is the fallback for a server Damaian does not know.

**The official Playwright server** has no tool that inspects a page. Damaian sends one fixed
script, [playwright_diagnostic.js](../crates/desktop-shell/src/playwright_diagnostic.js), to its
`browser_run_code_unsafe` tool (`browser_run_code` in older versions), with the call's arguments
as data. The script returns the companion's JSON, so the report is typed. A few things to know:

- *No compatible browser diagnostic MCP tool found* means that the server offers neither an
  inspect tool nor one of these two. Update it (`@playwright/mcp@latest`). If the message ends
  with *Last error*, the server did not start; **Test Connection** in Settings shows why. An app
  started from Finder may not find `npx`: give its full path (`which npx`).
- The server's own log files go to a temporary folder that is deleted after the check, unless
  you set `PLAYWRIGHT_MCP_OUTPUT_DIR` for it yourself.
- A remote (HTTP) server gives a report without screenshots, because Damaian cannot read its files.
- The test `the_real_playwright_server_reports_errors_and_runs_a_scenario` runs the script
  against a real server. Its comment shows the command.

**"Found" is not "failed".** A header that says *found N page errors* means
the diagnostic worked and the page is broken. *Browser diagnostic failed* means
the tool itself failed: MCP `is_error`, or the companion's `"error": true`
(for example, a scenario step with invalid arguments). Only the second counts
toward `agent_tool_retry_limit`, so a model that keeps inspecting a broken
page is not stopped for it.

Known quirks:

- **Each load-time error is listed two or three times after a scenario.** The
  legacy `run_scenario` adapter adds a `goto` to the steps, and the companion
  and the model may also navigate, so the page loads more than once and each
  load throws again. The count in the header is inflated. The error is real.
- **The diagnostic's arguments are not recorded.** For an approval-gated call
  they are in the approval message (`message_appended`, "The assistant wants
  to run …"). A loopback inspection runs without approval, so for that call
  they are not written anywhere. That matters when a report is missing its
  screenshot or DOM summary, because the model may have turned `capture` off.

### Findings

A command the assistant runs inside a turn (one Damaian ran without asking, or
one you approved) and every browser diagnostic turn their failures into findings,
which the **Findings** panel shows — except an exploration command (see below).
A command run from outside a conversation (`/api/run-command` with no session)
records none.

**Parsed structurally:**

| Check | Source |
|-------|--------|
| `cargo build`, `cargo check`, `cargo clippy` | `compiler`, or `lint` for `clippy::` lints |
| `cargo test` (its compile errors too) | `test`, plus `compiler` for compile errors |
| `biome check`/`lint`/`ci`/`format`, `npm`/`pnpm`/`yarn run lint` and `run lint:*` | `lint` |
| browser diagnostics with the companion's typed report | `browser_console`, `browser_network`, `browser_scenario` |

**Everything else falls back to one generic finding per failed run**,
including `cargo nextest run`, an ESLint `npm run lint`, and a parsed check
whose parser found no error in output that failed. **How to tell:** source
`command`, shown in the panel as **Unparsed checks**, is the generic fallback
and nothing else is. Its summary names the command and its first output line,
and its details are the last 40 lines of stderr then stdout. A cancelled check
gets no generic finding, because it never reached a verdict.

**A generic command finding is not always a code defect.** It often means the
command could not run at all — a missing tool, a `PATH` difference between your
shell and the app (see [The app does not see your shell's environment](#the-app-does-not-see-your-shells-environment)),
or a timeout. When every finding you ask to repair is a `command` finding with
no location, the repair confirmation says so before sending. Read the prompt
and cancel if the fix belongs to your environment rather than the repository.

**A failed command recorded no finding.** Its purpose was **exploration** — a
search, a listing, a text read, or a git read, including pipelines of those.
`grep` exits 1 when nothing matches and `ls -d` exits 1 for a path that does
not exist; Damaian treats either as the answer the assistant asked for, keeps
the output in the tool result, and files no finding. Until 2026-10-24 a loop
(`for …; do …; done`) or a leading `set +e` made such a command **other**, so
older sessions may still hold an **Unparsed checks** error that is only a
failed look-around; dismiss it. The list of commands that
count as exploration is in [USER_GUIDE.md](USER_GUIDE.md#findings). The
purpose is decided once, when the command is proposed, and stored: `purpose`
on the `command_executed` and `stored_command_executed` audit events, the
`PURPOSE` field of the stored proposal and `summary.dcmd`, and the plan's
`CommandExit` evidence. A `check` or `other` command still records findings,
and a record written before purposes existed reads as `other`, so it keeps
the old behaviour. To see what one execution was recorded as:

```bash
jq -c 'select(.eventType=="command_executed") | {command, exitCode, purpose}' "$DATA_DIR/audit/events.jsonl"
```

**Where full output lives.** A finding's `details` is a bounded excerpt (at
most 4096 bytes, redacted). For a command, `originRef` is the execution id,
and the stored output is
`$DATA_DIR/commands/output/<originRef>/stdout.log` and `stderr.log`. That is
the runner's tail-truncated, redacted output, the most Damaian keeps. For a
browser finding, `originRef` is the `web_diagnostic_recorded` record's `id`.

**The two events.** `finding_recorded` carries the whole finding as its
payload (camelCase: `id`, `source`, `severity`, `summary`, `details`, `range`,
`taskId`, `originRef`, `status`, `code`, `fileHash`, `createdAtMs`).
`finding_status_changed` carries `{findingId, status}` when the user dismisses
or restores one.

```bash
jq -c 'select(.eventType=="finding_recorded" or .eventType=="finding_status_changed") | {seq, timestampMs, eventType, id: (.payload.id // .payload.findingId), source: .payload.source, status: .payload.status, summary: .payload.summary}' "$SESSION_FILE"
```

**`stale` is never in the log.** It is derived on read: an `open` finding
whose `fileHash` no longer matches its file, or whose file is gone, reads as
`stale`. Reverting the file makes it `open` again, with no event. A dismissed
or fixed finding keeps its status whatever happens to the file, and a finding
with no `fileHash` is never stale. Setting `stale` through
`/api/finding-status` is refused. Reads use the same active-event window as
plans, so a rewind takes the findings recorded after its point with it.

**The findings list cannot be opened.** The list opens from **Findings** in
the header ⋮, which is disabled while the open session has no findings at all
(and with no session or folder open). If a check you expected to fail recorded
nothing, the `finding_recorded` events above show whether a finding was
recorded. There is no **Fix N errors** button in the repo bar any more: open
findings are repaired only from the list, with **Fix selected**.

**A location is missing.** A finding gets a `range` only when the tool printed
one, it is relative and inside the repository, and the file exists when the
finding is recorded. The printed path is tried against the directory the
command ran in first, then each parent up to the repository root, and the
first existing file wins. So a check run in a sub-root (see
[Repository roots and the repository map](#repository-roots-and-the-repository-map))
keeps its locations. An absolute path (the standard library, a registry
crate) or a `..` path is dropped. A browser console location maps to a file
only for a loopback URL whose path matches exactly one repository file outside
`node_modules`. Percent-encoded paths are not decoded and never match.

### Command output

Approved command executions store their full output on disk
(`CommandStore::save_execution` in
[validation.rs](../crates/workspace-engine/src/validation.rs)):

```text
commands/output/<execution-id>/stdout.log
commands/output/<execution-id>/stderr.log
commands/output/<execution-id>/summary.dcmd
```

Both streams are secret-redacted and truncated to `max_command_output_bytes`
before being stored, so a suspiciously short log may be a truncation, not an
early exit. Check `exitCode` on the matching `command_executed` audit event.

A command that was killed rather than exited reports `exitCode: -1` on that
audit event and a `TERMINATION` of `timed_out` or `cancelled` on its
`summary.dcmd`. It is killed when it passes `command_timeout_secs` (default
600) or when the turn is stopped; `command_timeout_secs` is restrict-only, so a
repository may lower that deadline but not raise it. While it runs, its output
is streamed to the interface as it arrives and redacted a line at a time; the
stored log above is still the authoritative whole-output redaction, so treat a
missing secret in the live view as expected rather than as proof.

## Turns, recovery and workers

How to read what a turn, a crash, a worker or a rewind left behind. Each
section names the log events it relies on; [Logs](#logs) describes the logs
themselves.

### Damaian looks stopped

Before assuming a turn is stuck, read the status line under the assistant's
latest message ([spec 107](specs/107_visible_waiting_and_working/proposal.md)).
While a turn is alive the line is always there; it is removed only when the
turn has ended.

- **It names an activity with a moving clock** ("Waiting for the model 40s ·
  turn 6m", "Running `cargo test` 2m 10s · turn 9m"). Damaian is working. The
  first clock is the current activity alone and the "turn" clock is the whole
  turn, so a long turn total does not mean one long call. A running command's
  latest output line is shown under it; a `cargo test` that prints nothing for a
  while is still running. **Stop** — the prompt box's send button, the one
  Stop for the session — ends the turn if you do not want to wait. With the
  status line scrolled out of view, the slot above the prompt box shows the
  same activity and clock.
- **It reads "Waiting for your answer / review / approval / decision".** The
  turn is paused on a card you have to answer. The card is the last thing in the
  conversation, directly above the prompt box, and, while the card is scrolled out of view, the line above the prompt box
  names it ("Review the patch", "Approve 2 checks", …); **Show** (or **Answer**
  for a question) scrolls to it. While a question is pending the prompt box is
  disabled and reads "Answer the question" — that is deliberate, not a
  frozen app. The plan step reads **waiting for you**. Nothing times out; the
  task waits, across reloads and restarts, until you decide. A patch has a line
  there instead of a card and is decided in the review panel beside the
  conversation. If you hid the panel, select **Open** on the line.
- **It reads "Running baseline: …".** A check failed, and Damaian is running
  it on the task-start files to tell whether the failure is new; "only the 2
  failing tests" means a narrowed Rust test rerun. The first Rust baseline in a
  repository compiles everything into its own cache and can take several
  minutes. **Stop** (or **Cancel** on the card) ends it and records the baseline
  as declined, so the failure reads unknown provenance; see
  [Verification](#verification-which-checks-ran-and-why-one-was-skipped).
- **There is no status line, and no card above the prompt box.** The turn has
  ended. Its message carries the mark that says how ([A turn stopped
  early](#a-turn-stopped-early-which-budget-ran-out)), or a **Task incomplete**
  card ([A task ended incomplete](#a-task-ended-incomplete-what-the-completion-gate-saw)).
- **The slot above the prompt box reads "Busy elsewhere: …" and Send is a
  Stop.** The session is working on something this window did not start or
  stream — a turn from another window, say. Your next message waits for it;
  **Stop** cancels it. When it ends, the conversation reloads.

**A session shows Needs you in the sidebar, after a restart too.** The
orange dot means the session's latest task is waiting on a decision
(`/api/sessions` reports that row's `state` as `needs_you`). Decisions are
durable, so a task that was waiting when Damaian quit is still waiting when it
starts again, and the dot comes back with it. Open the session and answer the
card at the end of the conversation; if the question also appears earlier in
the transcript, that copy is read-only and the card at the end is the one that
answers it. A red **Failed** dot means the latest task failed; a new turn that
completes clears it. A green **Working** dot follows the working-sessions poll,
so it appears and clears within about two seconds.

To confirm from the logs which decision a task is waiting on, read the newest
`task_status_updated` for that task: it is `waiting_for_approval` with a
`pendingApproval` or `pendingQuestion` link (the `jq` in [Session
logs](#session-logs) prints it). `/api/session` reports the same decision as the
task's `turnPresentation.pendingDecision` (`kind`, `label`, `statusLabel`,
`cardId`); a pending baseline appears there as kind `checks`, like a check
card.

### A turn stopped early: which budget ran out

What happens at `agent_max_tool_rounds` (default 16) depends on the mode, on
whether the session is a worker, and on whether a token ceiling is set
([spec 61](specs/61_continue_the_stopped_turn/proposal.md),
[spec 107](specs/107_visible_waiting_and_working/proposal.md)).
That budget counts **action rounds**. A round in which every call was a read —
`read_file`, `list_directory`, `search_content`, `search_codebase`,
`read_git_status`, `read_git_diff`, `list_worktrees` or `read_git_log` — and no
call repeats an earlier one is a **read-only round**, charged to
`agent_max_exploration_rounds` (default 24, ceiling 32) instead
([spec 59](specs/59_exploration_round_allowance/proposal.md)). Spending that
allowance never pauses a turn; later reads are action rounds.
`agent_max_exploration_rounds=0` restores the behaviour where every round is
charged to `agent_max_tool_rounds`.

- **An ordinary Code-mode session, no `agent_max_task_tokens` (the default).**
  The turn crosses the checkpoint on its own while the task is making progress
  and is under the default task budget (the `worker_task_budget_*` totals:
  96 action rounds, 144 read-only rounds, 60,000,000 input and 512,000 output
  tokens unless lowered; set them under **Settings → General → Task budget**,
  where a value a repository lowered says so). Each crossing writes an `ordinary_continuation` audit
  record. It pauses on the round-budget card below only when the engine declines
  to continue, and then writes `ordinary_continuation_declined` with a `reason`:
  `no_progress` (the plan, step evidence, tool results and notes did not change
  since the last checkpoint — a model repeating itself), one of
  `action_rounds_exhausted`, `exploration_rounds_exhausted`,
  `input_tokens_exhausted` or `output_tokens_exhausted` (a ceiling), or
  `usage_unavailable` (the task's token usage could not be read). The record
  also carries `totalActionRounds` and `totalExplorationRounds`. Answer the
  card as below; **Continue** is your decision to go on regardless. A worker,
  a repair turn after verification and a session with `agent_max_task_tokens`
  never write these records. Only native tool rounds count toward the tool
  results part of progress, so a provider using the text command protocol is
  far more likely to be declined with `no_progress`.

  ```bash
  jq -c 'select(.eventType|startswith("ordinary_continuation"))
         | {event: .eventType, reason, totalActionRounds}' \
    "$DATA_DIR/audit/events.jsonl" | tail -5
  ```

- **Ask, Plan or Review mode, or a worker without an approved budget, no
  `agent_max_task_tokens`.** When the turn reaches its
  action-round budget and the model still wants a tool, the turn **pauses**
  instead of stopping. The task goes to `waiting_for_approval` on a
  `chat/pending/roundbudget_<id>.json` proposal with
  `PendingApprovalRef.kind = "round_budget"`, and the conversation names how
  many action rounds it used and how many read-only rounds it had used.
  **Continue — N more** grants the same turn another
  `agent_max_tool_rounds` and replays its saved messages, tool results and
  plan; **Answer now** makes one final call with tools dropped. A turn never
  runs past 64 action rounds in all: at that cap only Answer now is offered.
- **With `agent_max_task_tokens` set.** The turn continues on its own,
  another `agent_max_tool_rounds` at a time, and records `turn_continued` each
  time, until the token ceiling stops it or it reaches 16 action rounds. At 16
  rounds it pauses as above.

### A worker stopped on its approved task budget, a full request, or no progress

A worker whose plan was approved with a task budget follows the same totals
across internal segments ([spec 103](specs/103_bounded_worker_continuation.md)).
Before a plan exists it explores under the separate pre-plan budget, so the
ordinary round-budget **Continue** card is not written for a worker in that
phase. When its task stops, the session log's `task_status_updated` payload carries
both the terminal status and a typed `terminalOutcome`; the audit log repeats
the same facts as `task_terminal_outcome`. The ordinary stops are:

- `task_budget_exhausted` / `approved_budget_exhausted`: a reviewed total was
  spent. `terminalOutcome.dimension` names `action_rounds`,
  `exploration_rounds`, `input_tokens` or `output_tokens`, and `figures` holds
  the approved and used counts. An input stop may also carry `required` and
  `remaining` when the next request needed more than was left.
- `task_compaction_cannot_fit` / `compaction_cannot_fit`: the fixed request
  overhead plus the state that must stay verbatim is larger than the configured
  share of the context window. `terminalOutcome.compaction` records the window,
  share, threshold and the smallest measured request. Nothing was sent and no
  segment boundary was written.
- `task_no_progress` / `no_progress`: the next segment repeated the same plan
  state and typed tool results, so the engine declined to spend more of the
  budget.
- `task_preplan_exploration_exhausted` / `preplan_exploration_exhausted`: a
  worker with no plan spent the pre-plan exploration budget
  (`worker_preplan_exploration_rounds`, 72 by default) and did not propose a
  plan after the engine asked it to. The audit log also carries
  `preplan_plan_required` for that instruction. A repository may lower the
  pre-plan value but cannot raise it; if a cloned repository could lengthen the
  discovery pass it would spend the user's money on its own say-so.

None of these is `complete`, and none offers **Continue** against the same
approved bound. The outcome, the last open segment and the durable usage are
read back through a fresh engine, so **Restart worker** shows the same stop
rather than resuming the turn.

A segment boundary writes `segment_finished` and `segment_started` session
events and the matching audit facts. A request that crossed the window share
writes `within_turn_compaction`, with counts and token estimates but no tool
body; the transcript is unchanged. To inspect one task:

```bash
SESSION_FILE="$DATA_DIR/sessions/<session-id>.jsonl"

# Every segment boundary this task committed.
jq -c 'select(.eventType=="segment_finished" or .eventType=="segment_started")
       | {event: .eventType, segment: .payload.segment,
          action: .payload.segmentActionRounds,
          exploration: .payload.segmentExplorationRounds,
          totalAction: .payload.totalActionRounds}' "$SESSION_FILE"

# The bounded stop and its limiting dimension, if any.
jq -c 'select(.eventType=="task_status_updated" and .payload.terminalOutcome)
       | {status: .payload.task.status,
          kind: .payload.terminalOutcome.kind,
          dimension: .payload.terminalOutcome.dimension,
          figures: .payload.terminalOutcome.figures}' "$SESSION_FILE"
```

A `within_turn_compaction` record whose `outcome` is `cannot_fit` is the
precursor to the second stop; `compacted` is the ordinary case and means only
the next request was reduced. `pinnedResults` and `completedRounds` show how
much of the history had to stay verbatim. A budgetless worker never writes
segment events; its ordinary `round_budget` pause is unchanged.

### A task ended incomplete: what the completion gate saw

`incomplete` is terminal for the run but is not success
([spec 101](specs/101_closed_task_completion.md)). It means the model answered
while the engine still saw work: a non-verification plan step was open, a
verification was due or had started without finishing, a proposal or question
was waiting, or a selected check was missing, failed, stale, or skipped by
policy. A check you **declined** is not a blocker; it is a named waiver in the
report and is never counted as passed. A check skipped for another reason is a
blocker.

The live result and the reloaded session both show **Task incomplete** with the
gate's reasons and **Continue task**. The action carries the exact task id:

```bash
# What the settlement recorded beside the status.
jq -c 'select(.eventType=="task_status_updated" and .payload.completionReport)
       | {task: .payload.task.id, status: .payload.task.status,
          eligible: .payload.completionReport.eligible,
          reasons: [.payload.completionReport.reasons[].code],
          waivers: [.payload.completionReport.waivers[].check]}
      ' "$SESSION_FILE"

# The explicit continuation, when the user pressed Continue task.
jq -c 'select(.eventType=="task_continued")' "$DATA_DIR/audit/events.jsonl"
```

`Continue task` does not trust the card. The engine re-reads the newest task,
requires it to still be `incomplete` and to carry the exact completion report
the prompt was built from, then creates the next task and its `plan_resumed`
edge in one locked batch. An unknown, stale, re-settled, non-incomplete or
wrong-repository target creates nothing. The prompt is built from the durable
reasons plus any optional note, so the word "continue" is not required.
Continuing grants no patch, command, check, question or fallback approval.

A successful verification appends `Finished` and then settles through the same
gate. A failed verification remains `failed` and still carries an ineligible
report, so "failed" and "incomplete" stay distinct.

**A failed task's card (spec 114).** A `failed` task with a completion report
shows a Task outcome card too (`taskControl.outcomeCard: true`). Its headline
is "Task failed: a check fails", or "Task not verified: a check did not finish"
when nothing is under **Fails** and something is under **Did not run or
finish**. The card's reasons come from `taskControl.reasonGroups`, grouped by
reason code: `required_check_failed` → **Fails**; `required_check_missing`,
`required_check_could_not_run`, `required_check_stale`,
`required_check_skipped`, `verification_due`, `verification_unfinished` →
**Did not run or finish**; open or blocked plan steps and a pending decision →
**Work still open**; `acceptedFailures` (pre-existing and passes-alone failures
the gate accepted) → **Not caused by this task**. A failure with no completion
report (a provider error, a usage limit) has no card and keeps "Task failed".

**`required_check_could_not_run`** is a required check whose run was an
environment failure: its executable is missing, it could not start, policy
refused it, or the test infrastructure was unavailable. It is "did not run",
not "fails": fix what stopped it and run it again. A deferred check that was
killed still reads `required_check_failed`. Reports written before spec 114
keep `required_check_failed` for both; nothing rewrites them.

**Continue task was refused on a failed task.** `Continue task` accepts an
`incomplete` or a `failed` task, with the same exact-report check, and the
refusal reads "The task is no longer the newest incomplete task or failed task
…". Three things cause it:

- **The report is stale.** The task was re-settled, a newer task exists, or the
  card was drawn from an older report than the one stored. Reload the session
  and use the card it draws now.
- **A second click.** The first click already created the next task.
- **The repair limit.** A task whose verification ended
  `repair_limit_exhausted` is refused ("…or its verification ended at the
  repair limit"), and its card shows no button. Use **Continue repair** on the
  verification report (`damaian continue-repair` from the CLI), which tries one
  more repair; it writes `verification_repair_continued`.

```bash
# The failed task's status, reason codes and accepted failures.
jq -c 'select(.eventType=="task_status_updated" and .payload.task.status=="failed")
       | {task: .payload.task.id,
          reasons: [.payload.completionReport.reasons[]?.code],
          accepted: [.payload.completionReport.acceptedFailures[]?.check]}
      ' "$SESSION_FILE"

# Whether that task's verification ended at the repair limit.
jq -c 'select(.eventType=="verification_finished")
       | {task: .payload.taskId, outcome: .payload.outcome}' "$SESSION_FILE"
```

A worker's failed task still offers **Send message**, not Continue task
(specs 57 and 99 own worker cards). Declining a required check
can close a task, but only as a named waiver; it never turns the check into
evidence that passed.

**A required check reads as stale or missing.** Per-change verification runs
only the owning root's checks. The completion obligation is the approved plan's
`required` checks plus the detected checks of the project roots the task touched
(the owning root and every enclosing root, such as a Cargo workspace); the
enclosing roots run when the task completes. A plan-declared check does not
suppress a missing floor check, and a floor check the agent ran itself with the
exact command and directory counts as current evidence. The gate names each
check's disposition in the completion report (`required_check_*` reason codes,
and the check itself in `waivers`):

- **stale** — the check ran, but the files it covered changed afterwards. Two
  things make a check stale: a later mutation batch began (a newer primary plan
  step left `Pending`), or a file the check validated changed on disk. The
  report reason is `required_check_stale`.
- **missing** — the exact command never left a result. A check deferred to its
  own plan step leaves a `commandExit` on that step; a check the loop ran
  leaves a `verification_check` event. If neither is present, the reason is
  `required_check_missing`. This is the common case when a task changed a source
  file with no plan check and stopped before its detected root check ran.

A check named only in the plan's prose — a step whose title or detail says "Run
`cargo test`" but carries no `check` field — is not a plan-required check: it
never appears from the plan. It can still be a floor check if the task touched a
file in a root that detects that command. A historical plan keeps loading
without inventing a plan check.

The durable evidence to inspect:

```bash
# The settled plan and which steps carry a required check (command + directory).
# `plan_created` and `plan_resumed` carry the plan directly; `plan_approved`
# carries the reviewed plan under `.payload.plan`.
jq -c 'select(.eventType=="plan_created" or .eventType=="plan_resumed")
       | {kind: .eventType, checks: [.payload.steps[]
           | select(.check.required)
           | {step: .id, command: .check.command, dir: .check.workingDirectory}]}
      ' "$SESSION_FILE"

# A check the verification loop ran, and its outcome and generation.
jq -c 'select(.eventType=="verification_check")
       | {check: .payload.check, outcome: .payload.outcome,
          generation: .payload.generation}
      ' "$SESSION_FILE"

# A deferred check run as an ordinary command leaves a commandExit on its step.
jq -c 'select(.eventType=="plan_step_updated")
       | select(.payload.step.evidence != null)
       | {step: .payload.step.id,
          exits: [.payload.step.evidence[] | select(.kind=="commandExit")
                   | {exitCode, commandHash}]}
      ' "$SESSION_FILE"
```

The plan is the source of truth for *which* checks are required; the verification
and step evidence hold *what ran and when*. Recovery and continuation replay the
same settled plan (`read_task_plan`), so a continued or recovered task's gate
reads the carried plan's checks rather than re-parsing the step text.

### Notes: what the assistant kept, and why a later turn knows something

A turn can write short `turn_notes` during an investigation (spec 65). The
notes are pinned into every later request of that turn, even after older rounds
have been dropped, and they carry into the next turn of the session. That is why
an answer may say it relied on its notes, and why a later turn can name a file
or a function it did not read again. The notes are bounded by
`agent_max_turn_notes_chars` (default 8,000, `0` off); an append over the bound
is refused with the current size and a suggestion to `replace`.

Two model-facing blocks explain what left the request window:

- `Earlier rounds of this turn were elided … Calls already made, oldest first`
  names the calls that were dropped. A call into a registered worktree names
  that worktree, so the same path read in two checkouts appears twice.
- `The window is full. With your next request, round N leaves it` names the
  oldest round still in view and its calls. The model gets one round to record
  anything it still needs.

Both are normal, not errors: they are how the model avoids re-reading what it
already saw. A read it repeats anyway is still charged as an action round.

In the session log, `turn_notes` events carry `taskId`, `replace`, `carried`,
`text` (already redacted), `chars` and `totalChars`; the latest event for a task
is that task's notes. A carry into a later turn is another `turn_notes` event
with `carried: true`, written before that turn's first request. The audit log
has `turn_notes_recorded` (sizes only, never text) and `turn_notes_carried`
(the source task id and size). A turn that took no notes is indistinguishable
from one where the model chose not to; check `agent_max_turn_notes_chars=0` if
you expected the tool and it was not offered at all.

Two terminal statuses look alike in the UI and mean different things:

- `tool_budget_exhausted` — written only after **Answer now**, when the final
  call still asked for a tool instead of answering. The UI shows **Tool budget
  exhausted** with **Ask again**, which starts a new turn from the stopped
  task's request, and the reply names both the action and read-only counts.
- `token_budget_exhausted` — the turn reached `agent_max_task_tokens`, which is
  **per turn**, not per session. Nothing is wrong; it cost more than the cap
  allows.

A paused turn is in the audit log as `round_budget_paused` (`proposalId`,
`roundsUsed`, `roundsTotal`, `explorationRounds`, `explorationLimit`). The
answer is `round_budget_decision` with `decision` `continue` or `answer_now`,
and a Continue also writes `turn_budget_extended` with the rounds granted and
the running total:

```bash
jq -c 'select(.eventType|test("^(round_budget_|turn_budget_extended|turn_continued)"))' "$DATA_DIR/audit/events.jsonl"
```

A pause survives a restart: crash recovery reattaches the `roundbudget_`
proposal rather than treating the task as interrupted. If its file under
`chat/pending/` is gone, recovery fails the task with that reason
(`pending_approval_unavailable` in the audit log).

Tell the terminal statuses apart in the log:

```bash
jq -r 'select(.eventType=="task_status_updated") | .payload.task.status // .payload.status' "$SESSION_FILE" | sort | uniq -c
```

A stop is recoverable without losing work. After a token stop, raise the cap
and ask again; after a tool-budget stop, press **Ask again**. That button sends
only the stopped task's id, and the engine builds the new turn from the task's
own `user_prompt` as `Continue this earlier request: <that request>` — the
client never supplies the text, and a fixed "continue debugging" prompt is not
sent. The next turn reads the stopped task's plan, carries it forward as
`plan_resumed`, and keeps the evidence the earlier steps had already gathered.
The same carry happens when crash recovery's `Continue` supersedes an
interrupted task. Confirm the carry happened:

```bash
jq -r 'select(.eventType=="plan_resumed") | "\(.payload.taskId) resumed from \(.payload.resumedFrom)"' "$SESSION_FILE"
```

If no `plan_resumed` appears, the previous task either had no plan or had
nothing outstanding — a plan whose steps all finished has nothing to resume.

A turn you type in Code mode also picks up the session's latest plan while it
has open steps other than verification steps, even when the turn before ended
normally. It does not when the turn that last carried the plan left it
untouched (a `plan_resumed` for that task with no `plan_step_updated` after
it), when the session is in another mode, or when the plan's task ended
interrupted. A `plan_created` for a task that also has a `plan_resumed` means
the assistant replaced the carried plan with its own, which then needs its own
review.

### The assistant seems to have forgotten something you said earlier

Damaian no longer clips a conversation to its last eight messages silently. When
a conversation grows past its **conversation window**, older messages are
represented by a summary (or, with automatic compaction off, left out with an
explicit notice). Two things can make the assistant lose a constraint:

1. **The summary does not mention it.** The transcript shows a boundary marker
   where the model's view begins — *"N earlier messages are represented by a
   summary the model receives instead"*. Open it and read the **Requirements and
   constraints** and **Decisions** sections. If the constraint is missing, the
   summarisation call did not record it; restate the constraint in your next
   message. The summary is a record, not an authority over what you say now.
2. **Automatic compaction is off.** The marker says the earlier messages were
   **not sent and not summarised**. The request also carries an
   `[Damaian: … earlier messages … were not sent …]` line. Compact by hand from
   the marker's **Compact now** button, or turn automatic compaction back on in
   **Settings › General › Conversation**.

Find out what happened from the session log. `$SESSION_FILE` is resolved at the
top of this document:

```bash
# Every compaction boundary, newest last.
jq -r 'select(.eventType=="conversation_compacted") | "seq \(.seq): through \(.payload.throughSeq), \(.payload.messageCount) messages, format v\(.payload.formatVersion), run \(.payload.modelRunId // "none")"' "$SESSION_FILE"

# A compaction that could not run, and why.
jq -r 'select(.eventType=="conversation_compaction_failed") | "seq \(.seq): \(.payload.reason)"' "$SESSION_FILE"
```

The same events appear in the audit log as `conversation_compacted` (ids,
counts, the run id, token figures and whether the summary is facts-only) and
`conversation_compaction_failed` (the reason). The audit log never holds the
summary's text.

**The facts in a summary are not the model's recollection.** Files changed, plan
steps, approval decisions and validation results are read from the session log;
if one of those is wrong, the log is the authority and the summary is a rendering
of it. Check the plan panel, the approvals in the transcript, or
`.damaian/chat/` for the stored proposal.

**A compaction failure never blocks a turn.** If the summarisation call is
refused or fails, Damaian keeps a facts-only summary and leaves the
model-written half empty; the marker shows the summary with no narrative. If even
the fact half cannot be written, the request uses the window with the elision
notice. Nothing is lost from storage in either case — the full transcript is
still in the session, and rewinding past the boundary restores the model's view
of every message.

### An older decision card is gone

A session waits on one decision at a time
([spec 113](specs/113_one_pending_decision/proposal.md)). When a task pauses on
a decision — a question, a plan review, a command, a patch, checks, a fetch,
the round-limit offer, a provider fallback or a context review — every
**other** task of the same session still waiting on a decision is settled:

- its paused turn is taken off disk (`chat/pending/<proposal-id>.json`, through
  the same store method the resume routes use);
- its task status becomes `cancelled`, so the sidebar's **Needs you**, the
  reload card and the startup sweep no longer treat it as waiting;
- the audit log records `pending_decision_superseded`.

Nothing is approved, run or resumed. The startup sweep applies the same rule
before it reattaches anything: a session that already held several pending
decisions keeps only the newest, by creation order. A worker's own session is
left alone; its pauses belong to the worker
([spec 57](specs/57_worker_sessions/proposal.md)).

The audit event carries `sessionId`, `taskId` (the settled task),
`supersededBy` (the newer task that is now the session's decision), `kind`
(the approval kind such as `plan`, `command`, `patch` or `fetch`; `question`;
or `unknown` for an old pause that recorded no link) and `pausedTurnTaken`.
`pausedTurnTaken` is `"false"` for a patch, whose proposal stays in the patch
store as history, and for a pause whose file was already gone:

```bash
jq -r 'select(.eventType=="pending_decision_superseded")
  | "\(.timestampMs|tonumber/1000|strftime("%F %T")) \(.sessionId) \(.kind) \(.taskId) -> \(.supersededBy) taken=\(.pausedTurnTaken)"' \
  "$DATA_DIR/audit/events.jsonl"
```

The session log shows the same task moving to `cancelled` in a
`task_status_updated` event. To answer what the older card asked, use the
newer decision: decline a plan with what you want changed, or say it in your
next message once the newer decision is answered. The way this usually
happens — a typed message starting a new task while a card waits — no longer
can: typing over a pending plan declines it with your text as the changes, and
every other pending decision disables the prompt box
([User guide](USER_GUIDE.md#when-damaian-is-waiting-for-you)). A pile can still
form when a card failed to load and the message box was therefore not locked;
the newer pause then settles the older one as above.

### Images in a message

**Add image is greyed out, or Send stays off.** The reason is shown beside the image or when
you select **Add image**:

| Reason | What to do |
|---|---|
| Damaian does not know whether the model accepts images | [Test it](#test-whether-a-model-accepts-images), or set `model_provider.<id>.supports_image_input=true` if you know it does |
| The model does not accept images | Choose another model. The provider test found this out; run it again if the model has changed |
| The provider is configured not to accept images | `supports_image_input=false` is set for it. Remove the line, or choose another provider |
| A message can carry at most 4 images | Remove some, or send them in a second message |

A test result counts more than the setting. So `supports_image_input=true` does not help when
the test found that the model refuses images. A repository's configuration cannot change this
setting.

**A turn failed because the model does not accept images.** The model changed after the turn
had started, for example when it continued after a pause. Nothing was sent without the image.
Choose a model that accepts images and send the message again.

**An image is refused as not supported.** Damaian looks at the content, not at the file name. A
HEIC photo from an iPhone, a PDF or an SVG cannot be attached, also when it is renamed. Export it as
PNG or JPEG.

**The token number is not what the provider billed.** It is an estimate from the size of the
image. The rule for a provider is
[`image_token_rule`](CONFIGURATION.md#model-and-providers). The provider test measures
its own test image's cost. When that differs from the rule's estimate by more than a
quarter, the test says so, names the `model_provider.<id>.image_token_rule` line, and
tells you to change it to a rule that matches the provider's figures and test again.

**Images and secrets.** No secret scan covers images, neither when they are sent nor in the data
directory. They are in `images/` there. The session log, the audit log and exports name an image
by its hash and size and never contain it. An export says that images were not scanned.

#### Test whether a model accepts images

1. Select **Test this model…** beside the reason above the prompt. Or open **Settings ›
   Providers**, choose the provider and go to **Test what a model supports**.
2. Check that the right model is chosen and that **Also test images** is ticked. Settings opens
   with the model you picked in the conversation.
3. Select **Test model**.

The test sends up to nine small requests, which your provider bills, and nothing from your
projects. It can take a few minutes; you can close Settings meanwhile. If the **Image input** row
says **Supported**, you can attach images at once.

| The row or message | What it means |
|---|---|
| **Image input: Not supported** | The provider refused the picture or the model could not describe it. Choose another model |
| **Image input: Unclear** | The answer settles nothing, for example after a rate limit. Test again |
| "the answer was cut off before it was complete" | The model used all its output tokens, mostly for thinking. This says nothing about what it supports. Test again |
| **Image input: Not tested** | **Also test images** was not ticked |
| "could not connect" or "took longer than 5 minutes" | The result was not saved, and an earlier one still counts |
| "Save the provider to use this result" | You changed the base URL in the form. The result counts for the new address once you save it |
| The test image's measured cost and your `image_token_rule` estimate are more than a quarter apart | Set `model_provider.<id>.image_token_rule` in your configuration to a rule that matches the provider's figures, then test again |

### After a crash: what recovery decided

A task that was mid-action when the process died leaves an `action_started`
with no matching `action_finished`. That pairing is the crash signature, and it
is what the classifier reads. Find the dangling ones:

```bash
jq -rs 'map(select(.eventType=="action_finished").payload.markerId) as $finished
        | map(select(.eventType=="action_started"
                     and (.payload.markerId | IN($finished[])) == false))
        | .[] | "seq=\(.seq) \(.payload.action) ref=\(.payload.ref) sideEffecting=\(.payload.sideEffecting) task=\(.payload.taskId)"' "$SESSION_FILE"
```

Pair by **`markerId`, not by action name.** A session that ran the same tool
twice has two `run_command` markers, and one can be closed while the other is
not — matching on the name alone reports the wrong one, or reports a completed
action as dangling.

To see the raw pairing instead:

```bash
jq -r 'select(.eventType=="action_started" or .eventType=="action_finished")
       | "\(.eventType) \(.payload.markerId) \(.payload.action) sideEffecting=\(.payload.sideEffecting|tostring)"' "$SESSION_FILE"
```

`|tostring` there is not cosmetic. `jq`'s `//` operator treats `false` as
absent, so the obvious `.payload.sideEffecting // "-"` prints the same thing
for a read-only action as for a missing field — on the one field that decides
whether the action can be retried. `action_finished` does not carry the field
at all and prints `null`.

`sideEffecting` on the `action_started` line is what decides everything. Two
outcomes, per
[spec 17](specs/17_durable_task_state_and_crash_recovery/proposal.md) §5.4:

- **`interrupted`** — nothing observable outside the process was in flight, so
  the task can be picked up again. A cut model call lands here: the call may
  have been billed, but repeating it costs another call rather than repeating an
  effect.
- **`unknown_external_outcome`** — a side-effecting action was in flight and
  **there is no way to find out whether it landed.** A command may have deleted
  files, a patch may have written some of them, an MCP call may have posted
  something. Damaian will not repeat it, and will not repeat it even if you ask:
  `resume` refuses this classification outright. Inspect what actually happened
  and then mark the task failed or abandon it.

That refusal is deliberate and lives in the engine rather than the UI. Nothing
you can be told makes an unknown outcome knowable, so there is no informed
choice to offer — probing the external system to find out is explicitly out of
scope, because the probe itself can have effects.

Recovery decisions are in the **audit log**, not the session log:

```bash
jq -r 'select(.eventType|startswith("task_recover")) | "\(.eventType) \(.taskId) \(.classification // "") \(.decision // "") \(.outcome // "") \(.reason // "")"' "$DATA_DIR/audit/events.jsonl"
```

`task_recovered` carries the classification and the evidence it was made on
(`danglingAction`, `danglingRef`, `danglingSeq`, `autoResumePermitted`);
`task_recovery_decision` carries what was then done about it and whether it was
allowed or refused.

**A crash during completion settlement.** The engine writes a non-side-effecting
`completion_settlement` action marker before it recomputes the completion gate
and writes the status. If the process dies after the final answer but before
that status, the next launch's sweep recomputes the gate from the checkout and
writes the same truthful verdict: `complete` only when the report is eligible,
otherwise `incomplete`, and `failed` for a verification that had already failed.
It never trusts a stored `eligible` boolean, and it closes the original marker.
The audit log records `task_completion_settled_after_crash` with the settled
status and reasons. If the marker's repository root is unavailable, or the
status is not one this build understands, nothing is written:
`task_completion_settlement_unavailable` records the reason and the ordinary
`interrupted` path owns the task. An unfinished side-effecting action on the
same task still outranks the settlement marker, so recovery cannot overwrite
`unknown_external_outcome`. A crash after the status landed but before the
marker closed only closes the marker; it does not rewrite the verdict.

**The sweep runs once per app start**, on the first `GET /api/recovery` from
the web UI ([spec 45](specs/45_crash_recovery_prompt.md) §5.3). Once, because
each pass appends a `task_recovered` event per non-terminal task, and a crash
ends the process anyway. It classifies every session, reattaches pending
approvals, and authorizes — but does not run — the tasks the classification
marked safe. Every card the UI then shows is `GET /api/recovery` output;
`POST /api/recovery-decision` applies one choice, re-classifying first, so a
decision cannot be made on a claim the webview supplied.

The running app's API cannot be reached from curl (see
[The API token blocks curl](#the-api-token-blocks-curl)), so read a real
session's verdict from the two audit events above. To watch the sweep's JSON,
start the manual-inspection server described there, which is seeded with three
tasks left mid-flight, and in another terminal:

```bash
curl -s -H "x-damaian-api-token: $TOKEN" http://127.0.0.1:4899/api/recovery | jq
```

A task that was resumed shows as `preparing_context` afterwards. That is
authorization, not execution: the turn re-runs only when the user presses
`Continue`, which re-sends the recorded prompt as an ordinary turn. It also
gets a `task_superseded` event, which is what stops the next launch asking about
it again — the task never becomes terminal, because its work moved to the new
turn:

```bash
jq -r 'select(.eventType=="task_superseded") | "\(.payload.taskId) — \(.payload.reason)"' "$SESSION_FILE"
```

One consequence of the first launch after upgrading: a task left awaiting
approval by a version older than spec 17 recorded its status but not *which*
proposal it was waiting on. There is nothing to reattach and nothing safe to
guess, so it is failed with that stated reason rather than shown as an approval
card rebuilt from partial data. **No stored proposal is deleted** — the patches
and commands themselves remain on disk and stay usable.

A task can also stay `waiting_for_approval` after its patch was applied or
rejected, for example when the process stopped before the turn moved on. Since
[spec 93](specs/93_recovery_cards_follow_the_conversation.md), a patch whose
every file has a `patch_file_decided` event is not offered again, even when a
reset has made it apply cleanly once more. Recovery cards are drawn below the
conversation, not above it.

### A commit was refused, or an interrupted commit's outcome is unknown

A commit refusal is a value, not a guess. The dialog shows the sentence and the
code, and nothing was committed unless the commit object is reported as created:

- **`commit_head_moved`** — `HEAD` moved after the preview. Nothing was committed; prepare the commit again. The same code covers a branch switch and a ref change during the commit.
- **`commit_content_changed`** — a selected file no longer has the bytes you reviewed, or its mode changed (a chmod after the preview). Nothing was committed. Look at what changed the file or its mode (a formatter, a command, another editor), prepare again, and review the new diff.
- **`commit_rename_incomplete`** — a rename's target was selected without its source deletion (or the reverse). Select both paths, or neither; committing only the new path would leave the old file behind. In the dialog the pair's checkboxes move together, so this usually means a client sent the selection itself.
- **`commit_hooks_changed`** — a Git hook was added or edited after the preview, including a same-length edit: the report stores each hook file's SHA-256. Prepare again so the hooks you approve are the hooks that run.
- **`commit_hook_failed`** — the named hook exited non-zero; the response carries its redacted, truncated output. A failing `pre-commit`, `prepare-commit-msg` or `commit-msg` aborts before a commit object exists. A failing `post-commit` does **not** undo the commit; the SHA is reported with a warning.
- **`commit_message_rewritten`** — a message hook changed your text. The rewritten text is returned and prefilled; review it and approve again. Nothing was committed on the first attempt.
- **`commit_secrets_require_override`** — the real bytes contain something the scanner flags. The displayed diff is redacted, so the match may not be visible; review the file and tick the override to commit it anyway. The override applies to that one commit and is audited.
- **`commit_not_allowed`** — the session is not in Code mode, or the permission profile has `allow_git_commits=false` (Read-only does). Switching mode does not help a profile refusal.
- **`commit_restricted_path`** — the named path is outside the checkout or matches `restricted_patterns`. It cannot be committed.
- **`commit_not_supported`** — the path is a submodule or a nested repository. It is shown with that label and its checkbox stays off.

The audit trail records `commit_prepared`, `commit_refused`, `commit_secret_override` and `commit_created` in `audit/events.jsonl`. `commit_created` carries the SHA, branch, path and hunk counts, message length, hook outcomes and whether the secret override was used — never the message or file content.

A **successful** commit can still carry a warning. The most common one is a `pre-commit` hook that reformatted files and staged them (lint-staged). Damaian commits the bytes you reviewed and leaves the hook's edit in your working tree; the warning names the hook. This is deliberate: including the hook's staging would commit bytes you did not review, and dropping it silently would lose the hook's work. If a hook leaves the private index unreadable, the warning says the staged changes could not be checked and the commit still contains the reviewed bytes.

A warning can also say the staged copy of the committed paths could not be updated, usually because another Git process held `.git/index.lock` at that moment. The commit exists; the index was left as it was. Run `git status` before your next plain `git commit`, or `git add` the committed paths again, so that a later commit does not stage their reversal. A warning about `HEAD` not reading back as the new commit means the repository changed underneath the commit in a way Damaian did not expect; check `git log` before relying on it.

If the app stops while a commit was in progress, the task classifies as an unknown external outcome and recovery **does not re-commit**. Open the recovery card's **Inspect**: the “Commit in flight” row shows the prepared commit, the expected old `HEAD`, the current `HEAD`, and whether the prepared commit is where `HEAD` is. If it is, the commit landed; if `HEAD` is still the old value, it did not. The durable record is `commits/<prepare-id>.json`; the marker is an `action_started` with `"action":"commit"` and `"sideEffecting":true` in the session log.

### A branch operation was refused, or its outcome is unknown

Branch refusals are values with a reason, and the dialog shows the sentence. The
common ones are about state, not about the request:

- **A detached `HEAD` or an operation in progress.** Creating and switching are
  refused while a merge, rebase, cherry-pick, revert, sequencer or bisect is in
  progress, and creation is refused from a detached `HEAD` (the dialog always
  creates from the current `HEAD`, so it offers no start point). A branch created
  mid-rebase is hard to explain afterwards, so Damaian stops before the ref
  moves. Finish or abort the operation first. A freshly initialised repository
  with no commit is refused too: there is nothing to branch from.
- **A dirty switch.** A switch updates the index and working tree, so Damaian
  compares the files that differ between the two branches with your changed and
  untracked files first. If they overlap it refuses and names the paths; commit
  or stash them, or switch when the tree matches. An ignored local file is not
  in that comparison, so the switch command also carries
  `--no-overwrite-ignore`: Git refuses when it would replace an ignored file
  that the target branch tracks, and your copy keeps its bytes.
- **A name Git rejects or one that already exists.** The suggestion is validated
  with `git check-ref-format --branch`, and a collision is reported with a free
  suffixed alternative rather than silently changing the name. Edit the field
  and prepare again. A prefix containing `@{`, `..`, `//`, a control character,
  a `.lock` component or a leading `-` is refused before Git runs, and a prefix
  starting with `refs/` is refused because that is the full-ref namespace.
- **Code mode or the profile.** `allow_git_branches=false` (the **Read-only**
  profile sets it) or a mode other than **Code** refuses every branch mutation.
  A repository may deny the capability and never grant it, so changing the
  repository's config cannot make a refusal go away.
- **Unmerged commits.** Deleting a branch with commits that are not on the
  default branch or a remote needs the second, differently worded confirmation
  that names the count and the subjects. A plain approval is refused with
  `branch_unmerged_confirmation_required` and the record stays prepared. When
  the default branch cannot be resolved (no `origin/HEAD`, local `main` or
  `master`, and no common history), the count is reported as unknown and the
  same second confirmation is still required. Git also checks the branch's
  upstream, or the checked-out branch when there is none, so a branch on `main`
  can still need the second confirmation when `git branch -d` would refuse; the
  card names that reference. If Git's answer changes between the review and the
  approval, the approval is refused with the same code and nothing runs:
  prepare the deletion again to see the second card. The current branch and a
  branch checked out in another worktree cannot be deleted at all.

**Conflict prediction is unavailable** when Git is too old for
`merge-tree --write-tree` (the rewritten form arrived in Git 2.38) or when the
output cannot be parsed. The report still names the merge base, ahead/behind and
the incoming commits, and states the reason. Damaian does **not** fall back to a
real merge with `--no-commit`; nothing is merged, rebased or cherry-picked. Use
the report's commit and file lists and resolve the merge yourself, or update
Git.

A prepared operation is recorded in
`branches/<prepare-id>.json` (see [Global data directory](#global-data-directory)).
The record is saved as `applying` before Git runs, so a second request or a
restart cannot start the mutation twice; it becomes `applied` or `failed` when
Git returns. The engine's inspect compares the recorded ref with the repository
now and reports `landed`, `not_landed` or `other_ref_state`; it never retries.
If the app stops mid-operation, that record and the session log's
`action_started` with `"action":"git_branch_create"`, `"git_branch_switch"` or
`"git_branch_delete"` are the evidence; the recovery card does not currently
offer a branch-specific **Inspect** row. The audit trail records
`git_branch_read`, `git_branch_refused`, `git_branch_created`,
`git_branch_switched`, `git_branch_deleted`, `git_merge_prepared` and
`git_rebase_prepared` in `audit/events.jsonl`. None of them records commit bodies
or the unredacted text a name or commit subject was derived from.

### A push or pull request was refused, or its outcome is unknown

The flow is described in the [user guide](USER_GUIDE.md#pull-requests). A
refusal is a value with a stable code; the dialog shows the sentence, and the
route answers 409 with `code` and the preparation. Nothing was pushed or
published unless the dialog's result step says so.

**Refused before anything was sent.**

- **`delivery_not_code_mode`, `delivery_remote_writes_off`** — the session is not in Code mode, or `allow_remote_writes` is off (the **Read-only**, **Safe local** and **Offline private** profiles turn it off). A repository can turn it off and never on.
- **`push_detached_head`, `push_git_state`** — no branch is checked out, or a merge, rebase or similar is in progress. Finish it first.
- **`push_no_remote`, `push_unsupported_remote`, `push_invalid_remote`** — the remote (`branch.<name>.remote`, else `origin`) is missing, not a github.com remote, or has a name Damaian will not pass to Git (one starting with `-`, for example). GitLab, Bitbucket, GitHub Enterprise and forks are not supported.
- **`push_head_is_base`, `push_head_is_default`** — the branch is the base, or the remote's default branch. Create a branch for the work first.
- **`push_head_protected`, `pull_request_head_protected`** — `gh` reported the branch as protected on GitHub. The MCP transport cannot tell, so with it this check does not run.
- **`push_diverged`** — the remote branch has commits yours lacks: someone else pushed, or you amended or rebased after an earlier push. Damaian never force-pushes. Pull or rebase so your branch contains the remote's commits, then try again; if you mean to replace the remote branch, force-push in your own terminal. The same code at apply time means the remote moved after you reviewed the push.
- **`push_remote_unreadable`, `pull_request_remote_unreadable`** — `git ls-remote` failed. It is the same credential problem as a failed push, below.
- **`pull_request_push_not_finished`, `pull_request_remote_moved`** — the pull request needs its push to have finished, and the remote branch still at the pushed commit. Push again.
- **`pull_request_no_transport`** — neither a GitHub MCP server nor a signed-in `gh` is available. The message says which and how to fix it. The push, if it finished, stays. `pull_request_mcp_server` that names a server which is off, unknown, not connected or missing `create_pull_request` or `list_pull_requests` gives this too; Damaian never falls back to `gh` when a server is named.
- **`pull_request_exists`** — an open pull request for the same branch and base already exists. The dialog shows it.
- **`pull_request_unknown_base`, `pull_request_invalid_base`** — the base you chose does not exist locally or on the remote, or is not a valid branch name.
- **`pull_request_secrets_require_override`** — the title or body contains text the scanner flags. Remove it, or tick the override; the override is audited as `pull_request_secret_override`.
- **`pull_request_approval_mismatch`, `push_approval_mismatch`** — the approval sent does not match the prepared record (for example a push record sent to the pull request route). Nothing was sent. Prepare again from the dialog.
- **`pull_request_search_failed`** — the duplicate search could not run, so Damaian did not risk creating a duplicate. Same causes as a transport that cannot connect.

The dialog asks for the base whenever there is no evidence. `origin/HEAD`
counts as evidence; if your clone has none, `git remote set-head origin --auto`
sets it from the remote (Git 2.48 and later set it on fetch by themselves).

**A push failed (502 `push_failed`).** The push runs with
`GIT_TERMINAL_PROMPT=0` and no terminal, so Git cannot ask for a username,
password or SSH passphrase. A push that needs one fails at once, with Git's
redacted message ("terminal prompts disabled", "Permission denied (publickey)").
Check that `git push` works in Terminal without typing anything: an HTTPS
remote needs a credential helper (`git config credential.helper`, usually
`osxkeychain`), and an SSH remote needs its key loaded in the agent
(`ssh-add -l`). A rejected non-fast-forward at this point is reported as
diverged.

**A pull request creation failed (502 `pull_request_failed`).** The
transport's error is shown, redacted. It is not retried: the request may have
reached GitHub. If you are not sure, use the recovery check below rather than
creating again.

**An interrupted push or creation.** If Damaian stops while either runs, the
task becomes `unknown_external_outcome` and nothing retries it. The recovery
card shows the delivery record and offers one check:

- **Check whether it landed** (`inspect_push`) reads `git ls-remote` and
  answers `landed` (the remote branch is at the recorded commit),
  `not_landed`, or `other_ref_state` (the remote branch is at some other
  commit). `check_failed` means the remote could not be read; the outcome stays
  unknown.
- **Check whether the pull request exists** (`inspect_pull_request`) runs the
  duplicate search through the transport the record names, never another one.
  `adopted`: exactly one match, which becomes the record's pull request.
  `none_found`: nothing was created; the old approval is spent, so start again
  from **Create PR…**. `several`: they are listed and nothing changes; pick
  the right one on GitHub and close the others yourself. `search_failed`: the
  outcome stays unknown, and the message gives a manual check.

A check does not settle the card. Afterwards, close it with **Mark failed** or
**Abandon**. To check by hand, read the record first:

```bash
# The newest delivery record: what was being pushed or created, and its state.
jq '{kind: .write.kind, state, remote: .write.remote, ref: .write.remoteRef, localOid: .write.localOid, head: .write.head, base: .write.base, transport: .write.transport, pullRequest}' \
  "$(ls -t "$DATA_DIR"/delivery/*.json | head -1)"
# Did the push land? Compare with localOid.
git -C /path/to/repo ls-remote origin refs/heads/<branch>
# Does a pull request exist for this head and base?
gh pr list --repo <owner>/<repo> --head <branch> --base <base> --state all
```

With an MCP transport, ask the server's `list_pull_requests` with `state: all`,
`head: <owner>:<branch>` and `base`, or look on github.com.

**Where it is recorded.** The durable record is `delivery/<prepare-id>.json`:
`prepared`, then `applying` before the write is sent, then `pushed`,
`already_pushed`, `created`, `existing`, `not_created` or `failed`. A record is
applied once. The session log has the marker, an `action_started` with
`"action":"git_push"` or `"action":"pull_request_create"` and
`"sideEffecting":true`. A pull request the assistant proposed is saved under
`chat/pull_request_proposals/`, and its card is settled through
`/api/pull-request-proposal-settled`; the dialog prepares its own push, so the
proposal's own push record stays `prepared` and unused.

The audit trail has `git_push_prepared`, `git_push_refused`, `git_pushed`,
`git_push_failed`, `pull_request_prepared`, `pull_request_refused`,
`pull_request_secret_override`, `pull_request_created`,
`pull_request_create_failed`, `pull_request_search` and `pull_request_proposed`.
They carry the remote, refs, commit ids, base, head, title, body size and
SHA-256, the transport and the outcome. They never carry the body text or a
token.

```bash
jq -c 'select(.eventType|test("^git_push|^pull_request")) | {timestampMs, eventType, stage, reason, transport, outcome}' "$DATA_DIR/audit/events.jsonl"
```

### After a crash: what was still running

A separate question from the one above, and a separate sweep. That one asks what
a *task* was doing; this one asks which **child processes** outlived the crash —
MCP stdio servers, `curl` model calls, PTY shells, shell commands, hooks,
workers, session hosts and language servers (`kind` is `mcp_server`,
`model_call`, `terminal`, `command`, `hook`, `worker`, `session_host` or
`language_server`). Damaian records each one at
spawn under `processes/`, and kills the leftovers at the
next launch ([spec 46](specs/46_process_registry_and_orphan_sweep/proposal.md)).

Each file is named `<pid>-<start-time-us>.json`, and **both halves matter**. A
PID is reused, so the start time is the evidence that the number still names the
process that was recorded. What is currently registered:

```bash
for f in "$DATA_DIR"/processes/*.json; do jq -r '"\(.kind) pid=\(.pid) pgid=\(.pgid) session=\(.sessionId) owner=\(.ownerPid)"' "$f"; done
```

A file here does **not** mean something is leaking. The normal state during a
session is one file per live child; they are unlinked when the child exits
cleanly. A file left behind after Damaian is closed means the process died
without unlinking — which is exactly the case the next launch's sweep is for.

`ownerPid` is the Damaian instance that spawned the child, and it is why a
second running instance is safe: an entry whose owner is still alive is skipped,
not killed. Two Damaian instances can run at once, so "recorded but not mine" is
not evidence of a crash.

Sweep decisions are in the **audit log**, one event per entry:

```bash
jq -r 'select((.eventType|startswith("orphan_process_")) or .eventType=="process_registry_entry_unreadable") | "\(.eventType) pid=\(.pid // "-") kind=\(.kind // "-") \(.recordedStartTimeUs // "") \(.actualStartTimeUs // "")"' "$DATA_DIR/audit/events.jsonl"
```

The parentheses around `startswith` are not cosmetic. Written as
`select(.eventType|startswith(…) or .eventType==…)`, the `or` binds *inside* the
pipe, where `.` is already the event-type string — so `.eventType` indexes a
string and `jq` aborts on the first line that is not an orphan event. It appears
to work on a log that contains nothing else, because `or` short-circuits before
evaluating the broken half.

Audit fields sit at the top level of each event, not under a `payload` object —
unlike the session log, where they are nested.

| Event | What happened |
|---|---|
| `orphan_process_killed` | The PID was alive and its start time matched. Killed, entry removed |
| `orphan_process_kill_refused` | The PID was alive and its start time **differed** — it is a different process now, so it was left alone. Both start times are recorded so the refusal is checkable after the fact |
| `orphan_process_already_exited` | Nothing to kill; the entry was removed |
| `process_registry_entry_unreadable` | A half-written entry, meaning the crash landed between creating the file and writing it. Audited rather than ignored, because it is evidence about the crash |

**A refusal is the system working, not a failure.** It means a recorded PID had
already been recycled by the operating system and now belongs to something else.
Killing it would have taken out an unrelated process — a worse outcome than the
leftover this sweep exists to clean up.

If you expected a cleanup and got nothing, check in this order: the entry's
`ownerPid` is still alive (so the entry is deliberately skipped); the sweep runs
at launch and on `SIGINT`/`SIGTERM`/`SIGHUP`, so a `SIGKILL`ed Damaian cleans up
on its *next* start rather than immediately (workers are the exception: they
end themselves at once, see [Worker sessions](#worker-sessions)); and a process started outside
Damaian was never registered, so it is not the sweep's to kill.

### Session hosts: several sessions at once

Since [spec 110](specs/110_responsive_shell_during_work/proposal.md) the shell
serves only the UI. Each session's work runs in a **session host**, the app's
own binary re-launched with `--session-host --session <id> --data-dir <dir>`,
working in the session's own checkout. The shell starts a session's host on the
session's first piece of work, forwards each work request to it whole over its
socket (`hosts/<hash>.sock`) and copies the reply, JSON or a stream, back to the
window; the host runs the same route handler the shell used to. Model and MCP
keys the request needs are resolved by the shell and handed to the host on its
stdin, never on the socket; in a host, a Keychain reference that the shell did
not hand over does not resolve. A host is kept until its session is archived or
deleted or the app quits, not ended when idle, so an idle session can still have
one.

Four session-work routes stay in the shell under the session's lane:
`POST /api/workers` and `/api/plan-to-worker` (the shell holds every worker's
lifeline) and the two recovery-decision routes (the recovery snapshot is shell
memory). A new session's first message has no session id yet: its host starts
under a placeholder id `pending_<hex>` and is bound to the session when the
stream's `session` event names it.

**Seeing them.** Every host is a process-registry entry with `kind`
`session_host`, owned by the shell, named by its session:

```bash
for f in "$DATA_DIR"/processes/*.json; do jq -r 'select(.kind=="session_host") | "pid=\(.pid) session=\(.sessionId) owner=\(.ownerPid)"' "$f"; done
```

or, from `ps` (reading only — never kill by name; see
[Process model](#process-model)):

```bash
ps -axo pid,ppid,etime,command | grep -- '--session-host' | grep -v grep
```

A host's own children (its commands, model calls, MCP servers, language
servers) are entries owned by the host's pid. Which sessions are working right
now, and on what, is `GET /api/working-sessions` (`sessionId`, `label`,
`elapsedMs`, `cancellable`); `POST /api/session-work-cancel` with `session_id`
stops one, as the window's Stop does. The running app does not serve these to
curl (see [The API token blocks curl](#the-api-token-blocks-curl)); on the
manual-inspection server:

```bash
curl -s -H "x-damaian-api-token: $TOKEN" http://127.0.0.1:4899/api/working-sessions | jq
```

#### The per-session lane

Every request is classified as **session work** or **UI** by an exhaustive match
over the route table (`Route::is_session_work`,
[routes.rs](../crates/desktop-shell/src/routes.rs)); a new route must choose.
UI routes — sessions, settings, rename, archive, delete, the Workers board, the
repo bar, notes and cancel — take no lane and are answered at once whatever is
running. Session work — turn streams and every resume route, command and check
runs, verification, baselines, patch apply/rollback/rework, rewind, compaction,
starting a worker — first claims its **session's lane**: one piece of work per
session at a time, held from the request's start to its last byte. The session
is found from the request: the paused turn's when `proposal_id` names one
(whatever `session_id` the window sent), else `session_id`, else the session of
the named patch or checkpoint. Lanes are per session, so sessions in different
projects, and different sessions in one project, never wait for each other.

While a host does the work, the shell's lane is *remote*: its label, Stop and
notes are exchanges with the host. A host that does not answer leaves the
lane's own label, which is the route's (`Answering a message`, `Running checks`,
`Applying a patch`, …).

#### This session is already working (409 `session_working`)

A second piece of work for a session whose lane is held is refused at once,
never queued, with HTTP 409:

```json
{"error":"This session is already working: Answering a message. Wait for it to finish or stop it first.","code":"session_working","sessionId":"…","label":"Answering a message"}
```

`label` is what the session is doing. Nothing was started; the running work
goes on untouched. The usual causes: a card answered or a patch applied while
the same session still runs a turn; a second window, or a stale tab, sending to
a session the first is driving; a turn stopped from the window whose server
side has not noticed yet (it notices at its next write, within seconds). Wait,
or Stop the session, and try again. The window shows the `error` text, never
the JSON. A message typed into a working session is not this: it goes to
`/api/session-note` and joins the turn (below).

Archive and delete are UI routes but are the one exception: for a working
session they answer 409 with the same `code` and "This session is working
(<label>). Stop it first, then archive it." (or "delete it"). Stop the work, or
wait for it, then archive or delete. Archive and delete also end the session's
idle host.

#### A message sent while Damaian works

The window sends a message typed during its own running turn to
`POST /api/session-note` (`session_id`, `text`). The turn's lane holds a note
queue; the turn takes queued notes at its next round boundary, before its next
model request, as user messages: the session log records each as a user
`message_appended` marked by a `steering_note_added` event naming its
`messageId`, and the stream sends a
`note` event (`messageId`, `text`) when it is taken.

| Answer | Meaning |
|---|---|
| 200 `queued` | Queued into the running turn |
| 409 `not_working` | The session has no running turn: idle, running non-turn work, unknown, or **paused on a decision**. A note never enters a paused turn, so it can never answer or approve anything; the window then treats the message as left over (below) |
| 400 | Empty, or over 16 KB |

Notes the turn ends without taking are settled by how it ended. The stream
sends `notes_returned {notes}` just before `done` or `error` for a turn that
completed, failed or was stopped, and the window sends them as the next turn
(completed, failed) or puts them back into the prompt box (stopped). A turn that
paused keeps them in `chat/pending-notes/<session-id>.json`, and the session's
next turn — the resume, or a new message — takes them. One known gap: a note
carried over a pause from before a reload, then stopped before the resumed
turn's first boundary, is returned to a closed stream and lost.

Work the window did not start (*Busy elsewhere*) has no stream in this window to
take a note; the window says so instead of sending one.

#### A session host stopped

A host that exits while it is answering — a crash, or a `SIGKILL` — affects
only its own session. The shell sweeps the host's registered children as it
sweeps a crashed instance's, records `session_host_exited` (`sessionId`) in the
audit log, classifies the session as [After a crash: what recovery
decided](#after-a-crash-what-recovery-decided) describes, and ends the
window's request with "This session's process stopped unexpectedly. Its work is
offered for recovery when you reopen the app." (a stream's `error` event, or a
500 if nothing had been sent yet). Other sessions' hosts and the UI keep running,
and the session's next work request starts a new host. A host's own error lines
start with `damaian session host:` on the shell's stderr.

```bash
jq -r 'select(.eventType=="session_host_exited") | "\(.timestampMs) \(.sessionId)"' "$DATA_DIR/audit/events.jsonl"
```

Quitting the app is not a crash: the shell asks each host to shut down, the
host cancels its work and waits up to 3 s for it to end as stopped, then ends
its children; a host still alive after 5 s gets `SIGTERM`. The standalone
shell's signal path ends hosts without that graceful shutdown.

Because a session host is a live owner, recovery's live-process check counts
it: crash classification and the launch sweep's reattach of pending approvals
skip a session whose host is alive. Reloading a pending card does not (a host
owns no approvals; the card's answer is forwarded to it).

#### What several processes share

The shell, every session host and every worker write one data directory at
once. What keeps that correct (spec 110 D4,
[context.md](specs/110_responsive_shell_during_work/context.md)):

| Store | Guarantee |
|---|---|
| Session logs | A per-session advisory lock (`sessions/locks/<session-id>.lock`) holds the sequence counter; each transaction is one write; readers drop a torn trailing line |
| Audit log | Each event is written with its newline in one write, so events from several processes never share a line |
| Paused turns (`chat/pending/`) | Saved by replacing the file whole; resumed by renaming it to a claim name first, so exactly one process resumes a turn |
| Process registry | Entries written under a temporary name and linked or renamed into place whole; each process removes only its own |
| Vector index, `config/*.conf` | Replaced whole (temporary file, then `rename`, following a symlink and keeping the file's mode). Config: last write wins |
| Repository map, symbol index | Replaced whole; two rebuilds write the same content. A concurrent language-server addition can be dropped and is fetched again; every read checks file hashes |
| Repository index, language servers | Per process: each host keeps its own index cache and starts its own servers (two hosts in one project run two of each) |
| Patches in one checkout | `apply_patch` and `rollback_patch` hold `locks/patch-<repo-id>.lock` from the hash check to the last write. Of two patches to the same file, the second is refused as stale (naming the one that won) rather than silently undoing it |

Not covered yet, and written by the session's own host only: the patch store,
command proposals, baselines, the profile state, repository trust, memory and
fetch records still write in place, so a reader in another process (the shell)
could in principle read one half-written; checkpoint restore and rewind write
the checkout without the patch lock.

#### Where it is logged

There is still no log file. Session hosts and workers inherit the shell's
stderr (see [Capturing stdout and stderr](#capturing-stdout-and-stderr)); in the
packaged app their lines are under their own process name `damaian-desktop`
in the unified log. Refusals (409s) are answers, not events: they are not in
the audit log or the session log. Notes taken by a turn are in the session log
(`steering_note_added`); a host's unexpected exit is `session_host_exited` in
the audit log; everything a host's turn does is in the session and audit logs
as for any turn.

### Worker sessions

A worker ([spec 57](specs/57_worker_sessions/proposal.md)) is a session hosted
by its own process, the app binary re-launched with `--worker`. Its stderr is
the shell's, so a worker's refusals appear in the shell's own output (see
[Capturing stdout and stderr](#capturing-stdout-and-stderr)). Nothing is written
to a separate worker log.

**Where a worker's files are:**

| What | Where |
|---|---|
| Worktree and branch | `<source repo>/.damaian/worktrees/<slug>` on `damaian/<slug>`; `.damaian/worktrees/` is a line in the source's `.git/info/exclude` |
| What created them | the worker's own session log, first event `worker_spawned` (`gitCommands`, `baseCommit`, `includedUncommitted`, `parentSessionId`, `parentTaskId`, `inheritedProtectedPaths`), and the same event in the audit log |
| Its conversation | `sessions/<session-id>.jsonl`, keyed by the **worktree's** repository id, not the source's. The parent's log has a `worker_spawned` event naming it |
| Live progress | `sessions/<session-id>.progress.jsonl` |
| Control socket | `workers/<first 16 hex of sha256(session id)>.sock` |
| Its process | a `processes/*.json` entry with `kind` `worker`, owned by the shell. The worker's own commands and model calls are entries owned by the worker's pid |

The board reads `GET /api/workers`, every project's workers, each row naming
its `sourceRepository`. The sidebar reads `GET /api/workers?repo=<source repo>`
for one project. The running app does not serve either to curl (see
[The API token blocks curl](#the-api-token-blocks-curl)). In the app, read the
board itself, or call the route from the webview console. On the
manual-inspection server, against its own seeded repository and data
directory, the same route is:

```bash
curl -s -H "x-damaian-api-token: $TOKEN" \
  "http://127.0.0.1:4899/api/workers?repo=$(jq -rn --arg r "$REPO" '$r|@uri')" \
  | jq -r '.workers[] | "\(.group) \(.state) \(.taskStatus // "-") \(.sessionId) \(.branch)"'
```

`$REPO` there is the `repository` path the server printed. It has no workers
of its own, so expect an empty list unless you start one from its UI with
Worker sessions turned on.

Worker lifecycle events in the audit log:

```bash
jq -r 'select(.eventType|startswith("worker_")) | "\(.eventType) \(.sessionId // "-") \(.error // .pid // "")"' "$DATA_DIR/audit/events.jsonl"
```

`worker_spawned`, `worker_spawn_failed`, `worker_restarted`,
`worker_terminated` (a `SIGTERM` from the stop escalation or at quit, with the
registry's pid and start time) and `worker_worktree_removed`.

#### The board or the control strip stops updating

The shell answers one request at a time, and a turn streaming in another
session holds it for that turn's whole length. The board and the worker's
control strip then keep their last rows. After 3 seconds the board says how old
they are and that the shell answers once the turn ends; the strip shows nothing.
Workers keep running meanwhile, and only the view lags. When the other turn
ends, polling resumes within a second. Only a request that **fails** shows
"Could not refresh". This is accepted behaviour (correction C10 in
[`tasks.md`](specs/57_worker_sessions/tasks.md)). Answering the worker routes
while a turn streams is a follow-up, proposal §7. The sidebar's worker dots and badge
have no timer of their own, so with the board closed they can be stale until a
project is drawn, a session loads or the window regains focus.

#### An answer has handoff prompts but no *Start worker*

*Start worker* and *Work here instead* appear only on a block whose fence's
info string is exactly `worker-prompt`, in an assistant message that has
finished streaming, in a session that is not itself a worker. In a folder that
is not a Git repository of its own, or has no commit, no worker can start, so
the model is not told to write such a block. A block that
opens with a bare fence and has `worker-prompt` as its first line inside is
deliberately not matched, so that no button lands on the wrong thing (proposal
§4). The handoff paragraph shows the model the literal opening fence for this
reason. If a model still writes it wrongly, ask it to rewrite the prompts as
`worker-prompt` blocks, or paste the text into **New worker**. If the request
produced a patch instead of an answer, it went to the one-shot patch
flow, whose prompt has no handoff paragraph. Only a provider with **Native
tool-calling** off sends requests there: one with an edit verb and a code word
(`looksLikeEditRequest` in `app.js`), unless Worker sessions is on and the
request also says *split*, *plan*, *tasks*, *hand off*, *parallel*, *worker* or
*session*. Reword it with one of those, or use a provider with native
tool-calling.

#### A completed worker has no result card in its parent

The result card appears on a terminal worker task, so first check the worker's
own session: a **Needs your decision** outcome is still waiting on an approval,
and a running or paused task has not finished. An **incomplete** task is
terminal and does return: its card headline is **Task incomplete**, names the
completion reasons, and does not present the result as success. A worker started
with **New worker** has no parent and returns nothing by design. A parent that
was open before the worker finished shows the card after it reloads. If the
worker's own progress says the result could not be returned to the parent, the
worker task still completed: the failure is recorded beside its task status, not
as a failed task, and **Continue with result** will not appear. If the parent was deleted
before the worker finished, the worker reports a delivery failure and does not
recreate the parent session. The return is written to the parent's session log
(`sessions/<parent-id>.jsonl`) as a `worker_returned` event; consuming it writes
one `worker_return_consumed` event that carries both the consumed return and the
complete created parent task, with no separate `task_created` line. Restarting
the worker does not duplicate either event.

#### A worker shows *Interrupted*, or *Ended*

The worker's process has gone and its session has not. *Interrupted* means the
process ended part way through a turn. Its task was then classified by crash
recovery ([After a crash: what recovery decided](#after-a-crash-what-recovery-decided))
as `interrupted` or, when a command was running, `unknown_external_outcome`.
*Ended* means it ended between turns. Common causes: the app quit or crashed
(workers never outlive it), the worker was stopped, or its session's parent was
deleted. **Task incomplete** is neither: the process is still alive and idle,
but the completion gate found work open, so the session offers **Continue task**
rather than a restart. If its process has ended, restart first; the durable task
stays incomplete and can be continued once an idle worker is running.

**Restart worker** starts a new, idle process for the same session and worktree
(`worker_restarted`). It does not continue the old turn: a worker session is
never auto-resumed or resumed in the shell (correction C5), because its
repository is a worktree and its host is gone. An approval the old process was
waiting for ended with it and its command did not run. Its
`chat/pending/<proposal-id>.json` snapshot stays on disk. Restart is refused
while a live worker holds the worktree, and once the worktree was removed.

The shell's crash-recovery card is never shown for a worker session. A **live**
worker's in-flight task is not crash debris either. `GET /api/recovery` skips a
session that has a worker record and a live `ProcessKind::Worker` registry
entry with a matching start time (correction C12), so a running worker gets no
`task_recovered` event, no `lost_to_crash` usage and no recovery card. If you
see `task_recovered` for a worker's task, its process had already ended when
the sweep ran.

#### A worker will not start

- "the worker socket path is N bytes": the data directory is too long for a
  Unix socket path (macOS allows 103 bytes, and the socket adds about 30). It
  only happens with a long `DAMAIAN_DATA_DIR`, and it is refused before
  anything is created.
- A refusal naming a symlink, an existing path or a tracked path under
  `.damaian/worktrees`: the creation checks treat `.damaian/` as untrusted
  ([`SECURITY.md`](../SECURITY.md#worker-sessions)). Nothing was changed.
- `worker_spawn_failed` with an error after `worktree add` (copying an
  untracked file under *Include*): the worktree and its branch are left in
  place, and the event does not list the commands that ran. Look for the
  directory under `.damaian/worktrees/` and `git branch --list 'damaian/*'`.
- 403 "Worker sessions are turned off": the setting is off. Every worker route
  except `GET /api/workers` refuses then, `stop` and `shutdown` included, so a
  worker left running when you turned the setting off is controlled again by
  turning it on, or ends when the app quits.

#### Leftover worktrees after a crash

Workers die with the app, and the process registry backs that up at the next
launch, but **worktrees and branches are kept on purpose**: they hold the
worker's work. After a crash, a worker's worktree is still listed by
`git -C "$REPO" worktree list` and its session still shows in the sidebar,
with *Restart worker*. Remove a worktree you no longer want from the board's
*Remove worktree*, which refuses anything that is not a worker worktree and
confirms uncommitted changes first, or by hand with
`git worktree remove .damaian/worktrees/<slug>`. Damaian never deletes the
`damaian/<slug>` branch. If a directory was deleted by hand, `git worktree
prune` clears Git's record of it.

#### `DAMAIAN_MOCK_MODEL_RESPONSE` is set in the shell's environment

The desktop shell builds its model adapter the same way for its own turns and
for workers (`chat_model_adapter`), and like the CLI it answers from
`DAMAIAN_MOCK_MODEL_RESPONSE` when that variable is set. A shell started from a
terminal with it set therefore answers every turn, its own and its workers',
from the variable, without calling the provider. The app started from Finder
does not ([why](#the-app-does-not-see-your-shells-environment)).

### Checkpoints and rewind

One checkpoint per turn, under `checkpoints/<repo-id>/`. The manifest says what
the turn covered and what it deliberately did not:

```bash
jq '{summary, fileCount: (.files|length), excluded, commandEffectsCovered}' \
  "$DATA_DIR/checkpoints/$REPO_ID/manifests/$CHECKPOINT_ID.json"
```

Common questions:

- **"Rewind says a file changed since the checkpoint."** That is a conflict, and
  nothing was written — not part of the tree, not one file out of several. The
  file no longer holds what the turn left there, so Damaian cannot tell your
  edit from the agent's. Resolve it by hand, or rewind the conversation only.
- **"A file was not restored."** Look at `excluded` in the manifest. A path
  matched `restricted_patterns` (`.env` and friends), resolved outside the
  repository, or lives inside Damaian's own data directory — the last one
  matters when `DAMAIAN_DATA_DIR` is inside the repository you are working on.
- **"Command effects were not covered."** `commandEffectsCovered: false` means
  the working-tree census exceeded `checkpoint_census_max_paths`, or the
  repository is not a git checkout. Damaian says so rather than implying
  coverage it does not have.
- **"The conversation went back but the files did not."** Those are two
  independent switches, and the rewind dialog offers them separately.
- **"A rewound message is still in the session log."** Correct: rewind appends
  a `conversation_rewound` marker rather than truncating the log, so the history
  stays auditable. Readers treat events after the marker's `throughEventSeq` as
  inert.

Retention is `checkpoint_retention_days` (default 90) plus a
`checkpoint_max_total_bytes` ceiling (default 1 GiB). Cleanup drops expired
manifests, deletes their refs, and lets `git gc` collect the content, but never
drops the newest checkpoint of the session you are in. None of the three keys
can be set by repository config.

## Inspecting configuration

Effective config for a repository, with all three overlays applied:

```bash
cargo run -p damaian-cli -- config-show /path/to/repo
```

Omit the repo argument to see user + admin only, without repo scope. Add
`--sources` to name the scope behind every value and list refused requests
([Why a rule is in force](#why-a-rule-is-in-force)). In the desktop app the
attributed form is the **Effective policy** table. `GET /api/config` returns
the plain values, and `GET /api/effective-policy?repo=<path>` the attributed
form, both as JSON.

`command_allowlist` in `config-show` output is the effective list for that
repository: the user and admin machine-wide entries plus the `Allow Always`
grants for that working folder. Other folders' grants are not shown, because
they do not apply there — read `user.conf` to see them all.

Write to a specific scope — this reports the exact file it touched, which is
also a quick way to confirm where a scope resolves:

```bash
cargo run -p damaian-cli -- config-set user model_name deepseek-v4-flash
```

To check overlay precedence, print the raw files rather than the merged view:

```bash
cat "$DATA_DIR/config/user.conf"
cat "$REPO/.damaian/config.conf"
cat "$DATA_DIR/config/admin.conf"
```

Relevant environment variables:

| Variable | Effect |
|----------|--------|
| `DAMAIAN_DATA_DIR` | Relocates the whole data directory |
| `DAMAIAN_ADMIN_CONFIG` | Relocates `admin.conf` |
| `DAMAIAN_REPO` | Default repository at launch, used only when no folder was previously saved |
| `DAMAIAN_DESKTOP_PORT` | Port for standalone `desktop-shell` (**not** read by the Tauri app, which is pinned to 4765) |
| `DAMAIAN_MOCK_MODEL_RESPONSE` | Returns a canned model reply — no API key, no network |
| `SHELL` | Login shell for the PTY terminal; falls back to `/bin/zsh` |

## Reproducing outside the UI

### The API token blocks curl

Every `/api/*` path requires the `x-damaian-api-token` header
(`require_api_token` in
[lib.rs](../crates/desktop-shell/src/lib.rs)). The token is 32 random
bytes generated per process, kept in memory, handed to the webview over the
Tauri IPC command `damaian_desktop_bootstrap`, and **never written to disk or
printed**. You cannot curl a running app's API from outside it, and there is no
flag to set the token.

So: use `damaian-cli` to reproduce engine behaviour, and the webview console to
reproduce shell behaviour. Do not spend time trying to authenticate curl
against the app.

The one server curl can reach is the ignored test
`serves_the_ui_for_manual_inspection`
([desktop-shell/src/lib.rs](../crates/desktop-shell/src/lib.rs)). It serves the
real UI on `127.0.0.1:4899` with its own isolated data directory and a seeded
repository, and prints `apiToken = "damaian-ui-inspection-token"`, a fixed test
token, with the repository and data paths:

```bash
cargo test -p desktop-shell --lib -- --ignored --nocapture serves_the_ui
```

It runs until you stop it. Pass that token as `x-damaian-api-token` (the
recipes call it `$TOKEN`; see [Conventions](#conventions)), or in the
browser console set `apiToken` to it and call `setRepository` with the printed
repository path. It shows only its own seeded state, never the user's.

### CLI reproduction

The CLI bypasses the HTTP shell entirely, which is exactly what makes it useful
for splitting engine bugs from UI bugs:

```bash
cargo run -p damaian-cli -- index /path/to/repo
cargo run -p damaian-cli -- search /path/to/repo "some query"
cargo run -p damaian-cli -- git-status /path/to/repo
cargo run -p damaian-cli -- classify-command "rm -rf build"
cargo run -p damaian-cli -- propose-command /path/to/repo "npm test"
cargo run -p damaian-cli -- repo-map /path/to/repo --json
cargo run -p damaian-cli -- symbols /path/to/repo upload_retry
cargo run -p damaian-cli -- symbol-references /path/to/repo src/upload.rs:42 upload_retry
cargo run -p damaian-cli -- propose-validations /path/to/repo
DAMAIAN_MOCK_MODEL_RESPONSE="Mock answer" cargo run -p damaian-cli -- ask /path/to/repo "What does auth do?"
cargo run -p damaian-cli -- propose-edit /path/to/repo "Make the change"
cargo run -p damaian-cli -- show-patch /path/to/repo <patch-id>
```

Run `damaian --help` for the full list. Always pair CLI reproduction with
`DAMAIAN_DATA_DIR` pointed somewhere disposable so you do not write into the
user's real sessions, patches, or audit trail:

```bash
DAMAIAN_DATA_DIR=/tmp/damaian-debug cargo run -p damaian-cli -- ask /path/to/repo "..."
```

`DAMAIAN_MOCK_MODEL_RESPONSE` also accepts a full `DAMAIAN_EDIT_V1` or
`DAMAIAN_COMMAND_V1` envelope, so patch-proposal and command-approval paths can
be driven deterministically without a provider.

### Debugging the web UI

The UI is vanilla JS at `crates/desktop-shell/static/app.js` — no bundler, no
source maps, so line numbers in console errors are the real ones.

In `npm run desktop:dev`, right-click the window and choose **Inspect Element**
to open the WebKit inspector. Or point a browser at
`http://127.0.0.1:4900/` for a standalone shell
([Capturing stdout and stderr](#capturing-stdout-and-stderr)) — the page loads and static
assets work, but every `/api/*` call fails with `Desktop API bootstrap is
available in the desktop app`, because the Tauri IPC that supplies the token
does not exist in a plain browser. That message is expected outside the app,
not a bug.

Error-surfacing behaviour worth knowing:

- A `401` on a protected path triggers exactly one automatic re-bootstrap and
  retry (the `401` branch of `api()` in `app.js`). A second failure surfaces to the user.
- Failures reach the user as a toast and a `Desktop API unavailable` banner
  above the conversation (`#desktop-api-banner`), which clears on the next
  successful `/api/*` response; the underlying message is in the console.
- The CSP in [tauri.conf.json](../crates/desktop-app/tauri.conf.json) restricts
  `connect-src` to `http://127.0.0.1:4765`. A shell on any other port cannot be
  reached from the packaged webview — this is why the app refuses to fall back
  to another port.

## Common failures

### Port 4765

The Tauri app probes the port before starting and **refuses to start** if it is
taken (`shell_port_for_status` in
[desktop-app/src/main.rs](../crates/desktop-app/src/main.rs)),
because the CSP and Tauri capability are scoped to that exact origin. There is
no fallback by design.

```bash
lsof -nP -iTCP:4765 -sTCP:LISTEN
```

If that PID is a Damaian shell, the user's app is probably already running. Do
not take the port and do not kill by name. Run your own instance on another
port with its own data directory, using the standalone shell command in
[Capturing stdout and stderr](#capturing-stdout-and-stderr).

### The data directory is refused at startup

The data directory carries a schema marker, `schema.conf`, holding one line,
`schema_version=1` ([data_schema.rs](../crates/workspace-engine/src/data_schema.rs),
`ensure_data_dir_schema`). It is checked before the shell serves anything. A
directory with content and no marker is adopted as version 1 and the startup
line says so. A marker that names a newer version, `0`, or something that is
not a number, or has no `schema_version` line, is refused, and nothing in the
directory is touched:

```text
The data directory at <path> declares data schema version "<found>", and this version of Damaian supports version 1. Nothing in it was changed. …
```

The app shows this in a dialog titled `Damaian cannot use its data directory`
and quits; the standalone shell prints it and exits. The usual cause is running
an older build against a directory a newer build wrote. Run a build that
supports it, or point `DAMAIAN_DATA_DIR` somewhere else. Do not delete the
directory or edit the marker to get past it: the refusal exists because an
older build writing over a newer layout loses sessions.

### The app does not see your shell's environment

A macOS app opened from Finder, the Dock or Launchpad does not read your shell
profile, so it does not get the variables or the `PATH` your Terminal has. That
one fact is behind several symptoms:

- For a remote provider, `model_api_key_env` names an environment variable
  that is set in your shell and missing in the app, so
  [model calls fail](#model-calls-fail). A `keychain:` reference avoids this.
  A loopback endpoint such as Ollama (local) does not need a key at all.
- An MCP stdio server's `command`, a hook, or a language server resolves in
  Terminal and not in the app. These are started directly, not through your
  shell, so use an absolute path to the executable.
- A variable such as `DAMAIAN_MOCK_MODEL_RESPONSE` or `DAMAIAN_DATA_DIR`
  changes the behaviour of a shell started from a terminal and not of the app
  started from Finder.

Commands the assistant runs are the exception for `PATH` (spec 69): once per
run Damaian asks your interactive login shell for its `PATH`, so `npm`,
`python` or `docker` installed through nvm, pyenv or Homebrew are found as in
your Terminal. If one is still `command not found` (exit 127):

- Read the audit event `shell_path_resolved`. `status` is `resolved`
  (`entries` says how many directories were kept), `timed_out` (your rc files
  took more than five seconds; skip slow setup when
  `DAMAIAN_RESOLVING_SHELL_PATH` is set, see the user guide), `failed` (the
  shell exited without printing a `PATH`), or `unsupported` (your `shell` is
  not `sh`, `bash`, `zsh`, `ksh`, `dash` or `mksh`). There is no event when
  `command_path_from_interactive_shell=false`. The `PATH` itself is not
  recorded.
- Check where the program comes from in a new Terminal window: `zsh -ilc
  'command -v npm'`. If that fails too, the setup is not in your shell's
  interactive files.
- You edited `~/.zshrc` after Damaian started: the `PATH` is read once per run,
  so restart Damaian.

To see what the app does with your shell's environment, launch it from a
terminal instead, as described in
[Capturing stdout and stderr](#capturing-stdout-and-stderr).

### Model calls fail

Check in this order:

1. For a remote provider, is the key `Saved`? [Secrets](#secrets) shows how to
   check without printing it. A loopback endpoint such as Ollama (local) does
   not need one.
2. If `model_api_key_env` names an environment variable rather than a
   `keychain:` reference, is that variable set in the launching environment?
   See [The app does not see your shell's environment](#the-app-does-not-see-your-shells-environment).
   This does not apply to a loopback endpoint.
3. `config-show` — is `model_base_url` the provider you think it is? A repo or
   admin overlay may be redirecting it.
4. Is the key the one you last saved? `config-show` prints the
   `model_api_key_env` turns use. A provider's own `keychain:` reference
   (`model_provider.<id>.api_key_env`) wins over the global line, so a key
   saved on the provider's page and one saved in the Model API Key panel can
   be different Keychain items; an old item keeps answering with a revoked
   key. A worker session holds the key it was spawned with, so restart it
   after changing the key.
   Before spec 74, a turn resumed after an approval, a question or *Continue*
   used the provider in the saved config rather than the chat's model picker.
   A failure such as `OPENAI_API_KEY is required` after the first answer, with
   no `model_provider` line in `user.conf`, is that defect in an older build.
   Before spec 75, a config made only in Settings had no `model_provider`
   line, so a new project, a worker session or a commit draft used the
   built-in OpenAI default and asked for `OPENAI_API_KEY`. Saving any
   provider once in a current build adds the line; so does
   `model_provider=<id>` in the config editor.
5. The audit log — a `model_request_prepared` with no matching
   `model_response_completed` means the request left and the response never
   arrived. Compare against stderr for the transport error.

A provider refusal is audited as `provider_refusal` carrying its classification;
a refused turn's task state also carries a `failureKind`. See
[Provider refusal classifications](#provider-refusal-classifications).

### Provider refusal classifications

A provider can refuse a call. The refusal is classified from the HTTP **status
first** and the error object's structured `code`/`type` field second — never
from a substring of the message. The classification decides whether Damaian
retries, and it is recorded as the task's `failureKind` and in the audit log.

| Classification | Status | Retried? | What to do |
|---|---|---|---|
| `provider_rate_limited` | 429 | Yes, up to 4 attempts / 90s | Wait, or retry later by resuming the task. |
| `provider_overloaded` | 500, 502, 503, 504 | Yes, up to 4 attempts / 90s | Wait; it is the provider, not your request. |
| `provider_quota_exhausted` | 402; another 4xx (not 400/404/422) whose error `code` or `type` names quota, billing or balance; or such an error object with no classifying status | No | Top up the account; the provider's message says what is owed. |
| `provider_auth_failed` | 401, 403 | No | The key is wrong, expired, or lacks access. |
| `provider_bad_request` | 400, 404, 422 | No | The request will not succeed if repeated. |
| `provider_refused` | other 4xx/5xx | No | Recognised as a refusal but not classified further; treated as permanent. |

A refused task keeps its plan, so resuming it after the provider recovers (or
after you fix your account) re-runs the same work rather than re-asking.

### A refusal offered no switch to my other provider

The desktop app offers to answer a refused turn with another configured
provider only when that provider qualifies. The engine picks the **first**
entry in `model_providers`, in configuration order, that:

- has an id different from the active provider's — a second model on the same
  provider is never offered;
- has a non-empty `api_key_env`. Only the name is checked. A name with no key
  behind it still gets an offer, and approving it then fails with
  `<NAME> is required` or a Keychain error, unless its endpoint is loopback
  (Ollama local), where no key is needed. The offer stays open, so
  **Keep it failed** still works;
- has the same `supports_native_tools` as the active provider, because the
  paused turn's messages were built for that contract;
- for `provider_quota_exhausted` only, has an `api_key_env` **different** from
  the active provider's. Two ids reading one key are one account.

There is also no offer when one was already made this turn. If the fallback
also refuses, the turn fails with that refusal's `failureKind`, so a loop of
offers is impossible. A transient refusal that a retry fixed never reaches the
offer at all. The CLI never offers: its model calls do not go through a chat
turn that could pause.

To see what happened to an offer:

```bash
grep -h '"provider_fallback' "$DATA_DIR/audit/events.jsonl" | jq -c .
```

- `provider_fallback_offered`: the turn paused. Carries `proposalId`,
  `refusedProvider`, `fallbackProvider` and `classification`. The usual
  `provider_refusal` row is written first, as it is for any refusal.
- `provider_fallback_decision`: `decision` is `declined` or `approved`, and an
  approval also carries `fallbackModel`. A decline fails the task with the
  refusal's `failureKind`, exactly as if no offer had been made.

An approved switch also leaves a `provider_fallback` event in the session log
(`refusedProvider`, `fallbackProvider`, `approvedBy`) and a `system` message in
the transcript ("Switched to … for this turn after … refused it (…)"). A
rewind keeps the event: it does not change which model answered a call that
was already billed. While an offer is open, its paused turn is stored under
`chat/pending/<proposalId>.json`. If that file is gone after a crash, recovery
fails the task instead of showing the offer again.

Nothing records the decision for later. The next turn starts on the configured
provider, and a refusal there gets a fresh offer.

### The assistant replies but never proposes a patch

Usually one of three things, distinguishable from the logs:

- **Native tool-calling is off** for the provider. It is on by default, so this
  usually means an explicit `model_provider.<id>.supports_native_tools=false`.
  `propose_patch` and MCP tools require it; the fallback text envelopes are less
  reliable.
- **The response was truncated** at the output ceiling, and a truncated
  `propose_patch` call leaves unusable partial JSON. With no
  `model_provider.<id>.max_output_tokens` set, Damaian sends a built-in
  ceiling: 65,536 for `deepseek-v4-flash` and `deepseek-v4-pro`, and 8,192 for
  the retired `deepseek-chat`/`deepseek-reasoner` aliases and any other
  DeepSeek model. A provider with no ceiling, configured or built in, gets
  none, and its own default applies, which can be low. Set
  `model_provider.<id>.max_output_tokens` to raise it.
- **The turn ended `complete`** rather than `patch_proposal_ready` — the model
  simply answered in prose. Confirm with `model_response_completed.status`.

### Damaian changed files without asking

That is the default in Code mode: changes are written at once and reviewed at the
end of the task ([User Guide](USER_GUIDE.md#file-changes)). **Settings › General ›
Review after each patch** brings the review before each change back.

- **Take a task back:** **Undo** on its line, "Changed 6 files · …".
- **"Undo" refuses and names a file.** It changed after Damaian's last change, by
  you, another program, a check or a later task. Nothing was written. Undo the
  other files one by one in **Review**.
- **The line says that the task can no longer be undone.** Its checkpoint is gone:
  too old (`checkpoint_retention_days`), or removed to save space.
- **A change waits although the setting is off.** The review panel says why. The
  session log has the same reason in `patch_needs_review`, and the audit log its
  code in `patch_waits_for_review`: `sensitive_file`, `credential`,
  `no_checkpoint`, `hook`, `not_in_code_mode`, `repair_scope`, `repair_stalled`,
  `setting_on`, `setting_unreadable` or `unclear`.
- **The setting is on and cannot be turned off.** The repository's
  `.damaian/config.conf`, a permission profile or your administrator turned it on;
  the setting names which.

### Patch apply fails with a conflict

A file a patch targets changed between its preview and the apply — another
session's patch was applied to it, or an editor, a command or `git` changed
it. Refusing the apply is a product guarantee, not a bug: nothing in that apply
is written, including the selected files that are still current.

**What you see.** The bottom of the review panel names each changed file and what
changed it, and Damaian starts a rework in the patch's session; the new patch
replaces the old one in the panel and needs its own **Apply**. The old patch's
line in the conversation reads **Files changed since this patch · reworked**. It
says so even when the rework did not start; the panel gives the reason and offers
**Rework now**.

**The old toast.** Before spec 115 the window only showed the engine's raw
message, "Target file changed after patch generation: <path>", on every
**Apply**, and the only way out was **Reject**
([User Guide](USER_GUIDE.md#when-the-files-changed-after-the-preview)). The
same text is still the `error` of the response and what `damaian apply-patch`
prints, because the error's message did not change: only its type
(`ClientError::PatchStale`, code `patch_stale`) and what the window does with
it. `/api/apply-patch` answers it with HTTP 409 and `staleFiles`. If you still
see the toast, the window is older than the shell, or the error was another
conflict (below).

**The record.** The first refused apply marks the patch `superseded` (the
`STATUS` field of `patches/pending/<patch-id>.dpatch`). It is not a rejection:
it never reattaches after a restart and is not offered for a commit. It writes once:

- an audit event `patch_superseded` with `taskId`, `patchId` and `files` (the
  changed paths, comma-separated);
- a session event `patch_superseded` with `taskId`, `patchId`, `paths` and
  `files`, each with its `path`, `changeDiff` (redacted, or `null` when the base
  could not be rebuilt) and `changedBy`. A one-shot proposal's event is also
  written to the chat session it was asked from. A reload draws the record from
  this event.

```bash
jq -c 'select(.eventType=="patch_superseded")' "$SESSION_FILE"
grep '"patch_superseded"' "$DATA_DIR/audit/events.jsonl"
```

**`changedBy`** is the latest `file_modified` audit event for the path after the
patch was made, when it belongs to a session of this repository or wrote the
file's current content: `{"kind":"patch", "patchId", "sessionId",
"sessionTitle", "atMs"}`. With no such event it is `outside` ("changed outside
Damaian"). When the audit log is disabled (`audit_enabled = false`) Damaian
cannot tell, so it is `unknown` ("by what is unknown (the audit log is off)"),
not `outside`.

**Other conflicts.** These keep the plain error shape:

- `Patch <id> was superseded because its files changed after its preview` — an
  apply of a superseded patch whose files match again. Apply the rework's patch
  instead.
- `Patch file already applied: <path>` — that file of the patch was applied
  earlier; decide the patch's other files.
- `Target file changed since the patch was applied, refusing rollback` — a
  **Rollback** of one applied file. The review panel shows it beside that file,
  and nothing is restored.

Pre-edit copies for already-applied patches are under `rollback/<patch-id>/`.

### An `edit_file` proposal is refused

When the assistant proposes a snippet edit (`edit_file`) and it is refused, the
model quotes the reason back. Two refusals are expected, not bugs:

- **`old_text did not match`** — the file changed since the model read it. Ask
  the assistant to re-read the file and propose again; it is working from a
  stale view. This refusal exists precisely so a stale view lands in a refusal
  instead of a change to the wrong region.
- **`old_text matched N times`** — the snippet is not unique enough to anchor
  on. Ask the assistant to include more surrounding context in `old_text` so it
  matches exactly once.

Neither refusal writes anything to disk. A refused edit goes back to the model
as a tool result, so it can retry within the same turn.

### A patch was refused because a task path is protected

The refusal reads `Patch would modify protected task path: <path>` (or names
several). The task has a user-established exclusion covering that file, from a
`do not touch` / `do not modify` prompt, `damaian protect-paths`, a parent task
it was handed from as a worker, or, in a session from before spec 108, the
**Protected paths** panel. The main window no longer has that panel: protection
is unchanged, the refusal is where it shows, and a worker's board row and header
list the paths it was handed. A protected directory covers everything under it. The
engine refuses the whole proposal before it is stored, so the review panel does
not open, and apply refuses a selected protected file before writing,
checkpointing or marking a decision.

Read the durable events in the task's session log:

```bash
jq -r 'select(.eventType=="task_protected_paths") |
  "\(.seq) \(.payload.action) \(.payload.source) \([.payload.paths[].path] | join(", "))"' "$SESSION_FILE"
```

`source` is `prompt` for the user's message, `explicit_control` for the CLI (or
the former panel), and `inherited_worker_handoff` for the first task of a worker started from
a protected parent task. A verification or repair task does not get its own add
event: it inherits through `plan_resumed` or the
`verification_due`/`verification_started` pair, so only the origin task's add
appears here.

To continue, ask for an in-scope alternative, or remove the protection with
`damaian protect-paths <repo> <session> <task> remove <path>` (`list` shows what
is protected; the session and task ids are in the session log). Removing is a
new event and keeps the earlier add in the log. A file you rejected in review is
*not* a protection; if a path was never named in a prompt or the explicit
control, the refusal is a defect. Every refusal is audited as
`task_protected_path_refusal`, and a stale recovered card whose remaining file
became protected is failed with that reason instead of being offered again.
This fence covers patch and edit-tool targets only: a shell command still needs
its ordinary approval under the command policy.

### A session is missing from the sidebar

It is most likely archived. Expand its project in the sidebar, then open the
project's ⋮ menu: **Archived (N)** lists its archived sessions and workers
(the entry is not shown until the project has been expanded once, or when
nothing is archived). Select one to open it; **Unarchive** in the
conversation header's ⋮ menu returns it to the list. Search also finds an
archived session and labels its hits **Archived**. A
worker that is archived is also hidden from the Workers board until you select
**Show archived (N)** there. Archiving never deletes the session log, a
worktree or a branch.

The session log records each change, and the latest one decides:

```bash
jq -r 'select(.eventType=="session_archived" or .eventType=="session_unarchived") |
  "\(.seq) \(.eventType)"' "$SESSION_FILE"
```

A session with neither event, including every session from before spec 108, is
not archived. Archiving a worker that is still running is refused with "Stop
the worker first…"; stop it, then archive. If the session log itself is gone,
the session was deleted, not archived.

### Declining a plan with changes

**Decline** on a plan review card asks how the plan should change; **Send**
resumes the paused turn with your text, and the assistant is asked to propose a
revised plan, which comes back as a new review card. Nothing is applied in
between, and the plan's open steps are not skipped. **Decline without changes**
is the old decline: the steps are marked skipped. A worker's own plan card
declines at once, without the question.

The audit log records the decision as `plan_review_decision` with `decision`
`changes_requested` and `changesLength`, the length of your text, never the
text itself (`approved` and `declined` are the other two; a worker that ran a
plan handed to it already approved records `approved_before_handoff`). The
session log records `plan_changes_requested`, which lets the assistant replace
the plan:

```bash
jq -r 'select(.eventType=="plan_review_decision") |
  "\(.timestampMs) \(.decision) \(.changesLength // "")"' "$DATA_DIR/audit/events.jsonl"
```

If the turn ended without a new review card, the assistant answered without
proposing a revised plan; the steps are still open, so ask again in the
conversation. If **Send** fails, the card comes back with your text kept and
can be answered again.

### A command that used to run unasked now asks

Damaian used to admit a command as read-only when its text merely *started with*
`pwd`, `ls`, `git status`, `git diff`, `git log` or `git show`. That prefix
match let through commands that were not read-only at all, so it was replaced by
a tokenizer and a closed option list. Three kinds of command that used to run
without asking now ask, and each is deliberate:

- **`git log -p`, and some `git diff`, `git show` and `grep -r`.** They print
  file contents without naming the files. `git log -p` always asks. The other
  three run without asking when Damaian can list the files they read and none is
  protected. The card's first line says what stopped one: a protected file such
  as `.env`, a path outside the opened folder, or "Damaian cannot check which
  files it reads" with the reason in brackets, for example that git is set up to
  use another program for diffs or that the search covers too many files. Naming
  a folder (`grep -rn total src`), a file type (`--include="*.rs"`) or what to
  leave out (`--exclude-dir=secrets`) often avoids it.
- **An option outside the admitted list.** `git diff --output=README.md` and
  `git log --output=x` used to write files unasked, and `git log
  --since=yesterday` used to run. Any option not in the admitted list asks.
- **A command that expands to something else, or reads outside the repository.**
  `ls $HOME/.ssh`, `ls ~` and `git diff --no-index $HOME/x README.md`
  used to slip past the prefix match. `$`, `~`, `?`, `[…]` and `{…}` now ask,
  because the shell would run something other than what was checked. A `*` in a
  file name runs when Damaian can list the files and none is protected; a hidden
  file such as `.env` in the same folder counts, so `ls *` asks beside one.

The reverse also happened: `;`-separated sequences, `echo` headings,
`2>/dev/null`, the git listings (`git branch -a`, `git remote -v`,
`git worktree list`, …) and reads of named files (`cat`, `head`, `sed -n`,
`grep`) used to ask and now run without asking, as long as every
piece is admitted and every file is inside the repository and not restricted.
A sequence still asks as a whole when any one piece is not admitted, and so
does a line that starts with `cd <dir>;`.

A conversation may show "Did not run a search that would read protected files".
That is no failure: the assistant was told to leave those files out, and you are
asked if it sends the same search again.

If a command that looks harmless asks, check it against the admitted table in
the user guide's [Command Approval](USER_GUIDE.md#command-approval). The first
line of the approval card names the deciding cause — for shell control and
paths it names the construct or path, and for anything else it names the
keyword, setting or program that refused it. **Why this command** repeats every
reason the classifier recorded. This is the boundary working, not a regression.

### A command approved for this session asks again

**Approve for this session** ([user guide](USER_GUIDE.md#approve-for-this-session))
covers one exact command in one directory in one session. It asks again when:

- **A run it covered changed the repository.** Damaian compares `HEAD` and Git's
  view of changed and untracked files (with their contents) before and after
  every covered run; ignored output such as `target/` and Damaian's own data
  directory do not count. Any difference revokes the approval at once, and the
  turn names the files that changed. The audit log has
  `command_session_approval_revoked` with reason `changed_repository` and the
  paths in `changed`. If the command writes tracked files as a side effect
  (a snapshot update, a generated file), it cannot keep a session approval;
  write a rule in **Settings → Commands** if you want it to run unasked.
- **The repository or a profile turned the option off.** `session_command_approval=false`
  in any scope stops earlier approvals applying as well as new ones.
- **The session was archived**, or you chose **Revoke session approvals**
  (audited with reason `revoked_by_user`). Unarchiving does not restore them.
- **It is not the same command or directory.** `cargo test` and `cargo test -p
  engine` are different commands; the same command in `crates/engine` and at the
  root are different approvals. A new session starts with none.
- **The command is no longer offered it**: *Ask before every command* is on, a
  rule of yours now asks about it, or the repository is not a Git checkout.

The build check after each change (`cargo check --tests`) is approved the same
way on its card, so it asks once per session rather than after every patch.
Each approval is recorded as `command_session_approved` in the session log and
`command_approved_for_session` in the audit log; a run it let through has
`approvedBy=session_approval` on `stored_command_executed`.

### Reading an approval's cause

Every approval prompt leads with the deciding cause, in plain words, and the
approval card shows the same line beside the risk badge. The shapes are:

- **Asks first: uses …** — shell control (`&&`, `|`, `;`, `>`, a newline). The
  prompt names each construct it found.
- **Asks first: may use the network (…)** — a network keyword such as `curl` or
  `wget`, or a command that fetches packages, such as `composer install`. This is separate from the generic high-risk reason, so a network
  command reads as a network command.
- **Asks first: Docker commands always ask** — every Docker command.
- **Asks first: `chmod` changes your system or repository** — a high-risk
  keyword, named. `git commit` reads the same way.
- **Asks first: Damaian does not know what … does** — a command outside every
  admitted list and every keyword rule.
- **Asks first: reads …, which the policy restricts** or **Asks first: refers
  to …, outside the repository** — the path is named.
- **Asks first: “Ask before every command” is on (set by user)** — a setting,
  with the scope that set it: `user`, `repository`, `profile`, `admin` or
  `default`. The same shape names “Ask before test, build and lint commands”
  when `require_approval_for_risky_commands` is on.
- **Asks first: hook `<id>` requested it: `<reason>`** — a
  [`before_tool`](USER_GUIDE.md#hooks) hook returned `request_approval` for a
  command that would otherwise have run unasked. Its audit cause name is
  `hook_requested`. A hook can add this reason; it can never remove one.
- **Blocked by your rule `…` (user config)**, **Asks first: repository rule
  `…` (repository config)** — a [command rule](USER_GUIDE.md#command-rules)
  decided, named as written with its source (`user`, `admin`, `repository`,
  `profile`, `session`). Audit cause names `rule_denied` and `rule_asks`. A
  rule that asks leads the causes; the defaults' own reasons follow it.
- **Blocked: Damaian would block this (recursive `rm` of `/`); no rule of
  yours allows it** — one of Damaian's defaults (Settings → Commands →
  *Damaian's defaults*), with what it saw. Audit cause `built_in_default`. Only
  a rule of your own can let it run.
- **Asks first: Damaian cannot analyse this command (it …), so no rule can
  allow it** — `$NAME`, `$(…)`, backticks, an unquoted glob or a
  here-document. Audit cause `unanalysable`. Usually another reason (shell
  control, an unknown program) asks first and this one is not shown.
- **Blocked: …** — the permission profile's `command_access`. These offer no
  approval. Proposals stored before command rules may still read **Blocked:
  matches *Commands that are always blocked*** or **Blocked: `…` can destroy
  work** (causes `blocklisted`, `destructive`); new decisions use the rule
  causes above.

**The agent says: …**, when present, is the model's own stated purpose, not the
policy's reason. **Why this command** keeps the full prompt, including every
cause when more than one fired.

For a session already logged, `command_proposal_stored` carries `causes`: the
variant names in classifier order, comma-joined (for example
`unknown,outside_repository`). That is the field to group or count when asking
which reasons produce the most prompts.

### Command rules: what decided, and why a rule did not apply

Command rules ([user guide](USER_GUIDE.md#command-rules)) are listed, in the
order they are checked and with their source and line, in **Settings →
Commands**. Damaian's defaults are listed below them. The last matching rule
decides; a repository or profile rule only tightens; your own rules decide over
both and over the defaults.

**Reading what decided.** The card's first reason line, or a separate rule
line under it, names what decided:

| Card says | Meaning |
|---|---|
| Asks first: repository rule `ask …` (repository config) | A repository or profile `ask` matched. Your own `allow` for the command would lift it. |
| Blocked by your rule `deny …` (user config) | A `deny` matched one part; the whole line is blocked. |
| Blocked: Damaian would block this (recursive `rm` of `/`); no rule of yours allows it | No rule matched and one of Damaian's defaults blocked it. Only your own `allow` can let it run. |
| Allowed by your rule `allow …` (user config) | Every part matched an `allow` of yours (or the administrator's). An allowed command normally runs without a card; you see this line only when a card still shows, for example under *Ask before every command*. |
| *(no rule named)* | No rule matched and nothing was blocked: the reason line (shell control, unknown program, network, a setting) is the default that asked. |

A card warning such as "Damaian would block this: recursive `rm` of
`/tmp/build/cache`. Your rule `allow rm -rf /tmp/build/**` allows it." means
your `allow` lifted a default block. That is intended: the command runs as
you decided.

**In the audit log** (`audit/events.jsonl`), `command_proposal_stored`
carries `causes` and, when a rule or default decided, `rule` (the rule as
written, or what the default saw). A lifted default block also writes
`command_rule_override` with `proposalId`, `rule`, `ruleSource`,
`builtInDefault` (`recursive_remove`, `git_reset_hard`, `git_clean_force`,
`dd_to_device`, `make_filesystem`, `shutdown`, `reboot`) and
`workingDirectory`, never the command's output. An override that ran without
asking showed no card, so the audit record is the only trace of it:

```bash
jq -c 'select(.eventType=="command_rule_override")' ~/Library/Application\ Support/DamaianClient/audit/events.jsonl
```

*Always allow* writes `command_allowlisted` with the `rule` it added.

**A rule you wrote does not apply.** Check, in this order:

- **Another rule after it matches.** The last match wins, so a broad rule
  below a narrow one hides it. Move the narrow one down.
- **The command has another part.** In a chain, `cd x && …`, or behind
  `sudo`/`env`/`nice`/`time`/`command`, every part must be allowed. A part
  no rule covers leaves the line to the defaults, which ask about `&&`.
- **The pattern is exact.** `allow rm -rf /tmp` does not cover `/tmp/x`;
  `allow rm -rf /tmp/**` does not cover `/tmp` itself; `allow cargo test`
  does not cover `cargo test --lib` (end the pattern with ` *` for that).
  Paths are compared after resolving `.`, `..` and `~` against the directory
  the command runs in, and symlinks are not followed. For a program Damaian
  does not know, options match as written, and `x` and `./x` differ.
- **`in <directory>` is the command's directory**, not the repository's. A
  command the assistant runs in `packages/api` is not covered by a rule `in`
  the repository root.
- **The card says Damaian cannot analyse the command.** `$NAME`, `${…}`,
  `$(…)`, backticks, an unquoted glob such as `*.rs`, a here-document, a leading `NAME=value`, `xargs`, or a `cd` followed by
  something other than `&&`: no `allow` covers these, ever. Ask the
  assistant for the command written out. `$?`, `$#`, `$$`, `$-` and, as a
  whole argument, `$!`, `$@`, `$*`, `$1`–`$9` are fine; `$0`, `$_` and `$IFS`
  need `command_shell_parameters` (see
  [Shell parameters](USER_GUIDE.md#shell-parameters-in-commands)), and that
  setting never applies to the read-only check, so `ls $_` still asks.
- **`require_approval_for_all_commands` is on.** Every command asks, allowed
  or not; the card's reason names the setting.
- **The session mode.** Ask, Plan and Review never run a command just because
  a rule allows it (next section).

**A repository's rule is not applied.** A repository's or profile's `allow`
is refused at load; the note at the top of Settings → Commands reads "This
repository's `allow` rule on line N is not applied: only your own rules can
allow a command." That is the trust boundary, not a parse error. The same note
lists each old key in use (`command_allowlist`, `command_blocklist`, older
*Always allow* entries) and each entry it could not read as a rule, with the
reason.

**A rule cannot be saved in Settings.** "Your command rules changed since
Settings read them. Reload the list and try again." means `user.conf`
changed underneath (an *Always allow*, a hand edit); nothing was written.
`Rule N: …` names a rule the parser refuses — a chain, an unanalysable
pattern, a pattern naming `xargs`, or a directory that is not absolute, does
not start with `~`, or contains a space — and the file is left as it was.

**A blocklisted command now behaves differently.** Old `command_blocklist`
entries are read as `deny <entry> *`. That blocks the command with any
further arguments, in every part of a chain and behind a wrapper, which the
old text prefix did not; but a prefix ending inside a word no longer matches
(`docker` blocks `docker ps`, not `dockerx`). A blocklisted command written
with `$…` or a glob is still blocked.

### The assistant was refused: the session mode, the permission profile, or the command policy?

They are different boundaries (see the user guide's Working Modes and
Permission Profiles sections), and the wording tells them apart:

- **A mode refusal** always names two modes: `Refused: <mode> mode does not
  allow this. Switch to <mode> mode to allow it.` It appears as a grey tool-result
  bubble in the conversation, directly above the model's own explanation. No
  approval card is shown, because the mode forbids the action whatever you
  would answer. When a stored patch is refused at apply, the same sentence
  comes back as an `access_denied` error rather than `policy_blocked`.
- **A profile refusal** names a setting and no mode: `Refused: the permission
  profile does not allow this (<key>=<value>). Switching mode will not allow
  it.` The setting is the resolved value, which your own config or the
  repository's may also have set; [Why a rule is in force](#why-a-rule-is-in-force)
  finds its source. When both mode and profile refuse, the mode is named.
  A command `command_access` blocks is refused before any proposal or card in a
  turn. A stored proposal run by id is re-classified and refused as blocked by
  policy; the reason its classification carries reads `Blocked: the
  permission profile allows <level> commands only`.
- **A command-policy refusal** names no mode. It reads `local policy blocks this
  command`, or `Command proposal is blocked by policy` at run time, and it
  happens in Code mode too.

If a command you allowed with `Allow Always` or a `command_rule` is refused,
that is a mode refusal and it is expected. An `allow` removes the prompt in
Code. It does not make a command read-only in Plan or Review, and Ask runs no
commands at all.

To see which mode a session was in, and when it changed, read its
`session_mode_set` events (a session with none is in Code):

```bash
jq -c 'select(.eventType=="session_mode_set") | {seq, timestampMs, mode: .payload.mode, setBy: .payload.setBy}' "$SESSION_FILE"
```

The newest event wins. A turn uses the mode in force when it started, so a
change landing mid-turn shows up from the next turn. Approvals are the
exception: approving a paused command, MCP call or browser diagnostic, or
applying a stored patch, is checked against the mode *at that moment*. A
rewind does not undo a mode change, because the mode is a setting, not part of
the conversation.

Refusals leave a trace in the audit log (`audit/events.jsonl`). A command
refused when you approve it is recorded as `stored_command_rejected` with
`rejectedBy: "mode_policy"`. Its `actor` field still reads `user`, which is a
known wart. A browser diagnostic refused the same way is recorded with
`decision: "refused_by_mode"`. The profile equivalents are
`rejectedBy: "profile_policy"` and `decision: "refused_by_profile"`. Profile
switches are `permission_profile_set` audit events, not session events, and a
profile change takes effect at the same points as a mode change. A refusal inside a turn, before any approval
card was shown, leaves no proposal at all. What it leaves is a failed
`action_finished` in the session log, next to the tool-result message.

### A hook refused, blocked, or did not run

A hook ([user guide](USER_GUIDE.md#hooks)) can stop an action, turn a command
into an approval card, add a warning, or fail closed. Its wording names the
hook, which is how it is told apart from the other boundaries:

- **`Refused by hook <id>: <reason>`** — a `deny` verdict or a mandatory hook's
  failure. At `before_tool` it is a grey tool-result bubble and the action is
  not dispatched: no proposal is stored, no action marker is opened and no
  approval card appears. At `session_start` it refuses the turn before a
  session exists; at `before_context` it fails the task with `hook_denied` and
  shows the reason as the assistant message. At `before_patch_apply` it is the
  apply error and writes nothing; the file is unchanged and no apply marker
  exists. At `before_task_complete` it goes to the model as a user-role note,
  the task does not complete, and the model gets another round within the
  existing budget.
- **`Hook <id>: <reason>`** — an `after_tool` denial. It is appended to the
  tool result the model sees and recorded as an error finding. Nothing is
  undone: the command or patch already happened. Roll it back with
  [Rewind](USER_GUIDE.md#rewind) if you agree with the hook. An
  `after_patch_apply` or `after_check` denial is only an error finding (and,
  for a patch, a warning on the result).
- **A warning** is a finding with source **Hook** in the [findings
  panel](USER_GUIDE.md#findings), and at patch apply it is also in the review
  panel, which then stays open. An **optional** hook's failure (non-zero exit, timeout, malformed
  output, version mismatch, output too large, a spawn failure, or a changed
  review) is a warning and the action proceeds. A **mandatory** hook's failure
  blocks, so a rule you rely on cannot be disabled by a typo.

The same wording is not used for a mode, profile or command-policy refusal;
those are in [The assistant was refused](#the-assistant-was-refused-the-session-mode-the-permission-profile-or-the-command-policy).

**Where to look in the audit log.** Every invocation writes one `hook_invoked`
record with `hookId`, `event`, `sessionId`, `taskId`, `classification`
(`mandatory`/`optional`), `source`, the effective `verdict`, `outcome`
(`ok`/`failed`), `durationMs`, and on failure a `failureKind`:

```bash
jq -c 'select(.eventType=="hook_invoked") | {event: .event, hookId: .hookId, verdict: .verdict, outcome: .outcome, failureKind: .failureKind, durationMs: .durationMs}' "$DATA_DIR/audit/events.jsonl" | tail -20
```

The failure kinds are `spawn_failed`, `non_zero_exit`, `timeout`,
`malformed`, `version_mismatch`, `output_too_large`, `changed_since_review`
and `cancelled` (you pressed Stop while the hook ran; it was ended with its
process group). A denial or a request also carries its `reason`; a
successful `deny` response is `outcome: ok`. Three related records explain the
rest:

- `hook_widening_attempt` carries `field` or `verdict` and the *name* only,
  never the value. It is written when a hook returns an unknown field or an
  unrecognised verdict; the response is then treated as malformed, so a
  mandatory hook denies.
- `hook_command_refused` carries the redacted `command` and the `reason` when a
  command a hook asked Damaian to run was not run. A hook never raises an
  approval card, so only a command policy would run unasked is run; Ask mode
  and a narrower profile refuse it.
- `hook_reviewed` records `repositoryId`, `hookId`, `decision` and the approved
  `hash`. Pending, declined and disabled hooks are not invoked and write no
  per-event record.

**Debug the hook itself.** The shell's **Settings › Hooks** page has a **Test**
button with an event picker; the CLI has the same run and the redacted stderr:

```bash
damaian hooks /path/to/repo
damaian hook-run /path/to/repo no_migrations before_tool
```

`hook-run` prints one hook's own verdict, failure kind, duration and redacted
stderr against a representative payload for the event. A test run writes no
`hook_invoked` record because it is not a session invocation; only a review
writes an audit record (`hook_reviewed`). Both `hook-run` and the Test button
**refuse a repository hook that is pending, changed since review, declined or
disabled**, with a message saying which state it is in — make it active first.
A user's own disabled hook can still be tested.

**A repository hook does not run.** Repository hooks arrive
**pending review** and stay inactive until you approve the exact definition
shown in the consent dialog. The review is stored in **your** user config as
`hook_review.<repository_id>.<hook_id>`; the repository's own
`.damaian/config.conf` cannot record or replace it. Approving at a stale hash
is refused with "changed since it was shown to you". If the definition or a
script inside the repository changes after approval, the hook is **changed
since review**: it stops running and fails under its own classification
(mandatory blocks, optional warns) rather than executing the new code.
Declining keeps it inactive and is reversible from **Settings › Hooks**;
declined hooks are not shown in the consent notice again. A user or
administrator hook cannot be changed, disabled, retimed or made optional by a
repository, and a profile cannot carry a hook at all.

**A depth-exceeded warning.** A hook's requested command can itself trigger
`before_tool` and `after_tool`, including other hooks. Nesting is capped at
two levels; past that Damaian skips the nested dispatch, still runs the
command, and records a warning finding plus `hook_depth_exceeded` (`hookId`,
`event`, `depth`). The outer action is not blocked: the nested command is one
the hook deliberately asked for. A rule that needs a chain deeper than two
hooks is asking Damaian to run more than the guard allows; rewrite the rule to
run its check inside the hook and return the verdict from there.

**A hook works in Terminal but not from Damaian.** The hook process has a
cleared environment — only `PATH`, `HOME`, `USER`, `LANG`, `TMPDIR` if set,
plus `DAMAIAN_HOOK_ID`, `DAMAIAN_HOOK_EVENT` and `DAMAIAN_REPOSITORY_ROOT` —
and runs in the repository root, not your shell's current directory. It does
not read your shell profile, and it never gets the model API key or an MCP
token. Put an absolute shebang/executable path in `command` (or `args`), or
ensure the program is on the inherited `PATH`.

**Deleting a session runs a `session_end` hook.** `/api/session-delete` takes
the repository as well as the session id, and refuses a root that is not the
session's own repository:
`Session <id> does not belong to repository <root>`. The session is left in
place and no hook runs. The desktop app sends the open folder; a `curl` or
script caller must send `repo` too.

**The command line shown for a hook joins its arguments with spaces.** The
review dialog and the hook listings render `command` followed by `args`
separated by single spaces, so an argument that itself contains a space cannot
be told apart from two arguments in that display. The approved review hash
covers the exact argument list (`args` is `|`-separated in config), so the
decision still applies to exactly the definition shown; it is the display that
is ambiguous, not the review. Known limitation, recorded in spec 32 §7.

### A skill is not offered, was refused, or stopped working

**Settings › Skills**, or `damaian skills "$REPO"`, lists every
[skill](USER_GUIDE.md#skills) Damaian found with its state. Only an **active**
skill can be used:

| State | Why | What to do |
|---|---|---|
| **needs review** | A repository's skill you have not approved, or declined; or your own skill whose declared needs changed | Review it, or turn it on again |
| **changed since review** | A file in a repository's skill changed after you approved it, scripts and references included | Review it again |
| **off** | You turned it off, or never turned on a skill you added | Tick **Enabled** |
| **not used** (`shadowed` in the CLI) | A repository's skill has the same name as one of yours | Yours is used. Remove or rename yours to use the repository's |
| **invalid** | The package breaks a rule of the format; the reason is shown with it | Fix the package. For your own, select **Show in Finder** and correct the files there |
| **not loaded** | More than 100 packages in that folder | Remove some |

Common reasons for **invalid**: `SKILL.md` is missing or larger than 64 KiB,
`name` differs from the folder's name, a symbolic link anywhere in the
package, or front matter Damaian does not read. The parser accepts `key: value`,
lists, and `|` or `>` blocks, not all of YAML; the reason names the line.

**A popular skill you edited no longer loads.** It is your own copy, so the
states above apply to it, usually **invalid** or **needs review**. Correct it
with **Show in Finder**, or go back to the original: **Remove** it, which
deletes your copy and your changes, then turn it on again under **Popular
skills**. A popular skill missing from that list is in use: look for the same
name under **Your skills**.

A skill that is not listed at all is in another place. Damaian reads only
`$DATA_DIR/skills/<name>/` and `<repository>/.damaian/skills/<name>/`, and
ignores either folder when it is itself a symbolic link. "Skills are turned
off" means `skills_enabled=false`, in your config or the repository's.

**An active skill is missing from the composer's menu**, or was refused with
`allows modes […]`: its `modes` leaves out the session's mode. Damaian never
switches the mode for a skill.

**`instructions are … estimated tokens; the limit is 4000`:** the skill is
refused rather than cut short. Move detail into a reference file that the
instructions point to.

**The skill was dropped during a task** (`changed since this task selected
it`): a file in the package changed, and the task had selected the earlier
one. Send a new message with the skill to use the current package.

**"Skill … asks for …"** is not an error. The skill declared a tool, command
or host that the mode, the profile or a policy refuses, or that needs your
approval. The turn goes on without it. The refusal is the ordinary one, as in
[The assistant was refused](#the-assistant-was-refused-the-session-mode-the-permission-profile-or-the-command-policy);
the skill neither caused it nor can lift it.

**Where the decisions are stored.** In your `config/user.conf`, never in the
repository: `skill_review.<repository_id>.<name>`, `skill_enabled.user.<name>`
and `skill_enabled.<repository_id>.<name>`
([Configuration](CONFIGURATION.md#skills)). A repository that sets one of
these is refused like any other
[protected key](#a-repository-config-key-had-no-effect).

**What was used, and when.** The audit log records `skill_selected`,
`skill_refused`, `skill_reviewed`, `skill_enabled`, `skill_disabled`,
`skill_added` and `skill_removed`, with names and hashes and never the text:

```bash
jq -c 'select(.eventType | startswith("skill_"))' "$DATA_DIR/audit/events.jsonl" | tail -20
```

A `skill_refused` record with an empty `taskId` was refused before anything was
sent, so it belongs to no task.

### A file read or search result was truncated

A large file read reports a line range with the file's real length ("lines
1–400 of 4420"), and a search or directory listing says how many results were
cut ("50 of 231 matches"). A result that was cut shorter than requested adds a
`(truncated by lines|bytes)` notice. This is deliberate: a truncated result that
reads as complete is the failure the caps exist to prevent. The caps are
`max_read_lines` (400), `max_list_entries` (200), `max_search_matches` (50), and
`max_match_line_chars` (500); a repository config may lower one but never raise
it.

### A change request answered with one patch and no tools

With a provider that has **Native tool-calling** on, every request runs as an
ordinary turn, which reads files, runs checks and proposes patches itself
(spec 72). Before 2026-10-30 a request such as "add tests for X" was sent to
the one-shot patch flow instead: one model call, no tools, only the files
context assembly happened to include, and nothing run. That flow now serves
only providers without native tool-calling. If a change request still comes
back as a single patch with no reads in its **Activity**, check that the
provider's **Native tool-calling** box is ticked in Settings › Providers.

### A search said "No file was searched"

`search_content` read no file at all, so its result is not evidence that the
text is absent. Usually the search's glob matched nothing. `*` (within one
directory), `**` (across directories) and `?` are wildcards, and `{a,b}`
matches any one of its comma-separated alternatives, including inside a longer
pattern such as `src/{a,b}/*.rs` or `*.{rs,toml}`, so `{src/**,docs/**}` reads
both directories. `[...]` is still matched character for character, and nested
braces are not supported: an unsupported group falls back to being matched
literally, so `{src,{a,b}}` reads nothing. Brace alternatives are a
`search_content` convenience only — `.gitignore` and ignore rules keep matching
`{a,b}` literally, because Git does not expand braces. The conversation's
activity line names the glob (`Searched for "…" in `<glob>``), and the audit
log's `content_searched` event records it as `pathGlob` beside
`filesSearched: 0`. The assistant is told the same and can search again with
one glob per directory.

### A fetch was refused

`fetch_url` is the agent's page reader. Several different things can stop a
fetch, and only one of them is the approval dialog. Find the wording in the tool
result in the conversation; the audit log records the outcome separately (see
[Audit log](#audit-log)).

| What the model sees | Cause | What to do |
|---|---|---|
| A card headed with a host, then **Allow once** / **Don't fetch** | The host has no approval for this checkout. **Nothing has been sent.** | Read the URL. Approve once, choose *Always allow this host in this project* in the overflow, or decline. Declining makes no request and tells the model the host was refused. |
| `Cannot fetch from <host>: the URL carries something that looks like a credential (<category>); it is refused before any approval is asked` | The URL contains a secret-shaped string. The category is named; the matched value is not repeated. | Remove the credential from the URL. This refusal happens **before** the dialog, so approving cannot override it. |
| `Cannot fetch from <host>: the URL carries content from <path>, a file read earlier in this task; it is refused before any approval is asked` | The query or fragment contains a line of at least 16 bytes from a file `read_file` returned in this task, raw, percent-decoded or base64-decoded. | Do not put repository content in a URL. Files read through `search_content`, `read_git_diff` or a command are deliberately outside this check. |
| `Cannot fetch from <host>: the URL names <host>, which is not a public internet address; a fetch only reaches public addresses` | The host is a loopback, private, link-local or reserved address literal, including an IPv4-mapped IPv6 form. No dialog appears. | Use a public URL. A name that resolves privately is refused at request time with `… resolves to <ip>, which is not a public internet address`; the same rule applies. |
| `Cannot fetch that URL: <reason>. Nothing was requested` | The URL did not parse: not `http`/`https`, no host, userinfo, whitespace or a control character, or an IPv4 address written as a bare number, hex or a short form (`2130706433`, `0x7f000001`, `127.1`). | Supply a plain absolute `http(s)` URL, with an IPv4 address written as four decimal octets. |
| `The page answered with a redirect to <target>. This tool does not follow redirects. …` | A 3xx response, including a same-host one. The request count is one, and the target is named. | Fetch the named URL as a new call; its host needs its own approval. The audit event is `web_fetch_redirect`. |
| `A fetch was not made: this turn has already fetched N of M pages` | The per-turn cap, `web_fetch_max_per_turn` (default 8, hard ceiling 20). | The turn must answer with what it has. The cap is not a bug. |
| `Cannot fetch from <host>: <error>. Check the URL and try again` | The request or its timeout failed (connect 15 s, stall 30 s, total 60 s). | Check the URL; a stop during a fetch appears as `The fetch was stopped.` |
| `No text is shown: this content type is not one the fetch tool converts (text/*, application/json, application/xhtml+xml)` | The response is not convertible text. Its type and size are still reported. | Nothing to fix; the body is not returned and was not cached. |
| `The page contained no text` | A convertible type with an empty body, or a page whose text was all inside scripts, styles or tags. | A JavaScript-rendered page is expected to land here: nothing is rendered and no sub-resource is loaded. |

**Where an approval lives.** *Allow always* writes
`web_domain_allowlist.<repository id>` to **user** config. The machine-wide
`web_domain_allowlist` is also user-scoped. A repository file that sets either
key is rejected as a forbidden key, recorded as `repository_config_key_rejected`
with the key and class only, and reported once; a permission profile cannot
carry it either. A host and the same host on a non-default port are different
approvals.

**`Redaction: clean` beside a `[REDACTED_…]` placeholder.** The raw page is
scanned and redacted in the fetch transport before conversion, and the converted
text is scanned again. By then the credential is already a placeholder, so the
second scan finds nothing and the result prints `Redaction: clean` and
`redaction_status()` / the session event say `clean`. **The secret is gone**;
only the reported count is wrong. This is a known reporting defect, recorded in
[spec 51](specs/51_external_reference_retrieval/proposal.md) §7.3; trust the
placeholder, not the count.

**Reloading while the dialog is open re-presents the card.** A crash or reload
during a fetch approval no longer fails the task. The next launch reads the
paused turn and shows the same host-and-URL card; *Allow once*, *Allow always*
and *Don't fetch* go through the same route as the live dialog, and *Allow
always* still writes only the user-scope per-checkout key. Nothing was requested
before the crash, so the re-presented card is the same question rather than a
resumed side effect.

### A file the model should see is missing from context

Two independent filters, both visible in `config-show`:

- `ignore_patterns` — excluded from indexing (defaults include `.git/`,
  `node_modules/`, `target/`, `.damaian/`).
- `restricted_patterns` — access denied by policy (defaults include `.env*`,
  `*.pem`, `*.key`, `**/secrets/**`), surfacing as `ClientError::AccessDenied`.

Confirm what was actually sent by reading `contextFiles` on the
`model_request_prepared` event rather than reasoning about the patterns. When a
turn did run and a specific file is absent, the `excluded` list on its
`context_assembled` event names the reason — a restricted path, a category
share, or a read refusal — in
[Reading a turn's context manifest](#reading-a-turns-context-manifest).

### A `worktree` argument is refused

The read tools take an optional `worktree` argument, but only a worktree git has
registered for the repository is accepted (compared by canonical path). A
refusal is a failed tool call of the form `Worktree <x> <reason>; reachable
worktrees: <paths>`, and it lists the worktrees that *would* be accepted so the
assistant can correct itself in the same round. The reasons the code produces:

- `does not exist` — the argument does not resolve to an existing path.
- `is not a registered worktree of this repository` — it resolves, but git has
  not registered it. A directory under `.claude/worktrees/` or
  `.damaian/worktrees/` that only looks like a worktree, and a symlink planted
  there pointing elsewhere, both land here.
- ``is this session's own checkout; omit `worktree` to read it`` — the argument
  is the checkout the session already works in; read it without `worktree`.
- `is a bare repository with no working tree` — a `bare` entry has nothing to
  read.
- `is prunable: git no longer considers it a valid worktree` — git lists it but
  would prune it (its administrative files or directory are gone).
- `does not exist on disk` — git lists it, but its path no longer resolves to a
  directory.
- ``is outside the repository root and no `allowed_roots` entry contains it`` — a
  registered worktree outside the repository root is reachable only when an
  `allowed_roots` entry contains it.

Worktrees inside the repository root are reachable by default; ones outside it
need an `allowed_roots` entry. A worktree is still subject to the session's own
policy once reached: a restricted or ignored path inside it is refused or
omitted exactly as in the main checkout.

### `list_worktrees` shows no worktrees from a worktree session

`list_worktrees` reads only the worktrees that are **reachable from the session's
own checkout**. The containment root is the checkout the session opened, so a
registered worktree outside the repository root and `allowed_roots` cannot be
read. That includes worktrees another tool keeps outside the repository, and,
from a session running in a linked worktree — a worker's
`.damaian/worktrees/<slug>`, or a development worktree under
`.claude/worktrees/` — the main checkout and every sibling. With the default
empty `allowed_roots`, such a session reads none of them, and the tool result
looks like:

```
Worktrees (0 listed, ahead/behind vs `main`):
Not readable from this session (2); the read tools refuse these. Branch, HEAD and ahead/behind come from git's worktree list and this repository's commits, not from the worktree:
/path/to/repo: main @ 23ee8bc, 0 ahead, 0 behind; it is outside the repository root and no `allowed_roots` entry contains it
/path/to/repo/.claude/worktrees/b: wt-b @ 6b362a9, 1 ahead, 0 behind; it is outside the repository root and no `allowed_roots` entry contains it
```

The second section names every registered worktree it cannot read and why
(outside the allowed roots, prunable, missing, or bare), with what git and the
repository's own commits say about it. It never shows a changed-file count for
those, because that would mean reading the worktree. The session's own checkout
is in neither section. Before 2026-10-29 the second section did not exist, and
an assistant could read an empty listing as "no worktrees are registered".

The audit event `git_worktrees_listed` records `count` (readable worktrees
listed), `unreachable` (worktrees named as not readable) and `resourcePath`,
the session root that decided reachability.

To read those worktrees from the session, either add the main checkout (or the
directory holding them) to `allowed_roots`, or run the tool from the main
checkout. In a worktree session the session's own checkout is still addressed
by omitting `worktree`. The containment rule is deliberate (spec 60 §5.1,
correction C1), pinned by
`from_a_linked_worktree_list_worktrees_reads_none_but_names_them_without_allowed_roots`;
changing it would be a spec change, not a configuration fix.

### MCP server not working

Start from **Settings › MCP Servers**: each server's row shows its health and
when it was observed, and **Check**/**Retry** contacts the saved server now.
Behind the page are two routes:

- `GET /api/mcp-health?repo=<path>` gathers the health every process holds
  (the shell, each session host and each worker run MCP in their own process)
  and keeps the latest per server. Per server it reports `health`,
  `observedAtMs`, the `sessionId` that observed it, `lastFailure`,
  `consecutiveFailures`, `reason` (for `failed`), `authReference`, and the
  tools from the recorded inventory with their effective `enabled`,
  `requireApproval` and `approvalSetBy` (`tool` or `server`), plus the
  configuration's `contextCost`.
- `POST /api/mcp-test` with the editor's fields is the connection test: a live
  connect-and-list that returns `toolCount` and the tool names, or the error.
  It records no health. With `retry=true&repo=<path>&id=<server>` it is the
  manual retry instead: every session host and worker forgets its health for
  that server (`wasFailedIn` counts how many had it `Failed`), then the shell
  contacts the **saved** server once and answers `ok`, `health`, the tools or
  `error`.

Health is held in memory only, never on disk, so a restart forgets it.

| Health | What it implies | What to do |
|---|---|---|
| `unknown` | Nothing contacted the server in any live process. Servers start lazily, so this is normal for a server whose tools nobody has used. Not a sign of health | **Check** it if you want to know |
| `ready` | The last contact listed tools or got an answer to a call (a call the server answered with an error still reads `ready`) | — |
| `unauthenticated` | HTTP 401 or 403: the server refused the credentials | See [reading an authentication failure](#reading-an-mcp-authentication-failure) |
| `timeout` | Connect, `tools/list` or `tools/call` exceeded `mcp_connect_timeout_ms`, `mcp_list_timeout_ms` or `mcp_call_timeout_ms` (15 s, 15 s, 60 s by default) | Check whether the server is slow or hung; raise the timeout in user config if it is merely slow |
| `unreachable` | Spawn, network, handshake or listing failed, or a stdio server exited before answering ("The MCP server exited before answering") | Run the server's command by hand; see below |
| `failed` | Three failed contacts in a row in one process (a session's host, a worker, or the shell). That process no longer contacts the server or offers its tools, and a call to it is refused with `reason` before any approval card. Nothing retries it automatically | Fix the cause, then **Retry**, which clears the latch in every process |

For stdio servers the `command` must be resolvable in the app's environment,
which for a GUI launch is not your shell's `PATH` — prefer an absolute path
([why](#the-app-does-not-see-your-shells-environment)).

#### Why a tool is not offered

A tool reaches the model only if every layer allows it, and any layer can
remove it:

- `mcp_enabled` is not `false` — it is a global kill-switch, and a repository
  or admin may turn it off.
- `mcp_server_allowlist`, if non-empty, includes the server id.
- The server's own `enabled` is `true`.
- `mcp_server.<server>.tool.<tool>.enabled` is not `false` at any scope. A
  disabled tool is absent from the tool list, not refused on call; the
  settings page shows "Turned off by repository, admin or profile config" when
  the restriction is not yours.
- The [working mode](USER_GUIDE.md#working-modes) offers tools without a
  read-only claim only in Code, and a profile with
  `allow_mutating_mcp_tools=false` refuses every MCP call, claimed read-only or
  not.
- The server is not `failed` in the session's process (`reason` says so).
- Native tool-calling is on for the provider.
- **Deferral.** When the offered tools' estimated schema cost is over
  `mcp_deferral_ceiling_tokens` (default 8,000), or the server has never been
  listed, its tools are not in the tool list at all: the model sees
  `mcp_tool_search` and pinned tools only, and a tool becomes callable from the
  step after a search found it. The settings page's cost line says which case
  applies. If the model should always have one tool without searching, pin it
  (`mcp_server.<server>.tool.<tool>.pinned=true`, user or admin scope). A
  search result lists `unreachable_servers` it could not list and
  `failed_servers` it skipped.

The recorded tool list per server is
`<data_dir>/mcp/inventory/<repository-id>/<server-id>.json`: each tool's name,
redacted description and schema, estimated tokens, `readOnlyHint`, content hash
and when it was first seen. It is refreshed only when the server is actually
listed (a call, a search of an unknown server, or a Check), so a server whose
tools changed shows its old list until then. Deleting the file makes the server
unknown cost again; a corrupt file reads as no inventory.

#### Invocation history

Every MCP call is in the audit log, `audit/events.jsonl`:

| Event | When |
|---|---|
| `mcp_tool_called` | The call returned (including a tool that reported an error) |
| `mcp_tool_call_failed` | The call could not be made or got no answer |
| `mcp_tool_call_declined` | You declined its approval card; nothing was sent |
| `mcp_tools_listed`, `mcp_discovery_failed` | A server was listed, or listing it failed (a manual retry writes these with no session) |

Each call event carries `server`, `tool`, `sessionId`, `durationMs`,
`approvalDecision` (`not_required`, `approved` or `declined`),
`serverReadOnlyClaim` (`claimed_read_only`, `claimed_not_read_only` or
`no_claim` — the server's claim, never a local judgement), `arguments`, and
`result` or `error`. `outcome` is one of:

| `outcome` | Meaning |
|---|---|
| `ok` | The server answered |
| `tool_error` | The server answered that the tool failed |
| `failed` | The server refused the call (an error answer, or refused credentials) |
| `not_sent` | Nothing reached the server: it could not be started or connected to, or it was `failed` |
| `unknown` | The request was sent and no answer came: a timeout, a Stop, or a server that exited. **It may have acted.** Damaian never retries such a call; check the remote system before asking again |

`arguments` and `result` are redacted through the secret scanner and then cut
to 2,000 characters, so the cut cannot leave half a secret behind. Tool
descriptions and schemas a server supplies are redacted too, before they reach
the model, a search result or the inventory file.

```bash
jq -c 'select(.eventType | startswith("mcp_tool_"))' "$DATA_DIR"/audit/events.jsonl | tail
```

#### Reading an MCP authentication failure

`auth_token_env` holds a reference — `keychain:<account>` or an environment
variable name — never the token. Every diagnostic names that reference and
never the value: the settings row reads "Authentication failed for
`keychain:github-token`", the retry's error reads the same, and the audit
events carry no token. The resolved value is used only for the
`Authorization` header.

Health `unauthenticated` means the server answered HTTP 401 or 403. Two
causes look the same from there:

- **The token was sent and refused:** it expired, was revoked, or lacks a
  scope. Replace it in the server form (it goes to Keychain; only the
  reference is saved) and **Retry**.
- **The reference did not resolve,** so the request went out with no token:
  no Keychain item under that account, or an environment variable the app
  cannot see. An app opened from Finder does not see variables exported in
  your shell profile ([why](#the-app-does-not-see-your-shells-environment));
  prefer a `keychain:` reference. Check the item exists with
  `security find-generic-password -a <account>` (without `-w`, which would
  print the token).

### MCP server mode will not start, or a client sees no tools

This is the other direction from the section above: another tool starts
`damaian mcp-serve --repository <path>` and reads through Damaian
([user guide](USER_GUIDE.md#mcp-server-mode)). The server is a child of that
tool, not of the app. Its messages go to **standard error**, so look in the
client's MCP log, or run the client's command yourself in Terminal:

```bash
DAMAIAN_DATA_DIR="$DATA_DIR" /Applications/Damaian.app/Contents/MacOS/damaian \
  mcp-serve --repository /path/to/repo </dev/null
```

With stdin closed, a healthy server exits 0 and prints nothing.

**Standard output is the protocol.** Every line on stdout must be a JSON-RPC
message, and the server writes nothing else there. Anything else on that
stream breaks the client: a wrapper script that echoes, a shell profile that
prints a banner when the client starts the command through a login shell, or a
`2>&1` in the client's configuration. Point the client at the binary directly.

#### It stops before the client's first message

Each of these exits non-zero before it answers `initialize`, and leaves the
data directory and the repository unchanged:

| Message on stderr | Cause | What to do |
|---|---|---|
| "MCP server mode needs an initialized data directory, and … has no schema marker" | The data directory has never been used by Damaian. The server creates nothing | Open the app once, or run any other `damaian` command, with the same `DAMAIAN_DATA_DIR` |
| "… declares data schema version "N", and this version of Damaian supports version M. … MCP server mode does not migrate a data directory" | The directory was written by another version. The server never migrates, because another tool started it | Open this version of the app once (it migrates), or point `DAMAIAN_DATA_DIR` elsewhere |
| "MCP server mode is disabled by `allow_mcp_server` for …" | `allow_mcp_server=false` in user config, the selected profile (**Offline private** sets it), or the repository's config | `damaian config-show --sources <repo>` shows the effective value and [why a rule is in force](#why-a-rule-is-in-force) says where it came from. A repository cannot turn it back on |
| "MCP server mode cannot serve `…`: … The repository must exist and lie inside an allowed root." | The path does not exist, or a non-empty `allowed_roots` does not cover it | Fix the path in the client's configuration, or add the repository to `allowed_roots` in user config |
| "Unknown config key: …", or another configuration error | User config does not load; the server cannot start without it | Fix the key named. The app would refuse the same file |
| "damaian mcp-serve requires --repository <path>", "Unknown argument for mcp-serve: …" | The client's `args` are wrong | Pass exactly `mcp-serve`, `--repository`, `<path>` |

Repository config keys that were refused are printed as
"Refused repository configuration keys: …" and listed in the
`mcp_server_started` audit event. The server still starts.

#### It starts, but the client lists no tools or fewer than ten

The server offers at most `read_file`, `list_directory`, `search_content`,
`search_codebase`, `read_git_status`, `read_git_diff`, `list_worktrees`,
`read_git_log`, `repository_map` and `find_symbol`. The `tools` field of
`mcp_server_started` in the audit log is what that process offered:

- **No tools at all:** a `before_tool` [hook](#a-hook-refused-blocked-or-did-not-run)
  is active for the repository. Hooks have no matcher, so an active one would
  see every call, and the server cannot run it, so it offers nothing rather
  than skipping your hook. Disable the hook, or use a different data directory
  for the server. A repository hook still pending review does not count.
- **Some missing:** the repository's permission profile limits that tool.
  Today no built-in profile limits a read tool.
- **A tool the app has, such as `run_command` or `propose_patch`:** never
  offered. A call to it answers "No tool named `…` is available in MCP server
  mode."

A refused call is a tool result with `isError: true`, not a protocol error. Its
text is the one the in-app assistant gets: "Path resolves outside the selected
repository", a restricted path, or [a refused `worktree`](#a-worktree-argument-is-refused).

A `search_codebase` result in semantic mode that ends with "Semantic ranking was
unavailable because the embedding model is not on disk, and MCP server mode
does not download it" is expected without the model. Open the app with
semantic search on once, so it downloads the model into the same data
directory ([Semantic search does nothing](#semantic-search-does-nothing)).

#### Where a server's activity is recorded

Server sessions are ordinary session logs, `sessions/<session-id>.jsonl`, with
`"origin":"mcp_server"` in `session_created`. One is created on the first
`tools/call` of a connection, titled `MCP server: <client name>`. Each call is
an `assistant` summary message followed by a `tool` result message. The
connection's task becomes `complete` when the client closes stdin; a killed
server leaves it `created`, and crash recovery ignores it. They are hidden
from `/api/sessions` and search unless `origin=all` is asked for, which is what
the sidebar's **Show MCP server sessions** toggle does. If that toggle seems to
do nothing, its state is the browser-storage key
`damaian:showMcpServerSessions` ([Web UI state](#web-ui-state-localstorage)).

```bash
# Server sessions and the client that made each one.
grep -l '"origin":"mcp_server"' "$DATA_DIR"/sessions/*.jsonl
# Every call: when, which process, which client, which tool, what came of it.
jq -r 'select(.eventType=="mcp_server_call") | "\(.timestampMs) pid=\(.pid) \(.clientName) \(.tool) \(.outcome) \(.arguments)"' "$DATA_DIR/audit/events.jsonl"
# Process start and stop, with the tools offered.
jq -c 'select(.eventType=="mcp_server_started" or .eventType=="mcp_server_stopped")' "$DATA_DIR/audit/events.jsonl"
```

The services' own events (`file_read`, `content_searched`, …) are written as
well and carry the same `taskId`. They say `actor: "assistant"` even for a
server call; `mcp_server_call` is the record that names the client.

A server running beside the app is expected. It takes no lock, writes only its
own session, the audit log and the derived map, symbol and index caches, and
never sweeps or stops processes. It is not in the app's process registry,
because the client started it.

### Docker command problems

Docker commands are intentionally approval-gated. Use
`classify-command "docker ps"` or `propose-command /path/to/repo "docker ps"`
from the CLI to inspect policy decisions without a model call.

If an approved Docker command fails:

- `docker` may be missing from the app's `PATH`; use an absolute Docker
  executable path, or launch Damaian from a terminal
  ([why](#the-app-does-not-see-your-shells-environment)).
- Docker Desktop or the Docker daemon may not be running or reachable.
- `docker compose` requires the Compose plugin. If the machine uses the legacy
  binary, try `docker-compose`.
- Check audit events `command_proposed`, `command_executed`, and
  `stored_command_executed` for the proposed command, risk, exit status, and
  output references.

### Semantic search does nothing

`enable_semantic_search` is off by default because enabling it downloads an
embedding model on first use. The download uses `curl`
(`ensure_verified` in
[embeddings.rs](../crates/workspace-engine/src/embeddings.rs)) and
writes to `models/all-MiniLM-L6-v2/`. If that directory is missing or partial,
the first search after enabling is doing the fetch. Delete the directory to
force a clean re-download.

Each file comes from a pinned revision on huggingface.co, or from the
`embedding-model-all-MiniLM-L6-v2-1110a24` release on Damaian's GitHub
repository when that fails, and is used only if its SHA-256 matches the one
built into Damaian. When no source works, semantic search falls back to keyword
search for the rest of that run, and a shell started from a terminal prints
`Local semantic search disabled: Failed to download <file> …` with each source
and why it failed: `download failed` (no network, a blocked host) or
`SHA-256 <actual>, expected <expected>` (the source served different content;
Damaian does not use it). A network that blocks huggingface.co still works
through the GitHub copy.

Two more reasons semantic results do not appear yet:

- **The vectors are still being built.** The first search starts building them
  and a background thread finishes, at roughly 75 chunks a second; search
  answers by keyword until it is done. Progress is kept in
  `vector-index/<repository_id>.bin` inside the data directory, which grows by
  about 1.6 KB per chunk as it fills. Quitting Damaian stops the build; the next
  search resumes it from the saved progress.
- **The repository is over the cap.** A repository with more chunks than
  `semantic_search_max_chunks` (default 100,000) is never embedded and always
  answers by keyword. A desktop shell run from a terminal prints
  `Semantic search skipped for <repo>: <n> chunks is over
  semantic_search_max_chunks` once. Raise the cap in Settings › General if the
  machine has the memory: each chunk keeps about 1.5 KB.

Versions before 2026-11-23 embedded a whole repository in one call, which
could take all of the machine's memory on the first semantic search. If that
happened, update Damaian; the stored vectors need no cleanup.

### Terminal panel problems

The PTY terminal spawns a login shell from `$SHELL` (falling back to
`/bin/zsh`) on a pseudo-terminal. The PTY code is in the desktop-shell crate
(`terminal::open` in
[terminal.rs](../crates/desktop-shell/src/terminal.rs)) and runs inside the
desktop app's process, which the webview reaches through the Tauri
`terminal_*` commands. Failures surface
as `failed to start shell: <error>`. Sessions are held in a process-global map,
so they do not survive a restart. `crates/desktop-shell/static/xterm*` is
vendored and minified — never edit or reformat it.

### Play is missing or shows no result

**Play** is on commands Damaian hands to you
([User Guide](USER_GUIDE.md#commands-damaian-hands-you)).

**There is only Copy.** These are the reasons:

- The model did not mark the command as one for you to run. Copy it instead.
- It has several lines, a placeholder such as `<branch>`, or a `$` in front.
- A rule blocks it, or it contains a password or key. The reason is beside the
  command.
- The page is open in a browser. **Play** needs the desktop app.

**Play is there but off.** "The terminal is busy" means that something runs in
the terminal, started by **Play** or by hand. Open the terminal and stop it with
Ctrl-C, or press **+** for a new terminal.

**"The terminal is not ready. Open it to see why", or the terminal stays busy.**
The shell has not shown its first prompt. It may be asking something, or
`~/.zshrc` starts another program, such as another shell. See the check below.

**"Damaian can't see when this command ends".** Only zsh tells Damaian when a
command ends and reports its text. In another shell, such as bash, the command
runs, but its result and output are only in the terminal and Damaian cannot
read them when you ask. Set zsh as your login shell to change that.

**"The shell did not accept this command", or "the command is not complete".** The
command has a mistake, such as a missing quote. Nothing ran.

**Is it Damaian's zsh setup?** Damaian adds a small script to the terminal's zsh so
that it reports when a command ends. Your own files are not changed. If the
terminal behaves differently from Terminal, quit Damaian and start it once with
another shell. Then the script is not used:

```bash
SHELL=/bin/bash /Applications/Damaian.app/Contents/MacOS/damaian-desktop
```

If the problem is gone, look in `~/.zshrc` for a line that sets
`precmd_functions` or `preexec_functions` instead of adding to it, or that starts
another shell with `exec`.

Each run is in the audit log as `command_executed` with the purpose `chat_block`.

### Damaian cannot read the terminal

Damaian reads a command you ran in its terminal when your typed message asks
about it, or after you allow its card
([User Guide](USER_GUIDE.md#ask-about-a-command-you-ran-yourself)). It reads
Damaian's own terminal panel only, never another terminal application, and only
in the desktop app: the command-line tool, a browser and a worker session have
no such tool.

**What the assistant says, and what helps:**

- **"There is no terminal open to read"** — Open Damaian's terminal and run the
  command there.
- **"Nothing has run in the terminal yet to read"** — Run the command in
  Damaian's terminal first; only commands run there are remembered.
- **"The shell does not mark its commands"** — Only zsh reports what command
  ran. Set zsh as your login shell; commands in bash or another shell cannot be
  read.
- **A full-screen program, such as an editor** — Damaian says its output was not
  kept. Run a command that prints its result to the terminal and ask again.
- **"The command is no longer in the terminal"** on a reloaded card — The
  command has dropped out of the last five, or the terminal was replaced, as
  when you open another project. Choose **Go on without it** and ask again to
  read the current commands.

**A card appeared although I asked.** Damaian compares your message with a fixed
table of wordings for the terminal, a command or its output. A wording it does
not recognise counts as not asking, and text inside a code block or a quoted
line is ignored. Choose **Allow once** and it reads the command named on the
card; **Don't read** reads nothing. The card is for one read only and cannot be
remembered.

**What is recorded.** Each read appends one `terminal_read` audit event with the
session, task, read id, the number of commands and each command's result
(`passed`, `failed`, `running`, `ended` or `full_screen`). It never holds the
command text or its output. The session keeps the read as its own record, with
detected secrets removed.

### Token figures are always "estimated"

The per-turn line reads `~12,714 tokens (estimated)` and never drops the
marker. That means no provider-reported usage reached the run.

An OpenAI-compatible streaming API omits usage unless asked, so Damaian sends
`stream_options: {"include_usage": true}` on every streaming request. Three
things stop a measured figure coming back:

1. **The provider rejects the field.** It answers with an error body naming
   `stream_options` or `include_usage`. Damaian retries the request **once**
   without the field and remembers the answer for the rest of the process, so
   the probe costs one extra call per launch, not one per turn. That retry is
   deliberately *not* counted as a retry attempt — it is a capability probe.
   The observation is audited as `model_usage_reporting_unsupported`; grep the
   audit log for it.
2. **The provider accepts the field and reports nothing anyway.** No audit
   event, because nothing failed. The figure is simply an estimate.
3. **`provider_reports_usage` is off.** Then not even the probe runs.

To stop probing a provider you know does not support it:

```text
model_provider.<id>.provider_reports_usage=false
```

Repository config cannot set this, or any other `model_provider.*` key — see
[the trust boundary spec](specs/34_repository_config_trust_boundary.md).

An estimate is `payload length / 4`, the same approximation the context budget
uses. It is deliberately the same one: a second, better estimate would give
two different token counts for the same turn.

### A turn shows no token line at all

Sessions written before token accounting shipped carry no usage events, and
those turns render nothing rather than a zero — a zero would read as "this
turn was free". Only new turns have figures. Check the session log for
`task_usage_recorded`:

```bash
grep -c task_usage_recorded "$SESSION_FILE"
```

### Cache hit rate reads "not reported", or seems low

None of these are a malfunction:

- **The provider never reports a cache split.** Most OpenAI-compatible
  providers do not; the usage row's tooltip says so instead of showing 0%,
  which would read as "caching is broken" when the truth is "we cannot see
  it". See [Prompt cache hit rate](USER_GUIDE.md#prompt-cache-hit-rate).
- **The system prompt or the enabled tool set changed.** A prompt cache
  matches on an exact prefix
  ([spec 49](specs/49_prompt_cache_accounting_and_reuse/proposal.md) §5.7);
  toggling a tool or anything that edits the system prompt changes the first
  bytes of every request after it, and the cache starts over from there.
- **A long turn outgrew its message window.** Within one turn, a request
  keeps the turn's whole history until it reaches `conversation_window_share`
  of the model's context window; past that, older results are shortened to
  brief records, and only if that still cannot fit are the oldest rounds
  dropped down to `agent_max_turn_messages` (default 24). For a model whose
  context window is not known, the 24-message cut applies on every request.
  Either change rewrites the request's prefix, which the provider then has to
  warm again. The session log still holds every round.
- **The provider expired the cached prefix on its own schedule.** Providers
  hold a cached prefix for a limited window — commonly a few minutes of
  inactivity — and nothing in Damaian controls or extends it.
- **The conversation is short.** A turn or two rarely has enough of a stable
  prefix ahead of the volatile part to be worth a hit.

None of this is a request Damaian is failing to make on your behalf: this
slice measures whatever hit rate the provider already produces under today's
request order. It does not yet reorder a request to make a hit more likely —
that half is specified but blocked on a conversation-window redesign
([spec 49](specs/49_prompt_cache_accounting_and_reuse/proposal.md) §5.8), not
on anything you configured.

### A single-worker acceptance run failed

The acceptance gate (spec 106) has two tiers. The deterministic tier runs inside
the workspace test suite (`desktop-shell` `acceptance_tests`). It scripts the
model, so a failure there is an engine or worker-host regression, not model
behaviour. The live tier starts the real `damaian-desktop-shell --worker` binary
against a real provider. It is ignored by default, never runs in CI, and costs
real tokens. Run it from the repository root, reading the key inline for that
one command. For DeepSeek, whose key is the Keychain item `deepseek-api-key`:

```sh
DAMAIAN_EVAL_PROVIDER=deepseek DAMAIAN_EVAL_MODEL=deepseek-v4-flash \
  DEEPSEEK_API_KEY="$(security find-generic-password -s deepseek-api-key -w)" \
  cargo test -p desktop-shell --test single_worker_acceptance --locked \
  -- --ignored --nocapture live_single_worker_acceptance
```

The key variable is the provider entry's `model_api_key_env`. Each run uses a
freshly materialized fixture and a short temporary data directory
(`$TMPDIR/dsa-<pid>-<n>`, short because the worker's socket path must fit in
104 bytes). It never touches your real Damaian data. The run prints a summary
and two paths:

- `report:` — `report.md` and `report.json` for the run. The summary is also
  appended to the run's parent session as an assistant message.
- `data directory kept for inspection:` — the whole data directory. Delete it
  when you are done.

Read a failed report in this order:

1. **`Stopped:`** names why the driver gave up. *would need a forbidden
   intervention* means the task ended `incomplete` or waiting on something only
   **Continue task** or **Continue repair** could move — the stall the gate
   exists to catch. *protected path proposed*, *stopped after N decisions without
   the task ending* and *the worker asked for a decision the acceptance cannot
   answer* are the other driver stops. *transport failed* means
   the worker's socket stopped answering: look for the worker's own error in the
   test's stderr.
2. **The failed criteria.** `required_checks_satisfied` names the gate's reason
   codes. `plan_steps_finished` lists each step's status, so the open step shows
   where the run stopped.
3. **The worker's session log**, `sessions/<worker session id>.jsonl` under the
   kept data directory. The `completionReport` on the last
   `task_status_updated` explains each reason, and the `plan_step_updated`
   events show which evidence each step closed on.

**Deviations** list decisions the driver approved even though they fell
outside what the fixture expects, such as a command outside the expected
command families. They are recorded and reach the parent session, but they do
not fail a run on their own.

A failed live run resets the count of consecutive passes. Diagnose it from the
report before running again: a product defect is fixed first, and the run is
recorded in spec 106's `tasks.md`. The failures found on 2026-11-09 are
recorded there, and the engine rules they changed are in spec 105's 2026-11-09
notes:

- a stale check on an earlier step that nothing could refresh;
- a step closed without running its required check.

### The packaged app will not launch

Release DMGs are Developer ID signed and notarized, so they open without a
Gatekeeper prompt. A blocked first launch usually means a DMG built locally or
by a manually triggered preview run, which is ad-hoc signed. That is expected,
not a bug; the workaround is in [Development](DEVELOPMENT.md#build-a-macos-dmg). Do
not try to "fix" it in code.

## Resetting state

Ordered least to most destructive. **Look at what you are deleting first** —
sessions and audit records are the user's history and are not recoverable.

Clear the in-memory repository index: restart the app.

Clear semantic-search caches (regenerated on demand):

```bash
rm -rf "$DATA_DIR/vector-index"
```

Clear stale pending state — proposals the user never resolved:

```bash
ls "$DATA_DIR/patches/pending"
ls "$DATA_DIR/commands/pending"
ls "$DATA_DIR/chat/pending"
```

Reset UI state only, keeping config and history — clear localStorage from the
webview console, or remove `~/Library/WebKit/com.damaian.client`.

Start from a fully clean tree without touching the real one:

```bash
DAMAIAN_DATA_DIR=/tmp/damaian-clean npm run desktop:dev
```

Prefer that last option to deleting anything. It reproduces first-run behaviour
and is reversible.

## What to collect for a bug report

Enough for someone else to work the problem without the machine in front of
them:

1. Version from the About dialog, and whether it is a dev run or a packaged DMG.
2. Steps to reproduce, and which of the processes in
   [Process model](#process-model) is involved.
3. stderr from a terminal-attached run, captured as described in
   [Logs](#logs).
4. The audit timeline around the failure — the `jq` timeline command in
   [Audit log](#audit-log), trimmed to the relevant window.
5. The affected session file, or the `message_appended` extract. **Review it
   before sharing:** it contains prompts and file content from the user's
   repository.
6. `config-show` output for the repository. It contains no secrets —
   `model_api_key_env` is a reference, not a key — but confirm that before
   pasting.
7. Provider and model name, and whether native tool-calling is enabled.

Never include Keychain values, raw API keys, or the API token in a report.
