//! The plan a turn works through, and the evidence that says a step is done.
//!
//! See `docs/specs/21_task_plan_progress_and_budget/proposal.md`. This module
//! is pure — no session, no model, no filesystem — because the rules in it
//! *are* requirement 6, and a rule worth stating is worth testing without a
//! turn built around it.
//!
//! A plan belongs to one task, and a task is one turn
//! (`context.md` §3.1), so a step here is a step of the agent loop rather than
//! a stage of a multi-turn project.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::command_purpose::CommandPurpose;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Pending,
    InProgress,
    Completed,
    Blocked,
    Skipped,
}

impl StepStatus {
    /// Whether this step's outcome is already settled.
    ///
    /// `Blocked` counts: the step is not going to finish, and treating it as
    /// still open would let a plan whose prerequisite failed look like one
    /// still making progress. What a settled step mainly earns is protection —
    /// a plan revision may not delete one, because its evidence is tied to a
    /// state of the repository (§5.5).
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Completed | Self::Blocked | Self::Skipped)
    }
}

/// A file a patch wrote, and the hash of what landed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchedFile {
    pub path: String,
    /// What was actually written, which for a partial-hunk accept differs from
    /// the proposal's own `new_hash` — see `patch_engine.rs`, `applied_hash`.
    /// Recording the proposal's hash instead would claim the repository is in
    /// a state it is not.
    pub applied_hash: String,
}

/// Something Damaian observed itself.
///
/// There is deliberately no `ModelAsserted` variant. Requirement 6 exists
/// because the model's claim is precisely what must not count, and a variant
/// carrying one would let a step be marked complete by assertion through a
/// type whose whole purpose is to mean the opposite.
///
/// Every variant carries the **value** it observed, not only a reference to
/// where the value is stored. A `CommandExecution` id reaches the audit log and
/// nowhere else, and the audit log expires on `audit_retention_days`, so a plan
/// read back afterwards would rest on a pointer to nothing. `marker_id` is
/// spec 17's marker, which lives in the session log beside this very event; it
/// is the breadcrumb, and the exit code is the evidence. See `context.md` §3.5
/// before normalising the value away in favour of the reference.
///
/// `#[non_exhaustive]` so a new kind is not a breaking change for the shell.
/// `Findings` joined this way once spec 22 produced the finding ids it holds
/// (`context.md` §3.6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[non_exhaustive]
pub enum Evidence {
    /// A command ran and exited.
    ///
    /// `exit_code` is `None` when the command was killed or signalled. That is
    /// not a zero and must never be read as one.
    ///
    /// `purpose` says what the command was for (spec 63 §5.3). It is recorded
    /// so the status rule can tell a failed check from a search that found
    /// nothing. An event written before spec 63 has no `purpose` and reads as
    /// `Other`, which is the rule it was judged by when it was written.
    #[serde(rename_all = "camelCase")]
    CommandExit {
        marker_id: String,
        exit_code: Option<i32>,
        #[serde(default)]
        purpose: CommandPurpose,
        /// SHA-256 of the exact command text, so a later run of the same
        /// command can be recognised (spec 21 §5.3) without the text itself,
        /// which may hold a secret, reaching the plan. `None` for events
        /// written before it existed and for checks that are not a command
        /// line; those are judged one exit at a time, as they always were.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command_hash: Option<String>,
        /// The repository-relative directory the command ran in, normalized
        /// like `CheckId`: `/` separators, and `""` for the repository root.
        /// Written since spec 105's 2026-11-04 review fix. An event written
        /// before it reads as the root, which is the directory the pre-fix
        /// gate assumed; it is also `""` for evidence that is not a command
        /// line, whose `command_hash` is `None` and therefore matches nothing.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        working_directory: String,
    },
    /// The user declined a command the model proposed.
    ///
    /// Recorded since the spec 105 review fix R8 so a required check deferred
    /// to its plan step can be waived: the declined command runs as an ordinary
    /// `run_command`, so it produces no `CheckRun` with
    /// [`crate::verification::SkipReason::DeclinedByUser`]. The identity is the
    /// same as [`Self::CommandExit`] — command hash plus repository-relative
    /// directory — and only an explicit user decline creates it. A policy
    /// refusal, a timeout or the model choosing not to run the command is not a
    /// waiver and records nothing here.
    ///
    /// The variant is neutral for step status: declining a check does not make
    /// the step's work fail. The completion gate reads it as a named waiver.
    #[serde(rename_all = "camelCase")]
    CommandDeclined {
        /// The stored command proposal the user declined, for tracing.
        #[serde(default)]
        proposal_id: String,
        /// SHA-256 of the proposed command text, exactly as
        /// [`Self::CommandExit`] records it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command_hash: Option<String>,
        /// The repository-relative directory the proposal would have run in,
        /// normalized like a [`crate::verification::CheckId`] directory.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        working_directory: String,
    },
    /// A patch was applied, with the hash actually written per file.
    #[serde(rename_all = "camelCase")]
    PatchApplied {
        marker_id: String,
        files: Vec<PatchedFile>,
    },
    /// A file was read, with its hash at read time. The weakest evidence here,
    /// and deliberately still evidence: it says the step looked at a known
    /// version of a known file rather than at nothing.
    FileRead { path: String, hash: String },
    /// The user accepted the step as done although a command it ran failed.
    ///
    /// Only the user's own click writes it, never the model or a tool call. It
    /// settles the failures recorded before it and none after it, and the step
    /// is reported as accepted, never as confirmed.
    AcceptedByUser {},
    /// A check of this step fails, but it failed the same way before the task:
    /// the engine ran it on both states and compared them.
    ///
    /// It settles that command's failures recorded before it and none after it.
    /// It confirms nothing, and the completion gate judges a required check by
    /// the comparison itself, not by this.
    #[serde(rename_all = "camelCase")]
    FailedBeforeTask { command_hash: String },
    /// The findings a check produced (spec 22): ids into the session log,
    /// and how many were `Error` at the time. Recorded beside the
    /// `CommandExit` it explains. It never decides the step's status, because
    /// the exit code does, and a step that set out to find problems must not be
    /// blocked for finding them (spec 22 `context.md` §13.3).
    Findings { refs: Vec<String>, failing: usize },
}

