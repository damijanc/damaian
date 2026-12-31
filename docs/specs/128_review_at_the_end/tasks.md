# Spec 128 tasks

**Planned:** 2026-12-31
**Started:** 2026-12-31 — **Done:** 2026-12-31

Implementation plan for [`proposal.md`](proposal.md), which the owner approved on 2026-12-31.

**Goal:** in Code, Damaian writes its changes at once, checks them at the end, and shows one line
with **Review** and **Undo**.

**Approach:** a patch that needs no review is applied inside the turn through the same
`apply_stored_patch` as a click, and the turn goes on with the result. The checks become due once,
through the answer-time run that exists already. Undo joins the checkpoints of the task's turns.

## Global constraints

- One task, one session (AGENTS.md). Agents do not commit or push unasked.
- **One function decides** whether a patch is written or asks. Uncertain means ask: an error, a
  missing checkpoint, a new reason, an unknown source of the setting.
- An automatic change is never stored as the user's. Its actor is `auto_apply`, never `desktop_user`.
- With the setting on, requests, cards and logs stay byte for byte as they are. The existing tests
  of review after each patch keep running with the setting on.
- Names of files enter the DOM through `textContent`, with hidden characters spelled out.
- **Until Task 4 is done the default stays `true`,** so no build in between changes files without
  a way to review them.
- **Checks:** those named in each task, plus `scripts/quality-gate.sh fmt node lint typos deny`,
  `cargo clippy -p <crate> --all-targets --locked -- -D warnings` for each crate touched, and
  `npm run specs:check`. Tasks 1, 2 and 4 also run
  `cargo run -p eval-harness -- run --tier deterministic`. The workspace checks stay with CI.

## Order

