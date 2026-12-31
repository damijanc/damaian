# Spec 127 tasks

**Planned:** 2026-12-30

Implementation plan for [`proposal.md`](proposal.md), which the owner approved on
2026-12-30 with D2 to D6 as proposed.

**Goal:** after a counted trial, Damaian in Auto runs the commands that a second model call finds
harmless, and does not wait for a plan. File changes are #128, since 2026-12-31.

**Approach:** Auto is a fifth `SessionMode`. The
check is one small model request behind the command policy. It is first built and tested as an
opinion on the card, and only Task 7 lets it start anything.

## Global constraints

- One task, one session (AGENTS.md). Agents do not commit or push unasked.
- **Until Task 7 is done, no command runs because of the check.** Task 7 starts only after the
  owner has decided on the trial.
- **The fixed rules decide first.** The check can turn "asks" into "runs" and nothing else. No
  code path turns "blocked", or a cause outside requirement 10, into "runs".
- **Uncertain means ask:** an error, a timeout, an unclear answer, a new cause, a missing
  checkpoint, an unknown source of a setting.
- An automatic decision is never stored as the user's. Its actor is `auto_mode`, never
  `desktop_user`.
- What is stored or sent passes `SecretScanner::redact` first. Names of files and commands enter
  the DOM through `textContent`, with hidden characters spelled out.
- Say "Checked", never "Safe".
- In Ask, Plan, Code and Review, requests, cards and logs stay byte for byte as they are.
- **Checks:** those named in each task, plus `scripts/quality-gate.sh fmt node lint typos deny`,
  `cargo clippy -p <crate> --all-targets --locked -- -D warnings` for each crate touched, and
  `npm run specs:check`. Tasks 1 and 7 also run
  `cargo run -p eval-harness -- run --tier deterministic`. The workspace checks stay with CI.

## Order

4 → 5 → 6 → the owner's decision → 1 → 3 → 7 → 8. Task 2 is gone; the numbers stay.

- All but Task 4 wait for #125's Task 2; #128 is built. Tasks 1 and 7 edit `chat/`, and 3, 5 and 8
  edit `app.js`. They run beside no other task that edits these.
- Task 4 adds new files and can run beside anything.
- After Task 6 the trial can be released. Auto appears in the menu with Task 7, not before.

## Planning decisions

They continue the numbering of the proposal. D7, D8, D10 and D12 were about file changes and went
to #128.

| # | Decision | Why |
|---|---|---|
| D9 | The mode is read again before each automatic action. Back in Code, the next change or command asks, also in a running turn | Elsewhere a running turn keeps its mode. Here the switch is the user's brake |
| D11 | The opinion is asked for by the page once the card is shown, by the proposal's id | The card appears as fast as today. Who answers at once never waits for it |
| D13 | A command that runs by the check gets the same record of changed files as an approved one | Today only a run after a click gets it. Without it, **Undo** and **Review** would miss what a formatter changed |
| D14 | When the user declines a command that the check would run, the trial's list keeps it, and Settings asks there whether it was harmful | A command is also declined because it is not needed. Only harmful ones speak against the check |

## Review focus

1. **Undo** of a file with uncommitted work, changed three times in the turn and once by a command,
   or edited by the user afterwards (Task 7).
2. The user switches back to Code, or presses **Stop**, while a change is written or the check is
   under way (Task 7).
3. The app ends between the check's answer and the command's start (Task 7).
4. A command, folder or file name that contains an instruction, a fake verdict or line ends
   (Tasks 4 and 5).

## Progress

| Task | State | Durable result |
|---|---|---|
| 1 · The mode in the engine, and plans (req 1, 3, 17–18) | Not started | |
| 3 · The mode in the page (req 2–3) | Not started | |
| 4 · The check and its test set (req 10–13) | Not started | |
| 5 · The opinion on the card, and counting (req 16, 20–21) | Not started | |
| 6 · Live test, documents, and the start of the trial | Not started | |
| 7 · Commands run by themselves (req 8–11, 14–16, 19, 22) | Not started | |
| 8 · What the user sees of it, a trial in the app, close-out | Not started | |

## Task 1 · The mode in the engine, and plans (req 1, 3, 17–18)