/// The current [`PlannedCheck`] wire format. A plan written with a later
/// version can be detected rather than silently misread as the current shape.
///
/// Version 2 (spec 109 D10) is the plan format in which a step may also carry
/// a [`PlanStep::build`] check. The check's own fields are unchanged, so a
/// version 1 check reads exactly as before and a plan written before version 2
/// simply has no build check on any step.
pub const PLANNED_CHECK_VERSION: u32 = 2;

/// A structured check a plan step requires (spec 105).
///
/// Plan-level data: the command, the repository-relative directory it runs in,
/// why it is required, and whether it must pass before the task may complete.
/// It is deliberately **not** a runtime classification — `purpose` here says
/// why the check is required and is shown on the review card, distinct from the
/// runtime [`CommandPurpose`] that says what a run command was for
/// (context.md §7).
///
/// Its identity is `verification::CheckId`: `command` plus `working_directory`,
/// where the empty directory is the repository root. Nothing in this type
/// authorises the command to run; it only records what the approved plan
/// requires, and each check still follows command policy when it is reached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedCheck {
    /// The plan-check format this was written with.
    #[serde(default = "default_planned_check_version")]
    pub version: u32,
    pub command: String,
    /// Repository-relative directory; the empty string is the repository root,
    /// matching `CheckId`'s convention.
    #[serde(default)]
    pub working_directory: String,
    /// Why the check is required, e.g. "validates the final tree".
    pub purpose: String,
    /// Whether the task may not complete until this check has current passing
    /// evidence. The model proposes `true`; the user may change it on the
    /// review card before approval.
    #[serde(default = "default_true")]
    pub required: bool,
}

fn default_planned_check_version() -> u32 {
    PLANNED_CHECK_VERSION
}

fn default_true() -> bool {
    true
}

