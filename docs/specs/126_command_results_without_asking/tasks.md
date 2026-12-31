# Spec 126 tasks

**Planned:** 2026-12-30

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

- Tasks 1 and 4 edit `chat/`, and 2 and 5 edit `app.js`. They wait for #125's Task 2, and none
  runs beside #125's Tasks 3, 4 and 6 or beside #119.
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
| 1 · A continuation the engine allows once (req 1–3, 5–7) | Not started | |
| 2 · Going on in the page, and the switch (req 1–7) | Not started | |
| 3 · The terminal remembers its last commands (req 8, 10–14) | Not started | |
| 4 · The tool, the card and the prompt (req 8–16) | Not started | |
| 5 · What the user sees, a trial, documentation and close-out | Not started | |

## Task 1 · A continuation the engine allows once (req 1–3, 5–7)

- [ ] `/api/ask-stream` takes `continue_run`, a run's id. The engine checks it (D6) before it
      creates a task, and otherwise answers with a plain "nothing to continue", which is not an
      error for the user.
- [ ] The turn carries every run not sent yet, as a typed message does, and its request says in
      Damaian's words that the command passed: say what it means, go on with what waited for
      it, and stop when nothing did.
- [ ] It is stored with its line, not as the user's words, and not as typed.
- [ ] A failed, stopped, running or unknown run is not continued.
- [ ] `continue_after_played_command` with its place in the overlay classification, the profiles
      and the policy view. Off: the engine refuses the continuation too.
- [ ] `RUN_COMMAND_PARAGRAPH` says that Damaian goes on after a passed command, and must not
      hand over the same one again. With the switch off it is the text of today.
- [ ] Tests with a scripted model: once for two requests, with a message in between, for each
      state of a run, for another session's run, with the switch off, and after a reload.

Files: `chat_commands.rs`, `chat/{ask.rs,mod.rs,prompt.rs}`, `session.rs`, `config.rs`,
`profile.rs`, `effective_policy.rs`; `crates/desktop-shell/src/turn_api.rs`.
Checks: the chat command, settings and session tests of `workspace-engine`; the turn and chat
command tests of `desktop-shell`.

## Task 2 · Going on in the page, and the switch (req 1–7)

- [ ] When a run ends as passed, the page starts the continuation for the run's session, when
      that session is idle and no decision waits. Otherwise nothing.
- [ ] For a session that is not shown, the turn runs as other sessions' turns do: the sidebar
      shows it working, and opening it shows the turn. The shown session does not move.
- [ ] After a reload it starts when the page learns that the run ended while it was away.
- [ ] The line "Continued after the command passed". Half-typed text, images and the focus stay.
- [ ] The switch in **Settings › Commands**. With it off, or when a continuation did not start,
      **Look at this result** is a button under the output. The ⋮ menu entry then goes.
- [ ] Change spec 123's requirement 9 and its anti-goal, the user guide's "What the assistant
      learns", and the command block in `UI_STYLE_GUIDE.md`.
- [ ] Look at it in the running page: passed, failed, half a message typed, a decision waiting,
      another session open, a reload during the run, the switch off, keyboard only.

Files: `crates/desktop-shell/static/{app.js,index.html,style.css}`,
`crates/desktop-shell/src/command_block_tests.rs`, `docs/`.
Checks: the `desktop-shell` tests; `npm run lint:web`.

## Task 3 · The terminal remembers its last commands (req 8, 10–14)

- [ ] The zsh integration reports the command's text at its start, with the session's secret
      value and escaped byte by byte as the folder is. At most 4 KB; a longer one is cut and
      says so.
- [ ] `MarkReader` reads it, also when split across two reads. A mark without the secret value
      stays text. An older mark without a text still counts as a start.
- [ ] A bounded list in memory for each terminal: the last five commands with text, folder,
      start, end, exit code and the end of the output, and the one that still runs. It is gone
      when the terminal ends.
- [ ] A program that used the full screen is marked as such, without its output.
- [ ] `recent_commands(id)` answers with the list, or with the reason why there is none: no
      terminal, no command yet, or a shell that does not mark its commands.
- [ ] A run with **Play** is in the list once and keeps working as today.
- [ ] Tests with scripted output. Ignored ones with a real zsh: a pasted text of three lines, a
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
