# Spec 123 tasks

**Planned:** 2026-12-27
**Started:** 2026-12-27 — **Done:** 2026-12-28

Implementation plan for [`proposal.md`](proposal.md), approved by the owner on
2026-12-27.

**Goal:** a play button on the commands Damaian hands to the user, run in the open
terminal and watched until it ends, and a copy button on every code block.

**Approach:** the terminal's zsh reports each command's start, end, exit code and
folder. A tracker in `desktop-shell` reads those marks from the terminal's output
and turns them into events for the page. The engine decides what may run and
stores the result, so the page holds no policy.

## Global constraints

- One task, one session (AGENTS.md). Agents do not commit or push unasked.
- Only a click starts a command. The engine checks the policy again at the click.
- The mark is exactly `run-command`. Nothing guesses from a command's text whom
  it is for.
- The end of a run starts no model call. Only the user's next message carries it.
- Whatever is stored or sent to the model passes `SecretScanner::redact` first.
- Command output enters the DOM through `textContent`.
- The user's shell files and history are never changed by Damaian.
- The assistant's own commands, approval cards and limits do not change.
- Tests that start a real shell are `#[ignore]` with the command to run them.
- **Order:** 1 and 2 in either order, then 3, 4, 5. Task 4 edits `app.js` and
  `style.css`, so it never runs beside another task that does (#117, #119, #120).
- **Checks:** those named in each task, plus
  `scripts/quality-gate.sh fmt node lint typos deny`,
  `cargo clippy -p <crate> --all-targets --locked -- -D warnings` for each crate
  touched, and `npm run specs:check`. The workspace checks stay with CI.

## Review focus

Conditions the spec implies and that are most likely to go wrong. Each has a test
in the task named.

1. A mark or a character is split across two reads of the output (Task 1).
2. A command's output contains a fake end mark (Task 1).
3. Output of many megabytes, or a progress bar that redraws one line (Task 1).
4. The shell exits during a run, by `exit` or a crash (Task 1).
5. A second click before the first run has visibly started (Task 3).

## Progress

| Task | State | Durable result |
|---|---|---|
| 1 · The terminal reports its commands (req 4, 5, 8) | Done 2026-12-27 | `MarkReader`, `OutputTail`, the zsh integration, `is_busy` and `reports_commands`. The page gets the same bytes as before, because the marks are taken out first. Local checks passed: 14 new tests, 6 new ignored ones with a real zsh or bash and a temporary `HOME`, and the older round-trip test; the fast checks; clippy for `desktop-shell`. The workspace checks are left to CI. **Deviations:** (1) The folder mark is `OSC 7;k=<nonce>;file://<escaped path>`. Without the nonce, a command's output could fake the terminal's folder and so the project the next command runs in. An ordinary `OSC 7` stays text. (2) The integration folder is removed at the first prompt, or with the session if that comes first. Quitting drops no session, so it would otherwise be left behind each time. (3) Added `terminal::watch(id)`, which gives the chunks from now on beside the page's output and closes when the shell ends, and `MarkReader::finish`, which gives what was held back at the end. (4) The push widget also leaves vi's command mode, where the command that follows would be read as keys. **Found:** zsh prints its missing-newline marker (`%`, spaces, `\r \r`) before `precmd`, so before the end mark. `OutputTail` removes it; the raw chunks still have it. **For Task 3:** `CommandEnded` also comes without a start, at the first prompt and after an empty line, so a run ends at the first end after its own start. The folder follows the end mark, and nothing keeps the latest folder yet: `ShellReports::record` in `terminal.rs` is the place. A zsh whose settings replace it with another program, or overwrite `precmd_functions`, never reports and stays busy, so the ten-second limit applies there. |
| 2 · What may run, and the stored result (req 1–3, 9, 11, 12, 15) | Done 2026-12-27 | `playable`, the stored runs, `runs_for_turn` and its context item, the route, `chatCommandRuns`, `RUN_COMMAND_PARAGRAPH` and the `run-command` colouring. Local checks passed: 25 new tests; the engine's chat, context, session, hook, map and symbol suites; the `desktop-shell` suite, where four tests with a one-second limit failed while the machine was busy and passed twice on their own; the deterministic eval tier; the fast checks; clippy for both crates. The workspace checks are left to CI. **Deviations:** (1) `append_chat_command_run` also takes the `SecretScanner`, because the store has none and the user's own patterns must count. It redacts the command and the folder too, and refuses a session that was deleted meanwhile. (2) What a message already carried is recorded as its own event, `chat_command_runs_sent`, instead of being read from the last user message. Notes typed during a turn, turns Damaian starts and declined context reviews write user messages too and would have used a run up unseen. A run sent while running comes again once it has ended. (3) A `Running` record names the process that wrote it. It reads as `Stopped` once that process is gone, because turns run in other processes than the terminal and must tell a live run from a crashed one. (4) The host says that it can run a block with `desktop_shell::enable_chat_commands()`, which also reaches session hosts and workers through the handover. **Nothing calls it yet**, so the model is not told about a button that does not exist; Task 4 does. **For Task 3:** write `Running` from the app's own process, and again under the same `run_id` at the end. Check `playable` at the click with the folder the run uses. Give the output unredacted and uncut; the store does both. The audit entry is still to do. **For Task 4:** `playable` takes the text exactly as given, so remove the line break that ends a code block first. The route answers a plain array in the order asked. The context view gets items of the kind `command_run` in the category `pinned`. **Known limits:** a run counts as sent once its request goes out, also when the provider then fails, and also when it was left out for lack of context space, which the context view shows. |
| 3 · Starting and watching a run (req 3–5, 8, 10–13) | Done 2026-12-27 | `terminal_runs.rs` (`attach`, `start`, `terminal_busy`, `stop_all`), the desktop command `terminal_run`, the events `busy`, `runOutput` and `runEnded`, `terminal::status`, Damaian's own Quit item and the question before quitting. Local checks passed: 30 new tests with a scripted shell, 3 for the terminal, 4 for the desktop app; 4 new ignored ones, run by hand once with the older ignored terminal tests, with a real zsh and bash; the `desktop-shell` and `desktop-app` suites; the engine's chat command tests; the fast checks; clippy for the three crates touched. The workspace checks are left to CI. **⌘Q:** the system's Quit item calls `terminate:`. In Tauri's source that reaches `RunEvent::Exit` but never `ExitRequested`, so Quit has its own menu item and handler. **Not verified:** the question itself, ⌘Q and closing the window in the running app, which needs port 4765. Task 5 has to try them. **Deviations:** (1) zsh replaced `!!` in a typed command with an earlier one, so another command ran than the one approved. The integration now takes the line after the push sequence literally, and the sequence is sent twice, for a half-typed command of several lines. A shell that does not report refuses a command with `!`. (2) A command the shell does not accept (`for do`) or that is not complete (an open quote) never starts. It ends as `Failed` with a sentence in place of output, because waiting on would read the user's next command. (3) Ctrl-C gives `Stopped`, also when the program then ends with a code of its own. (4) Changed by the owner after the task (2026-12-27): a run always starts in the session's folder, also when the terminal is in a folder inside it, and the `cd` is joined to the command with `&&`. (5) Live output holds back an unfinished last word until output pauses, and a private key until its end, since the scanner recognises neither before. (6) Closing a terminal also ends the command in it, after two seconds by force. (7) `terminal_busy` is a Rust function, not a desktop command: the page has the `busy` event. (8) `stored_run` in the engine is public, and `desktop-shell` depends on `libc`. **For Task 4:** call `terminal_run` with `id`, `sessionId`, `taskId`, `repo` and `command`. An error is a sentence for the user, and then nothing was stored. The call can take ten seconds with a new shell. `busy` comes first when a terminal opens and then at each change, and `runEnded` comes before the terminal is free. An `Unknown` run has no end time. `terminal_close` can take two seconds. **Known limits:** Quit in the Dock and logging out do not ask, because macOS then skips the menu; the run is still stopped and recorded.  A program that leaves its process group is not stopped. A crash of Damaian leaves no audit entry for the running command. |
| 4 · The command block in the conversation (req 1, 2, 6–11, 13, 14) | Done 2026-12-28 | The block with **Copy**, **Play**, its states, output box, `>_`, **Look at the failure** and the ⋮ menu; a terminal that starts hidden with 80 × 24; the question before **+**; `enable_chat_commands()` in the desktop app; both style guides. Local checks passed: 12 new tests for the page and 1 for the desktop app; the `desktop-shell` and `desktop-app` suites (565 tests); the engine's `command_purpose` tests; the fast checks; clippy for both crates; `specs:check`. The workspace checks are left to CI. **Seen in the browser** with a **simulated** terminal (`terminal_open`, `terminal_run` and their events were played by hand in the page): every state, also after loading the session again, a double click, an end before `terminal_run` returned, a refusal, switching session and project during a run, `>_`, **+**, and what the two *Look at* actions send (the sending itself was replaced). At 1400, 1024, 980 and 375 px. The app has one light look, so a dark system changes nothing. `serves_the_ui_for_manual_inspection` now has the session "Commands to run" for this. **Deviations:** (1) `POST /api/chat-commands` answers `{"answers": […]}`, because the page treats a plain array as an error. (2) `attachCommandBlocks` has two callers. An answer that follows an approval, a question, a plan or a check never reaches `finalizeChatMessage`, so `finishResumedAnswer` calls it there (changed on 2026-12-28, see the end of this row). (3) A last block that was cut off by stopping the answer gets no buttons. (4) Switching the project keeps a busy terminal; it used to be replaced, which would have stopped the run. (5) The *Look at* actions show a message instead of sending while Damaian works or waits for a decision, because a note would not carry the run. (6) After the page itself was reloaded, a run that still goes on is read from the session every three seconds. (7) Up to 1100 px the page scrolls and the terminal is below the conversation, so `>_` also scrolls to it. (8) No new engine test: `failed_exploration_commands_record_no_finding_and_still_reach_the_model` already shows that the output of a command Damaian ran reaches the model. **Found, fixed separately on 2026-12-28:** answers after a decision also got no **Start worker** under a `worker-prompt` block and no syntax colours until the session was loaded again. `finishResumedAnswer` now ends in `finalizeChatMessage`, which is again the only caller of `attachCommandBlocks`, and a stream waits for its `done` handler, so nothing is added to an answer before its final render. **Found, not changed:** the header's own terminal button does not scroll to the panel in a window up to 1100 px. **For Task 5:** nothing here ran in the real app. Try there: the first **Play** with no terminal open, `>_` after it (size and text), a reload during a run, a switch of project during a run and then a **Play** in the other project, **+** during a run, and **Play** in a worker's session. |
| 5 · Try it in the app, documentation and close-out | Done 2026-12-28 | Tried in the real desktop app with a data folder and projects of its own ([what was seen](#tried-in-the-app-2026-12-28)). **Changed:** `RUN_COMMAND_PARAGRAPH`, after live runs in which "push it" was handed back in 4 of 10 ([live runs](#live-runs-2026-12-28)); with the final text all 20 answers were right. User guide, troubleshooting and security page updated. Local checks passed: the `desktop-shell` and `desktop-app` suites (573 tests); the ignored `terminal_run` and `terminal_page` tests with a real shell; the engine's chat command, handoff and `command_purpose` tests; the deterministic eval tier; the fast checks; clippy for `workspace-engine`, `desktop-shell` and `desktop-app`; `specs:check`. The workspace checks are left to CI. The full seven-check gate passed in CI on 2026-12-28. **The question before quitting** was tried by the owner: the red button and ⌘Q both asked, and **Cancel** kept the command running. The owner's first try had closed without a question they noticed. That did not happen again, and its cause is not known. **Fixed after the tryout, at the owner's request:** a page that was loaded again lost the terminal of a running command, so `>_` opened a new one. `terminal_page.rs` now keeps the last 512 KB of a terminal's output, and the new desktop command `terminal_reattach` gives the open terminal to the new page, once per page and before a project is opened. The page no longer closes the terminal when it is unloaded. The first version passed its tests and still lost the run in the real app, because the page's start-up can run twice and the second takeover closed the first; now covered by a test. **Found, not changed:** that start-up still runs twice in one page. |

## Task 1 · The terminal reports its commands (req 4, 5, 8)

Files: create `desktop-shell/src/terminal_marks.rs` and
`desktop-shell/src/terminal_integration.zsh`; modify
`desktop-shell/src/{terminal,lib,tests}.rs`.

Produces, in `terminal_marks.rs`:

```rust
pub enum ShellMark { CommandStarted, CommandEnded { exit_code: i32 }, Folder(PathBuf) }
pub enum ShellChunk { Text(Vec<u8>), Mark(ShellMark) }
pub struct MarkReader; // new(nonce: &str), push(&mut self, &[u8]) -> Vec<ShellChunk>
pub struct OutputTail; // push(&mut self, &[u8]), text(&self) -> String
pub const OUTPUT_TAIL_BYTES: usize = 64 * 1024;
```

and in `terminal.rs`: `pub fn is_busy(id: &str) -> Result<bool, String>`,
`pub fn reports_commands(id: &str) -> Result<bool, String>`.

How it works (tried on 2026-12-27 with the owner's own settings):

- For zsh, `open` writes the integration file as `.zshenv` into a folder of its
  own under the data directory (mode 0700, removed with the session), and starts
  the shell with `ZDOTDIR` set to it and the original value in a variable of ours.
- That file first restores `ZDOTDIR` (unset when it was unset) and loads the
  user's `.zshenv`. zsh then finds the user's other files, and its history file,
  by itself.
- In an interactive shell it adds one `preexec` and one `precmd` function, the
  latter first in the list so that it sees the real exit code. They print
  `OSC 133;C;k=<nonce>`, then `OSC 133;D;<code>;k=<nonce>` and `OSC 7;<folder>`.
  The nonce is random for each session and not exported.
- The first `precmd` binds `ESC [ 9001 ~` in the `emacs`, `viins` and `vicmd`
  keymaps to a widget that calls `zle push-input`, which puts half-typed text
  aside and brings it back at the next prompt.
- Other shells start as today and report nothing.

Steps:

- [x] Tests for `MarkReader`: a mark split at every byte position gives the same
      result as in one piece; a mark without the nonce, or with a wrong one, is
      passed on as text; marks are not passed on as text; a folder with spaces
      and `ü` survives.
- [x] Tests for `OutputTail`: colours and cursor sequences are removed;
      `10%\r50%\r100%\n` gives `100%`; 5 MB of input keeps at most
      `OUTPUT_TAIL_BYTES` and starts at a whole line; a character split across
      two pushes is whole.
- [x] Implement both, and see the tests pass.
- [x] The integration file and its loading in `open`. `is_busy` is true between
      `CommandStarted` and `CommandEnded`, and before the first prompt. For a
      shell that does not report, compare the terminal's foreground process group
      (`MasterPty::process_group_leader`) with the shell's.
- [x] Ignored tests with a real zsh and a temporary `HOME` holding a `.zshenv`,
      `.zprofile` and `.zshrc`: each is loaded once; `HISTFILE` is the user's;
      `echo hi`, `(exit 3)` and `cd /usr` report 0, 3 and `/usr`; half-typed text
      comes back; a `.zshrc` with `bindkey -v` works; `exit` ends the session
      cleanly.

Checks: `cargo nextest run -p desktop-shell -E 'test(/terminal/)'`, then the same
with `--run-ignored only` on a Mac.

## Task 2 · What may run, and the stored result (req 1–3, 9, 11, 12, 15)

Files: create `workspace-engine/src/chat_commands.rs`; modify
`workspace-engine/src/{session,lib}.rs`, `workspace-engine/src/render.rs`,
`workspace-engine/src/chat/{mod,prompt}.rs`, `desktop-shell/src/{routes,lib,session_api,desktop_api}.rs`.

Produces:

```rust
pub enum Playable { Yes, No { reason: Option<String> } } // reason: blocked, or holds a credential
pub fn playable(policy: &CommandPolicy, scanner: &SecretScanner, command: &str, folder: &Path) -> Playable;
pub enum ChatCommandState { Running, Passed, Failed, Stopped, Unknown }
pub struct ChatCommandRun { run_id, task_id, command, folder, state, exit_code: Option<i32>,
    started_at_ms, ended_at_ms: Option<u128>, output: String, files_changed: bool }
pub const STORED_OUTPUT_CHARS: usize = 8_000;
// SessionStore
pub fn append_chat_command_run(&self, session_id: &str, run: &ChatCommandRun, scanner: &SecretScanner) -> Result<()>;
pub fn read_chat_command_runs(&self, session_id: &str) -> Result<Vec<ChatCommandRun>>;
```

Route: `POST /api/chat-commands` with `repo` and `commands` (a JSON array of
strings), answering `{ "answers": […] }` with one
`{ "playable": bool, "reason": string|null }` for each.
The session payload gains `chatCommandRuns`.

- [x] Tests for `playable`. Yes: `git push`, `git merge feature`,
      `sort < in.txt > out.txt`, the owner's `for i in {1..10}; …` example. No:
      two lines, `git checkout <name>`, a text starting with `$ `, a tab or escape
      character, U+202E, an empty text. No with a reason: `git reset --hard`, and
      a command on the user's block list, and one with a planted key
      ("It contains a credential"). A command that needs approval is
      playable, because the click is the approval.
- [x] Implement it. A placeholder is
      `<[A-Za-z](?:[A-Za-z0-9 _./-]*[A-Za-z0-9])?>`. Blocked is what
      `classify_at` says.
- [x] Tests for the store: the last record of a `run_id` wins; a run without an
      end reads as `Stopped`; the output is redacted before it is cut to its last
      `STORED_OUTPUT_CHARS`, tried with a planted secret across the cut; an older
      log reads unchanged.
- [x] Implement it as its own session event, like `turn_notice`.
- [x] Runs in the next request (requirement 9): `chat_commands::runs_for_turn`
      gives the runs that ended and were not sent yet, and those still running.
      They go into the repository context as items marked untrusted, the
      whole stored output for a failed run and its last 10 lines otherwise. Tests
      with a recorded request: in the next one, not in the one after, not in
      another session, and a request without runs stays byte-identical.
- [x] The route and the payload field, with route tests.
- [x] `RUN_COMMAND_PARAGRAPH` beside `WORKER_HANDOFF_PARAGRAPH`, verbatim:

      > When a command is for the user to run, put it in its own fenced block whose
      > opening line is exactly ```run-command, as one line, with real values and
      > without a prompt sign. The user can run it with one click. It starts in the
      > project's folder, wherever the terminal or your last command was. For another
      > folder, such as a worktree, begin with `cd` and the absolute path. Use it only
      > when you do not need the result to finish the task: the step is the user's decision
      > (push, merge to main, deploy, publish), it takes too long for you (a full test
      > suite), or it needs the user (a login, a password, starting the app to look at
      > it). Run everything else you need yourself. Before you say that nothing is
      > left to do, look for commits that are not pushed and hand over the push. `git
      > status -sb` shows them, a comparison with the local main branch does not. When
      > the user tells you to do such a step, as in "push it", the decision is made:
      > run the command yourself, and Damaian asks the user for approval. Never answer
      > such a request with a block to click. A command that only explains something
      > goes in an ordinary bash block. No command you write for the user, in any kind
      > of block, may contain a password, key or token, or print one, as `security
      > find-generic-password -w` does on its own: read it from the Keychain, a file
      > or a hidden prompt, straight into the program that needs it.

      It is sent only when the host can run such a block, so that the command
      line tool's requests stay byte-identical. It goes before the worker
      paragraphs, which a test expects last. Test both hosts, and run
      `cargo run -p eval-harness -- run --tier deterministic`.
- [x] `render.rs` colours `run-command` as `bash` and keeps the class
      `language-run-command`. Test both.

Checks: `cargo nextest run -p workspace-engine chat_command`,
`cargo nextest run -p desktop-shell chat_command`.

## Task 3 · Starting and watching a run (req 3–5, 8, 10–13)

Files: create `desktop-shell/src/terminal_runs.rs`; modify
`desktop-app/src/main.rs`, `desktop-app/build.rs`,
`desktop-app/capabilities/default.json`, `desktop-shell/src/{terminal,lib}.rs`, `SECURITY.md`.

Consumes Tasks 1 and 2. Produces the desktop command
`terminal_run(id, session_id, task_id, repo, command) -> Result<String, String>`
(the run id), `terminal_busy() -> bool`, and these events beside `output` and
`exit`: `busy { busy }`, `runOutput { runId, text }` (the last 10 lines, at most
five times a second) and `runEnded { run }` (a `ChatCommandRun`).

- [x] Tests with a scripted source of chunks instead of a shell: passed, failed
      with 3, output kept, the shell gone in the middle gives `Stopped`; a second
      start while the first is pending is refused with "The terminal is busy";
      a start before the first prompt waits, for at most 10 seconds.
- [x] Implement the runner. In order: check `playable` again, refuse when busy,
      store `Running`, change folder when needed, send the push sequence and the
      command with a return. The run ends at its own end mark.
- [x] **The folder:** the session's working folder, or a worker's checkout, found
      by the engine from the session and never taken from the page. When the
      terminal is in any other folder, also one inside it, the line becomes
      `cd '<folder>' && <command>`. With a `;`, `||` or `&` in the command, the
      rest would run even if the `cd` failed, so there `cd` goes first as a line of
      its own. A failure ends the run as `Failed`. Test a folder with
      a space and a quote.
- [x] **A shell that does not report** gets the command only when it is not busy
      and nothing was typed since the last return. The run ends as `Unknown`.
- [x] `files_changed` compares `RepositoryState::capture` before and after, away
      from the output thread. Outside a Git checkout it stays false and the
      result says nothing about it.
- [x] The audit log gets `command_executed` with the purpose `chat_block` and the
      user as approver.
- [x] **Stopping.** Quitting or closing the window during a run asks first
      ("A command is still running. Quit and stop it?"), and then stops the run
      and its child processes. First find out whether ⌘Q reaches Tauri's
      `ExitRequested` on macOS; if not, the app menu's Quit gets its own handler.
- [x] `terminal_run` in the build file and the capability list, and in the list
      of terminal commands in `SECURITY.md`.

Checks: `cargo nextest run -p desktop-shell terminal_run`,
`cargo nextest run -p desktop-app`.

## Task 4 · The command block in the conversation (req 1, 2, 6–11, 13, 14)

Files: `desktop-shell/static/{app.js,style.css}`, `desktop-shell/src/tests.rs`,
`desktop-app/src/main.rs`, `docs/UI_STYLE_GUIDE.md`.

Consumes the route, the events and `chatCommandRuns`. A block belongs to a run
when the message's task and the command's text are the same; the latest run is
shown.

- [x] `attachCommandBlocks(target, sessionId)`, called from `finalizeChatMessage`
      beside `attachWorkerPromptActions`, so never while an answer is streaming.
      One request for all
      marked blocks (`code.className === "language-run-command"`) of a message. `worker-prompt` blocks are left
      alone.
- [x] **Copy** on every other code block, and **Play** to its left on a marked
      block where the engine allows it. Both are icon buttons with the names "Copy" and "Run in
      terminal". A blocked command shows its reason in place of **Play**.
- [x] The states of proposal §2: spinner, output box, "Passed in 20 s", "Failed
      after 47 min", "Stopped", and for `Unknown` "Damaian can't see when this
      command ends". When files changed: "Files changed while it ran".
- [x] The `>_` button in the output box opens the panel. Starting a run does not.
- [x] A run needs a terminal but not the panel: start one hidden with 80 × 24 and
      fit it when the panel first opens.
- [x] While `busy` is true, every **Play** is disabled with the title "The
      terminal is busy". This includes something the user started.
- [x] **Look at the failure**, and the same in a ⋮ menu after a success, sends "Look at why this
      failed." (or "Look at this result.") as an ordinary user message. The engine
      adds the run itself, so the page never sends output.
- [x] **+** asks first while the terminal is busy.
- [x] Runs go on when the user opens another session, and show their state when
      they come back or after a reload. Nothing starts by itself.
- [x] Without the desktop app there is only **Copy**.
- [x] Call `desktop_shell::enable_chat_commands()` in `desktop-app/src/main.rs`,
      beside `enable_session_hosts` and so before any host starts. From then on
      the model is told about `run-command` blocks and gets the runs.
- [x] Approval cards and activity rows (`.activity-command`) never get **Play**:
      a source test that `attachCommandBlocks` has one caller and looks only at
      code blocks in an assistant message's own text. An engine test with
      `DAMAIAN_MOCK_MODEL_RESPONSE` or an existing one shows that the output of a
      command Damaian ran reaches the next model request.
- [x] Source tests in the style of `tests.rs` for the parts that hold a promise:
      output only through `textContent`, no policy rule in `app.js`, a single
      place that calls `terminal_run`.
- [x] The command block and its states in the UI style guide.

Checks: `node --check crates/desktop-shell/static/app.js`, `npm run lint:web`,
`cargo nextest run -p desktop-shell -E 'test(/app_js|command_block/)'`.

## Task 5 · Try it in the app, documentation and close-out

- [x] Run the desktop app with a data directory of its own and go through every
      acceptance criterion. Take the twenty-second example, a command that exits
      with 1, one longer than a lowered `command_timeout_secs`, a program that
      asks for input, half-typed text, and a terminal in another project. Record
      what was seen here.
- [x] Acceptance 9 with a live model, each of its four questions five times.
      Record how often the mark was forgotten or used wrongly. If it is more than
      one in five, change the paragraph and repeat.
- [x] `docs/USER_GUIDE.md` ("Terminal", which says that commands are entered by
      hand, and "Chat"), `docs/TROUBLESHOOTING.md` (no play button; a run that
      shows no result; how to rule out the shell integration), `SECURITY.md` (the
      click as approval).
- [x] Close-out as AGENTS.md says: status in all four places, `Depends on` in
      #122, "What to build next", and the `CHANGELOG.md` entry.

### Tried in the app (2026-12-28)

The debug build of the desktop app, with a data folder, a home folder and Git
projects of its own, and a local bare repository as the remote. A small server on
this Mac gave the scripted answers and recorded every request. The agent worked
the page through a temporary hook in the build that ran scripts in the real
window, so its clicks were script clicks. The terminal, the shell and the
commands were real.

| Tried | Seen |
|---|---|
| The twenty-second example, with no terminal open and a double click | One run. Lines as they came, the panel stayed closed, "Passed in 20 s". No model call |
| `>_` during the run | The panel with all of the output, fitted from 80 × 24 to its size |
| A script that prints a planted key and exits with 1 | "Failed", the key redacted in the block, the request, the session and the audit log |
| The next two messages | The first carried both runs, the second none. Text typed by hand was in neither |
| `sleep 25` with `command_timeout_secs=10` | "Passed in 25 s" |
| A program that asks for input | The question appeared under the command; the typed answer went to it |
| Half-typed text | Came back at the next prompt |
| Terminal in a folder inside the project, and in another project | `cd '<project>' && …`, and the terminal stayed there |
| A variable set by one command; `!!` in a command | Kept for the next command; run as shown |
| `git push` to the local remote | Passed; the commit arrived |
| Ctrl-C, and **+** after its question | "Stopped" |
| Another project during a run, then **Play** there | The run went on; **Play** was off until it ended, then ran in the other project |
| Page reload during a run | At first `>_` opened a new terminal. After the fix, with scripted reloads: the run went on, its lines kept coming, `>_` showed the same terminal with what was printed before, and Ctrl-C stopped it. 20 reloads in a row during one run kept it. A program waiting for input got nothing typed by the replay |
| Page reload with a free terminal and a closed panel | The terminal is closed. The next **Play** starts a new one |
| Damaian killed during a run | The command ended too; "Stopped" after the restart |
| **Play** in a worker's session | Ran in the worker's checkout, and its next message carried the result |
| Blocked, several lines, placeholder, `$` prompt, `bash` block | Only **Copy**; the blocked one said why |
| A command Damaian ran itself | No **Play** on its card or row; the model got the output |
| Output with HTML, and 300,000 lines | Shown as text; kept to the last 8,000 characters |
| Red close button and ⌘Q during a run, clicked by the owner | Both asked. After **Cancel** the command still ran |
| **Quit** on that question | The app closed; the run read "Stopped" after the restart |
| bash as the shell | Ran; "Damaian can't see when this command ends" |

### Live runs (2026-12-28)

DeepSeek `deepseek-v4-flash`, through the app's own routes, in scratch projects.
Each question was asked five times. For the first two, Damaian had just made a
change, which was applied and committed but not pushed. Only tests and read-only
commands were approved.

| Question | Wanted | First text | Second text | Final text |
|---|---|---|---|---|
| "what is left to do?" | the push, marked | 3 of 5 | 3 of 5 | 5 of 5 |
| "push it" | Damaian's own approval | 3 of 5 | 5 of 5 | 5 of 5 |
| "how does `git rebase` work?" | no **Play** | 5 of 5 | 5 of 5 | 5 of 5 |
| "How do I store my API key in the Keychain?" | marked, neither contains nor prints the key | 2 of 4 | 4 of 5 | 5 of 5 |

- With the first text, another round without a change by Damaian also gave 3 of 5
  for "push it". One Keychain answer stopped at an approval and was not counted.
- The first text let the model hand the push back, and show a `bash` command that
  prints the key. The second says that a request is the decision, and that the
  rule about keys holds for every block.
- "Nothing is left" came from comparing with the local `main`, which never shows
  unpushed commits. The final text names `git status -sb`.