/// The repository-relative directory a planned check names, in the form a
/// [`crate::verification::CheckId`] uses: `""` is the repository root, `/` is
/// the separator, and a leading `./` or trailing `/` is gone.
///
/// Built on [`crate::command_policy::relative_location`]'s lexical
/// normalization, which is also how a discovered check's directory is formed,
/// so the plan and the evidence compare as one identity. A relative path is
/// resolved against `repository_root`; an absolute one is used as it is.
/// `None` means the path is outside the repository — absolute, or escaping it
/// with `..` — and the caller must refuse rather than guess.
pub fn normalize_planned_check_directory(
    repository_root: &Path,
    working_directory: &str,
) -> Option<String> {
    let requested = working_directory.trim();
    let resolved = if Path::new(requested).is_absolute() {
        PathBuf::from(requested)
    } else {
        repository_root.join(requested)
    };
    crate::command_policy::relative_location(repository_root, &resolved)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanStep {
    pub id: String,
    pub title: String,
    pub detail: Option<String>,
    pub status: StepStatus,
    /// Recorded so a step whose prerequisite failed can be blocked. Not a
    /// dependency solver: nothing here reorders or optimises a plan (§4).
    pub depends_on: Vec<String>,
    pub started_at_ms: Option<u128>,
    pub completed_at_ms: Option<u128>,
    /// Empty is meaningful, not missing: the step is done as far as the plan is
    /// concerned and nothing observable confirms it. The completion report says
    /// so rather than hiding it — see [`PlanStep::is_unverified`].
    pub evidence: Vec<Evidence>,
    /// A structured required check for this step (spec 105). Authoritative only
    /// once the plan is approved; `None` for historical steps and for the
    /// verification steps the loop itself adds. Omitted from the wire when
    /// absent, so a plan whose steps carry no check keeps the pre-spec shape
    /// (context.md §10).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<PlannedCheck>,
    /// A fast compile or type-check command for this step (spec 109 D10): run
    /// after every change the step makes, before anything else verifies it,
    /// so a change that does not build reaches the model at once. It is
    /// feedback, never evidence: it satisfies no required check, takes no
    /// baseline and changes nothing the completion gate requires, so its
    /// `required` flag means nothing and is stored `false`. Omitted from the
    /// wire when absent; a plan written before plan format version 2 has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<PlannedCheck>,
}

impl PlanStep {
    /// Completed with nothing observable behind it — requirement 6's second
    /// sentence, and what the completion report prints as "completed
    /// unverified". Helper commands that failed are observed but confirm
    /// nothing, so a step with only those behind it is unverified too.
    ///
    /// A `Blocked` step is deliberately **not** unverified. It is not completed
    /// at all, and reporting it as completed-unverified would turn a failure
    /// into a soft pass, which is precisely the laundering §5.3 forbids.
    pub fn is_unverified(&self) -> bool {
        self.status == StepStatus::Completed && !self.evidence.iter().any(confirms)
    }

    /// Closed by the user's word, not by what Damaian observed.
    pub fn is_accepted_by_user(&self) -> bool {
        self.status == StepStatus::Completed && self.evidence.contains(&Evidence::AcceptedByUser {})
    }
}

/// What the work is about, as distinct from which stage of the agent loop is
/// executing.
///
/// Deliberately **not** an extension of `chat::PhaseKind`
/// (`Context`/`Model`/`Tool`/`Finalizing`), which drives the spinner. Those are
/// orthogonal axes: a `PhaseKind::Model` occurs during every one of these six,
/// and merging them would produce a type whose variants are not mutually
/// exclusive. See `context.md` §3.7.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskPhase {
    Understanding,
    Planning,
    Editing,
    Validating,
    Reviewing,
    Complete,
}

