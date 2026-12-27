# Spec 123 tasks

**Planned:** 2026-12-27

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
- No model call except when the user asks for one.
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
| 1 · The terminal reports its commands (req 4, 5, 8) | Not started | |
| 2 · What may run, and the stored result (req 1–3, 9, 11, 12) | Not started | |
| 3 · Starting and watching a run (req 3–5, 8, 10–13) | Not started | |
| 4 · The command block in the conversation (req 1, 2, 6–11, 13, 14) | Not started | |
| 5 · Try it in the app, documentation and close-out | Not started | |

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

- [ ] Tests for `MarkReader`: a mark split at every byte position gives the same
      result as in one piece; a mark without the nonce, or with a wrong one, is
      passed on as text; marks are not passed on as text; a folder with spaces
      and `ü` survives.
- [ ] Tests for `OutputTail`: colours and cursor sequences are removed;
      `10%\r50%\r100%\n` gives `100%`; 5 MB of input keeps at most
      `OUTPUT_TAIL_BYTES` and starts at a whole line; a character split across
      two pushes is whole.
- [ ] Implement both, and see the tests pass.
- [ ] The integration file and its loading in `open`. `is_busy` is true between
      `CommandStarted` and `CommandEnded`, and before the first prompt. For a
      shell that does not report, compare the terminal's foreground process group
      (`MasterPty::process_group_leader`) with the shell's.
- [ ] Ignored tests with a real zsh and a temporary `HOME` holding a `.zshenv`,
      `.zprofile` and `.zshrc`: each is loaded once; `HISTFILE` is the user's;
      `echo hi`, `(exit 3)` and `cd /usr` report 0, 3 and `/usr`; half-typed text
      comes back; a `.zshrc` with `bindkey -v` works; `exit` ends the session
      cleanly.

Checks: `cargo nextest run -p desktop-shell -E 'test(/terminal/)'`, then the same
with `--run-ignored only` on a Mac.

## Task 2 · What may run, and the stored result (req 1–3, 9, 11, 12)

Files: create `workspace-engine/src/chat_commands.rs`; modify
`workspace-engine/src/{session,lib}.rs`, `workspace-engine/src/render.rs`,
`workspace-engine/src/chat/{mod,prompt}.rs`, `desktop-shell/src/{routes,lib,session_api,desktop_api}.rs`.

Produces:

```rust
pub enum Playable { Yes, No { reason: Option<String> } } // reason only for a blocked command
pub fn playable(policy: &CommandPolicy, command: &str, folder: &Path) -> Playable;
pub enum ChatCommandState { Running, Passed, Failed, Stopped, Unknown }
pub struct ChatCommandRun { run_id, task_id, command, folder, state, exit_code: Option<i32>,
    started_at_ms, ended_at_ms: Option<u128>, output: String, files_changed: bool }
pub const STORED_OUTPUT_CHARS: usize = 8_000;
// SessionStore
pub fn append_chat_command_run(&self, session_id: &str, run: &ChatCommandRun) -> Result<()>;
pub fn read_chat_command_runs(&self, session_id: &str) -> Result<Vec<ChatCommandRun>>;
```

Route: `POST /api/chat-commands` with `repo` and `commands` (a JSON array of
strings), answering one `{ "playable": bool, "reason": string|null }` for each.
The session payload gains `chatCommandRuns`.

- [ ] Tests for `playable`. Yes: `git push`, `git merge feature`,
      `sort < in.txt > out.txt`, the owner's `for i in {1..10}; …` example. No:
      two lines, `git checkout <name>`, a text starting with `$ `, a tab or escape
      character, U+202E, an empty text. No with a reason: `git reset --hard`, and
      a command on the user's block list. A command that needs approval is
      playable, because the click is the approval.
- [ ] Implement it. A placeholder is
      `<[A-Za-z](?:[A-Za-z0-9 _./-]*[A-Za-z0-9])?>`. Blocked is what
      `classify_at` says.
- [ ] Tests for the store: the last record of a `run_id` wins; a run without an
      end reads as `Stopped`; the output is redacted before it is cut to its last
      `STORED_OUTPUT_CHARS`, tried with a planted secret across the cut; an older
      log reads unchanged; no model history contains a run.
