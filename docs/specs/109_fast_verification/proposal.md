# Feature Spec: Fast Verification

Status: Done 2026-11-25 (started 2026-11-11; Tasks 1–9 in [tasks.md](tasks.md); the live
measurement of the spec 33 Task 1 shape was not taken, see §4)
Order: 109 of 109
Plan: none. Written from the owner's spec 33 Task 1 run on Damaian v0.69.0
(2026-11-11); the code survey and decisions are in [context.md](context.md).
Depends on: [#102](../102_repair_provenance_and_stagnation.md) (baselines and
provenance), [#105](../105_structured_plan_checks/proposal.md) (structured plan
checks), [#107](../107_visible_waiting_and_working/proposal.md) (Done 2026-11-11; per-change
verification for continuing turns, baseline progress) — all built or in
progress with the parts this spec changes already on main; **nothing here is
unbuilt, so this spec is ready to start**.

## 1. Motivation

Damaian's own repository is large enough to show the cost of verification as it
works today. For one 51-line patch to `config.rs` in spec 33 Task 1 the owner
waited through:

1. a pre-apply baseline: `cargo test` at the repository root (compiling every
   crate, including the desktop app) and again in `crates/workspace-engine`,
   several minutes, behind an approval card;
2. after applying, the crate's whole `cargo test` again — a few more minutes,
   behind another approval card — although the plan Damaian had just proposed
   carried a scoped required check (`cargo nextest run -p workspace-engine
   --test permission_profiles --test foundation`);
3. the same per-patch check after every later patch, and the full floor once
   more at the end.

The owner's verdict: "You wait several minutes for all the tests to run to get
a baseline and then a couple of minutes later Damaian wants to run it again.
A user will just close it and say it is broken."

Correctness does not need most of this. A baseline matters only when a check
fails afterwards; a scoped check the plan declared is the right per-change
signal; an approval for `cargo test` does not need asking again for the same
check in the same task; and a result for an unchanged tree is already known.

## 2. Requirements

1. **Baseline on failure, not before the patch.** A patch is applied without a
   pre-apply baseline. Only when a check run after it fails is a baseline taken,
   on the pre-patch tree, and only for that check. Provenance classification
   (spec 102) is unchanged in meaning: the same `CheckBaseline` values feed the
   same `classify`. Both runs count as a check, whatever the command is
   (corrected 2027-01-01): a `grep` counted as exploration in the baseline only,
   which left no finding there, so an unchanged failure looked `worsened` and
   the finished task failed.
2. **Rerun only what failed.** Where the check's findings name individual tests
   (Rust test and nextest output today), the failure-time baseline reruns just
   those tests on the pre-patch tree. Other checks rerun whole.
3. **Scoped checks per change.** After a patch, the per-change verification
   uses the plan's scoped required check for the root the patch touched when the
   plan declares one; the detected root check remains the completion floor and
   runs once when the task ends (spec 101/105 R15–R16, spec 107 D3).
4. **Approve for this session** (owner, 2026-11-11, revised 2026-11-12: "we
   can add approve for this session option that user can pick as additional
   option on the approve button, but only if it is a read only command"). The
   approve button of a command, check or baseline card gets a second choice,
   **Approve for this session**, offered only for a command that does not
   change the repository (context D5 defines it). Choosing it approves that
   exact command in that exact directory for the rest of the session; later
   proposals of it run without a card. It is never an "always allow", never
   covers another command, directory or session, and is checked after every run
   it covers: a run that changed the repository revokes it. Which commands
   qualify does not depend on a list of languages or tools (owner: "it is not a
   definite list"): it follows from why the policy asks and from what each run
   is seen to do. The user can admit more with their own command rules (spec
   111); a repository cannot.
5. **Reuse known results.** A check whose recorded run covered exactly the
   current tree (same file hashes and mutation generation) is not run again; the
   recorded result is used and shown as reused.
6. **Visible while it runs.** Every check or baseline that runs shows a clear
   running state on its card, in the turn's status line and in the composer line
   (OBSERVATIONS 89): "Running cargo test (crates/workspace-engine) · 1m 12s",
   with **Cancel**.

7. **The user can stop anything that is running** (decided by the owner,
   2026-11-11). Every running action has a visible **Stop**: a model call, a
   command, a check (per-change or completion), a baseline, a hook, an MCP call,
   a browser diagnostic. Stopping is always allowed, even when the action has
   side effects and stopping it mid-way may leave its outcome unknown: the
   action's process group is ended, its outcome is recorded as **unknown** with
   the existing side-effecting marker (spec 17), nothing is retried
   automatically, and the turn ends at that point with a report saying what was
   stopped. Evidence: on 2026-11-11 the owner could not stop a post-apply
   `cargo test` of the whole crate (run for a one-line import patch) because
   only baselines had **Cancel**.

8. **Every ecosystem gets verified** (owner, 2026-11-12: "it is not a definite
   list"). A project whose files Damaian detects no check for is verified by
   the checks its approved plan names (found in the repository's own CI files,
   build targets or README) and by checks the user configures for it, not left
   at "no checks available".

9. **Every change is compiled at once** (owner, 2026-11-13: "write up the
   compile check"). Deferring a step's tests to the end of the step (D4) left
   the model with no compiler feedback at all while it worked: in the spec 33
   Task 1 restart, nine patches over two hours went in without one build, and
   the tree had seven compile errors the model did not know about. After every
   applied change, a fast **build check** for the root the change touched runs
   — compile only, no tests — and a failure goes straight back to the model as
   "your change does not build", with the compiler's errors. Which command is
   the build check is named by the plan (the model knows the project), with a
   fast path where Damaian detects the project; never from a list of languages
   (context D10). A build check is feedback, never evidence: it does not
   satisfy a required check, does not take a baseline, and does not change what
   the completion gate requires.

## 3. Non-goals

- Changing what the completion gate requires or how provenance is classified.
- Running checks without the command policy's approval where the policy asks.
- Test-impact analysis beyond the plan's declared scoped checks.
- Non-Rust targeted reruns (they rerun the whole check; a later spec may add
  parsers).

## 4. Acceptance criteria

- A planned task with a scoped required check applies its first patch with no
  baseline card; the per-change check is the scoped one; a passing run raises
  no baseline at all (engine test and a deterministic eval scenario).
- A failing per-change check triggers a baseline of only that check on the
  pre-patch tree; for a Rust test failure only the failing tests rerun; the
  provenance matches what the old pre-apply baseline would have produced for the
  same fixtures (pre-existing, introduced, worsened, unchanged).
- A second run of the same check in the same task asks no approval; a different
  command or directory still asks; a new task asks again.
- An unchanged tree reuses the recorded result.
- After every applied patch in a planned task, the step's build check runs
  before anything else; a build failure reaches the model in the same turn with
  the compiler's errors and no baseline; a passing build is shown as "builds"
  and is never counted as a required check's evidence (engine test, and a
  deterministic eval scenario whose second patch breaks the build).
- On Damaian's own repository, the spec 33 Task 1 shape (one small engine patch)
  costs one scoped check run per patch and one floor run at the end — measured
  and recorded in tasks.md against the 2026-11-11 run.
  *Open at close-out (2026-11-25):* the live run needs the app and a real model
  provider and was not taken; the shape is proved by deterministic tests (Task
  7's progress row names them), and the live numbers are owed on the next spec
  33 run.
- `USER_GUIDE.md` and `TROUBLESHOOTING.md` describe the new flow.