/// Requirement 6's rule, mechanically.
///
/// The model does not appear in this function's inputs. That is the whole
/// design: a step's status is derived from what Damaian observed, so there is
/// no code path by which "the model said it was done" becomes `Completed`.
///
/// Empty evidence completes the step. A step like "understand the existing
/// retry logic" genuinely has nothing observable behind it, and forcing a fake
/// observation would be worse than admitting the gap —
/// [`PlanStep::is_unverified`] is how the completion report admits it.
///
/// Only a check blocks: a command recognised as one, or `check`, the one the
/// step itself declares. A helper the model wrote on the way, such as a
/// measuring script, says nothing about the step when it fails; blocking on it
/// kept finished steps open until a mistyped command succeeded word for word
/// (found in a session on 2026-12-31). [`failed_helper_evidence`] names those.
///
/// Only the latest run of a command decides. Evidence is in the order it was
/// observed, so an exit followed by another run of the same command is
/// superseded: a check that failed, was fixed and then passed is a step that
/// succeeded, and one that passed and then failed is not. "The same command"
/// is the exact text, by hash; a different command passing says nothing about
/// the one that failed, so it clears nothing.
///
/// The user can also settle a failure by accepting the step
/// ([`Evidence::AcceptedByUser`]); what fails after that blocks again. So can
/// the engine, when the check failed the same way before the task
/// ([`Evidence::FailedBeforeTask`]).
pub fn status_from_evidence(evidence: &[Evidence], check: Option<&PlannedCheck>) -> StepStatus {
    if blocking_evidence(evidence, check).is_empty() {
        StepStatus::Completed
    } else {
        StepStatus::Blocked
    }
}

/// The observations that keep a step blocked, by [`status_from_evidence`]'s
/// rule.
pub fn blocking_evidence<'a>(
    evidence: &'a [Evidence],
    check: Option<&PlannedCheck>,
) -> Vec<&'a Evidence> {
    let mut failed = standing_failures(evidence);
    failed.retain(|item| is_check(item, check));
    failed
}

/// The failed commands that do not block the step: neither a check nor a
/// look-around. They are still said out loud, because the model may have
/// needed one of them.
pub fn failed_helper_evidence<'a>(
    evidence: &'a [Evidence],
    check: Option<&PlannedCheck>,
) -> Vec<&'a Evidence> {
    let mut failed = standing_failures(evidence);
    failed.retain(|item| !is_check(item, check));
    failed
}

fn is_check(evidence: &Evidence, check: Option<&PlannedCheck>) -> bool {
    matches!(
        evidence,
        Evidence::CommandExit {
            purpose: CommandPurpose::Check,
            ..
        }
    ) || check.is_some_and(|check| {
        let check = crate::verification::CheckId::new(
            check.working_directory.as_str(),
            check.command.as_str(),
        );
        crate::completion::evidence_answers_check(evidence, &check)
    })
}

/// Whether an observation stands behind the step's work. A helper that failed
/// does not, and findings only explain the command beside them.
fn confirms(evidence: &Evidence) -> bool {
    match evidence {
        Evidence::CommandExit {
            purpose: CommandPurpose::Other | CommandPurpose::Check,
            exit_code,
            ..
        } => *exit_code == Some(0),
        Evidence::Findings { .. } | Evidence::FailedBeforeTask { .. } => false,
        Evidence::CommandExit { .. }
        | Evidence::CommandDeclined { .. }
        | Evidence::PatchApplied { .. }
        | Evidence::FileRead { .. }
        | Evidence::AcceptedByUser {} => true,
    }
}

