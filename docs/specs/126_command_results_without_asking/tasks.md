# Spec 126 tasks

**Planned:** 2026-12-30
**Started:** 2026-12-30

Implementation plan for [`proposal.md`](proposal.md), which the owner approved on
2026-12-30 with D2 to D5 as proposed.

**Goal:** Damaian goes on by itself after a command that the user started with **Play** and
that passed, and reads a typed or pasted one when asked.

**Approach:** the first part reuses the turn that Damaian starts itself with a line of its
own (`notice` in `sendChatPrompt`). The second lets the shell also report a command's text,
keeps the last commands in the app's memory, and gives the model a tool to read them.

## Global constraints

- One task, one session (AGENTS.md). Agents do not commit or push unasked.
- **Only a click starts a command.** Nothing here types into the terminal.
- **No terminal text reaches the model** unless the user pressed **Play** for it, or asked, or
  allowed it on the card.
- **What was not read is never written to disk,** neither to a log nor to an error message.
- Whatever is stored or sent passes `SecretScanner::redact` first, commands included. Output
  enters the DOM through `textContent`, and is quoted for the model as `render_run` does.
- A continuation has no rights of its own: same mode, approvals and limits as the session.
- The user's shell files and history are never changed.
- Tests that start a real shell are `#[ignore]` with the command to run them.
- **Checks:** those named in each task, plus `scripts/quality-gate.sh fmt node lint typos deny`,
  `cargo clippy -p <crate> --all-targets --locked -- -D warnings` for each crate touched, and
  `npm run specs:check`. Tasks 1 and 4 also run
  `cargo run -p eval-harness -- run --tier deterministic`. The workspace checks stay with CI.

## Order

1 → 2, and 3 → 4 → 5. The two parts do not need each other, but 5 closes both.

- Tasks 1 and 4 edit `chat/`, and 2 and 5 edit `app.js`. #125 is built. None runs
  beside #119.
- Task 3 edits only the terminal's files and can run beside any of these.
- After Task 2 the first part is complete and can be released alone.

## Planning decisions

They continue the numbering of the proposal.

| # | Decision | Why |
|---|---|---|
| D6 | The engine decides whether a run may be continued: it exists in this session, passed, and was not sent yet. It marks it as sent in the same step | Two windows, a reload and a late event can each ask. Only a check under the session's lane makes it once |
| D7 | The continuation is a turn with a `notice`, and not marked as typed (spec 125, D9) | The path exists, leaves the user's half-typed text alone and survives a reload. Today such a turn does not carry a run, so that rule gets this one exception |
| D8 | The page starts it, for its own session, also when another one is shown. After a reload it does so when it learns of the end (`followStoredCommandRuns`) | The page knows whether a decision waits. Without a page there is nobody to see the answer |
| D9 | The shell hands the last commands to the session's process inside the forwarded request, over the private socket | The session's process cannot call the shell. The data stays in memory, and a new way back would be larger. A command run later in the same turn is seen with the next message |
| D10 | The card is an approval of its own kind, for one read. It cannot be remembered | A question must not serve as an approval (AGENTS.md), and "always" would undo requirement 9 |
| D11 | The key is `continue_after_played_command`, default on, for a repository off only | As the switches of specs 124 and 125 |

## Review focus

1. A run that ends while its session already works, or while a decision waits: no turn, and the
   next message carries it (Tasks 1 and 2).
2. The end of a run is reported twice, or by two windows (Task 1).
3. The user sends a message in the moment the run ends (Task 1).
4. A command's text with line ends, quotes, control characters, `ESC`, or many kilobytes, and a
   program that prints a fake mark (Task 3).
5. A pasted command that contains a password (Tasks 3 and 4).

## Progress

