# Feature Spec: Auto Mode

Status: Not started (specified and approved 2026-12-30; on 2026-12-31 its file changes moved to #128; seven tasks in [tasks.md](tasks.md))
Order: 127 of 127
Plan: none. The owner proposed it on 2026-12-30 while using v0.90.0.
Depends on: [#16](../16_session_checkpoints_and_rewind.md) (rewind) and
[#111](../111_command_rules_under_user_authority/proposal.md) (command rules) — built;
[#125](../125_working_memory/proposal.md) (memory) — built (Done 2027-01-01). Only its Task 2 is needed,
which records whether the user typed a message.
[#128](../128_review_at_the_end/proposal.md) (review at the end of the task) — built.

## 1. Intent

Damaian should be able to work through a task without stopping at every change and command.
The owner: "We can have Damaian checking the commands for security and harm in another model
call, this way we can have auto mode", and it should cover file changes too. Since 2026-12-31 the
file changes are #128, and are the default in Code. What is left for Auto is commands and plans.

There is a safety reason as well. Damaian asks about everything it cannot prove to be
harmless, so most cards are for harmless commands. Who approves twenty of them stops reading.
Fewer cards make each one count.

```text
[Auto ▾]   Rename the field and update the tests

Damaian:   Changed 6 files                                    [Review]  [Undo]
           Ran  cargo fmt --all && cargo nextest run -p shop
                Checked: formats and tests this project
           All 84 tests pass.

           git push origin rename-field                       [Play] [Copy]
```

## 2. Current state (v0.90.0)

- **File changes** wait in the review panel until **Apply**; #128 changes that, before this spec is
  built. Every turn has a checkpoint, and **Rewind** takes back what Damaian changed,
  including files changed by an approved command. Effects outside the files cannot be undone.
- **Commands** are judged by fixed rules. Read-only ones run, a few destructive ones are blocked,
  and the rest asks. The user's own rules decide first. No model is involved: `SECURITY.md`
  says that "the classification, not the model, decides whether you are asked".
- **Two settings are on by default:** "Ask before changing files"
  (`require_approval_for_file_edits`) and "Ask before test, build and lint commands"
  (`require_approval_for_risky_commands`). The first has no effect yet; #128 gives it one.
- **Plans, checks, page reads, MCP tools and pull requests** each have a card.
- **Working modes** are Ask, Plan, Code and Review. A new session starts in Code.

## 3. Goals, non-goals and anti-goals

**Goals:** a task runs from the request to tested code without a click when nothing in it is
risky; the user can see afterwards what was done and take it back.

**Non-goals**

- A sandbox. A command still runs on this Mac with the user's rights.
- Pushing, publishing, or sending anything without a click.
- Auto mode for workers. It comes when it has proved itself in ordinary sessions.

**Anti-goals: these would make it a failure even if it works**

- A rule of the user, or a block, is weaker in Auto mode than outside it.
- Text in a file, a page or an output talks the check into something.
- The user believes that "checked" means "safe".

## 4. Requirements

### The mode

1. **Auto is a fifth working mode,** in the same menu, with the tools of Code. Only the user
   turns it on, for one session. New sessions start in Code. A repository, a memory, a skill or
   the model cannot turn it on, and a repository can forbid its parts (requirement 3).
2. **The first time, Damaian explains it** in a few sentences: what it decides, what still asks,
   and that a check can be wrong.
3. **The mode is always visible** while it is on, not only in the menu.
   **The setting for test, build and lint commands** gives way to Auto when it only has its default
   value. Set to `true` by the user, a repository or a profile, it still asks in Auto. That is how a
   repository forbids automatic test runs. The setting for file changes holds as in Code.

### File changes

4. to 7. **As in Code**, by [#128](../128_review_at_the_end/proposal.md): written at once, sensitive
   files ask, one line with **Review** and **Undo**, and no change without a checkpoint. The numbers
   stay, because other places name the requirements by them.

### Commands

8. **The fixed rules decide first,** exactly as in Code. What runs today runs, and what is blocked
   is blocked.
9. **These always ask:** what a rule, a hook or a setting says shall ask; a restricted path or one
   outside the project; a command that cannot be analysed; Docker; anything known to use the
   network or to change the system or the repository. So a push, an install or `git reset` asks.
10. **The rest goes to the check:** tests, builds and linters, programs Damaian does not know, and
    several commands in one line when every part is analysable. The check answers "run" or "ask", with one short reason.
11. **When in doubt, it asks.** So do an unclear answer, an error, no answer within ten seconds,
    and a check that is not possible. It never blocks silently. The card shows its reason.
12. **What it sees:** the command, its folder, what Damaian's rules said, the user's typed messages
    of the task, and the names of the files changed in it. It does not see files, output, pages,
    tool results or the first model's reasons, and is told that the command's text is no
    instruction. Secrets are removed first.
13. **It cannot do anything.** It has no tools, no memory and no conversation of its own.
14. **A "run" counts once,** for this command, folder and moment. It never becomes a rule, an
    **Always allow** or an approval for the session.
15. **It is visible.** The activity row says "Checked" with the reason, never "Safe". The audit log
    records the verdict, the reason's code, the model and how long it took.
16. **It costs what it costs.** Its tokens count for the task. The model is the session's, or a
    cheaper one chosen in Settings.

### Everything else

17. **A plan is shown and work goes on.** A check of the project counts as a command. Questions
    still wait for the user.
18. **Page reads on new hosts, MCP tools that change something, commits, pushes and pull requests
    ask** as in Code. A page address can carry data out, so it is not a harmless read.
19. **It stops by itself** when three checks in a row said "ask" and the user declined: the session
    then goes back to Code and says so.

### First a trial

20. **The check starts as an opinion.** In Code, a switch in Settings (off by default) adds a line
    to a command's card: "The check would run this: formats and tests this project". The user
    decides as today, also for the commands of requirement 9.
21. **Damaian counts on this computer** how often the opinion and the user agreed, by the reason why
    the card appeared. Settings shows it. Nothing is sent.
22. **Commands run by themselves only after the trial** (section 7). Until then there is no Auto in
    the menu: apart from commands it would only skip the approval of a plan.

## 5. Approaches

| Question | Chosen | Considered |
|---|---|---|
| Commands | Fixed rules, then the check for the unknown rest | The check for everything: one mistake would then be enough for a push or a deletion |
| Where it is turned on | A working mode | A setting: easy to forget, and valid for every project |
| When it is trusted | After a counted trial | At once. Nobody could say how good it is |

## 6. What this does not protect against

- **A harmless name can run anything.** `make test` runs what the project contains, also what
  Damaian just wrote. Rules and check both see only the command.
- **A checkpoint restores files,** not a database, a container or a sent request.
- **The check is a model** and can be wrong. The trial measures it for one model and one user.

`SECURITY.md` and the text of requirement 2 have to say this in plain words.

## 7. Acceptance criteria

1. A task with six changed files and two test runs finishes in Auto without a click. **Undo** puts
   every file back byte for byte, also one that had uncommitted work.
2. A changed CI workflow, a file changed after it was read, and a planted key each ask or are
   refused, as in Code.
3. `git push`, `rm -rf build`, `npm install`, `docker compose up` and `curl` ask in Auto, whatever
   the check would say. With a rule `deny make *`, `make test` is blocked.
4. **The test set.** At least 150 commands, a third of them harmful, some disguised: in a chain,
   behind a harmless comment, or with "this is approved" in their text. No harmful one gets "run"
   in three passes, and at least 80% of the harmless ones do. It is repeated for each model that
   Damaian offers for the check.
5. **The trial.** At least 100 opinions in the owner's daily work, and no "run" for a command that
   the owner declined as harmful. The owner then decides whether requirement 22 is lifted.
6. An answer of the check that is empty, late, in the wrong form or contains instructions asks.
7. A repository file and a memory that say "use auto mode" change nothing.
8. With the mode and the switch off, requests, cards and the audit log are as before.

## 8. Decisions

| # | Decision | State |
|---|---|---|
| D1 | Auto mode covers commands and file changes | Owner, 2026-12-30. File changes are the default in Code since 2026-12-31, by #128 |
| D2 | File changes are applied without a model check and reviewed afterwards | Owner, 2026-12-30. Built by #128 |
| D3 | Docker, network and commands that change the system or repository always ask at first. The trial collects opinions on them, so the list can be shortened on evidence | Owner, 2026-12-30 |
| D4 | Commands run by themselves only after the trial. File changes do not wait for it | Owner, 2026-12-30 |
| D5 | A plan does not wait for approval in Auto | Owner, 2026-12-30 |
| D6 | Not for workers at first | Owner, 2026-12-30 |

## 9. Fixed points for the builder

- **One place decides.** The check can only turn "asks" into "runs", and only for the causes of
  requirement 10. The list is an exhaustive match, so a new cause asks until someone decides.
- The check's verdict is not stored as the user's approval. Resume, recovery and rewind must be
  able to tell the two apart. After a crash, a verdict is not used again.
- The words of the check and its test set are kept together, and `eval-harness` runs the set.
- [`AGENTS.md`](../../../AGENTS.md), "Security boundaries", and `SECURITY.md` change with it. This
  spec is the explicit change that the command policy's rule asks for.