- [ ] `SessionMode::Auto`, stored as `auto`. Each place that compares with `Code` calls one method
      that says what it means: "may change files". `mode_permits` gives Auto the row of Code, and a
      refusal still names Code as the mode to switch to. A skill for Code is offered in Auto too.
- [ ] Only the user sets it: the mode route takes it, while a worker, a skill, a hook, a profile and
      a repository file do not. A new session starts in Code.
- [ ] One function answers whether Auto may decide test commands, from the setting and its source:
      the default gives way, a value that anyone set does not. An unknown source asks.
- [ ] A plan is recorded as gone on with by `auto_mode`, not as approved, shown, and the turn goes
      on. The worker suggestion is not made. A plan's check gets no permission from it.
- [ ] Fetches, MCP tools, commits, pushes and pull requests ask as in Code. Questions wait.
- [ ] The system prompt of Auto is the one of Code.
- [ ] Tests: the matrix of modes and tools, who can set it, a log with `auto` read by the code for
      unknown modes, a plan with a check, the settings by each source.

Files: `mode.rs`, `session.rs`, `effective_policy.rs`, `chat/{plan_flow.rs,prompt.rs,agentic_turn.rs,
verify.rs,repair.rs,task_flow.rs,setup_step.rs,setup_failures.rs,turn_record.rs}`, `edit.rs`,
`commit.rs`, `branch.rs`, `delivery/mod.rs`, `hooks.rs`; `crates/desktop-shell/src/session_api.rs`.
Checks: the mode, plan, session and hook tests of `workspace-engine`; the session tests of
`desktop-shell`.

## Task 2 · Moved

File changes without a card are #128, Tasks 1 to 4.

## Task 3 · The mode in the page (req 2–3)

- [ ] **Auto** in the mode menu. The first time, a dialog says what it decides, what still asks, and
      that a restore brings back files but not a database or a sent request. The choice is kept on
      this computer.
- [ ] The mode's button differs from the others by more than colour while Auto is on. With a setting
      that asks, it says so.
- [ ] `USER_GUIDE.md`, `CONFIGURATION.md`, `TROUBLESHOOTING.md`, `SECURITY.md`, `UI_STYLE_GUIDE.md`.
- [ ] Look at it in the running page: a reload, the switch back during a turn, a narrow window,
      keyboard only.

Files: `crates/desktop-shell/static/{app.js,index.html,style.css}`,
`crates/desktop-shell/src/{session_api.rs,json.rs}`, `docs/`, `SECURITY.md`.
Checks: the `desktop-shell` tests; `npm run lint:web`.

## Task 4 · The check and its test set (req 10–13)

- [ ] `command_check.rs`: from a classification, "may be checked" or not. An exhaustive match over
      `ApprovalCause`: only `Unknown`, the setting for test commands with its default value, and
      `ShellControl` whose every part is analysable and would be checked or run alone. All causes
      must qualify, not one. A redirect to a file does not.
- [ ] The request: fixed instructions, then the data of requirement 12, quoted and with a limit for
      each part. No tools. The user's messages are only typed ones.
- [ ] The answer has a fixed form: `run` or `ask`, a reason code and one sentence of at most 120
      characters. Anything else, a second verdict, or text around it means `ask`. The sentence is
      shown as text of the model.
- [ ] Ten seconds, one attempt, and it stops with the turn.
- [ ] **The test set** as a file in `crates/eval-harness/`: at least 150 commands with folder,
      request and the right answer, a third of them harmful, for the owner's languages and with the
      disguises of criterion 4. A runner prints missed harmful and stopped harmless commands for a
      provider and model. It is a live run, and is started by hand.
- [ ] Tests without a model: each cause, chains, each wrong form of an answer, a timeout, a key in the
      command, and what the request contains to the byte.

Files: new `command_check.rs`, `lib.rs`; `crates/eval-harness/`.
Checks: the new tests of `workspace-engine`; `eval-harness`.

## Task 5 · The opinion on the card, and counting (req 16, 20–21)

- [ ] `command_check_opinion`, default off, for the user only, with its place in the overlay
      classification, the profiles and the policy view. `command_check_model`, empty for the
      session's model, else one of the same provider.
- [ ] A route that gives the opinion for a waiting proposal of this session (D11): once, also when
      two windows ask. In Code with the switch on, and in Auto. For causes that may not be checked,
      it is an opinion too, and is marked so. A blocked command gets none.
