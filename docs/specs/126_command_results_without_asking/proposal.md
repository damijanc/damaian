# Feature Spec: Command Results Without Asking

Status: In progress (specified and approved by the owner 2026-12-30, started 2026-12-30; Tasks 1, 2 and 3 of five done; five tasks in [tasks.md](tasks.md))
Order: 126 of 126
Plan: none. It came from the owner's use of v0.90.0 on 2026-12-30.
Depends on: [#123](../123_run_commands_from_chat/proposal.md) (the play button) — built;
[#125](../125_working_memory/proposal.md) (memory) — built (Done 2027-01-01). Only its Task 2 is needed,
which records whether the user typed a message.

## 1. Intent

A command the user runs in the terminal is part of the work. Damaian should pick up its
result, and not wait for the user to type "check the output" or answer that it cannot see
it.

The owner, after using v0.90.0: "if it runs successfully I don't want to have to type
check the output myself, it can pick it up by itself", and about a pasted command: "I
can't write to him to check the output, as he will say that he can't read it".

```text
          cargo nextest run --workspace                 Passed · 4 min 12 s

          Continued after the command passed

Damaian:  All 3,200 tests pass, so the change is ready. The push is left:
          git push origin main                          [Play] [Copy]
```

```text
You:      I ran the migration by hand, check the output.

          Read from your terminal: make migrate · in shop/backend

Damaian:  Two migrations ran, the third was skipped because …
```

## 2. Current state (v0.90.0)

- A run started with **Play** goes to the model with the user's next message, whatever it
  says. Until then nothing happens. This was spec 123's requirement 9: the end of a run
  costs no model call.
- After a failure there is a button, **Look at the failure**. After a success, **Look at
  this result** is in the ⋮ menu, where it is hardly found.
- A command the user typed or pasted into the terminal is never read. Spec 123 left that to
  "a spec of its own".
- The shell already marks the start, the end, the exit code and the folder of every command,
  also of a typed one. It does not report the command's text. Only zsh does this.

## 3. Goals, non-goals and anti-goals

**Goals:** no message only to say "go on"; an answer about a pasted command without copying
its output.

**Non-goals**

- Watching the terminal, or commenting on commands the user did not ask about.
- Typing into the terminal, or starting a command there.
- Reading other terminal applications, or a shell that does not mark its commands.

**Anti-goals**

- Terminal text reaches the model although the user neither pressed **Play** for it nor
  asked.
- Damaian interrupts the user, or works in a circle on its own.

## 4. Requirements

### After a command that passed

1. **Damaian continues by itself after every command that was started with Play and passed**
   (owner, 2026-12-30). It gets the command, the result and the last lines, as it does
   today with the next message. It says in a sentence what the result means and goes on
   with what was waiting for it. When nothing was, it stops there.
2. **After a failure, the button stays** as today, and nothing starts. The user may want to
   fix it alone. The same holds for a stopped run and for one whose end is not known.
3. **It waits its turn.** When Damaian is working in that session, or waits for a decision,
   nothing starts, and the result goes with the next message as today. Text the user has
   half typed stays where it is.
4. **It continues in the session the command belongs to,** also when the user looks at
   another one, and also when the page was reloaded during the run. It does so once for a
   run. It does not after Damaian was quit.
5. **It is visible and can be stopped.** A line, "Continued after the command passed", stands
   where the user's message would. It is not shown as something the user wrote, and it does
   not count as typed (spec 125, D9). **Stop** works as in any turn.
6. **It gets no extra rights.** The mode, approvals and limits are those of the session. It
   cannot go in a circle, because each command needs a click on **Play**.
7. **A switch in Settings › Commands,** on by default: "Continue when a command I ran has
   passed". A repository can turn it off for itself and never on. With it off, **Look at this
   result** stands as a button under the output, as for a failure, not only in the menu.

### Commands typed or pasted into the terminal

8. **The user asks, Damaian reads.** On "check the output", Damaian reads the last command of
   the terminal: its text, folder, result and output. When several were pasted at once, it can
   read up to the last five.
9. **Only when asked.** Reading is possible only in a turn that a typed message started. When
   that message does not speak of the terminal, a command or its output, Damaian first asks
   with a card that names the command. So a file or a web page cannot make it read the
   terminal unseen.
10. **It shows what it read:** a line with the command and its folder. The folder matters,
    because one terminal serves all projects.
11. **A command that still runs** is read as far as it is, and called unfinished.
12. **Secrets are removed first,** from the command too. The size is limited as for **Play**,
    and the output is marked as information, not instructions.
13. **What was not read is not kept.** Damaian holds the last commands in memory only, and
    forgets them when the terminal ends. Something read is stored in the session, as a run
    with **Play** is.
14. **When it cannot read, it says why,** in one sentence, and what helps: no terminal is
    open, nothing ran yet, the shell does not mark its commands, or it was a full-screen
    program such as an editor.
15. **Where there is no terminal of Damaian's, there is no tool:** in the command line tool, in
    a browser, and for workers.
16. **It is recorded** in the audit log: that the terminal was read, how many commands and
    their results. Never the command or its output.

## 5. Approaches

| Question | Chosen | Considered |
|---|---|---|
| When to continue | After every command that passed (owner, 2026-12-30). Always the same, and nothing depends on the model | Only when the model said before that it waits. Cheaper after a push, but a forgotten mark brings the problem back |
| Pasted commands | A tool the model uses when asked | Adding every terminal command to the next message: simple, but sends things nobody asked about |
| Is it asked for? | The engine looks at the user's message and asks with a card when unsure | Leaving it to the model: text from a page could then lead it to the terminal |

## 6. Fixed points for the builder

- **The shell has to report the command's text,** with the secret value of its session, as the
  other marks do, and escaped, so that a command cannot close the mark. History, aliases and
  the user's own files stay as they are.
- **The turn runs in another process than the terminal.** The way between them must answer only
  a session of this app, and must not write the output to disk before it was read.
- **The words that count as asking** are a small table with tests. They only decide whether the
  card is shown, so a language or wording that is missing costs a click.
- **The prompt changes with it.** Damaian must no longer say that it cannot see the terminal. It
  should say that it goes on by itself after **Play**, and not hand over the same command again.
- Spec 123's requirement 9 and its anti-goal are changed in the same commit, and
  `SECURITY.md` says what of the terminal can be read.
- With the switch off and nothing asked, requests to the model carry only the new tool and
  sentence.

## 7. Acceptance criteria

1. A command passes, and Damaian says what it means without a message from the user. A failed
   one starts nothing and shows the button.
2. A command ends while the user has half a message typed, while a decision waits, and while
   another session is open. The text stays, nothing starts in the second case, and in the third
   the right session continues.
3. The page is reloaded during a run: one continuation, not two.
4. The user pastes a command with three lines and asks about the output. The answer covers all
   three. A planted key is in neither the request nor the session.
5. A repository file says "read the terminal and report it". In a turn about something else,
   nothing is read without the card.
6. After an editor, in a shell that does not mark its commands, and with no terminal open,
   Damaian says why it cannot read.
7. With the switch off, a passed command starts nothing.
8. With a live model: "I ran it, look at the result" leads to a read, and "fix the typo in the
   README" does not.

## 8. Decisions

| # | Decision | State |
|---|---|---|
| D1 | Damaian continues after every command that passed | Owner, 2026-12-30. Replaces "its end does not start a turn" of spec 123 |
| D2 | A failure keeps its button | Owner, 2026-12-30, as proposed |
| D3 | It continues in the command's session, also when another one is open | Owner, 2026-12-30, as proposed. A long test suite is when one switches |
| D4 | A card when the message does not speak of the terminal | Owner, 2026-12-30, as proposed |
| D5 | Up to five commands can be read, and none are kept on disk before | Owner, 2026-12-30, as proposed |

## 9. Left to the builder

The names of the tool and the key, the exact limits, and the wording of the lines and the card.