| Task | State | Durable result |
|---|---|---|
| 1 · A continuation the engine allows once (req 1–3, 5–7) | Done 2027-01-01 | **Landed (engine):** `chat_commands.rs`: `CONTINUED_AFTER_COMMAND_NOTICE` ("Continued after the command passed") and `CONTINUED_AFTER_COMMAND_PROMPT`, both exported from `lib.rs`; `chat/ask.rs`: `ChatOrchestrator::continue_after_played_command(repo, session_id, run_id, adapter, sink, options) -> Result<Option<ChatTurnResult>>`, and `ask_with_session_inner` takes `carried_command_runs: Option<Vec<ChatCommandRun>>` so the notice turn carries runs (D7); `session.rs`: `take_chat_command_run_continuation(session_id, run_id)` does the D6 step under the session log lock (it also checks `decision_waits`) and `decision_waits(session_id)` says whether the newest task is `WaitingForApproval`; `chat/mod.rs`: `CONTINUE_AFTER_PLAY_SENTENCE` appended to `RUN_COMMAND_PARAGRAPH` with a space by `system_prompt_for_session`'s new `continues_after_played_command` argument (given `config.continue_after_played_command` at all three call sites), and `is_damaian_task_prompt` now also matches the continuation prompt; config: `continue_after_played_command`, default `true`, `Capability` (restrict-only) in `classify_overlay_fields!`, in `apply_overlay_scoped`, `Config::to_policy_text`, `ConfigOverlay::set` and its `to_policy_text`, carried by `split_profile_keys`, rule label "Continue when a command I ran has passed". **Landed (shell):** `/api/ask-stream` reads `continue_run` with `session_id` (whose lane is claimed as for any ask) and runs `run_continue_after_command_request`; nothing to continue is the new SSE event `nothing_to_continue` with `{"sessionId", "message": "Nothing to continue."}` (new `TurnEvent::NothingToContinue`, `stream_continuation_turn` in `turn_events.rs`), not `done` and not `error`; the turn's options are `typed: false` and the notice is the engine's. **Checks:** `cargo nextest run -p workspace-engine --locked` 3863 passed, 40 skipped; `cargo nextest run -p desktop-shell --locked` 665 passed, 48 skipped; `cargo clippy -p workspace-engine -p desktop-shell --all-targets --locked -- -D warnings` clean; `scripts/quality-gate.sh fmt node lint typos deny` ok; `npm run specs:check` passed (124 specs); `cargo run -p eval-harness -- run --tier deterministic` exit 0, no scenario failed. Workspace clippy and nextest are left to CI. **Falsified**, each reverted: writing `chat_command_runs_sent` at the decision fails `a_declined_context_review_after_a_continuation_keeps_the_run_for_the_next_message`; dropping `decision_waits` fails `a_continuation_waits_while_a_decision_waits`. **Deviations:** (1) D6's "marks it as sent in the same step" is two records: the decision writes its own `chat_command_run_continued` (`{"runId"}`) in the locked step, and `chat_command_runs_sent` stays what it was, a request that really went out. A run taken by a continuation whose request never left stays unsent, so the next message carries it (as `a_declined_context_review_keeps_the_chat_command_run` requires), while a second continuation is refused by the `continued` record. (2) Review focus 1: the decision also refuses while `decision_waits` is true, the session's newest task being `WaitingForApproval` — one status for every pause kind (command, patch, plan, check batch, context review, fallback, round budget) and a question under its `pendingQuestion` link; nothing is recorded, so the run stays for the next message. (3) `RUN_COMMAND_PARAGRAPH` keeps today's text byte for byte (spec 123's verbatim test still passes); the added sentence is `CONTINUE_AFTER_PLAY_SENTENCE`, so with the switch off the prompt is unchanged. (4) Files beyond the list: `crates/desktop-shell/src/turn_events.rs`, `docs/CONFIGURATION.md` (a row for the key, because `config_reference::every_overlay_field_is_documented_under_its_key` fails without it), `chat/repair.rs` and `chat/verify.rs` (prompt call sites), `lib.rs` (exports). (5) The shell builds the model adapter before the engine's decision, so with no API key at all the request fails on the key rather than answering "nothing to continue". **For Task 2:** POST `/api/ask-stream` with `repo`, `session_id`, `continue_run=<run id>` and no `prompt`. A started continuation streams the ordinary `done`; its notice is recorded in the session as a `turnNotice` on that task and its stored user message is `CONTINUED_AFTER_COMMAND_PROMPT`, not typed. Nothing to continue — run not passed, already carried or already taken, another session's run, unknown run, the switch off, a host that never called `enable_chat_commands`, or a decision waiting on the session's newest task — streams `event: nothing_to_continue` with `data: {"sessionId": "<id>", "message": "Nothing to continue."}` and no `done` or `error`; count that, and the switch off, as "a continuation did not start" for the **Look at this result** button. A continuation that paused on a context review did start, and its run stays unsent if the user declines. The claimed lane is the form's `session_id`, so a working session gets the ordinary 409 as any ask. The switch for **Settings › Commands** is `continue_after_played_command`. |
| 2 · Going on in the page, and the switch (req 1–7) | Done 2027-01-01 | **Landed:** `app.js`: a passed run starts one continuation in its own session (`maybeContinueAfterRun`, `startCommandContinuation`) only when the effective switch is on and `sessionIdleForContinuation` says no turn, stream, running action, `workingSessionsById` entry, pending decision, sidebar `needs_you` row or worker session holds it; the request is `POST /api/ask-stream` with `repo`, `session_id`, `continue_run` and the run folder's model fields, no `prompt`. The notice line is `CONTINUED_AFTER_COMMAND_NOTICE` (tested equal to the engine's); a shown session gets a notice bubble plus streaming bubble, another session gets a detached bubble via the new `createChatMessage`, and `turn.adoptSession`/`followTurnSession` keep the shown session where it is. `nothing_to_continue` is dispatched in `processSseEvent`; a request that does not start removes both bubbles, writes no error and no toast, and leaves no sidebar failure. A started continuation marks the in-memory run `carried`. The ⋮ menu is gone from command blocks; **Look at this result** is a `.btn-sm` under the output (`lookResult`), shown when the run passed, `carried` is not true, and the page is not continuing it now (`commandRunLookResultShown`). `/api/session`'s `chatCommandRuns` entries gain `carried: bool` = a request sent it or a continuation took it (engine `SessionStore::read_chat_command_runs_continued`; shell `session_api.rs`). Running run ids are kept in `sessionStorage` under `damaian:runningCommandRuns` (`rememberedRunningRuns`, `rememberRunningRun`), written on Play/start/end/load; `trackCommandRunEnd` continues a loaded passed run once only when it was running to this tab or in that set, so an old passed run opened in a session starts nothing. `followStoredCommandRuns`/`readStoredCommandRuns` now poll every waiting session in its own `repo`, not only the shown one. **Settings › Commands:** new **After Play** section with `continue-after-played-command-input`; `refreshContinueAfterPlayedCommand` reads `/api/effective-policy`, `loadConfigFile` and the Commands page refresh it, the change listener saves key `continue_after_played_command` through `/api/config-set`, and a repository/profile/admin lowerer is named in the note. **Docs:** spec 123 requirement 9 and anti-goal, `UI_STYLE_GUIDE.md` command block, `ui-style-guide.html` specimen (no ⋮; result button under output), `USER_GUIDE.md` "What the assistant learns". **Checks:** `cargo nextest run -p desktop-shell --locked` 670 passed, 48 skipped (including the 4 new `command_block_tests` and 11 chat-command route tests, one new for `carried`); `cargo nextest run -p desktop-shell --locked -E 'test(command_block_tests)'` 22 passed; `cargo test -p desktop-shell --locked --lib chat_command_route_tests` 11 passed after a per-file lock resets the process-wide chat-commands flag for plain cargo test (the earlier multi-filter `cargo test` invocation was mistyped: cargo takes one test name, so it could never pass); `cargo nextest run -p workspace-engine --locked -E 'test(chat_command)'` 21 passed; `cargo clippy -p desktop-shell -p workspace-engine --all-targets --locked -- -D warnings` clean; `scripts/quality-gate.sh fmt node lint typos deny` ok; `npm run specs:check` passed (124 specs). Workspace clippy and nextest are left to CI. **Browser check (Playwright, private data dir, inspection server on 4903 and proxy on 4904, both stopped afterwards):** states showed the passed and failed blocks, no ⋮, no notice and button present; continue (nothing to continue) left `carried=false`, no notice, no new message and no sidebar failure; settings showed the Commands switch on and enabled with its note; switch-off saved off, left no line, no new message, showed the result button and did not continue; continuing with half a message typed kept the draft and the focus in `#chat-prompt`, added one notice and the answer; decision waiting left `needs_you`, no line and no new message; another session open kept the shown session unchanged, ran the continuation in the other session and showed its answer on opening it; reload with a remembered running id continued once, marked it carried and emptied the remembered set, while an old passed run in the same session was not continued and kept its result button. Keyboard: the result button is a native `<button>` and the switch a native checkbox inside its label, both in Tab order; the focus check kept the focus in `#chat-prompt`. **A real continuation was only checked with a simulated answer**, because a browser has no terminal; the real desktop app is tried in Task 5. **Deviations:** (1) `carried` is one added field in `/api/session`'s `chatCommandRuns`, not on `ChatCommandRun` itself, so terminal events and other serializations stay unchanged. (2) `loadSession` now calls `rememberCommandRuns` after `refreshWorkerIndex`, so stored runs can carry their own folder (a worker's checkout); `followStoredCommandRuns` takes no session argument and reads each waiting session's own `repo`. (3) The result button is decided from the session's `carried`, not from the switch; the switch only decides whether to attempt a continuation, read fresh per run. (4) A reload retries only runs remembered as running in `sessionStorage`; a passed run first loaded already passed never starts a turn. (5) Worker sessions keep the result button (`sessionIdleForContinuation` refuses them) because the shell continuation route cannot drive the worker's own process; decide this in Task 4 or 5. (6) A continuation that fails before its first event (for example no API key, as Task 1's deviation 5 says) counts as not started: its bubbles are removed, `carried` stays false and the button returns; one that fails after starting keeps its notice and consumes the run. (7) A sessionStorage entry survives a reload, not an app restart; the inspection server always ran with `DAMAIAN_UI_INSPECTION_DATA_DIR` removed. **For Task 4:** `carried` is the field to reuse if the card needs to know whether a run was consumed; the continuation request has no `prompt` and is not typed, so the terminal-read tool must not offer it one. **For Task 5:** try a real Play run and its continuation in the desktop app (the browser check used a simulated answer), check a worker session's Play run and the reload-after-typing cases again there, and keep the result button and the switch in the real command block as the style-guide specimen now shows. |
| 3 · The terminal remembers its last commands (req 8, 10–14) | Done 2026-12-30 | `terminal_integration.zsh` prints the typed command (`$1`) as `OSC 133;T;k=<nonce>;<cut>;<escaped>`, cut to 4,096 bytes before escaping; `MarkReader` adds `ShellMark::CommandText { text, truncated }` and keeps old `133;C` starts; the new `terminal_recent.rs` holds a `RecentLog` per terminal (five finished plus the running one, `OutputTail`, full-screen detection across reads), and `terminal::recent_commands(id)` answers `RecentCommands::Available` or `Unavailable(NoRecentCommands::{NoTerminal, NoCommandYet, UnmarkedShell})`. Cleared on output end and on `terminal::close`; Play runs appear only from their shell marks. **Checks:** `cargo nextest run -p desktop-shell --locked` (625 passed, 46 skipped); `cargo test -p desktop-shell --locked --lib terminal -- --ignored` listed 19 and ran them: 17 passed, including all 7 new real-shell tests; the 2 failures (`terminal_run_in_zsh_uses_the_sessions_folder_and_keeps_half_typed_text`, `terminal_page::tests::a_real_terminal_goes_to_the_new_page_and_none_once_it_is_closed`) were parallel-test interference because `terminal_runs::stop_all` closes every attached session in the shared test process, and both passed when rerun alone (`--exact --ignored`). `scripts/quality-gate.sh fmt node typos deny` and `cargo clippy -p desktop-shell -p desktop-app --all-targets --locked -- -D warnings` passed. Workspace checks and CI were not run. **Deviations:** (1) The text mark is a separate `133;T` mark after the unchanged `133;C`, so an older start mark still counts as a start and existing `tests.rs` matches stay valid; `ShellMark::CommandText` and `RecentCommand` have custom `Debug` output that hides the command and output. (2) Command text is decoded lossily if bytes are not UTF-8; raw bytes are kept for the folder as before. (3) zsh has already applied its own history expansion before preexec, so `$1` for `!!` is the expanded line that actually ran; `$1` is not alias-expanded. (4) `folder` is captured when the command starts (`Option<PathBuf>`), not after it ends, so `cd` reports the folder it ran in. (5) Alternate screen detection covers DECSET 47, 1047 and 1049 (also with other parameters) split across reads; once seen, the command is `full_screen` and its whole output is dropped, including what came before. (6) `RecentCommand` fields: `command`, `command_truncated`, `folder: Option<PathBuf>`, `started_at_ms`, `ended_at_ms: Option<u128>`, `exit_code: Option<i32>`, `output`, `full_screen`; `is_running()` is `ended_at_ms.is_none()`. List is oldest first with the running command last. **Review:** with `set -x` the shell's two functions printed a trace line for every byte, at each prompt about 270; both now switch tracing off for themselves (new ignored test). Run one after another (`--test-threads=1`), all ignored terminal tests pass. **For Task 4:** call `terminal::recent_commands(id)`. The list (command and output included) is held raw in memory, so redact both with `SecretScanner::redact` and quote like `render_run`; Task 3 writes nothing to disk or logs. For Play, the list has only shell marks: a one-line Play run's command text is the typed `cd '<folder>' && <command>` (prefix stays visible), while a command with a semicolon, double pipe or ampersand is preceded by Play's separate `cd '<folder>'` line, which also appears as its own successful entry; the runner adds no second entry. `command_truncated` says the 4 KB cut happened; `full_screen` has empty output; a running entry is last with `ended_at_ms`/`exit_code` `None`. |
| 4 · The tool, the card and the prompt (req 8–16) | Not started | |
| 5 · What the user sees, a trial, documentation and close-out | Not started | |

## Task 1 · A continuation the engine allows once (req 1–3, 5–7)

- [x] `/api/ask-stream` takes `continue_run`, a run's id. The engine checks it (D6) before it
      creates a task, and otherwise answers with a plain "nothing to continue", which is not an
      error for the user.
- [x] The turn carries every run not sent yet, as a typed message does, and its request says in
      Damaian's words that the command passed: say what it means, go on with what waited for
      it, and stop when nothing did.
- [x] It is stored with its line, not as the user's words, and not as typed.
- [x] A failed, stopped, running or unknown run is not continued.
- [x] `continue_after_played_command` with its place in the overlay classification, the profiles
      and the policy view. Off: the engine refuses the continuation too.
- [x] `RUN_COMMAND_PARAGRAPH` says that Damaian goes on after a passed command, and must not
      hand over the same one again. With the switch off it is the text of today.
- [x] Tests with a scripted model: once for two requests, with a message in between, for each
      state of a run, for another session's run, with the switch off, and after a reload.

Files: `chat_commands.rs`, `chat/{ask.rs,mod.rs,prompt.rs}`, `session.rs`, `config.rs`,
`profile.rs`, `effective_policy.rs`; `crates/desktop-shell/src/turn_api.rs`.
Checks: the chat command, settings and session tests of `workspace-engine`; the turn and chat
command tests of `desktop-shell`.

## Task 2 · Going on in the page, and the switch (req 1–7)

- [x] When a run ends as passed, the page starts the continuation for the run's session, when
      that session is idle and no decision waits. Otherwise nothing.
- [x] For a session that is not shown, the turn runs as other sessions' turns do: the sidebar
      shows it working, and opening it shows the turn. The shown session does not move.
- [x] After a reload it starts when the page learns that the run ended while it was away.
- [x] The line "Continued after the command passed". Half-typed text, images and the focus stay.
- [x] The switch in **Settings › Commands**. With it off, or when a continuation did not start,
      **Look at this result** is a button under the output. The ⋮ menu entry then goes.
- [x] Change spec 123's requirement 9 and its anti-goal, the user guide's "What the assistant
      learns", and the command block in `UI_STYLE_GUIDE.md`.
- [x] Look at it in the running page: passed, failed, half a message typed, a decision waiting,
      another session open, a reload during the run, the switch off, keyboard only.

Files: `crates/desktop-shell/static/{app.js,index.html,style.css}`,
`crates/desktop-shell/src/command_block_tests.rs`, `docs/`.
Checks: the `desktop-shell` tests; `npm run lint:web`.

## Task 3 · The terminal remembers its last commands (req 8, 10–14)

- [x] The zsh integration reports the command's text at its start, with the session's secret
      value and escaped byte by byte as the folder is. At most 4 KB; a longer one is cut and
      says so.
- [x] `MarkReader` reads it, also when split across two reads. A mark without the secret value
      stays text. An older mark without a text still counts as a start.
- [x] A bounded list in memory for each terminal: the last five commands with text, folder,
      start, end, exit code and the end of the output, and the one that still runs. It is gone
      when the terminal ends.
- [x] A program that used the full screen is marked as such, without its output.
- [x] `recent_commands(id)` answers with the list, or with the reason why there is none: no
      terminal, no command yet, or a shell that does not mark its commands.
- [x] A run with **Play** is in the list once and keeps working as today.
- [x] Tests with scripted output. Ignored ones with a real zsh: a pasted text of three lines, a
      command over several lines, a leading space, `!!`, Unicode, a password in the command, and
      that the history file is unchanged.

Files: `crates/desktop-shell/src/{terminal_integration.zsh,terminal_marks.rs,terminal.rs,terminal_runs.rs}`.
Checks: the terminal tests of `desktop-shell`, and once the ignored ones.

## Task 4 · The tool, the card and the prompt (req 8–16)

- [ ] The shell adds the list to a forwarded turn or resume request (D9), only for a message that
      was typed. It is in no log, no error and no stored request.
- [ ] `read_terminal` with `count`, one to five. Offered only with a terminal of the app, in a
      turn started by a typed message, and not to a worker. Read-only, so in every mode.
- [ ] The table of words that count as asking, with accepted and refused examples first, as a
      test. Without a match the turn pauses on the card (D10), which names the commands. Declining
      tells the model that the user does not want it read.
- [ ] The answer to the model: command, folder, result, output or its last part, "still running",
      or the reason why nothing can be read. Redacted and quoted like a run.
- [ ] What was read is stored in the session as a record of its own, and one audit event with
      count and results.
- [ ] The prompt says that Damaian can read its terminal when asked, and to say why when it cannot.
      Remove whatever says that it cannot see the terminal.
- [ ] Tests with a scripted model: asked, not asked with allow and with decline, a planted text in
      a file, a planted key in command and output, a run in progress, no terminal, a worker, the
      command line tool. Eval scenarios: `terminal_read_when_asked`, `terminal_planted_request`.

Files: `chat/{tool_definitions.rs,tool_decoding.rs,tool_offer.rs,dispatch.rs,prompt.rs,mod.rs}`, a new
`chat/terminal_read.rs`, `session.rs`, `mode.rs`;
`crates/desktop-shell/src/{turn_api.rs,session_host.rs,session_hosts.rs}`; `crates/eval-harness/`.
Checks: the tool, approval and resume tests of `workspace-engine`; the turn and session host tests
of `desktop-shell`; `eval-harness`.

## Task 5 · What the user sees, a trial, documentation and close-out

- [ ] The line "Read from your terminal: …" with the folder, also after a reload, and the card.
- [ ] Try both parts in the real desktop app with temporary data: a pasted command with one and
      with three lines, one that still runs, an editor, another project's folder, a long run with
      another session open.
- [ ] Ten live messages with a real model, half of them asking for the output in different words,
      two not in English. Record how often it read, asked or missed.
- [ ] `USER_GUIDE.md`, `TROUBLESHOOTING.md`, `CONFIGURATION.md`, `SECURITY.md` (what of the
      terminal can be read), `UI_STYLE_GUIDE.md`.
- [ ] Close-out per AGENTS.md "When a spec becomes Done".

Files: `crates/desktop-shell/static/`, `docs/`, `SECURITY.md`, `CHANGELOG.md`.
Checks: the `desktop-shell` tests; `specs:check -- --strict`; the full gate on CI.
