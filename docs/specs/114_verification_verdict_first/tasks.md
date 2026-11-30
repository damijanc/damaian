# Spec 114 tasks

**Started:** 2026-11-25

Implementation plan for [`proposal.md`](proposal.md). The evidence, the code
survey and the decisions are in [`context.md`](context.md).

## Global constraints

- One task, one session (AGENTS.md).
- **Do not change** task status semantics, command policy or the set of
  introduced findings repair receives, except as requirement 4 says.
  `summary()` stays byte-identical.
- **The engine owns every word.** Renderers print the verdict, labels and
  group names; they never derive them from enums or counts. This is the rule
  `provenance_label` already states.
- **Additive formats only.** New fields and events have serde defaults. No
  historical log has them, and replay must not invent them.
- **Order:** Tasks 1–3 edit overlapping engine files
  (`verification.rs`, `provenance.rs`, `completion.rs`), so run them in
  order.
- **Parallel work with spec 33** (context D8):
  - Tasks 1–3 may run alongside spec 33 Tasks 7–8. They share no files.
  - Task 4 (`app.js`, `style.css`) never runs at the same time as spec 33
    Task 9.
  - Task 5 never runs at the same time as spec 33 Task 10.
- **Checks:** scoped checks per task; the workspace gate stays with CI.
- **UI changes** are checked in the running app with
  `serves_the_ui_for_manual_inspection`, on its own port and data dir (never
  4765), and stopped by PID.