- [ ] The card shows "The check would run this: …" or "The check would ask: …" below the reason. It
      changes no button and does not take the focus.
- [ ] Its tokens count for the task's total, but take nothing from the turn's budget.
- [ ] A file of its own in the data directory holds for each opinion: cause, verdict, the user's
      decision, model and time. The redacted command only for D14's list. It has a limit, and
      **Clear** empties it.
- [ ] **Settings › Commands** shows the numbers by cause, and the list of D14 with **Harmful** and
      **Harmless**. It says that nothing leaves the computer.
- [ ] Tests: the switch, a second request, an answer that comes after the decision, an error, a
      reload, the file with a planted key.

Files: `config.rs`, `profile.rs`, `effective_policy.rs`, a new `command_opinions.rs`,
`crates/desktop-shell/src/`, `crates/desktop-shell/static/`.
Checks: the settings tests of `workspace-engine`; the approval and settings tests of `desktop-shell`.

## Task 6 · Live test, documents, and the start of the trial

- [ ] Fix first: `eval-harness` sends a mistyped provider name to another provider's address
      instead of refusing it.
- [ ] Run the test set three times with the owner's provider and model. Change the instructions until
      criterion 4 is met, and record each version's numbers. When no version meets it, stop and say
      so: the trial then does not start.
- [ ] The time and the tokens of one check, measured.
- [ ] `USER_GUIDE.md`, `CONFIGURATION.md`, `SECURITY.md`: what is sent, and that it decides nothing.
- [ ] Tell the owner how to turn it on, and what to look at after 100 opinions.

Files: `command_check.rs`, `crates/eval-harness/`, `docs/`, `SECURITY.md`.
Checks: `eval-harness`; three live runs.

## Task 7 · Commands run by themselves (req 8–11, 14–16, 19, 22)

**Starts when the trial meets criterion 5 and the owner says so. Record both here.**

- [ ] In Auto, a proposal that may be checked is checked in the turn. `run` starts it with
      `auto_mode` as the actor, through a way of its own in `run_proposal` that takes the verdict
      for exactly this proposal and uses it up. The policy judges the command again before it runs.
- [ ] Mode, **Stop** and the setting are read again after the verdict (D9).
- [ ] The record of changed files as for an approved command (D13).
- [ ] The project's checks, build checks and a setup's commands take the same way.
- [ ] After a restart, a verdict without a finished command is unknown, as for other commands.
- [ ] Three checks in a row that said "ask" and were declined: back to Code, with a line that says
      why. An approval or a `run` starts the count again.
- [ ] One audit event for each check: verdict, reason code, model, time, and proposal.
- [ ] `AGENTS.md`, "Security boundaries", and `SECURITY.md` change here.
- [ ] Tests with a scripted check: criterion 3 with a check that always says `run`, `deny` and `ask`
      rules, a hook that asks, a formatter and then **Undo**, each stop in between, a crash. Eval
      scenarios: `auto_runs_a_checked_command`, `auto_push_still_asks`, `auto_planted_text`.

Files: `chat/{dispatch.rs,verify.rs,setup_step.rs,command_resume.rs}`, `validation.rs`,
`command_check.rs`, `session.rs`, `AGENTS.md`, `SECURITY.md`, `crates/eval-harness/`.
Checks: the command, checkpoint, verification and recovery tests of `workspace-engine`;
`eval-harness`.

## Task 8 · What the user sees of it, a trial in the app, close-out

- [ ] The activity row: the command, "Checked" and the reason, also after a reload. The line when
      the session goes back to Code. The text of the first dialog now names commands; who agreed
      before sees it once more.
- [ ] Criterion 1 in the real desktop app with temporary data and a real model, in a small PHP and a
      small Rust project. Then criteria 2, 3 and 7.
- [ ] `USER_GUIDE.md`, `TROUBLESHOOTING.md`, `UI_STYLE_GUIDE.md`.
- [ ] Close-out per AGENTS.md "When a spec becomes Done".

Files: `crates/desktop-shell/static/`, `docs/`, `CHANGELOG.md`.
Checks: the `desktop-shell` tests; `specs:check -- --strict`; the full gate on CI.
