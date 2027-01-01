# Feature Spec: Review at the End of the Task

Status: Done 2026-12-31 (specified, approved and started 2026-12-31; all five tasks in [tasks.md](tasks.md))
Order: 128 of 128
Plan: none. The owner asked for it on 2026-12-31 while using v0.90.0.
Depends on: [#16](../16_session_checkpoints_and_rewind.md) (rewind),
[#109](../109_fast_verification/proposal.md) (checks after a change) and
[#120](../120_patch_review_panel/proposal.md) (review panel) — built.

## 1. Intent

Damaian should change the files, finish the task and then show what it did. The owner: "Review
per patch should be a setting, default should be a review at the end of the task. This is pretty
much what all the other coding agents have."

```text
Damaian:   Added the field to the model, the API and the page.
           Changed 6 files  +142 −31                          [Review]  [Undo]
           cargo nextest run -p shop    passed
```

## 2. Current state (v0.90.0)

- **Each patch ends the turn.** It waits for **Apply**. The page then starts a new task that
  verifies it, and another round of the model goes on with the plan. A task built with Damaian on
  2026-12-30 needed eleven patches, so eleven clicks and eleven such cycles.
- **Half-finished work is checked.** After each patch the checks of the changed part run, although
  the next patch is still to come.
- **The way back exists.** Every turn has a checkpoint, and a restore refuses when a file changed
  since. It covers one turn, not a task of several turns.
- **The setting exists without effect.** "Ask before changing files"
  (`require_approval_for_file_edits`, default `true`) is shown and checked for its source, but
  nothing reads it. A repository or a profile can turn it on, never off.

## 3. Goals and non-goals

**Goals:** in Code, a task runs from the request to checked code without a click for each file
change. Afterwards the user sees all of it at once and can take it back.

**Non-goals**

- Running more commands without asking. Commands ask as today; that is [#127](../127_auto_mode/proposal.md).
- Accepting single hunks afterwards. One file can be taken back; for less, the user asks Damaian or
  turns on review after each patch.
- Committing by itself.

**Anti-goals: these would make it a failure even if it works**

- Work of the user is lost, also work that was not committed.
- A change that nobody can take back is made without asking.
- The user cannot tell which files Damaian changed.

## 4. Requirements

### The setting

1. **Review after each patch** is a setting, off by default, in **Settings** for the user. It is the
   existing `require_approval_for_file_edits` with a new default, `false`, and a new name in the page.
   The command line (`damaian ask`) keeps the review: it has no **Undo** for a whole task.
2. **A repository or a profile can turn it on, not off,** as today. The profile *Safe local* has it on.
3. **It is read before each change,** so turning it on also holds the next change of a running task.
4. With it on, everything is as in v0.90.0.
5. **The user is told once,** at the first task after the update: that changes are now written at
   once, how to undo them, and where the setting is.

### Changing files

6. **A change is written at once and the turn goes on.** The model gets the names of the files as
   the result. All protections stay: the file is unchanged since it was read, the task may touch it,
   no credential is added, the working mode and the hooks permit it.
7. **Some files always ask,** because they run by themselves or steer Damaian: Git hooks, CI
   workflows, `AGENTS.md` and other agent instructions, `.damaian/`, and editor files that start tasks.
8. **What cannot be taken back asks:** without a checkpoint there is no change without a click.
9. **A patch that asks, asks as a whole.** The card says why, and today's way continues from there.
10. **A plan still waits for approval** before the first change, and a question for its answer.
11. **A prompt that reads like an edit** takes the ordinary turn too. The separate edit preview stays
    for review after each patch, and for a provider without tools, which can change files no other way.

### Checks

12. **After each change, only the build check** of the changed part, in the same turn, and only when
    it runs without asking. Its errors go to the model as information. They never end the task.
13. **The other checks run once,** when the model says that the task is done, for all changed files.
    A plan step's own check runs at its step, as today. One that fails there and blocks its step
    runs again at the end of the turn, to compare it with the files before the task (2027-01-01).
14. **A failure is repaired as today,** within the same limit. A repair is written at once too, unless
    its scope is in doubt; then it asks.

### Review and undo

15. **One line for the task,** not for each turn: how many files, lines added and removed, **Review**
    and **Undo**. It is there after a stop, an error and a reload, and says when work is unfinished.
16. **Review** opens the review panel with every file against its state before the task, to read, with
    **Undo this file**.
17. **Undo** brings every file back to the bytes it had before the task, also one with uncommitted
    work. It leaves the conversation. When a file changed since Damaian's last change, it names the
    file and changes nothing. Afterwards the line says "Undone", and the model learns it with the
    next message.
18. **Files that an approved command changed** are part of the line, and are named before **Undo**.
19. **The commit draft** selects these files. It calls them "Changed by Damaian", not "Accepted
    change", until the user has opened the review.

### Workers

20. **The same setting holds for a worker.** It writes in its own copy of the project. The user
    reviews when the work comes back, as today.
    A task that has already written a change here is no longer offered a worker.

## 5. Approaches

| Question | Chosen | Considered |
|---|---|---|
| Where changes go before the review | Into the user's files, with a way back | Into a copy until the user agrees: files stay untouched, but builds, tests, containers and an open editor do not see the change, and a second set of installed packages is needed |
| When checks run | A build check for each change, the rest at the end | All after each patch, as today: half-finished code fails and costs a round each time |
| What the setting is | The one that exists, with a new default | A new one: two settings for the same question |
| Where it holds | In Code | Only in Auto, as #127 planned it: the owner wants it as the default |

## 6. What changes for safety

Today no file changes without a click. After this, Damaian changes files of the opened project by
itself, with the limits of requirements 6 to 8. A checkpoint restores files, not a program that
reacted to the change, such as a running development server. `SECURITY.md` has to say both.

A malicious text in a project can lead the model to a bad change, and the user then sees it at the
end instead of before. That is why files that run by themselves still ask (requirement 7), and why
tests and commands ask as before.

## 7. Acceptance criteria

1. A task with six changed files and an approved plan finishes with no click for a file change.
   **Undo** brings every file back byte for byte, also one with uncommitted work.
2. The same task in three turns, with a stop and a restart in between, has one line and one **Undo**.
3. A change to a CI workflow, a file changed after it was read, a planted key and a turn without a
   checkpoint each ask or are refused.
4. A first change that does not compile without the second does not stop the task, and runs no test.
5. With the setting on, by the user or by a repository, cards, requests and logs are as in v0.90.0.
6. A file edited by the user after the task: **Undo** names it and changes nothing.
7. **On a real task:** Damaian finishes one with at least five changes, and the owner clicks for the
   plan, for commands and for the review, and for nothing else. Rounds and tokens are compared with
   the task of 2026-12-30.

## 8. Decisions

| # | Decision | State |
|---|---|---|
| D1 | Review at the end is the default, review after each patch is a setting | Owner, 2026-12-31 |
| D2 | Changes go straight into the user's files | Owner, 2026-12-31 |
| D3 | Plans still wait for approval | Owner, 2026-12-31 |
| D4 | The files of requirement 7 always ask | Owner, 2026-12-31 |
| D5 | The setting holds for workers too | Owner, 2026-12-31 |
| D6 | Taken out of #127, and built before it | Owner, 2026-12-31 |