| Task | State | Durable result |
|---|---|---|
| 1 · Verdict and whose failure it is (req 1, 2, D1, D7) | Done 2026-11-25 | **Verdict.** `VerificationReport.verdict: Option<Verdict>` (`kind: VerdictKind`, `headline`, `detail`), computed once at the end of `VerificationReport::build` (`compute_verdict`) with D1's precedence. `build_failed` keys on `outcome == BuildFailed`; `caused_by_task` counts the checks in the `new_regression`/`worsened` groups ("This task's changes break N checks"); its detail depends on the outcome (repair limit → Continue repair; stall; no repair applied; a pre-finish report with targets → repair starting); `cause_unknown` = any environment/uncertain/unknown group; `not_caused_by_task` = only `pre_existing`/`unchanged_failure`; `not_verified` = skipped + stale + failed checks with no provenance entry ("no result was recorded": the run did not finish) — "Not verified: N checks did not run or finish" — and, with N = 0, due, `no_checks_available`, `only_documentation_changed` or nothing passed (own headlines: "…verification has not run yet", "…no checks were available", "…only documentation changed", "…no check has run"); otherwise `passed`. `Option` with `serde(default)`, so a stored report without one reads back as `None` (nothing invented). `render()` now starts with headline, detail and a blank line; the reloaded text and the CLI (which prints the turn response) get it through `render()`. **`summary()` is byte-identical:** it used `provenance_count`, which D7 rewords, so its old count phrases are frozen in a private `verification::summary_count` (**deviation**: D7 says `provenance_count` follows the new wording — it does, but `summary()` no longer calls it). **D7 wording** (`provenance.rs`): labels "Caused by this task", "Made worse by this task", "Failed before this task too", "Failing as before this task" (environment/uncertain/unknown unchanged); summaries and the pre-existing/unchanged action details say "before this task's changes"; `provenance_count` counts "checks caused by this task" etc. Action labels and `VerificationActionKind` unchanged; wire names unchanged. **Baseline line:** `ProvenanceCheck.baseline` (serde default, omitted when empty) from new `provenance::baseline_line(provenance, baseline, tests)`: "Before this task's changes: passed / the N failing tests passed when run alone / failed the same way / failed, but without the new findings / failed / could not run (…) / not checked: …" or "no baseline was recorded, so Damaian cannot compare"; rendered as an indented line under the check. **Baselines:** `VerificationReport.baselines: Vec<ReportBaseline {check, result, tests, label}>` for each failed, classified check that has a baseline, in selected order, plus a `Baselines` text section. Built from `VerificationState.baselines` and a new `VerificationState.baseline_tests` (folded from `verification_baseline.tests`) — the session fold the report already reads, not `task_verification_baseline_scopes`, so it agrees with the report's provenance groups. **Progress labels (D5):** `baseline.rs` running "Checking whether {check label} failed before this task's changes[, only the N failing tests]"; finished "Before this task's changes: {check label} passed / failed / could not run / was cancelled / was skipped" via the shared `verification::baseline_finished_label` (also the report's label) and `baseline_result_word` (moved from `baseline.rs`). The check label has no backticks (`cargo test (crates/a)`), unlike D5's sketch. **Typed marker — chosen: a flag.** `TurnPhase.baseline: bool`, set by `chat/verify.rs` `baseline_turn_progress` on the running, output and finished phases; `phase_json` writes `"baseline":true` only when set. A flag, not a `PhaseKind`, so a baseline's output stays an `output` line and every existing reader of `phase` is unchanged. Worker rows (`workers.rs`) do not forward it (spec 57/99 own them). **Tests:** new `tests/verification_verdict.rs` (10): every kind, D1 precedence (caused > unknown > not caused > not verified > passed), `render()` starts with the verdict, exact `summary()` strings for three fixtures, baseline lines and `baselines`, a stored report without a verdict. Updated label pins in `repair_targets`, `verification_loop`, desktop-shell `verification_report_json` test (now also asserts the verdict JSON); `repair_baseline`'s stop-at-start test keys on `phase.baseline`; desktop-shell `a_baseline_phase_carries_its_marker`. No eval assertion pinned the old labels. **Checks passed locally:** `scripts/quality-gate.sh fmt node lint typos deny`; `cargo clippy -p workspace-engine -p desktop-shell -p damaian-cli --all-targets --locked -- -D warnings`; `cargo nextest run -p workspace-engine --test verification_loop --test repair_provenance --test repair_baseline --test repair_targets --test verification_verdict --test plan_turn --test closed_task_completion --lib` (1144 passed); `cargo nextest run -p desktop-shell -p damaian-cli -p eval-harness` (542 passed, outside the sandbox); deterministic eval tier 66/66. Workspace clippy and tests left to CI. **For later tasks:** Task 2 adds `FailureProvenance::PassesAlone`: add it to `provenance_label`/`summary`/`action`/`provenance_count`, `build_partitions`' ORDER, the frozen `summary_count`, `baseline_line`, and to `compute_verdict`'s `not_caused_by_task` set (D3). Task 4 reads `report.verdict`, `report.baselines`, `provenance[].checks[].baseline` and the phase's `baseline` flag; `app.js` does not read any of them yet and still prints `report.outcome` as the badge. The full seven-check gate passed in CI on 2026-11-25 (Quality run 45649176734). |
| 2 · Tests that pass alone (req 4, D3) | Done 2026-11-26 | **The rerun.** `BaselineCoordinator::rerun_tests_alone` (`baseline.rs`), called from `finish_verification` (`chat/verify.rs`) after `prepare_for_failures` completes (so also after a baseline card is answered, which re-enters `finish_verification`), for each failed check that has no isolated rerun since its latest run. It applies when the check's failing tests can be named (`failing_tests`) and its baseline in the task chain is a narrowed `Passed` covering all of them. It runs `targeted_command(check, current failing tests)` once at the check's directory in the user's checkout, through `propose_command_at` + `run_proposal(approved = false)` under the turn's cancel token, so the ordinary policy (auto-run, a rule, a session approval) decides. Before proposing, `classify_command_at` is asked: blocked or needs approval → recorded `skipped`, nothing proposed or run, no card. Exit 0 → every test passed alone; otherwise the run's findings are parsed and the tests not failing there passed alone, unless an error is not a named test failure (then none). Progress phases are ordinary tool/output phases **without** the `baseline` flag (it runs on the current files): "Checking whether the N failing tests of {check} pass when run alone", then "Run alone: P of N failing tests of {check} passed" / "Not run alone: …would need your approval" / "Run alone was cancelled: {check}" / "Could not run alone: {check}". Audit kind `verification_isolated_rerun`. **The event.** `VerificationEvent::IsolatedRerun` → `verification_isolated_rerun {taskId, check, tests, passedAlone, outcome}`; `passedAlone` omitted when empty; `outcome` is `IsolatedRerunOutcome` `ran` / `skipped` / `cancelled` / `unavailable`. Registered in `session.rs`'s event-type map and reader list (**deviation**: `session.rs` is not in this task's file list; two lines, needed for the event to persist and replay). Folded into `VerificationState.isolated_reruns: BTreeMap<CheckId, IsolatedRerun>`; a later `Check` of the same check clears its entry, so a rerun never vouches for a newer run. **Classification.** `provenance::without_tests_passing_alone(classification, passed_alone)`, applied in `record_post_patch_provenance` only for a `ran` rerun: on a `new_regression`, test findings named in `passed_alone` leave `introduced` (`findings` keep everything for the report); if no error is left, the class becomes `FailureProvenance::PassesAlone` (`passes_alone`) with nothing introduced. Other classes are untouched. `PassesAlone` added to `as_str`, `provenance_label` ("Passes when run alone"), `provenance_summary`, `provenance_action` (new `VerificationActionKind::ReviewOrderDependentTests` = `review_order_dependent_tests`, "Review the order-dependent tests"), `provenance_count` ("check(s) whose failing tests pass when run alone"), `build_partitions` ORDER (after `unchanged_failure`), the frozen `summary_count` ("failure(s) that pass(es) when run alone"; new, so no existing summary changes), `baseline_line` ("…passed when run alone, and on the current files too") and `compute_verdict`'s `not_caused_by_task` set (detail: "The failing tests pass when run alone, so they depend on the order they run in; no repair was attempted." when every not-caused check is `passes_alone`). `repair_targets` now hands a `new_regression` its `introduced` set when non-empty (equal to the whole result in every record written before this task), so a mixed check's repair receives only the remaining tests. **The gate.** `accepted_pre_existing_failure` delegates `passes_alone` to new `accepted_passes_alone`: current provenance `passes_alone`, nothing introduced, baseline `Passed`, and a `ran` rerun with a non-empty `passedAlone`. Explanation: "{check} still fails, but its failing tests `a`, `b` pass when run alone, before and after this task's changes; they fail only together with other tests, and the task did not cause it." Because `finish_verification`'s `only_pre_existing` test uses the same function, an all-`passes_alone` run settles `only_pre_existing_failures` through the gate (complete when nothing else blocks). The model-facing `summary()` for that outcome then reads "Only failures that were already there before this task remain: 1 failure that passes when run alone…"; left as is (`summary()` is frozen for existing shapes; Task 5 may note it). **Tests.** `repair_baseline` (fake shell gains `// flaky <name>`: fails in a whole run, passes with `--exact`): the 2026-11-16 shape (three fail, two pass alone → `new_regression`, only `tests::c` introduced and in the repair request, event records both lists, rerun ran in the checkout); all three pass alone (→ `passes_alone`, no repair with retry limit 2, outcome `only_pre_existing_failures`, verdict `not_caused_by_task`, partition label and baseline line, gate `acceptedFailures` naming the tests); rerun skipped with no card when it would need approval (classification as before); stop mid-rerun (→ `cancelled`, `new_regression`). Three existing pins updated for the extra rerun run. `repair_provenance`: mixed/all/other-class/empty cases of `without_tests_passing_alone`, repair target carries only the remainder, event wire shape and fold clearing. `closed_task_completion`: accepted naming the tests; a `skipped` rerun accepts nothing; a later run is not vouched for. `verification_verdict`: `passes_alone` verdict and detail. **Eval:** new deterministic scenario `verification_tests_pass_alone` (real `cargo test`; a seeded test passes only when run with `--exact`) asserts `passes_alone`, 0 repair targets, `review_order_dependent_tests`, `only_pre_existing_failures`, task `complete`; harness counts 66→67 and 65→66. **Finding for the owner and Task 5:** the scenario needs `require_approval_for_risky_commands=false`. With approval required and `cargo test` approved by card, the narrowed rerun is a different command that would need a card, so it is `skipped` and the failure stays `new_regression` — the 2026-11-16 symptom remains in that configuration, as D3 accepted ("Otherwise it is skipped"). A session approval of `cargo test` does not cover the narrowed command either (session approvals are exact). Worth stating in the user guide; widening is a policy change this task must not make. **Checks passed locally:** `scripts/quality-gate.sh fmt node lint typos deny`; `cargo clippy -p workspace-engine -p eval-harness --all-targets --locked -- -D warnings`; `cargo nextest run -p workspace-engine --test repair_baseline --test repair_provenance --test repair_targets --test verification_verdict --test closed_task_completion --test verification_loop --test plan_turn --lib` (1159 passed); `cargo nextest run -p eval-harness` (151 passed); `cargo nextest run -p desktop-shell -p damaian-cli` (392 passed; no shell change was needed, `json.rs` untouched); deterministic eval tier 67/67. Workspace clippy and tests left to CI. **For later tasks:** Task 3's grouping puts `passes_alone` acceptances under **Not caused by this task** like `pre_existing` (they arrive in `acceptedFailures`). Task 4 can key a Baseline-free "run alone" row on nothing yet: the rerun's phase carries no marker; if the UI needs one, add a flag the way Task 1 added `baseline`. Task 5 documents `verification_isolated_rerun` (`jq 'select(.type == "verification_isolated_rerun")'` over the session log), `passes_alone`, `review_order_dependent_tests` and the approval caveat above. The full seven-check gate passed in CI on 2026-11-26 (Quality run 45792917913). |
| 3 · A failed task explains itself (req 5, D2, D4) | Done 2026-11-30 | **Reason code.** `CompletionReasonCode::RequiredCheckCouldNotRun` (`required_check_could_not_run`) for `CheckOutcome::Environment` (explanation unchanged: "Required check {label} could not run: …"); a deferred check's `CommandEvidence::Exit(None)` (killed) stays `required_check_failed`, as before. Old reports keep `required_check_failed`; nothing rewrites them. No other code branched on `RequiredCheckFailed` (grep). **Grouping** (`task_control.rs`): `TaskReasonGroupKind` `fails` / `not_finished` / `open_work` / `not_caused_by_task`, labels "Fails", "Did not run or finish", "Work still open", "Not caused by this task"; `for_reason` is an exhaustive match, so a new code must be placed. `group_completion_reasons(report)` returns `TaskReasonGroup {kind, label, items}` in that order, empty groups dropped; items are the engine's explanation sentences; `acceptedFailures` fill `not_caused_by_task` (this covers Task 2's `passes_alone` acceptances). **Deviation:** D4 names three groups; `open_plan_steps`, `blocked_plan_steps` and `pending_decision` needed a home for `incomplete`, so a fourth, **Work still open**, was added. Waivers are not grouped (the user declined them); they stay in `waivers`. **`TaskControl`** gains `acceptedFailures`, `reasonGroups` (both omitted when empty) and `outcomeCard` (omitted when false), filled from the report for every session and worker control (`with_report_facts`). `outcomeCard` is true for an ordinary `incomplete` task and a `failed` task with a completion report (not a usage-unavailable or report-less failure, e.g. a provider error, which keeps "Task failed" / "The task did not complete."); `returned_task_control` clears it. **Failed control:** new `TaskControl::for_session_with_verification(task, report, outcome, verification)` (`for_session_with_outcome` passes `None`); `TaskControlService::session_control` and `ChatOrchestrator::task_control_for` pass the task's own last verification outcome from new `SessionStore::task_verification_outcome` (fold of that task's verification events; the verification turn that settles `failed` writes `verification_finished` under its own id, the same fact `continue_repair` checks). Headline "Task not verified: a check did not finish" when nothing is under Fails and something is under Did not run or finish, otherwise "Task failed: a check fails" (a verification settles `failed` only because a check failed). Primary **Continue task** (stream, `taskId`), detail "Continuing it carries the same plan and these reasons into a new run."; at `repair_limit_exhausted` no primary and detail "Repair reached its retry limit. Continue repair on the verification report tries one more repair." `incomplete`'s headline, detail and action are unchanged. **Live presentation:** `turn_presentation` gives `failed` `show_task_control: true` (it was false; `unknown_external_outcome` keeps false), and `turn_presentation_for` clears it when the control's `outcomeCard` is false. **Continue:** `SessionStore::continue_incomplete_task` accepts `incomplete` or `failed` (new `continuable_status`), with the same exact-report comparison under the lock, and refuses a `failed` task whose verification ended `repair_limit_exhausted` (one action per surface: the engine does not open the route the card does not offer). `ChatOrchestrator::continue_incomplete_task` mirrors the guard; refusals read "The task is no longer the newest incomplete task or failed task[, or its verification ended at the repair limit]" (the old substring is kept). New `continuation_prompt_for(status, …)` (`continuation_prompt` = incomplete): "Continue the task that failed." / "…ended incomplete.", then the facts under the group labels ("Fails:", "Did not run or finish:", …; accepted failures keep "Do not try to fix it as part of this task."), waivers under "Declined by you:". This changes the incomplete prompt's layout too (flat list → grouped); no test or eval pinned the old layout. Continuing still grants nothing. **Route and worker transport: no change needed, confirmed.** `run_continue_task_request_with` (`turn_api.rs`) filters on no status and passes the task id to the engine (only its doc comment changed); the worker's `TurnJob::ContinueTask` calls the same engine method. A worker's failed control still offers **Send message** (spec 57/99 own it), so a worker never posts `continue-task` for a failed task, though the engine would accept it. **Tests:** `closed_task_completion` `an_environment_failure_of_a_required_check_reads_could_not_run` (new code, group, an old report keeps its code); `tests/task_control.rs` (6): failed control with headline, three groups, `acceptedFailures`, Continue task and the JSON shape; not-verified headline; repair limit (no primary, detail, card, continue refused, nothing created); a failed task continues with the grouped prompt and its plan, a stale report is refused by the store and a second click by the orchestrator; `incomplete` uses the grouping; a report-less failure keeps its plain outcome. Desktop-shell `continuing_a_failed_task_through_the_route_and_refusing_a_stale_one` (continues; second click refused; repair limit refused). **Checks passed locally:** `scripts/quality-gate.sh fmt node lint typos deny`; `cargo clippy -p workspace-engine -p desktop-shell --all-targets --locked -- -D warnings`; `cargo nextest run -p workspace-engine --lib --test closed_task_completion --test task_control --test completion_settlement --test deferred_check_waiver --test verification_loop --test repair_baseline --test plan_turn --test crash_recovery` (1200 passed); `cargo nextest run -p desktop-shell` (391 passed); deterministic eval tier 67/67; `npm run specs:check`. Workspace clippy and tests left to CI. **For Task 4:** draw the Task outcome card when `taskControl.outcomeCard` is true (live: `turnPresentation.showTaskControl` already is, for a failed task with a report) — not when `primaryAction` exists, since the repair-limit card has none. Print `headline`, `detail`, then each `reasonGroups[]` as its `label` with its `items`; keep `waivers` as a separate list. `reasons` is still sent unchanged for other readers; don't group it in `app.js`. `renderTaskControlInto` currently returns early without `primaryAction`, and the reload path (`app.js` ~17287) calls it unconditionally for ordinary sessions. **For Task 5:** document `required_check_could_not_run`, the failed card's two headlines, and that Continue task now also continues a failed task (not at the repair limit). |
| 4 · Report card, Baseline tag, failed task card (req 3, 5, 6, D5, D6) | Not started | — |
| 5 · Documentation and close-out | Not started | — |

## Task 1 · Verdict and whose failure it is (req 1, 2, D1, D7)

- [x] `VerificationReport.verdict` (`kind`, `headline`, `detail`), computed
      once in `verification.rs` with D1's precedence. `render()` starts with
      the headline. `summary()` is unchanged.
- [x] D7's labels, summaries and count phrases in `provenance.rs`. Each
      `ProvenanceCheck` gets an engine `baseline` line ("Before this task's
      changes: …").
- [x] `VerificationReport.baselines` (`check`, `result`, `tests`, `label`)
      from the baselines `finish_verification` already reads. Baseline
      running and finished labels per D5, and a typed marker on the baseline
      progress phase (a `PhaseKind` or a flag; choose one and record it).
- [x] Update any test, eval assertion or CLI output that pins the old
      labels. The CLI prints the verdict through `render()`.
- [x] Engine tests: every verdict kind, precedence, `summary()` unchanged.

Files: `crates/workspace-engine/src/{verification.rs,provenance.rs,baseline.rs,chat/verify.rs}`,
`crates/desktop-shell/src/json.rs` if the report JSON needs it, and tests.
Checks: `cargo clippy -p workspace-engine -p desktop-shell -p damaian-cli --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test verification_loop --test repair_provenance --test repair_baseline --lib`;
`cargo nextest run -p desktop-shell -p damaian-cli`; the deterministic eval
tier.

## Task 2 · Tests that pass alone (req 4, D3)

- [x] **The rerun.** After a narrowed baseline records `Passed` for failing
      tests, run the same narrowed command once on the current tree, at the
      check's directory.
      - Run it only when the policy would run it without a card. Otherwise
        record it skipped.
      - It runs under the turn's cancel token. Stop records it cancelled and
        classifies as before.
- [x] **The event.** `verification_isolated_rerun {taskId, check, tests,
      passedAlone, outcome}`.
- [x] **Classification.** Findings that pass alone leave the introduced set.
      A check with none left is `FailureProvenance::PassesAlone`: not
      repair-eligible, with its label, summary, count phrase and action.
      Every exhaustive match is updated; let the compiler find them.
- [x] **The gate** accepts `passes_alone` into `acceptedFailures`, with an
      explanation naming the tests.
- [x] **Engine tests:** the three acceptance criteria for requirement 4
      (mixed, all-alone, skipped-for-approval) and a stop mid-rerun.
- [x] **Eval:** one deterministic scenario for the all-alone case.

Files: `crates/workspace-engine/src/{baseline.rs,provenance.rs,verification.rs,completion.rs,chat/verify.rs}`,
`crates/eval-harness/` (scenario and any exhaustive match), tests.
Checks: scoped clippy for each crate touched;
`cargo nextest run -p workspace-engine --test repair_baseline --test repair_provenance --test repair_targets --test closed_task_completion --test verification_loop --lib`;
`cargo nextest run -p eval-harness`; the deterministic eval tier.

## Task 3 · A failed task explains itself (req 5, D2, D4)

- [x] Add `CompletionReasonCode::RequiredCheckCouldNotRun` for
      `CheckOutcome::Environment`. Old reports keep `required_check_failed`.
- [x] `TaskControl` carries `acceptedFailures` and an engine grouping of
      reasons (**Fails**, **Did not run or finish**, **Not caused by this
      task**). Use the grouping for `incomplete` too.
- [x] `TaskControl` for `failed`:
      - the cause headline;
      - **Continue task** as its primary action, except when the
        verification ended `repair_limit_exhausted`. Then there is no
        primary, and the detail points to **Continue repair**.
- [x] `SessionStore::continue_incomplete_task` accepts `failed` with the
      same exact-report check. The continuation prompt names the grouped
      reasons. The route and the worker transport need no change; confirm
      this and record it.
- [x] Engine tests per the acceptance criteria. Desktop-shell route test: a
      failed task continues, and a stale report is refused.

Files: `crates/workspace-engine/src/{completion.rs,task_control.rs,session.rs}`,
the continue route in `crates/desktop-shell/src/` if it filters on status,
tests. Checks: scoped clippy;
`cargo nextest run -p workspace-engine --test closed_task_completion --lib`;
`cargo nextest run -p desktop-shell`.

## Task 4 · Report card, Baseline tag, failed task card (req 3, 5, 6, D5, D6)

- [ ] **Report card.** `createVerificationReportCard` shows the verdict
      headline and detail. The verdict is coloured by `kind` with existing
      state tokens (`--ok`, `--warn`, `--danger`); no new colour.
      - Today's rows move into one collapsed `createDisclosure` labelled
        with counts.
      - The baseline rows carry the Baseline tag.
      - **Continue repair** stays in the footer.
- [ ] **Baseline tag.** One `.baseline-tag` style. It is drawn on the
      running row (from the phase's typed marker), on a baseline check card,
      and on report baseline rows.
- [ ] **Task outcome card.** `renderTaskControlInto` draws a failed task's
      card, with or without a primary action, and its grouped reasons.
- [ ] **Repair turns and `ask_user`.** Check whether a repair turn offers
      `ask_user` (spec 113 requirement 4). Record the answer in this row. If
      it does not, record it as an observation; do not widen this task.
- [ ] **Documentation in the same task:** `docs/UI_STYLE_GUIDE.md` (verdict
      card, Baseline tag) and `docs/ui-style-guide.html` specimens.
- [ ] Desktop-shell `app_js_…` tests, then a manual check in the running app
      per the acceptance criteria. Measure the card's height before and
      after, and record both numbers.

Files: `crates/desktop-shell/static/{app.js,style.css}`,
`docs/UI_STYLE_GUIDE.md`, `docs/ui-style-guide.html`, desktop-shell tests.
Checks: `scripts/quality-gate.sh fmt node lint typos deny`;
`cargo clippy -p desktop-shell --all-targets --locked -- -D warnings`;
`cargo nextest run -p desktop-shell`.

## Task 5 · Documentation and close-out

- [ ] **`USER_GUIDE.md` (Verification, Task incomplete):** the verdict, the
      Baseline tag, "passes when run alone", and the failed task's card with
      Continue task.
- [ ] **`TROUBLESHOOTING.md`:**
      - `verification_isolated_rerun` and `passes_alone`, with a `jq` over
        the session log;
      - `required_check_could_not_run`;
      - why a failure can read "not caused by this task".
- [ ] **Spec 102:** a dated note that its deferred flake classification is
      covered for narrowed Rust test baselines by this spec.
- [ ] **Spec 109:** a dated note on D3 (narrowed baselines and tests that pass
      alone).
- [ ] **Close-out per AGENTS.md:**
      - Status, this header, and the README row;
      - *What to build next*;
      - remove the CHANGELOG *Unreleased* line;
      - update the `Depends on:` lines that name #114.

Checks: `scripts/quality-gate.sh fmt node lint typos deny`;
`npm run specs:check -- --strict`.