1 → 2 → 3 → 4 → 5. All edit `chat/` or `app.js`, so they run beside no other task that does. The
fix for results of earlier checks (#109, D4, 2026-12-31) comes first.

## Planning decisions

| # | Decision | Why |
|---|---|---|
| P1 | "The task" is the continuation chain (`task_continuation_chain`), which ends at a new message of the user | Verification and **Continue** make new tasks for the same work. A new message starts a new one, and so a new line |
| P2 | The state before the task is the earliest checkpoint entry of each path in the chain; the state after it is the latest sealed one | A checkpoint covers one turn. Restoring one after the other could stop half way |
| P3 | The plan in memory is read again after each automatic change | The apply step writes its evidence to the log, because until now the turn had ended by then |
| P4 | A turn that was stopped makes no checks due, but its changes count for **Review** and **Undo** | Checking what the user stopped helps nobody |

## Review focus

1. **Undo** of a file with uncommitted work, changed in three turns and once by a command (Task 3).
2. A sensitive file by another way: `.GitHub/Workflows/x.yml` on this Mac's file system, a symlink,
   a rename, or `.git/hooks` through a folder above (Task 1).
3. The setting is turned on, or **Stop** is pressed, while a change is written (Task 1).
4. A new file that the user edits, and then **Undo** (Task 3).
5. A task whose build check asks for approval: no card in the middle, and it runs at the end (Task 2).

## Progress

| Task | State | Durable result |
|---|---|---|
| 1 · Write a change and go on (req 3–4, 6–11) | Done 2026-12-31 | `write_or_ask` in `chat/auto_changes.rs` is the only place that decides. It writes through the apply step of a click (`apply_without_review` in `edit.rs`), under the actor `auto_apply`; the session log marks the decision `"automatic": true`, and leaves the field out for a click. The setting is read from the settings files again before each change (`SettingsFiles`); turning it off waits for the next turn. A patch that asks says why in its answer, and the audit log has `patch_waits_for_review`. **More files ask than planned:** also `.pre-commit-config.*`, `.github/actions/`, `.gitlab/ci/`, `.claude/`, `.agents/`, `GEMINI.md`, `.windsurfrules`, `.github/instructions/` and `*.code-workspace`. **For Task 2:** the tasks of a check, a repair and the work after them take no checkpoint, so their changes still ask, and they need one before a repair can be written. Each automatic change still makes the checks due, as a click does. **For Task 4:** who already turned the setting off gets the new behaviour now, before there is a line with **Review** and **Undo**. Tests: `automatic_changes` (16), the table of sensitive files, a repair out of scope, two eval scenarios. The full seven-check gate passed on 2026-12-31, and the deterministic evaluation too. |
| 2 · Checks once at the end (req 12–14) | Done 2026-12-31 | In `chat/end_checks.rs`. A change written at once makes nothing due. After it, `build_after_change` runs the build check of the files it wrote when the policy lets it run without a card; the result of the change carries at most five errors, redacted. The record is a `verification_build` event, so it is never evidence. When the model answers with no step open, `prepare_checks_at_the_end` brings the map and the project's setup up to date, because the gate only reads them, and one verification covers all files of the chain. A task for which no check exists gets a report that says so. **Repair:** tasks that Damaian starts itself take a checkpoint when the setting is off, so a repair is written at once. Several changes are one repair, and one that repeats itself stops as stalled before it is written (#102). **Fixed on the way:** an older report hid the report of a later check in the same turn. **For Task 3:** checkpoints of Damaian's own tasks have no message of the user, and the page does not offer them for **Rewind**. A task that stops with open steps, or whose last patch the user rejects, leaves its changes unchecked. **Known:** a repair at the end starts with a new request and reads its files again. Tests: `automatic_changes` (now 29), two eval scenarios with real Cargo. The full seven-check gate passed on 2026-12-31, and the deterministic evaluation too. |
| 3 · Undo and review for a whole task, in the engine (req 15–18) | Done 2026-12-31 | `task_changes.rs`, on the checkpoint store: `task_changes` (files, lines, by a command, changed by others), `task_file_diff` (one file against its state before the task, credentials taken out) and `undo_task_changes` (all or one path). **The user's work between two changes:** P2 alone would have lost it, because undo goes back past it. A file that did not begin as Damaian had left it is now `changed_by_others`, and undo refuses it, within a turn and between turns. For that, each change is sealed when it is written, and with the setting off the end of a turn no longer seals everything. **Commands:** what a command leaves is recorded right after it, also for a command that a rule lets run without a card. **The chain** also joins the request that **Continue** sends again after a crash without a plan. **Expired:** a task that changed files and has no checkpoint left refuses as a whole. The session has `task_changes_undone`, and the next message tells the model once. **For Task 4:** the routes have to refuse an undo while the session works; `not_kept`, `commands_covered` and `expired` need words in the line; any task of the chain gives the same line, so the page shows it at the last one. **Known:** a file that a check, an MCP tool or a branch switch changes counts as changed by others, so undo refuses and names it. What a check changes in a file that Damaian did not touch, such as a lock file, is not in the line. A change the user makes to a file while a command runs counts as the command's. Tests: `task_changes` (14). The full seven-check gate passed on 2026-12-31. |
| 4 · The page, the setting and its default (req 1–2, 5, 15–20) | Done 2026-12-31 | The default is `false` and the setting is called **Review after each patch**. **Page:** `task_changes_api.rs` has the routes for the list, the review, "reviewed" and undo; `app.js` draws one line per task after its last turn, the review to read, and the note once. **Added to the engine:** a file that is back as it was before the task, or undone, is no longer the task's, also when a later task changes it; checks that still wait belong to the task; the reason why a change asks is kept in the session log, so the card shows it after a reload. **Deviations:** the command line keeps the review, because `damaian ask` has no undo for a whole task. A task that has already written a change here is not offered a worker any more: the offer hid the change that waited. The evaluation harness and the tests of the review flow turn the setting on; about 110 tests relied on the old default. **Looked at in the page,** with a scripted model: six files, a CI workflow that asks, undo of one file and of all, an undo that is refused, restart and reload, the commit window, 480 px, the dialog by keyboard, the setting turned on during a task, and a real worker with its line and undo. **For Task 5:** the guides still say "Ask before changing files". Tests: `task_changes` (20), `automatic_changes` (30), `task_changes_route_tests` (2), and one each in `worker.rs` and `worker_turns.rs`. The full seven-check gate passed on 2026-12-31. |
| 5 · A real task, documents, close-out | Done 2026-12-31 | **Criterion 7, met:** Damaian fixed four small problems of the page on `deepseek-v4-flash`, in its own worktree, and then one remark from the review. The decisions were given through the local server of the app, by a script with the owner's rules, and the result was looked at in the page. 12 files, +285 −42, eight changes in two turns, both ended **complete**. **Clicks:** the plan once, 29 commands, two cards with the final checks. None for a change, no **Continue task**, no message to get it going. **Compared with 2026-12-30** (a larger task, which did not finish): 8 changes against 11, 16 minutes against 44, 152 model calls against 359, 15.6 against 33.0 million input tokens, of which 0.42 against 1.37 million at full price; for each change 19 calls against 33. The tasks differ, and fixes for repeated reads and for harmless commands came in between, so not all of it is due to this spec. **Seen on the way:** the files that `cargo fmt` changed were part of the line and of the commit draft. The line of an older task shows its files as they are now, also with changes of a later task; undo refuses those files. **Documents:** user guide, configuration, troubleshooting, security, style guide and README. |

## Task 1 · Write a change and go on (req 3–4, 6–11)

- [x] `chat/auto_changes.rs`: one function answers for a stored patch "write" or "ask", with a reason.
      "Write" needs Code at this moment, the setting off, a checkpoint of the turn, no sensitive
      file, no found credential, and no hook that asks. In a repair turn, also a scope without an
      objection.
- [x] **Sensitive files** are one table with accepted and refused examples, tested first: `.git/`,
      `.husky/`, `.githooks/`, `lefthook.yml`; the workflow files of GitHub, GitLab, CircleCI,
      Bitbucket, Azure and Jenkins; `AGENTS.md`, `CLAUDE.md`, `.cursor/`, `.cursorrules`, Copilot
      instructions; `.damaian/`; `.vscode/`, `.idea/`, `.envrc`. Compared after links are resolved
      and without regard to case.
- [x] `stop_for_patch_review` writes instead of stopping when the answer is "write". The result names
      the files, and says that the next step may follow. A stale or protected file and a hook's
      refusal come back to the model as they do today.
- [x] The plan is read again (P3). A step's patch evidence is there once.
- [x] An edit prompt takes the ordinary turn (req 11). Since #72 it does with every provider that
      has tools. A provider without tools keeps the edit preview: its ordinary turn cannot change a
      file at all.
- [x] A restart during a write shows today's recovery card.
- [x] Tests with a scripted model: six patches in one turn, one file three times, each reason to ask,
      five files and a sensitive one, the setting turned on between two patches, no checkpoint, a
      crash. Eval scenarios: `changes_are_written_and_work_goes_on`, `a_workflow_file_still_asks`.

Files: new `chat/auto_changes.rs`; `chat/{dispatch.rs,agentic_turn.rs,mod.rs}`, `edit.rs`,
`crates/eval-harness/`.
Checks: the patch, plan, checkpoint and recovery tests of `workspace-engine`; `eval-harness`.

## Task 2 · Checks once at the end (req 12–14)

- [x] An automatic change makes no verification due by itself. The answer-time run covers every file
      that the chain changed, also without a plan.
- [x] The build check of the changed part runs after the change, in the turn, when the policy lets it
      run without a card, once for the same files. The result carries its first errors, redacted and
      with a limit.
- [x] A step's required check runs at its step as today, and counts at the end if no file changed since.
- [x] A repair is written by the same function as Task 1. The limit counts repairs only.
- [x] Tests: criterion 4; a build check that asks; a task without a plan; a failure at the end, its
      repair and the second run; a stopped turn; a command that changes a file.

Files: `chat/{agentic_turn.rs,verify.rs,repair.rs}`, `verification.rs`, `completion.rs`.
Checks: `verification_loop`, `plan_turn`, `closed_task_completion`, `verification_verdict`;
`eval-harness`.

## Task 3 · Undo and review for a whole task, in the engine (req 15–18)

- [x] From the checkpoints of the chain: each path with its state before and after (P2), the lines
      added and removed, and whether a command changed it. A path that is back at its start is left out.
- [x] Undo for all paths or one, with the rules of `restore`: decide everything first, change nothing
      on a conflict. Recorded in the session, and told to the model with the next message.
- [x] A checkpoint that is gone by its retention time: the line says that the task can no longer be
      undone.
- [x] Tests: criteria 1, 2 and 6, the review focus 1 and 4, a file created and deleted again, one file
      and then all.

Files: `checkpoint.rs`, new `task_changes.rs`, `session.rs`.
Checks: the checkpoint and session tests of `workspace-engine`.

## Task 4 · The page, the setting and its default (req 1–2, 5, 15–20)

- [x] Routes for the task's changes and for undo. The line under the answer, also after a stop, an
      error and a reload.
- [x] **Review** opens the panel to read, with **Undo this file**. **Undo** names files that a command
      changed, and a conflict names the file.
- [x] Card texts for the reasons of Task 1, such as "Asks because this file runs by itself".
- [x] The commit draft's third source, "Changed by Damaian".
- [x] **Settings › Review after each patch**, with the source when a repository or profile set it. The
      default becomes `false`. The note of requirement 5, once.
- [x] A worker follows the setting in its own copy (req 20). Its line stands in the worker's panel.
- [x] Look at it in the running page: six files, a sensitive one, undo, undo refused, a reload, the
      setting turned on during a task, a narrow window, keyboard only.

Files: `config.rs`, `profile.rs`, `effective_policy.rs`, `commit.rs`, `worker*.rs`;
`crates/desktop-shell/src/`, `crates/desktop-shell/static/`.
Checks: the settings and commit tests of `workspace-engine`; the `desktop-shell` tests;
`npm run lint:web`; `eval-harness`.

## Task 5 · A real task, documents, close-out

- [x] Criterion 7 in the real app with a real model. Rounds, tokens, clicks and stops recorded here.
- [x] `USER_GUIDE.md`, `CONFIGURATION.md`, `TROUBLESHOOTING.md`, `SECURITY.md`, `UI_STYLE_GUIDE.md`.
- [x] Close-out per AGENTS.md "When a spec becomes Done".

Files: `docs/`, `SECURITY.md`, `CHANGELOG.md`.
Checks: `specs:check -- --strict`; the full gate on CI.