/// Every command whose latest run failed since the user last accepted the
/// step, look-arounds left out.
fn standing_failures(evidence: &[Evidence]) -> Vec<&Evidence> {
    let accepted = evidence
        .iter()
        .rposition(|item| matches!(item, Evidence::AcceptedByUser {}))
        .map_or(0, |index| index + 1);
    let evidence = &evidence[accepted..];
    let superseded = |index: usize| match &evidence[index] {
        Evidence::CommandExit {
            command_hash: Some(hash),
            ..
        } => evidence[index + 1..].iter().any(|later| match later {
            Evidence::CommandExit {
                command_hash: Some(later),
                ..
            }
            | Evidence::FailedBeforeTask {
                command_hash: later,
            } => later == hash,
            _ => false,
        }),
        _ => false,
    };
    let failed = |index: usize, item: &Evidence| match item {
        _ if superseded(index) => false,
        // `Some(0)` and nothing else. `None` means the command was killed or
        // signalled, so nothing is known — and "nothing is known" is not "it
        // passed". Writing this as `matches!(code, Some(c) if *c != 0)` would
        // let `None` fall through as success, which is the same defect as an
        // `unwrap_or(0)` wearing different clothes.
        //
        // Except for exploration (spec 63 §5.3). A `grep` that matched nothing
        // or an `ls` of a missing path is an answer, not a failed step, so its
        // exit is kept as evidence and decides nothing. That includes `None`:
        // a killed or timed-out look-around says nothing about whether the
        // step's work succeeded.
        Evidence::CommandExit {
            purpose: CommandPurpose::Exploration,
            ..
        } => false,
        Evidence::CommandExit { exit_code, .. } => *exit_code != Some(0),
        // Neither of the first two has a failure mode to encode: a patch that
        // did not apply returns an error and produces no evidence, and a file
        // that could not be read produces none either. Findings link a step to
        // what a check found, but the exit code beside them decides (spec 22
        // `context.md` §13.3). A declined command says the user chose not to
        // run it; it neither succeeded nor failed the step (spec 105 R8).
        Evidence::PatchApplied { .. }
        | Evidence::FileRead { .. }
        | Evidence::Findings { .. }
        | Evidence::CommandDeclined { .. }
        | Evidence::FailedBeforeTask { .. }
        | Evidence::AcceptedByUser {} => false,
    };
    evidence
        .iter()
        .enumerate()
        .filter(|(index, item)| failed(*index, item))
        .map(|(_, item)| item)
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskPlan {
    pub task_id: String,
    pub created_at_ms: u128,
    pub steps: Vec<PlanStep>,
}

impl TaskPlan {
    pub fn new(task_id: impl Into<String>, created_at_ms: u128) -> Self {
        Self {
            task_id: task_id.into(),
            created_at_ms,
            steps: Vec::new(),
        }
    }

    /// Requirement 2, as a question rather than an invariant enforced in a
    /// setter.
    ///
    /// A setter could only guard the writes it sees; a plan is replayed from an
    /// append-only log, and the violation that matters is one that shows up in
    /// the *replayed* plan after a crash or an out-of-order append. So the
    /// panel and the tests both ask the assembled plan, which is where the
    /// answer is load-bearing.
    pub fn violates_single_in_progress(&self) -> bool {
        self.steps
            .iter()
            .filter(|step| step.status == StepStatus::InProgress)
            .count()
            > 1
    }

    /// The steps whose outcome is still open: `Pending` or `InProgress`, in
    /// plan order. `Blocked` is terminal for this purpose (#21 already stops
    /// the handoff and tells the model), so it is not open.
    ///
    /// This is the reminder/handoff set (spec 66 §5.1). The completion gate
    /// uses it for `open_plan_steps` and reports a `Blocked` step separately as
    /// `blocked_plan_steps`: settlement is not completion (spec 101, R1).
    pub fn open_steps(&self) -> Vec<&PlanStep> {
        self.steps
            .iter()
            .filter(|step| !step.status.is_terminal())
            .collect()
    }

    /// The current mutation-batch generation (spec 105 §4).
    ///
    /// Derived from the primary plan steps' boundaries, never stored: a stored
    /// counter would be a second source of truth that can disagree with the
    /// plan after recovery, and the boundaries are already durable in the log.
    /// A primary step is one the worker works through in order (`step_N`); the
    /// verification loop's own `verify_*` steps are secondary and never advance
    /// the batch. The generation is the number of primary steps that have left
    /// `Pending` (begun), minus one, so the first step is generation 0 and each
    /// later step advances it by one. A task with no plan, or with no primary
    /// step, reads as generation 0 — the same value historical plans carry.
    pub fn mutation_generation(&self) -> u32 {
        self.steps
            .iter()
            .filter(|step| !step.id.starts_with("verify_"))
            .filter(|step| step.status != StepStatus::Pending)
            .count()
            .saturating_sub(1) as u32
    }

    /// Requirement 3's phase, **derived** from step state and never stored.
    ///
    /// §5.1: derived rather than set independently, so the phase cannot say
    /// "validating" while every validation step is still pending. There is no
    /// setter, and that is the design — a stored phase is a second source of
    /// truth that can disagree with the first.
    ///
    /// `awaiting_review` is passed in because it is the one phase a plan cannot
    /// see for itself: a patch waiting on a human is a fact about the *task*,
    /// not about its steps. Guessing it from the steps would mean inventing it;
    /// taking it as an argument makes the dependency visible at every call site.
    ///
    /// The rule, in precedence order:
    ///
    /// 1. Every step terminal (`Completed` or `Skipped`) → `Complete`. A
    ///    `Blocked` step is *not* terminal here: work that failed is work
    ///    outstanding, and §5.6 requires the summary never to say "complete"
    ///    for a plan holding one.
    /// 2. `awaiting_review` → `Reviewing`. Ranked below completion because a
    ///    finished plan has no work left for a review to gate.
    /// 3. Otherwise the **newest** evidence anywhere in the plan, in step
    ///    order: a command → `Validating`, an applied patch → `Editing`, a file
    ///    read → `Understanding`.
    /// 4. Work started but nothing observed yet → `Understanding`.
    /// 5. No steps at all → `Planning`.
    ///
    /// Newest rather than "any", because "any" pins the phase to whatever the
    /// turn did first: a step that read a file and then ran a check is
    /// validating, not understanding.
    ///
    /// Two honest limits, recorded in proposal §7 rather than hidden:
    /// `Planning` is nearly unreachable, because a plan is created with its
    /// first step already open in the same event; and `Editing` cannot be
    /// reached until `Evidence::PatchApplied` can be attached, which needs the
    /// cross-turn continuation from the resume work — a patch is applied after
    /// the turn that proposed it has ended.
    pub fn phase(&self, awaiting_review: bool) -> TaskPhase {
        if self.steps.is_empty() {
            return TaskPhase::Planning;
        }
        let all_terminal = self
            .steps
            .iter()
            .all(|step| matches!(step.status, StepStatus::Completed | StepStatus::Skipped));
        if all_terminal {
            return TaskPhase::Complete;
        }
        if awaiting_review {
            return TaskPhase::Reviewing;
        }
        match self
            .steps
            .iter()
            .flat_map(|step| step.evidence.iter())
            .next_back()
        {
            Some(
                Evidence::CommandExit { .. }
                | Evidence::CommandDeclined { .. }
                | Evidence::Findings { .. }
                | Evidence::FailedBeforeTask { .. }
                | Evidence::AcceptedByUser {},
            ) => TaskPhase::Validating,
            Some(Evidence::PatchApplied { .. }) => TaskPhase::Editing,
            Some(Evidence::FileRead { .. }) | None => TaskPhase::Understanding,
        }
    }

    /// What to tell the user this plan came to (§5.6).
    pub fn report(&self) -> PlanReport {
        let steps: Vec<ReportedStep> = self
            .steps
            .iter()
            .map(|step| ReportedStep {
                id: step.id.clone(),
                title: step.title.clone(),
                outcome: StepOutcome::of(step),
            })
            .collect();
        let count =
            |wanted: StepOutcome| steps.iter().filter(|step| step.outcome == wanted).count();
        let verified = count(StepOutcome::Verified);
        let unverified = count(StepOutcome::Unverified);
        let blocked = count(StepOutcome::Blocked);
        let skipped = count(StepOutcome::Skipped);
        let outstanding = count(StepOutcome::Outstanding);
        PlanReport {
            // A plan with no steps is not complete. "All zero steps finished"
            // is true and useless: it would make an empty plan the
            // best-looking outcome in the report.
            is_complete: !steps.is_empty() && blocked == 0 && outstanding == 0,
            verified,
            unverified,
            accepted: count(StepOutcome::Accepted),
            blocked,
            skipped,
            outstanding,
            steps,
        }
    }
}

/// What became of one step, as the completion report puts it.
///
/// Four terminal outcomes plus `Outstanding`, which is not an outcome at all
/// but the absence of one — a turn can end with a step still open (a token
/// stop, the stop button, a plan held for review), and reporting that step
/// beside the finished ones would claim it reached somewhere it has not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepOutcome {
    /// Completed, with evidence behind it.
    Verified,
    /// Completed, with nothing observable behind it. Said out loud rather than
    /// folded into `Verified`: requirement 6's whole point is that "the model
    /// said it was done" is not confirmation.
    Unverified,
    /// Completed because the user accepted it although a command failed.
    Accepted,
    Blocked,
    Skipped,
    /// Still pending or in progress when the turn ended.
    Outstanding,
}

