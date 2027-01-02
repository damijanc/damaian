use crate::audit::escape_json;
use crate::chat_commands::{ChatCommandRun, ChatCommandState};
use crate::clarification::{
    AskUserInput, PendingDecision, PendingQuestionRef, QuestionState, validate_answer,
};
use crate::completion::CompletionGateReport;
use crate::error::{ClientError, Result};
use crate::external_reference::ExternalReference;
use crate::file_access::LineRange;
use crate::hash::{create_id, now_millis};
use crate::images::{ImageProvenance, ImageRef};
use crate::mode::SessionMode;
use crate::model::{TokenUsage, UsageSource};
use crate::plan::TaskPlan;
use crate::process_registry::ProcessIdentity;
use crate::project_setup::{CommandHistory, ProjectSetup, SetupStore};
use crate::protected_paths::{
    ProtectedPath, ProtectedPathAction, ProtectedPathSource, TASK_PROTECTED_PATHS_EVENT,
    TaskProtectedPaths, TaskProtectedPathsEvent,
};
use crate::secret_scanner::SecretScanner;
use crate::task_budget::TaskExecutionBudget;
use crate::task_changes::{TaskChangesReviewed, TaskChangesUndone};
use crate::verification::CheckId;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

/// One **Approve for this session** in force (spec 109 D5): the exact
/// command text and the absolute directory it was approved in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandSessionApproval {
    pub command: String,
    pub directory: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub repository_id: String,
    pub title: String,
    pub created_at_ms: u128,
    pub updated_at_ms: u128,
    pub summary: String,
    /// Who opened the session: `"user"`, or the server-mode origin spec 52 will
    /// introduce. Stubbed now (always `"user"`) so search and the session list
    /// can filter on it without a second migration when 52 lands. See spec 53
    /// §5.6.
    pub origin: String,
    /// Set by `session_archived`, cleared by `session_unarchived` (spec 108
    /// D3). An archived session keeps its log, worktree and branch; it only
    /// leaves the default session list. A log from before spec 108 reads as
    /// not archived, and so does a serialised `Session` from before it (a
    /// pending turn on disk, say).
    #[serde(default)]
    pub archived: bool,
}

/// Which sessions [`SessionStore::list_sessions_filtered`] returns (spec 108
/// D3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchivedFilter {
    /// Archived and unarchived alike — what [`SessionStore::list_sessions`]
    /// returns.
    Include,
    /// Only sessions that are not archived: the sidebar's default list.
    Exclude,
    /// Only archived sessions: the sidebar's Archived entry.
    Only,
}

impl ArchivedFilter {
    /// `"include"`, `"exclude"` or `"only"`; `None` for anything else.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "include" => Some(Self::Include),
            "exclude" => Some(Self::Exclude),
            "only" => Some(Self::Only),
            _ => None,
        }
    }

    fn admits(self, session: &Session) -> bool {
        match self {
            Self::Include => true,
            Self::Exclude => !session.archived,
            Self::Only => session.archived,
        }
    }
}

/// The origin a session was opened from (spec 52 D5).
pub const USER_ORIGIN: &str = "user";
/// A session opened by an MCP server connection (spec 52 D5).
pub const MCP_SERVER_ORIGIN: &str = "mcp_server";

/// Which session origins [`SessionStore::list_sessions_filtered_by_origin`]
/// returns.
///
/// The default is the user's own view: sessions an MCP server opened are
/// hidden unless a caller asks for them explicitly (spec 52 requirement 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OriginFilter {
    /// Only sessions with [`USER_ORIGIN`]: every existing caller's view.
    #[default]
    UserOnly,
    /// Sessions of every origin, including [`MCP_SERVER_ORIGIN`].
    All,
}

impl OriginFilter {
    /// `"user"` or `"all"`; `None` for anything else.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "user" => Some(Self::UserOnly),
            "all" => Some(Self::All),
            _ => None,
        }
    }

    fn admits(self, session: &Session) -> bool {
        match self {
            Self::UserOnly => session.origin == USER_ORIGIN,
            Self::All => true,
        }
    }
}

/// The refusal when a session whose worker is still running is archived.
pub const ARCHIVE_RUNNING_WORKER_REFUSAL: &str =
    "Stop the worker first: a session whose worker is running cannot be archived.";

/// A turn's notes as the session log holds them (spec 65 §5.6).
///
/// The text has already been through the secret scanner: the chat loop redacts
/// before it records, and the export redacts again through its own closure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnNotes {
    pub text: String,
    /// Whether the record still holds text carried from an earlier turn.
    pub carried: bool,
    /// The size of the change that produced this event.
    pub chars: usize,
    /// The running size of the record after the change.
    pub total_chars: usize,
}

/// A file or range the user pinned for the session (spec 27 §5.4).
///
/// A whole-file pin has `range: None`; a ranged pin names the lines the user
/// chose. The pin is control state, not content: only the path and range are
/// stored, and the assembler reads the file through the same path policy and
/// redaction as every other source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextPin {
    pub path: String,
    pub range: Option<LineRange>,
}

/// What makes a session a worker (spec 57 §5.1 step 7): where it came from,
/// where it runs, and the exact git commands that made its worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerRecord {
    /// `None` for a worker started from the sidebar rather than from a block.
    pub parent_session_id: Option<String>,
    /// The task whose message carried the handoff, when the worker was started
    /// from a `worker-prompt` block or a plan review.
    ///
    /// Defaulted so a record written before spec 98 still decodes.
    #[serde(default)]
    pub parent_task_id: Option<String>,
    /// The parent task's already-durable protected paths at spawn time.
    ///
    /// This is the snapshot the worker's first task receives. It is copied from
    /// the resolved task record, never parsed from the worker's prompt, which
    /// may be model-generated. Defaulted for records written before spec 98.
    #[serde(default)]
    pub inherited_protected_paths: Vec<ProtectedPath>,
    pub source_repository: PathBuf,
    pub worktree_path: PathBuf,
    pub branch: String,
    pub base_commit: String,
    pub included_uncommitted: bool,
    pub git_commands: Vec<String>,
}

/// A plan the user approved in a parent session and handed to a worker
/// (spec 108 D7): **Approve**, then **Run in a worker**.
///
/// Snapshotted by the engine from the parent's paused plan review, never from
/// the worker's prompt, which the user may edit and the model reads. The
/// worker's first task counts its own plan as approved only when it proposes
/// exactly these step titles, in this order; any other plan meets the review
/// gate as usual.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandedPlan {
    pub parent_session_id: String,
    pub parent_task_id: String,
    /// The parent's plan review the approval answered.
    pub proposal_id: String,
    /// The outstanding step titles the user approved, in order.
    pub steps: Vec<String>,
    pub approved_by: String,
}

/// One worker result returned to its parent session (spec 100).
///
/// Built by the worker's turn driver from its own [`WorkerRecord`] and final
/// [`TaskStatus`], then scanned before it is appended to the parent's log. It
/// carries only what the parent needs to understand the handoff: identity,
/// where the work landed, how the task ended, and the worker's final response.
/// It never carries raw reasoning, tool output, a pending proposal, or a
/// credential that was not already redacted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerReturn {
    pub return_id: String,
    pub parent_session_id: String,
    pub worker_session_id: String,
    pub task_id: String,
    pub branch: String,
    pub worktree: String,
    /// [`TaskStatus::as_str`] of the worker task when it finished.
    pub task_status: String,
    /// The typed terminal outcome when the task stopped at an approved-task
    /// bound (spec 103 Task 6). Every historical return written before this
    /// form decodes as `None`, so the durable record stays backward
    /// compatible; the parent's result card then keeps its pre-existing shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_outcome: Option<crate::task_outcomes::TaskTerminalOutcome>,
    pub response: String,
    pub created_at_ms: u128,
}

impl WorkerReturn {
    /// A return with a fresh id and timestamp. Fields are stored as given; the
    /// store redacts them before writing.
    pub fn new(
        parent_session_id: impl Into<String>,
        worker_session_id: impl Into<String>,
        task_id: impl Into<String>,
        branch: impl Into<String>,
        worktree: impl Into<String>,
        task_status: impl Into<String>,
        response: impl Into<String>,
    ) -> Self {
        Self {
            return_id: create_id("worker_return"),
            parent_session_id: parent_session_id.into(),
            worker_session_id: worker_session_id.into(),
            task_id: task_id.into(),
            branch: branch.into(),
            worktree: worktree.into(),
            task_status: task_status.into(),
            terminal_outcome: None,
            response: response.into(),
            created_at_ms: now_millis(),
        }
    }

    /// Attaches the typed terminal outcome a bounded task stopped with.
    ///
    /// A builder rather than a new constructor: historical callers and stored
    /// records keep the old shape, and a return without a bounded outcome is
    /// still exactly what it was before spec 103 Task 6.
    pub fn with_terminal_outcome(
        mut self,
        outcome: Option<crate::task_outcomes::TaskTerminalOutcome>,
    ) -> Self {
        self.terminal_outcome = outcome;
        self
    }
}

/// A worker return and the parent task that consumed it (spec 100).
///
/// Created by [`SessionStore::consume_worker_return_and_create_task`] in one
/// locked transaction: the return is consumed and the parent task exists with
/// its final id before any model call starts. A crash after this point leaves
/// exactly one consumed return and one task for ordinary recovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsumedWorkerReturn {
    pub task: Task,
    /// The conversation position immediately before the task was created, for
    /// the turn's rewind checkpoint.
    pub position: u64,
}

/// An incomplete task continued into an ordinary new run (spec 101 Task 3).
///
/// Created by [`SessionStore::continue_incomplete_task`] in one locked batch
/// with its carried plan. A crash after this point leaves one ordinary
/// `Created` task for recovery; a refusal leaves no task at all.
/// Whether **Continue task** may start from a task in `status`: an
/// `incomplete` task (spec 101) or a `failed` one (spec 114 D4). Both need a
/// completion report, which the caller compares exactly.
pub fn continuable_status(status: &TaskStatus) -> bool {
    matches!(status, TaskStatus::Incomplete | TaskStatus::Failed)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContinuedTask {
    pub task: Task,
    /// The conversation position immediately before the task was created.
    pub position: u64,
}

/// One `plan_approved` event's typed payload (spec 103 Task 1).
///
/// The plan decision and the task execution budget the user reviewed are one
/// event and one serialized JSONL line. Writing them as two lines was not
/// atomic: a crash or partial write could leave the first complete line while
/// tearing the second, producing an approved plan whose allowance is missing or
/// an allowance whose plan was never approved. One line makes the decision and
/// its bound durable together, and a torn line is dropped whole by
/// [`parse_event`].
///
/// `budget` is optional so every historical `plan_approved` payload — written
/// before task budgets existed — still decodes, as `None`, which keeps today's
/// explicit round-budget pause. `plan` is optional for the same reason and for
/// the budgetless path: an approval that carries no revision names no new plan
/// and leaves the replayed plan unchanged.
///
/// A budgeted worker approval that also revised steps writes the reviewed plan
/// here rather than as a separate `plan_revised` line. That keeps "these are
/// the steps" and "this is the allowance" in one JSONL line: a partial write
/// cannot leave an approved revision without its budget, or a budget attached
/// to a step list the user never approved. The original `plan_created` event
/// remains in the log, so both what was proposed and what was approved stay
/// readable.
///
/// The record carries only numbers, the task identifier, the approving actor
/// and the plan text the user already saw; no prompt or tool content is ever
/// added to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanApproval {
    pub task_id: String,
    pub approved_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<TaskExecutionBudget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<TaskPlan>,
}

/// The structural rules a plan submitted with its approval must satisfy.
///
/// The step list is replayed later as the task's current plan, so a malformed
/// one would be durable before anyone could notice. These are the invariants
/// the live plan already relies on: it belongs to the task being approved, no
/// two steps share an id (or an update could not address one of them), and at
/// most one step is in progress. Step content is not re-validated here: the
/// user is allowed to retitle a step, and the store records what they chose.
///
/// Public because the orchestrator must apply the same rules to a requested
/// revision *before* it consumes the pending turn (spec 103 Task 2), while
/// [`SessionStore::approve_plan_with_budget_and_plan`] rechecks them at the
/// write. One validator means the pre-write decision and the durable write
/// cannot drift apart.
pub fn validate_plan_approval(task: &Task, plan: &TaskPlan) -> Result<()> {
    if plan.task_id != task.id {
        return Err(ClientError::InvalidInput(format!(
            "plan belongs to task {} but task {} is being approved",
            plan.task_id, task.id
        )));
    }
    validate_plan_structure(plan)
}

/// The structural half of [`validate_plan_approval`], for a caller that does
/// not yet have the task record (or a replay whose task identity is checked
/// beside it).
///
/// A step id is the only way an update names a step, so an empty or duplicated
/// id is unusable rather than merely unusual. More than one `InProgress` step
/// is a state the panel relies on never seeing.
fn validate_plan_structure(plan: &TaskPlan) -> Result<()> {
    if plan.task_id.is_empty() {
        return Err(ClientError::InvalidInput(
            "approved plan needs a task id".to_string(),
        ));
    }
    let mut ids = HashSet::new();
    for step in &plan.steps {
        if step.id.is_empty() {
            return Err(ClientError::InvalidInput(
                "approved plan steps need an id".to_string(),
            ));
        }
        if !ids.insert(step.id.as_str()) {
            return Err(ClientError::InvalidInput(format!(
                "approved plan has more than one step with id {}",
                step.id
            )));
        }
    }
    if plan.violates_single_in_progress() {
        return Err(ClientError::InvalidInput(
            "approved plan has more than one step in progress".to_string(),
        ));
    }
    Ok(())
}

/// The plan a `plan_approved` payload may replay as current.
///
/// A hand-edited log must not attach task B's plan under task A, so the
/// embedded plan's own task id has to agree with the approval's key. Its
/// structure must also hold, because replaying a malformed plan would make it
/// the current plan without anyone having approved those exact steps. Anything
/// else is ignored whole, exactly as an unreadable event is.
fn replayable_approved_plan(approval: PlanApproval) -> Option<TaskPlan> {
    let plan = approval.plan?;
    if plan.task_id != approval.task_id || validate_plan_structure(&plan).is_err() {
        return None;
    }
    Some(plan)
}

/// A stored patch that could not be applied because its files changed after
/// its preview (spec 115), and so will never be applied.
///
/// Its own event, not a `patch_file_decided`: the user did not reject it, and
/// spec 23's settle logic and spec 35's commit candidates read decisions as
/// the user's. `files` carries each stale file's change and who made it, so a
/// reloaded session can draw the same notice the live card showed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchSuperseded {
    pub task_id: String,
    pub patch_id: String,
    pub paths: Vec<String>,
    #[serde(default)]
    pub files: Vec<crate::patch_engine::StaleFile>,
}

/// The line Damaian shows for a turn it started itself, in place of that
/// turn's request (spec 115 requirement 7: a stale patch's rework).
///
/// Its own event, beside the turn's ordinary user message: the request stays
/// in `task_created` and `message_appended` as it was, for the model's history
/// and the audit, and only a reloaded conversation draws this line instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnNotice {
    pub task_id: String,
    pub notice: String,
}

/// The user's decision about one or more files of a patch.
///
/// A session event rather than a field on the stored patch: neither the apply
/// nor the reject path rewrites the stored patch, and
/// `ProposedFilePatch.status` is the content's `added`/`modified`/`deleted`,
/// never the review's. Without this record "the patch is settled" cannot be
/// computed after a restart (spec 23 `context.md` §1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchFileDecision {
    pub task_id: String,
    pub patch_id: String,
    pub paths: Vec<String>,
    /// `true` for applied, `false` for rejected. Stored as a boolean rather
    /// than an enum because a decision event describes exactly one action and a
    /// third state would be a different event.
    pub applied: bool,
    /// What Damaian wrote at each applied path, from
    /// `PatchApplyResult::applied`. Spec 35 uses it to tell an accepted file
    /// that is still exactly as Damaian left it from one the user edited
    /// afterwards; without it a commit can only guess.
    ///
    /// Empty for a rejection, and for a decision written before spec 35.
    #[serde(default)]
    pub applied_hashes: BTreeMap<String, String>,
    /// The hunk ids accepted for each applied path, for the commit's hunk
    /// count and for what the preparation shows. Empty means "not recorded",
    /// which a caller must not read as "no hunks".
    #[serde(default)]
    pub accepted_hunks: BTreeMap<String, Vec<String>>,
    /// Damaian wrote these files by itself, without a click (spec 128). Left
    /// out when false, so the record of a user's decision keeps its form.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub automatic: bool,
}

/// Files of an applied patch that were put back as they were (spec 120 §5.4).
///
/// The audit log has always recorded a rollback, but it can be switched off,
/// so a reloaded conversation could not tell a rolled back file from an
/// applied one. `paths` holds the restored and the deleted files alike: both
/// are as they were before the patch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchRolledBack {
    pub task_id: String,
    pub patch_id: String,
    pub paths: Vec<String>,
}

/// What became of one file of a patch (spec 120 requirement 13).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatchFileState {
    /// Not decided, and the user is still being asked.
    Pending,
    Applied,
    Rejected,
    RolledBack,
    /// Never decided: the patch went stale and was replaced (spec 115).
    Superseded,
    /// Never decided, and no longer asked: a newer decision replaced the
    /// patch's (spec 113).
    Undecided,
}

/// One file of a patch with its state, as [`PatchEvents::file_states`] folds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchFileReview {
    pub path: String,
    pub state: PatchFileState,
    /// The hunks an apply took, kept after a rollback. Empty means "not
    /// recorded", which a caller must not read as "no hunks"; it is always
    /// empty for a file that was never applied.
    pub accepted_hunks: Vec<String>,
}

/// One session event that decides something about a patch.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PatchEvent {
    Decided(PatchFileDecision),
    Superseded(PatchSuperseded),
    RolledBack(PatchRolledBack),
}

impl PatchEvent {
    fn patch_id(&self) -> &str {
        match self {
            Self::Decided(event) => &event.patch_id,
            Self::Superseded(event) => &event.patch_id,
            Self::RolledBack(event) => &event.patch_id,
        }
    }

    fn task_id(&self) -> &str {
        match self {
            Self::Decided(event) => &event.task_id,
            Self::Superseded(event) => &event.task_id,
            Self::RolledBack(event) => &event.task_id,
        }
    }

    fn paths(&self) -> &[String] {
        match self {
            Self::Decided(event) => &event.paths,
            Self::Superseded(event) => &event.paths,
            Self::RolledBack(event) => &event.paths,
        }
    }
}

/// Everything one session's log says about its patches, read in one pass by
/// [`SessionStore::read_patch_events`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PatchEvents {
    events: Vec<PatchEvent>,
    /// The patches a task of the session is still waiting on.
    pending: BTreeSet<String>,
    /// What the user reads above a review they did not choose, by patch.
    review_reasons: BTreeMap<String, String>,
}

impl PatchEvents {
    /// Why the patch waits although changes are written at once (spec 128).
    pub fn review_reason(&self, patch_id: &str) -> Option<&str> {
        self.review_reasons.get(patch_id).map(String::as_str)
    }

    /// Every patch with at least one event, as `(patch id, task id)`, in the
    /// order of each one's first event.
    pub fn patches(&self) -> Vec<(&str, &str)> {
        let mut seen = BTreeSet::new();
        self.events
            .iter()
            .filter(|event| seen.insert(event.patch_id()))
            .map(|event| (event.patch_id(), event.task_id()))
            .collect()
    }

    /// Whether Damaian wrote the patch by itself. The task's one line stands
    /// for it then, so it has no line of its own (spec 128).
    pub(crate) fn is_automatic(&self, patch_id: &str) -> bool {
        self.events.iter().any(|event| {
            matches!(event, PatchEvent::Decided(decision)
                if decision.patch_id == patch_id && decision.automatic)
        })
    }

    /// The state of each file of one patch. A file's last event wins.
    ///
    /// `paths` is the stored patch's file list. The events alone cannot
    /// replace it: `patch_superseded` names only the stale files, and a file
    /// nobody decided is in no event. `None` is for a patch that can no longer
    /// be read, and leaves the files the events name.
    pub fn file_states(&self, patch_id: &str, paths: Option<&[String]>) -> Vec<PatchFileReview> {
        let events = self
            .events
            .iter()
            .filter(|event| event.patch_id() == patch_id)
            .collect::<Vec<_>>();
        let undecided = if self.pending.contains(patch_id) {
            PatchFileState::Pending
        } else {
            PatchFileState::Undecided
        };
        let paths = paths.map(<[String]>::to_vec).unwrap_or_else(|| {
            let mut seen = BTreeSet::new();
            events
                .iter()
                .flat_map(|event| event.paths())
                .filter(|path| seen.insert(path.as_str()))
                .cloned()
                .collect()
        });
        paths
            .into_iter()
            .map(|path| {
                let mut state = None;
                let mut accepted_hunks = Vec::new();
                for event in &events {
                    match event {
                        // It ends the whole patch, so it reaches the files it
                        // does not name, but no file that was decided before.
                        PatchEvent::Superseded(_) => {
                            state.get_or_insert(PatchFileState::Superseded);
                        }
                        _ if !event.paths().contains(&path) => {}
                        PatchEvent::Decided(decision) if decision.applied => {
                            state = Some(PatchFileState::Applied);
                            accepted_hunks = decision
                                .accepted_hunks
                                .get(&path)
                                .cloned()
                                .unwrap_or_default();
                        }
                        PatchEvent::Decided(_) => {
                            state = Some(PatchFileState::Rejected);
                            accepted_hunks.clear();
                        }
                        PatchEvent::RolledBack(_) => state = Some(PatchFileState::RolledBack),
                    }
                }
                PatchFileReview {
                    path,
                    state: state.unwrap_or(undecided),
                    accepted_hunks,
                }
            })
            .collect()
    }
}

/// One `commit_created` event, as the change timeline reads it. The commit
/// SHA and prepare id are for display and inspection; `paths` is what removes
/// those files from the commit's candidate set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitSessionEvent {
    pub task_id: String,
    pub prepare_id: String,
    pub commit_sha: String,
    pub paths: Vec<String>,
}

/// The session's accepted-and-committed history, in log order. Spec 35 walks
/// it to answer "which accepted changes are not committed yet" without
/// rewriting any stored patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeEvent {
    Applied {
        paths: Vec<String>,
        applied_hashes: BTreeMap<String, String>,
        accepted_hunks: BTreeMap<String, Vec<String>>,
        automatic: bool,
    },
    Committed {
        paths: Vec<String>,
    },
    /// The user saw these files in the review of a task, with this content.
    Reviewed {
        hashes: BTreeMap<String, String>,
    },
    /// The user took Damaian's changes to these files back.
    Undone {
        paths: Vec<String>,
    },
}

/// What a task is doing, precisely enough that a crash in it is classifiable.
///
/// The old `Running` covered context preparation, the model call, tool
/// execution, patch application and validation indiscriminately, so a crash
/// while `Running` said nothing about whether anything had happened. See
/// `docs/specs/17_durable_task_state_and_crash_recovery/proposal.md` §5.1 for
/// the state table and what a crash in each one means.
///
/// `Interrupted` and `UnknownExternalOutcome` are never set during normal
/// operation — they are the recovery classifier's output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskStatus {
    Created,
    PreparingContext,
    WaitingForModel,
    RunningTool,
    WaitingForApproval,
    /// Held at a round boundary by a worker's pause (spec 57 §5.4). Nothing
    /// is in flight: the previous round finished and the next has not
    /// started, so a crash here is as resumable as `PreparingContext`.
    Paused,
    ApplyingPatch,
    Validating,
    Complete,
    /// The turn ended with work still open: the completion gate did not
    /// consider the task closed (spec 101). Terminal for this run, but not
    /// successful and explicitly resumable — the open plan and the gate's
    /// reasons travel with it.
    Incomplete,
    Failed,
    Cancelled,
    ToolBudgetExhausted,
    /// Stopped because the task reached `agent_max_task_tokens`.
    ///
    /// Beside `ToolBudgetExhausted` rather than reusing it: they are different
    /// facts with different remedies — one means the work needed more rounds,
    /// the other that it needed more money — and collapsing them would leave
    /// the eval harness unable to tell them apart. Spec 21 §5.4.
    TokenBudgetExhausted,
    /// Stopped because a worker's explicitly approved task execution budget was
    /// exhausted (spec 103 Task 6). Distinct from the legacy round/token
    /// ceilings beside it: this bound is the one the user reviewed with the
    /// plan, and the typed outcome records which dimension ran out.
    TaskBudgetExhausted,
    /// Stopped because the pinned/fixed minimum could not fit the configured
    /// request-window share (spec 103 Task 6 requirement 10). Non-success:
    /// the task did not complete, and the same state cannot be sent.
    TaskCompactionCannotFit,
    /// Stopped because the engine-owned segment progress state repeated
    /// (spec 103 Task 6, spec 102's progress rule).
    TaskNoProgress,
    /// Stopped because a worker spent its pre-plan exploration budget and did
    /// not propose a plan when asked (spec 103 R17). Non-success and terminal:
    /// the bounded pre-plan phase is over, and the user restarts with a
    /// narrower prompt rather than typing the generic **Continue**.
    TaskPrePlanExplorationExhausted,
    Interrupted,
    UnknownExternalOutcome,
}

impl TaskStatus {
    /// Every state, so callers can enumerate rather than list. A variant added
    /// later shows up here automatically, which is what makes the state tests
    /// fail until it has been given a terminality and a side-effect answer.
    pub fn all() -> Vec<Self> {
        vec![
            Self::Created,
            Self::PreparingContext,
            Self::WaitingForModel,
            Self::RunningTool,
            Self::WaitingForApproval,
            Self::Paused,
            Self::ApplyingPatch,
            Self::Validating,
            Self::Complete,
            Self::Incomplete,
            Self::Failed,
            Self::Cancelled,
            Self::ToolBudgetExhausted,
            Self::TokenBudgetExhausted,
            Self::TaskBudgetExhausted,
            Self::TaskCompactionCannotFit,
            Self::TaskNoProgress,
            Self::TaskPrePlanExplorationExhausted,
            Self::Interrupted,
            Self::UnknownExternalOutcome,
        ]
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::PreparingContext => "preparing_context",
            Self::WaitingForModel => "waiting_for_model",
            Self::RunningTool => "running_tool",
            Self::WaitingForApproval => "waiting_for_approval",
            Self::Paused => "paused",
            Self::ApplyingPatch => "applying_patch",
            Self::Validating => "validating",
            Self::Complete => "complete",
            Self::Incomplete => "incomplete",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::ToolBudgetExhausted => "tool_budget_exhausted",
            Self::TokenBudgetExhausted => "token_budget_exhausted",
            Self::TaskBudgetExhausted => "task_budget_exhausted",
            Self::TaskCompactionCannotFit => "task_compaction_cannot_fit",
            Self::TaskNoProgress => "task_no_progress",
            Self::TaskPrePlanExplorationExhausted => "task_preplan_exploration_exhausted",
            Self::Interrupted => "interrupted",
            Self::UnknownExternalOutcome => "unknown_external_outcome",
        }
    }

    /// Reads a stored status back.
    ///
    /// `"running"` is accepted and maps to [`Self::Interrupted`]: it is the
    /// legacy value written before this spec, and a task left in it carries
    /// exactly the information this work eliminates — something was in flight
    /// and nothing recorded what (§5.6). Nothing writes it any more.
    pub fn parse(value: &str) -> Option<Self> {
        Self::all()
            .into_iter()
            .find(|status| status.as_str() == value)
            .or_else(|| (value == "running").then_some(Self::Interrupted))
    }

    /// Nothing further will happen to a task in this state.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Complete
                | Self::Incomplete
                | Self::Failed
                | Self::Cancelled
                | Self::ToolBudgetExhausted
                | Self::TokenBudgetExhausted
                | Self::TaskBudgetExhausted
                | Self::TaskCompactionCannotFit
                | Self::TaskNoProgress
                | Self::TaskPrePlanExplorationExhausted
        )
    }

    /// Whether the task finished its work successfully.
    ///
    /// Only [`Self::Complete`]. [`Self::Incomplete`] is terminal for the run
    /// but is not success: distinguishing the two is the point of spec 101.
    pub fn is_successful(&self) -> bool {
        matches!(self, Self::Complete)
    }

    /// Whether a turn is still going in this state, as the plan panel means it.
    ///
    /// Deliberately **not** `!is_terminal()`. `Interrupted` and
    /// `UnknownExternalOutcome` are non-terminal — recovery can still act on
    /// them — but no turn is running, and a crash-leftover plan must read "not
    /// finished" rather than "running". The match is exhaustive so a new state
    /// has to choose (spec 66 `context.md` D7).
    pub fn is_active(&self) -> bool {
        match self {
            Self::Created
            | Self::PreparingContext
            | Self::WaitingForModel
            | Self::RunningTool
            | Self::WaitingForApproval
            | Self::Paused
            | Self::ApplyingPatch
            | Self::Validating => true,
            Self::Complete
            | Self::Incomplete
            | Self::Failed
            | Self::Cancelled
            | Self::ToolBudgetExhausted
            | Self::TokenBudgetExhausted
            | Self::TaskBudgetExhausted
            | Self::TaskCompactionCannotFit
            | Self::TaskNoProgress
            | Self::TaskPrePlanExplorationExhausted
            | Self::Interrupted
            | Self::UnknownExternalOutcome => false,
        }
    }

    /// Whether a crash in this state may have left a side effect part-done, and
    /// so must never be automatically repeated (requirement 5).
    ///
    /// `Validating` is included even though §5.1 says validation "splits on what
    /// is being validated" — a sandbox-safe read-only command is resumable and
    /// anything else is not. That split needs the *command*, which the status
    /// alone does not carry, so the conservative answer lives here and the
    /// classifier refines it from the dangling marker's `sideEffecting` flag.
    /// Erring toward "may have a side effect" is the safe direction: the cost is
    /// a resume that was not offered, not an action silently repeated.
    pub fn may_have_side_effect_in_flight(&self) -> bool {
        matches!(
            self,
            Self::RunningTool | Self::ApplyingPatch | Self::Validating
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub session_id: String,
    pub status: TaskStatus,
    pub user_prompt: String,
    pub model_provider: String,
    pub model_name: String,
    pub created_at_ms: u128,
    pub completed_at_ms: Option<u128>,
}

/// The engine's status-line kinds (spec 116 requirement 12): each is written
/// at the one place the engine writes that line, never inferred from its text.
pub mod message_kind {
    pub const PATCH_PREPARED: &str = "patch_prepared";
    pub const CHECKS_NEED_APPROVAL: &str = "checks_need_approval";
    pub const BASELINE_OFFER: &str = "baseline_offer";
    pub const QUESTION_PAUSED: &str = "question_paused";
    pub const APPROVAL_REQUEST: &str = "approval_request";
    pub const PLAN_PROPOSAL: &str = "plan_proposal";
    pub const PLAN_DECISION: &str = "plan_decision";
    pub const VERIFICATION_REPORT: &str = "verification_report";
    /// How a pull-request card was closed (spec 37 D15): the next turn reads
    /// the outcome here, because the turn that proposed it is not resumed.
    pub const PULL_REQUEST_OUTCOME: &str = "pull_request_outcome";
    /// A skill was selected for the task (spec 118 §5.8); the session event of
    /// the same name carries the identity.
    pub const SKILL_SELECTED: &str = "skill_selected";
    /// A skill, or one of its declared needs, was refused (spec 118 §5.6,
    /// §5.8). The row's text says which.
    pub const SKILL_REFUSED: &str = "skill_refused";
    /// What Damaian does about a project's setup without asking (spec 122
    /// requirements 22 and 24). The engine's line, not the model's, and it
    /// names folders and commands of the repository, so it is plain text.
    pub const PROJECT_SETUP: &str = "project_setup";
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub id: String,
    pub session_id: String,
    pub task_id: Option<String>,
    pub role: String,
    pub content: String,
    /// What wrote this entry, when it was not an ordinary chat turn. The values
    /// today are `"plan_reminder"` (spec 66 §5.5), the engine's nudge,
    /// `"memory_refusal"` (spec 29 §5.5), the plain reason an explicit
    /// "remember that…" became no proposal, and `"protected_path_refusal"`
    /// (spec 98), the reason a prompt's protected-path wording was not
    /// recorded, and `"skill_refused"` (spec 118 §5.6), a skill's declared need
    /// the turn cannot meet. These render as system lines and must not seed the next turn
    /// as the user's or the assistant's words.
    ///
    /// Spec 116 requirement 12 adds the engine's status lines, the
    /// [`message_kind`] values: `"patch_prepared"`, `"checks_need_approval"`,
    /// `"baseline_offer"`, `"question_paused"`, `"approval_request"`,
    /// `"plan_proposal"`, `"plan_decision"` (a plan approval or decline,
    /// written with role `user`) and `"verification_report"`. They are
    /// presentation only: the client draws them as status rows, while
    /// `is_engine_notice` leaves them out, so the model sees them exactly as
    /// it did untagged. Their words and roles are unchanged.
    ///
    /// `None` for every message a person or the model wrote, and for every
    /// message in a log written before its kind existed.
    pub kind: Option<String>,
    /// The model's thinking for the round that wrote this message, when the
    /// provider returned any and this was that round's first message
    /// (spec 116). Attached by [`SessionStore::read_messages`] from a later
    /// `model_thinking_recorded` event, never part of the message itself, so a
    /// log written before thinking existed reads unchanged.
    pub thinking: Option<MessageThinking>,
    /// The images this message was sent with (spec 54 §5.7), by reference.
    /// Empty for every message without one, and in every older log.
    pub images: Vec<ImageRef>,
    /// Whether the user typed this message (spec 125 D9). Absent in every
    /// older log, which reads as not typed; a message that is not typed is
    /// stored without the field.
    pub typed: bool,
    pub created_at_ms: u128,
}

impl ChatMessage {
    /// What stands for this message's images wherever only text is sent: a
    /// later turn's history, a conversation summary, a worker's prompt
    /// (spec 54 O4, D12). One line per image, each with a leading newline so
    /// it can follow the content; empty for a message without images.
    ///
    /// Callers append it after any truncation, so a long message cannot cut
    /// off the only sign that there was a picture.
    pub(crate) fn image_placeholders(&self) -> String {
        self.images
            .iter()
            .map(|image| format!("\n[image: {}, not resent]", describe_image(image)))
            .collect()
    }
}

/// `1440×900 PNG, attached by you`: an image's dimensions, format and origin,
/// for the history placeholder and the Markdown export.
fn describe_image(image: &ImageRef) -> String {
    let format = image
        .mime_type
        .strip_prefix("image/")
        .unwrap_or(&image.mime_type)
        .to_uppercase();
    let origin = match image.provenance {
        ImageProvenance::UserAttached => "attached by you",
        ImageProvenance::AgentCaptured => "captured by Damaian",
    };
    format!("{}×{} {format}, {origin}", image.width, image.height)
}

/// A round's stored reasoning (spec 116 D6, D7).
///
/// `text` has crossed the secret scanner and is capped at
/// [`MAX_STORED_THINKING_CHARS`]; `chars` is its length before the cap, and
/// `truncated` says whether the cap cut it. It is display data only: no model
/// request, compaction, summary or memory reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageThinking {
    pub text: String,
    pub chars: usize,
    pub truncated: bool,
}

/// The most reasoning text stored for one model round (spec 116 D7). A
/// constant rather than a configuration key: it bounds a long turn's log
/// growth, and there is no setting that keeps more.
pub const MAX_STORED_THINKING_CHARS: usize = 32_000;

/// One match from [`SessionStore::search_sessions`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSearchHit {
    pub session_id: String,
    pub session_title: String,
    /// The matching event's `seq`, the stable anchor to scroll to (§5.3).
    pub seq: u64,
    /// Surrounding text, redacted, with ellipses marking a cut.
    pub snippet: String,
    pub role: String,
    pub created_at_ms: u128,
    /// How many events in this session matched, so the ranking's second key is
    /// visible to the caller rather than hidden inside the sort.
    pub match_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSearchResult {
    pub hits: Vec<SessionSearchHit>,
    /// `true` when the result cap cut the list — stated, never silently applied.
    pub capped: bool,
    /// Torn lines skipped across every session searched (§5.2).
    pub unreadable_lines: usize,
}

/// How [`SessionStore::search_sessions`] matches and caps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchOptions {
    /// Match only on word boundaries rather than anywhere in the text.
    pub whole_word: bool,
    /// `true`: the query is one literal substring. `false`: the query is split
    /// on whitespace and every term must appear (an AND of substrings).
    pub literal_phrase: bool,
    pub max_results: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Markdown,
    Json,
}

/// Which stored proposal a task is waiting on, recorded alongside the
/// `waiting_for_approval` status so the link survives a restart.
///
/// §5.5: the proposals themselves already persist; what was missing was the
/// link back to the task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingApprovalRef {
    /// `"command"`, `"patch"`, `"plan"`, `"provider_fallback"`, `"pull_request"`,
    /// `"round_budget"` or `"checks"`.
    pub kind: String,
    pub proposal_id: String,
}

/// A started action, returned by [`SessionStore::start_action`] and consumed by
/// [`SessionStore::finish_action`].
///
/// There is deliberately **no `Drop` impl**. A dropped marker is exactly the
/// crash case this spec exists to detect, so finishing an action automatically
/// on drop would erase the signal. `finish_action` takes the marker by value, so
/// a forgotten finish shows up in review as a binding that goes out of scope
/// unused rather than as silence.
///
/// The marker does not carry `sideEffecting`: that is written durably onto the
/// `action_started` event, which is where the classifier reads it, and a second
/// in-memory copy would be state that could disagree with the log.
#[derive(Debug)]
pub struct ActionMarker {
    id: String,
    session_id: String,
    task_id: String,
    action: String,
    reference: String,
}

impl ActionMarker {
    /// The marker's id, so a caller can tie other events to this action —
    /// spec 19 records a call's usage against the marker it started under, and
    /// recovery pairs the two to tell an accounted call from an unaccounted
    /// one. Read-only: only [`SessionStore`] may mint one.
    pub fn id(&self) -> &str {
        &self.id
    }
}

/// An action that started and never finished — the signature of a crash while
/// it was in flight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DanglingAction {
    /// The `markerId` this action started under. Load-bearing for pairing:
    /// spec 19 records a call's usage against it, so recovery can tell an
    /// accounted call from an unaccounted one.
    pub marker_id: String,
    pub task_id: String,
    pub action: String,
    pub reference: String,
    /// Recorded on the *start* event, so the classifier does not have to
    /// re-derive the action's nature after the code that knew it is gone.
    pub side_effecting: bool,
    /// The input-token estimate written before a model call went out, so a
    /// call lost to a crash can still be accounted. `None` for every action
    /// that is not a model call, and for markers written before spec 19.
    pub estimated_input_tokens: Option<u64>,
    pub seq: u64,
}

/// A provider and model a task's model call ran on (spec 108 D5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskModel {
    pub provider: String,
    pub name: String,
}

/// The model one recorded call ran on, as [`SessionStore::record_task_usage`]
/// writes it. Borrowed, because every caller already holds the strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallModel<'a> {
    pub provider: &'a str,
    pub name: &'a str,
}

impl<'a> CallModel<'a> {
    pub fn new(provider: &'a str, name: &'a str) -> Self {
        Self { provider, name }
    }

    /// The configured provider and model: the same pair `create_task` records,
    /// and what a call on this configuration runs on. Read from the
    /// configuration rather than the adapter's [`crate::ModelRun`], whose
    /// provider is the adapter's own name (`mock` in tests).
    pub fn configured(config: &'a crate::config::Config) -> Self {
        Self::new(&config.model_provider, &config.model_name)
    }
}

/// A task's total token usage, summed from its `task_usage_recorded` events.
///
/// Not a stored record, for the same reason [`Task`] is not: the event log is
/// where task facts live, so a crash mid-task loses at most the run that was
/// in flight while every completed run stays correctly accounted.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// [`UsageSource::Estimated`] when *any* contributing run was estimated: a
    /// total is only as trustworthy as its weakest term.
    pub source: UsageSource,
    /// `Some` only when every contributing run reported a cost. A partial sum
    /// would understate the bill while looking authoritative.
    pub reported_cost: Option<f64>,
    pub run_count: u32,
    /// Cached input tokens summed over the runs whose provider reported a
    /// split. `None` when no run did — never `Some(0)`, which would render as
    /// "caching is broken" when the truth is "we cannot see it".
    /// Spec 49 §5.6.
    pub cached_input_tokens: Option<u64>,
    /// The input tokens of those same runs, and therefore the denominator
    /// [`Self::cached_input_tokens`] is a rate *of*.
    ///
    /// Carried rather than reusing [`Self::input_tokens`] because a task can
    /// mix runs that reported a split with runs that did not: dividing a
    /// partial numerator by the whole task's input would silently dilute the
    /// rate with runs nobody can see into. The same failure #19's
    /// `reported_cost` rule guards against, one field over.
    pub cache_reported_input_tokens: u64,
    /// How many contributing runs reported no split, so a surface can say what
    /// the rate covers rather than implying it covers everything.
    pub runs_without_cache_report: u32,
    /// Every model the task's calls ran on, in the order first used (spec 108
    /// D5). The model `task_created` recorded comes first: it is the model the
    /// task started on. A mid-task switch adds the new one, because resumed
    /// rounds run on the current configuration while the task record keeps
    /// the model it was created with. A call recorded before the field
    /// existed names no model and adds nothing.
    pub models: Vec<TaskModel>,
}

/// The result of settling one typed terminal outcome (spec 103 Task 6).
///
/// `preserved_repair_stall` is the spec 102 precedence decision: the durable log
/// already stopped this exact task with a `verification_repair_stalled`, so the
/// requested status and outcome were not written. A caller that presents the
/// turn must use the returned task and must not claim the newer outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskTerminalSettlement {
    pub task: Task,
    pub preserved_repair_stall: bool,
}

#[derive(Debug, Clone)]
pub struct SessionStore {
    data_dir: PathBuf,
}

impl SessionStore {
    pub fn new(data_dir: impl AsRef<Path>) -> Self {
        Self {
            data_dir: data_dir.as_ref().to_path_buf(),
        }
    }

    /// The application-data directory this log belongs to.
    ///
    /// Readers that need another durable engine artifact for the same
    /// repository (the persisted repository map, for example) resolve it here
    /// rather than reaching into configuration again.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn create_session(&self, repository_id: &str, title: &str) -> Result<Session> {
        self.create_session_with_origin(repository_id, title, USER_ORIGIN)
    }

    /// [`Self::create_session`] for a session opened by something other than
    /// the user (spec 52 D5: an MCP server connection).
    pub fn create_session_with_origin(
        &self,
        repository_id: &str,
        title: &str,
        origin: &str,
    ) -> Result<Session> {
        let now = now_millis();
        let session = Session {
            id: create_id("session"),
            repository_id: repository_id.to_string(),
            title: title.to_string(),
            created_at_ms: now,
            updated_at_ms: now,
            summary: String::new(),
            origin: origin.to_string(),
            archived: false,
        };
        self.append_session_event(&session.id, "session_created", &session_json(&session))?;
        Ok(session)
    }

    pub fn create_task(
        &self,
        session_id: &str,
        user_prompt: &str,
        model_provider: &str,
        model_name: &str,
    ) -> Result<Task> {
        let task = Task {
            id: create_id("task"),
            session_id: session_id.to_string(),
            status: TaskStatus::Created,
            user_prompt: user_prompt.to_string(),
            model_provider: model_provider.to_string(),
            model_name: model_name.to_string(),
            created_at_ms: now_millis(),
            completed_at_ms: None,
        };
        self.append_session_event(session_id, "task_created", &task_json(&task))?;
        Ok(task)
    }

    pub fn update_task_status(
        &self,
        task: &Task,
        status: TaskStatus,
        error: Option<&str>,
    ) -> Result<Task> {
        self.update_task_status_with_kind(task, status, error, None)
    }

    /// [`Self::update_task_status`] with an optional typed failure reason, so a
    /// failure can be *named* rather than only described. Spec 48 §5.4: a task
    /// refused by the provider fails with `failureKind: "provider_rate_limited"`
    /// and a UI can branch on that code instead of parsing a sentence.
    ///
    /// `failure_kind` travels as a sibling of the wrapped `task` object —
    /// `{"task":…,"error":…,"failureKind":…}` — and is absent on every event
    /// written before this spec, so the read side defaults it to `None`.
    pub fn update_task_status_with_kind(
        &self,
        task: &Task,
        status: TaskStatus,
        error: Option<&str>,
        failure_kind: Option<&str>,
    ) -> Result<Task> {
        let mut updated = task.clone();
        updated.status = status;
        // Asks the status rather than re-listing the terminal ones here. The
        // hand-written list this replaces was the one place `TaskStatus::all()`
        // could not reach: a new terminal status omitted from it silently got
        // no completion timestamp, and nothing failed. Spec 21 `context.md`
        // §3.2.
        if updated.status.is_terminal() {
            updated.completed_at_ms = Some(now_millis());
        }
        let mut extra = Vec::new();
        if let Some(error) = error {
            extra.push(format!("\"error\":\"{}\"", escape_json(error)));
        }
        if let Some(kind) = failure_kind {
            extra.push(format!("\"failureKind\":\"{}\"", escape_json(kind)));
        }
        let payload = if extra.is_empty() {
            task_json(&updated)
        } else {
            format!("{{\"task\":{},{}}}", task_json(&updated), extra.join(","))
        };
        self.append_session_event(&task.session_id, "task_status_updated", &payload)?;
        Ok(updated)
    }

    /// [`Self::update_task_status`] with the completion gate's report beside the
    /// new status (spec 101).
    ///
    /// The report is a sibling of the wrapped task, exactly like `failureKind`,
    /// so an event written before this spec keeps decoding without one. A
    /// report that names another task is refused: the durable record must not
    /// claim one task's verdict for another.
    pub fn update_task_status_with_completion(
        &self,
        task: &Task,
        status: TaskStatus,
        report: &CompletionGateReport,
    ) -> Result<Task> {
        if report.task_id != task.id {
            return Err(ClientError::InvalidInput(format!(
                "Completion report for {} cannot describe task {}",
                report.task_id, task.id
            )));
        }
        let mut updated = task.clone();
        updated.status = status;
        if updated.status.is_terminal() {
            updated.completed_at_ms = Some(now_millis());
        }
        let report = serde_json::to_string(report).map_err(|error| {
            ClientError::Io(format!("completion report serialization: {error}"))
        })?;
        let payload = format!(
            "{{\"task\":{},\"completionReport\":{}}}",
            task_json(&updated),
            report
        );
        self.append_session_event(&task.session_id, "task_status_updated", &payload)?;
        Ok(updated)
    }

    /// The newest completion report recorded for a task, if any.
    ///
    /// Events written before spec 101 carry no report, and a later status
    /// event that carries none does not erase an earlier verdict; the newest
    /// *report* wins. An unreadable report is skipped rather than clearing a
    /// readable earlier one, matching how the other readers in this module
    /// treat a payload they do not understand.
    pub fn read_completion_report(
        &self,
        session_id: &str,
        task_id: &str,
    ) -> Result<Option<CompletionGateReport>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(None);
        };
        let mut found = None;
        for event in active_events(&content) {
            if event.event_type != "task_status_updated" {
                continue;
            }
            let task = event.payload.get("task").unwrap_or(&event.payload);
            if task.get("id").and_then(|value| value.as_str()) != Some(task_id) {
                continue;
            }
            let Some(report) = event.payload.get("completionReport") else {
                continue;
            };
            if let Ok(report) = serde_json::from_value::<CompletionGateReport>(report.clone()) {
                found = Some(report);
            }
        }
        Ok(found)
    }

    /// Settles a bounded task with its typed terminal outcome in one append.
    ///
    /// Spec 103 Task 6 requirement 10: the status and the typed outcome are one
    /// event and one serialized JSONL line. A crash or partial write cannot
    /// leave a terminal status whose outcome is missing, or an outcome attached
    /// to a status that never landed.
    ///
    /// Spec 102's repair-stall result is authoritative. When the durable log
    /// already holds a `verification_repair_stalled` event for this exact task,
    /// this method writes nothing and returns the task unchanged: a later
    /// budget or progress stop must not overwrite the stall that already stopped
    /// verification.
    pub fn settle_task_terminal_outcome(
        &self,
        task: &Task,
        status: TaskStatus,
        outcome: &crate::task_outcomes::TaskTerminalOutcome,
    ) -> Result<Task> {
        Ok(self
            .settle_task_terminal_outcome_checked(task, status, outcome)?
            .task)
    }

    /// [`Self::settle_task_terminal_outcome`] with the precedence decision.
    ///
    /// A caller that presents the result needs to know whether its outcome was
    /// actually written: when a spec 102 repair stall won the atomic settlement
    /// race, the returned task is the previous one and the newer outcome must
    /// not be shown, audited or carried as the turn's presentation.
    pub fn settle_task_terminal_outcome_checked(
        &self,
        task: &Task,
        status: TaskStatus,
        outcome: &crate::task_outcomes::TaskTerminalOutcome,
    ) -> Result<TaskTerminalSettlement> {
        if outcome.task_id != task.id || outcome.session_id != task.session_id {
            return Err(ClientError::InvalidInput(format!(
                "Terminal outcome for {} cannot describe task {}",
                outcome.task_id, task.id
            )));
        }
        if status != outcome.task_status() {
            return Err(ClientError::InvalidInput(format!(
                "Terminal outcome {} maps to {}, not {}",
                outcome.kind.as_str(),
                outcome.task_status().as_str(),
                status.as_str()
            )));
        }
        if !status.is_terminal() || status.is_successful() {
            return Err(ClientError::InvalidInput(format!(
                "Terminal outcome {} cannot settle a task as {}",
                outcome.kind.as_str(),
                status.as_str()
            )));
        }
        let mut updated = task.clone();
        updated.status = status;
        updated.completed_at_ms = Some(now_millis());
        let outcome_json = serde_json::to_string(outcome)
            .map_err(|error| ClientError::Io(format!("terminal outcome serialization: {error}")))?;
        let payload = format!(
            "{{\"task\":{},\"terminalOutcome\":{}}}",
            task_json(&updated),
            outcome_json
        );
        let mut lock = SessionLogLock::acquire(&self.session_lock_path(&task.session_id))?;
        let content =
            fs::read_to_string(self.session_log_path(&task.session_id)).unwrap_or_default();
        if repair_stall_recorded(&content, &task.id) {
            return Ok(TaskTerminalSettlement {
                task: task.clone(),
                preserved_repair_stall: true,
            });
        }
        self.append_session_event_locked(
            &task.session_id,
            "task_status_updated",
            &payload,
            &mut lock,
        )?;
        Ok(TaskTerminalSettlement {
            task: updated,
            preserved_repair_stall: false,
        })
    }

    /// The newest typed terminal outcome for `task_id`, if any (spec 103 Task 6).
    ///
    /// The reader is deliberately exact-identity: unlike a task budget or a
    /// segment total, a terminal outcome describes only the task that stopped.
    /// It never follows `plan_resumed` ancestry, so a continuation task does not
    /// inherit its predecessor's stop. A record for another task, a payload that
    /// does not decode, an embedded identity that disagrees with the event, and
    /// a newer format version are all skipped: a corrupt or future event must
    /// not hide a readable earlier one or attach itself to another task.
    /// Historical logs have no such payload and read as `None`.
    pub fn read_task_outcome(
        &self,
        session_id: &str,
        task_id: &str,
    ) -> Result<Option<crate::task_outcomes::TaskTerminalOutcome>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(None);
        };
        let mut found = None;
        for event in active_events(&content) {
            if event.event_type != "task_status_updated" {
                continue;
            }
            let task = event.payload.get("task").unwrap_or(&event.payload);
            if task.get("id").and_then(|value| value.as_str()) != Some(task_id) {
                continue;
            }
            let Some(value) = event.payload.get("terminalOutcome") else {
                continue;
            };
            let Ok(outcome) =
                serde_json::from_value::<crate::task_outcomes::TaskTerminalOutcome>(value.clone())
            else {
                continue;
            };
            if outcome.format_version > crate::task_outcomes::TASK_TERMINAL_OUTCOME_FORMAT_VERSION {
                continue;
            }
            if outcome.task_id != task_id || outcome.session_id != session_id {
                continue;
            }
            found = Some(outcome);
        }
        Ok(found)
    }

    /// Every task in a session that settled with a typed terminal outcome,
    /// keyed by task id (spec 103 Task 6).
    ///
    /// A reloaded session uses this once instead of re-reading the log per task.
    /// The same identity and version rules as [`Self::read_task_outcome`] apply,
    /// and the newest readable record wins.
    pub fn read_task_outcomes(
        &self,
        session_id: &str,
    ) -> Result<HashMap<String, crate::task_outcomes::TaskTerminalOutcome>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(HashMap::new());
        };
        let mut outcomes = HashMap::new();
        for event in active_events(&content) {
            if event.event_type != "task_status_updated" {
                continue;
            }
            let task = event.payload.get("task").unwrap_or(&event.payload);
            let Some(task_id) = task.get("id").and_then(|value| value.as_str()) else {
                continue;
            };
            let Some(value) = event.payload.get("terminalOutcome") else {
                continue;
            };
            let Ok(outcome) =
                serde_json::from_value::<crate::task_outcomes::TaskTerminalOutcome>(value.clone())
            else {
                continue;
            };
            if outcome.format_version > crate::task_outcomes::TASK_TERMINAL_OUTCOME_FORMAT_VERSION {
                continue;
            }
            if outcome.task_id != task_id || outcome.session_id != session_id {
                continue;
            }
            outcomes.insert(task_id.to_string(), outcome);
        }
        Ok(outcomes)
    }

    /// The latest `failureKind` of every task in the session, keyed by task id.
    ///
    /// Mirrors [`Self::read_task_statuses`], reading only the sibling the
    /// wrapped `task_status_updated` event carries when a failure was named.
    /// A task without one is simply absent, so the two maps stay independent.
    pub fn read_task_failure_kinds(&self, session_id: &str) -> Result<HashMap<String, String>> {
        let path = self.session_log_path(session_id);
        let Ok(content) = fs::read_to_string(path) else {
            return Ok(HashMap::new());
        };
        let mut kinds = HashMap::new();
        for event in active_events(&content) {
            if event.event_type != "task_status_updated" {
                continue;
            }
            let Some(task_id) = event
                .payload
                .get("task")
                .and_then(|value| value.get("id"))
                .and_then(|value| value.as_str())
            else {
                continue;
            };
            let Some(kind) = event
                .payload
                .get("failureKind")
                .and_then(|value| value.as_str())
            else {
                continue;
            };
            kinds.insert(task_id.to_string(), kind.to_string());
        }
        Ok(kinds)
    }

    pub fn append_message(
        &self,
        session_id: &str,
        task_id: Option<&str>,
        role: &str,
        content: &str,
    ) -> Result<ChatMessage> {
        self.append_message_with_kind(session_id, task_id, role, content, None)
    }

    /// [`Self::append_message`] for an entry that is not an ordinary turn.
    ///
    /// `kind` is written as an extra field and read back as `None` by an older
    /// log, so a message written before this existed is indistinguishable from
    /// an ordinary one — which is what it was (spec 66 §5.5).
    pub fn append_message_with_kind(
        &self,
        session_id: &str,
        task_id: Option<&str>,
        role: &str,
        content: &str,
        kind: Option<&str>,
    ) -> Result<ChatMessage> {
        self.append_message_entry(session_id, task_id, role, content, kind, &[], false)
    }

    /// [`Self::append_message`] for a message sent with images (spec 54 §5.7).
    /// The log gets their references, never their bytes.
    pub fn append_message_with_images(
        &self,
        session_id: &str,
        task_id: Option<&str>,
        role: &str,
        content: &str,
        images: &[ImageRef],
    ) -> Result<ChatMessage> {
        self.append_message_entry(session_id, task_id, role, content, None, images, false)
    }

    /// A user message the composer sent, marked as typed (spec 125 D9).
    pub fn append_typed_message(
        &self,
        session_id: &str,
        task_id: Option<&str>,
        content: &str,
    ) -> Result<ChatMessage> {
        self.append_message_entry(session_id, task_id, "user", content, None, &[], true)
    }

    /// [`Self::append_message_with_images`] with the typed mark, for a typed
    /// message that also carries images.
    pub fn append_message_with_images_typed(
        &self,
        session_id: &str,
        task_id: Option<&str>,
        role: &str,
        content: &str,
        images: &[ImageRef],
        typed: bool,
    ) -> Result<ChatMessage> {
        self.append_message_entry(session_id, task_id, role, content, None, images, typed)
    }

    // Keeps the message's written fields together; a struct here would only
    // move the same list one level out, as ChatMessage itself does.
    #[allow(clippy::too_many_arguments)]
    fn append_message_entry(
        &self,
        session_id: &str,
        task_id: Option<&str>,
        role: &str,
        content: &str,
        kind: Option<&str>,
        images: &[ImageRef],
        typed: bool,
    ) -> Result<ChatMessage> {
        let message = ChatMessage {
            id: create_id("msg"),
            session_id: session_id.to_string(),
            task_id: task_id.map(|value| value.to_string()),
            role: role.to_string(),
            content: content.to_string(),
            kind: kind.map(|value| value.to_string()),
            thinking: None,
            images: images.to_vec(),
            typed,
            created_at_ms: now_millis(),
        };
        self.append_session_event(session_id, "message_appended", &message_json(&message))?;
        Ok(message)
    }

    /// Records one round's thinking against the message that round wrote first
    /// (spec 116 D6).
    ///
    /// Its own event rather than a message: a message would break spec 67's
    /// action-summary/result pairing and `endsTheTurn`, and would feed history
    /// replay and search. It follows the message in the log, so a rewind to
    /// before that message drops it with it. `text` is already redacted and
    /// capped by the caller; `chars` is the pre-cap length.
    pub fn append_model_thinking(
        &self,
        session_id: &str,
        task_id: Option<&str>,
        message_id: &str,
        round: u32,
        thinking: &MessageThinking,
    ) -> Result<()> {
        let payload = serde_json::json!({
            "taskId": task_id,
            "messageId": message_id,
            "round": round,
            "text": &thinking.text,
            "chars": thinking.chars,
            "truncated": thinking.truncated,
        });
        self.append_session_event(
            session_id,
            "model_thinking_recorded",
            &serde_json::to_string(&payload).map_err(|error| {
                ClientError::Io(format!("thinking record serialization: {error}"))
            })?,
        )
    }

    /// Every session, archived or not; see [`Self::list_sessions_filtered`].
    pub fn list_sessions(&self, repository_id: Option<&str>) -> Result<Vec<Session>> {
        self.list_sessions_filtered(repository_id, ArchivedFilter::Include)
    }

    /// The sessions of `repository_id` (all repositories for `None`) that
    /// `archived` admits, most recently updated first.
    ///
    /// Origin defaults to the user's own sessions (spec 52 requirement 7); a
    /// caller that wants an MCP server's sessions asks
    /// [`Self::list_sessions_filtered_by_origin`] with
    /// [`OriginFilter::All`].
    pub fn list_sessions_filtered(
        &self,
        repository_id: Option<&str>,
        archived: ArchivedFilter,
    ) -> Result<Vec<Session>> {
        self.list_sessions_filtered_by_origin(repository_id, archived, OriginFilter::default())
    }

    /// [`Self::list_sessions_filtered`] with an explicit origin filter.
    pub fn list_sessions_filtered_by_origin(
        &self,
        repository_id: Option<&str>,
        archived: ArchivedFilter,
        origin: OriginFilter,
    ) -> Result<Vec<Session>> {
        let sessions_dir = self.data_dir.join("sessions");
        let Ok(entries) = fs::read_dir(sessions_dir) else {
            return Ok(Vec::new());
        };
        let mut sessions = Vec::new();
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let content = fs::read_to_string(entry.path())?;
            if let Some(session) = parse_session_log(&content)
                && repository_id
                    .map(|id| id == session.repository_id.as_str())
                    .unwrap_or(true)
                && archived.admits(&session)
                && origin.admits(&session)
            {
                sessions.push(session);
            }
        }
        sessions.sort_by(|left, right| {
            right
                .updated_at_ms
                .cmp(&left.updated_at_ms)
                .then(left.title.cmp(&right.title))
        });
        Ok(sessions)
    }

    pub fn read_session(&self, session_id: &str) -> Result<Option<Session>> {
        let path = self.session_log_path(session_id);
        let Ok(content) = fs::read_to_string(path) else {
            return Ok(None);
        };
        Ok(parse_session_log(&content))
    }

    pub fn rename_session(&self, session_id: &str, title: &str) -> Result<Session> {
        let Some(mut session) = self.read_session(session_id)? else {
            return Err(crate::error::ClientError::InvalidInput(format!(
                "Unknown session: {session_id}"
            )));
        };
        session.title = title.to_string();
        session.updated_at_ms = now_millis();
        self.append_session_event(session_id, "session_renamed", &session_json(&session))?;
        Ok(session)
    }

    /// Archives a session: it keeps its log, worktree and branch and leaves
    /// the default session list (spec 108 D3). `worker_running` is whether the
    /// session is a worker whose process is still alive — only the shell's
    /// supervisor knows that — and archiving one is refused, so a worker
    /// never keeps working out of sight. Archiving an archived session
    /// writes nothing.
    ///
    /// `updated_at_ms` is left alone: archiving is not activity, and an
    /// unarchived session returns to the place in the list it had.
    pub fn archive_session(&self, session_id: &str, worker_running: bool) -> Result<Session> {
        if worker_running {
            return Err(crate::error::ClientError::InvalidInput(
                ARCHIVE_RUNNING_WORKER_REFUSAL.to_string(),
            ));
        }
        let session = self.set_session_archived(session_id, true)?;
        // Archiving ends the session's command approvals (spec 109 D5); an
        // unarchived session starts with none.
        self.revoke_all_command_session_approvals(session_id, "archived")?;
        Ok(session)
    }

    /// Returns an archived session to the default session list. Unarchiving
    /// a session that is not archived writes nothing.
    pub fn unarchive_session(&self, session_id: &str) -> Result<Session> {
        self.set_session_archived(session_id, false)
    }

    fn set_session_archived(&self, session_id: &str, archived: bool) -> Result<Session> {
        let Some(mut session) = self.read_session(session_id)? else {
            return Err(crate::error::ClientError::InvalidInput(format!(
                "Unknown session: {session_id}"
            )));
        };
        if session.archived == archived {
            return Ok(session);
        }
        session.archived = archived;
        let event_type = if archived {
            "session_archived"
        } else {
            "session_unarchived"
        };
        self.append_session_event(session_id, event_type, &session_json(&session))?;
        Ok(session)
    }

    pub fn delete_session(&self, session_id: &str) -> Result<()> {
        // Hold the same per-session lock an append uses, so a worker returning
        // a result cannot recreate the log between this delete and its own
        // existence check (spec 100).
        let _lock = SessionLogLock::acquire(&self.session_lock_path(session_id))?;
        let path = self.session_log_path(session_id);
        if path.exists() {
            fs::remove_file(path)?;
        }
        let progress = crate::worker_progress::progress_path(&self.data_dir, session_id);
        if progress.exists() {
            fs::remove_file(progress)?;
        }
        let saved_request = crate::chat::saved_request_path(&self.data_dir, session_id);
        if saved_request.exists() {
            fs::remove_file(saved_request)?;
        }
        Ok(())
    }

    pub fn read_messages(&self, session_id: &str) -> Result<Vec<ChatMessage>> {
        let path = self.session_log_path(session_id);
        let Ok(content) = fs::read_to_string(path) else {
            return Ok(Vec::new());
        };
        // Rewound events stay in the log but leave the conversation, so a
        // reloaded session shows the position the user rewound to. A thinking
        // event follows its message in the log, so it leaves the conversation
        // with a rewind that removes that message.
        Ok(messages_with_seq(&content)
            .into_iter()
            .map(|(_, message)| message)
            .collect())
    }

    /// [`Self::read_messages`] with each message's event `seq`, the stable anchor
    /// a search hit scrolls to (§5.3). `seq` survives rewinds, where a rendered
    /// list index does not.
    pub fn read_messages_with_seq(&self, session_id: &str) -> Result<Vec<(u64, ChatMessage)>> {
        let path = self.session_log_path(session_id);
        let Ok(content) = fs::read_to_string(path) else {
            return Ok(Vec::new());
        };
        Ok(messages_with_seq(&content))
    }

    /// Appends one conversation compaction (spec 55 §5.3). The full transcript
    /// stays exactly as it was: this is one more event, and [`Self::read_messages`]
    /// keeps returning every message.
    pub fn append_conversation_compaction(
        &self,
        session_id: &str,
        summary: &crate::compaction::ConversationSummary,
    ) -> Result<()> {
        let payload = serde_json::to_string(summary).map_err(|error| {
            crate::error::ClientError::Io(format!("conversation summary serialization: {error}"))
        })?;
        self.append_session_event(session_id, "conversation_compacted", &payload)
    }

    /// Every active compaction, oldest first.
    ///
    /// A payload written in a format version this build does not know is
    /// ignored rather than failing the read: the log is append-only, and an
    /// unreadable summary must degrade to the older one rather than take the
    /// conversation with it.
    pub fn read_conversation_compactions(
        &self,
        session_id: &str,
    ) -> Result<Vec<crate::compaction::ConversationSummary>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(Vec::new());
        };
        let mut summaries = Vec::new();
        for event in active_events(&content) {
            if event.event_type != "conversation_compacted" {
                continue;
            }
            let Ok(summary) = serde_json::from_value::<crate::compaction::ConversationSummary>(
                event.payload.clone(),
            ) else {
                continue;
            };
            if summary.format_version > crate::compaction::SUMMARY_FORMAT_VERSION {
                continue;
            }
            summaries.push(summary);
        }
        Ok(summaries)
    }

    /// The model's view of the conversation (spec 55 §5.3): the newest active
    /// summary plus every active message after its `through_seq`.
    ///
    /// [`Self::read_messages`] is deliberately unchanged. The pair is
    /// requirement 2: compaction reduces what is *sent*, never what is stored.
    pub fn read_conversation(
        &self,
        session_id: &str,
    ) -> Result<crate::compaction::ConversationView> {
        let messages = self.read_messages_with_seq(session_id)?;
        let summary = self.read_conversation_compactions(session_id)?.pop();
        let (summarised_messages, messages) = match &summary {
            Some(summary) => {
                let (covered, after): (Vec<_>, Vec<_>) = messages
                    .into_iter()
                    .partition(|(seq, _)| *seq <= summary.through_seq);
                (
                    covered.len(),
                    after.into_iter().map(|(_, message)| message).collect(),
                )
            }
            None => (
                0,
                messages.into_iter().map(|(_, message)| message).collect(),
            ),
        };
        Ok(crate::compaction::ConversationView {
            summary,
            messages,
            summarised_messages,
        })
    }

    /// Records that a compaction attempt did not run. A diagnostic, not a
    /// compaction: no summary is appended and the transcript is untouched. It
    /// is durable so a user reopening the session can be told why the model's
    /// view begins where it does (spec 55 §5.7).
    pub fn record_conversation_compaction_failure(
        &self,
        session_id: &str,
        reason: &str,
    ) -> Result<()> {
        self.append_session_event(
            session_id,
            "conversation_compaction_failed",
            &format!("{{\"reason\":\"{}\"}}", escape_json(reason)),
        )
    }

    /// Appends one within-turn request-preparation attempt (spec 103 Task 4).
    ///
    /// The stored transcript is untouched: this is one more event, and
    /// [`Self::read_messages`] keeps returning every message. The payload is the
    /// typed, content-safe record — counts, estimates, redacted identities,
    /// hashes and manifest facts, never a tool body.
    pub fn append_within_turn_compaction_attempt(
        &self,
        session_id: &str,
        attempt: &crate::request_preparation::WithinTurnCompactionAttempt,
    ) -> Result<()> {
        let payload = serde_json::to_string(attempt).map_err(|error| {
            crate::error::ClientError::Io(format!(
                "within-turn compaction attempt serialization: {error}"
            ))
        })?;
        self.append_session_event(session_id, "within_turn_compaction", &payload)
    }

    /// Every active within-turn request-preparation attempt, oldest first.
    ///
    /// A payload in a format version this build does not know is skipped rather
    /// than failing the log: the log is append-only and a later reader must not
    /// let one unknown record hide every readable one.
    pub fn read_within_turn_compaction_attempts(
        &self,
        session_id: &str,
    ) -> Result<Vec<crate::request_preparation::WithinTurnCompactionAttempt>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(Vec::new());
        };
        let mut attempts = Vec::new();
        for event in active_events(&content) {
            if event.event_type != "within_turn_compaction" {
                continue;
            }
            let Ok(attempt) = serde_json::from_value::<
                crate::request_preparation::WithinTurnCompactionAttempt,
            >(event.payload.clone()) else {
                continue;
            };
            if attempt.format_version
                > crate::request_preparation::WITHIN_TURN_REQUEST_FORMAT_VERSION
            {
                continue;
            }
            attempts.push(attempt);
        }
        Ok(attempts)
    }

    /// Appends one `segment_started` event (spec 103 Task 5).
    ///
    /// The payload is the typed, content-safe segment record: counts, token
    /// totals, a token source and a digest. It never carries a prompt, plan
    /// prose, tool body, command text, path or finding.
    pub fn append_task_segment_started(
        &self,
        session_id: &str,
        event: &crate::task_segments::TaskSegmentStarted,
    ) -> Result<()> {
        let payload = serde_json::to_string(event).map_err(|error| {
            crate::error::ClientError::Io(format!("task segment started serialization: {error}"))
        })?;
        self.append_session_event(session_id, "segment_started", &payload)
    }

    /// Appends one `segment_finished` event (spec 103 Task 5).
    pub fn append_task_segment_finished(
        &self,
        session_id: &str,
        event: &crate::task_segments::TaskSegmentFinished,
    ) -> Result<()> {
        let payload = serde_json::to_string(event).map_err(|error| {
            crate::error::ClientError::Io(format!("task segment finished serialization: {error}"))
        })?;
        self.append_session_event(session_id, "segment_finished", &payload)
    }

    /// Appends a committed boundary as one finished/started pair (spec 103
    /// Task 5).
    ///
    /// Both facts describe one transition. Writing them as one buffer under the
    /// append lock means a crash cannot leave a finished segment with no
    /// successor boundary record beyond the ordinary torn-last-line case, which
    /// readers treat as "no boundary was committed".
    pub fn append_task_segment_boundary(
        &self,
        session_id: &str,
        finished: &crate::task_segments::TaskSegmentFinished,
        started: &crate::task_segments::TaskSegmentStarted,
    ) -> Result<()> {
        let finished_payload = serde_json::to_string(finished).map_err(|error| {
            crate::error::ClientError::Io(format!("task segment finished serialization: {error}"))
        })?;
        let started_payload = serde_json::to_string(started).map_err(|error| {
            crate::error::ClientError::Io(format!("task segment started serialization: {error}"))
        })?;
        let mut lock = SessionLogLock::acquire(&self.session_lock_path(session_id))?;
        self.append_session_events_locked(
            session_id,
            &[
                ("segment_finished", &finished_payload),
                ("segment_started", &started_payload),
            ],
            &mut lock,
        )
    }

    /// Every typed segment event for `task_id` and its plan-continuation
    /// ancestry, oldest first (spec 103 Task 5).
    ///
    /// Ancestry follows the same `plan_resumed` edges as
    /// [`Self::read_task_budget`], so a continued task keeps its totals. A
    /// payload that does not decode or whose format version is newer than this
    /// build is skipped: the append-only log must not let one unknown record
    /// hide every readable one or make a historical session unreadable.
    pub fn read_task_segments(
        &self,
        session_id: &str,
        task_id: &str,
    ) -> Result<Vec<crate::task_segments::StoredTaskSegment>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(Vec::new());
        };
        let events = active_events(&content);
        let mut carried_from: HashMap<String, String> = HashMap::new();
        for event in &events {
            if event.event_type != "plan_resumed" {
                continue;
            }
            let (Some(event_task), Some(from)) = (event.text("taskId"), event.text("resumedFrom"))
            else {
                continue;
            };
            carried_from.insert(event_task, from);
        }
        let mut ancestry = HashSet::new();
        let mut current = task_id.to_string();
        while ancestry.insert(current.clone()) {
            let Some(from) = carried_from.get(&current) else {
                break;
            };
            current = from.clone();
        }

        let mut segments = Vec::new();
        for event in events {
            // The exact names are `segment_started`/`segment_finished`. The
            // longer spellings were written only by an unreleased build of this
            // same task; accepting them keeps a local session log readable
            // without changing what this build writes.
            let started = matches!(
                event.event_type.as_str(),
                "segment_started" | "task_segment_started"
            );
            let finished = matches!(
                event.event_type.as_str(),
                "segment_finished" | "task_segment_finished"
            );
            if !started && !finished {
                continue;
            }
            let event_task = event.text("taskId").unwrap_or_default();
            if !ancestry.contains(&event_task) {
                continue;
            }
            let typed = if started {
                serde_json::from_value::<crate::task_segments::TaskSegmentStarted>(
                    event.payload.clone(),
                )
                .ok()
                .map(crate::task_segments::TaskSegmentEvent::Started)
            } else {
                serde_json::from_value::<crate::task_segments::TaskSegmentFinished>(
                    event.payload.clone(),
                )
                .ok()
                .map(crate::task_segments::TaskSegmentEvent::Finished)
            };
            let Some(typed_event) = typed else {
                continue;
            };
            if typed_event.format_version() > crate::task_segments::TASK_SEGMENT_FORMAT_VERSION {
                continue;
            }
            segments.push(crate::task_segments::StoredTaskSegment {
                seq: event.seq,
                event: typed_event,
            });
        }
        Ok(segments)
    }

    /// The newest recorded compaction failure, if any *since the last
    /// successful compaction*. A failure before a later success is history; the
    /// marker must describe the state the user is looking at.
    pub fn read_conversation_compaction_failure(&self, session_id: &str) -> Result<Option<String>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(None);
        };
        let mut failure: Option<(u64, String)> = None;
        let mut last_compaction = 0u64;
        for event in active_events(&content) {
            match event.event_type.as_str() {
                "conversation_compacted" => last_compaction = event.seq,
                "conversation_compaction_failed" => {
                    if let Some(reason) = event.text("reason") {
                        failure = Some((event.seq, reason));
                    }
                }
                _ => {}
            }
        }
        Ok(failure
            .filter(|(seq, _)| *seq > last_compaction)
            .map(|(_, reason)| reason))
    }

    /// The highest event `seq` a new compaction may cover today.
    ///
    /// Requirement 5 and §5.4: never across a pending decision, and never across
    /// an action whose outcome is unknown. A turn boundary is normally clear of
    /// both, but a new prompt can arrive while an older task waits, and a crash
    /// can leave an action unfinished; the clamp is what makes the guarantee
    /// independent of those accidents.
    pub fn compaction_limit(&self, session_id: &str) -> Result<u64> {
        let messages = self.read_messages_with_seq(session_id)?;
        let mut limit = messages.last().map(|(seq, _)| *seq).unwrap_or(0);
        for action in self.dangling_actions(session_id)? {
            limit = limit.min(action.seq.saturating_sub(1));
        }
        let statuses = self.read_task_statuses(session_id)?;
        for (task_id, status) in statuses {
            if status != TaskStatus::WaitingForApproval.as_str() {
                continue;
            }
            if self.pending_decision_for(session_id, &task_id)?.is_some()
                && let Some((seq, _)) = messages
                    .iter()
                    .find(|(_, message)| message.task_id.as_deref() == Some(task_id.as_str()))
            {
                limit = limit.min(seq.saturating_sub(1));
            }
        }
        Ok(limit)
    }

    /// Approval decisions recorded at or before `through_seq`, for a summary's
    /// fact half (spec 55 requirement 6).
    ///
    /// Patches and plan approval already live in the session log. Shell-command
    /// decisions do not — they are audit-log events with no session id — so
    /// [`Self::record_conversation_approval`] adds one for each decision as it
    /// happens.
    pub fn read_conversation_approvals_through(
        &self,
        session_id: &str,
        through_seq: u64,
    ) -> Result<Vec<crate::compaction::ApprovalDigest>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(Vec::new());
        };
        let mut approvals = Vec::new();
        for event in active_events(&content) {
            if event.seq > through_seq {
                continue;
            }
            match event.event_type.as_str() {
                "conversation_approval_recorded" => {
                    let Some(kind) = event.text("kind") else {
                        continue;
                    };
                    let Some(id) = event.text("id") else {
                        continue;
                    };
                    let Some(decision) = event.text("decision") else {
                        continue;
                    };
                    approvals.push(crate::compaction::ApprovalDigest {
                        kind,
                        id,
                        decision,
                        subject: event.text("subject"),
                    });
                }
                "plan_approved" => {
                    let Some(task_id) = event.text("taskId") else {
                        continue;
                    };
                    approvals.push(crate::compaction::ApprovalDigest {
                        kind: "plan".to_string(),
                        id: task_id,
                        decision: "approved".to_string(),
                        subject: None,
                    });
                }
                "patch_file_decided" => {
                    let Ok(decision) =
                        serde_json::from_value::<PatchFileDecision>(event.payload.clone())
                    else {
                        continue;
                    };
                    approvals.push(crate::compaction::ApprovalDigest {
                        kind: "patch".to_string(),
                        id: decision.patch_id,
                        decision: if decision.applied {
                            "applied".to_string()
                        } else {
                            "rejected".to_string()
                        },
                        subject: (!decision.paths.is_empty()).then(|| decision.paths.join(", ")),
                    });
                }
                _ => {}
            }
        }
        Ok(approvals)
    }

    /// Records one approval decision in the conversation log, so a later
    /// summary can read it rather than ask a model to remember it (spec 55
    /// requirement 6).
    pub fn record_conversation_approval(
        &self,
        session_id: &str,
        kind: &str,
        id: &str,
        decision: &str,
        subject: Option<&str>,
    ) -> Result<()> {
        let subject = subject
            .map(|value| format!(",\"subject\":\"{}\"", escape_json(value)))
            .unwrap_or_default();
        self.append_session_event(
            session_id,
            "conversation_approval_recorded",
            &format!(
                "{{\"kind\":\"{}\",\"id\":\"{}\",\"decision\":\"{}\"{subject}}}",
                escape_json(kind),
                escape_json(id),
                escape_json(decision)
            ),
        )
    }

    /// The latest recorded status of every task in the session, keyed by task id.
    ///
    /// Tasks are not stored as records but replayed from `task_created`,
    /// `task_status_updated` and the task carried by `worker_return_consumed`
    /// events, so a later event simply overwrites an earlier one. Lets a
    /// reloaded conversation tell a stopped turn from a completed one, which
    /// the message log alone cannot express.
    pub fn read_task_statuses(&self, session_id: &str) -> Result<HashMap<String, String>> {
        let path = self.session_log_path(session_id);
        let Ok(content) = fs::read_to_string(path) else {
            return Ok(HashMap::new());
        };
        let mut statuses = HashMap::new();
        for event in active_events(&content) {
            if !matches!(
                event.event_type.as_str(),
                "task_created" | "task_status_updated" | "worker_return_consumed"
            ) {
                continue;
            }
            // `task_status_updated` may wrap the task as `{"task":…,"error":…}`,
            // and a consumed worker return carries the complete task under
            // `task` beside its return id, so look inside that wrapper when it
            // is there and at the payload itself when it is not. The old reader
            // found these fields by substring across the whole line, which
            // reached into the payload without descending into it — and matched
            // a torn line just as readily as a complete one.
            let task = event.payload.get("task").unwrap_or(&event.payload);
            if let (Some(id), Some(status)) = (
                task.get("id").and_then(|value| value.as_str()),
                task.get("status").and_then(|value| value.as_str()),
            ) {
                statuses.insert(id.to_string(), status.to_string());
            }
        }
        Ok(statuses)
    }

    /// The latest recorded status of the session's newest task — the one
    /// whose first event comes last in the active log — or `None` for a
    /// session with no task.
    ///
    /// The sidebar reads it for every listed session to show which ones wait
    /// on the user or failed (spec 112 requirement 7), so it replays the log
    /// once and keeps nothing but that one status.
    pub fn read_latest_task_status(&self, session_id: &str) -> Result<Option<String>> {
        let path = self.session_log_path(session_id);
        let Ok(content) = fs::read_to_string(path) else {
            return Ok(None);
        };
        let mut latest: Option<(String, String)> = None;
        let mut seen = HashSet::new();
        for event in active_events(&content) {
            if !matches!(
                event.event_type.as_str(),
                "task_created" | "task_status_updated" | "worker_return_consumed"
            ) {
                continue;
            }
            // Same wrapper rule as `read_task_statuses`.
            let task = event.payload.get("task").unwrap_or(&event.payload);
            let (Some(id), Some(status)) = (
                task.get("id").and_then(|value| value.as_str()),
                task.get("status").and_then(|value| value.as_str()),
            ) else {
                continue;
            };
            if seen.insert(id.to_string()) {
                latest = Some((id.to_string(), status.to_string()));
            } else if let Some((latest_id, latest_status)) = latest.as_mut()
                && latest_id == id
            {
                *latest_status = status.to_string();
            }
        }
        Ok(latest.map(|(_, status)| status))
    }

    /// Every task in the session as a full record: the latest status, with the
    /// metadata from whichever event recorded it.
    ///
    /// [`Self::read_task_statuses`] stays the cheap path for the conversation
    /// view, which wants nothing but the status. This exists because resuming a
    /// recovered task means re-sending the prompt the user typed
    /// (`docs/specs/45_crash_recovery_prompt.md` §5.4), and that is in the log
    /// but not in a status map.
    ///
    /// **A status event is not required to carry full metadata**, which is why
    /// a later event is merged rather than substituted. Tasks are replayed from
    /// events rather than stored as records, so a writer that only wants to
    /// move the status legitimately fills the rest with blanks —
    /// `recovery::set_status` and `recovery::fail_task` both do, with only `id`
    /// and `session_id` load-bearing. Substituting wholesale would let a
    /// resumed task lose the prompt that a resume exists to re-send.
    pub fn read_tasks(&self, session_id: &str) -> Result<Vec<Task>> {
        let path = self.session_log_path(session_id);
        let Ok(content) = fs::read_to_string(path) else {
            return Ok(Vec::new());
        };
        // Insertion-ordered by first appearance, so the caller sees tasks in
        // the order the session created them.
        let mut order: Vec<String> = Vec::new();
        let mut tasks: HashMap<String, Task> = HashMap::new();
        for event in active_events(&content) {
            if !matches!(
                event.event_type.as_str(),
                "task_created" | "task_status_updated" | "worker_return_consumed"
            ) {
                continue;
            }
            // Both shapes of `task_status_updated` — flat, and wrapped as
            // `{"task":…,"error":…}` by `await_approval` — plus the task a
            // `worker_return_consumed` event carries with its consumed return.
            let payload = event.payload.get("task").unwrap_or(&event.payload);
            let Some(task) = parse_task_payload(payload) else {
                continue;
            };
            match tasks.get_mut(&task.id) {
                Some(known) => {
                    known.status = task.status;
                    known.completed_at_ms = task.completed_at_ms.or(known.completed_at_ms);
                    // Nothing ever *changes* these, so a blank means "not
                    // recorded on this event" rather than "cleared".
                    if !task.user_prompt.is_empty() {
                        known.user_prompt = task.user_prompt;
                    }
                    if !task.model_provider.is_empty() {
                        known.model_provider = task.model_provider;
                    }
                    if !task.model_name.is_empty() {
                        known.model_name = task.model_name;
                    }
                    if task.created_at_ms > 0 {
                        known.created_at_ms = task.created_at_ms;
                    }
                }
                None => {
                    order.push(task.id.clone());
                    tasks.insert(task.id.clone(), task);
                }
            }
        }
        Ok(order
            .into_iter()
            .filter_map(|id| tasks.remove(&id))
            .collect())
    }

    /// One task in this session, or a clear error naming what was asked for.
    ///
    /// Task-scoped controls use this so a typo cannot write an event keyed to a
    /// task that does not exist.
    pub fn task(&self, session_id: &str, task_id: &str) -> Result<Task> {
        self.read_tasks(session_id)?
            .into_iter()
            .find(|task| task.id == task_id)
            .ok_or_else(|| {
                ClientError::InvalidInput(format!(
                    "Unknown task in session {session_id}: {task_id}"
                ))
            })
    }

    pub fn allow_browser_diagnostics_for_session(
        &self,
        session_id: &str,
        approved_by: &str,
    ) -> Result<()> {
        self.append_session_event(
            session_id,
            "browser_diagnostics_approval_updated",
            &format!(
                "{{\"sessionId\":\"{}\",\"allowed\":true,\"approvedBy\":\"{}\"}}",
                escape_json(session_id),
                escape_json(approved_by)
            ),
        )
    }

    pub fn browser_diagnostics_allowed_for_session(&self, session_id: &str) -> Result<bool> {
        let path = self.session_log_path(session_id);
        let Ok(content) = fs::read_to_string(path) else {
            return Ok(false);
        };
        let mut allowed = false;
        for event in parsed_events(&content).0 {
            if event.event_type != "browser_diagnostics_approval_updated" {
                continue;
            }
            if let Some(value) = event.payload.get("allowed").and_then(|v| v.as_bool()) {
                allowed = value;
            }
        }
        Ok(allowed)
    }

    /// Records **Approve for this session** of `command` in `directory`
    /// (spec 109 D5). The caller has checked that the command qualifies;
    /// this only makes the decision durable, so a restart keeps it.
    pub fn approve_command_for_session(
        &self,
        session_id: &str,
        command: &str,
        directory: &str,
        approved_by: &str,
    ) -> Result<()> {
        self.append_session_event(
            session_id,
            "command_session_approved",
            &serde_json::json!({
                "command": command.trim(),
                "directory": directory,
                "approvedBy": approved_by,
            })
            .to_string(),
        )
    }

    /// Ends one session approval: a covered run changed the repository
    /// (`reason` `changed_repository`, with the changed paths).
    pub fn revoke_command_session_approval(
        &self,
        session_id: &str,
        approval: &CommandSessionApproval,
        reason: &str,
        changed: &[String],
    ) -> Result<()> {
        self.append_session_event(
            session_id,
            "command_session_approval_revoked",
            &serde_json::json!({
                "command": approval.command,
                "directory": approval.directory,
                "reason": reason,
                "changed": changed,
            })
            .to_string(),
        )
    }

    /// Ends every session approval of the session (**Revoke session
    /// approvals**, or archiving it). Writes nothing and returns 0 when there
    /// is none.
    pub fn revoke_all_command_session_approvals(
        &self,
        session_id: &str,
        reason: &str,
    ) -> Result<usize> {
        let count = self.command_session_approvals(session_id)?.len();
        if count > 0 {
            self.append_session_event(
                session_id,
                "command_session_approvals_revoked",
                &serde_json::json!({ "reason": reason, "count": count }).to_string(),
            )?;
        }
        Ok(count)
    }

    /// The session approvals in force, oldest first (spec 109 D5). Only the
    /// lines naming these events are parsed, since the policy asks for them
    /// on every command a session's turn classifies.
    pub fn command_session_approvals(
        &self,
        session_id: &str,
    ) -> Result<Vec<CommandSessionApproval>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(Vec::new());
        };
        let mut approvals: Vec<CommandSessionApproval> = Vec::new();
        for (index, line) in content.lines().enumerate() {
            if !line.contains("\"command_session_approv") {
                continue;
            }
            let Some(event) = parse_event(line, index as u64 + 1) else {
                continue;
            };
            let field = |name: &str| {
                event
                    .payload
                    .get(name)
                    .and_then(|value| value.as_str())
                    .map(str::to_string)
            };
            match event.event_type.as_str() {
                "command_session_approved" => {
                    if let (Some(command), Some(directory)) = (field("command"), field("directory"))
                    {
                        let approval = CommandSessionApproval { command, directory };
                        if !approvals.contains(&approval) {
                            approvals.push(approval);
                        }
                    }
                }
                "command_session_approval_revoked" => {
                    if let (Some(command), Some(directory)) = (field("command"), field("directory"))
                    {
                        approvals.retain(|approval| {
                            approval.command != command || approval.directory != directory
                        });
                    }
                }
                "command_session_approvals_revoked" => approvals.clear(),
                _ => {}
            }
        }
        Ok(approvals)
    }

    /// Appends a memory record to this session's log (spec 28 §5.3).
    ///
    /// Session-scoped memory lives in the session log rather than a memory
    /// file so it cannot outlive its session. The memory store is the only
    /// production caller: it runs the secret, evidence and scope checks before
    /// reaching here. `append_session_event` stays private so a second caller
    /// cannot write a memory around those checks.
    pub(crate) fn append_memory_record(&self, session_id: &str, record: &str) -> Result<()> {
        self.append_session_event(session_id, "memory_recorded", record)
    }

    /// The memory record payloads in a session log, in append order.
    pub(crate) fn memory_records(&self, session_id: &str) -> Result<Vec<String>> {
        let path = self.session_log_path(session_id);
        let Ok(content) = fs::read_to_string(path) else {
            return Ok(Vec::new());
        };
        Ok(active_events(&content)
            .into_iter()
            .filter(|event| event.event_type == "memory_recorded")
            .map(|event| event.payload.to_string())
            .collect())
    }

    /// Appends a proposed memory (spec 29 §5.10).
    ///
    /// A proposal is not an entry and never reaches the memory store by being
    /// read back. It lives in the session log so it survives a reload and a
    /// restart, and dies with its session. The memory store is the only
    /// production caller and has already screened the candidate.
    pub(crate) fn append_memory_proposal(&self, session_id: &str, proposal: &str) -> Result<()> {
        self.append_session_event(session_id, "memory_proposal_proposed", proposal)
    }

    /// Appends a proposal decision: confirmed or dismissed.
    pub(crate) fn append_memory_proposal_decision(
        &self,
        session_id: &str,
        decision: &str,
    ) -> Result<()> {
        self.append_session_event(session_id, "memory_proposal_decided", decision)
    }

    /// Every proposal event in a session log, in append order. The caller
    /// separates proposed from decided so the pending list is one pass and a
    /// rewind drops a proposal with the turn it belongs to.
    pub(crate) fn memory_proposal_records(
        &self,
        session_id: &str,
        event_type: &str,
    ) -> Result<Vec<String>> {
        let path = self.session_log_path(session_id);
        let Ok(content) = fs::read_to_string(path) else {
            return Ok(Vec::new());
        };
        Ok(active_events(&content)
            .into_iter()
            .filter(|event| event.event_type == event_type)
            .map(|event| event.payload.to_string())
            .collect())
    }

    /// Adds a file or range to the context the session carries into every
    /// turn (spec 27 §5.4). Appends an event; it never rewrites the log.
    pub fn add_context_pin(
        &self,
        session_id: &str,
        path: &str,
        range: Option<LineRange>,
    ) -> Result<()> {
        self.append_session_event(
            session_id,
            "context_pin_added",
            &serde_json::json!({
                "sessionId": session_id,
                "path": path,
                "range": range,
            })
            .to_string(),
        )
    }

    /// Removes one pin, identified by `(path, range)` so a second range of the
    /// same file survives. A pair that is not pinned is a no-op.
    pub fn remove_context_pin(
        &self,
        session_id: &str,
        path: &str,
        range: Option<LineRange>,
    ) -> Result<()> {
        self.append_session_event(
            session_id,
            "context_pin_removed",
            &serde_json::json!({
                "sessionId": session_id,
                "path": path,
                "range": range,
            })
            .to_string(),
        )
    }

    pub fn clear_context_pins(&self, session_id: &str) -> Result<()> {
        self.append_session_event(
            session_id,
            "context_pins_cleared",
            &serde_json::json!({ "sessionId": session_id }).to_string(),
        )
    }

    /// The session's pins, newest-wins, in pin order.
    ///
    /// Reads `parsed_events`, not `active_events`: a rewind discards
    /// conversation, not the user's control of what may be sent — the same
    /// reasoning `session_mode` records. A missing or unreadable log is an
    /// empty list, not an error, like the browser-diagnostics approval.
    pub fn context_pins(&self, session_id: &str) -> Result<Vec<ContextPin>> {
        let content = fs::read_to_string(self.session_log_path(session_id)).unwrap_or_default();
        let mut pins: Vec<ContextPin> = Vec::new();
        for event in parsed_events(&content).0 {
            match event.event_type.as_str() {
                "context_pin_added" => {
                    let Some(pin) = context_pin_from_event(&event) else {
                        continue;
                    };
                    if !pins.contains(&pin) {
                        pins.push(pin);
                    }
                }
                "context_pin_removed" => {
                    if let Some(pin) = context_pin_from_event(&event) {
                        pins.retain(|existing| existing != &pin);
                    }
                }
                "context_pins_cleared" => pins.clear(),
                _ => {}
            }
        }
        Ok(pins)
    }

    /// Restricts the session's file-bearing context to `paths` (spec 27 §5.4).
    /// An empty list is a restriction that admits no file content, not a clear.
    pub fn set_context_restriction(&self, session_id: &str, paths: &[String]) -> Result<()> {
        self.append_session_event(
            session_id,
            "context_restriction_set",
            &serde_json::json!({
                "sessionId": session_id,
                "paths": paths,
            })
            .to_string(),
        )
    }

    pub fn clear_context_restriction(&self, session_id: &str) -> Result<()> {
        self.append_session_event(
            session_id,
            "context_restriction_cleared",
            &serde_json::json!({ "sessionId": session_id }).to_string(),
        )
    }

    /// The newest restriction, or `None` when none is set. `Some([])` is an
    /// empty restriction and excludes every file-bearing source.
    pub fn context_restriction(&self, session_id: &str) -> Result<Option<Vec<String>>> {
        let content = fs::read_to_string(self.session_log_path(session_id)).unwrap_or_default();
        let mut restriction = None;
        for event in parsed_events(&content).0 {
            match event.event_type.as_str() {
                "context_restriction_set" => {
                    restriction = Some(
                        event
                            .payload
                            .get("paths")
                            .and_then(|paths| serde_json::from_value(paths.clone()).ok())
                            .unwrap_or_default(),
                    );
                }
                "context_restriction_cleared" => restriction = None,
                _ => {}
            }
        }
        Ok(restriction)
    }

    /// The pages this session has fetched, in fetch order (spec 51 §5.4, D5).
    ///
    /// The `fetch_url` tool appends an `external_reference_fetched` event whose
    /// payload is one [`ExternalReference`] — its converted, redacted, bounded
    /// text and its provenance, never the raw body. The next assembly reads
    /// them here and carries them as the last context category. The read is
    /// `active_events`, so a rewind drops the pages of the turns it discards.
    /// A malformed payload is skipped rather than failing the turn.
    pub fn read_external_references(&self, session_id: &str) -> Result<Vec<ExternalReference>> {
        let path = self.session_log_path(session_id);
        let Ok(content) = fs::read_to_string(path) else {
            return Ok(Vec::new());
        };
        Ok(active_events(&content)
            .into_iter()
            .filter(|event| event.event_type == "external_reference_fetched")
            .filter_map(|event| serde_json::from_value(event.payload).ok())
            .collect())
    }

    /// Records one fetched page for the next assembly (spec 51 §5.4, D5).
    ///
    /// The event payload is exactly [`ExternalReference`]'s serialised form —
    /// the converted, redacted, bounded text and its provenance, never the raw
    /// body — plus `contentHash`, the SHA-256 of that text, so a reader can
    /// tell whether the stored page still matches what the tool returned.
    /// Unknown keys are ignored by [`serde_json::from_value`] in
    /// [`Self::read_external_references`].
    pub fn record_external_reference(
        &self,
        session_id: &str,
        reference: &ExternalReference,
    ) -> Result<()> {
        let mut payload = serde_json::to_value(reference)
            .map_err(|error| ClientError::InvalidInput(error.to_string()))?;
        payload["contentHash"] =
            serde_json::json!(crate::hash::sha256_hex(reference.text.as_bytes()));
        self.append_session_event(
            session_id,
            "external_reference_fetched",
            &payload.to_string(),
        )
    }

    /// The repository paths `read_file` returned during `task_id`, in the order
    /// they were read (spec 51 D9).
    ///
    /// The egress guard compares a URL's query and fragment against the content
    /// of these files. It uses `active_events`, so a rewind discards a read
    /// whose result is no longer in the conversation. Only `read_file` is
    /// recorded: files reached through `search_content`, `read_git_diff` or a
    /// command are deliberately outside this check (`context.md` §4).
    pub fn read_files_in_task(&self, session_id: &str, task_id: &str) -> Result<Vec<String>> {
        let path = self.session_log_path(session_id);
        let Ok(content) = fs::read_to_string(path) else {
            return Ok(Vec::new());
        };
        Ok(active_events(&content)
            .into_iter()
            .filter(|event| event.event_type == "action_started")
            .filter(|event| event.text("action").as_deref() == Some("read_file"))
            .filter(|event| event.text("taskId").as_deref() == Some(task_id))
            .filter_map(|event| event.text("ref"))
            .collect())
    }

    /// The newest `context_assembled` manifest per task (spec 27 §5.3).
    ///
    /// The manifest is an **audit** record, not a session event, so this reads
    /// `<data_dir>/audit/events.jsonl` and keeps the entries whose
    /// `sessionId` matches. A removed item appends a second assembly before the
    /// resumed turn sends anything, so "newest wins" is what makes the
    /// post-send view show what was actually sent rather than what was first
    /// planned. The manifest is stored as one JSON string field by
    /// `audit_fields`; a malformed record is skipped rather than failing the
    /// session read. Audit retention can remove older events, in which case an
    /// old turn simply has no stored manifest — the same shape as a session
    /// written before #26.
    pub fn read_session_context_manifests(
        &self,
        session_id: &str,
    ) -> Result<HashMap<String, crate::context_manager::ContextManifest>> {
        let path = self.data_dir.join("audit").join("events.jsonl");
        let Ok(content) = fs::read_to_string(path) else {
            return Ok(HashMap::new());
        };
        let mut manifests = HashMap::new();
        for value in content
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        {
            if value.get("eventType").and_then(|kind| kind.as_str()) != Some("context_assembled") {
                continue;
            }
            if value.get("sessionId").and_then(|id| id.as_str()) != Some(session_id) {
                continue;
            }
            let Some(task_id) = value.get("taskId").and_then(|id| id.as_str()) else {
                continue;
            };
            let Some(raw) = value.get("manifest").and_then(|raw| raw.as_str()) else {
                continue;
            };
            let Ok(manifest) = serde_json::from_str(raw) else {
                continue;
            };
            manifests.insert(task_id.to_string(), manifest);
        }
        Ok(manifests)
    }

    /// Sets the session's working mode by appending an event; the log is
    /// never rewritten. `set_by` is always `"user"` (`proposal.md` §5.4) —
    /// the field exists so a future non-user origin cannot be introduced
    /// without someone noticing it already asserts otherwise.
    pub fn set_session_mode(
        &self,
        session_id: &str,
        mode: SessionMode,
        set_by: &str,
    ) -> Result<()> {
        self.append_session_event(
            session_id,
            "session_mode_set",
            &format!(
                "{{\"sessionId\":\"{}\",\"mode\":\"{}\",\"setBy\":\"{}\"}}",
                escape_json(session_id),
                mode.as_str(),
                escape_json(set_by)
            ),
        )
    }

    /// The session's current working mode: the newest `session_mode_set`
    /// event's mode, or `Code` (requirement 7's default) when there is none,
    /// or when the session log is missing or unreadable.
    ///
    /// Reads with `parsed_events`, not `active_events`, deliberately: mode is
    /// a capability the user configured, not conversation content, so a
    /// rewind that discards messages must not silently reset what the
    /// session is allowed to do (`docs/specs/20_working_modes/tasks.md`
    /// Task 3).
    // Task 4 calls this once per turn, before tool-list construction; Task 6
    // calls it before the first Layer-3 check.
    pub fn session_mode(&self, session_id: &str) -> SessionMode {
        let path = self.session_log_path(session_id);
        let Ok(content) = fs::read_to_string(path) else {
            return SessionMode::Code;
        };
        let mut mode = SessionMode::Code;
        for event in parsed_events(&content).0 {
            if event.event_type != "session_mode_set" {
                continue;
            }
            if let Some(parsed) = event
                .payload
                .get("mode")
                .and_then(|value| serde_json::from_value(value.clone()).ok())
            {
                mode = parsed;
            }
        }
        mode
    }

    /// Appends `worker_spawned` to the worker's own log: what makes a session a
    /// worker, and the only place its worktree path is kept (spec 57 §5.1 step
    /// 7). Sessions are keyed by repository id, so the worktree cannot be
    /// recovered from the session itself.
    pub fn record_worker_spawned(
        &self,
        worker_session_id: &str,
        record: &WorkerRecord,
    ) -> Result<()> {
        let mut payload = serde_json::to_value(record)
            .map_err(|error| crate::error::ClientError::InvalidInput(error.to_string()))?;
        payload["sessionId"] = serde_json::Value::from(worker_session_id);
        self.append_session_event(worker_session_id, "worker_spawned", &payload.to_string())
    }

    /// Appends `worker_spawned` to the parent's log, carrying only the worker's
    /// session id. `workerSessionId` is what tells it apart from the worker's
    /// own record, which has the same event type.
    pub fn record_worker_child(
        &self,
        parent_session_id: &str,
        worker_session_id: &str,
    ) -> Result<()> {
        let payload = serde_json::json!({
            "sessionId": parent_session_id,
            "workerSessionId": worker_session_id,
        });
        self.append_session_event(parent_session_id, "worker_spawned", &payload.to_string())
    }

    /// Whether `session_id` is a worker whose process is running now, judged
    /// by #46's registry (spec 57 correction C12). Crash recovery leaves such a
    /// session alone: its tasks are in flight in that process.
    pub fn has_live_worker(&self, session_id: &str) -> Result<bool> {
        Ok(self.worker_record(session_id)?.is_some()
            && crate::process_registry::live_worker_registered(&self.data_dir, session_id)?)
    }

    /// [`Self::has_live_worker`] widened to spec 110's session hosts: a live
    /// host process holds the session's work, so its tasks are in flight
    /// there, not left by a crash. Crash recovery asks this.
    pub fn has_live_host(&self, session_id: &str) -> Result<bool> {
        Ok(self.has_live_worker(session_id)?
            || crate::process_registry::live_session_host_registered(&self.data_dir, session_id)?)
    }

    /// The session's own worker record, or `None` for an ordinary session.
    ///
    /// Reads with `parsed_events`, not `active_events`, for the reason
    /// [`Self::session_mode`] does: being a worker is what the session is, not
    /// conversation content, and a rewind must not turn a worker back into a
    /// session that is offered handoffs.
    pub fn worker_record(&self, session_id: &str) -> Result<Option<WorkerRecord>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(None);
        };
        Ok(parsed_events(&content)
            .0
            .iter()
            .filter(|event| event.event_type == "worker_spawned")
            .filter(|event| event.payload.get("workerSessionId").is_none())
            .filter_map(|event| serde_json::from_value(event.payload.clone()).ok())
            .next_back())
    }

    /// Records, in a worker's own log, the plan the user approved in the
    /// parent session before handing it to this worker (spec 108 D7).
    ///
    /// Written by the spawn, before the worker process starts, so the worker's
    /// first turn always finds it. A separate event rather than a field on
    /// [`WorkerRecord`]: the record describes where the worker runs, this is a
    /// decision the user took about its work.
    pub fn record_handed_plan(&self, worker_session_id: &str, handed: &HandedPlan) -> Result<()> {
        let mut payload = serde_json::to_value(handed)
            .map_err(|error| crate::error::ClientError::InvalidInput(error.to_string()))?;
        payload["sessionId"] = serde_json::Value::from(worker_session_id);
        self.append_session_event(
            worker_session_id,
            "worker_plan_handed",
            &payload.to_string(),
        )
    }

    /// The plan the user approved before handing it to this worker, if any.
    pub fn handed_plan(&self, session_id: &str) -> Result<Option<HandedPlan>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(None);
        };
        Ok(parsed_events(&content)
            .0
            .iter()
            .filter(|event| event.event_type == "worker_plan_handed")
            .filter_map(|event| serde_json::from_value(event.payload.clone()).ok())
            .next_back())
    }

    /// The workers started from this session, oldest first.
    pub fn worker_children(&self, parent_session_id: &str) -> Result<Vec<String>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(parent_session_id)) else {
            return Ok(Vec::new());
        };
        let mut children: Vec<String> = Vec::new();
        for event in parsed_events(&content).0 {
            if event.event_type != "worker_spawned" {
                continue;
            }
            if let Some(child) = event.text("workerSessionId")
                && !children.contains(&child)
            {
                children.push(child);
            }
        }
        Ok(children)
    }

    /// The worker's result has already been returned once for this task.
    ///
    /// Checked against every return event, consumed or not: a consumed result
    /// must not be re-appended and then appear as a new pending one (§2). The
    /// caller holds the session's append lock, so the check and the append it
    /// guards are one atomic step even against another process.
    fn worker_return_exists_locked(
        &self,
        parent_session_id: &str,
        worker_session_id: &str,
        task_id: &str,
    ) -> Result<bool> {
        let Ok(content) = fs::read_to_string(self.session_log_path(parent_session_id)) else {
            return Ok(false);
        };
        Ok(parsed_events(&content).0.iter().any(|event| {
            event.event_type == "worker_returned"
                && event.text("workerSessionId").as_deref() == Some(worker_session_id)
                && event.text("taskId").as_deref() == Some(task_id)
        }))
    }

    /// Appends one redacted worker return to `return_record.parent_session_id`.
    ///
    /// Returns `true` when the event was written and `false` when this worker
    /// task already has a return. The method is idempotent per worker task, so
    /// restarting a worker or re-reading its progress file cannot duplicate it.
    /// `scanner` redacts the branch, worktree and response before persistence;
    /// the caller never gets a second chance to send them anywhere. The parent
    /// must still exist: a return after deletion is an error, never a recreated
    /// log or ghost session.
    pub fn record_worker_return(
        &self,
        return_record: &WorkerReturn,
        scanner: &SecretScanner,
    ) -> Result<bool> {
        let parent_session_id = &return_record.parent_session_id;
        let mut lock = SessionLogLock::acquire(&self.session_lock_path(parent_session_id))?;
        // A deleted parent must not be recreated by a worker that finishes
        // afterwards. Checking under the same lock closes the window where a
        // delete lands between this check and the append.
        if self.read_session(parent_session_id)?.is_none() {
            return Err(crate::error::ClientError::InvalidInput(format!(
                "Unknown session: {parent_session_id}"
            )));
        }
        if self.worker_return_exists_locked(
            parent_session_id,
            &return_record.worker_session_id,
            &return_record.task_id,
        )? {
            return Ok(false);
        }
        let mut payload = serde_json::to_value(return_record)
            .map_err(|error| crate::error::ClientError::InvalidInput(error.to_string()))?;
        payload["branch"] = serde_json::Value::String(scanner.redact(&return_record.branch).text);
        payload["worktree"] =
            serde_json::Value::String(scanner.redact(&return_record.worktree).text);
        payload["response"] =
            serde_json::Value::String(scanner.redact(&return_record.response).text);
        self.append_session_event_locked(
            parent_session_id,
            "worker_returned",
            &payload.to_string(),
            &mut lock,
        )?;
        Ok(true)
    }

    /// Every return for this parent that has not been consumed, in log order.
    ///
    /// Read from `parsed_events`, not `active_events`: a return is control
    /// communication from the worker process, so rewinding the parent's
    /// conversation must not resurrect a consumed result or hide a pending
    /// one.
    pub fn pending_worker_returns(&self, parent_session_id: &str) -> Result<Vec<WorkerReturn>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(parent_session_id)) else {
            return Ok(Vec::new());
        };
        let events = parsed_events(&content).0;
        let consumed: HashSet<String> = events
            .iter()
            .filter(|event| event.event_type == "worker_return_consumed")
            .filter_map(|event| event.text("returnId"))
            .collect();
        Ok(events
            .iter()
            .filter(|event| event.event_type == "worker_returned")
            .filter_map(|event| serde_json::from_value::<WorkerReturn>(event.payload.clone()).ok())
            .filter(|record| !consumed.contains(&record.return_id))
            .collect())
    }

    /// Consumes one pending return and creates its parent task atomically.
    ///
    /// Under the parent session's cross-process append lock this verifies the
    /// return is still pending, creates the parent task with its final id and
    /// the canonical continuation prompt, and appends the `consumed` marker
    /// bound to that task id. A crash after this returns leaves one consumed
    /// return and one ordinary `Created` task for recovery; a failure before
    /// it leaves the return pending and safe to retry. `Ok(None)` means the
    /// return was already consumed, so no task was created and no model call
    /// should happen.
    pub fn consume_worker_return_and_create_task(
        &self,
        parent_session_id: &str,
        return_id: &str,
        prompt: &str,
        model_provider: &str,
        model_name: &str,
    ) -> Result<Option<ConsumedWorkerReturn>> {
        let mut lock = SessionLogLock::acquire(&self.session_lock_path(parent_session_id))?;
        let Ok(content) = fs::read_to_string(self.session_log_path(parent_session_id)) else {
            return Ok(None);
        };
        let events = parsed_events(&content).0;
        let consumed: HashSet<String> = events
            .iter()
            .filter(|event| event.event_type == "worker_return_consumed")
            .filter_map(|event| event.text("returnId"))
            .collect();
        let is_pending = events.iter().any(|event| {
            event.event_type == "worker_returned"
                && event.text("returnId").as_deref() == Some(return_id)
                && event.text("parentSessionId").as_deref() == Some(parent_session_id)
                && !consumed.contains(return_id)
        });
        if !is_pending {
            return Ok(None);
        }
        let position = latest_seq(&content);
        let task = Task {
            id: create_id("task"),
            session_id: parent_session_id.to_string(),
            status: TaskStatus::Created,
            user_prompt: prompt.to_string(),
            model_provider: model_provider.to_string(),
            model_name: model_name.to_string(),
            created_at_ms: now_millis(),
            completed_at_ms: None,
        };
        let task_value: serde_json::Value = serde_json::from_str(&task_json(&task))
            .map_err(|error| crate::error::ClientError::InvalidInput(error.to_string()))?;
        let payload = serde_json::json!({
            "sessionId": parent_session_id,
            "returnId": return_id,
            "taskId": task.id,
            "consumedAtMs": now_millis() as u64,
            "task": task_value,
        })
        .to_string();
        // One event is the whole transaction: a single valid JSON line both
        // consumes the return and contains the complete created task.
        self.append_session_event_locked(
            parent_session_id,
            "worker_return_consumed",
            &payload,
            &mut lock,
        )?;
        Ok(Some(ConsumedWorkerReturn { task, position }))
    }

    /// Every worker session whose record names `source_repository`, across all
    /// repository ids: each worktree is its own repository id, so the source
    /// is the only thing a project's workers share. Compared as given, so
    /// callers pass the same canonical form they recorded.
    /// Every session that has a worker record, whatever its source.
    pub fn worker_sessions(&self) -> Result<Vec<Session>> {
        let mut workers = Vec::new();
        for session in self.list_sessions(None)? {
            if self.worker_record(&session.id)?.is_some() {
                workers.push(session);
            }
        }
        Ok(workers)
    }

    pub fn worker_sessions_for_source(&self, source_repository: &Path) -> Result<Vec<Session>> {
        let mut workers = Vec::new();
        for session in self.list_sessions(None)? {
            if self
                .worker_record(&session.id)?
                .is_some_and(|record| record.source_repository == source_repository)
            {
                workers.push(session);
            }
        }
        Ok(workers)
    }

    /// Marks an ordinary user message as a steering note (spec 57 §5.4). A
    /// marker event rather than a field on `ChatMessage`: adding an origin
    /// field would change every message's serialized form for one flag.
    pub fn record_steering_note(&self, session_id: &str, message_id: &str) -> Result<()> {
        let payload = serde_json::json!({
            "sessionId": session_id,
            "messageId": message_id,
        });
        self.append_session_event(session_id, "steering_note_added", &payload.to_string())
    }

    /// Records that Damaian suggested running `task_id` in a worker, beside
    /// the plan review or patch card `card_id` (spec 107 D3, option C).
    ///
    /// Durable so the suggestion is made once per task — its whole
    /// continuation chain — however many patches, reloads or restarts follow.
    pub fn record_worker_suggestion_offered(
        &self,
        session_id: &str,
        task_id: &str,
        kind: &str,
        card_id: &str,
    ) -> Result<()> {
        let payload = serde_json::json!({
            "sessionId": session_id,
            "taskId": task_id,
            "kind": kind,
            "cardId": card_id,
        });
        self.append_session_event(
            session_id,
            "worker_suggestion_offered",
            &payload.to_string(),
        )
    }

    /// Records that `task_id` is an ordinary planless task that continues
    /// after a verified patch (spec 107 D3): an agentic Code-mode turn paused
    /// on its patch. Its patches then verify per change and the completion
    /// floor runs once, when the model answers. A one-shot edit proposal never
    /// writes this, so its patch still settles the task with the whole floor.
    pub fn record_planless_continuation(&self, session_id: &str, task_id: &str) -> Result<()> {
        let payload = serde_json::json!({ "sessionId": session_id, "taskId": task_id });
        self.append_session_event(session_id, "planless_task_continues", &payload.to_string())
    }

    /// Whether any task in `task_id`'s continuation chain was recorded by
    /// [`Self::record_planless_continuation`].
    pub fn planless_continues(&self, session_id: &str, task_id: &str) -> Result<bool> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(false);
        };
        let marked: Vec<String> = active_events(&content)
            .into_iter()
            .filter(|event| event.event_type == "planless_task_continues")
            .filter_map(|event| event.text("taskId"))
            .collect();
        if marked.is_empty() {
            return Ok(false);
        }
        let chain = self.task_continuation_chain(session_id, task_id)?;
        Ok(marked.iter().any(|task| chain.contains(task)))
    }

    /// Every worker suggestion recorded in the session, as `(task id, card
    /// id)` in log order.
    pub fn worker_suggestion_offers(&self, session_id: &str) -> Result<Vec<(String, String)>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(Vec::new());
        };
        Ok(active_events(&content)
            .into_iter()
            .filter(|event| event.event_type == "worker_suggestion_offered")
            .filter_map(|event| Some((event.text("taskId")?, event.text("cardId")?)))
            .collect())
    }

    /// Sets [`TaskStatus::WaitingForApproval`] and records which stored
    /// proposal the task is waiting on, so recovery can reattach it (§5.5).
    pub fn await_approval(&self, task: &Task, pending: &PendingApprovalRef) -> Result<Task> {
        let mut updated = task.clone();
        updated.status = TaskStatus::WaitingForApproval;
        let payload = format!(
            "{{\"task\":{},\"pendingApproval\":{{\"kind\":\"{}\",\"proposalId\":\"{}\"}}}}",
            task_json(&updated),
            escape_json(&pending.kind),
            escape_json(&pending.proposal_id)
        );
        self.append_session_event(&task.session_id, "task_status_updated", &payload)?;
        Ok(updated)
    }

    /// The proposal a task is waiting on, from the most recent status event
    /// that recorded one. `None` when the task is not awaiting approval, or
    /// when it was set by a version that did not record the link.
    pub fn pending_approval_for(
        &self,
        session_id: &str,
        task_id: &str,
    ) -> Result<Option<PendingApprovalRef>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(None);
        };
        let mut found = None;
        for event in active_events(&content) {
            if event.event_type != "task_status_updated" {
                continue;
            }
            let task = event.payload.get("task").unwrap_or(&event.payload);
            if task.get("id").and_then(|value| value.as_str()) != Some(task_id) {
                continue;
            }
            // A later status event without a pending approval clears an earlier
            // one: the task has moved on, and a stale link would reattach a
            // proposal the user already decided about.
            found = event.payload.get("pendingApproval").and_then(|pending| {
                Some(PendingApprovalRef {
                    kind: pending.get("kind")?.as_str()?.to_string(),
                    proposal_id: pending.get("proposalId")?.as_str()?.to_string(),
                })
            });
        }
        Ok(found)
    }

    /// Sets [`TaskStatus::WaitingForApproval`] for a task waiting on the user's
    /// answer to `question` (spec 50 §5.2). The link goes under its own key,
    /// `pendingQuestion`, never `pendingApproval`, so [`Self::pending_approval_for`]
    /// can never return a question.
    pub fn await_answer(&self, task: &Task, question: &PendingQuestionRef) -> Result<Task> {
        if self
            .question_state(&task.session_id, question.question_id())?
            .is_none()
        {
            return Err(crate::error::ClientError::InvalidInput(format!(
                "Unknown question: {}",
                question.question_id()
            )));
        }
        let mut updated = task.clone();
        updated.status = TaskStatus::WaitingForApproval;
        let payload = format!(
            "{{\"task\":{},\"pendingQuestion\":{{\"questionId\":\"{}\"}}}}",
            task_json(&updated),
            escape_json(question.question_id())
        );
        self.append_session_event(&task.session_id, "task_status_updated", &payload)?;
        Ok(updated)
    }

    /// What the task is waiting on, from the newest status event that records
    /// it. `None` when it is waiting on nothing, or when the newest status
    /// event carries no link.
    pub fn pending_decision_for(
        &self,
        session_id: &str,
        task_id: &str,
    ) -> Result<Option<PendingDecision>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(None);
        };
        let mut found = None;
        for event in active_events(&content) {
            if event.event_type != "task_status_updated" {
                continue;
            }
            let task = event.payload.get("task").unwrap_or(&event.payload);
            if task.get("id").and_then(|value| value.as_str()) != Some(task_id) {
                continue;
            }
            found = if let Some(pending) = event.payload.get("pendingApproval") {
                (|| {
                    Some(PendingDecision::Approval(PendingApprovalRef {
                        kind: pending.get("kind")?.as_str()?.to_string(),
                        proposal_id: pending.get("proposalId")?.as_str()?.to_string(),
                    }))
                })()
            } else {
                event
                    .payload
                    .get("pendingQuestion")
                    .and_then(|pending| pending.get("questionId")?.as_str())
                    .map(|id| {
                        PendingDecision::Question(PendingQuestionRef::recorded(id.to_string()))
                    })
            };
        }
        Ok(found)
    }

    /// Records a question the model asked (spec 50 §5.6). The input must
    /// already be redacted: the chat loop runs the secret scanner before it
    /// gets here. An input that breaks a bound is refused, not stored.
    pub fn record_question_asked(
        &self,
        session_id: &str,
        task_id: &str,
        question: &PendingQuestionRef,
        input: &AskUserInput,
    ) -> Result<()> {
        input
            .validate()
            .map_err(crate::error::ClientError::InvalidInput)?;
        let payload = serde_json::json!({
            "questionId": question.question_id(),
            "sessionId": session_id,
            "taskId": task_id,
            "question": input.question,
            "options": input.options,
            "allowFreeText": input.allow_free_text,
            "createdAtMs": now_millis() as u64,
        });
        self.append_session_event(session_id, "question_asked", &payload.to_string())
    }

    /// Records one change to a turn's notes (spec 65 §5.6).
    ///
    /// The full text after the change is stored, already redacted by the chat
    /// loop; `chars` is the size of the change and `total_chars` the running
    /// record. The latest event for a task is that task's notes, and reading
    /// goes through `active_events`, so a rewind drops the notes with the turn
    /// they belong to.
    pub fn record_turn_notes(
        &self,
        session_id: &str,
        task_id: &str,
        replace: bool,
        carried: bool,
        text: &str,
        chars: usize,
    ) -> Result<()> {
        let payload = serde_json::json!({
            "taskId": task_id,
            "replace": replace,
            "carried": carried,
            "text": text,
            "chars": chars,
            "totalChars": text.chars().count(),
        });
        self.append_session_event(session_id, "turn_notes", &payload.to_string())
    }

    /// Every task's latest notes in a session (spec 65 §5.6), keyed by task id.
    ///
    /// Reads `active_events`, so after a rewind the notes of a rewound-away
    /// turn are gone and the turn before it is the previous turn — the same
    /// rule `read_tasks` and `read_messages` already follow.
    pub fn read_turn_notes(&self, session_id: &str) -> Result<BTreeMap<String, TurnNotes>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(BTreeMap::new());
        };
        let mut notes = BTreeMap::new();
        for event in active_events(&content) {
            if event.event_type != "turn_notes" {
                continue;
            }
            let (Some(task_id), Some(text)) = (event.text("taskId"), event.text("text")) else {
                continue;
            };
            notes.insert(
                task_id,
                TurnNotes {
                    text,
                    carried: event
                        .payload
                        .get("carried")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false),
                    chars: event
                        .number("chars")
                        .and_then(|value| usize::try_from(value).ok())
                        .unwrap_or(0),
                    total_chars: event
                        .number("totalChars")
                        .and_then(|value| usize::try_from(value).ok())
                        .unwrap_or(0),
                },
            );
        }
        Ok(notes)
    }

    /// Records the user's answer. Refused when the question is unknown,
    /// already answered, or the answer does not fit it. An answered question
    /// is never re-asked, and is never answered twice either (requirement 4).
    pub fn record_question_answered(
        &self,
        session_id: &str,
        question_id: &str,
        answer: &str,
        selected_option: Option<usize>,
    ) -> Result<QuestionState> {
        let Some(mut state) = self.question_state(session_id, question_id)? else {
            return Err(crate::error::ClientError::InvalidInput(format!(
                "Unknown question: {question_id}"
            )));
        };
        if state.answer.is_some() {
            return Err(crate::error::ClientError::InvalidInput(format!(
                "Question {question_id} is already answered"
            )));
        }
        validate_answer(&state.input(), answer, selected_option)
            .map_err(crate::error::ClientError::InvalidInput)?;
        let mut payload = serde_json::json!({
            "id": create_id("msg"),
            "questionId": question_id,
            "sessionId": session_id,
            "taskId": state.task_id,
            "answer": answer,
            "createdAtMs": now_millis() as u64,
        });
        if let Some(index) = selected_option {
            payload["selectedOption"] = serde_json::json!(index);
        }
        self.append_session_event(session_id, "question_answered", &payload.to_string())?;
        state.answer = Some((answer.to_string(), selected_option));
        Ok(state)
    }

    /// A question and its answer, replayed from the active conversation. A
    /// question rewound past is `None`.
    pub fn question_state(
        &self,
        session_id: &str,
        question_id: &str,
    ) -> Result<Option<QuestionState>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(None);
        };
        let mut state: Option<QuestionState> = None;
        for event in active_events(&content) {
            if event.text("questionId").as_deref() != Some(question_id) {
                continue;
            }
            match event.event_type.as_str() {
                "question_asked" => state = parse_question_asked(&event),
                "question_answered" => {
                    if let (Some(state), Some(answer)) = (state.as_mut(), event.text("answer")) {
                        let selected = event
                            .payload
                            .get("selectedOption")
                            .and_then(|value| value.as_u64())
                            .and_then(|value| usize::try_from(value).ok());
                        state.answer = Some((answer, selected));
                    }
                }
                _ => {}
            }
        }
        Ok(state)
    }

    /// How many questions a task has asked, for the per-turn cap (§5.3). Read
    /// from the log, so a resumed turn counts what it already asked.
    pub fn questions_asked_in_task(&self, session_id: &str, task_id: &str) -> Result<usize> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(0);
        };
        Ok(active_events(&content)
            .iter()
            .filter(|event| event.event_type == "question_asked")
            .filter(|event| event.text("taskId").as_deref() == Some(task_id))
            .count())
    }

    /// Appends one run's token usage. One event per call that reached the
    /// provider, never rewritten — spec 19 §5.4 follows spec 17's append-only
    /// rule, so a partial total is correct rather than absent.
    ///
    /// `marker_id` ties the event to the `action_started` marker for that
    /// call, so recovery can tell a call it has already accounted for from one
    /// it has not. `reason` explains a non-obvious estimate — a stopped
    /// stream, a lost call — and is always a fixed literal chosen here, never
    /// free text from a model, a file, or a provider.
    ///
    /// Requirement 7 is satisfied by construction: every field written is a
    /// number, an id, or the configured provider and model name.
    ///
    /// `model` is the provider and model the call ran on (spec 108 D5), so a
    /// task whose model was switched mid-task records both. `None` only where
    /// the call's model is not known, such as a call lost to a crash.
    #[allow(clippy::too_many_arguments)] // Every argument is one field of the event being written.
    pub fn record_task_usage(
        &self,
        task: &Task,
        model: Option<CallModel<'_>>,
        run_id: &str,
        marker_id: Option<&str>,
        usage: TokenUsage,
        reported_cost: Option<f64>,
        reason: Option<&str>,
    ) -> Result<()> {
        self.record_task_usage_for_task_id(
            &task.session_id,
            &task.id,
            model,
            run_id,
            marker_id,
            usage,
            reported_cost,
            reason,
        )
    }

    /// [`Self::record_task_usage`] for a caller that holds ids rather than a
    /// [`Task`] — recovery replays from the log and never rebuilds one.
    #[allow(clippy::too_many_arguments)] // Every argument is one field of the event being written.
    pub fn record_task_usage_for_task_id(
        &self,
        session_id: &str,
        task_id: &str,
        model: Option<CallModel<'_>>,
        run_id: &str,
        marker_id: Option<&str>,
        usage: TokenUsage,
        reported_cost: Option<f64>,
        reason: Option<&str>,
    ) -> Result<()> {
        // Absent rather than empty when the call's model is unknown, so the
        // reader treats it exactly like an event written before spec 108.
        let model = match model {
            Some(model) => format!(
                ",\"modelProvider\":\"{}\",\"modelName\":\"{}\"",
                escape_json(model.provider),
                escape_json(model.name)
            ),
            None => String::new(),
        };
        let cost = match reported_cost {
            Some(cost) => format!("{cost}"),
            None => "null".to_string(),
        };
        let marker = match marker_id {
            Some(marker_id) => format!(",\"markerId\":\"{}\"", escape_json(marker_id)),
            None => String::new(),
        };
        let reason = match reason {
            Some(reason) => format!(",\"reason\":\"{}\"", escape_json(reason)),
            None => String::new(),
        };
        // Omitted entirely when the provider reported no split, rather than
        // written as a zero. The reader defaults a missing key to "not
        // reported", so an event written today by a provider that says nothing
        // is indistinguishable from one written before the field existed —
        // which is correct, because both mean the same thing. Spec 49 §5.2.
        let cached = match usage.cached_input_tokens {
            Some(cached) => format!(",\"cachedInputTokens\":{cached}"),
            None => String::new(),
        };
        self.append_session_event(
            session_id,
            "task_usage_recorded",
            &format!(
                "{{\"taskId\":\"{}\",\"runId\":\"{}\"{}{},\"inputTokens\":{},\"outputTokens\":{}{},\"source\":\"{}\",\"reportedCost\":{}{}}}",
                escape_json(task_id),
                escape_json(run_id),
                model,
                marker,
                usage.input_tokens,
                usage.output_tokens,
                cached,
                usage.source.as_str(),
                cost,
                reason
            ),
        )
    }

    /// Every task's summed usage, keyed by task id.
    ///
    /// A task with no usage events is **absent** from the map rather than
    /// present with a zero. That is the difference between "not recorded" and
    /// "used nothing", and it is what lets a session written before usage
    /// existed report honestly instead of claiming a free turn.
    ///
    /// Reads **all** events rather than only the active conversation, for the
    /// same reason [`Self::dangling_actions`] does: a rewind moves the
    /// conversation back, but what was billed was billed.
    pub fn read_task_usage(&self, session_id: &str) -> Result<HashMap<String, TaskUsage>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(HashMap::new());
        };
        let mut totals: HashMap<String, TaskUsage> = HashMap::new();
        let mut every_run_costed: HashMap<String, bool> = HashMap::new();
        // The model each task was created with: the first entry of its
        // `models`, ahead of anything its calls recorded (spec 108 D5).
        let mut starting_models: HashMap<String, TaskModel> = HashMap::new();
        for event in parsed_events(&content).0 {
            if event.event_type == "task_created" {
                if let (Some(id), Some(provider), Some(name)) = (
                    event.text("id"),
                    event.text("modelProvider"),
                    event.text("modelName"),
                ) && !name.is_empty()
                {
                    starting_models
                        .entry(id)
                        .or_insert(TaskModel { provider, name });
                }
                continue;
            }
            if event.event_type != "task_usage_recorded" {
                continue;
            }
            let Some(task_id) = event.text("taskId") else {
                continue;
            };
            // Optional on read: a call recorded before spec 108 names no
            // model, and is still counted.
            let call_model = match (event.text("modelProvider"), event.text("modelName")) {
                (Some(provider), Some(name)) if !name.is_empty() => {
                    Some(TaskModel { provider, name })
                }
                _ => None,
            };
            let input = event
                .payload
                .get("inputTokens")
                .and_then(|value| value.as_u64())
                .unwrap_or(0);
            let output = event
                .payload
                .get("outputTokens")
                .and_then(|value| value.as_u64())
                .unwrap_or(0);
            // An absent or unrecognised source is treated as an estimate: the
            // weaker claim is the safe default, and a version that does not
            // understand a future source must not upgrade it to measured.
            let source = event
                .text("source")
                .and_then(|value| UsageSource::parse(&value))
                .unwrap_or(UsageSource::Estimated);
            let cost = event
                .payload
                .get("reportedCost")
                .and_then(|value| value.as_f64());
            // Absent means the provider reported no split. Spec 49's rule that
            // silence is not zero, at the read boundary: an event written
            // before the field existed and one written today by a provider
            // that says nothing are the same fact and read the same way.
            let cached = event
                .payload
                .get("cachedInputTokens")
                .and_then(|value| value.as_u64());

            let costed = every_run_costed.entry(task_id.clone()).or_insert(true);
            *costed = *costed && cost.is_some();

            let total = totals.entry(task_id).or_insert(TaskUsage {
                input_tokens: 0,
                output_tokens: 0,
                source: UsageSource::Measured,
                reported_cost: None,
                run_count: 0,
                cached_input_tokens: None,
                cache_reported_input_tokens: 0,
                runs_without_cache_report: 0,
                models: Vec::new(),
            });
            if let Some(model) = call_model
                && !total.models.contains(&model)
            {
                total.models.push(model);
            }
            total.input_tokens += input;
            total.output_tokens += output;
            total.run_count += 1;
            match cached {
                Some(cached) => {
                    total.cached_input_tokens =
                        Some(total.cached_input_tokens.unwrap_or(0) + cached);
                    total.cache_reported_input_tokens += input;
                }
                None => total.runs_without_cache_report += 1,
            }
            if source == UsageSource::Estimated {
                total.source = UsageSource::Estimated;
            }
            total.reported_cost = Some(total.reported_cost.unwrap_or(0.0) + cost.unwrap_or(0.0));
        }
        for (task_id, total) in totals.iter_mut() {
            if !every_run_costed.get(task_id).copied().unwrap_or(false) {
                total.reported_cost = None;
            }
            if let Some(starting) = starting_models.remove(task_id) {
                total.models.retain(|model| *model != starting);
                total.models.insert(0, starting);
            }
        }
        Ok(totals)
    }

    /// The usage an approved task budget has spent: the sum over `task_id`'s
    /// continuation chain (spec 106 Task 4).
    ///
    /// A verification, repair or continuation runs as a new task that carries
    /// the same plan and budget, so its spend is the chain's, not its own. The
    /// totals follow [`Self::read_task_usage`]'s rules: estimated when any term
    /// is, a cost only when every term reported one, a cache split only from
    /// the runs that reported one. `None` when no task in the chain has a usage
    /// record, so a request with no provable spend still fails closed.
    pub fn read_budget_usage(&self, session_id: &str, task_id: &str) -> Result<Option<TaskUsage>> {
        // The chain includes `task_id` itself; a set, so each task counts once.
        let mut chain = self.task_continuation_chain(session_id, task_id)?;
        chain.insert(task_id.to_string());
        let usage = self.read_task_usage(session_id)?;
        let mut total: Option<TaskUsage> = None;
        let mut every_cost = true;
        for member in &chain {
            let Some(part) = usage.get(member) else {
                continue;
            };
            every_cost &= part.reported_cost.is_some();
            let sum = total.get_or_insert(TaskUsage {
                input_tokens: 0,
                output_tokens: 0,
                source: UsageSource::Measured,
                reported_cost: Some(0.0),
                run_count: 0,
                cached_input_tokens: None,
                cache_reported_input_tokens: 0,
                runs_without_cache_report: 0,
                models: Vec::new(),
            });
            for model in &part.models {
                if !sum.models.contains(model) {
                    sum.models.push(model.clone());
                }
            }
            sum.input_tokens += part.input_tokens;
            sum.output_tokens += part.output_tokens;
            sum.run_count += part.run_count;
            if part.source == UsageSource::Estimated {
                sum.source = UsageSource::Estimated;
            }
            sum.reported_cost =
                Some(sum.reported_cost.unwrap_or(0.0) + part.reported_cost.unwrap_or(0.0));
            if let Some(cached) = part.cached_input_tokens {
                sum.cached_input_tokens = Some(sum.cached_input_tokens.unwrap_or(0) + cached);
            }
            sum.cache_reported_input_tokens += part.cache_reported_input_tokens;
            sum.runs_without_cache_report += part.runs_without_cache_report;
        }
        if let Some(sum) = total.as_mut()
            && !every_cost
        {
            sum.reported_cost = None;
        }
        Ok(total)
    }

    /// Records `action_started` and returns the marker that must be finished.
    ///
    /// Requirement 2: a durable marker before a consequential action starts and
    /// another after it finishes, so a crash between the two is detectable as a
    /// specific action with an unknown outcome.
    pub fn start_action(
        &self,
        task: &Task,
        action: &str,
        reference: &str,
        side_effecting: bool,
    ) -> Result<ActionMarker> {
        self.start_action_with_estimate(task, action, reference, side_effecting, None)
    }

    /// [`Self::start_action`], additionally recording the input-token estimate
    /// for a model call.
    ///
    /// The estimate has to be durable *before* the call, because after a crash
    /// the request object is gone: recovery has the marker and nothing else,
    /// and would otherwise have only a zero to account a billed call with.
    /// `None` for every action that is not a model call. Spec 19 §5.5.
    pub fn start_action_with_estimate(
        &self,
        task: &Task,
        action: &str,
        reference: &str,
        side_effecting: bool,
        estimated_input_tokens: Option<u64>,
    ) -> Result<ActionMarker> {
        let marker = ActionMarker {
            id: create_id("action"),
            session_id: task.session_id.clone(),
            task_id: task.id.clone(),
            action: action.to_string(),
            reference: reference.to_string(),
        };
        let estimate = match estimated_input_tokens {
            Some(tokens) => format!(",\"estimatedInputTokens\":{tokens}"),
            None => String::new(),
        };
        self.append_session_event(
            &marker.session_id,
            "action_started",
            &format!(
                "{{\"markerId\":\"{}\",\"taskId\":\"{}\",\"action\":\"{}\",\"ref\":\"{}\",\"sideEffecting\":{}{}}}",
                escape_json(&marker.id),
                escape_json(&marker.task_id),
                escape_json(&marker.action),
                escape_json(&marker.reference),
                side_effecting,
                estimate
            ),
        )?;
        Ok(marker)
    }

    /// The `markerId` of every action that already has a usage event.
    ///
    /// Recovery runs at every launch, so "has this call been accounted for"
    /// has to be answerable from the log rather than from a flag held in
    /// memory. Without it, one crash would inflate the reported spend on
    /// every subsequent start.
    pub fn usage_marker_ids(&self, session_id: &str) -> Result<HashSet<String>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(HashSet::new());
        };
        Ok(parsed_events(&content)
            .0
            .into_iter()
            .filter(|event| event.event_type == "task_usage_recorded")
            .filter_map(|event| event.text("markerId"))
            .collect())
    }

    /// Records `action_finished`, consuming the marker.
    pub fn finish_action(&self, marker: ActionMarker, outcome: &str) -> Result<()> {
        self.write_action_finished(&marker, outcome, None, false)
    }

    /// Finishes an action the user's Stop ended part-way (spec 109 D8): its
    /// outcome is `unknown`, and `stoppedByUser` says the stop is why. Only
    /// the code that saw its own action cut short calls this, so a command
    /// that timed out by itself (also `unknown`) is never mistaken for one
    /// the user stopped.
    pub fn finish_action_stopped_by_user(&self, marker: ActionMarker) -> Result<()> {
        self.write_action_finished(&marker, "unknown", None, true)
    }

    /// Finishes an action from its durable record rather than an in-memory
    /// marker.
    ///
    /// Recovery holds a [`DanglingAction`], not the `ActionMarker` the original
    /// caller lost to the crash. Spec 101 uses this to close the
    /// completion-settlement marker after it has recomputed and written the
    /// status, so the log does not keep reporting a window that is now settled.
    /// The fields come from the `action_started` event; nothing is re-derived.
    /// Crate-private because this is recovery's implementation detail, not a
    /// general way to finish an arbitrary marker.
    pub(crate) fn finish_recorded_action(
        &self,
        session_id: &str,
        action: &DanglingAction,
        outcome: &str,
    ) -> Result<()> {
        self.append_session_event(
            session_id,
            "action_finished",
            &format!(
                "{{\"markerId\":\"{}\",\"taskId\":\"{}\",\"action\":\"{}\",\"ref\":\"{}\",\"outcome\":\"{}\"}}",
                escape_json(&action.marker_id),
                escape_json(&action.task_id),
                escape_json(&action.action),
                escape_json(&action.reference),
                escape_json(outcome)
            ),
        )
    }

    /// [`Self::finish_action`] for a command, recording the exit code and
    /// deriving the outcome from it.
    ///
    /// Split out rather than folded into `finish_action` because the outcome is
    /// a *function* of the exit code and must not be passed in beside it: two
    /// callers could then disagree, and the log would carry a `"failed"` next
    /// to an exit code of zero with nothing to say which was right.
    ///
    /// `None` maps to `"unknown"`, never to `"ok"`. A killed or signalled
    /// command reports no code (`command_runner.rs`, `output.status.code()`),
    /// and mapping absence to success is how "never represent an unrun check as
    /// passed" gets violated by an `unwrap_or(0)`. See
    /// `docs/specs/21_task_plan_progress_and_budget/proposal.md` §5.3.
    pub fn finish_command_action(
        &self,
        marker: ActionMarker,
        exit_code: Option<i32>,
    ) -> Result<()> {
        let outcome = match exit_code {
            Some(0) => "ok",
            Some(_) => "failed",
            None => "unknown",
        };
        self.write_action_finished(&marker, outcome, exit_code, false)
    }

    fn write_action_finished(
        &self,
        marker: &ActionMarker,
        outcome: &str,
        exit_code: Option<i32>,
        stopped_by_user: bool,
    ) -> Result<()> {
        let mut code = match exit_code {
            Some(code) => format!(",\"exitCode\":{code}"),
            None => String::new(),
        };
        if stopped_by_user {
            code.push_str(",\"stoppedByUser\":true");
        }
        self.append_session_event(
            &marker.session_id,
            "action_finished",
            &format!(
                "{{\"markerId\":\"{}\",\"taskId\":\"{}\",\"action\":\"{}\",\"ref\":\"{}\",\"outcome\":\"{}\"{}}}",
                escape_json(&marker.id),
                escape_json(&marker.task_id),
                escape_json(&marker.action),
                escape_json(&marker.reference),
                escape_json(outcome),
                code
            ),
        )
    }

    /// Appends the plan a turn will work through.
    ///
    /// See `docs/specs/21_task_plan_progress_and_budget/proposal.md` §5.2. Plan
    /// state goes in the session log rather than a second store, so
    /// requirement 5's "recovered after restart" is the same replay that
    /// already recovers task status — and a crash mid-step loses nothing
    /// already recorded.
    pub fn create_plan(&self, task: &Task, plan: &crate::plan::TaskPlan) -> Result<()> {
        self.append_plan(task, "plan_created", plan)
    }

    /// Appends the user's revision of a plan, keeping the original in the log.
    ///
    /// §5.5: both the plan Damaian proposed and the plan the user approved are
    /// history, and a revision that overwrote the original would leave the log
    /// unable to say what was suggested.
    pub fn revise_plan(&self, task: &Task, plan: &crate::plan::TaskPlan) -> Result<()> {
        self.append_plan(task, "plan_revised", plan)
    }

    fn append_plan(
        &self,
        task: &Task,
        event_type: &str,
        plan: &crate::plan::TaskPlan,
    ) -> Result<()> {
        // The plan's own `task_id` is authoritative and is not re-derived from
        // `task` here: `resume_plan` writes a plan whose `task_id` it has
        // deliberately rewritten, and silently overwriting that would send the
        // carried plan back to the task it came from.
        let payload = serde_json::to_string(plan).map_err(|error| {
            crate::error::ClientError::Io(format!("plan serialization: {error}"))
        })?;
        self.append_session_event(&task.session_id, event_type, &payload)
    }

    /// Carries a plan forward onto a new task, keeping the original readable
    /// under the task that made it.
    ///
    /// `context.md` §3.1: a task is one turn, so the resumed turn is a *new*
    /// task with a new id and [`Self::read_task_plan`] is keyed on that id.
    /// Without this, §5.4's "the plan survives, so the user can raise the
    /// ceiling and resume" is true of the log and false of the user.
    ///
    /// Step state comes across verbatim, evidence included. A step that was
    /// `InProgress` stays open — work resumes on it — and a completed step
    /// keeps what confirmed it, or the resumed plan would re-run work it can
    /// already show was done and downgrade a verified step to an unverified one
    /// on the way through.
    ///
    /// A task with no plan carries nothing rather than an empty plan: `None`
    /// and a zero-step plan are different facts.
    pub fn resume_plan(&self, task: &Task, from_task_id: &str) -> Result<()> {
        let Some(plan) = self.read_task_plan(&task.session_id, from_task_id)? else {
            return Ok(());
        };
        let payload = resumed_plan_payload(&plan, task, from_task_id)?;
        self.append_session_event(&task.session_id, "plan_resumed", &payload)
    }

    /// Carries an incomplete or failed task's plan into a new run in one
    /// locked transaction (spec 101 Task 3; `failed` since spec 114 D4).
    ///
    /// The latest task must still be the named task, must still be
    /// `incomplete` or `failed` (and, when failed, its verification must not
    /// have ended at the repair limit), and must carry the exact completion report the prompt was
    /// built from. Comparing the whole report under the lock is what refuses a
    /// second click, a stale browser control, or a request whose task was
    /// re-settled between rendering and clicking. The source plan is carried
    /// whenever the task has one — not only when a step is still open — because
    /// an `incomplete` settlement can rest on an unmet required check while
    /// every step is terminal, or on blocked steps (2026-11-04 review fix R2).
    /// Its `plan_resumed` edge is written in the same event batch as
    /// `task_created`, so a crash cannot leave a continuation task without the
    /// work and completion obligations it promised to carry.
    ///
    /// `None` means nothing was written: the caller must not start a model
    /// call. The new task is ordinary `Created`, not approved and not granted
    /// any command, patch, check, question or fallback permission.
    pub fn continue_incomplete_task(
        &self,
        session_id: &str,
        source_task_id: &str,
        expected_report: &CompletionGateReport,
        prompt: &str,
        model_provider: &str,
        model_name: &str,
    ) -> Result<Option<ContinuedTask>> {
        let mut lock = SessionLogLock::acquire(&self.session_lock_path(session_id))?;
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(None);
        };
        let Some(source) = self.read_tasks(session_id)?.into_iter().last() else {
            return Ok(None);
        };
        if source.id != source_task_id || !continuable_status(&source.status) {
            return Ok(None);
        }
        // At the repair limit, spec 96's Continue repair is the one action the
        // engine offers (spec 114 D4), so this route does not open a second.
        if source.status == TaskStatus::Failed
            && self.task_verification_outcome(session_id, source_task_id)?
                == Some(crate::verification::VerificationOutcome::RepairLimitExhausted)
        {
            return Ok(None);
        }
        let Some(current_report) = self.read_completion_report(session_id, source_task_id)? else {
            return Ok(None);
        };
        if current_report != *expected_report {
            return Ok(None);
        }
        let task = Task {
            id: create_id("task"),
            session_id: session_id.to_string(),
            status: TaskStatus::Created,
            user_prompt: prompt.to_string(),
            model_provider: model_provider.to_string(),
            model_name: model_name.to_string(),
            created_at_ms: now_millis(),
            completed_at_ms: None,
        };
        let plan_payload = self
            .read_task_plan(session_id, source_task_id)?
            .map(|plan| resumed_plan_payload(&plan, &task, source_task_id))
            .transpose()?;
        let task_payload = task_json(&task);
        let mut events = vec![("task_created", task_payload.as_str())];
        if let Some(payload) = plan_payload.as_deref() {
            events.push(("plan_resumed", payload));
        }
        self.append_session_events_locked(session_id, &events, &mut lock)?;
        Ok(Some(ContinuedTask {
            task,
            position: latest_seq(&content),
        }))
    }

    /// Records that the user accepts a blocked step of the newest ended task,
    /// and starts the plan's next pending step, as a finished step does.
    ///
    /// Read and written under the session's lock, so a second click or a card
    /// of an earlier task writes nothing: `None`.
    pub fn accept_blocked_step(
        &self,
        session_id: &str,
        task_id: &str,
        step_id: &str,
    ) -> Result<Option<Task>> {
        use crate::plan::{Evidence, StepStatus};
        let mut lock = SessionLogLock::acquire(&self.session_lock_path(session_id))?;
        let Some(task) = self
            .read_tasks(session_id)?
            .into_iter()
            .last()
            .filter(|task| task.id == task_id && continuable_status(&task.status))
        else {
            return Ok(None);
        };
        let Some(mut plan) = self.read_task_plan(session_id, task_id)? else {
            return Ok(None);
        };
        let now = now_millis();
        let Some(step) = plan
            .steps
            .iter_mut()
            .find(|step| step.id == step_id && crate::completion::step_can_be_accepted(step))
        else {
            return Ok(None);
        };
        step.evidence.push(Evidence::AcceptedByUser {});
        step.status = StepStatus::Completed;
        step.completed_at_ms = Some(now);
        let mut changed = vec![step.clone()];
        let is_held = plan
            .steps
            .iter()
            .any(|step| matches!(step.status, StepStatus::InProgress | StepStatus::Blocked));
        if !is_held
            && let Some(next) = plan
                .steps
                .iter_mut()
                .find(|step| step.status == StepStatus::Pending)
        {
            next.status = StepStatus::InProgress;
            next.started_at_ms = Some(now);
            changed.push(next.clone());
        }
        let payloads = changed
            .iter()
            .map(|step| plan_step_payload(task_id, step))
            .collect::<Result<Vec<_>>>()?;
        let events = payloads
            .iter()
            .map(|payload| ("plan_step_updated", payload.as_str()))
            .collect::<Vec<_>>();
        self.append_session_events_locked(session_id, &events, &mut lock)?;
        Ok(Some(task))
    }

    /// The command lines this session ran, by the hash a plan step's evidence
    /// keeps instead of the text. Raw, as the log holds them: redact before
    /// showing one.
    pub fn commands_by_hash(&self, session_id: &str) -> Result<HashMap<String, String>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(HashMap::new());
        };
        Ok(active_events(&content)
            .into_iter()
            .filter(|event| {
                event.event_type == "action_started"
                    && event.text("action").as_deref() == Some("run_command")
            })
            .filter_map(|event| event.text("ref"))
            .map(|command| (crate::hash::sha256(&command), command))
            .collect())
    }

    /// Appends one more piece of evidence to whichever step is open.
    ///
    /// For work that lands *outside* the turn that planned it: a patch is
    /// proposed in one turn and applied later, after that turn has ended, so
    /// the apply path has evidence and no in-memory plan to put it on.
    ///
    /// Appends rather than replaces, and does nothing when no step is open. A
    /// step that has already closed reached its status from its own evidence,
    /// and adding to it afterwards would change the answer to a question that
    /// was already settled.
    pub fn append_step_evidence(
        &self,
        session_id: &str,
        task_id: &str,
        evidence: crate::plan::Evidence,
    ) -> Result<()> {
        let Some(plan) = self.read_task_plan(session_id, task_id)? else {
            return Ok(());
        };
        let Some(mut open) = plan
            .steps
            .into_iter()
            .find(|step| step.status == crate::plan::StepStatus::InProgress)
        else {
            return Ok(());
        };
        open.evidence.push(evidence);
        let step_json = serde_json::to_string(&open).map_err(|error| {
            crate::error::ClientError::Io(format!("plan step serialization: {error}"))
        })?;
        self.append_session_event(
            session_id,
            "plan_step_updated",
            &format!(
                "{{\"taskId\":\"{}\",\"step\":{}}}",
                escape_json(task_id),
                step_json
            ),
        )
    }

    /// Appends one step's new state.
    ///
    /// The step is written **whole** rather than as a delta. A partial update
    /// would need the reader to know which absent field means "unchanged" and
    /// which means "cleared" — and spec 17's rule is that the log says what is
    /// true, not what changed, precisely so a reader never has to guess.
    pub fn update_plan_step(&self, task: &Task, step: &crate::plan::PlanStep) -> Result<()> {
        self.append_session_event(
            &task.session_id,
            "plan_step_updated",
            &plan_step_payload(&task.id, step)?,
        )
    }

    /// The task's plan as of the newest event for each step, or `None` when the
    /// task has no plan at all.
    ///
    /// `None` and an empty plan are different facts: a trivial turn gets no
    /// plan (§5.1), which is not the same as a plan that proposed no steps.
    ///
    /// Reads **active** events, unlike [`Self::read_task_usage`]. A rewind
    /// moves the conversation back, and a plan is part of the conversation —
    /// whereas what was billed was billed regardless of where the conversation
    /// now sits.
    pub fn read_task_plan(
        &self,
        session_id: &str,
        task_id: &str,
    ) -> Result<Option<crate::plan::TaskPlan>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(None);
        };
        let mut plan: Option<crate::plan::TaskPlan> = None;
        for event in active_events(&content) {
            match event.event_type.as_str() {
                "plan_created" | "plan_revised" | "plan_resumed" => {
                    let Ok(created) =
                        serde_json::from_value::<crate::plan::TaskPlan>(event.payload.clone())
                    else {
                        continue;
                    };
                    // A session holds every task's plan, so the reader selects.
                    if created.task_id == task_id {
                        plan = Some(created);
                    }
                }
                // Spec 103 Task 2: a reviewed revision approved together with a
                // budget travels in the approval payload. It is current exactly
                // as a `plan_revised` plan would be, while `plan_created` and
                // any earlier revision remain earlier events in the log.
                "plan_approved" => {
                    let Ok(approval) =
                        serde_json::from_value::<PlanApproval>(event.payload.clone())
                    else {
                        continue;
                    };
                    if approval.task_id == task_id
                        && let Some(reviewed) = replayable_approved_plan(approval)
                    {
                        plan = Some(reviewed);
                    }
                }
                "plan_step_updated" => {
                    let Some(current) = plan.as_mut() else {
                        continue;
                    };
                    if event.text("taskId").as_deref() != Some(task_id) {
                        continue;
                    }
                    let Some(updated) = event.payload.get("step").cloned().and_then(|value| {
                        serde_json::from_value::<crate::plan::PlanStep>(value).ok()
                    }) else {
                        continue;
                    };
                    // A step id the plan does not contain is ignored rather
                    // than appended. The step list is set by `plan_created` and
                    // `plan_revised`; letting an update introduce a step would
                    // let the log grow a plan nobody wrote.
                    if let Some(existing) =
                        current.steps.iter_mut().find(|step| step.id == updated.id)
                    {
                        *existing = updated;
                    }
                }
                _ => {}
            }
        }
        Ok(plan)
    }

    /// Every task's plan in the session, in one pass.
    ///
    /// [`Self::read_task_plan`] answers for one task and re-reads the log to do
    /// it, which is right for a turn that only has its own plan in hand. A
    /// session view needs all of them, and calling the single-task reader once
    /// per task would read the whole log once per task — quadratic in exactly
    /// the sessions that are already the longest.
    pub fn read_session_plans(
        &self,
        session_id: &str,
    ) -> Result<HashMap<String, crate::plan::TaskPlan>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(HashMap::new());
        };
        let mut plans: HashMap<String, crate::plan::TaskPlan> = HashMap::new();
        for event in active_events(&content) {
            match event.event_type.as_str() {
                "plan_created" | "plan_revised" | "plan_resumed" => {
                    if let Ok(created) =
                        serde_json::from_value::<crate::plan::TaskPlan>(event.payload.clone())
                    {
                        plans.insert(created.task_id.clone(), created);
                    }
                }
                "plan_approved" => {
                    let Ok(approval) =
                        serde_json::from_value::<PlanApproval>(event.payload.clone())
                    else {
                        continue;
                    };
                    let task_id = approval.task_id.clone();
                    if let Some(reviewed) = replayable_approved_plan(approval) {
                        plans.insert(task_id, reviewed);
                    }
                }
                "plan_step_updated" => {
                    let Some(task_id) = event.text("taskId") else {
                        continue;
                    };
                    let Some(current) = plans.get_mut(&task_id) else {
                        continue;
                    };
                    let Some(updated) = event.payload.get("step").cloned().and_then(|value| {
                        serde_json::from_value::<crate::plan::PlanStep>(value).ok()
                    }) else {
                        continue;
                    };
                    // Same rule as the single-task reader: an update may not
                    // introduce a step the plan does not have.
                    if let Some(existing) =
                        current.steps.iter_mut().find(|step| step.id == updated.id)
                    {
                        *existing = updated;
                    }
                }
                _ => {}
            }
        }
        Ok(plans)
    }

    /// Appends one browser diagnostic run (spec 12 `context.md` §3.3). The
    /// record must already be redacted: this store writes what it is given.
    pub fn append_web_diagnostic(
        &self,
        session_id: &str,
        record: &crate::web_diagnostics::WebDiagnosticRecord,
    ) -> Result<()> {
        let payload = serde_json::to_string(record).map_err(|error| {
            crate::error::ClientError::Io(format!("web diagnostic serialization: {error}"))
        })?;
        self.append_session_event(session_id, "web_diagnostic_recorded", &payload)
    }

    /// Every task's diagnostic runs, keyed by task id, in log order. Reads
    /// `active_events`, so a rewound turn's diagnostics go with it, as its
    /// plan does.
    pub fn read_session_web_diagnostics(
        &self,
        session_id: &str,
    ) -> Result<HashMap<String, Vec<crate::web_diagnostics::WebDiagnosticRecord>>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(HashMap::new());
        };
        let mut records: HashMap<String, Vec<crate::web_diagnostics::WebDiagnosticRecord>> =
            HashMap::new();
        for event in active_events(&content) {
            if event.event_type != "web_diagnostic_recorded" {
                continue;
            }
            if let Ok(record) =
                serde_json::from_value::<crate::web_diagnostics::WebDiagnosticRecord>(event.payload)
            {
                records
                    .entry(record.task_id.clone())
                    .or_default()
                    .push(record);
            }
        }
        Ok(records)
    }

    /// Appends one patch-file decision (spec 23 `context.md` §1). The apply and
    /// reject paths call this even when the decision will not settle the patch,
    /// so a later decision can complete the set.
    pub fn append_patch_file_decision(
        &self,
        session_id: &str,
        decision: &PatchFileDecision,
    ) -> Result<()> {
        let payload = serde_json::to_string(decision).map_err(|error| {
            crate::error::ClientError::Io(format!("patch file decision serialization: {error}"))
        })?;
        self.append_session_event(session_id, "patch_file_decided", &payload)
    }

    /// Appends the record that a patch was superseded because its files
    /// changed after its preview (spec 115 requirement 6).
    pub fn append_patch_superseded(&self, session_id: &str, event: &PatchSuperseded) -> Result<()> {
        let payload = serde_json::to_string(event).map_err(|error| {
            crate::error::ClientError::Io(format!("patch superseded serialization: {error}"))
        })?;
        self.append_session_event(session_id, "patch_superseded", &payload)
    }

    /// Every superseded patch in the session, in log order.
    pub fn read_patch_superseded(&self, session_id: &str) -> Result<Vec<PatchSuperseded>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(Vec::new());
        };
        Ok(active_events(&content)
            .into_iter()
            .filter(|event| event.event_type == "patch_superseded")
            .filter_map(|event| serde_json::from_value::<PatchSuperseded>(event.payload).ok())
            .collect())
    }

    /// Appends the record that files of an applied patch were rolled back.
    pub fn append_patch_rolled_back(
        &self,
        session_id: &str,
        event: &PatchRolledBack,
    ) -> Result<()> {
        let payload = serde_json::to_string(event).map_err(|error| {
            crate::error::ClientError::Io(format!("patch rollback serialization: {error}"))
        })?;
        self.append_session_event(session_id, "patch_rolled_back", &payload)
    }

    /// Records that the user took back changes of a whole task (spec 128).
    pub(crate) fn append_task_changes_undone(
        &self,
        session_id: &str,
        event: &TaskChangesUndone,
    ) -> Result<()> {
        let payload = serde_json::to_string(event).map_err(|error| {
            crate::error::ClientError::Io(format!("task undo serialization: {error}"))
        })?;
        self.append_session_event(session_id, "task_changes_undone", &payload)
    }

    pub(crate) fn read_task_changes_undone(
        &self,
        session_id: &str,
    ) -> Result<Vec<TaskChangesUndone>> {
        Ok(self.undone_events(session_id).0)
    }

    /// The undos that no request has told the model about yet.
    pub(crate) fn untold_task_changes_undone(
        &self,
        session_id: &str,
    ) -> Result<Vec<TaskChangesUndone>> {
        let (mut events, told) = self.undone_events(session_id);
        Ok(events.split_off(told))
    }

    pub(crate) fn mark_task_undo_told(&self, session_id: &str, task_id: &str) -> Result<()> {
        let payload = serde_json::json!({ "taskId": task_id }).to_string();
        self.append_session_event(session_id, "task_undo_told", &payload)
    }

    /// Every undo in the active log, and how many of them the model knows.
    fn undone_events(&self, session_id: &str) -> (Vec<TaskChangesUndone>, usize) {
        let content = fs::read_to_string(self.session_log_path(session_id)).unwrap_or_default();
        let mut events = Vec::new();
        let mut told = 0;
        for event in active_events(&content) {
            match event.event_type.as_str() {
                "task_changes_undone" => events.extend(serde_json::from_value(event.payload)),
                "task_undo_told" => told = events.len(),
                _ => {}
            }
        }
        (events, told)
    }

    /// The tasks of the session that wrote a patch or ran a command that
    /// changed files.
    pub(crate) fn tasks_that_changed_files(&self, session_id: &str) -> Result<HashSet<String>> {
        let content = fs::read_to_string(self.session_log_path(session_id)).unwrap_or_default();
        Ok(active_events(&content)
            .into_iter()
            .filter(|event| match event.event_type.as_str() {
                "patch_file_decided" => {
                    serde_json::from_value::<PatchFileDecision>(event.payload.clone())
                        .is_ok_and(|decision| decision.applied)
                }
                "verification_due" => {
                    event.text("patchId").is_none_or(|patch| patch.is_empty())
                        && event
                            .payload
                            .get("paths")
                            .and_then(serde_json::Value::as_array)
                            .is_some_and(|paths| !paths.is_empty())
                }
                _ => false,
            })
            .filter_map(|event| event.text("taskId"))
            .collect())
    }

    /// The tasks of the session in which Damaian wrote a patch by itself.
    pub(crate) fn tasks_with_automatic_changes(&self, session_id: &str) -> Result<HashSet<String>> {
        Ok(self
            .read_all_patch_file_decisions(session_id)?
            .into_iter()
            .filter(|decision| decision.applied && decision.automatic)
            .map(|decision| decision.task_id)
            .collect())
    }

    /// All turns of the tasks in which Damaian wrote a patch by itself.
    pub(crate) fn tasks_changed_without_review(&self, session_id: &str) -> Result<HashSet<String>> {
        let automatic = self.tasks_with_automatic_changes(session_id)?;
        if automatic.is_empty() {
            return Ok(automatic);
        }
        Ok(self
            .whole_tasks(session_id)?
            .into_iter()
            .filter(|chain| !chain.is_disjoint(&automatic))
            .flatten()
            .collect())
    }

    /// Records that the user has opened the review of a task's changes.
    pub(crate) fn append_task_changes_reviewed(
        &self,
        session_id: &str,
        event: &TaskChangesReviewed,
    ) -> Result<()> {
        let payload = serde_json::to_string(event).map_err(|error| {
            crate::error::ClientError::Io(format!("task review serialization: {error}"))
        })?;
        self.append_session_event(session_id, "task_changes_reviewed", &payload)
    }

    /// Every event of the session that decided something about a patch, and
    /// the patches a task still waits on.
    pub fn read_patch_events(&self, session_id: &str) -> Result<PatchEvents> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(PatchEvents::default());
        };
        let mut events = Vec::new();
        // Each task's newest status event decides what it waits on, as in
        // `pending_approval_for`: one without a link clears an earlier one.
        let mut waiting: BTreeMap<String, Option<String>> = BTreeMap::new();
        let mut review_reasons = BTreeMap::new();
        for event in active_events(&content) {
            match event.event_type.as_str() {
                "patch_needs_review" => {
                    if let (Some(patch), Some(reason)) =
                        (event.text("patchId"), event.text("reason"))
                    {
                        review_reasons.insert(patch, reason);
                    }
                }
                "patch_file_decided" => {
                    events.extend(serde_json::from_value(event.payload).map(PatchEvent::Decided));
                }
                "patch_superseded" => {
                    events
                        .extend(serde_json::from_value(event.payload).map(PatchEvent::Superseded));
                }
                "patch_rolled_back" => {
                    events
                        .extend(serde_json::from_value(event.payload).map(PatchEvent::RolledBack));
                }
                "task_status_updated" => {
                    let task = event.payload.get("task").unwrap_or(&event.payload);
                    let Some(task_id) = task.get("id").and_then(|id| id.as_str()) else {
                        continue;
                    };
                    let patch_id = event
                        .payload
                        .get("pendingApproval")
                        .filter(|pending| {
                            pending.get("kind").and_then(|kind| kind.as_str()) == Some("patch")
                        })
                        .and_then(|pending| pending.get("proposalId")?.as_str())
                        .map(str::to_string);
                    waiting.insert(task_id.to_string(), patch_id);
                }
                _ => {}
            }
        }
        Ok(PatchEvents {
            events,
            pending: waiting.into_values().flatten().collect(),
            review_reasons,
        })
    }

    pub(crate) fn append_patch_needs_review(
        &self,
        session_id: &str,
        patch_id: &str,
        reason: &str,
    ) -> Result<()> {
        let payload = serde_json::json!({ "patchId": patch_id, "reason": reason }).to_string();
        self.append_session_event(session_id, "patch_needs_review", &payload)
    }

    /// Records the line a reloaded conversation shows for `task_id` instead of
    /// its request (see [`TurnNotice`]).
    pub fn append_turn_notice(&self, session_id: &str, notice: &TurnNotice) -> Result<()> {
        let payload = serde_json::to_string(notice).map_err(|error| {
            crate::error::ClientError::Io(format!("turn notice serialization: {error}"))
        })?;
        self.append_session_event(session_id, "turn_notice", &payload)
    }

    /// Every turn notice in the session, in log order.
    pub fn read_turn_notices(&self, session_id: &str) -> Result<Vec<TurnNotice>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(Vec::new());
        };
        Ok(active_events(&content)
            .into_iter()
            .filter(|event| event.event_type == "turn_notice")
            .filter_map(|event| serde_json::from_value::<TurnNotice>(event.payload).ok())
            .collect())
    }

    /// Records where one run of a chat command stands (spec 123): once when it
    /// starts and once when it ends, under the same `run_id`.
    ///
    /// `scanner` redacts before anything is cut or written. A run can outlast
    /// its session, so a deleted session refuses it rather than coming back as
    /// a log with one event. A running one also names this process, which is
    /// how a reader tells it from one a crash cut off.
    pub fn append_chat_command_run(
        &self,
        session_id: &str,
        run: &ChatCommandRun,
        scanner: &SecretScanner,
    ) -> Result<()> {
        let mut payload = serde_json::to_value(crate::chat_commands::stored_run(run, scanner))
            .map_err(|error| ClientError::Io(format!("chat command serialization: {error}")))?;
        if run.state == ChatCommandState::Running
            && let Some(owner) = ProcessIdentity::of(std::process::id())
        {
            payload["ownerPid"] = owner.pid.into();
            payload["ownerStartTimeUs"] = owner.start_time_us.into();
        }
        let mut lock = SessionLogLock::acquire(&self.session_lock_path(session_id))?;
        if self.read_session(session_id)?.is_none() {
            return Err(ClientError::InvalidInput(format!(
                "Unknown session: {session_id}"
            )));
        }
        self.append_session_event_locked(
            session_id,
            "chat_command_run",
            &payload.to_string(),
            &mut lock,
        )
    }

    /// Records one terminal read (spec 126 requirement 13): what was read,
    /// already redacted and bounded, under its own event. Nothing reaches
    /// this method before the user allowed the read or their message asked.
    pub fn append_terminal_read(
        &self,
        session_id: &str,
        record: &crate::chat::TerminalReadRecord,
    ) -> Result<()> {
        if self.read_session(session_id)?.is_none() {
            return Err(ClientError::InvalidInput(format!(
                "Unknown session: {session_id}"
            )));
        }
        let payload = serde_json::to_string(record)
            .map_err(|error| ClientError::InvalidInput(error.to_string()))?;
        self.append_session_event(session_id, "terminal_read", &payload)
    }

    /// Every terminal read this session recorded, oldest first.
    pub fn read_terminal_reads(
        &self,
        session_id: &str,
    ) -> Result<Vec<crate::chat::TerminalReadRecord>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(Vec::new());
        };
        Ok(active_events(&content)
            .into_iter()
            .filter(|event| event.event_type == "terminal_read")
            .filter_map(|event| serde_json::from_value(event.payload).ok())
            .collect())
    }

    /// Every chat command run of the session in the order they started, each
    /// as its last record says. One recorded as running reads as stopped when
    /// the process that ran it is gone.
    pub fn read_chat_command_runs(&self, session_id: &str) -> Result<Vec<ChatCommandRun>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(Vec::new());
        };
        Ok(chat_command_runs_from_events(&active_events(&content)))
    }

    /// Decides whether `run_id` may start a continuation in this session
    /// (spec 126 D6): it is one of this session's runs, it passed, no request
    /// has carried it yet, no earlier continuation took it, and the session
    /// waits on no decision of the user's (review focus 1). A continuation
    /// that started while a decision waited would take the turn that decision
    /// is about to resume.
    ///
    /// When it may, the run is recorded as taken by a continuation in the same
    /// step, under this session's append lock, so a second window, a reloaded
    /// page or a late event finds nothing to continue. That record is its own
    /// event and not `chat_command_runs_sent`: a request that never leaves —
    /// the provider fails first, or the user declines the context review —
    /// leaves the run unsent, so the next message still carries it, as it does
    /// for a typed message.
    ///
    /// `Some(runs)` are the runs the continuation turn carries, newest first:
    /// every run not carried yet and every one still running, the list a typed
    /// message carries. `None` leaves the log as it was.
    pub fn take_chat_command_run_continuation(
        &self,
        session_id: &str,
        run_id: &str,
    ) -> Result<Option<Vec<ChatCommandRun>>> {
        if self.read_session(session_id)?.is_none() || self.decision_waits(session_id)? {
            return Ok(None);
        }
        let mut lock = SessionLogLock::acquire(&self.session_lock_path(session_id))?;
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(None);
        };
        let events = active_events(&content);
        let runs = chat_command_runs_from_events(&events);
        let sent = chat_command_runs_sent_from_events(&events);
        let taken = chat_command_runs_continued_from_events(&events);
        let continuable = runs.iter().any(|run| {
            run.run_id == run_id
                && run.state == ChatCommandState::Passed
                && !sent.contains(&run.run_id)
                && !taken.contains(&run.run_id)
        });
        if !continuable {
            return Ok(None);
        }
        let mut carried: Vec<ChatCommandRun> = runs
            .into_iter()
            .filter(|run| run.state == ChatCommandState::Running || !sent.contains(&run.run_id))
            .collect();
        carried.reverse();
        self.append_session_event_locked(
            session_id,
            "chat_command_run_continued",
            &serde_json::json!({"runId": run_id}).to_string(),
            &mut lock,
        )?;
        Ok(Some(carried))
    }

    /// Whether the session's newest task waits on a decision from the user: an
    /// approval of any kind (a command, a patch, a plan, a check batch, a
    /// context review, a fallback offer, a round budget) or a question.
    ///
    /// A session holds one pending decision at a time (spec 113), so the newest
    /// task's status answers it.
    pub fn decision_waits(&self, session_id: &str) -> Result<bool> {
        Ok(self
            .read_tasks(session_id)?
            .last()
            .is_some_and(|task| task.status == TaskStatus::WaitingForApproval))
    }

    /// Records that the request of `task_id` carried these runs, so that no
    /// later one does. Writes nothing for a request without any.
    pub fn append_chat_command_runs_sent(
        &self,
        session_id: &str,
        task_id: &str,
        run_ids: &[String],
    ) -> Result<()> {
        if run_ids.is_empty() {
            return Ok(());
        }
        let payload = serde_json::json!({"taskId": task_id, "runIds": run_ids});
        self.append_session_event(session_id, "chat_command_runs_sent", &payload.to_string())
    }

    /// The runs a request has already carried. A rewind to before that request
    /// makes them unsent again, like the message that carried them.
    pub fn read_chat_command_runs_sent(&self, session_id: &str) -> Result<HashSet<String>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(HashSet::new());
        };
        Ok(chat_command_runs_sent_from_events(&active_events(&content)))
    }

    /// The runs a continuation took (spec 126 D6), once and for all: a
    /// continuation that never sent its request still keeps the run from a
    /// second continuation, while it stays unsent for the user's next message.
    pub fn read_chat_command_runs_continued(&self, session_id: &str) -> Result<HashSet<String>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(HashSet::new());
        };
        Ok(chat_command_runs_continued_from_events(&active_events(
            &content,
        )))
    }

    // Project setups (spec 122 Task 5). These events say what is known about
    // the project on this Mac, not what was said, so a rewind keeps them, as it
    // keeps the approvals for this session.

    /// Puts a setup in force for this session, in place of the one its
    /// subproject had. It must be one that
    /// [`crate::project_setup::verify_sources`] or
    /// [`crate::project_setup::check_setup`] accepted: they remove credentials,
    /// and this writes what it is given.
    pub fn append_project_setup(&self, session_id: &str, setup: &ProjectSetup) -> Result<()> {
        let mut setup = setup.clone();
        let store = SetupStore::new(
            self.data_dir(),
            crate::secret_scanner::SecretScanner::new(Vec::new()),
        );
        if let Some(previous) = self
            .setups_in_force(session_id, &store)?
            .into_iter()
            .find(|known| known.subproject == setup.subproject)
        {
            crate::project_setup::keep_user_places(&previous, &mut setup);
        }
        // The time decides against a later change in Settings.
        let at = u64::try_from(now_millis()).unwrap_or(u64::MAX);
        let payload = serde_json::json!({ "setup": setup, "atMs": at });
        self.append_session_event(session_id, "project_setup_in_force", &payload.to_string())
    }

    /// Records **Not now**: the offer to save this subproject's setup is not
    /// made again in this session, which goes on using the setup.
    pub fn append_setup_declined(&self, session_id: &str, subproject: &str) -> Result<()> {
        let payload = serde_json::json!({ "subproject": subproject });
        self.append_session_event(session_id, "project_setup_declined", &payload.to_string())
    }

    pub fn setup_declined(&self, session_id: &str, subproject: &str) -> Result<bool> {
        Ok(self
            .project_setup_events(session_id, "project_setup_declined")
            .iter()
            .any(|payload| payload["subproject"] == subproject))
    }

    /// Records that the user pressed **Save** for this subproject's setup in
    /// this session (spec 122 Task 9). The offer to draft an `AGENTS.md`
    /// follows it.
    pub fn append_setup_saved(&self, session_id: &str, subproject: &str) -> Result<()> {
        let payload = serde_json::json!({ "subproject": subproject });
        self.append_session_event(session_id, "project_setup_saved", &payload.to_string())
    }

    pub fn setup_saved(&self, session_id: &str, subproject: &str) -> Result<bool> {
        Ok(self
            .project_setup_events(session_id, "project_setup_saved")
            .iter()
            .any(|payload| payload["subproject"] == subproject))
    }

    /// Records that the draft offer was taken, so a reload does not ask again.
    pub fn append_setup_draft_requested(&self, session_id: &str, subproject: &str) -> Result<()> {
        let payload = serde_json::json!({ "subproject": subproject });
        self.append_session_event(
            session_id,
            "project_setup_draft_requested",
            &payload.to_string(),
        )
    }

    pub fn setup_draft_requested(&self, session_id: &str, subproject: &str) -> Result<bool> {
        Ok(self
            .project_setup_events(session_id, "project_setup_draft_requested")
            .iter()
            .any(|payload| payload["subproject"] == subproject))
    }

    /// The session's own setup, else the saved one. Reads stored state only. One
    /// from before the user's last change in Settings does not count.
    pub fn setup_in_force(
        &self,
        session_id: &str,
        store: &SetupStore,
        subproject: &str,
    ) -> Result<Option<ProjectSetup>> {
        Ok(self
            .setups_in_force(session_id, store)?
            .into_iter()
            .find(|setup| setup.subproject == subproject))
    }

    /// The id a session's setups are kept under. A worker runs in a checkout of
    /// its own, whose id says nothing: it uses the project it was started from
    /// (spec 122 requirement 26).
    pub(crate) fn setup_repository_id(&self, session_id: &str) -> Result<Option<String>> {
        if let Some(worker) = self.worker_record(session_id)? {
            return Ok(Some(crate::hash::repository_id_for_root(
                &worker.source_repository,
            )));
        }
        Ok(self
            .read_session(session_id)?
            .map(|session| session.repository_id))
    }

    /// The setup events that count for a session, oldest first: for a worker
    /// those of the session it was started from, then its own.
    fn setup_events_for(
        &self,
        session_id: &str,
        event_type: &str,
    ) -> Result<Vec<serde_json::Value>> {
        let mut events = match self
            .worker_record(session_id)?
            .and_then(|worker| worker.parent_session_id)
        {
            Some(parent) => self.project_setup_events(&parent, event_type),
            None => Vec::new(),
        };
        events.extend(self.project_setup_events(session_id, event_type));
        Ok(events)
    }

    /// [`Self::setup_in_force`] for every subproject that has one, by name.
    pub fn setups_in_force(
        &self,
        session_id: &str,
        store: &SetupStore,
    ) -> Result<Vec<ProjectSetup>> {
        let mut setups: BTreeMap<String, ProjectSetup> = BTreeMap::new();
        let mut changed = BTreeMap::new();
        if let Some(repository_id) = self.setup_repository_id(session_id)? {
            changed = store.changed_in_settings(&repository_id)?;
            for setup in store.saved(&repository_id)? {
                setups.insert(setup.subproject.clone(), setup);
            }
        }
        for mut payload in self.setup_events_for(session_id, "project_setup_in_force")? {
            let at = payload["atMs"].as_u64().unwrap_or(0);
            if let Ok(setup) = serde_json::from_value::<ProjectSetup>(payload["setup"].take())
                && changed.get(&setup.subproject).is_none_or(|last| at > *last)
            {
                setups.insert(setup.subproject.clone(), setup);
            }
        }
        Ok(setups.into_values().collect())
    }

    /// Records which tests the model picked for a change (spec 122 requirement
    /// 14), in place of what it picked for that subproject before.
    pub fn append_tests_selected(
        &self,
        session_id: &str,
        task_id: &str,
        subproject: &str,
        tests: &[String],
    ) -> Result<()> {
        let payload = serde_json::json!({
            "taskId": task_id,
            "subproject": subproject,
            "tests": tests,
        });
        self.append_session_event(session_id, "tests_selected", &payload.to_string())
    }

    /// The tests picked last for a subproject in this task's chain.
    pub fn selected_tests(
        &self,
        session_id: &str,
        task_id: &str,
        subproject: &str,
    ) -> Result<Vec<String>> {
        let chain = self.task_continuation_chain(session_id, task_id)?;
        Ok(self
            .project_setup_events(session_id, "tests_selected")
            .into_iter()
            .rev()
            .filter(|payload| payload["subproject"] == subproject)
            .find(|payload| {
                payload["taskId"]
                    .as_str()
                    .is_some_and(|task| chain.contains(task))
            })
            .and_then(|mut payload| serde_json::from_value(payload["tests"].take()).ok())
            .unwrap_or_default())
    }

    /// Records that the model was asked and is done, whatever came of it.
    /// Written at the end of the step only, so a step that was cut short runs
    /// again.
    pub(crate) fn append_setup_step_finished(
        &self,
        session_id: &str,
        task_id: &str,
        subproject: &str,
        asked: SetupQuestion,
    ) -> Result<()> {
        let payload = serde_json::json!({
            "taskId": task_id,
            "subproject": subproject,
            "asked": asked,
        });
        self.append_session_event(session_id, "setup_step_finished", &payload.to_string())
    }

    /// Whether the model was asked already: for a setup once in a session, for
    /// tests once in a task's chain.
    pub fn setup_step_asked(
        &self,
        session_id: &str,
        task_id: &str,
        subproject: &str,
        asked: SetupQuestion,
    ) -> Result<bool> {
        let chain = match asked {
            SetupQuestion::Setup => None,
            SetupQuestion::Tests => Some(self.task_continuation_chain(session_id, task_id)?),
        };
        Ok(self
            .project_setup_events(session_id, "setup_step_finished")
            .iter()
            .filter(|payload| payload["subproject"] == subproject)
            .filter(|payload| {
                SetupQuestion::deserialize(&payload["asked"]).is_ok_and(|found| found == asked)
            })
            .any(|payload| {
                chain.as_ref().is_none_or(|chain| {
                    payload["taskId"]
                        .as_str()
                        .is_some_and(|task| chain.contains(task))
                })
            }))
    }

    /// One finished run of a setup's command, for this session. Call
    /// [`crate::project_setup::record_setup_run`], which also keeps it for the
    /// project when the command is saved.
    pub(crate) fn append_setup_run(
        &self,
        session_id: &str,
        check: &CheckId,
        passed: bool,
        full_ms: Option<u64>,
    ) -> Result<()> {
        let payload = serde_json::json!({ "check": check, "passed": passed, "fullMs": full_ms });
        self.append_session_event(session_id, "project_setup_run", &payload.to_string())
    }

    /// What this session and the project know about a command.
    pub fn setup_history(
        &self,
        session_id: &str,
        store: &SetupStore,
        check: &CheckId,
    ) -> Result<CommandHistory> {
        let mut history = match self.setup_repository_id(session_id)? {
            Some(repository_id) => store.history(&repository_id, check)?,
            None => CommandHistory::default(),
        };
        for payload in self.setup_events_for(session_id, "project_setup_run")? {
            if CheckId::deserialize(&payload["check"]).is_ok_and(|ran| ran == *check) {
                history.add(payload["passed"] == true, payload["fullMs"].as_u64());
            }
        }
        Ok(history)
    }

    /// The payloads of one kind of setup event, oldest first. Only the lines
    /// that name it are parsed.
    fn project_setup_events(&self, session_id: &str, event_type: &str) -> Vec<serde_json::Value> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Vec::new();
        };
        content
            .lines()
            .filter(|line| line.contains(event_type))
            .filter_map(|line| parse_event(line, 0))
            .filter(|event| event.event_type == event_type)
            .map(|event| event.payload)
            .collect()
    }

    /// Records one skill selection in the session log (proposal §5.8).
    ///
    /// The payload is the package identity and who selected it; the
    /// instructions themselves are context, never a log field.
    pub fn record_skill_selected(
        &self,
        session_id: &str,
        selection: &crate::skills::SkillSelection,
    ) -> Result<()> {
        let payload = serde_json::to_string(selection).map_err(|error| {
            crate::error::ClientError::Io(format!("skill selection serialization: {error}"))
        })?;
        self.append_session_event(session_id, "skill_selected", &payload)
    }

    /// Records a refused selection in the session log. The record carries the
    /// name and reason, never the instructions (proposal §5.8).
    pub fn record_skill_refused(
        &self,
        session_id: &str,
        task_id: &str,
        refusal: &crate::skills::SkillRefusal,
    ) -> Result<()> {
        let record = refusal.record(task_id);
        let payload = serde_json::to_string(&record).map_err(|error| {
            crate::error::ClientError::Io(format!("skill refusal serialization: {error}"))
        })?;
        self.append_session_event(session_id, "skill_refused", &payload)
    }

    /// The skill a task continues, read from its explicit continuation
    /// ancestry (spec 118 D11).
    ///
    /// A new task starts with no skill. Only a task connected to an earlier one
    /// by a continuation edge (`plan_resumed` or a verification) inherits the
    /// selection; a new user-started task in the same session inherits
    /// nothing. A later `skill_refused` for the same skill clears it, so a
    /// dropped skill is not resurrected by a further continuation; a refusal
    /// of another name, such as a wrong name from the model, leaves it alone.
    /// A skill the model loads never replaces one the user chose (D11).
    pub fn selected_skill_for_task_chain(
        &self,
        session_id: &str,
        task_id: &str,
    ) -> Result<Option<crate::skills::SkillSelection>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(None);
        };
        let events = active_events(&content);
        let ancestry = continuation_ancestry(&events, task_id);
        let mut selected: Option<crate::skills::SkillSelection> = None;
        for event in &events {
            let Some(event_task) = event.text("taskId") else {
                continue;
            };
            if !ancestry.contains(&event_task) {
                continue;
            }
            match event.event_type.as_str() {
                "skill_selected" => {
                    if let Ok(selection) = serde_json::from_value::<crate::skills::SkillSelection>(
                        event.payload.clone(),
                    ) {
                        let keeps_the_users_choice = selection.selected_by
                            == crate::skills::SelectedBy::Model
                            && selected.as_ref().is_some_and(|current| {
                                current.selected_by == crate::skills::SelectedBy::User
                            });
                        if !keeps_the_users_choice {
                            selected = Some(selection);
                        }
                    }
                }
                "skill_refused"
                    if selected.as_ref().is_some_and(|current| {
                        event.text("name") == Some(current.name.clone())
                    }) =>
                {
                    selected = None;
                }
                _ => {}
            }
        }
        Ok(selected)
    }

    /// Whether the task's latest record for this skill is already a selection
    /// of the same package, so reading its bundled files one by one does not
    /// repeat the record and its status rows.
    pub fn skill_selection_is_recorded(
        &self,
        session_id: &str,
        selection: &crate::skills::SkillSelection,
    ) -> Result<bool> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(false);
        };
        let latest = active_events(&content).into_iter().rfind(|event| {
            matches!(
                event.event_type.as_str(),
                "skill_selected" | "skill_refused"
            ) && event.text("taskId").as_deref() == Some(selection.task_id.as_str())
                && event.text("name").as_deref() == Some(selection.name.as_str())
        });
        Ok(latest.is_some_and(|event| {
            event.event_type == "skill_selected"
                && serde_json::from_value::<crate::skills::SkillSelection>(event.payload.clone())
                    .is_ok_and(|recorded| {
                        recorded.source == selection.source && recorded.hash == selection.hash
                    })
        }))
    }

    /// Every decision this task recorded, in log order. The caller filters by
    /// patch to decide whether that patch is settled.
    pub fn read_patch_file_decisions(
        &self,
        session_id: &str,
        task_id: &str,
    ) -> Result<Vec<PatchFileDecision>> {
        Ok(self
            .read_all_patch_file_decisions(session_id)?
            .into_iter()
            .filter(|decision| decision.task_id == task_id)
            .collect())
    }

    /// Appends the record that a commit landed (spec 35 §5.7). The paths leave
    /// the session's uncommitted accepted set; the SHA is read back by
    /// inspection and the UI.
    pub fn append_commit_created(
        &self,
        session_id: &str,
        event: &CommitSessionEvent,
    ) -> Result<()> {
        let payload = serde_json::to_string(event).map_err(|error| {
            crate::error::ClientError::Io(format!("commit session event serialization: {error}"))
        })?;
        self.append_session_event(session_id, "commit_created", &payload)
    }

    /// The session's applied decisions and commits in log order, so a later
    /// applied change to a committed path is pending again while a commit
    /// removes its paths from the pending set. Read in one pass: interleaving
    /// two separate readers would lose the order that answers the question.
    pub fn read_change_timeline(&self, session_id: &str) -> Result<Vec<ChangeEvent>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(Vec::new());
        };
        let mut timeline = Vec::new();
        for event in active_events(&content) {
            match event.event_type.as_str() {
                "patch_file_decided" => {
                    let Ok(decision) =
                        serde_json::from_value::<PatchFileDecision>(event.payload.clone())
                    else {
                        continue;
                    };
                    if decision.applied {
                        timeline.push(ChangeEvent::Applied {
                            paths: decision.paths,
                            applied_hashes: decision.applied_hashes,
                            accepted_hunks: decision.accepted_hunks,
                            automatic: decision.automatic,
                        });
                    }
                }
                "task_changes_reviewed" => timeline.extend(
                    serde_json::from_value::<TaskChangesReviewed>(event.payload).map(|event| {
                        ChangeEvent::Reviewed {
                            hashes: event.hashes,
                        }
                    }),
                ),
                "task_changes_undone" => timeline.extend(
                    serde_json::from_value::<TaskChangesUndone>(event.payload)
                        .map(|event| ChangeEvent::Undone { paths: event.paths }),
                ),
                "commit_created" => {
                    let Ok(commit) =
                        serde_json::from_value::<CommitSessionEvent>(event.payload.clone())
                    else {
                        continue;
                    };
                    timeline.push(ChangeEvent::Committed {
                        paths: commit.paths,
                    });
                }
                _ => {}
            }
        }
        Ok(timeline)
    }

    /// Every patch-file decision in the session, in log order.
    ///
    /// The verification loop needs this rather than one task's decisions: a
    /// verification chain spans the task that proposed each patch, and the
    /// files a later attempt must re-check are the union of everything the
    /// conversation applied, not only the patch that made it due.
    pub fn read_all_patch_file_decisions(
        &self,
        session_id: &str,
    ) -> Result<Vec<PatchFileDecision>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(Vec::new());
        };
        let mut decisions = Vec::new();
        for event in active_events(&content) {
            if event.event_type != "patch_file_decided" {
                continue;
            }
            let Ok(decision) = serde_json::from_value::<PatchFileDecision>(event.payload.clone())
            else {
                continue;
            };
            decisions.push(decision);
        }
        Ok(decisions)
    }

    /// Every path the task touched, whether through an applied patch or an
    /// approved command that changed files, across its continuation chain.
    ///
    /// This is the input to the completion floor (spec 101/105 review fix R15):
    /// the detected checks of the roots that own these paths are required even
    /// when the plan declares none. Paths are repository-relative and sorted, so
    /// the caller's root selection is deterministic.
    pub fn task_touched_paths(&self, session_id: &str, task_id: &str) -> Result<Vec<String>> {
        let chain = self.task_continuation_chain(session_id, task_id)?;
        let mut paths = BTreeSet::new();
        for decision in self.read_all_patch_file_decisions(session_id)? {
            if decision.applied && chain.contains(&decision.task_id) {
                paths.extend(decision.paths);
            }
        }
        for event in self.read_verification_events(session_id, &[])? {
            if let crate::verification::VerificationEvent::Due {
                task_id: due_task,
                paths: changed,
                ..
            } = event
                && !changed.is_empty()
                && chain.contains(&due_task)
            {
                paths.extend(changed);
            }
        }
        Ok(paths.into_iter().collect())
    }

    /// Whether the task wrote a change without a review (spec 128) after the
    /// last verification of its continuation chain began.
    pub fn has_unchecked_automatic_changes(&self, session_id: &str, task_id: &str) -> Result<bool> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(false);
        };
        let chain = self.task_continuation_chain(session_id, task_id)?;
        let mut unchecked = false;
        for event in active_events(&content) {
            let is_own = || {
                event
                    .text("taskId")
                    .is_some_and(|task| chain.contains(&task))
            };
            match event.event_type.as_str() {
                "patch_file_decided" if is_own() => {
                    unchecked |= serde_json::from_value::<PatchFileDecision>(event.payload.clone())
                        .is_ok_and(|decision| decision.applied && decision.automatic);
                }
                "verification_started" if is_own() => unchecked = false,
                _ => {}
            }
        }
        Ok(unchecked)
    }

    /// Appends one verification event (spec 23 §5.1). One session-event kind
    /// per variant, so a reader of the log can tell what appended it.
    pub fn append_verification_event(
        &self,
        session_id: &str,
        event: &crate::verification::VerificationEvent,
    ) -> Result<()> {
        use crate::verification::VerificationEvent;
        let event_type = match event {
            VerificationEvent::Due { .. } => "verification_due",
            VerificationEvent::Started { .. } => "verification_started",
            VerificationEvent::Check { .. } => "verification_check",
            VerificationEvent::Reused { .. } => "verification_reused",
            VerificationEvent::Deferred { .. } => "verification_deferred",
            VerificationEvent::DeferredToCompletion { .. } => "verification_deferred_to_completion",
            VerificationEvent::Setup { .. } => "verification_setup",
            VerificationEvent::SetupOffered { .. } => "verification_setup_offered",
            VerificationEvent::SetupRun { .. } => "verification_setup_run",
            VerificationEvent::LeftFailing { .. } => "verification_left_failing",
            VerificationEvent::Build { .. } => "verification_build",
            VerificationEvent::Finished { .. } => "verification_finished",
            VerificationEvent::Baseline { .. } => "verification_baseline",
            VerificationEvent::IsolatedRerun { .. } => "verification_isolated_rerun",
            VerificationEvent::Provenance { .. } => "verification_provenance",
            VerificationEvent::RepairState { .. } => "verification_repair_state",
            VerificationEvent::RepairStalled { .. } => "verification_repair_stalled",
        };
        let payload = serde_json::to_string(event).map_err(|error| {
            crate::error::ClientError::Io(format!("verification event serialization: {error}"))
        })?;
        self.append_session_event(session_id, event_type, &payload)
    }

    /// Appends one task-scoped protected-path change (spec 98).
    ///
    /// The caller must already have canonicalised every path against the task
    /// repository. This writer validates only that what it was given is a
    /// normal repository-relative path, so a malformed event cannot be recorded
    /// even by a future caller that skipped canonicalisation.
    ///
    /// There is deliberately no text-accepting variant. A path is established
    /// by the prompt parser, the explicit control, or a worker's copy of its
    /// parent task's already-durable record. Model, repository, fetched and
    /// tool text have no route here. Crate-private so the desktop and CLI must
    /// go through `WorkspaceEngine`'s user-action methods, which verify the
    /// session's repository before reaching this writer.
    pub(crate) fn record_task_protected_paths(
        &self,
        session_id: &str,
        task_id: &str,
        action: ProtectedPathAction,
        paths: &[ProtectedPath],
        source: ProtectedPathSource,
    ) -> Result<TaskProtectedPathsEvent> {
        self.task(session_id, task_id)?;
        let mut canonical = Vec::new();
        for path in paths {
            if !path.is_valid_repository_relative() {
                return Err(ClientError::InvalidInput(format!(
                    "Protected path is not repository-relative: {}",
                    path.path
                )));
            }
            if !canonical.contains(path) {
                canonical.push(path.clone());
            }
        }
        if canonical.is_empty() {
            return Err(ClientError::InvalidInput(
                "A protected-path change needs at least one path".to_string(),
            ));
        }
        let event = TaskProtectedPathsEvent::new(task_id, action, source, canonical);
        let payload = serde_json::to_string(&event).map_err(|error| {
            ClientError::Io(format!("protected path event serialization: {error}"))
        })?;
        self.append_session_event(session_id, TASK_PROTECTED_PATHS_EVENT, &payload)?;
        Ok(event)
    }

    /// Every parseable protected-path event in the session, in log order.
    ///
    /// A path that is not a normal repository-relative name is dropped with its
    /// entry rather than becoming a protection by accident. An event whose
    /// entries are all malformed is omitted.
    pub fn read_task_protected_path_events(
        &self,
        session_id: &str,
    ) -> Result<Vec<TaskProtectedPathsEvent>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(Vec::new());
        };
        Ok(active_events(&content)
            .into_iter()
            .filter(|event| event.event_type == TASK_PROTECTED_PATHS_EVENT)
            .filter_map(|event| {
                let mut change =
                    serde_json::from_value::<TaskProtectedPathsEvent>(event.payload).ok()?;
                change
                    .paths
                    .retain(ProtectedPath::is_valid_repository_relative);
                (!change.paths.is_empty()).then_some(change)
            })
            .collect())
    }

    /// The task's active protections, replayed through its continuation
    /// ancestry.
    ///
    /// Ancestry is [`Self::resume_plan`]'s `plan_resumed` link plus the
    /// verification turn a `verification_due`/`verification_started` pair
    /// creates. Both are explicit continuation edges; a task that merely
    /// belongs to the same session has none of them and starts empty.
    pub fn task_protected_paths(
        &self,
        session_id: &str,
        task_id: &str,
    ) -> Result<TaskProtectedPaths> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Err(ClientError::InvalidInput(format!(
                "Unknown task in session {session_id}: {task_id}"
            )));
        };
        let events = active_events(&content);
        if !task_exists_in_events(&events, task_id) {
            return Err(ClientError::InvalidInput(format!(
                "Unknown task in session {session_id}: {task_id}"
            )));
        }
        let ancestry = continuation_ancestry(&events, task_id);
        let mut paths: Vec<ProtectedPath> = Vec::new();
        for event in &events {
            if event.event_type != TASK_PROTECTED_PATHS_EVENT {
                continue;
            }
            let Some(event_task) = event.text("taskId") else {
                continue;
            };
            if !ancestry.contains(&event_task) {
                continue;
            }
            let Ok(change) =
                serde_json::from_value::<TaskProtectedPathsEvent>(event.payload.clone())
            else {
                continue;
            };
            if change.task_id != event_task {
                continue;
            }
            match change.action {
                ProtectedPathAction::Add => {
                    for path in change.paths {
                        if path.is_valid_repository_relative() && !paths.contains(&path) {
                            paths.push(path);
                        }
                    }
                }
                ProtectedPathAction::Remove => {
                    // Removed by path, because the file may have become a
                    // directory (or the reverse) since the protection landed.
                    paths.retain(|existing| {
                        !change
                            .paths
                            .iter()
                            .any(|removed| removed.path == existing.path)
                    });
                }
            }
        }
        Ok(TaskProtectedPaths {
            task_id: task_id.to_string(),
            paths,
        })
    }

    /// The task and every task it continues, through the explicit
    /// `plan_resumed` and `verification_due`/`verification_started` edges.
    ///
    /// Membership in the same session is deliberately not an edge. Protected
    /// paths are inherited only in this direction: a task takes what its
    /// predecessors protected, never what a later continuation added.
    pub fn task_continuation_ancestry(
        &self,
        session_id: &str,
        task_id: &str,
    ) -> Result<HashSet<String>> {
        let events = self.task_lineage_events(session_id, task_id)?;
        Ok(continuation_ancestry(&events, task_id))
    }

    /// The task and every task connected to it by an explicit continuation
    /// edge, in either direction.
    ///
    /// The completion gate needs this rather than ancestry alone. A verification
    /// turn names the task whose patch or command made the run due, and a later
    /// continuation may resume from that same plan task rather than from the
    /// verification turn; walking both directions keeps the verification's
    /// check dispositions visible to every task in the same chain. Membership
    /// in the same session is still not an edge, so a new user-started task
    /// sees none of another task's results.
    pub fn task_continuation_chain(
        &self,
        session_id: &str,
        task_id: &str,
    ) -> Result<HashSet<String>> {
        let events = self.task_lineage_events(session_id, task_id)?;
        Ok(continuation_chain(&events, task_id))
    }

    /// [`Self::task_continuation_chain`] together with the request that
    /// **Continue** sent again after a crash (spec 128).
    ///
    /// That request has an edge only when there was a plan to carry. Without
    /// one it is known by what it is: the next task after the one it replaced,
    /// with the same prompt.
    pub(crate) fn task_with_continuations(
        &self,
        session_id: &str,
        task_id: &str,
    ) -> Result<HashSet<String>> {
        let events = self.task_lineage_events(session_id, task_id)?;
        let sent_again = sent_again(
            &self.read_tasks(session_id)?,
            &self.superseded_task_ids(session_id)?,
        );
        Ok(chain_with_continuations(&events, &sent_again, task_id))
    }

    /// The session's tasks as the user sees them: each with all turns that
    /// belong to it, the newest first (spec 128).
    pub(crate) fn whole_tasks(&self, session_id: &str) -> Result<Vec<HashSet<String>>> {
        let content = fs::read_to_string(self.session_log_path(session_id)).unwrap_or_default();
        let events = active_events(&content);
        let tasks = self.read_tasks(session_id)?;
        let sent_again = sent_again(&tasks, &self.superseded_task_ids(session_id)?);
        let mut whole: Vec<HashSet<String>> = Vec::new();
        for task in tasks.iter().rev() {
            if !whole.iter().any(|chain| chain.contains(&task.id)) {
                whole.push(chain_with_continuations(&events, &sent_again, &task.id));
            }
        }
        Ok(whole)
    }

    /// The active events of a session, after confirming the task exists in it.
    fn task_lineage_events(&self, session_id: &str, task_id: &str) -> Result<Vec<SessionEvent>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Err(ClientError::InvalidInput(format!(
                "Unknown task in session {session_id}: {task_id}"
            )));
        };
        let events = active_events(&content);
        if !task_exists_in_events(&events, task_id) {
            return Err(ClientError::InvalidInput(format!(
                "Unknown task in session {session_id}: {task_id}"
            )));
        }
        Ok(events)
    }

    /// How `task_id`'s own last verification finished, if it ran one.
    ///
    /// The verification turn that settles a task `failed` writes its
    /// `verification_finished` under that task's id, so this is the outcome
    /// the task's Task outcome card describes (spec 114 D4).
    pub fn task_verification_outcome(
        &self,
        session_id: &str,
        task_id: &str,
    ) -> Result<Option<crate::verification::VerificationOutcome>> {
        let events = self.read_verification_events(session_id, &[task_id])?;
        Ok(crate::verification::fold_verification(events.iter()).finished)
    }

    /// Every verification event in the session belonging to one of
    /// `task_ids`, in log order. An empty `task_ids` means every task, which is
    /// what a verification turn needs to find the due event before it knows
    /// which task proposed the patch.
    ///
    /// Takes a task chain because each verification turn is a new task carrying
    /// the plan: the `Due` names the task that proposed the patch, while the
    /// `Started`/`Check`/`Finished` name the verification turn's own task
    /// (spec 23 `context.md` §1). Unreadable payloads are skipped rather than
    /// failing the replay, matching the other readers here.
    pub fn read_verification_events(
        &self,
        session_id: &str,
        task_ids: &[&str],
    ) -> Result<Vec<crate::verification::VerificationEvent>> {
        use crate::verification::VerificationEvent;
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(Vec::new());
        };
        let mut events = Vec::new();
        for event in active_events(&content) {
            if !matches!(
                event.event_type.as_str(),
                "verification_due"
                    | "verification_started"
                    | "verification_check"
                    | "verification_reused"
                    | "verification_deferred"
                    | "verification_deferred_to_completion"
                    | "verification_setup"
                    | "verification_setup_offered"
                    | "verification_setup_run"
                    | "verification_left_failing"
                    | "verification_build"
                    | "verification_finished"
                    | "verification_baseline"
                    | "verification_isolated_rerun"
                    | "verification_provenance"
                    | "verification_repair_state"
                    | "verification_repair_stalled"
            ) {
                continue;
            }
            let Ok(parsed) = serde_json::from_value::<VerificationEvent>(event.payload.clone())
            else {
                continue;
            };
            if task_ids.is_empty() || task_ids.iter().any(|id| *id == parsed.task_id()) {
                events.push(parsed);
            }
        }
        Ok(events)
    }

    /// The current task-local baselines for `task_id`, keyed by check.
    ///
    /// A baseline is recorded under the task that owned the patch, never under
    /// the later verification turn that reads the result. Lookup walks the
    /// task's continuation chain so a repair turn or a worker continuation
    /// reuses the source task's baseline instead of taking a new one after the
    /// failure it is meant to explain (spec 102 Task 2).
    pub fn task_verification_baselines(
        &self,
        session_id: &str,
        task_id: &str,
    ) -> Result<BTreeMap<crate::verification::CheckId, crate::verification::CheckBaseline>> {
        Ok(self
            .task_verification_baseline_scopes(session_id, task_id)?
            .into_iter()
            .map(|(check, (baseline, _))| (check, baseline))
            .collect())
    }

    /// [`Self::task_verification_baselines`] with the failing tests each
    /// baseline reran by name (empty: the whole check ran), so a later failure
    /// of other tests is known not to be covered by it (spec 109 D3).
    #[allow(clippy::type_complexity)]
    pub fn task_verification_baseline_scopes(
        &self,
        session_id: &str,
        task_id: &str,
    ) -> Result<
        BTreeMap<crate::verification::CheckId, (crate::verification::CheckBaseline, Vec<String>)>,
    > {
        use crate::verification::VerificationEvent;
        let chain = self.task_continuation_chain(session_id, task_id)?;
        let ids = chain.iter().map(String::as_str).collect::<Vec<_>>();
        let events = self.read_verification_events(session_id, &ids)?;
        let mut baselines = BTreeMap::new();
        for event in events {
            if let VerificationEvent::Baseline {
                check,
                baseline,
                tests,
                ..
            } = event
            {
                baselines.insert(check, (baseline, tests));
            }
        }
        Ok(baselines)
    }

    /// The task-local post-patch classifications for `task_id`, keyed by check.
    ///
    /// Like [`Self::task_verification_baselines`], lookup walks the task's
    /// continuation chain so a repair or worker continuation sees its own
    /// earlier result and a new user task inherits nothing. A missing record
    /// means the caller must treat the result as unknown, never as a
    /// regression it invented.
    pub fn task_verification_provenance(
        &self,
        session_id: &str,
        task_id: &str,
    ) -> Result<BTreeMap<crate::verification::CheckId, crate::verification::CheckProvenanceRecord>>
    {
        use crate::verification::VerificationEvent;
        let chain = self.task_continuation_chain(session_id, task_id)?;
        let ids = chain.iter().map(String::as_str).collect::<Vec<_>>();
        let events = self.read_verification_events(session_id, &ids)?;
        let mut provenance = BTreeMap::new();
        for event in events {
            if let VerificationEvent::Provenance { record, .. } = event {
                provenance.insert(record.check.clone(), record);
            }
        }
        Ok(provenance)
    }

    /// The bounded repair-state window for `task_id`, oldest first.
    ///
    /// Scoped to the task's continuation chain, like baselines and provenance,
    /// so a repair continuation and a worker restart compare against their own
    /// earlier attempts and a new user task inherits nothing. A terminal
    /// `RepairStalled` entry is included: it is the last attempt whose
    /// redundant proposal was refused, and a later attempt must not pretend it
    /// never happened.
    pub fn task_verification_repair_history(
        &self,
        session_id: &str,
        task_id: &str,
    ) -> Result<Vec<crate::verification::RepairStateEntry>> {
        use crate::verification::{MAX_REPAIR_STATE_ENTRIES, RepairStateEntry, VerificationEvent};
        let chain = self.task_continuation_chain(session_id, task_id)?;
        let ids = chain.iter().map(String::as_str).collect::<Vec<_>>();
        let events = self.read_verification_events(session_id, &ids)?;
        let mut history: Vec<RepairStateEntry> = Vec::new();
        for event in events {
            match event {
                VerificationEvent::RepairState { entry, .. }
                | VerificationEvent::RepairStalled { entry, .. } => {
                    history.push(entry);
                    if history.len() > MAX_REPAIR_STATE_ENTRIES {
                        let excess = history.len() - MAX_REPAIR_STATE_ENTRIES;
                        history.drain(0..excess);
                    }
                }
                _ => {}
            }
        }
        Ok(history)
    }

    /// Appends one finding (spec 22 §5.7). A `Finding` is redacted by
    /// construction, so this store writes it as given.
    pub fn record_finding(
        &self,
        session_id: &str,
        finding: &crate::finding::Finding,
    ) -> Result<()> {
        let payload = serde_json::to_string(finding).map_err(|error| {
            crate::error::ClientError::Io(format!("finding serialization: {error}"))
        })?;
        self.append_session_event(session_id, "finding_recorded", &payload)
    }

    /// Records the user's decision about a finding. `Stale` is derived on
    /// read and never stored, and an id this session never recorded is
    /// refused before anything is appended (spec 22 `context.md` §13.2).
    pub fn set_finding_status(
        &self,
        session_id: &str,
        finding_id: &str,
        status: crate::finding::FindingStatus,
    ) -> Result<()> {
        if status == crate::finding::FindingStatus::Stale {
            return Err(crate::error::ClientError::InvalidInput(
                "a finding becomes stale when its file changes; it cannot be set stale".to_string(),
            ));
        }
        let content = fs::read_to_string(self.session_log_path(session_id)).unwrap_or_default();
        if !replay_findings(&content)
            .iter()
            .any(|finding| finding.id() == finding_id)
        {
            return Err(crate::error::ClientError::InvalidInput(format!(
                "no finding {finding_id} in session {session_id}"
            )));
        }
        let payload = serde_json::json!({ "findingId": finding_id, "status": status }).to_string();
        self.append_session_event(session_id, "finding_status_changed", &payload)
    }

    /// Every finding in the session, in record order, with the newest status
    /// applied and `Stale` derived against `repository_root` (spec 22
    /// `context.md` §1, §13.2). Only an `Open` finding is checked.
    pub fn read_findings(
        &self,
        session_id: &str,
        repository_root: &Path,
    ) -> Result<Vec<crate::finding::Finding>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(Vec::new());
        };
        let mut findings = replay_findings(&content);
        for finding in &mut findings {
            if finding.status() == crate::finding::FindingStatus::Open
                && finding_is_stale(finding, repository_root)
            {
                finding.set_status(crate::finding::FindingStatus::Stale);
            }
        }
        Ok(findings)
    }

    /// Records that the user reviewed this task's plan and let the work go
    /// ahead. Spec 21 §5.5.
    ///
    /// A separate event rather than a field on the plan, for the same reason
    /// the log is append-only everywhere else: the approval is a decision
    /// taken at a moment, and rewriting the plan to carry it would lose which
    /// version of the steps the user was actually looking at. A revision
    /// writes `plan_revised` and then this, so there is one event to read
    /// whether the user approved as-proposed or edited first.
    pub fn approve_plan(&self, task: &Task, approved_by: &str) -> Result<()> {
        self.append_plan_approval(task, approved_by, None, None)
    }

    /// Records the reviewed plan and its task execution budget as one
    /// `plan_approved` event (spec 103 Task 1).
    ///
    /// Task 2 calls this once the user accepts a worker plan review. The budget
    /// is validated before anything is written, so a rejected value leaves no
    /// approval behind. Plan and budget share one typed payload and one
    /// JSONL line rather than two lines that a crash between writes could split,
    /// so "the plan was approved" and "this is the allowance it was approved
    /// with" cannot disagree afterward.
    pub fn approve_plan_with_budget(
        &self,
        task: &Task,
        approved_by: &str,
        budget: &TaskExecutionBudget,
    ) -> Result<()> {
        budget.validate()?;
        self.append_plan_approval(task, approved_by, Some(budget), None)
    }

    /// Records a reviewed plan and its task execution budget as one
    /// `plan_approved` event (spec 103 Task 2).
    ///
    /// A revision the user accepted and the allowance it runs under are one
    /// decision. Writing the revision as `plan_revised` and the allowance as a
    /// second line would let a partial append leave the revision without its
    /// budget, or an approval whose step list is not the one the user just
    /// approved. Here the reviewed plan travels in `PlanApproval::plan`, and
    /// [`Self::read_task_plan`] replays it as current while `plan_created`
    /// remains history.
    ///
    /// Both the plan and the budget are validated before the single append, so
    /// a refused revision writes neither.
    pub fn approve_plan_with_budget_and_plan(
        &self,
        task: &Task,
        approved_by: &str,
        budget: &TaskExecutionBudget,
        plan: &TaskPlan,
    ) -> Result<()> {
        budget.validate()?;
        validate_plan_approval(task, plan)?;
        self.append_plan_approval(task, approved_by, Some(budget), Some(plan))
    }

    fn append_plan_approval(
        &self,
        task: &Task,
        approved_by: &str,
        budget: Option<&TaskExecutionBudget>,
        plan: Option<&TaskPlan>,
    ) -> Result<()> {
        let approval = PlanApproval {
            task_id: task.id.clone(),
            approved_by: approved_by.to_string(),
            budget: budget.copied(),
            plan: plan.cloned(),
        };
        let payload = serde_json::to_string(&approval)
            .map_err(|error| ClientError::Io(format!("plan approval serialization: {error}")))?;
        self.append_session_event(&task.session_id, "plan_approved", &payload)
    }

    /// Records that the user let this task's refused model call be answered by
    /// a different provider (spec 56 §5.4). Its own event, like
    /// [`Self::approve_plan`]: a switch is a decision taken at a moment, and a
    /// turn whose second half was answered by another model must say so after
    /// a reload too.
    pub fn record_provider_fallback(
        &self,
        task: &Task,
        refused_provider: &str,
        fallback_provider: &str,
        approved_by: &str,
    ) -> Result<()> {
        self.append_session_event(
            &task.session_id,
            "provider_fallback",
            &format!(
                "{{\"taskId\":\"{}\",\"refusedProvider\":\"{}\",\"fallbackProvider\":\"{}\",\"approvedBy\":\"{}\"}}",
                escape_json(&task.id),
                escape_json(refused_provider),
                escape_json(fallback_provider),
                escape_json(approved_by)
            ),
        )
    }

    /// Every provider switch recorded on this session's tasks, as
    /// `(task_id, refused_provider, fallback_provider)` in log order.
    ///
    /// All events, not only active ones, like [`Self::read_task_usage`]: a
    /// rewind moves the conversation back, but it does not un-happen which
    /// model answered a call that was billed.
    pub fn read_provider_fallbacks(
        &self,
        session_id: &str,
    ) -> Result<Vec<(String, String, String)>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(Vec::new());
        };
        Ok(parsed_events(&content)
            .0
            .iter()
            .filter(|event| event.event_type == "provider_fallback")
            .filter_map(|event| {
                Some((
                    event.text("taskId")?,
                    event.text("refusedProvider")?,
                    event.text("fallbackProvider")?,
                ))
            })
            .collect())
    }

    /// Whether this task's plan has been approved.
    ///
    /// Reads *active* events, like [`Self::read_task_plan`] and unlike
    /// [`Self::read_task_usage`]: an approval is part of the conversation, so
    /// rewinding to before the user saw the plan must take the approval with
    /// it. The alternative — a rewind that keeps the clearance but drops the
    /// plan it was granted for — would let a rewind quietly widen what the
    /// agent may do without asking again.
    ///
    /// Absence is `false`, never "unknown": the gate reads this to decide
    /// whether to pause, and anything that fell through to `true` would let a
    /// mutating step run unreviewed.
    ///
    /// A carried plan keeps its approval (spec 83 §5.3): the user reviewed
    /// *that plan*, and [`Self::resume_plan`] only moves it onto the next
    /// task. So a task whose plan arrived by `plan_resumed` is approved when
    /// the task it came from was, through any number of carries. A plan the
    /// task then proposed for itself is a different plan, and drops whatever
    /// approval the task held before it.
    pub fn read_plan_approved(&self, session_id: &str, task_id: &str) -> Result<bool> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(false);
        };
        let mut approved: HashSet<String> = HashSet::new();
        let mut carried_from: HashMap<String, String> = HashMap::new();
        for event in active_events(&content) {
            let Some(event_task) = event.text("taskId") else {
                continue;
            };
            match event.event_type.as_str() {
                "plan_approved" => {
                    approved.insert(event_task);
                }
                "plan_resumed" => {
                    if let Some(from) = event.text("resumedFrom") {
                        carried_from.insert(event_task, from);
                    }
                }
                "plan_created" => {
                    approved.remove(&event_task);
                    carried_from.remove(&event_task);
                }
                _ => {}
            }
        }
        let mut current = task_id.to_string();
        let mut visited = HashSet::new();
        while visited.insert(current.clone()) {
            if approved.contains(&current) {
                return Ok(true);
            }
            let Some(from) = carried_from.get(&current) else {
                break;
            };
            current = from.clone();
        }
        Ok(false)
    }

    /// The approved task execution budget for `task_id`, or `None` when the
    /// task has no approved budget (spec 103 Task 1).
    ///
    /// Resolution follows exactly the plan-approval rule beside it: budgets are
    /// keyed by the task that earned them, travel across `plan_resumed` edges,
    /// and are dropped for a task that proposes a new plan. A budget therefore
    /// reaches only the task it was approved for and that task's legitimate
    /// continuation ancestry — never a sibling, a new user task in the same
    /// session, or a task in another session.
    ///
    /// Each `plan_approved` event replaces whatever budget an earlier approval
    /// of the same task left behind, so the newest approval state wins even when
    /// it carries no usable budget. Old `plan_approved` payloads carry no
    /// budget, so historical sessions, pending turns and worker records read as
    /// `None`, which is today's explicit round-budget pause. A payload whose
    /// budget does not decode, or whose decoded values are zero or above an
    /// absolute product ceiling, also leaves no budget for that approval, for
    /// the same reason an unreadable plan event is skipped: the durable record
    /// must not turn a corrupt or hand-edited payload into a budget nobody could
    /// have approved, nor keep an older budget the newest approval superseded.
    pub fn read_task_budget(
        &self,
        session_id: &str,
        task_id: &str,
    ) -> Result<Option<TaskExecutionBudget>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(None);
        };
        let mut budgets: HashMap<String, TaskExecutionBudget> = HashMap::new();
        let mut carried_from: HashMap<String, String> = HashMap::new();
        for event in active_events(&content) {
            let Some(event_task) = event.text("taskId") else {
                continue;
            };
            match event.event_type.as_str() {
                "plan_approved" => {
                    // The newest approval decides: drop the task's earlier
                    // budget before considering this payload, so an approval
                    // that carries no budget, a corrupt budget or an invalid
                    // one clears the old value instead of silently retaining
                    // an allowance the user did not just approve.
                    budgets.remove(&event_task);
                    let Ok(approval) =
                        serde_json::from_value::<PlanApproval>(event.payload.clone())
                    else {
                        continue;
                    };
                    if approval.task_id != event_task {
                        continue;
                    }
                    let Some(budget) = approval.budget else {
                        continue;
                    };
                    if budget.validate().is_ok() {
                        budgets.insert(event_task, budget);
                    }
                }
                "plan_resumed" => {
                    if let Some(from) = event.text("resumedFrom") {
                        carried_from.insert(event_task, from);
                    }
                }
                "plan_created" => {
                    budgets.remove(&event_task);
                    carried_from.remove(&event_task);
                }
                _ => {}
            }
        }
        let mut current = task_id.to_string();
        let mut visited = HashSet::new();
        while visited.insert(current.clone()) {
            if let Some(budget) = budgets.get(&current) {
                return Ok(Some(*budget));
            }
            let Some(from) = carried_from.get(&current) else {
                break;
            };
            current = from.clone();
        }
        Ok(None)
    }

    /// Whether `task_id`'s plan was carried in by [`Self::resume_plan`] and
    /// nothing has changed it since: no step closed or started, no evidence
    /// appended, and no plan of the task's own proposed or revised.
    ///
    /// Spec 83 reads this twice. A carried plan in this state may still be
    /// replaced by the turn that carried it, because nothing yet ties evidence
    /// to it; and a plan its carrying turn left in this state is not carried
    /// again, so an unrelated question costs one turn with the plan on it
    /// rather than every turn after.
    pub fn carried_plan_untouched(&self, session_id: &str, task_id: &str) -> Result<bool> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(false);
        };
        let mut untouched = false;
        for event in active_events(&content) {
            if event.text("taskId").as_deref() != Some(task_id) {
                continue;
            }
            match event.event_type.as_str() {
                "plan_resumed" => untouched = true,
                "plan_created" | "plan_revised" | "plan_step_updated" | "plan_approved" => {
                    untouched = false;
                }
                _ => {}
            }
        }
        Ok(untouched)
    }

    /// Records that the user reviewed this task's plan and asked for changes
    /// instead of approving or declining it (spec 108 D6).
    ///
    /// Only the length of the user's text is written here; the text itself is
    /// the user message the same resume appends. The event is what lets the
    /// model's next `propose_plan` replace the plan rather than be refused as
    /// a second one (see [`Self::plan_changes_requested`]).
    pub fn request_plan_changes(
        &self,
        task: &Task,
        requested_by: &str,
        changes_length: usize,
    ) -> Result<()> {
        self.append_session_event(
            &task.session_id,
            "plan_changes_requested",
            &format!(
                "{{\"taskId\":\"{}\",\"requestedBy\":\"{}\",\"changesLength\":{changes_length}}}",
                escape_json(&task.id),
                escape_json(requested_by)
            ),
        )
    }

    /// Whether the user's latest word on this task's plan is a request for
    /// changes that no plan has answered yet (spec 108 D6). A new, revised or
    /// approved plan settles it.
    pub fn plan_changes_requested(&self, session_id: &str, task_id: &str) -> Result<bool> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(false);
        };
        let mut requested = false;
        for event in active_events(&content) {
            if event.text("taskId").as_deref() != Some(task_id) {
                continue;
            }
            match event.event_type.as_str() {
                "plan_changes_requested" => requested = true,
                "plan_created" | "plan_revised" | "plan_resumed" | "plan_approved" => {
                    requested = false;
                }
                _ => {}
            }
        }
        Ok(requested)
    }

    /// Tasks carrying a usage entry for a model call lost to a crash, written
    /// by `recovery::account_for_lost_model_calls` (spec 19 §5.5).
    ///
    /// The totals from [`Self::read_task_usage`] already include that call, but
    /// they cannot say so, and a recovery prompt that claimed "this includes
    /// the interrupted call" from the dangling marker alone would be wrong
    /// whenever the marker predates spec 19 and carried no estimate to record.
    /// So the claim is read back from what was actually written.
    pub fn lost_to_crash_task_ids(&self, session_id: &str) -> Result<HashSet<String>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(HashSet::new());
        };
        Ok(parsed_events(&content)
            .0
            .iter()
            .filter(|event| {
                event.event_type == "task_usage_recorded"
                    && event.text("reason").as_deref() == Some("lost_to_crash")
            })
            .filter_map(|event| event.text("taskId"))
            .collect())
    }

    /// Records that this task's work was handed to another turn, so recovery
    /// stops asking about it.
    ///
    /// The status is deliberately **left alone**. A task resumed from the crash
    /// prompt (`docs/specs/45_crash_recovery_prompt.md` §5.4) is re-sent as a
    /// fresh turn with a task of its own, which leaves the original
    /// non-terminal forever — so every later launch classifies it as
    /// interrupted and offers the same card again. Writing a terminal status
    /// instead would mean choosing one that lies: `complete` (it never
    /// finished), `failed` (nothing failed), or `cancelled` (it *was* retried).
    /// What is true is that it was superseded, so that is what is recorded, and
    /// the prompt filters on it.
    pub fn mark_task_superseded(
        &self,
        session_id: &str,
        task_id: &str,
        reason: &str,
    ) -> Result<()> {
        self.append_session_event(
            session_id,
            "task_superseded",
            &format!(
                "{{\"taskId\":\"{}\",\"reason\":\"{}\"}}",
                escape_json(task_id),
                escape_json(reason)
            ),
        )
    }

    /// Tasks whose work was handed to another turn, by [`Self::mark_task_superseded`].
    ///
    /// Reads *active* events, so a rewind past the resume takes the supersession
    /// with it and the task becomes a live question again — which is correct:
    /// the turn that superseded it is no longer in the conversation either.
    pub fn superseded_task_ids(&self, session_id: &str) -> Result<HashSet<String>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(HashSet::new());
        };
        Ok(active_events(&content)
            .iter()
            .filter(|event| event.event_type == "task_superseded")
            .filter_map(|event| event.text("taskId"))
            .collect())
    }

    /// Every action that started and never finished, in log order.
    ///
    /// Paired by `markerId` rather than by action name: the same action can run
    /// twice in one turn, and matching by name would let the second start cancel
    /// out the first.
    ///
    /// Reads **all** events rather than only the active conversation. A rewind
    /// moves the conversation back; whether an action completed is a fact about
    /// the world, not about the conversation. Filtering by active events here
    /// would let a rewind conceal a dangling side-effecting action, which is
    /// precisely what requirement 5 exists to prevent.
    pub fn dangling_actions(&self, session_id: &str) -> Result<Vec<DanglingAction>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(Vec::new());
        };
        let (events, _) = parsed_events(&content);
        let mut started: Vec<(String, DanglingAction)> = Vec::new();
        let mut finished: Vec<String> = Vec::new();
        for event in &events {
            let Some(marker_id) = event.text("markerId") else {
                continue;
            };
            match event.event_type.as_str() {
                "action_started" => {
                    let Some(task_id) = event.text("taskId") else {
                        continue;
                    };
                    started.push((
                        marker_id.clone(),
                        DanglingAction {
                            marker_id,
                            task_id,
                            action: event.text("action").unwrap_or_default(),
                            reference: event.text("ref").unwrap_or_default(),
                            side_effecting: event
                                .payload
                                .get("sideEffecting")
                                .and_then(|value| value.as_bool())
                                .unwrap_or(true),
                            estimated_input_tokens: event
                                .payload
                                .get("estimatedInputTokens")
                                .and_then(|value| value.as_u64()),
                            seq: event.seq,
                        },
                    ));
                }
                "action_finished" => finished.push(marker_id),
                _ => {}
            }
        }
        Ok(started
            .into_iter()
            .filter(|(id, _)| !finished.contains(id))
            .map(|(_, action)| action)
            .collect())
    }

    /// The action the user's Stop ended part-way, as `(action, reference)`
    /// from its start: `task_id`'s most recently finished action, when it was
    /// finished by [`Self::finish_action_stopped_by_user`] (spec 109 D8). A
    /// stop between actions — during a model call, say — names nothing, even
    /// when an earlier action of the task ended `unknown` by itself.
    pub fn action_stopped_by_user(
        &self,
        session_id: &str,
        task_id: &str,
    ) -> Result<Option<(String, String)>> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(None);
        };
        let (events, _) = parsed_events(&content);
        Ok(events
            .iter()
            .rev()
            .filter(|event| event.event_type == "action_finished")
            .find(|event| event.text("taskId").as_deref() == Some(task_id))
            .filter(|event| {
                event
                    .payload
                    .get("stoppedByUser")
                    .and_then(|value| value.as_bool())
                    == Some(true)
            })
            .map(|event| {
                (
                    event.text("action").unwrap_or_default(),
                    event.text("ref").unwrap_or_default(),
                )
            }))
    }

    /// How many lines of the session log did not parse as a complete event.
    ///
    /// A non-zero count means a write was interrupted — the tail is torn — and
    /// is therefore evidence of a crash rather than a mere formatting problem.
    /// Exposed rather than audited here on purpose: `SessionStore` has no
    /// `AuditLog`, and threading one through its fifteen construction sites (of
    /// which thirteen are tests, each of which would then need a
    /// `SecretScanner`) is a large amount of churn for a diagnostic. The
    /// recovery classifier is the caller that cares, and audits it —
    /// spec 17 §5.2.
    pub fn unreadable_event_count(&self, session_id: &str) -> Result<usize> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(0);
        };
        Ok(parsed_events(&content).1)
    }

    /// The sequence number of the newest event in the session, or 0 for a
    /// session with no log yet. This is the conversation position a checkpoint
    /// records, and the point a rewind returns to.
    pub fn latest_event_seq(&self, session_id: &str) -> Result<u64> {
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Ok(0);
        };
        Ok(latest_seq(&content))
    }

    /// A bounded scan over the sessions of `repository_id` (or every session
    /// when `None`), matching `message_appended` content and task titles through
    /// spec 17's parse-first reader. Snippets are redacted by `scanner` before
    /// they are returned, because storage is deliberately unredacted (§5.4).
    pub fn search_sessions(
        &self,
        repository_id: Option<&str>,
        query: &str,
        options: SearchOptions,
        scanner: &SecretScanner,
    ) -> Result<SessionSearchResult> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(SessionSearchResult {
                hits: Vec::new(),
                capped: false,
                unreadable_lines: 0,
            });
        }
        let needles = search_needles(query, options.literal_phrase);
        let mut grouped: Vec<(Session, Vec<SessionSearchHit>)> = Vec::new();
        let mut unreadable_lines = 0;
        // `list_sessions` is already recency-descending, so the scan reads the
        // sessions a user most likely wants first — but the sort below re-ranks
        // on match count, so the order here is only a hint.
        for session in self.list_sessions(repository_id)? {
            if session.origin != "user" {
                continue;
            }
            let Ok(content) = fs::read_to_string(self.session_log_path(&session.id)) else {
                continue;
            };
            let (events, discarded) = parsed_events(&content);
            unreadable_lines += discarded;
            let mut session_hits = Vec::new();
            for event in &events {
                let (haystack, role) = match event.event_type.as_str() {
                    "message_appended" => (event.text("content"), event.text("role")),
                    "task_created" => (event.text("userPrompt"), Some("task".to_string())),
                    "worker_return_consumed" => (
                        event
                            .payload
                            .get("task")
                            .and_then(|task| task.get("userPrompt"))
                            .and_then(|prompt| prompt.as_str())
                            .map(str::to_string),
                        Some("task".to_string()),
                    ),
                    _ => continue,
                };
                let Some(haystack) = haystack else { continue };
                let Some(match_start) = first_match(&haystack, &needles, options.whole_word) else {
                    continue;
                };
                session_hits.push(SessionSearchHit {
                    session_id: session.id.clone(),
                    session_title: session.title.clone(),
                    seq: event.seq,
                    snippet: snippet_around(&haystack, match_start, scanner),
                    role: role.unwrap_or_default(),
                    created_at_ms: event.number("createdAtMs").unwrap_or(0),
                    match_count: 0,
                });
            }
            if !session_hits.is_empty() {
                grouped.push((session, session_hits));
            }
        }
        // Ranking is recency first, then match count, then title, so two
        // identical searches over an unchanged corpus return the same order.
        grouped.sort_by(|left, right| {
            right
                .0
                .updated_at_ms
                .cmp(&left.0.updated_at_ms)
                .then(right.1.len().cmp(&left.1.len()))
                .then(left.0.title.cmp(&right.0.title))
        });
        let total = grouped.iter().map(|(_, hits)| hits.len()).sum::<usize>();
        let mut hits = Vec::with_capacity(total.min(options.max_results));
        for (_session, mut session_hits) in grouped {
            session_hits.sort_by_key(|hit| hit.seq);
            let count = session_hits.len();
            for mut hit in session_hits {
                hit.match_count = count;
                hits.push(hit);
            }
        }
        let capped = hits.len() > options.max_results;
        hits.truncate(options.max_results);
        Ok(SessionSearchResult {
            hits,
            capped,
            unreadable_lines,
        })
    }

    /// Renders a session to Markdown or JSON, redacted on the way out with the
    /// redaction count stated rather than silently applied (§5.4, §5.5).
    pub fn export_session(
        &self,
        session_id: &str,
        format: ExportFormat,
        scanner: &SecretScanner,
    ) -> Result<String> {
        let Some(session) = self.read_session(session_id)? else {
            return Err(crate::error::ClientError::InvalidInput(format!(
                "Unknown session: {session_id}"
            )));
        };
        let Ok(content) = fs::read_to_string(self.session_log_path(session_id)) else {
            return Err(crate::error::ClientError::InvalidInput(format!(
                "Unknown session: {session_id}"
            )));
        };
        let messages = messages_with_seq(&content);
        let tasks = self.read_tasks(session_id)?;
        let usage = self.read_task_usage(session_id)?;
        let plans = self.read_session_plans(session_id)?;
        let notes = self.read_turn_notes(session_id)?;

        let images_not_scanned: usize = messages
            .iter()
            .map(|(_, message)| message.images.len())
            .sum();
        let mut redaction_count = 0usize;
        let mut redact = |text: &str| -> String {
            let redaction = scanner.redact(text);
            redaction_count += redaction.findings.len();
            redaction.text
        };

        let rendered = match format {
            ExportFormat::Markdown => {
                let mut out = String::new();
                out.push_str(&format!("# {}\n\n", redact(&session.title)));
                out.push_str(&format!("- Repository: `{}`\n", session.repository_id));
                out.push_str(&format!(
                    "- Time range: {} ms → {} ms (epoch)\n",
                    session.created_at_ms, session.updated_at_ms
                ));
                out.push_str("- Origin: user\n\n");
                out.push_str("## Conversation\n\n");
                for (_, message) in &messages {
                    out.push_str(&format!(
                        "### {}\n\n{}\n\n",
                        message.role,
                        redact(&message.content)
                    ));
                    for image in &message.images {
                        out.push_str(&format!(
                            "- Image `{}`: {}\n",
                            image.hash,
                            describe_image(image)
                        ));
                    }
                    if !message.images.is_empty() {
                        out.push('\n');
                    }
                    if let Some(thinking) = &message.thinking {
                        out.push_str("#### Thinking\n\n");
                        if thinking.truncated {
                            out.push_str(&format!(
                                "(cut at {} of {} characters)\n\n",
                                MAX_STORED_THINKING_CHARS, thinking.chars
                            ));
                        }
                        out.push_str(&format!("{}\n\n", redact(&thinking.text)));
                    }
                }
                out.push_str("## Tasks\n\n");
                for task in &tasks {
                    out.push_str(&format!(
                        "- {} — {}",
                        task.status.as_str(),
                        redact(&task.user_prompt)
                    ));
                    if let Some(total) = usage.get(&task.id) {
                        out.push_str(&format!(
                            " ({} in / {} out tokens{})",
                            total.input_tokens,
                            total.output_tokens,
                            total
                                .reported_cost
                                .map(|cost| format!(", reported cost {cost}"))
                                .unwrap_or_default()
                        ));
                    }
                    out.push('\n');
                    if let Some(plan) = plans.get(&task.id) {
                        for step in &plan.steps {
                            out.push_str(&format!(
                                "  - [{}] {}\n",
                                format!("{:?}", step.status).to_lowercase(),
                                redact(&step.title)
                            ));
                            for evidence in &step.evidence {
                                out.push_str(&format!(
                                    "    - {}\n",
                                    serde_json::to_string(evidence).unwrap_or_default()
                                ));
                            }
                        }
                    }
                    if let Some(notes) = notes.get(&task.id) {
                        let carried = if notes.carried {
                            " (carried from the previous turn)"
                        } else {
                            ""
                        };
                        out.push_str(&format!("  - Notes{carried}:\n"));
                        for line in redact(&notes.text).lines() {
                            out.push_str(&format!("    {line}\n"));
                        }
                    }
                }
                out
            }
            ExportFormat::Json => {
                let messages: Vec<serde_json::Value> = messages
                    .iter()
                    .map(|(seq, message)| {
                        serde_json::json!({
                            "seq": seq,
                            "role": message.role,
                            "content": redact(&message.content),
                            "images": message.images,
                            "taskId": message.task_id,
                            "createdAtMs": message.created_at_ms,
                            "thinking": message.thinking.as_ref().map(|thinking| serde_json::json!({
                                "text": redact(&thinking.text),
                                "chars": thinking.chars,
                                "truncated": thinking.truncated,
                            })),
                        })
                    })
                    .collect();
                let tasks: Vec<serde_json::Value> = tasks
                    .iter()
                    .map(|task| {
                        serde_json::json!({
                            "id": task.id,
                            "status": task.status.as_str(),
                            "userPrompt": redact(&task.user_prompt),
                            "modelProvider": task.model_provider,
                            "modelName": task.model_name,
                            "usage": usage.get(&task.id).map(|total| serde_json::json!({
                                "inputTokens": total.input_tokens,
                                "outputTokens": total.output_tokens,
                                "source": total.source,
                                "reportedCost": total.reported_cost,
                                "runCount": total.run_count,
                            })),
                            "plan": plans.get(&task.id).map(|plan| serde_json::json!({
                                "createdAtMs": plan.created_at_ms,
                                "steps": plan.steps.iter().map(|step| serde_json::json!({
                                    "id": step.id,
                                    "title": redact(&step.title),
                                    "detail": step.detail.as_ref().map(|d| redact(d)),
                                    "status": step.status,
                                    "evidence": step.evidence,
                                })).collect::<Vec<_>>(),
                            })),
                            "notes": notes.get(&task.id).map(|notes| serde_json::json!({
                                "text": redact(&notes.text),
                                "carried": notes.carried,
                            })),
                        })
                    })
                    .collect();
                serde_json::to_string_pretty(&serde_json::json!({
                    "redacted": true,
                    "redactionCount": redaction_count,
                    "imagesNotScanned": images_not_scanned,
                    "session": {
                        "id": session.id,
                        "repositoryId": session.repository_id,
                        "title": session.title,
                        "createdAtMs": session.created_at_ms,
                        "updatedAtMs": session.updated_at_ms,
                        "origin": session.origin,
                    },
                    "messages": messages,
                    "tasks": tasks,
                }))
                .unwrap_or_default()
            }
        };

        // The notice goes last in Markdown (header carries no count) and is a
        // field in JSON, so both state the count. Reuse `redact` is done; read
        // the tally once.
        match format {
            ExportFormat::Markdown => {
                // Without this the redaction notice would read as covering the
                // one thing the scanner cannot read (spec 54 D11).
                let images = if images_not_scanned > 0 {
                    format!(
                        "This conversation includes {images_not_scanned} image(s), which were \
                         not scanned for secrets. This export names them and does not contain \
                         them.\n"
                    )
                } else {
                    String::new()
                };
                Ok(format!(
                    "{rendered}\n---\nThis export was redacted: {redaction_count} secret(s) removed.\n{images}"
                ))
            }
            ExportFormat::Json => Ok(rendered),
        }
    }

    /// Moves the active conversation back to `through_event_seq` by appending a
    /// marker, never by rewriting the log: tasks are replayed from these events
    /// and the log is the audit trail. Events after the marker stay on disk,
    /// stay readable, and stop counting as part of the conversation.
    pub fn rewind_conversation(&self, session_id: &str, through_event_seq: u64) -> Result<()> {
        self.append_session_event(
            session_id,
            "conversation_rewound",
            &format!(
                "{{\"throughEventSeq\":{},\"restoredAtMs\":{}}}",
                through_event_seq,
                now_millis()
            ),
        )
    }

    fn append_session_event(
        &self,
        session_id: &str,
        event_type: &str,
        payload: &str,
    ) -> Result<()> {
        let mut lock = SessionLogLock::acquire(&self.session_lock_path(session_id))?;
        self.append_session_event_locked(session_id, event_type, payload, &mut lock)
    }

    /// Appends one event while the caller already holds this session's
    /// cross-process append lock.
    ///
    /// A transaction that consumes a worker return and creates its task needs
    /// the lock around both facts, so the locked primitives are separate from
    /// the acquiring one.
    fn append_session_event_locked(
        &self,
        session_id: &str,
        event_type: &str,
        payload: &str,
        lock: &mut SessionLogLock,
    ) -> Result<()> {
        self.append_session_events_locked(session_id, &[(event_type, payload)], lock)
    }

    /// Appends a transaction's events as one prebuilt buffer under the lock the
    /// caller holds.
    ///
    /// Sequence numbers come from the lock sidecar's reserved counter, written
    /// before the log. A failure after reservation can leave a gap, never a
    /// duplicate. Ordinary appends are a one-element call.
    fn append_session_events_locked(
        &self,
        session_id: &str,
        events: &[(&str, &str)],
        lock: &mut SessionLogLock,
    ) -> Result<()> {
        if events.is_empty() {
            return Ok(());
        }
        let path = self.session_log_path(session_id);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let first_seq = lock.reserve(&path, events.len() as u64)?;
        let mut buffer = String::new();
        for (offset, (event_type, payload)) in events.iter().enumerate() {
            let seq = first_seq + offset as u64;
            buffer.push_str(&format!(
                "{{\"eventId\":\"{}\",\"seq\":{},\"timestampMs\":{},\"eventType\":\"{}\",\"payload\":{}}}\n",
                create_id("evt"),
                seq,
                now_millis(),
                escape_json(event_type),
                payload
            ));
        }
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        file.write_all(buffer.as_bytes())?;
        Ok(())
    }

    fn session_log_path(&self, session_id: &str) -> PathBuf {
        self.data_dir
            .join("sessions")
            .join(format!("{session_id}.jsonl"))
    }

    /// The advisory lock sidecar for one session log. It sits in a directory
    /// so `list_sessions`, which only reads files, never mistakes it for a
    /// session.
    fn session_lock_path(&self, session_id: &str) -> PathBuf {
        self.data_dir
            .join("sessions")
            .join("locks")
            .join(format!("{session_id}.lock"))
    }
}

/// Serializes a plan for a `plan_resumed` edge onto `task`.
///
/// The plan's own `taskId` is rewritten to the new task, and `resumedFrom`
/// sits alongside it rather than wrapping it, so the reader needs no special
/// case: `TaskPlan` ignores the extra key.
fn plan_step_payload(task_id: &str, step: &crate::plan::PlanStep) -> Result<String> {
    let step_json = serde_json::to_string(step).map_err(|error| {
        crate::error::ClientError::Io(format!("plan step serialization: {error}"))
    })?;
    Ok(format!(
        "{{\"taskId\":\"{}\",\"step\":{}}}",
        escape_json(task_id),
        step_json
    ))
}

fn resumed_plan_payload(
    plan: &crate::plan::TaskPlan,
    task: &Task,
    from_task_id: &str,
) -> Result<String> {
    let mut plan = plan.clone();
    plan.task_id = task.id.clone();
    let mut payload = serde_json::to_value(&plan)
        .map_err(|error| crate::error::ClientError::Io(format!("plan serialization: {error}")))?;
    if let Some(object) = payload.as_object_mut() {
        object.insert(
            "resumedFrom".to_string(),
            serde_json::Value::String(from_task_id.to_string()),
        );
    }
    Ok(payload.to_string())
}

/// A per-session advisory lock and its authoritative reserved-sequence
/// counter.
///
/// `SessionStore` is constructed independently in different processes — a
/// worker's driver and the shell both append to the parent session log (spec
/// 100) — so an in-process `Mutex` alone cannot keep their `seq` values unique.
/// `flock` on a sidecar file is the cross-process serialisation point. The same
/// file holds the last sequence number reserved for the session. Writing the
/// reservation before the log append means a crash can leave a gap, never a
/// duplicate. Closing the file on drop releases the lock.
struct SessionLogLock {
    file: fs::File,
}

impl SessionLogLock {
    fn acquire(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)?;
        loop {
            // SAFETY: `flock` only reads the descriptor; `file` owns it for the
            // whole call and for as long as the guard lives.
            let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
            if result == 0 {
                return Ok(Self { file });
            }
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error.into());
        }
    }

    /// Reserves `count` sequence numbers and returns the first one.
    ///
    /// The counter is the authority. Only a missing or invalid counter — an
    /// empty sidecar left by an older build, or corruption — reads the JSONL
    /// once to initialize it. Normal appends never reparse the log.
    fn reserve(&mut self, log_path: &Path, count: u64) -> Result<u64> {
        let last = self.reserved_last(log_path)?;
        let new_last = last + count;
        self.write_reserved(new_last)?;
        Ok(last + 1)
    }

    fn reserved_last(&mut self, log_path: &Path) -> Result<u64> {
        self.file.seek(SeekFrom::Start(0))?;
        let mut text = String::new();
        self.file.read_to_string(&mut text)?;
        if let Ok(value) = text.trim().parse::<u64>() {
            return Ok(value);
        }
        // Missing, empty or invalid: initialize once from the existing log.
        Ok(latest_seq(
            &fs::read_to_string(log_path).unwrap_or_default(),
        ))
    }

    fn write_reserved(&mut self, last: u64) -> Result<()> {
        let text = last.to_string();
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(text.as_bytes())?;
        // The previous number may have more digits, and leaving its tail would
        // make the counter invalid on the next read.
        self.file.set_len(text.len() as u64)?;
        Ok(())
    }
}

impl Drop for SessionLogLock {
    fn drop(&mut self) {
        // SAFETY: as above; unlocking an owned descriptor is always valid.
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

fn session_json(session: &Session) -> String {
    format!(
        "{{\"id\":\"{}\",\"repositoryId\":\"{}\",\"title\":\"{}\",\"createdAtMs\":{},\"updatedAtMs\":{},\"summary\":\"{}\",\"origin\":\"{}\",\"archived\":{}}}",
        escape_json(&session.id),
        escape_json(&session.repository_id),
        escape_json(&session.title),
        session.created_at_ms,
        session.updated_at_ms,
        escape_json(&session.summary),
        escape_json(&session.origin),
        session.archived
    )
}

fn task_json(task: &Task) -> String {
    format!(
        "{{\"id\":\"{}\",\"sessionId\":\"{}\",\"status\":\"{}\",\"userPrompt\":\"{}\",\"modelProvider\":\"{}\",\"modelName\":\"{}\",\"createdAtMs\":{},\"completedAtMs\":{}}}",
        escape_json(&task.id),
        escape_json(&task.session_id),
        task.status.as_str(),
        escape_json(&task.user_prompt),
        escape_json(&task.model_provider),
        escape_json(&task.model_name),
        task.created_at_ms,
        task.completed_at_ms
            .map(|value| value.to_string())
            .unwrap_or_else(|| "null".to_string())
    )
}

fn message_json(message: &ChatMessage) -> String {
    format!(
        "{{\"id\":\"{}\",\"sessionId\":\"{}\",\"taskId\":{},\"role\":\"{}\",\"content\":\"{}\",\"createdAtMs\":{}{}{}{}}}",
        escape_json(&message.id),
        escape_json(&message.session_id),
        message
            .task_id
            .as_ref()
            .map(|value| format!("\"{}\"", escape_json(value)))
            .unwrap_or_else(|| "null".to_string()),
        escape_json(&message.role),
        escape_json(&message.content),
        message.created_at_ms,
        message
            .kind
            .as_ref()
            .map(|value| format!(",\"kind\":\"{}\"", escape_json(value)))
            .unwrap_or_default(),
        if message.typed { ",\"typed\":true" } else { "" },
        if message.images.is_empty() {
            String::new()
        } else {
            format!(",\"images\":{}", serde_json::json!(message.images))
        }
    )
}

// Notes about how the code works (spec 124)

/// What the model is asked before the checks of a change run (spec 122).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SetupQuestion {
    /// How a subproject is checked, and which tests to run.
    Setup,
    /// Which tests to run only.
    Tests,
}

/// One thing that happened to a note in a session. It holds the title, which the
/// store has redacted, and no other text of the note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeNoteEvent {
    pub task_id: String,
    pub kind: CodeNoteEventKind,
    /// Empty for [`CodeNoteEventKind::LimitReached`], which is about no note.
    pub note_id: String,
    pub version: u32,
    /// For [`CodeNoteEventKind::LimitReached`], the repository that is full.
    pub title: String,
    /// When the note was last checked, before this event.
    pub note_date_ms: u128,
    /// How many of its steps had changed or were missing.
    pub changed: usize,
    /// Its steps, or for [`CodeNoteEventKind::LimitReached`] the limit.
    pub total: usize,
    /// Only for [`CodeNoteEventKind::Undone`]: the files of the note, by which the
    /// same subject is recognised and not saved again in this session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<CodeNoteFile>,
}

/// A file that a note names, from the top level of its repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeNoteFile {
    pub repository: crate::code_notes::NoteRepository,
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeNoteEventKind {
    Saved,
    Updated,
    /// Kept beside a note that the user edited. The version is the held one's.
    Held,
    Used,
    Undone,
    LimitReached,
}

const CODE_NOTE_EVENT: &str = "code_note_event";
const FILE_READ_EVENT: &str = "file_read_recorded";

/// One thing that happened to a working memory in a session (spec 125). It
/// holds the title, which the store has redacted, and, when one was checked,
/// the user's quote; no other memory text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkingMemoryEvent {
    pub task_id: String,
    pub kind: WorkingMemoryEventKind,
    pub memory_id: String,
    pub version: u32,
    pub title: String,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_key: Option<String>,
    pub memory_date_ms: u128,
    /// The typed user message the memory rests on, so the conversation can read
    /// that sentence back from the session (spec 125 Task 4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// The checked quote from the user's message (spec 125 Task 4). Kept in
    /// the session's event, never in the memory or the audit log; older events
    /// have none and fall back to the whole message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkingMemoryEventKind {
    Saved,
    Updated,
    Moved,
    Undone,
    LimitReached,
}

const WORKING_MEMORY_EVENT: &str = "working_memory_event";

impl SessionStore {
    /// Records that Damaian read a file of the opened folder, once per path.
    pub(crate) fn record_file_read(
        &self,
        session_id: &str,
        task_id: &str,
        path: &str,
    ) -> Result<()> {
        let mut lock = SessionLogLock::acquire(&self.session_lock_path(session_id))?;
        if self.files_read(session_id)?.contains(path) {
            return Ok(());
        }
        let payload = serde_json::json!({ "taskId": task_id, "path": path });
        self.append_session_event_locked(
            session_id,
            FILE_READ_EVENT,
            &payload.to_string(),
            &mut lock,
        )
    }

    /// The files read in the active conversation, from the opened folder.
    pub(crate) fn files_read(&self, session_id: &str) -> Result<HashSet<String>> {
        Ok(self
            .code_note_log(session_id)
            .iter()
            .filter(|event| event.event_type == FILE_READ_EVENT)
            .filter_map(|event| event.text("path"))
            .collect())
    }

    pub(crate) fn record_code_note_event(
        &self,
        session_id: &str,
        event: &CodeNoteEvent,
    ) -> Result<()> {
        let payload = serde_json::to_string(event)
            .map_err(|error| crate::error::ClientError::Io(error.to_string()))?;
        self.append_session_event(session_id, CODE_NOTE_EVENT, &payload)
    }

    /// What happened to notes in the active conversation, oldest first.
    pub fn code_note_events(&self, session_id: &str) -> Result<Vec<CodeNoteEvent>> {
        Ok(self
            .code_note_log(session_id)
            .iter()
            .filter_map(code_note_event)
            .collect())
    }

    /// Whether the user wrote a message, or answered a question, after the note
    /// was opened here. Only then can they have corrected it (D17).
    pub(crate) fn user_wrote_since_code_note_was_opened(
        &self,
        session_id: &str,
        note_id: &str,
    ) -> Result<bool> {
        let events = self.code_note_log(session_id);
        let opened = events.iter().position(|event| {
            code_note_event(event).is_some_and(|event| {
                event.kind == CodeNoteEventKind::Used && event.note_id == note_id
            })
        });
        Ok(opened.is_some_and(|opened| {
            events[opened..]
                .iter()
                .filter_map(parse_transcript_event)
                .any(|message| {
                    message.role == "answer" || (message.role == "user" && message.kind.is_none())
                })
        }))
    }

    fn code_note_log(&self, session_id: &str) -> Vec<SessionEvent> {
        let content = fs::read_to_string(self.session_log_path(session_id)).unwrap_or_default();
        active_events(&content)
    }

    pub(crate) fn record_working_memory_event(
        &self,
        session_id: &str,
        event: &WorkingMemoryEvent,
    ) -> Result<()> {
        let payload = serde_json::to_string(event)
            .map_err(|error| crate::error::ClientError::Io(error.to_string()))?;
        self.append_session_event(session_id, WORKING_MEMORY_EVENT, &payload)
    }

    /// What happened to working memories in the active conversation, oldest
    /// first.
    pub fn working_memory_events(&self, session_id: &str) -> Result<Vec<WorkingMemoryEvent>> {
        Ok(self
            .working_memory_log(session_id)
            .iter()
            .filter_map(working_memory_event)
            .collect())
    }

    fn working_memory_log(&self, session_id: &str) -> Vec<SessionEvent> {
        let content = fs::read_to_string(self.session_log_path(session_id)).unwrap_or_default();
        active_events(&content)
    }
}

fn code_note_event(event: &SessionEvent) -> Option<CodeNoteEvent> {
    (event.event_type == CODE_NOTE_EVENT)
        .then(|| serde_json::from_value(event.payload.clone()).ok())
        .flatten()
}

fn working_memory_event(event: &SessionEvent) -> Option<WorkingMemoryEvent> {
    (event.event_type == WORKING_MEMORY_EVENT)
        .then(|| serde_json::from_value(event.payload.clone()).ok())
        .flatten()
}

/// One parsed log line.
///
/// Every read path goes through this rather than matching substrings, so a
/// partially written line is structurally unreadable rather than a coincidence
/// of what text happens to be present. Requirement 3 of
/// `docs/specs/17_durable_task_state_and_crash_recovery/`.
///
/// This replaced a substring reader that did not merely mis-handle a torn line
/// but *fabricated* records from one: with all six message fields present in a
/// truncated tail, `read_messages` returned a phantom chat message.
struct SessionEvent {
    seq: u64,
    event_type: String,
    payload: serde_json::Value,
}

impl SessionEvent {
    /// A payload string field, or `None` when absent or not a string.
    fn text(&self, field: &str) -> Option<String> {
        self.payload
            .get(field)
            .and_then(|value| value.as_str())
            .map(str::to_string)
    }

    fn number(&self, field: &str) -> Option<u128> {
        self.payload
            .get(field)
            .and_then(|value| value.as_u64())
            .map(u128::from)
    }
}

/// The pin a `context_pin_added`/`context_pin_removed` payload names.
///
/// `None` for a payload with no path, so a malformed event is skipped rather
/// than becoming a pin on an empty path.
fn context_pin_from_event(event: &SessionEvent) -> Option<ContextPin> {
    let path = event.text("path")?;
    if path.trim().is_empty() {
        return None;
    }
    let range = event
        .payload
        .get("range")
        .filter(|value| !value.is_null())
        .and_then(|value| serde_json::from_value(value.clone()).ok());
    Some(ContextPin { path, range })
}

/// `None` for a line that is not a complete JSON object carrying an
/// `eventType`. A torn final line is the expected cause; `seq` falls back to
/// the caller's line ordering for events written before spec 16 added it, which
/// is their append order.
fn parse_event(line: &str, fallback_seq: u64) -> Option<SessionEvent> {
    let value: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    let object = value.as_object()?;
    let event_type = object.get("eventType")?.as_str()?.to_string();
    let seq = object
        .get("seq")
        .and_then(|seq| seq.as_u64())
        .unwrap_or(fallback_seq);
    let payload = object
        .get("payload")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    Some(SessionEvent {
        seq,
        event_type,
        payload,
    })
}

/// Every parseable event, in order. Unparsable lines are dropped — see
/// [`parse_event`] — and the count of them is returned so a caller can audit
/// the discard rather than swallow it.
fn parsed_events(content: &str) -> (Vec<SessionEvent>, usize) {
    let mut events = Vec::new();
    let mut discarded = 0;
    for (index, line) in content.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        match parse_event(line, index as u64 + 1) {
            Some(event) => events.push(event),
            None => discarded += 1,
        }
    }
    (events, discarded)
}

fn latest_seq(content: &str) -> u64 {
    parsed_events(content)
        .0
        .last()
        .map(|event| event.seq)
        .unwrap_or(0)
}

/// The events that are part of the active conversation: everything up to the
/// newest `conversation_rewound` marker's `throughEventSeq`, plus everything
/// appended after that marker.
///
/// Events *between* the rewound-to point and the marker are what the rewind
/// removed. Events after the marker are the conversation continuing — the next
/// turn's messages, plans, notes, findings, diagnostics and memory — and must
/// stay active, or a restore would make the rest of the session invisible to
/// every reader that replays the log. A later rewind to an earlier point
/// supersedes an earlier one, so the newest marker wins even when it points
/// further back.
fn active_events(content: &str) -> Vec<SessionEvent> {
    let (events, _) = parsed_events(content);
    let marker = events
        .iter()
        .rfind(|event| event.event_type == "conversation_rewound");
    let Some(marker) = marker else {
        return events;
    };
    let Some(limit) = marker
        .number("throughEventSeq")
        .and_then(|value| u64::try_from(value).ok())
    else {
        return events;
    };
    let marker_seq = marker.seq;
    events
        .into_iter()
        .filter(|event| event.seq <= limit || event.seq > marker_seq)
        .collect()
}

/// Every chat command run the active events hold, in the order they started,
/// each as its last record says. One recorded as running reads as stopped when
/// the process that ran it is gone.
fn chat_command_runs_from_events(events: &[SessionEvent]) -> Vec<ChatCommandRun> {
    let mut runs: Vec<ChatCommandRun> = Vec::new();
    for event in events {
        if event.event_type != "chat_command_run" {
            continue;
        }
        let owner_number = |key: &str| event.payload.get(key).and_then(|value| value.as_u64());
        let owner = owner_number("ownerPid")
            .and_then(|pid| u32::try_from(pid).ok())
            .zip(owner_number("ownerStartTimeUs"))
            .map(|(pid, start_time_us)| ProcessIdentity { pid, start_time_us });
        let Ok(mut run) = serde_json::from_value::<ChatCommandRun>(event.payload.clone()) else {
            continue;
        };
        if run.state == ChatCommandState::Running
            && !owner.is_some_and(|owner| ProcessIdentity::of(owner.pid) == Some(owner))
        {
            run.state = ChatCommandState::Stopped;
        }
        match runs.iter_mut().find(|known| known.run_id == run.run_id) {
            Some(known) => *known = run,
            None => runs.push(run),
        }
    }
    runs
}

/// The run ids a continuation has taken, from the active events.
fn chat_command_runs_continued_from_events(events: &[SessionEvent]) -> HashSet<String> {
    events
        .iter()
        .filter(|event| event.event_type == "chat_command_run_continued")
        .filter_map(|event| event.text("runId"))
        .collect()
}

/// The run ids a request has carried, from the active events.
fn chat_command_runs_sent_from_events(events: &[SessionEvent]) -> HashSet<String> {
    events
        .iter()
        .filter(|event| event.event_type == "chat_command_runs_sent")
        .filter_map(|event| {
            serde_json::from_value::<Vec<String>>(event.payload.get("runIds")?.clone()).ok()
        })
        .flatten()
        .collect()
}

/// Whether the active log already holds a spec 102 repair-stall for `task_id`.
///
/// The event is read through the typed `VerificationEvent` so the task identity
/// is the one the enum carries, never a guessed JSON key. A corrupt payload is
/// not a stall: an unreadable event must not silently authorise overwriting a
/// real terminal result, but it also must not invent one.
fn repair_stall_recorded(content: &str, task_id: &str) -> bool {
    active_events(content).iter().any(|event| {
        event.event_type == "verification_repair_stalled"
            && serde_json::from_value::<crate::verification::VerificationEvent>(
                event.payload.clone(),
            )
            .ok()
            .is_some_and(|typed| {
                typed.task_id() == task_id
                    && matches!(
                        typed,
                        crate::verification::VerificationEvent::RepairStalled { .. }
                    )
            })
    })
}

/// Whether the active log contains this task's creation or a later status
/// event that carries the whole task.
fn task_exists_in_events(events: &[SessionEvent], task_id: &str) -> bool {
    events.iter().any(|event| {
        matches!(
            event.event_type.as_str(),
            "task_created" | "task_status_updated" | "worker_return_consumed"
        ) && event
            .payload
            .get("task")
            .unwrap_or(&event.payload)
            .get("id")
            .and_then(|value| value.as_str())
            .is_some_and(|id| id == task_id)
    })
}

/// The task ids whose work a task continues, including itself.
///
/// Two explicit continuation edges exist today. `plan_resumed` is written by a
/// verification, repair, worker or typed-plan continuation and names the task
/// the plan came from. A verification can also be created for a due that had
/// no plan; its `verification_started` event names the new task and follows the
/// `verification_due` that names the task whose patch or command made it due.
///
/// Membership in the same session is deliberately not an edge, so a new
/// user-started task inherits nothing — neither protected paths nor another
/// task's verification disposition.
/// Each request that **Continue** sent again, as (replaced, new).
fn sent_again(tasks: &[Task], replaced: &HashSet<String>) -> Vec<(String, String)> {
    tasks
        .windows(2)
        .filter(|pair| replaced.contains(&pair[0].id) && pair[0].user_prompt == pair[1].user_prompt)
        .map(|pair| (pair[0].id.clone(), pair[1].id.clone()))
        .collect()
}

fn chain_with_continuations(
    events: &[SessionEvent],
    sent_again: &[(String, String)],
    task_id: &str,
) -> HashSet<String> {
    let mut chain = continuation_chain(events, task_id);
    while let Some(missing) = sent_again.iter().find_map(|(first, second)| {
        match (chain.contains(first), chain.contains(second)) {
            (true, false) => Some(second),
            (false, true) => Some(first),
            _ => None,
        }
    }) {
        chain.extend(continuation_chain(events, missing));
    }
    chain
}

fn continuation_edges(
    events: &[SessionEvent],
) -> (HashMap<String, String>, HashMap<String, String>) {
    let mut plan_parent: HashMap<String, String> = HashMap::new();
    let mut verification_parent: HashMap<String, String> = HashMap::new();
    let mut pending_due: Option<String> = None;
    for event in events {
        match event.event_type.as_str() {
            "plan_resumed" => {
                if let (Some(task), Some(from)) = (event.text("taskId"), event.text("resumedFrom"))
                    && task != from
                {
                    plan_parent.insert(task, from);
                }
            }
            "verification_due" => {
                pending_due = event.text("taskId");
            }
            // Only a verification's own task is ever validating. Its build
            // check may wait for the user before the verification starts.
            "verification_started" | "task_status_updated" => {
                let task = if event.event_type == "verification_started" {
                    event.text("taskId")
                } else {
                    let task = event.payload.get("task").unwrap_or(&event.payload);
                    let field = |name: &str| task.get(name)?.as_str().map(str::to_string);
                    field("id").filter(|_| field("status").as_deref() == Some("validating"))
                };
                if let Some(task) = task
                    && let Some(due) = &pending_due
                    && due != &task
                {
                    verification_parent.insert(task, due.clone());
                }
            }
            "verification_finished" | "verification_repair_stalled" => pending_due = None,
            _ => {}
        }
    }
    (plan_parent, verification_parent)
}

fn continuation_ancestry(events: &[SessionEvent], task_id: &str) -> HashSet<String> {
    let (plan_parent, verification_parent) = continuation_edges(events);
    let mut ancestry = HashSet::new();
    let mut pending = vec![task_id.to_string()];
    while let Some(current) = pending.pop() {
        if !ancestry.insert(current.clone()) {
            continue;
        }
        if let Some(parent) = plan_parent.get(&current) {
            pending.push(parent.clone());
        }
        if let Some(parent) = verification_parent.get(&current) {
            pending.push(parent.clone());
        }
    }
    ancestry
}

fn continuation_chain(events: &[SessionEvent], task_id: &str) -> HashSet<String> {
    let (plan_parent, verification_parent) = continuation_edges(events);
    let mut children: HashMap<String, Vec<String>> = HashMap::new();
    for (child, parent) in plan_parent.iter().chain(verification_parent.iter()) {
        children
            .entry(parent.clone())
            .or_default()
            .push(child.clone());
    }

    let mut chain = HashSet::new();
    let mut pending = vec![task_id.to_string()];
    while let Some(current) = pending.pop() {
        if !chain.insert(current.clone()) {
            continue;
        }
        if let Some(parent) = plan_parent.get(&current) {
            pending.push(parent.clone());
        }
        if let Some(parent) = verification_parent.get(&current) {
            pending.push(parent.clone());
        }
        if let Some(kids) = children.get(&current) {
            pending.extend(kids.iter().cloned());
        }
    }
    chain
}

/// Findings as recorded, with their newest status change applied. Staleness
/// is not derived here, so `set_finding_status` can use this to check that
/// an id exists.
fn replay_findings(content: &str) -> Vec<crate::finding::Finding> {
    let mut findings: Vec<crate::finding::Finding> = Vec::new();
    for event in active_events(content) {
        match event.event_type.as_str() {
            "finding_recorded" => {
                if let Ok(finding) =
                    serde_json::from_value::<crate::finding::Finding>(event.payload)
                    && !findings.iter().any(|known| known.id() == finding.id())
                {
                    findings.push(finding);
                }
            }
            "finding_status_changed" => {
                let id = event
                    .payload
                    .get("findingId")
                    .and_then(serde_json::Value::as_str);
                let status = event.payload.get("status").cloned().and_then(|status| {
                    serde_json::from_value::<crate::finding::FindingStatus>(status).ok()
                });
                if let (Some(id), Some(status)) = (id, status)
                    && let Some(finding) = findings.iter_mut().find(|finding| finding.id() == id)
                {
                    finding.set_status(status);
                }
            }
            _ => {}
        }
    }
    findings
}

/// Stale only when a hash was recorded and the file now differs or is
/// gone. No range or no hash means it cannot be judged (`context.md` §1).
fn finding_is_stale(finding: &crate::finding::Finding, repository_root: &Path) -> bool {
    let (Some(range), Some(recorded)) = (finding.range(), finding.file_hash()) else {
        return false;
    };
    match crate::hash::file_hash(repository_root.join(&range.path)) {
        Ok(current) => current != recorded,
        Err(_) => true,
    }
}

fn parse_session_log(content: &str) -> Option<Session> {
    let (events, _) = parsed_events(content);
    events
        .iter()
        .filter(|event| {
            matches!(
                event.event_type.as_str(),
                "session_created" | "session_renamed" | "session_archived" | "session_unarchived"
            )
        })
        .filter_map(parse_session_event)
        .next_back()
}

fn parse_session_event(event: &SessionEvent) -> Option<Session> {
    // The event type decides for the archive events, so a hand-edited or
    // truncated payload cannot contradict what the event says happened.
    let archived = match event.event_type.as_str() {
        "session_archived" => true,
        "session_unarchived" => false,
        _ => event
            .payload
            .get("archived")
            .and_then(|value| value.as_bool())
            .unwrap_or(false),
    };
    Some(Session {
        archived,
        id: event.text("id")?,
        repository_id: event.text("repositoryId")?,
        title: event.text("title")?,
        created_at_ms: event.number("createdAtMs")?,
        updated_at_ms: event.number("updatedAtMs")?,
        summary: event.text("summary").unwrap_or_default(),
        origin: event.text("origin").unwrap_or_else(|| "user".to_string()),
    })
}

/// A `Task` from a `task_created` or `task_status_updated` payload.
///
/// `None` for a status string this version does not recognise — from a later
/// version, say. The event is then skipped and the task keeps its last
/// known-good record, which loses a status change but never invents one.
/// Recovery classification does not depend on this: `read_task_statuses` keeps
/// raw status strings, and `recovery::classify_session` treats an unrecognised
/// one as neither terminal nor safe.
fn parse_task_payload(payload: &serde_json::Value) -> Option<Task> {
    let text = |field: &str| {
        payload
            .get(field)
            .and_then(|value| value.as_str())
            .map(str::to_string)
    };
    Some(Task {
        id: text("id")?,
        session_id: text("sessionId")?,
        status: TaskStatus::parse(&text("status")?)?,
        user_prompt: text("userPrompt").unwrap_or_default(),
        model_provider: text("modelProvider").unwrap_or_default(),
        model_name: text("modelName").unwrap_or_default(),
        created_at_ms: payload
            .get("createdAtMs")
            .and_then(|value| value.as_u64())
            .map(u128::from)
            .unwrap_or_default(),
        completed_at_ms: payload
            .get("completedAtMs")
            .and_then(|value| value.as_u64())
            .map(u128::from),
    })
}

fn parse_message_event(event: &SessionEvent) -> Option<ChatMessage> {
    Some(ChatMessage {
        id: event.text("id")?,
        session_id: event.text("sessionId")?,
        task_id: event.text("taskId"),
        role: event.text("role")?,
        content: event.text("content")?,
        kind: event.text("kind"),
        thinking: None,
        images: event
            .payload
            .get("images")
            .and_then(|images| serde_json::from_value(images.clone()).ok())
            .unwrap_or_default(),
        typed: event
            .payload
            .get("typed")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        created_at_ms: event.number("createdAtMs")?,
    })
}

/// The active conversation's messages with their event `seq`, for export's JSON
/// and for a search hit's anchor. Mirrors [`SessionStore::read_messages`] but
/// keeps the `seq` that method drops.
///
/// A round's `model_thinking_recorded` event is attached to its message here
/// (spec 116 D6). It is keyed by `messageId`, so a missing or malformed record
/// simply leaves the message without thinking — an old log and a provider that
/// returns no reasoning read exactly as before.
fn messages_with_seq(content: &str) -> Vec<(u64, ChatMessage)> {
    let events = active_events(content);
    let thinking = thinking_by_message(&events);
    events
        .iter()
        .filter_map(|event| {
            parse_transcript_event(event).map(|mut message| {
                message.thinking = thinking.get(&message.id).cloned();
                (event.seq, message)
            })
        })
        .collect()
}

fn thinking_by_message(events: &[SessionEvent]) -> HashMap<String, MessageThinking> {
    let mut thinking = HashMap::new();
    for event in events {
        if event.event_type != "model_thinking_recorded" {
            continue;
        }
        let Some(message_id) = event.text("messageId") else {
            continue;
        };
        let Some(text) = event.text("text") else {
            continue;
        };
        let Some(chars) = event
            .number("chars")
            .and_then(|value| usize::try_from(value).ok())
        else {
            continue;
        };
        let truncated = event
            .payload
            .get("truncated")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        thinking.insert(
            message_id,
            MessageThinking {
                text,
                chars,
                truncated,
            },
        );
    }
    thinking
}

/// An event that belongs in the transcript, as a message. Besides ordinary
/// messages, a question the assistant asked reads as role `question` and the
/// user's answer as role `answer`, so the exchange shows as what it was
/// (spec 50 requirement 3, `context.md` §6).
fn parse_transcript_event(event: &SessionEvent) -> Option<ChatMessage> {
    match event.event_type.as_str() {
        "message_appended" => parse_message_event(event),
        "question_asked" => Some(ChatMessage {
            id: event.text("questionId")?,
            session_id: event.text("sessionId")?,
            task_id: event.text("taskId"),
            role: "question".to_string(),
            content: event.text("question")?,
            kind: None,
            thinking: None,
            images: Vec::new(),
            typed: false,
            created_at_ms: event.number("createdAtMs")?,
        }),
        "question_answered" => Some(ChatMessage {
            id: event.text("id")?,
            session_id: event.text("sessionId")?,
            task_id: event.text("taskId"),
            role: "answer".to_string(),
            content: event.text("answer")?,
            kind: None,
            thinking: None,
            images: Vec::new(),
            typed: false,
            created_at_ms: event.number("createdAtMs")?,
        }),
        _ => None,
    }
}

fn parse_question_asked(event: &SessionEvent) -> Option<QuestionState> {
    let options = event
        .payload
        .get("options")?
        .as_array()?
        .iter()
        .map(|option| option.as_str().map(str::to_string))
        .collect::<Option<Vec<_>>>()?;
    Some(QuestionState {
        question_id: event.text("questionId")?,
        task_id: event.text("taskId")?,
        question: event.text("question")?,
        options,
        allow_free_text: event
            .payload
            .get("allowFreeText")
            .and_then(|value| value.as_bool())
            .unwrap_or(false),
        answer: None,
    })
}

/// The case-insensitive substrings a query is split into: one literal phrase, or
/// every whitespace-separated term (an AND of substrings).
fn search_needles(query: &str, literal_phrase: bool) -> Vec<String> {
    if literal_phrase {
        vec![query.to_ascii_lowercase()]
    } else {
        query
            .split_whitespace()
            .map(|term| term.to_ascii_lowercase())
            .collect()
    }
}

/// The byte offset of the earliest match, or `None` when any needle is absent.
///
/// ASCII case-folding keeps byte offsets identical between `text` and its
/// lowercase copy, so the returned offset indexes `text` directly.
fn first_match(text: &str, needles: &[String], whole_word: bool) -> Option<usize> {
    if needles.is_empty() {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let mut earliest: Option<usize> = None;
    for needle in needles {
        let mut from = 0;
        let mut found = false;
        while let Some(relative) = lower[from..].find(needle.as_str()) {
            let start = from + relative;
            if whole_word && !on_word_boundaries(&lower, start, needle.len()) {
                from = start + 1;
                continue;
            }
            earliest = Some(earliest.map_or(start, |current| current.min(start)));
            found = true;
            break;
        }
        if !found {
            return None;
        }
    }
    earliest
}

fn on_word_boundaries(text: &str, start: usize, len: usize) -> bool {
    let before = start == 0 || {
        text[..start]
            .chars()
            .next_back()
            .is_none_or(|character| !character.is_alphanumeric() && character != '_')
    };
    let after = start + len >= text.len() || {
        text[start + len..]
            .chars()
            .next()
            .is_none_or(|character| !character.is_alphanumeric() && character != '_')
    };
    before && after
}

/// A redacted window of text around `match_start`, with ellipses marking a cut.
fn snippet_around(text: &str, match_start: usize, scanner: &SecretScanner) -> String {
    const WINDOW_CHARS: usize = 60;
    let char_index = text[..match_start].chars().count();
    let start = char_index.saturating_sub(WINDOW_CHARS);
    let end = (char_index + WINDOW_CHARS).min(text.chars().count());
    let mut snippet: String = text.chars().skip(start).take(end - start).collect();
    if start > 0 {
        snippet.insert(0, '…');
    }
    if end < text.chars().count() {
        snippet.push('…');
    }
    scanner.redact(&snippet).text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mode::SessionMode;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(1);

    fn temp_data_dir(name: &str) -> PathBuf {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should work")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "damaian-session-mode-{name}-{now}-{}",
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ))
    }

    /// Requirement 7's migration criterion: a session with no
    /// `session_mode_set` event at all — the shape of every session that
    /// existed before this feature — reads as `Code`.
    #[test]
    fn a_session_with_no_mode_event_reads_as_code() {
        let store = SessionStore::new(temp_data_dir("no-event"));
        let session = store.create_session("repo_1", "Untouched").unwrap();

        assert_eq!(store.session_mode(&session.id), SessionMode::Code);
    }

    /// Spec 112 requirement 7: the sidebar's state reads the newest task's
    /// latest status, not an older task's, and nothing for a session with no
    /// task.
    #[test]
    fn latest_task_status_follows_the_newest_task() {
        let store = SessionStore::new(temp_data_dir("latest-task"));
        let session = store.create_session("repo_1", "Turns").unwrap();
        assert_eq!(store.read_latest_task_status(&session.id).unwrap(), None);

        let first = store.create_task(&session.id, "one", "mock", "m").unwrap();
        let second = store.create_task(&session.id, "two", "mock", "m").unwrap();
        store
            .update_task_status(&second, TaskStatus::WaitingForApproval, None)
            .unwrap();
        // A later event for the older task does not make it the latest.
        store
            .update_task_status(&first, TaskStatus::Failed, Some("boom"))
            .unwrap();
        assert_eq!(
            store
                .read_latest_task_status(&session.id)
                .unwrap()
                .as_deref(),
            Some("waiting_for_approval")
        );

        store
            .update_task_status(&second, TaskStatus::Failed, Some("boom"))
            .unwrap();
        assert_eq!(
            store
                .read_latest_task_status(&session.id)
                .unwrap()
                .as_deref(),
            Some("failed")
        );
    }

    #[test]
    fn set_session_mode_round_trips() {
        let store = SessionStore::new(temp_data_dir("round-trip"));
        let session = store.create_session("repo_1", "Switched").unwrap();

        store
            .set_session_mode(&session.id, SessionMode::Ask, "user")
            .unwrap();

        assert_eq!(store.session_mode(&session.id), SessionMode::Ask);
    }

    #[test]
    fn the_newest_mode_event_wins() {
        let store = SessionStore::new(temp_data_dir("newest-wins"));
        let session = store.create_session("repo_1", "Toggled").unwrap();

        store
            .set_session_mode(&session.id, SessionMode::Plan, "user")
            .unwrap();
        store
            .set_session_mode(&session.id, SessionMode::Review, "user")
            .unwrap();

        assert_eq!(store.session_mode(&session.id), SessionMode::Review);
    }

    /// `proposal.md` §5.4: the field exists so a future non-user origin
    /// cannot be added without someone noticing it already asserts
    /// otherwise — assert what actually lands on disk, not just the
    /// argument passed in.
    #[test]
    fn set_by_is_always_user() {
        let store = SessionStore::new(temp_data_dir("set-by"));
        let session = store.create_session("repo_1", "Attributed").unwrap();

        store
            .set_session_mode(&session.id, SessionMode::Ask, "user")
            .unwrap();

        let log = fs::read_to_string(store.session_log_path(&session.id)).unwrap();
        assert!(log.contains("\"setBy\":\"user\""));
    }

    /// Spec 66 `context.md` D10: the tag is what tells the conversation view
    /// and the next turn's seed that the entry is the engine's nudge. A line
    /// written before the field existed must read as an ordinary message.
    #[test]
    fn a_message_with_a_kind_round_trips_and_an_old_one_reads_none() {
        let store = SessionStore::new(temp_data_dir("message-kind"));
        let session = store.create_session("repo_1", "Kind").unwrap();

        store
            .append_message_with_kind(
                &session.id,
                None,
                "user",
                "Your plan still has open steps.",
                Some("plan_reminder"),
            )
            .unwrap();
        store
            .append_message(&session.id, None, "user", "hello")
            .unwrap();

        let messages = store.read_messages(&session.id).unwrap();
        assert_eq!(
            messages[0].kind.as_deref(),
            Some("plan_reminder"),
            "the tag round-trips"
        );
        assert_eq!(messages[1].kind, None, "an ordinary message has no tag");

        // A message appended before the field existed: no `kind` key at all.
        let path = store.session_log_path(&session.id);
        let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
        writeln!(
            file,
            "{{\"seq\":99,\"eventType\":\"message_appended\",\"payload\":{{\"id\":\"msg_old\",\"sessionId\":\"{}\",\"taskId\":null,\"role\":\"user\",\"content\":\"old\",\"createdAtMs\":1}}}}",
            session.id
        )
        .unwrap();

        let messages = store.read_messages(&session.id).unwrap();
        let old = messages
            .iter()
            .find(|message| message.id == "msg_old")
            .expect("the old line parses");
        assert_eq!(old.kind, None);
        assert_eq!(
            old.thinking, None,
            "an old line carries no thinking and never invents it"
        );
    }

    /// Spec 116 D6: thinking is its own event, attached to its message by id on
    /// read, and absent for every message that has no record.
    #[test]
    fn a_thinking_record_attaches_to_its_message() {
        let store = SessionStore::new(temp_data_dir("thinking"));
        let session = store.create_session("repo_1", "Thinking").unwrap();
        let answer = store
            .append_message(&session.id, None, "assistant", "The answer.")
            .unwrap();
        store
            .append_model_thinking(
                &session.id,
                None,
                &answer.id,
                3,
                &MessageThinking {
                    text: "I checked the parser first.".to_string(),
                    chars: 27,
                    truncated: false,
                },
            )
            .unwrap();

        let messages = store.read_messages(&session.id).unwrap();
        let thinking = messages[0]
            .thinking
            .as_ref()
            .expect("the answer carries its round's thinking");
        assert_eq!(thinking.text, "I checked the parser first.");
        assert_eq!(thinking.chars, 27);
        assert!(!thinking.truncated);

        // The log names the round and the message, so a reader can check the
        // attachment rather than trusting the order of events.
        let log = fs::read_to_string(store.session_log_path(&session.id)).unwrap();
        assert!(log.contains("\"eventType\":\"model_thinking_recorded\""));
        assert!(log.contains(&format!("\"messageId\":\"{}\"", answer.id)));
        assert!(log.contains("\"round\":3"));
    }

    /// Mode is a capability the user configured, not conversation content:
    /// a rewind that discards messages must not silently reset what the
    /// session is allowed to do. This is the test that would fail if a
    /// future edit switched `session_mode`'s reader to `active_events`.
    #[test]
    fn session_mode_survives_a_conversation_rewind() {
        let store = SessionStore::new(temp_data_dir("rewind"));
        let session = store.create_session("repo_1", "Rewound").unwrap();
        let rewind_to = store.latest_event_seq(&session.id).unwrap();

        store
            .set_session_mode(&session.id, SessionMode::Ask, "user")
            .unwrap();
        store.rewind_conversation(&session.id, rewind_to).unwrap();

        assert_eq!(store.session_mode(&session.id), SessionMode::Ask);
    }

    fn web_record(id: &str, task_id: &str, page_error: &str) -> crate::WebDiagnosticRecord {
        let json = serde_json::json!({
            "url": "http://localhost:5001/",
            "status": 200,
            "page_errors": [page_error],
        });
        crate::WebDiagnosticRecord {
            id: id.to_string(),
            task_id: task_id.to_string(),
            tool: "inspect_web_page".to_string(),
            url: "http://localhost:5001/".to_string(),
            recorded_at_ms: 1,
            report: crate::WebDiagnosticReport::from_text(json.to_string(), false),
        }
    }

    /// `context.md` §3.3: diagnostics replay per task in log order, and a
    /// rewound turn's diagnostics go with it, as its plan does.
    #[test]
    fn web_diagnostics_replay_per_task_in_order_and_drop_with_a_rewind() {
        let store = SessionStore::new(temp_data_dir("web-diagnostics"));
        let session = store.create_session("repo_1", "Diagnosed").unwrap();
        let task_a = store
            .create_task(&session.id, "why is the page blank?", "mock", "m")
            .unwrap();
        let task_b = store
            .create_task(&session.id, "and the login form?", "mock", "m")
            .unwrap();
        let r1 = web_record("webdiagrec_1", &task_a.id, "first");
        let r2 = web_record("webdiagrec_2", &task_b.id, "second");
        let r3 = web_record("webdiagrec_3", &task_a.id, "third");

        store.append_web_diagnostic(&session.id, &r1).unwrap();
        store.append_web_diagnostic(&session.id, &r2).unwrap();
        let before_r3 = store.latest_event_seq(&session.id).unwrap();
        store.append_web_diagnostic(&session.id, &r3).unwrap();

        let all = store.read_session_web_diagnostics(&session.id).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[&task_a.id], vec![r1.clone(), r3]);
        assert_eq!(all[&task_b.id], vec![r2]);

        store.rewind_conversation(&session.id, before_r3).unwrap();

        let rewound = store.read_session_web_diagnostics(&session.id).unwrap();
        assert_eq!(rewound[&task_a.id], vec![r1]);
    }

    #[test]
    fn a_session_with_no_log_has_no_web_diagnostics() {
        let store = SessionStore::new(temp_data_dir("web-diagnostics-missing"));

        assert!(
            store
                .read_session_web_diagnostics("never_created")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn an_unreadable_session_log_reads_as_code() {
        let store = SessionStore::new(temp_data_dir("missing"));

        assert_eq!(store.session_mode("never_created"), SessionMode::Code);
    }

    use crate::finding::{
        Finding, FindingDraft, FindingSource, FindingStatus, Severity, SourceRange,
    };

    fn repo_with(name: &str, file: &str, content: &str) -> PathBuf {
        let root = temp_data_dir(&format!("findings-repo-{name}"));
        fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
        fs::write(root.join(file), content).unwrap();
        root
    }

    fn finding(summary: &str, range: Option<&str>) -> Finding {
        Finding::new(
            FindingDraft {
                source: FindingSource::Compiler,
                severity: Severity::Error,
                summary: summary.to_string(),
                details: None,
                range: range.map(|path| SourceRange {
                    path: path.to_string(),
                    start_line: 1,
                    start_column: None,
                    end_line: None,
                    end_column: None,
                }),
                code: None,
            },
            &SecretScanner::default(),
        )
    }

    /// A finding on `file` with the file's current hash, as Task 8 records it.
    fn hashed_finding(root: &Path, file: &str) -> Finding {
        finding("mismatched types", Some(file))
            .with_file_hash(crate::hash::file_hash(root.join(file)).unwrap())
    }

    fn store_and_session(name: &str) -> (SessionStore, Session) {
        let store = SessionStore::new(temp_data_dir(&format!("findings-{name}")));
        let session = store.create_session("repo_1", "Findings").unwrap();
        (store, session)
    }

    /// Spec 109 D8: a stopped turn names the action the stop ended, and only
    /// that one — not an earlier action that ended `unknown` by itself.
    #[test]
    fn only_an_action_the_stop_ended_is_named() {
        let (store, session) = store_and_session("stopped-action");
        let task = store
            .create_task(&session.id, "run the tests", "mock", "mock")
            .unwrap();
        assert_eq!(
            store.action_stopped_by_user(&session.id, &task.id).unwrap(),
            None
        );

        // A command that timed out by itself: `unknown`, but not a stop.
        let timed_out = store
            .start_action(&task, "run_command", "cargo build", true)
            .unwrap();
        store.finish_command_action(timed_out, None).unwrap();
        assert_eq!(
            store.action_stopped_by_user(&session.id, &task.id).unwrap(),
            None
        );
        // The turn moves on to a model call, and the user stops that.
        let call = store
            .start_action(&task, "model_call", "gpt", false)
            .unwrap();
        store.finish_action(call, "ok").unwrap();
        assert_eq!(
            store.action_stopped_by_user(&session.id, &task.id).unwrap(),
            None
        );

        // A command the stop ended part-way is named.
        let stopped = store
            .start_action(&task, "run_command", "cargo test", true)
            .unwrap();
        store.finish_action_stopped_by_user(stopped).unwrap();
        assert_eq!(
            store.action_stopped_by_user(&session.id, &task.id).unwrap(),
            Some(("run_command".to_string(), "cargo test".to_string()))
        );
        let other = store
            .create_task(&session.id, "something else", "mock", "mock")
            .unwrap();
        assert_eq!(
            store
                .action_stopped_by_user(&session.id, &other.id)
                .unwrap(),
            None
        );
    }

    #[test]
    fn a_session_without_findings_reads_empty() {
        let (store, session) = store_and_session("empty");
        assert!(
            store
                .read_findings(&session.id, Path::new("/nonexistent"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_recorded_finding_reads_back_unchanged() {
        let (store, session) = store_and_session("round-trip");
        let recorded = finding("it broke", None)
            .with_task_id("task_1")
            .with_origin_ref("cmd_1");
        store.record_finding(&session.id, &recorded).unwrap();
        let read = store
            .read_findings(&session.id, Path::new("/nonexistent"))
            .unwrap();
        assert_eq!(read, vec![recorded]);
    }

    #[test]
    fn findings_read_back_in_record_order() {
        let (store, session) = store_and_session("order");
        for summary in ["first", "second", "third"] {
            store
                .record_finding(&session.id, &finding(summary, None))
                .unwrap();
        }
        let read = store
            .read_findings(&session.id, Path::new("/nonexistent"))
            .unwrap();
        let summaries: Vec<_> = read.iter().map(Finding::summary).collect();
        assert_eq!(summaries, ["first", "second", "third"]);
    }

    #[test]
    fn the_newest_status_change_wins() {
        let (store, session) = store_and_session("newest");
        let recorded = finding("x", None);
        store.record_finding(&session.id, &recorded).unwrap();
        let status = |store: &SessionStore| {
            store
                .read_findings(&session.id, Path::new("/nonexistent"))
                .unwrap()[0]
                .status()
        };
        store
            .set_finding_status(&session.id, recorded.id(), FindingStatus::Dismissed)
            .unwrap();
        assert_eq!(status(&store), FindingStatus::Dismissed);
        store
            .set_finding_status(&session.id, recorded.id(), FindingStatus::Fixed)
            .unwrap();
        assert_eq!(status(&store), FindingStatus::Fixed);
        store
            .set_finding_status(&session.id, recorded.id(), FindingStatus::Open)
            .unwrap();
        assert_eq!(status(&store), FindingStatus::Open);
    }

    /// Acceptance criterion: findings survive a restart with their statuses.
    #[test]
    fn findings_and_their_statuses_survive_a_new_store_over_the_same_data_dir() {
        let data_dir = temp_data_dir("findings-restart");
        let first = SessionStore::new(&data_dir);
        let session = first.create_session("repo_1", "Before restart").unwrap();
        let kept = finding("kept", None);
        let dismissed = finding("dismissed", None);
        first.record_finding(&session.id, &kept).unwrap();
        first.record_finding(&session.id, &dismissed).unwrap();
        first
            .set_finding_status(&session.id, dismissed.id(), FindingStatus::Dismissed)
            .unwrap();
        drop(first);

        let second = SessionStore::new(&data_dir);
        let read = second
            .read_findings(&session.id, Path::new("/nonexistent"))
            .unwrap();
        let statuses: Vec<_> = read.iter().map(|f| (f.summary(), f.status())).collect();
        assert_eq!(
            statuses,
            [
                ("kept", FindingStatus::Open),
                ("dismissed", FindingStatus::Dismissed)
            ]
        );
    }

    #[test]
    fn an_unchanged_file_keeps_its_finding_open() {
        let root = repo_with("unchanged", "src/lib.rs", "fn a() {}\n");
        let (store, session) = store_and_session("unchanged");
        store
            .record_finding(&session.id, &hashed_finding(&root, "src/lib.rs"))
            .unwrap();
        assert_eq!(
            store.read_findings(&session.id, &root).unwrap()[0].status(),
            FindingStatus::Open
        );
    }

    /// Acceptance criterion, and `context.md` §1.
    #[test]
    fn a_changed_file_makes_its_finding_stale() {
        let root = repo_with("changed", "src/lib.rs", "fn a() {}\n");
        let (store, session) = store_and_session("changed");
        store
            .record_finding(&session.id, &hashed_finding(&root, "src/lib.rs"))
            .unwrap();
        fs::write(root.join("src/lib.rs"), "fn a() { 1 }\n").unwrap();
        assert_eq!(
            store.read_findings(&session.id, &root).unwrap()[0].status(),
            FindingStatus::Stale
        );
    }

    #[test]
    fn a_deleted_file_makes_its_finding_stale() {
        let root = repo_with("deleted", "src/lib.rs", "fn a() {}\n");
        let (store, session) = store_and_session("deleted");
        store
            .record_finding(&session.id, &hashed_finding(&root, "src/lib.rs"))
            .unwrap();
        fs::remove_file(root.join("src/lib.rs")).unwrap();
        assert_eq!(
            store.read_findings(&session.id, &root).unwrap()[0].status(),
            FindingStatus::Stale
        );
    }

    /// §13.2: derived, not stored. Reverting the file brings the finding back.
    #[test]
    fn staleness_is_derived_on_read_so_a_reverted_file_reopens_its_finding() {
        let root = repo_with("reverted", "src/lib.rs", "fn a() {}\n");
        let (store, session) = store_and_session("reverted");
        store
            .record_finding(&session.id, &hashed_finding(&root, "src/lib.rs"))
            .unwrap();
        fs::write(root.join("src/lib.rs"), "changed\n").unwrap();
        assert_eq!(
            store.read_findings(&session.id, &root).unwrap()[0].status(),
            FindingStatus::Stale
        );
        fs::write(root.join("src/lib.rs"), "fn a() {}\n").unwrap();
        assert_eq!(
            store.read_findings(&session.id, &root).unwrap()[0].status(),
            FindingStatus::Open
        );
    }

    /// `context.md` §1: no recorded hash means staleness cannot be judged.
    #[test]
    fn a_finding_without_a_recorded_hash_is_never_stale() {
        let root = repo_with("no-hash", "src/lib.rs", "fn a() {}\n");
        let (store, session) = store_and_session("no-hash");
        store
            .record_finding(&session.id, &finding("x", Some("src/lib.rs")))
            .unwrap();
        fs::write(root.join("src/lib.rs"), "changed\n").unwrap();
        assert_eq!(
            store.read_findings(&session.id, &root).unwrap()[0].status(),
            FindingStatus::Open
        );
    }

    /// §13.2: the user's decision is not overwritten by a hash.
    #[test]
    fn a_dismissed_finding_is_not_re_marked_stale() {
        let root = repo_with("dismissed", "src/lib.rs", "fn a() {}\n");
        let (store, session) = store_and_session("dismissed");
        let recorded = hashed_finding(&root, "src/lib.rs");
        store.record_finding(&session.id, &recorded).unwrap();
        store
            .set_finding_status(&session.id, recorded.id(), FindingStatus::Dismissed)
            .unwrap();
        fs::write(root.join("src/lib.rs"), "changed\n").unwrap();
        assert_eq!(
            store.read_findings(&session.id, &root).unwrap()[0].status(),
            FindingStatus::Dismissed
        );
    }

    #[test]
    fn setting_stale_directly_is_refused_and_appends_nothing() {
        let (store, session) = store_and_session("set-stale");
        let recorded = finding("x", None);
        store.record_finding(&session.id, &recorded).unwrap();
        let before = store.latest_event_seq(&session.id).unwrap();
        assert!(
            store
                .set_finding_status(&session.id, recorded.id(), FindingStatus::Stale)
                .is_err()
        );
        assert_eq!(store.latest_event_seq(&session.id).unwrap(), before);
    }

    #[test]
    fn a_status_change_for_an_unknown_finding_is_refused_and_appends_nothing() {
        let (store, session) = store_and_session("unknown");
        let before = store.latest_event_seq(&session.id).unwrap();
        assert!(
            store
                .set_finding_status(
                    &session.id,
                    "finding_never_recorded",
                    FindingStatus::Dismissed
                )
                .is_err()
        );
        assert_eq!(store.latest_event_seq(&session.id).unwrap(), before);
    }

    /// §13.2: findings follow `active_events`, as plans and diagnostics do.
    #[test]
    fn a_rewind_takes_the_findings_recorded_after_its_point() {
        let (store, session) = store_and_session("rewind");
        store
            .record_finding(&session.id, &finding("before", None))
            .unwrap();
        let point = store.latest_event_seq(&session.id).unwrap();
        store
            .record_finding(&session.id, &finding("after", None))
            .unwrap();
        store.rewind_conversation(&session.id, point).unwrap();
        let read = store
            .read_findings(&session.id, Path::new("/nonexistent"))
            .unwrap();
        let summaries: Vec<_> = read.iter().map(Finding::summary).collect();
        assert_eq!(summaries, ["before"]);
    }

    /// The §5.7 log shape, readable by hand.
    #[test]
    fn the_log_carries_both_event_kinds_in_their_documented_shape() {
        let (store, session) = store_and_session("shape");
        let recorded = finding("x", None);
        store.record_finding(&session.id, &recorded).unwrap();
        store
            .set_finding_status(&session.id, recorded.id(), FindingStatus::Dismissed)
            .unwrap();
        let log = fs::read_to_string(store.session_log_path(&session.id)).unwrap();
        let lines: Vec<serde_json::Value> = log
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let recorded_event = lines
            .iter()
            .find(|event| event["eventType"] == "finding_recorded")
            .expect("finding_recorded");
        assert_eq!(recorded_event["payload"]["id"], recorded.id());
        assert_eq!(recorded_event["payload"]["source"], "compiler");
        let changed = lines
            .iter()
            .find(|event| event["eventType"] == "finding_status_changed")
            .expect("finding_status_changed");
        assert_eq!(changed["payload"]["findingId"], recorded.id());
        assert_eq!(changed["payload"]["status"], "dismissed");
    }

    fn worker_record(parent: Option<&str>, source: &str, worktree: &str) -> WorkerRecord {
        WorkerRecord {
            parent_session_id: parent.map(str::to_string),
            parent_task_id: None,
            inherited_protected_paths: Vec::new(),
            source_repository: PathBuf::from(source),
            worktree_path: PathBuf::from(worktree),
            branch: "damaian/split-the-parser".to_string(),
            base_commit: "0123456789abcdef0123456789abcdef01234567".to_string(),
            included_uncommitted: true,
            git_commands: vec![
                "git stash create".to_string(),
                format!("git worktree add -b damaian/split-the-parser {worktree} 0123456"),
            ],
        }
    }

    #[test]
    fn a_worker_record_round_trips() {
        let store = SessionStore::new(temp_data_dir("worker-round-trip"));
        let worker = store
            .create_session("repo_worktree", "Split the parser")
            .unwrap();
        let record = worker_record(
            Some("ses_parent"),
            "/code/app",
            "/code/app/.damaian/worktrees/split-the-parser",
        );

        store.record_worker_spawned(&worker.id, &record).unwrap();

        assert_eq!(store.worker_record(&worker.id).unwrap(), Some(record));
        // A rewind discards conversation, not what the session is.
        store.rewind_conversation(&worker.id, 0).unwrap();
        assert!(store.worker_record(&worker.id).unwrap().is_some());
    }

    #[test]
    fn a_worker_record_written_before_handoff_fields_still_decodes() {
        let legacy = serde_json::json!({
            "parentSessionId": "ses_parent",
            "sourceRepository": "/code/app",
            "worktreePath": "/code/app/.damaian/worktrees/w",
            "branch": "damaian/w",
            "baseCommit": "0123456",
            "includedUncommitted": false,
            "gitCommands": []
        });
        let record: WorkerRecord = serde_json::from_value(legacy).unwrap();
        assert_eq!(record.parent_session_id.as_deref(), Some("ses_parent"));
        assert_eq!(record.parent_task_id, None);
        assert!(record.inherited_protected_paths.is_empty());
    }

    #[test]
    fn deleting_a_session_deletes_its_progress_file() {
        use crate::worker_progress::{ProgressKind, ProgressWriter, progress_path};
        let data_dir = temp_data_dir("worker-progress-delete");
        let store = SessionStore::new(&data_dir);
        let worker = store.create_session("repo_worktree", "Worker").unwrap();
        let mut progress =
            ProgressWriter::create(&data_dir, &worker.id, SecretScanner::default()).unwrap();
        progress
            .append(
                ProgressKind::Status,
                serde_json::json!({"status": "running"}),
            )
            .unwrap();
        let path = progress_path(&data_dir, &worker.id);
        assert!(path.exists());

        store.delete_session(&worker.id).unwrap();

        assert!(!path.exists());
        assert!(!store.session_log_path(&worker.id).exists());
    }

    #[test]
    fn a_session_without_a_worker_record_has_none() {
        let store = SessionStore::new(temp_data_dir("worker-none"));
        let parent = store.create_session("repo_1", "Planner").unwrap();
        // A parent's `worker_spawned` names a child; it does not make the
        // parent a worker.
        store.record_worker_child(&parent.id, "ses_child").unwrap();

        assert_eq!(store.worker_record(&parent.id).unwrap(), None);
        assert_eq!(store.worker_record("ses_missing").unwrap(), None);
    }

    #[test]
    fn a_worker_return_is_read_once_redacted_and_idempotent() {
        let data_dir = temp_data_dir("worker-return");
        let store = SessionStore::new(&data_dir);
        let parent = store.create_session("repo_1", "Planner").unwrap();
        let worker = store.create_session("repo_worktree", "Worker").unwrap();
        let secret = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
        let record = WorkerReturn::new(
            &parent.id,
            &worker.id,
            "task_worker",
            "damaian/fix-parser",
            "/code/app/.damaian/worktrees/fix-parser",
            "complete",
            format!("I fixed the parser. Key seen: {secret}"),
        );

        assert!(
            store
                .record_worker_return(&record, &SecretScanner::default())
                .unwrap()
        );
        assert!(
            !store
                .record_worker_return(&record, &SecretScanner::default())
                .unwrap(),
            "the same worker task must not return twice"
        );

        let pending = store.pending_worker_returns(&parent.id).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].worker_session_id, worker.id);
        assert_eq!(pending[0].branch, "damaian/fix-parser");
        assert_eq!(pending[0].task_status, "complete");
        assert!(pending[0].response.contains("[REDACTED_"));
        assert!(!pending[0].response.contains(secret));

        let raw = fs::read_to_string(store.session_log_path(&parent.id)).unwrap();
        assert_eq!(raw.matches("\"eventType\":\"worker_returned\"").count(), 1);
        assert!(!raw.contains(secret), "the secret reached the parent log");
        assert!(store.pending_worker_returns(&worker.id).unwrap().is_empty());

        let before = raw.lines().count();
        let consumed = store
            .consume_worker_return_and_create_task(
                &parent.id,
                &record.return_id,
                "Continue from the result.",
                "provider",
                "model",
            )
            .unwrap()
            .expect("the return is pending");
        assert_eq!(consumed.task.status, TaskStatus::Created);
        assert_eq!(consumed.task.user_prompt, "Continue from the result.");
        assert!(store.pending_worker_returns(&parent.id).unwrap().is_empty());
        let raw = fs::read_to_string(store.session_log_path(&parent.id)).unwrap();
        assert_eq!(
            raw.lines().count(),
            before + 1,
            "consumption and task creation must be one event"
        );
        assert_eq!(
            raw.matches("\"eventType\":\"task_created\"").count(),
            0,
            "there is no separate task_created line"
        );
        assert_eq!(
            raw.matches("\"eventType\":\"worker_return_consumed\"")
                .count(),
            1
        );
        // A consumed return is still not written a second time.
        assert!(
            !store
                .record_worker_return(&record, &SecretScanner::default())
                .unwrap()
        );
        let _ = fs::remove_dir_all(data_dir);
    }

    /// Spec 100 repair: two independently constructed stores must draw from the
    /// same sidecar reservation. Neither may hand out a `seq` the other has
    /// already written.
    #[test]
    fn independently_constructed_stores_keep_seq_unique() {
        use std::sync::{Arc, Barrier};

        let data_dir = temp_data_dir("worker-return-independent-seq");
        let first = SessionStore::new(&data_dir);
        let parent = first.create_session("repo_1", "Planner").unwrap();
        let second = SessionStore::new(&data_dir);
        // Both stores are now warm in their own way and must still agree.
        first
            .append_message(&parent.id, None, "user", "first warm-up")
            .unwrap();
        second
            .append_message(&parent.id, None, "user", "second warm-up")
            .unwrap();

        // Interleave appends from the two stores.
        for index in 0..16 {
            let store = if index % 2 == 0 { &first } else { &second };
            store
                .append_message(&parent.id, None, "user", &format!("append {index}"))
                .unwrap();
        }

        let content = fs::read_to_string(first.session_log_path(&parent.id)).unwrap();
        let seqs: Vec<u64> = content
            .lines()
            .map(|line| {
                serde_json::from_str::<serde_json::Value>(line).unwrap()["seq"]
                    .as_u64()
                    .unwrap()
            })
            .collect();
        assert_eq!(seqs.len(), 19, "session_created plus every append");
        assert!(
            seqs.windows(2).all(|pair| pair[0] < pair[1]),
            "sequence numbers must strictly increase: {seqs:?}"
        );
        let unique: HashSet<u64> = seqs.iter().copied().collect();
        assert_eq!(unique.len(), seqs.len(), "sequence numbers must be unique");

        // Concurrent independent stores exercise the cross-process lock and
        // reservation itself, not only sequential interleaving.
        let store = SessionStore::new(&data_dir);
        let concurrent_parent = store.create_session("repo_1", "Concurrent").unwrap();
        let barrier = Arc::new(Barrier::new(2));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let data_dir = data_dir.clone();
                let session_id = concurrent_parent.id.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    let store = SessionStore::new(&data_dir);
                    barrier.wait();
                    for _ in 0..8 {
                        store
                            .append_message(&session_id, None, "user", "concurrent")
                            .unwrap();
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        let content = fs::read_to_string(store.session_log_path(&concurrent_parent.id)).unwrap();
        let seqs: Vec<u64> = content
            .lines()
            .map(|line| {
                serde_json::from_str::<serde_json::Value>(line).unwrap()["seq"]
                    .as_u64()
                    .unwrap()
            })
            .collect();
        assert_eq!(seqs.len(), 17);
        assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]), "{seqs:?}");
        let unique: HashSet<u64> = seqs.iter().copied().collect();
        assert_eq!(unique.len(), seqs.len(), "{seqs:?}");
        let _ = fs::remove_dir_all(data_dir);
    }

    /// Spec 100 repair: two independent stores trying to return the same worker
    /// task must write exactly one `worker_returned` event.
    #[test]
    fn concurrent_stores_return_the_same_worker_task_once() {
        use std::sync::{Arc, Barrier};

        let data_dir = temp_data_dir("worker-return-concurrent");
        let store = SessionStore::new(&data_dir);
        let parent = store.create_session("repo_1", "Planner").unwrap();
        let record = Arc::new(WorkerReturn::new(
            &parent.id,
            "ses_worker",
            "task_worker",
            "damaian/worker",
            "/code/app/.damaian/worktrees/worker",
            "complete",
            "The worker finished.",
        ));
        let barrier = Arc::new(Barrier::new(2));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let data_dir = data_dir.clone();
                let record = record.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    let store = SessionStore::new(&data_dir);
                    barrier.wait();
                    store
                        .record_worker_return(&record, &SecretScanner::default())
                        .unwrap()
                })
            })
            .collect();
        let written = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .filter(|written| *written)
            .count();
        assert_eq!(written, 1, "exactly one store may append the return");
        assert_eq!(store.pending_worker_returns(&parent.id).unwrap().len(), 1);
        let raw = fs::read_to_string(store.session_log_path(&parent.id)).unwrap();
        assert_eq!(raw.matches("\"eventType\":\"worker_returned\"").count(), 1);
        let _ = fs::remove_dir_all(data_dir);
    }

    /// Spec 100 repair: consuming a return creates its parent task and the
    /// consumed marker in one transaction, and a fresh store (a restart) sees
    /// the return gone and refuses a second consume without creating a task.
    #[test]
    fn consuming_a_worker_return_survives_a_restart_with_one_task() {
        let data_dir = temp_data_dir("worker-return-consume");
        let store = SessionStore::new(&data_dir);
        let parent = store.create_session("repo_1", "Planner").unwrap();
        let record = WorkerReturn::new(
            &parent.id,
            "ses_worker",
            "task_worker",
            "damaian/worker",
            "/code/app/.damaian/worktrees/worker",
            "complete",
            "Finished.",
        );
        store
            .record_worker_return(&record, &SecretScanner::default())
            .unwrap();
        let before = fs::read_to_string(store.session_log_path(&parent.id))
            .unwrap()
            .lines()
            .count();
        let prompt = "Continue from the worker result.";
        let consumed = store
            .consume_worker_return_and_create_task(
                &parent.id,
                &record.return_id,
                prompt,
                "provider",
                "model",
            )
            .unwrap()
            .expect("the return was pending");
        assert_eq!(consumed.task.status, TaskStatus::Created);
        assert_eq!(consumed.task.session_id, parent.id);
        assert_eq!(consumed.task.user_prompt, prompt);
        assert!(store.pending_worker_returns(&parent.id).unwrap().is_empty());

        // A new store is the state a restarted process sees: the transaction
        // is already durable, so the card stays hidden and no second task is
        // created.
        let restarted = SessionStore::new(&data_dir);
        assert!(
            restarted
                .pending_worker_returns(&parent.id)
                .unwrap()
                .is_empty()
        );
        assert!(
            restarted
                .consume_worker_return_and_create_task(
                    &parent.id,
                    &record.return_id,
                    prompt,
                    "provider",
                    "model",
                )
                .unwrap()
                .is_none(),
            "a consumed return must not be consumed twice"
        );
        let tasks = restarted.read_tasks(&parent.id).unwrap();
        assert_eq!(tasks.len(), 1, "{tasks:?}");
        assert_eq!(tasks[0].id, consumed.task.id);

        let raw = fs::read_to_string(restarted.session_log_path(&parent.id)).unwrap();
        assert_eq!(
            raw.lines().count(),
            before + 1,
            "consume-and-create must add exactly one log line"
        );
        assert_eq!(
            raw.matches("\"eventType\":\"task_created\"").count(),
            0,
            "the continuation must not write a separate task_created event"
        );
        assert_eq!(
            raw.matches("\"eventType\":\"worker_return_consumed\"")
                .count(),
            1
        );
        assert!(
            raw.contains(&format!("\"taskId\":\"{}\"", consumed.task.id)),
            "the consumed marker must name the created task"
        );
        assert!(
            raw.contains(&format!("\"userPrompt\":\"{prompt}\"")),
            "the same event must carry the complete created task"
        );
        let _ = fs::remove_dir_all(data_dir);
    }

    /// Spec 100 repair: two tabs are two independent stores. The locked
    /// consume-and-create transaction lets exactly one of them create a task.
    #[test]
    fn concurrent_stores_consume_one_worker_return_once() {
        use std::sync::{Arc, Barrier};

        let data_dir = temp_data_dir("worker-return-consume-concurrent");
        let store = SessionStore::new(&data_dir);
        let parent = store.create_session("repo_1", "Planner").unwrap();
        let record = WorkerReturn::new(
            &parent.id,
            "ses_worker",
            "task_worker",
            "damaian/worker",
            "/code/app/.damaian/worktrees/worker",
            "complete",
            "Finished.",
        );
        store
            .record_worker_return(&record, &SecretScanner::default())
            .unwrap();

        let barrier = Arc::new(Barrier::new(2));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let data_dir = data_dir.clone();
                let parent_id = parent.id.clone();
                let return_id = record.return_id.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    let store = SessionStore::new(&data_dir);
                    barrier.wait();
                    store
                        .consume_worker_return_and_create_task(
                            &parent_id,
                            &return_id,
                            "Continuation prompt.",
                            "provider",
                            "model",
                        )
                        .unwrap()
                })
            })
            .collect();
        let consumed: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect();
        assert_eq!(
            consumed.iter().filter(|result| result.is_some()).count(),
            1,
            "exactly one store may consume the return"
        );
        let tasks = store.read_tasks(&parent.id).unwrap();
        assert_eq!(tasks.len(), 1, "{tasks:?}");
        let raw = fs::read_to_string(store.session_log_path(&parent.id)).unwrap();
        assert_eq!(raw.matches("\"eventType\":\"task_created\"").count(), 0);
        assert_eq!(
            raw.matches("\"eventType\":\"worker_return_consumed\"")
                .count(),
            1
        );
        let _ = fs::remove_dir_all(data_dir);
    }

    /// Spec 100 repair: a worker finishing after its parent was deleted must
    /// report a delivery failure and must not recreate the parent log.
    #[test]
    fn a_return_to_a_deleted_parent_is_refused_without_recreating_it() {
        let data_dir = temp_data_dir("worker-return-deleted-parent");
        let store = SessionStore::new(&data_dir);
        let parent = store.create_session("repo_1", "Planner").unwrap();
        store.delete_session(&parent.id).unwrap();
        assert!(!store.session_log_path(&parent.id).exists());

        let record = WorkerReturn::new(
            &parent.id,
            "ses_worker",
            "task_worker",
            "damaian/worker",
            "/code/app/.damaian/worktrees/worker",
            "complete",
            "Finished after the parent was deleted.",
        );
        let error = store
            .record_worker_return(&record, &SecretScanner::default())
            .unwrap_err();
        assert!(
            error.to_string().contains("Unknown session"),
            "the worker must see a delivery failure: {error}"
        );
        assert!(
            !store.session_log_path(&parent.id).exists(),
            "the return must not recreate the parent JSONL"
        );
        assert!(store.read_session(&parent.id).unwrap().is_none());
        assert!(
            store.list_sessions(None).unwrap().is_empty(),
            "no ghost session may appear"
        );
        let _ = fs::remove_dir_all(data_dir);
    }

    #[test]
    fn a_parent_lists_its_worker_children() {
        let store = SessionStore::new(temp_data_dir("worker-children"));
        let parent = store.create_session("repo_1", "Planner").unwrap();
        let other = store.create_session("repo_1", "Unrelated").unwrap();

        store.record_worker_child(&parent.id, "ses_first").unwrap();
        store.record_worker_child(&parent.id, "ses_second").unwrap();

        assert_eq!(
            store.worker_children(&parent.id).unwrap(),
            vec!["ses_first".to_string(), "ses_second".to_string()]
        );
        assert!(store.worker_children(&other.id).unwrap().is_empty());
    }

    #[test]
    fn worker_sessions_are_found_by_source_repository_across_repository_ids() {
        let store = SessionStore::new(temp_data_dir("worker-by-source"));
        let first = store.create_session("repo_worktree_a", "First").unwrap();
        let second = store.create_session("repo_worktree_b", "Second").unwrap();
        let elsewhere = store
            .create_session("repo_worktree_c", "Elsewhere")
            .unwrap();
        let ordinary = store.create_session("repo_source", "Planner").unwrap();
        store
            .record_worker_spawned(
                &first.id,
                &worker_record(
                    Some(&ordinary.id),
                    "/code/app",
                    "/code/app/.damaian/worktrees/a",
                ),
            )
            .unwrap();
        store
            .record_worker_spawned(
                &second.id,
                &worker_record(None, "/code/app", "/code/app/.damaian/worktrees/b"),
            )
            .unwrap();
        store
            .record_worker_spawned(
                &elsewhere.id,
                &worker_record(None, "/code/other", "/code/other/.damaian/worktrees/c"),
            )
            .unwrap();

        let mut found: Vec<String> = store
            .worker_sessions_for_source(Path::new("/code/app"))
            .unwrap()
            .into_iter()
            .map(|session| session.id)
            .collect();
        found.sort();
        let mut expected = vec![first.id, second.id];
        expected.sort();

        assert_eq!(found, expected);
    }

    #[test]
    fn pins_are_appended_events_and_replay_newest_wins() {
        let store = SessionStore::new(temp_data_dir("pins"));
        let session = store.create_session("repo_1", "Pinned").unwrap();
        let range = |start, end| LineRange { start, end };

        store
            .add_context_pin(&session.id, "src/upload.rs", None)
            .unwrap();
        store
            .add_context_pin(&session.id, "src/upload.rs", Some(range(40, 120)))
            .unwrap();
        store
            .add_context_pin(&session.id, "tests/upload.rs", Some(range(1, 20)))
            .unwrap();
        store
            .remove_context_pin(&session.id, "tests/upload.rs", Some(range(1, 20)))
            .unwrap();
        store
            .add_context_pin(&session.id, "tests/upload.rs", Some(range(30, 50)))
            .unwrap();

        assert_eq!(
            store.context_pins(&session.id).unwrap(),
            vec![
                ContextPin {
                    path: "src/upload.rs".to_string(),
                    range: None,
                },
                ContextPin {
                    path: "src/upload.rs".to_string(),
                    range: Some(range(40, 120)),
                },
                ContextPin {
                    path: "tests/upload.rs".to_string(),
                    range: Some(range(30, 50)),
                },
            ]
        );

        let log = fs::read_to_string(store.session_log_path(&session.id)).unwrap();
        assert!(log.contains("\"eventType\":\"context_pin_added\""), "{log}");
        assert!(
            log.contains("\"eventType\":\"context_pin_removed\""),
            "{log}"
        );
    }

    #[test]
    fn clearing_pins_removes_every_earlier_pin() {
        let store = SessionStore::new(temp_data_dir("pins-clear"));
        let session = store.create_session("repo_1", "Pinned").unwrap();

        store.add_context_pin(&session.id, "a.rs", None).unwrap();
        store.add_context_pin(&session.id, "b.rs", None).unwrap();
        store.clear_context_pins(&session.id).unwrap();
        assert!(store.context_pins(&session.id).unwrap().is_empty());

        store.add_context_pin(&session.id, "c.rs", None).unwrap();
        assert_eq!(
            store
                .context_pins(&session.id)
                .unwrap()
                .into_iter()
                .map(|pin| pin.path)
                .collect::<Vec<_>>(),
            vec!["c.rs".to_string()]
        );
    }

    #[test]
    fn a_pin_round_trips_through_a_second_store_and_survives_a_rewind() {
        let data_dir = temp_data_dir("pins-restart");
        let store = SessionStore::new(&data_dir);
        let session = store.create_session("repo_1", "Pinned").unwrap();
        let pin = ContextPin {
            path: "src/a.rs".to_string(),
            range: Some(LineRange { start: 3, end: 9 }),
        };
        store
            .add_context_pin(&session.id, &pin.path, pin.range)
            .unwrap();
        // A rewind discards conversation, not the user's control of context.
        store.rewind_conversation(&session.id, 0).unwrap();

        let reopened = SessionStore::new(&data_dir);
        assert_eq!(reopened.context_pins(&session.id).unwrap(), vec![pin]);
    }

    #[test]
    fn a_restriction_replaces_and_clears() {
        let store = SessionStore::new(temp_data_dir("restriction"));
        let session = store.create_session("repo_1", "Restricted").unwrap();

        assert_eq!(store.context_restriction(&session.id).unwrap(), None);

        store
            .set_context_restriction(&session.id, &["src/a.rs".to_string()])
            .unwrap();
        store
            .set_context_restriction(&session.id, &["src/b.rs".to_string()])
            .unwrap();
        assert_eq!(
            store.context_restriction(&session.id).unwrap(),
            Some(vec!["src/b.rs".to_string()])
        );

        store.clear_context_restriction(&session.id).unwrap();
        assert_eq!(store.context_restriction(&session.id).unwrap(), None);

        store.set_context_restriction(&session.id, &[]).unwrap();
        assert_eq!(
            store.context_restriction(&session.id).unwrap(),
            Some(Vec::new()),
            "an empty restriction is a restriction, not a clear"
        );
    }

    #[test]
    fn a_line_containing_a_pin_event_name_is_not_a_pin() {
        let store = SessionStore::new(temp_data_dir("pin-substring"));
        let session = store.create_session("repo_1", "Talk").unwrap();
        store
            .append_message(
                &session.id,
                None,
                "user",
                "we should add a context_pin_added event someday",
            )
            .unwrap();

        assert!(store.context_pins(&session.id).unwrap().is_empty());
    }

    fn decided(paths: &[&str], applied: bool, hunks: &[(&str, &[&str])]) -> PatchFileDecision {
        PatchFileDecision {
            task_id: "task_1".to_string(),
            patch_id: "patch_1".to_string(),
            paths: paths.iter().map(|path| path.to_string()).collect(),
            applied,
            applied_hashes: BTreeMap::new(),
            accepted_hunks: hunks
                .iter()
                .map(|(path, ids)| {
                    (
                        path.to_string(),
                        ids.iter().map(|id| id.to_string()).collect(),
                    )
                })
                .collect(),
            automatic: false,
        }
    }

    fn superseded(paths: &[&str]) -> PatchSuperseded {
        PatchSuperseded {
            task_id: "task_1".to_string(),
            patch_id: "patch_1".to_string(),
            paths: paths.iter().map(|path| path.to_string()).collect(),
            files: Vec::new(),
        }
    }

    fn rolled_back(paths: &[&str]) -> PatchRolledBack {
        PatchRolledBack {
            task_id: "task_1".to_string(),
            patch_id: "patch_1".to_string(),
            paths: paths.iter().map(|path| path.to_string()).collect(),
        }
    }

    /// `patch_1`'s per-file states as `(path, state)`, for a patch of `paths`.
    fn patch_states(
        store: &SessionStore,
        session_id: &str,
        paths: Option<&[&str]>,
    ) -> Vec<(String, PatchFileState)> {
        let paths = paths.map(|paths| {
            paths
                .iter()
                .map(|path| path.to_string())
                .collect::<Vec<_>>()
        });
        store
            .read_patch_events(session_id)
            .unwrap()
            .file_states("patch_1", paths.as_deref())
            .into_iter()
            .map(|file| (file.path, file.state))
            .collect()
    }

    fn states(expected: &[(&str, PatchFileState)]) -> Vec<(String, PatchFileState)> {
        expected
            .iter()
            .map(|(path, state)| (path.to_string(), *state))
            .collect()
    }

    #[test]
    fn a_patch_folds_to_its_applied_and_rejected_files() {
        let store = SessionStore::new(temp_data_dir("patch-fold-mixed"));
        let session = store.create_session("repo_1", "Patch").unwrap();
        store
            .append_patch_file_decision(
                &session.id,
                &decided(&["a.rs"], true, &[("a.rs", &["hunk_0", "hunk_2"])]),
            )
            .unwrap();
        store
            .append_patch_file_decision(&session.id, &decided(&["b.rs"], false, &[]))
            .unwrap();

        let files = store
            .read_patch_events(&session.id)
            .unwrap()
            .file_states("patch_1", Some(&["a.rs".to_string(), "b.rs".to_string()]));
        assert_eq!(
            files,
            vec![
                PatchFileReview {
                    path: "a.rs".to_string(),
                    state: PatchFileState::Applied,
                    accepted_hunks: vec!["hunk_0".to_string(), "hunk_2".to_string()],
                },
                PatchFileReview {
                    path: "b.rs".to_string(),
                    state: PatchFileState::Rejected,
                    accepted_hunks: Vec::new(),
                },
            ]
        );
    }

    #[test]
    fn a_file_without_an_event_is_pending_only_while_its_patch_is_the_pending_decision() {
        let store = SessionStore::new(temp_data_dir("patch-fold-pending"));
        let session = store.create_session("repo_1", "Patch").unwrap();
        let task = store
            .create_task(&session.id, "Edit", "mock", "mock")
            .unwrap();
        store
            .await_approval(
                &task,
                &PendingApprovalRef {
                    kind: "patch".to_string(),
                    proposal_id: "patch_1".to_string(),
                },
            )
            .unwrap();
        store
            .append_patch_file_decision(&session.id, &decided(&["a.rs"], true, &[]))
            .unwrap();
        let paths: Option<&[&str]> = Some(&["a.rs", "b.rs"]);
        assert_eq!(
            patch_states(&store, &session.id, paths),
            states(&[
                ("a.rs", PatchFileState::Applied),
                ("b.rs", PatchFileState::Pending),
            ])
        );

        // A newer decision cancels the older task (spec 113), which clears the
        // link: nobody was ever asked about b.rs again.
        store
            .update_task_status(&task, TaskStatus::Cancelled, None)
            .unwrap();
        assert_eq!(
            patch_states(&store, &session.id, paths),
            states(&[
                ("a.rs", PatchFileState::Applied),
                ("b.rs", PatchFileState::Undecided),
            ])
        );
    }

    #[test]
    fn the_last_event_of_a_patch_file_wins() {
        let store = SessionStore::new(temp_data_dir("patch-fold-last"));
        let session = store.create_session("repo_1", "Patch").unwrap();
        let apply = decided(
            &["a.rs", "b.rs"],
            true,
            &[("a.rs", &["hunk_1"]), ("b.rs", &["hunk_0"])],
        );
        store
            .append_patch_file_decision(&session.id, &apply)
            .unwrap();
        store
            .append_patch_rolled_back(&session.id, &rolled_back(&["a.rs"]))
            .unwrap();
        let paths = ["a.rs".to_string(), "b.rs".to_string()];
        let files = store
            .read_patch_events(&session.id)
            .unwrap()
            .file_states("patch_1", Some(&paths));
        assert_eq!(files[0].state, PatchFileState::RolledBack);
        assert_eq!(
            files[0].accepted_hunks,
            vec!["hunk_1".to_string()],
            "what had been applied is still known after the rollback"
        );
        assert_eq!(files[1].state, PatchFileState::Applied);

        store
            .append_patch_file_decision(
                &session.id,
                &decided(&["a.rs"], true, &[("a.rs", &["hunk_0"])]),
            )
            .unwrap();
        let files = store
            .read_patch_events(&session.id)
            .unwrap()
            .file_states("patch_1", Some(&paths));
        assert_eq!(files[0].state, PatchFileState::Applied);
        assert_eq!(files[0].accepted_hunks, vec!["hunk_0".to_string()]);
    }

    /// The event names only the stale files, but the whole patch was replaced:
    /// a file left unticked is superseded too. One decided before keeps its
    /// decision, even when the event names it.
    #[test]
    fn a_superseded_patch_marks_every_file_without_an_earlier_decision() {
        let store = SessionStore::new(temp_data_dir("patch-fold-superseded"));
        let session = store.create_session("repo_1", "Patch").unwrap();
        store
            .append_patch_file_decision(&session.id, &decided(&["a.rs"], true, &[]))
            .unwrap();
        store
            .append_patch_superseded(&session.id, &superseded(&["a.rs", "b.rs"]))
            .unwrap();
        assert_eq!(
            patch_states(&store, &session.id, Some(&["a.rs", "b.rs", "unticked.rs"])),
            states(&[
                ("a.rs", PatchFileState::Applied),
                ("b.rs", PatchFileState::Superseded),
                ("unticked.rs", PatchFileState::Superseded),
            ])
        );
    }

    /// A decision written before spec 35 has no accepted hunks. That reads as
    /// "not recorded", so the file is applied and no hunk is named.
    #[test]
    fn an_old_patch_decision_without_accepted_hunks_is_applied_with_none_recorded() {
        let store = SessionStore::new(temp_data_dir("patch-fold-old"));
        let session = store.create_session("repo_1", "Patch").unwrap();
        store
            .append_session_event(
                &session.id,
                "patch_file_decided",
                r#"{"taskId":"task_1","patchId":"patch_1","paths":["a.rs"],"applied":true}"#,
            )
            .unwrap();
        assert_eq!(
            store
                .read_patch_events(&session.id)
                .unwrap()
                .file_states("patch_1", Some(&["a.rs".to_string()])),
            vec![PatchFileReview {
                path: "a.rs".to_string(),
                state: PatchFileState::Applied,
                accepted_hunks: Vec::new(),
            }]
        );
    }

    /// Without the stored patch its file list is unknown, so the events' own
    /// paths are what is left to show.
    #[test]
    fn a_patch_that_cannot_be_read_folds_to_the_paths_its_events_name() {
        let store = SessionStore::new(temp_data_dir("patch-fold-unreadable"));
        let session = store.create_session("repo_1", "Patch").unwrap();
        store
            .append_patch_file_decision(&session.id, &decided(&["b.rs", "a.rs"], true, &[]))
            .unwrap();
        store
            .append_patch_superseded(&session.id, &superseded(&["c.rs"]))
            .unwrap();
        assert_eq!(
            patch_states(&store, &session.id, None),
            states(&[
                ("b.rs", PatchFileState::Applied),
                ("a.rs", PatchFileState::Applied),
                ("c.rs", PatchFileState::Superseded),
            ])
        );
    }
}