- [ ] Implement it as its own session event, like `turn_notice`.
- [ ] The route and the payload field, with route tests.
- [ ] `RUN_COMMAND_PARAGRAPH` beside `WORKER_HANDOFF_PARAGRAPH`, verbatim:

      > When a command is for the user to run, put it in its own fenced block whose
      > opening line is exactly ```run-command, as one line, with real values and
      > without a prompt sign. The user can run it with one click. Use it only when
      > you do not need the result to finish the task: the step is the user's
      > decision (push, merge to main, deploy, publish), it takes too long for you
      > (a full test suite), or it needs the user (a login, a password, starting
      > the app to look at it). Run everything else you need yourself. When the
      > user asks you to do something, do it; do not hand the command back. A
      > command that only explains something goes in an ordinary bash block.

      It is sent only when the host can run such a block, so that the command
      line tool's requests stay byte-identical. It goes before the worker
      paragraphs, which a test expects last. Test both hosts, and run
      `cargo run -p eval-harness -- run --tier deterministic`.
- [ ] `render.rs` colours `run-command` as `bash` and keeps the class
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

- [ ] Tests with a scripted source of chunks instead of a shell: passed, failed
      with 3, output kept, the shell gone in the middle gives `Stopped`; a second
      start while the first is pending is refused with "The terminal is busy";
      a start before the first prompt waits, for at most 10 seconds.
- [ ] Implement the runner. In order: check `playable` again, refuse when busy,
      store `Running`, change folder when needed, send the push sequence and the
      command with a return. The run ends at its own end mark.
- [ ] **The folder:** the session's working folder, or a worker's checkout, found
      by the engine from the session and never taken from the page. When the
      terminal's folder is not inside it, `cd '<folder>'` goes first as a command
      of its own, and a failure there ends the run as `Failed`. Test a folder with
      a space and a quote.
- [ ] **A shell that does not report** gets the command only when it is not busy
      and nothing was typed since the last return. The run ends as `Unknown`.
- [ ] `files_changed` compares `RepositoryState::capture` before and after, away
      from the output thread. Outside a Git checkout it stays false and the
      result says nothing about it.
- [ ] The audit log gets `command_executed` with the purpose `chat_block` and the
      user as approver.
- [ ] **Stopping.** Quitting or closing the window during a run asks first
      ("A command is still running. Quit and stop it?"), and then stops the run
      and its child processes. First find out whether ⌘Q reaches Tauri's
      `ExitRequested` on macOS; if not, the app menu's Quit gets its own handler.
- [ ] `terminal_run` in the build file and the capability list, and in the list
      of terminal commands in `SECURITY.md`.

Checks: `cargo nextest run -p desktop-shell terminal_run`,
`cargo nextest run -p desktop-app`.

## Task 4 · The command block in the conversation (req 1, 2, 6–11, 13, 14)

Files: `desktop-shell/static/{app.js,style.css}`, `desktop-shell/src/tests.rs`,
`docs/UI_STYLE_GUIDE.md`.

Consumes the route, the events and `chatCommandRuns`. A block belongs to a run
when the message's task and the command's text are the same; the latest run is
shown.

- [ ] `attachCommandBlocks(target, sessionId)`, called from `finalizeChatMessage`
      beside `attachWorkerPromptActions`, so never while an answer is streaming.
      One request for all
      marked blocks (`code.className === "language-run-command"`) of a message. `worker-prompt` blocks are left
      alone.
- [ ] **Copy** on every other code block, and **Play** to its left on a marked
      block where the engine allows it. Both are icon buttons with the names "Copy" and "Run in
      terminal". A blocked command shows its reason in place of **Play**.
- [ ] The states of proposal §2: spinner, output box, "Passed in 20 s", "Failed
      after 47 min", "Stopped", and for `Unknown` "Damaian can't see when this
      command ends". When files changed: "Files changed while it ran".
- [ ] The `>_` button in the output box opens the panel. Starting a run does not.
- [ ] A run needs a terminal but not the panel: start one hidden with 80 × 24 and
      fit it when the panel first opens.
- [ ] While `busy` is true, every **Play** is disabled with the title "The
      terminal is busy". This includes something the user started.
- [ ] **Look at the failure**, and the same in a ⋮ menu after a success, sends
      the command, exit code and stored output as an ordinary user message.
- [ ] **+** asks first while the terminal is busy.
- [ ] Runs go on when the user opens another session, and show their state when
      they come back or after a reload. Nothing starts by itself.
- [ ] Without the desktop app there is only **Copy**.
- [ ] Approval cards and activity rows (`.activity-command`) never get **Play**:
      a source test that `attachCommandBlocks` has one caller and looks only at
      code blocks in an assistant message's own text. An engine test with
      `DAMAIAN_MOCK_MODEL_RESPONSE` or an existing one shows that the output of a
      command Damaian ran reaches the next model request.
- [ ] Source tests in the style of `tests.rs` for the parts that hold a promise:
      output only through `textContent`, no policy rule in `app.js`, a single
      place that calls `terminal_run`.
- [ ] The command block and its states in the UI style guide.

Checks: `node --check crates/desktop-shell/static/app.js`, `npm run lint:web`,
`cargo nextest run -p desktop-shell -E 'test(/app_js|command_block/)'`.

## Task 5 · Try it in the app, documentation and close-out

- [ ] Run the desktop app with a data directory of its own and go through every
      acceptance criterion. Take the twenty-second example, a command that exits
      with 1, one longer than a lowered `command_timeout_secs`, a program that
      asks for input, half-typed text, and a terminal in another project. Record
      what was seen here.
- [ ] Acceptance 9 with a live model, each of its three questions five times.
      Record how often the mark was forgotten or used wrongly. If it is more than
      one in five, change the paragraph and repeat.
- [ ] `docs/USER_GUIDE.md` ("Terminal", which says that commands are entered by
      hand, and "Chat"), `docs/TROUBLESHOOTING.md` (no play button; a run that
      shows no result; how to rule out the shell integration), `SECURITY.md` (the
      click as approval).
- [ ] Close-out as AGENTS.md says: status in all four places, `Depends on` in
      #122, "What to build next", and the `CHANGELOG.md` entry.