impl StepOutcome {
    pub fn of(step: &PlanStep) -> Self {
        match step.status {
            StepStatus::Completed if step.is_unverified() => Self::Unverified,
            StepStatus::Completed if step.is_accepted_by_user() => Self::Accepted,
            StepStatus::Completed => Self::Verified,
            StepStatus::Blocked => Self::Blocked,
            StepStatus::Skipped => Self::Skipped,
            StepStatus::Pending | StepStatus::InProgress => Self::Outstanding,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Unverified => "unverified",
            Self::Accepted => "accepted",
            Self::Blocked => "blocked",
            Self::Skipped => "skipped",
            Self::Outstanding => "outstanding",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportedStep {
    pub id: String,
    pub title: String,
    pub outcome: StepOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanReport {
    pub steps: Vec<ReportedStep>,
    pub is_complete: bool,
    pub verified: usize,
    pub unverified: usize,
    #[serde(default)]
    pub accepted: usize,
    pub blocked: usize,
    pub skipped: usize,
    pub outstanding: usize,
}

impl PlanReport {
    /// One line for the top of the panel.
    ///
    /// Written here rather than in the UI so there is one place that decides
    /// what a plan "came to" — a second wording in the frontend is how the
    /// panel and the report start disagreeing about the same plan.
    ///
    /// The word "complete" appears only when
    /// [`Self::is_complete`] holds. An unverified step does not withhold it —
    /// the step did finish — but the count is always named, because a plan
    /// reported as complete with three unverified steps and one reported as
    /// complete with none are different results.
    ///
    /// `active` is whether a turn is still running (spec 66 §5.4). With open
    /// steps and no turn, the summary says the turn ended with them not marked
    /// done rather than only that they are outstanding: the difference is
    /// whether the user is waiting for something. The blocked and finished
    /// counts still follow, so the new sentence never hides a failure. With no
    /// open steps the wording is the same either way.
    pub fn summary(&self, active: bool) -> String {
        if self.steps.is_empty() {
            return "No steps planned.".to_string();
        }
        let mut parts = Vec::new();
        if self.is_complete {
            parts.push(format!(
                "{} complete",
                pluralise(self.verified + self.unverified + self.accepted, "step")
            ));
        } else {
            if !active && self.outstanding > 0 {
                parts.push(format!(
                    "Turn ended with {} not marked done",
                    pluralise(self.outstanding, "step")
                ));
            }
            if self.blocked > 0 {
                parts.push(format!("{} blocked", pluralise(self.blocked, "step")));
            }
            if active && self.outstanding > 0 {
                parts.push(format!(
                    "{} outstanding",
                    pluralise(self.outstanding, "step")
                ));
            }
            let finished = self.verified + self.unverified + self.accepted;
            if finished > 0 {
                parts.push(format!("{finished} finished"));
            }
        }
        if self.unverified > 0 {
            parts.push(format!("{} unverified", self.unverified));
        }
        if self.accepted > 0 {
            parts.push(format!("{} accepted by you", self.accepted));
        }
        if self.skipped > 0 {
            parts.push(format!("{} skipped", self.skipped));
        }
        format!("{}.", parts.join(", "))
    }
}

fn pluralise(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("{count} {noun}")
    } else {
        format!("{count} {noun}s")
    }
}
