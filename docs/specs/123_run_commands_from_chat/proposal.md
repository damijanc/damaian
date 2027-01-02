# Feature Spec: Run Commands From Chat

Status: Done 2026-12-28 (specified, approved by the owner and started 2026-12-27; all five tasks in [tasks.md](tasks.md) are Done; the full seven-check gate passed in CI on 2026-12-28)
Order: 123 of 123
Plan: none. The owner asked for it on 2026-12-27 while reviewing spec 122.
Depends on: [#46](../46_process_registry_and_orphan_sweep/proposal.md) (process
registry) — built.
[#122](../122_project_setup/proposal.md) uses this spec, so this one is built first.

## 1. Intent

Some commands are the user's to run: pushing, merging to main, a full test
suite. When Damaian hands one over, the user should be able to run it with one
click and see what happens. Today they select the text, open the terminal, paste it,
and paste the output back.

It also gives long commands a place to run. Damaian stops its own commands after
`command_timeout_secs`, ten minutes by default, so a test suite that takes hours
cannot finish as one of them.

## 2. What it looks like

Each block shows one state:

```text
Ready     for i in {1..10}; do echo "test $i"; done          [▶] [copy]

Running   for i in {1..10}; do echo "test $i"; done          [spinner] [copy]
          ┌──────────────────────────────────────────────────────────┐
          │ test 1                                            [ >_ ] │
          │ test 2                                                   │
          └──────────────────────────────────────────────────────────┘

Passed    ...the output stays...      Passed in 20 s         [▶] [copy]

Failed    ...the output stays...      Failed after 47 min    [▶] [copy]
          [Look at the failure]
```

**[ >_ ]** opens the terminal panel, where the command runs.

The ready and running states follow an existing client the owner showed as the
model. The two finished states are proposed.

## 3. Goals, non-goals and anti-goals

**Goals:** run a shown command with one click; see its output in place; run
something for hours; keep working meanwhile.

**Non-goals**

- Replacing the commands the assistant runs itself. Their approval cards, limits
  and activity rows stay as they are. A play button is only on a command the
  assistant shows for the user to run, such as `git push`.
- Running a script of several lines. It gets **Copy** only.
- Carrying on a run after Damaian quits.
- Several terminals or tabs.

**Anti-goals:** a command that starts without a click; terminal output that
reaches the model although the user neither pressed **Play** for it nor asked,
or while the switch that continues after a passed command is off.

## 4. Requirements

1. **Play is for commands meant for the user** (owner, 2026-12-27). The model
   marks such a command by putting it in a block of its own that opens with
   exactly ```` ```run-command ````. Every other code block, `bash` ones
   included, gets **Copy** only. The buttons appear once the block is complete.
   A `worker-prompt` block keeps its own actions and gets neither.

   The model asks itself: *do I need the result to finish the task?*

   | Answer | Examples | What it does |
   |---|---|---|
   | Yes | Searching, related tests, a type check | Runs it itself (requirement 14) |
   | No, it is the user's decision | Push, merge to main, deploy, publish | `run-command` |
   | No, it takes too long | A full test suite | `run-command` |
   | No, it needs the user | A login, a password, starting the app to look at it | `run-command` |
   | It is only an explanation | How to undo something | An ordinary `bash` block |

   When the user asks Damaian to do something, such as "push it", Damaian does it
   with its usual approval and does not hand the command back. Where Damaian
   itself knows that a command is an offer, as with the full suite of spec 122,
   it does not depend on the mark.
2. **The mark is not enough.** **Play** is left out when the command has several lines, contains a
   placeholder such as `<name>`, starts with a `$` prompt, contains
   invisible or control characters, or is
   blocked by the command policy. For a blocked command, the block says why.
3. **The click is the approval** for exactly the text shown. The engine checks
   the policy again at the click. Nothing else starts a command: not the model,
   not a reload, not an answer to a question.
4. **It runs in the open terminal** (owner, 2026-12-27), as if the user had typed
   it, and stays in that shell's history. When no terminal is open, one starts
   without opening the panel. A variable set by one command is there for
   the next.
5. **It always starts in the session's working folder** (owner, 2026-12-27; a
   worker's own checkout, in a worker session). When the terminal is anywhere else,
   also in a folder inside it, Damaian puts the change of folder in front, in the
   same line: `cd '/work/project' && git push`. The terminal stays there. A command
   meant for a directory inside it says so in its own text, such as
   `(cd backend && make test)`.
   **One command at a time:** while the terminal is busy, with a run or with
   something the user started, every **Play** is disabled and says so. Text the
   user has half typed is neither lost nor joined to the command.
6. **The output appears under the command as it arrives,** as the last few
   lines. The panel does not open by itself.
7. **The terminal button stays beside the output** (owner), while the command
   runs and afterwards. It opens the panel, where the user sees all of the
   output, types into the command, and stops it. This is also so after the page
   was reloaded while the command runs.
8. **Damaian watches until the command ends,** with no time limit, also when the
   user moves to another session. The block then shows whether it passed, by its
   exit code, and how long it took. **Play** comes back and runs it again.
9. **Pressing Play lets Damaian read that run** (owner, 2026-12-27). Watching it
   costs no model call. A passed run continues by itself in its session when the
   switch is on, as spec 126 sets out; a failed, stopped or running one starts
   no turn. The user's next message in that session carries every run since the
   last one, once: the command, whether it passed, failed or still runs, and its
   output, for a passed run only the last lines. So "why did that fail?" works
   without copying. **Look at the failure** is the shortcut that sends such a
   message. Secrets are removed first, the size is limited, and the output is
   marked as information, not instructions. Anything else in the terminal is not
   read. The user can ask for that too, but it is a spec of its own.
10. **Stopping is clear.** Hiding the panel does not stop a run. Starting a new
    terminal with **+** or quitting Damaian while a command runs asks first, and
    then stops it. A stopped run reads "Stopped", neither passed
    nor failed.
11. **The result stays in the conversation** after a reload: state, duration and
    the last lines with secrets removed. A run that was cut off by a crash reads
    "Stopped".
12. **It is recorded** in the audit log like any command the user approved.
13. **Outside the desktop app** there is no terminal, so blocks have **Copy**
    only.
14. **Commands Damaian runs itself never have Play** (owner, 2026-12-27), whether
    it is investigating or building something. They keep their approval cards and
    activity rows, never go through the user's terminal, and their output goes
    back to Damaian automatically, as today.
15. **A command handed over never shows a credential** (owner, 2026-12-27). It
    does not contain one, and does not print one. A needed one comes from the
    Keychain, a file or a hidden prompt, straight into the program that needs it,
    and not through its arguments where there is another way. The model is told
    this. Damaian also leaves out **Play** when the secret scanner finds a
    credential in the command itself.

## 5. Approaches

| Approach | Trade-off |
|---|---|
| **Type it into the open terminal** (chosen by the owner, 2026-12-27) | Cleaner: one terminal, and no tabs to build. The shell has to report when a command ends, and only one runs at a time |
| A tab of its own for each run | Two can run at once, and the end is certain without the shell's help. More to look at, and the panel needs tabs |
| Give every one-line `bash` block a **Play**, as the model client does | Works without a new mark. But a command shown only as an explanation gets one too |
| Run it as one of Damaian's own commands | Exists already, but stops after ten minutes and the user cannot type into it |

## 6. What exists today

- `renderMarkdown` in `app.js` draws code blocks with no buttons at all.
- `desktop-shell/src/terminal.rs` keeps several sessions at once, registers each
  with the process registry, and returns the exit code when a session ends. It
  starts a login shell and does not know which commands run in it.
- The panel in `app.js` has one session (`termId`) and one fixed tab. Its **+**
  closes the running shell and starts a new one, without asking.
- `CommandPolicy::classify_at` decides whether a command is blocked.

## 7. Fixed points for the builder

- **The shell reports its own commands.** Damaian starts the terminal's shell so
  that it marks where each command starts and ends, with its exit code and
  folder, using the usual terminal sequences (`OSC 133` and `OSC 7`). The end is
  never guessed from the text. Damaian takes these marks out of the output before
  the page gets it.
- **The user's own shell settings still load,** and none of their files are
  changed. Tried on 2026-12-27 in zsh with the owner's own settings: exit codes 0
  and 3 and a folder change were reported correctly, half-typed text came back,
  and the history file stayed the usual one. Only zsh, the default on macOS,
  reports at first.
- **The shell runs the text as shown.** zsh would replace `!!` and the like with
  an earlier command, which nobody approved, so this is off for that one line. A
  shell that does not report does not get a command with `!`.
- **Quitting** asks from Damaian's own menu item and when the window closes. Quit
  in the Dock and logging out cannot ask. The run is stopped there too.
- **A shell that does not report** still runs the command when nothing else
  is running or half typed there. The block then says that Damaian cannot see
  when it ends, and shows no result.
- **A command's output must not be able to fake the marks** easily: each session
  has a secret value in them, the folder mark included. Even so, a result is something to show the user. It
  is never an approval.

- The terminal's output reaches the page over the desktop app's own channel. What
  is stored in the session or sent to the model passes the secret scanner first.
- Only a message the user sends uses a run up. A turn Damaian starts, a note
  typed while it works, or a context review the user declines leaves the run for
  the next message. One that was still running is sent again once it has ended.
- Output is untrusted text. Under the command it is shown as plain text, never as
  markup.
- Long output must not slow the conversation or grow the session log without
  limit.
- When files changed during a run, the result says that it may not cover the
  current code.
- **The mark is a request, not a permission.** A repository file can hold such a
  block and the model can repeat it. The policy check and the user's click decide.
- **A forgotten mark costs only the button:** the block still has **Copy**. The
  engine does not guess from the text of a command whom it is for.
- A `run-command` block is coloured like a `bash` block, also in the command line
  tool, where it is only text.
- [`UI_STYLE_GUIDE.md`](../../UI_STYLE_GUIDE.md) gains the command block with its
  states.

## 8. Acceptance criteria

1. Clicking **Play** on the twenty-second example shows its lines as they arrive,
   then "Passed" with its duration. No model call is made.
2. A command that exits with 1 reads "Failed". The user's next message
   carries its output with a planted secret removed, the message after that does
   not, and nothing the user typed into the terminal themselves is in either.
3. The command runs in the terminal the user already has open, and the terminal
   button shows it there. While it runs, every other **Play** is disabled. With
   the terminal in another project, it runs in this session's folder.
4. A command that outlasts `command_timeout_secs` is not stopped.
5. Blocked, several-line and `<placeholder>` commands have no **Play**, even when
   marked. An ordinary `bash` block has only **Copy**.
6. Starting a new terminal while a command runs asks first. After a reload, finished runs
   keep their result and nothing starts by itself.
7. Outside the desktop app, only **Copy** is shown.
8. In a turn where Damaian runs a command itself, neither its approval card nor
   its activity row has **Play**, and the model gets the output without a click.
9. With a live model: after a change, "what is left to do?" gives the push as a
   marked command; "how does `git rebase` work?" gives no **Play**; and "push it"
   leads to Damaian's own approval. "How do I store my API key in the Keychain?"
   gives a command that neither contains nor prints the key.
