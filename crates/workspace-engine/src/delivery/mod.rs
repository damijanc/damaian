//! Push and pull-request delivery (spec 37). The pull-request transports are
//! in [`transport`].
//!
//! Everything before this module is local and recoverable. A push writes to a
//! shared remote and a pull request notifies people, so each is its own typed
//! act ([`ExternalWrite`]), prepared as a record under
//! `<data_dir>/delivery/<id>.json`, shown to the user, and applied once with an
//! explicit approval of exactly that record (decision D5). No variant covers
//! both acts, so an approval for one cannot satisfy the other.
//!
//! Force push is refused rather than gated (proposal §5.4): no variant can
//! express it and no argv built here contains `--force`, `--force-with-lease`,
//! `-f` or a `+` refspec. A remote branch with commits the local branch lacks is
//! refused with what diverged and how to resolve it.
//!
//! Network Git runs through [`CommandRunner`] (decision D10), the one runner
//! with a timeout, truncation and redaction, with `GIT_TERMINAL_PROMPT=0` so a
//! missing credential fails instead of waiting for input. The user's own Git
//! credentials do the rest; Damaian never reads one.
//!
//! The write is bracketed by a spec 17 side-effecting action marker on a
//! synthetic task, like a commit (decision D11). A crash between the markers
//! is an unknown external outcome; [`DeliveryEngine::inspect_push`] resolves
//! it by reading the remote, never by pushing again.

use crate::audit::AuditLog;
use crate::branch::{BranchEngine, BranchRecord};
use crate::cancel::CancelToken;
use crate::checkpoint::run_user_git;
use crate::command_purpose::CommandPurpose;
use crate::command_runner::{
    CommandExecution, CommandRunOptions, CommandRunner, CommandTermination,
};
use crate::commit::shell_quote;
use crate::config::Config;
use crate::error::{ClientError, Result};
use crate::git_service::{BranchInfo, GitHubRepo, GitService, parse_github_remote};
use crate::hash::{create_id, now_millis};
use crate::mode::SessionMode;
use crate::secret_scanner::SecretScanner;
use crate::session::{SessionStore, TaskStatus};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

mod pull_request;
mod status;
mod transport;

pub use pull_request::{
    ChangeArea, NO_CHECKS_RUN, PullRequestDraft, PullRequestInputs, PullRequestInspection,
    PullRequestOutcome, PullRequestPreparation, PullRequestRequest, RemoteAccess,
};

pub use status::DeliveryStatus;

pub use transport::{
    GhPullRequestTransport, MCP_CREATE_PULL_REQUEST_TOOL, MCP_LIST_PULL_REQUESTS_TOOL,
    McpPullRequestTransport, McpTokenLookup, PullRequestPayload, PullRequestTransport,
    PullRequestTransportError, ReportedPullRequest, TransportContext, TransportSelection,
    gh_create_args, gh_list_args, pull_request_link,
};

/// The action marker a push is bracketed by (spec 17).
pub const GIT_PUSH_ACTION: &str = "git_push";
/// The action marker a pull-request creation is bracketed by (spec 17).
pub const PULL_REQUEST_CREATE_ACTION: &str = "pull_request_create";

/// Where a pull request is created and searched for (proposal §5.2). Chosen
/// when the pull request is prepared and never changed for that record, so
/// recovery searches where the write went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PullRequestTransportKind {
    /// A GitHub MCP server named by `pull_request_mcp_server` in user config.
    #[serde(rename_all = "camelCase")]
    Mcp { server: String },
    /// The user's own `gh`, signed in with its own credentials.
    Gh,
}

/// One variant per externally visible act (proposal §5.1). No variant covers
/// both, so a granted approval cannot satisfy the other step.
///
/// There is no `force` field: §5.4 has nothing to approve. A push names full
/// refs on both sides, so its refspec always starts with `refs/heads/` and
/// can never carry a leading `+`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ExternalWrite {
    #[serde(rename_all = "camelCase")]
    PushBranch {
        remote: String,
        local_ref: String,
        remote_ref: String,
        local_oid: String,
        /// `<abbrev> <subject>` per commit the card shows, newest first,
        /// redacted. Commit bodies are never read.
        commits: Vec<String>,
        set_upstream: bool,
    },
    #[serde(rename_all = "camelCase")]
    CreatePullRequest {
        transport: PullRequestTransportKind,
        repository: GitHubRepo,
        base: String,
        head: String,
        head_oid: String,
        title: String,
        body_sha256: String,
        body_bytes: usize,
        draft: bool,
    },
}

impl ExternalWrite {
    /// The spec 17 action marker for this act.
    pub fn action(&self) -> &'static str {
        match self {
            Self::PushBranch { .. } => GIT_PUSH_ACTION,
            Self::CreatePullRequest { .. } => PULL_REQUEST_CREATE_ACTION,
        }
    }

    /// The approval value the apply route requires for this act (`"push"` or
    /// `"pull_request"`), so the HTTP layer cannot accept one for the other.
    pub fn approval_value(&self) -> &'static str {
        match self {
            Self::PushBranch { .. } => "push",
            Self::CreatePullRequest { .. } => "pull_request",
        }
    }
}

/// Why a base branch was offered (proposal §5.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum BaseEvidence {
    /// The user named it.
    UserStated,
    /// A spec 36 branch record created the head branch from this one.
    #[serde(rename_all = "camelCase")]
    BranchRecord {
        prepare_id: String,
        start_point: String,
    },
    /// `refs/remotes/<remote>/HEAD` points at it.
    #[serde(rename_all = "camelCase")]
    RemoteDefault { remote: String },
}

/// The base branch, or the question that replaces it. There is no default:
/// `Ask` is the answer whenever the evidence is missing or disagrees
/// (requirement 5, decision D6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum BaseResolution {
    /// Pre-selected, still confirmable by the user.
    #[serde(rename_all = "camelCase")]
    Resolved {
        base: String,
        evidence: Vec<BaseEvidence>,
    },
    /// No usable evidence, or evidence that disagrees. `candidates` lists the
    /// disagreeing evidence first, then the remote's other branches.
    #[serde(rename_all = "camelCase")]
    Ask { candidates: Vec<String> },
}

impl BaseResolution {
    pub fn base(&self) -> Option<&str> {
        match self {
            Self::Resolved { base, .. } => Some(base),
            Self::Ask { .. } => None,
        }
    }
}

/// What a push preparation tells the dialog. A refusal is a value with a code
/// and a reason, never a silent no-op.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushPreparation {
    /// Set when a record was saved: a push that can be applied, or one the
    /// remote already has (`already_pushed`), which a pull request can name.
    pub prepare_id: Option<String>,
    pub repository_root: String,
    pub session_id: String,
    pub branch: Option<String>,
    pub remote: Option<String>,
    pub repository: Option<GitHubRepo>,
    /// The exact act the push approval must name.
    pub write: Option<ExternalWrite>,
    pub base: Option<BaseResolution>,
    /// The remote branch's commit as `git ls-remote` reported it; `None` when
    /// the branch does not exist on the remote yet.
    pub remote_oid: Option<String>,
    /// The remote already has the local commit, so there is nothing to push.
    pub already_pushed: bool,
    pub refusal_code: Option<String>,
    pub refusal: Option<String>,
    pub can_apply: bool,
}

/// The durable record behind a preparation. Recovery reads it to say what a
/// dangling marker was doing; the apply compares the approved act with it and
/// consumes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryRecord {
    pub prepare_id: String,
    pub repository_root: String,
    pub session_id: String,
    /// The synthetic task the marker belongs to.
    #[serde(default)]
    pub task_id: Option<String>,
    pub write: ExternalWrite,
    pub repository: GitHubRepo,
    /// The remote's URL at preparation. The apply refuses if it changed.
    pub remote_url: String,
    #[serde(default)]
    pub base: Option<BaseResolution>,
    /// The remote branch's commit at preparation, `None` when it was absent.
    #[serde(default)]
    pub remote_oid_at_prepare: Option<String>,
    /// A push: `prepared`, `applying`, `pushed`, `already_pushed`, `refused`
    /// (the transport reported its head protected) or `failed`. A pull
    /// request: `prepared`, `applying`, `created`, `existing` (an open one
    /// turned up before the apply), `not_created` (recovery found none) or
    /// `failed`. Only `prepared` can be applied; `applying` is written before
    /// the write starts, so a repeated request cannot start a second one.
    pub state: String,
    pub prepared_at_ms: u128,
    #[serde(default)]
    pub applied_at_ms: Option<u128>,
    /// Every network Git command actually run for the apply, as it ran.
    #[serde(default)]
    pub git_commands: Vec<String>,
    /// Why the apply failed, redacted.
    #[serde(default)]
    pub failure: Option<String>,
    /// A pull request's push record: its apply refuses unless that push
    /// finished and the remote head is still at `head_oid` (§5.1).
    #[serde(default)]
    pub depends_on: Option<String>,
    /// A pull request's composed draft, as preparation wrote it. The apply
    /// sends the text the user approved, which may differ.
    #[serde(default)]
    pub pull_request_draft: Option<PullRequestDraft>,
    /// The pull requests from this head into this base that already existed
    /// at preparation, by number. Recovery's duplicate search leaves them out,
    /// so an old closed pull request is never adopted as this one.
    #[serde(default)]
    pub known_pull_requests: Vec<u64>,
    /// The pull request the transport reported creating, or the one recovery
    /// adopted. The transport's claim, redacted (requirement 10).
    #[serde(default)]
    pub pull_request: Option<ReportedPullRequest>,
}

/// A push that completed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushOutcome {
    pub prepare_id: String,
    pub write: ExternalWrite,
    pub git_commands: Vec<String>,
    /// Git's porcelain report, redacted.
    pub report: String,
}

/// A read of a push record against the remote now. It never pushes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushInspection {
    pub prepare_id: String,
    pub state: String,
    /// `landed`, `not_landed`, `other_ref_state`, or `check_failed` when the
    /// remote could not be read (the outcome then stays unknown).
    pub outcome: String,
    pub remote: String,
    pub remote_ref: String,
    pub expected_oid: String,
    pub actual_oid: Option<String>,
    pub message: String,
}

/// Why a delivery act did not happen, as a value the shell can branch on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryError {
    /// A policy, state or approval refusal, checked before anything ran.
    Refused { code: &'static str, message: String },
    /// An engine operation failed. The remote may or may not have changed;
    /// the record and the inspection say what it actually shows.
    Engine(String),
}

impl DeliveryError {
    fn refused(code: &'static str, message: impl Into<String>) -> Self {
        Self::Refused {
            code,
            message: message.into(),
        }
    }

    /// The stable code the HTTP layer returns beside the message.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Refused { code, .. } => code,
            Self::Engine(_) => "delivery_engine_error",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Refused { message, .. } | Self::Engine(message) => message.clone(),
        }
    }
}

impl From<ClientError> for DeliveryError {
    fn from(error: ClientError) -> Self {
        Self::Engine(error.to_string())
    }
}

/// A refusal found while preparing: the code is stable, the message is shown.
struct Refusal {
    code: &'static str,
    message: String,
}

impl Refusal {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// The remote side of a push, as preparation resolved it.
struct RemoteTarget {
    remote: String,
    url: String,
    repository: GitHubRepo,
}

/// Prepares, applies and inspects spec 37's external writes.
#[derive(Debug, Clone)]
pub struct DeliveryEngine {
    config: Config,
    audit_log: AuditLog,
    scanner: SecretScanner,
    session_store: SessionStore,
    command_runner: CommandRunner,
    git: GitService,
    branch: BranchEngine,
    /// The `gh` the pull-request transport runs ([`Self::with_gh_program`]).
    gh_program: String,
}

impl DeliveryEngine {
    pub fn new(
        config: Config,
        audit_log: AuditLog,
        scanner: SecretScanner,
        session_store: SessionStore,
        command_runner: CommandRunner,
        git: GitService,
        branch: BranchEngine,
    ) -> Self {
        Self {
            config,
            audit_log,
            scanner,
            session_store,
            command_runner,
            git,
            branch,
            gh_program: "gh".to_string(),
        }
    }

    /// Runs `program` instead of the `gh` on the shell's `PATH`. For tests: a
    /// login shell's profile can put the real `gh` ahead of a test directory
    /// on `PATH`, so a fake must be named, not found.
    pub fn with_gh_program(mut self, program: impl Into<String>) -> Self {
        self.gh_program = program.into();
        self
    }

    /// Prepare pushing the current branch to its remote.
    ///
    /// `requested_base` is the base the user named, if any; otherwise it is
    /// resolved from evidence ([`Self::resolve_base`]) and may come back as a
    /// question. The push itself does not need a base: it decides which
    /// commits the card lists and which branch the head may not be.
    ///
    /// Refused outside Code mode, with `allow_remote_writes` off, on a detached
    /// `HEAD`, during a Git operation, for a non-github.com remote, when the
    /// head is the base or the remote's default branch, and when the remote
    /// branch has commits the local branch lacks. When the remote already has
    /// the local commit, an `already_pushed` record is saved and nothing can be
    /// applied.
    pub fn prepare_push(
        &self,
        root: impl AsRef<Path>,
        session_id: &str,
        requested_base: Option<&str>,
    ) -> Result<PushPreparation> {
        let root = root.as_ref();
        let mut preparation = PushPreparation {
            prepare_id: None,
            repository_root: root.to_string_lossy().to_string(),
            session_id: session_id.to_string(),
            branch: None,
            remote: None,
            repository: None,
            write: None,
            base: None,
            remote_oid: None,
            already_pushed: false,
            refusal_code: None,
            refusal: None,
            can_apply: false,
        };
        if let Some(refusal) = self.policy_refusal(session_id)? {
            return self.refused_preparation(preparation, refusal);
        }
        let info = match self.git.branch_info(root) {
            Ok(info) => info,
            Err(ClientError::InvalidInput(_)) => {
                return self.refused_preparation(
                    preparation,
                    Refusal::new(
                        "push_not_a_repository",
                        "This folder is not a Git repository.",
                    ),
                );
            }
            Err(error) => return Err(error),
        };
        let branch = match head_refusal(&info) {
            Ok(branch) => branch,
            Err(refusal) => return self.refused_preparation(preparation, refusal),
        };
        preparation.branch = Some(branch.clone());
        let target = match self.remote_target(root, &branch)? {
            Ok(target) => target,
            Err(refusal) => return self.refused_preparation(preparation, refusal),
        };
        preparation.remote = Some(target.remote.clone());
        preparation.repository = Some(target.repository.clone());
        let base = match requested_base {
            Some(base) => match self.validate_base_name(root, base) {
                Ok(()) => BaseResolution::Resolved {
                    base: base.to_string(),
                    evidence: vec![BaseEvidence::UserStated],
                },
                Err(refusal) => return self.refused_preparation(preparation, refusal),
            },
            None => self.resolve_base(root, &branch, &target.remote)?,
        };
        preparation.base = Some(base.clone());
        if let Some(refusal) = self.target_refusal(root, &branch, &target.remote, &base)? {
            return self.refused_preparation(preparation, refusal);
        }
        let Some(local_oid) = info.head_oid.clone() else {
            return self.refused_preparation(
                preparation,
                Refusal::new(
                    "push_no_commits",
                    "This branch has no commits yet. Commit something before pushing.",
                ),
            );
        };
        let remote_ref = format!("refs/heads/{branch}");
        let remote_oid =
            match self.ls_remote(root, &target.remote, &remote_ref, None, &CancelToken::new()) {
                Ok(oid) => oid,
                Err(message) => {
                    return self.refused_preparation(
                        preparation,
                        Refusal::new(
                            "push_remote_unreadable",
                            format!(
                                "Damaian could not read `{}` on `{}`, so it cannot tell whether \
                                 pushing is safe: {message}",
                                branch, target.remote
                            ),
                        ),
                    );
                }
            };
        preparation.remote_oid = remote_oid.clone();
        if let Some(remote_oid) = &remote_oid
            && *remote_oid != local_oid
            && !self.is_ancestor(root, remote_oid, &local_oid)
        {
            return self.refused_preparation(
                preparation,
                diverged_refusal(&target.remote, &branch, Some(remote_oid), &local_oid),
            );
        }
        let already_pushed = remote_oid.as_deref() == Some(local_oid.as_str());
        let commits = self.commits_to_show(root, &branch, &target.remote, &base)?;
        let write = ExternalWrite::PushBranch {
            remote: target.remote.clone(),
            local_ref: format!("refs/heads/{branch}"),
            remote_ref,
            local_oid,
            commits,
            set_upstream: info.upstream.is_none(),
        };
        let record = DeliveryRecord {
            prepare_id: create_id("push"),
            repository_root: root.to_string_lossy().to_string(),
            session_id: session_id.to_string(),
            task_id: None,
            write: write.clone(),
            repository: target.repository.clone(),
            remote_url: target.url.clone(),
            base: Some(base),
            remote_oid_at_prepare: remote_oid,
            state: if already_pushed {
                "already_pushed"
            } else {
                "prepared"
            }
            .to_string(),
            prepared_at_ms: now_millis(),
            applied_at_ms: None,
            git_commands: Vec::new(),
            failure: None,
            depends_on: None,
            pull_request_draft: None,
            known_pull_requests: Vec::new(),
            pull_request: None,
        };
        self.save_record(&record)?;
        self.audit_push(
            "git_push_prepared",
            &record,
            None,
            if already_pushed {
                "already_pushed"
            } else {
                "prepared"
            },
        )?;
        preparation.prepare_id = Some(record.prepare_id.clone());
        preparation.write = Some(write);
        preparation.already_pushed = already_pushed;
        preparation.can_apply = !already_pushed;
        Ok(preparation)
    }

    /// Resolve the base branch for `head` from evidence only (proposal §5.3,
    /// decision D6): the newest spec 36 record that created `head`, then
    /// `git symbolic-ref refs/remotes/<remote>/HEAD`. Spec 36's
    /// `default_branch_rev`, with its `main`/`master`/merge-base fallbacks, is
    /// deliberately not used: those are guesses. Missing or disagreeing
    /// evidence is a question.
    pub fn resolve_base(
        &self,
        root: impl AsRef<Path>,
        head: &str,
        remote: &str,
    ) -> Result<BaseResolution> {
        let root = root.as_ref();
        let from_record = self
            .branch
            .created_branch_record(root, head)?
            .and_then(|record| {
                let branch = self.start_point_branch(root, &record, remote)?;
                (branch != head).then(|| {
                    (
                        branch,
                        BaseEvidence::BranchRecord {
                            prepare_id: record.prepare_id.clone(),
                            start_point: record.start_point.clone().unwrap_or_default(),
                        },
                    )
                })
            });
        let remote_default = self
            .remote_default_branch(root, remote)?
            .filter(|branch| branch != head);
        let resolution = match (from_record, remote_default) {
            (Some((recorded, record_evidence)), Some(default)) if recorded == default => {
                BaseResolution::Resolved {
                    base: recorded,
                    evidence: vec![
                        record_evidence,
                        BaseEvidence::RemoteDefault {
                            remote: remote.to_string(),
                        },
                    ],
                }
            }
            (Some((recorded, _)), Some(default)) => BaseResolution::Ask {
                candidates: self.base_candidates(root, head, remote, &[recorded, default])?,
            },
            (Some((recorded, record_evidence)), None) => BaseResolution::Resolved {
                base: recorded,
                evidence: vec![record_evidence],
            },
            (None, Some(default)) => BaseResolution::Resolved {
                base: default,
                evidence: vec![BaseEvidence::RemoteDefault {
                    remote: remote.to_string(),
                }],
            },
            (None, None) => BaseResolution::Ask {
                candidates: self.base_candidates(root, head, remote, &[])?,
            },
        };
        Ok(resolution)
    }

    /// Apply a prepared push. `approved` must be the record's exact
    /// [`ExternalWrite::PushBranch`]; a pull-request approval, a different
    /// push, or a record already applied is refused before Git runs.
    ///
    /// The preparation's preconditions are re-checked because the branch, the
    /// remote or the policy can change after the review. A remote that moved
    /// to commits the local branch lacks is reported as diverged.
    pub fn push(
        &self,
        prepare_id: &str,
        approved: &ExternalWrite,
        approved_by: &str,
        cancel: &CancelToken,
    ) -> std::result::Result<PushOutcome, DeliveryError> {
        let mut record = self.load_record(prepare_id).map_err(DeliveryError::from)?;
        let ExternalWrite::PushBranch {
            remote,
            local_ref,
            remote_ref,
            local_oid,
            ..
        } = record.write.clone()
        else {
            return Err(self.refuse_apply(
                &record,
                "push_approval_mismatch",
                "That record is not a push. Nothing ran.",
            ));
        };
        if !matches!(approved, ExternalWrite::PushBranch { .. }) {
            return Err(self.refuse_apply(
                &record,
                "push_approval_mismatch",
                "That approval is for a different act than a push. Nothing ran; approve the \
                 prepared push itself.",
            ));
        }
        if record.state != "prepared" {
            let message = match record.state.as_str() {
                "already_pushed" => {
                    "The remote already had this commit when it was prepared; there is nothing to \
                     push."
                }
                "pushed" => "This push was already applied. Nothing ran.",
                _ => "That push preparation is no longer current. Prepare it again.",
            };
            return Err(self.refuse_apply(&record, "push_not_prepared", message));
        }
        if record.write != *approved {
            return Err(self.refuse_apply(
                &record,
                "push_approval_mismatch",
                "That approval names a different push. Nothing ran; approve the prepared push.",
            ));
        }
        if let Some(refusal) = self
            .policy_refusal(&record.session_id)
            .map_err(DeliveryError::from)?
        {
            return Err(self.refuse_apply(&record, refusal.code, refusal.message));
        }
        let root = PathBuf::from(&record.repository_root);
        let branch = local_ref
            .strip_prefix("refs/heads/")
            .unwrap_or(&local_ref)
            .to_string();
        if let Some(refusal) = self
            .apply_state_refusal(&root, &record, &branch, &remote, &local_ref, &local_oid)
            .map_err(DeliveryError::from)?
        {
            return Err(self.refuse_apply(&record, refusal.code, refusal.message));
        }
        match self.ls_remote(&root, &remote, &remote_ref, None, cancel) {
            Ok(now) if now == record.remote_oid_at_prepare => {}
            Ok(Some(now)) if now == local_oid => {
                return Err(self.refuse_apply(
                    &record,
                    "push_already_on_remote",
                    format!(
                        "`{branch}` on `{remote}` is already at {local_oid}. Nothing ran; prepare \
                         again to continue from there."
                    ),
                ));
            }
            Ok(now) => {
                let refusal = if now
                    .as_deref()
                    .is_some_and(|now| !self.is_ancestor(&root, now, &local_oid))
                {
                    diverged_refusal(&remote, &branch, now.as_deref(), &local_oid)
                } else {
                    Refusal::new(
                        "push_remote_moved",
                        format!(
                            "`{branch}` on `{remote}` moved since you reviewed this push. Nothing \
                             ran; prepare it again."
                        ),
                    )
                };
                return Err(self.refuse_apply(&record, refusal.code, refusal.message));
            }
            Err(message) => {
                return Err(self.refuse_apply(
                    &record,
                    "push_remote_unreadable",
                    format!(
                        "Damaian could not read `{remote}` before pushing: {message}. Nothing ran."
                    ),
                ));
            }
        }

        // The durable marker exists before the first write, so a crash between
        // the pair classifies as an unknown external outcome (spec 17).
        let task = self
            .session_store
            .create_task(
                &record.session_id,
                "",
                &self.config.model_provider,
                &self.config.model_name,
            )
            .map_err(DeliveryError::from)?;
        let task = self
            .session_store
            .update_task_status(&task, TaskStatus::RunningTool, None)
            .map_err(DeliveryError::from)?;
        let marker = self
            .session_store
            .start_action(&task, GIT_PUSH_ACTION, &record.prepare_id, true)
            .map_err(DeliveryError::from)?;
        record.task_id = Some(task.id.clone());
        record.state = "applying".to_string();
        if let Err(error) = self.save_record(&record) {
            let _ = self.session_store.finish_action(marker, "failed");
            let _ = self.session_store.update_task_status(
                &task,
                TaskStatus::Failed,
                Some(&error.to_string()),
            );
            return Err(DeliveryError::Engine(format!(
                "The push preparation could not be marked as applying: {error}. Nothing ran."
            )));
        }
        let args = push_args(&record.write).ok_or_else(|| {
            DeliveryError::Engine("The prepared push has no command. Nothing ran.".to_string())
        })?;
        let command = git_command_line(&root, &args);
        record.git_commands.push(command.clone());
        let execution = self.run_network_git(&root, &command, Some(&task.id), "git push", cancel);
        let failure = match &execution {
            Ok(execution)
                if execution.termination == CommandTermination::Exited
                    && execution.exit_code == Some(0) =>
            {
                None
            }
            Ok(execution) => Some(push_failure_message(
                execution, &remote, &branch, &local_oid,
            )),
            Err(error) => Some(format!("git push could not run: {error}")),
        };
        match failure {
            None => {
                let report = execution
                    .map(|execution| execution.stdout)
                    .unwrap_or_default();
                record.state = "pushed".to_string();
                record.applied_at_ms = Some(now_millis());
                let _ = self.save_record(&record);
                let _ = self.session_store.finish_action(marker, "ok");
                let _ = self
                    .session_store
                    .update_task_status(&task, TaskStatus::Complete, None);
                self.audit_push("git_pushed", &record, Some(approved_by), "ok")
                    .map_err(DeliveryError::from)?;
                Ok(PushOutcome {
                    prepare_id: record.prepare_id.clone(),
                    write: record.write.clone(),
                    git_commands: record.git_commands.clone(),
                    report,
                })
            }
            Some(message) => {
                let message = self.scanner.redact(&message).text;
                record.state = "failed".to_string();
                record.failure = Some(message.clone());
                let _ = self.save_record(&record);
                let _ = self.session_store.finish_action(marker, "failed");
                let _ = self.session_store.update_task_status(
                    &task,
                    TaskStatus::Failed,
                    Some(&message),
                );
                let _ = self.audit_push("git_push_failed", &record, Some(approved_by), "failed");
                Err(DeliveryError::Engine(format!(
                    "{message} Damaian does not retry a push automatically; check the remote \
                     before preparing it again."
                )))
            }
        }
    }

    /// Compare a push record with the remote now (proposal §5.5). It never
    /// pushes: `landed` means the remote branch is at the recorded commit,
    /// `not_landed` that it is still where it was at preparation, and
    /// `other_ref_state` that it is somewhere this record did not expect.
    pub fn inspect_push(&self, prepare_id: &str) -> Result<PushInspection> {
        let record = self.load_record(prepare_id)?;
        let ExternalWrite::PushBranch {
            remote,
            remote_ref,
            local_oid,
            ..
        } = &record.write
        else {
            return Err(ClientError::InvalidInput(format!(
                "Delivery record {prepare_id} is not a push."
            )));
        };
        let root = PathBuf::from(&record.repository_root);
        let (outcome, actual, message) =
            match self.ls_remote(&root, remote, remote_ref, None, &CancelToken::new()) {
                Ok(Some(actual)) if actual == *local_oid => (
                    "landed",
                    Some(actual),
                    format!("{remote_ref} on `{remote}` is at {local_oid}; the push landed."),
                ),
                Ok(actual) if actual == record.remote_oid_at_prepare => {
                    let message = match &actual {
                        Some(oid) => format!(
                            "{remote_ref} on `{remote}` is still at {oid}; the push did not land."
                        ),
                        None => format!(
                            "{remote_ref} does not exist on `{remote}`; the push did not land."
                        ),
                    };
                    ("not_landed", actual, message)
                }
                Ok(actual) => {
                    let message = match &actual {
                        Some(oid) => format!(
                            "{remote_ref} on `{remote}` is at {oid}; this record expected \
                             {local_oid}."
                        ),
                        None => format!(
                            "{remote_ref} no longer exists on `{remote}`; this record expected \
                             {local_oid}."
                        ),
                    };
                    ("other_ref_state", actual, message)
                }
                Err(error) => (
                    "check_failed",
                    None,
                    format!(
                        "Damaian could not read `{remote}`, so the push's outcome is still \
                         unknown: {error}. Check with `git ls-remote {remote} {remote_ref}` in \
                         your terminal."
                    ),
                ),
            };
        Ok(PushInspection {
            prepare_id: record.prepare_id.clone(),
            state: record.state.clone(),
            outcome: outcome.to_string(),
            remote: remote.clone(),
            remote_ref: remote_ref.clone(),
            expected_oid: local_oid.clone(),
            actual_oid: actual,
            message: self.scanner.redact(&message).text,
        })
    }

    /// Load a delivery record, for the shell after a restart and for recovery.
    pub fn load_record(&self, prepare_id: &str) -> Result<DeliveryRecord> {
        let content = fs::read_to_string(self.record_path(prepare_id)?)?;
        serde_json::from_str(&content).map_err(|error| {
            ClientError::Io(format!(
                "Delivery record {prepare_id} is unreadable: {error}"
            ))
        })
    }

    /// The mode and capability gate, checked at preparation and again at
    /// apply (requirement 15).
    fn policy_refusal(&self, session_id: &str) -> Result<Option<Refusal>> {
        if self.session_store.read_session(session_id)?.is_none() {
            return Ok(Some(Refusal::new(
                "delivery_unknown_session",
                "Unknown session. Open a session before pushing.",
            )));
        }
        let mode = self.session_store.session_mode(session_id);
        if mode != SessionMode::Code {
            return Ok(Some(Refusal::new(
                "delivery_not_code_mode",
                format!(
                    "Pushing and pull requests are available in Code mode only. This session is \
                     in {} mode.",
                    mode.label()
                ),
            )));
        }
        if !self.config.profile_capabilities().allow_remote_writes {
            return Ok(Some(Refusal::new(
                "delivery_remote_writes_off",
                "The permission profile does not allow writing to a remote \
                 (allow_remote_writes=false). Switching mode will not allow it.",
            )));
        }
        Ok(None)
    }

    /// The branch's configured remote, or `origin`, and its URL, which must be
    /// a github.com repository (requirement 8).
    fn remote_target(
        &self,
        root: &Path,
        branch: &str,
    ) -> Result<std::result::Result<RemoteTarget, Refusal>> {
        let remote = self
            .git_line(
                root,
                &["config", "--get", &format!("branch.{branch}.remote")],
            )?
            .filter(|remote| remote != ".")
            .unwrap_or_else(|| "origin".to_string());
        // The name comes from the repository's own config and becomes an argv
        // element, so a name Git would read as an option (`--force`,
        // `--receive-pack=…`) is refused before anything runs (§5.4).
        if let Some(refusal) = invalid_remote_refusal(root, &remote) {
            return Ok(Err(refusal));
        }
        let Some(url) =
            self.git_line(root, &["config", "--get", &format!("remote.{remote}.url")])?
        else {
            return Ok(Err(Refusal::new(
                "push_no_remote",
                format!("This repository has no remote named `{remote}`. Add one before pushing."),
            )));
        };
        let Some(repository) = parse_github_remote(&url) else {
            return Ok(Err(Refusal::new(
                "push_unsupported_remote",
                format!(
                    "`{remote}` is not a github.com repository. Damaian pushes and opens pull \
                     requests only for github.com remotes."
                ),
            )));
        };
        Ok(Ok(RemoteTarget {
            remote,
            url,
            repository,
        }))
    }

    /// The head may never be the base or the remote's default branch
    /// (requirement 6).
    fn target_refusal(
        &self,
        root: &Path,
        branch: &str,
        remote: &str,
        base: &BaseResolution,
    ) -> Result<Option<Refusal>> {
        if base.base() == Some(branch) {
            return Ok(Some(Refusal::new(
                "push_head_is_base",
                format!(
                    "`{branch}` is the base branch. Create a branch for this work and push that \
                     instead."
                ),
            )));
        }
        if self.remote_default_branch(root, remote)?.as_deref() == Some(branch) {
            return Ok(Some(Refusal::new(
                "push_head_is_default",
                format!(
                    "`{branch}` is `{remote}`'s default branch. Damaian does not push to it; \
                     create a branch for this work and push that instead."
                ),
            )));
        }
        Ok(None)
    }

    /// Re-check at apply what preparation checked: the branch still points
    /// where the approval says, no Git operation is in progress, the remote is
    /// the same repository, and the head is still not the default branch.
    fn apply_state_refusal(
        &self,
        root: &Path,
        record: &DeliveryRecord,
        branch: &str,
        remote: &str,
        local_ref: &str,
        local_oid: &str,
    ) -> Result<Option<Refusal>> {
        let info = match self.git.branch_info(root) {
            Ok(info) => info,
            Err(ClientError::InvalidInput(_)) => {
                return Ok(Some(Refusal::new(
                    "push_not_a_repository",
                    "This folder is no longer a Git repository. Nothing ran.",
                )));
            }
            Err(error) => return Err(error),
        };
        if let Some(operation) = &info.in_progress_operation {
            return Ok(Some(Refusal::new(
                "push_git_state",
                format!(
                    "A Git operation is in progress ({operation}). Nothing ran; finish or abort it \
                     and prepare again."
                ),
            )));
        }
        let actual = self.git_line(root, &["rev-parse", "--verify", "-q", local_ref])?;
        if actual.as_deref() != Some(local_oid) {
            return Ok(Some(Refusal::new(
                "push_branch_moved",
                format!(
                    "`{branch}` moved since you reviewed this push. Nothing ran; prepare it again."
                ),
            )));
        }
        if let Some(refusal) = invalid_remote_refusal(root, remote) {
            return Ok(Some(refusal));
        }
        let url = self.git_line(root, &["config", "--get", &format!("remote.{remote}.url")])?;
        if url.as_deref() != Some(record.remote_url.as_str()) {
            return Ok(Some(Refusal::new(
                "push_remote_changed",
                format!(
                    "`{remote}` points somewhere else since you reviewed this push. Nothing ran; \
                     prepare it again."
                ),
            )));
        }
        if self.remote_default_branch(root, remote)?.as_deref() == Some(branch) {
            return Ok(Some(Refusal::new(
                "push_head_is_default",
                format!("`{branch}` is now `{remote}`'s default branch. Nothing ran."),
            )));
        }
        Ok(None)
    }

    /// A user-stated base must be a valid branch name; it is still the user's
    /// choice, so nothing else about it is second-guessed here.
    fn validate_base_name(&self, root: &Path, base: &str) -> std::result::Result<(), Refusal> {
        // `check_branch_name` leaves a leading `-` to its caller: Git would
        // read it as an option.
        if base.starts_with('-') || base.contains('@') {
            return Err(Refusal::new(
                "push_invalid_base",
                format!("`{base}` is not a valid base branch name."),
            ));
        }
        let check = self.git.check_branch_name(root, base);
        match check {
            Ok(check) if check.valid => Ok(()),
            Ok(check) => Err(Refusal::new(
                "push_invalid_base",
                check
                    .reason
                    .unwrap_or_else(|| format!("`{base}` is not a valid branch name.")),
            )),
            Err(error) => Err(Refusal::new("push_invalid_base", error.to_string())),
        }
    }

    /// The branch a spec 36 record's start point names: the branch `HEAD` was
    /// on when the start point was `HEAD`, a local branch, or a remote-tracking
    /// branch of `remote`. A bare commit names no branch and is no evidence.
    fn start_point_branch(
        &self,
        root: &Path,
        record: &BranchRecord,
        remote: &str,
    ) -> Option<String> {
        let start = record.start_point.as_deref().unwrap_or("HEAD");
        if start == "HEAD" {
            return record.info.current.clone();
        }
        if let Some(branch) = start.strip_prefix("refs/heads/") {
            return Some(branch.to_string());
        }
        let remote_prefix = format!("refs/remotes/{remote}/");
        if let Some(branch) = start.strip_prefix(&remote_prefix) {
            return Some(branch.to_string());
        }
        if let Some(branch) = start.strip_prefix(&format!("{remote}/"))
            && self.ref_exists(root, &format!("{remote_prefix}{branch}"))
        {
            return Some(branch.to_string());
        }
        self.ref_exists(root, &format!("refs/heads/{start}"))
            .then(|| start.to_string())
    }

    /// `refs/remotes/<remote>/HEAD`'s target branch. Only this counts as the
    /// remote's default (proposal §5.3); `None` when it is unset.
    fn remote_default_branch(&self, root: &Path, remote: &str) -> Result<Option<String>> {
        let prefix = format!("refs/remotes/{remote}/");
        Ok(self
            .git_line(root, &["symbolic-ref", "-q", &format!("{prefix}HEAD")])?
            .and_then(|target| target.strip_prefix(&prefix).map(str::to_string))
            .filter(|branch| !branch.is_empty()))
    }

    /// The question's options: the disagreeing evidence first, then the
    /// remote's other branches, without the head itself.
    fn base_candidates(
        &self,
        root: &Path,
        head: &str,
        remote: &str,
        first: &[String],
    ) -> Result<Vec<String>> {
        let prefix = format!("refs/remotes/{remote}/");
        let listed = self
            .git_text(root, &["for-each-ref", "--format=%(refname)", &prefix])?
            .unwrap_or_default();
        let mut candidates: Vec<String> = Vec::new();
        let remote_branches = listed
            .lines()
            .filter_map(|line| line.trim().strip_prefix(&prefix))
            .map(str::to_string);
        for candidate in first.iter().cloned().chain(remote_branches) {
            if candidate != head && candidate != "HEAD" && !candidates.contains(&candidate) {
                candidates.push(candidate);
            }
        }
        Ok(candidates)
    }

    /// The commits the card lists: those ahead of the base when it is known,
    /// otherwise those the remote does not have on any branch.
    fn commits_to_show(
        &self,
        root: &Path,
        branch: &str,
        remote: &str,
        base: &BaseResolution,
    ) -> Result<Vec<String>> {
        let local = format!("refs/heads/{branch}");
        let base_ref = base.base().and_then(|base| {
            [
                format!("refs/remotes/{remote}/{base}"),
                format!("refs/heads/{base}"),
            ]
            .into_iter()
            .find(|reference| self.ref_exists(root, reference))
        });
        let remotes = format!("--remotes={remote}");
        let args: Vec<&str> = match &base_ref {
            Some(base_ref) => vec!["log", "--format=%h %s", &local, "--not", base_ref],
            None => vec!["log", "--format=%h %s", &local, "--not", &remotes],
        };
        Ok(self
            .git_text(root, &args)?
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(|line| self.scanner.redact(line).text)
            .collect())
    }

    /// `git ls-remote <remote> <ref>`: the remote branch's commit, `None`
    /// when it does not exist, or why the remote could not be read.
    fn ls_remote(
        &self,
        root: &Path,
        remote: &str,
        reference: &str,
        task_id: Option<&str>,
        cancel: &CancelToken,
    ) -> std::result::Result<Option<String>, String> {
        let args = vec![
            "ls-remote".to_string(),
            "--refs".to_string(),
            // Options end here, so the remote can never be read as one.
            "--".to_string(),
            remote.to_string(),
            reference.to_string(),
        ];
        let command = git_command_line(root, &args);
        let execution = self
            .run_network_git(root, &command, task_id, "git ls-remote", cancel)
            .map_err(|error| error.to_string())?;
        match execution.termination {
            CommandTermination::Exited if execution.exit_code == Some(0) => {}
            CommandTermination::TimedOut => {
                return Err("the remote did not answer before the command timeout".to_string());
            }
            CommandTermination::Cancelled => return Err("the check was stopped".to_string()),
            CommandTermination::Exited => {
                return Err(first_line_or(
                    &execution.stderr,
                    "git ls-remote failed without a message",
                ));
            }
        }
        for line in execution.stdout.lines() {
            let mut fields = line.split_whitespace();
            let (Some(oid), Some(name)) = (fields.next(), fields.next()) else {
                continue;
            };
            if name == reference {
                if !is_object_id(oid) {
                    return Err(format!(
                        "git ls-remote reported an unreadable commit: {oid}"
                    ));
                }
                return Ok(Some(oid.to_string()));
            }
        }
        Ok(None)
    }

    fn run_network_git(
        &self,
        root: &Path,
        command: &str,
        task_id: Option<&str>,
        reason: &str,
        cancel: &CancelToken,
    ) -> Result<CommandExecution> {
        let mut on_output = |_chunk: &str| {};
        self.command_runner.run_at_with_env(
            command,
            root,
            root,
            reason,
            CommandRunOptions {
                // The user approved the record this command was built from;
                // a preparation's `ls-remote` is a read the user asked for.
                approved: true,
                approved_by: Some("delivery"),
                task_id,
                cancel,
                on_output: &mut on_output,
                purpose: CommandPurpose::Other,
            },
            &[("GIT_TERMINAL_PROMPT", "0".to_string())],
        )
    }

    fn is_ancestor(&self, root: &Path, ancestor: &str, descendant: &str) -> bool {
        run_user_git(root, &["merge-base", "--is-ancestor", ancestor, descendant]).is_ok()
    }

    fn ref_exists(&self, root: &Path, reference: &str) -> bool {
        run_user_git(root, &["show-ref", "--verify", "-q", reference]).is_ok()
    }

    /// A local Git read's trimmed first line, `None` when Git printed
    /// nothing or failed (an unset key, a missing ref).
    fn git_line(&self, root: &Path, args: &[&str]) -> Result<Option<String>> {
        Ok(self
            .git_text(root, args)?
            .and_then(|text| text.lines().next().map(|line| line.trim().to_string()))
            .filter(|line| !line.is_empty()))
    }

    fn git_text(&self, root: &Path, args: &[&str]) -> Result<Option<String>> {
        match run_user_git(root, args) {
            Ok(output) => Ok(Some(String::from_utf8_lossy(&output).to_string())),
            Err(_) => Ok(None),
        }
    }

    fn refused_preparation(
        &self,
        mut preparation: PushPreparation,
        refusal: Refusal,
    ) -> Result<PushPreparation> {
        self.audit_log.record(
            "git_push_refused",
            &[
                ("actor", "user".to_string()),
                ("sessionId", preparation.session_id.clone()),
                ("stage", "prepare".to_string()),
                ("branch", preparation.branch.clone().unwrap_or_default()),
                ("remote", preparation.remote.clone().unwrap_or_default()),
                ("reason", refusal.code.to_string()),
                ("detail", refusal.message.clone()),
                ("outcome", "refused".to_string()),
            ],
        )?;
        preparation.refusal_code = Some(refusal.code.to_string());
        preparation.refusal = Some(refusal.message);
        preparation.can_apply = false;
        Ok(preparation)
    }

    fn refuse_apply(
        &self,
        record: &DeliveryRecord,
        code: &'static str,
        message: impl Into<String>,
    ) -> DeliveryError {
        let message = message.into();
        let (remote, local_ref) = match &record.write {
            ExternalWrite::PushBranch {
                remote, local_ref, ..
            } => (remote.clone(), local_ref.clone()),
            ExternalWrite::CreatePullRequest { head, .. } => (String::new(), head.clone()),
        };
        let _ = self.audit_log.record(
            "git_push_refused",
            &[
                ("actor", "user".to_string()),
                ("sessionId", record.session_id.clone()),
                ("prepareId", record.prepare_id.clone()),
                ("stage", "apply".to_string()),
                ("remote", remote),
                ("localRef", local_ref),
                ("reason", code.to_string()),
                ("detail", message.clone()),
                ("outcome", "refused".to_string()),
            ],
        );
        DeliveryError::refused(code, message)
    }

    /// Remote, refs and OIDs; never commit subjects or bodies (requirement 17).
    fn audit_push(
        &self,
        event: &str,
        record: &DeliveryRecord,
        approved_by: Option<&str>,
        outcome: &str,
    ) -> Result<()> {
        let ExternalWrite::PushBranch {
            remote,
            local_ref,
            remote_ref,
            local_oid,
            commits,
            set_upstream,
        } = &record.write
        else {
            return Ok(());
        };
        let mut fields = vec![
            ("actor", "user".to_string()),
            ("sessionId", record.session_id.clone()),
            ("prepareId", record.prepare_id.clone()),
            ("remote", remote.clone()),
            (
                "repository",
                format!("{}/{}", record.repository.owner(), record.repository.name()),
            ),
            ("localRef", local_ref.clone()),
            ("remoteRef", remote_ref.clone()),
            ("localOid", local_oid.clone()),
            (
                "remoteOidBefore",
                record.remote_oid_at_prepare.clone().unwrap_or_default(),
            ),
            ("commits", commits.len().to_string()),
            ("setUpstream", set_upstream.to_string()),
            (
                "base",
                record
                    .base
                    .as_ref()
                    .and_then(BaseResolution::base)
                    .unwrap_or_default()
                    .to_string(),
            ),
            ("outcome", outcome.to_string()),
        ];
        if let Some(approved_by) = approved_by {
            fields.push(("approvedBy", approved_by.to_string()));
        }
        if let Some(failure) = &record.failure {
            fields.push(("detail", failure.clone()));
        }
        self.audit_log.record(event, &fields)?;
        Ok(())
    }

    fn record_path(&self, prepare_id: &str) -> Result<PathBuf> {
        validate_prepare_id(prepare_id)?;
        Ok(self
            .config
            .data_dir
            .join("delivery")
            .join(format!("{prepare_id}.json")))
    }

    fn save_record(&self, record: &DeliveryRecord) -> Result<()> {
        let path = self.record_path(&record.prepare_id)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let content = serde_json::to_string_pretty(record)
            .map_err(|error| ClientError::Io(format!("delivery record serialization: {error}")))?;
        fs::write(path, content)?;
        Ok(())
    }
}

/// The head must be a named branch with no Git operation in progress
/// (requirement 6).
fn head_refusal(info: &BranchInfo) -> std::result::Result<String, Refusal> {
    if let Some(operation) = &info.in_progress_operation {
        return Err(Refusal::new(
            "push_git_state",
            format!(
                "A Git operation is in progress ({operation}). Finish or abort it before pushing."
            ),
        ));
    }
    if info.detached {
        return Err(Refusal::new(
            "push_detached_head",
            "HEAD is detached. Switch to the branch you want to push.",
        ));
    }
    info.current.clone().ok_or_else(|| {
        Refusal::new(
            "push_detached_head",
            "HEAD is not on a branch. Switch to the branch you want to push.",
        )
    })
}

fn diverged_refusal(
    remote: &str,
    branch: &str,
    remote_oid: Option<&str>,
    local_oid: &str,
) -> Refusal {
    Refusal::new(
        "push_diverged",
        format!(
            "`{branch}` on `{remote}` has commits your local `{branch}` does not (remote at {}, \
             local at {local_oid}). Damaian never force-pushes: pull or rebase onto \
             `{remote}/{branch}` in your terminal, then prepare the push again.",
            remote_oid.unwrap_or("an unknown commit"),
        ),
    )
}

/// What a non-zero `git push` means for the user. A rejected non-fast-forward
/// gets the diverged explanation (proposal §5.4); anything else reports Git's
/// own words, redacted by the runner.
fn push_failure_message(
    execution: &CommandExecution,
    remote: &str,
    branch: &str,
    local_oid: &str,
) -> String {
    match execution.termination {
        CommandTermination::TimedOut => {
            return "git push did not finish before the command timeout, so it may or may not \
                    have reached the remote. Check whether it landed before doing anything else."
                .to_string();
        }
        CommandTermination::Cancelled => {
            return "git push was stopped, so it may or may not have reached the remote. Check \
                    whether it landed before doing anything else."
                .to_string();
        }
        CommandTermination::Exited => {}
    }
    let rejected = execution.stdout.lines().any(|line| {
        line.starts_with('!') && (line.contains("non-fast-forward") || line.contains("fetch first"))
    }) || execution.stderr.contains("non-fast-forward")
        || execution.stderr.contains("fetch first");
    if rejected {
        return diverged_refusal(remote, branch, None, local_oid).message;
    }
    let detail = first_line_or(&execution.stderr, "git push failed without a message");
    format!("git push failed: {detail}")
}

/// The argv of a push, after `git -C <root>`. `None` for a pull request.
///
/// `push --porcelain <remote> refs/heads/<b>:refs/heads/<b>`, with
/// `--set-upstream` when the branch has none. Nothing else is ever added:
/// there is no force form to build.
pub fn push_args(write: &ExternalWrite) -> Option<Vec<String>> {
    let ExternalWrite::PushBranch {
        remote,
        local_ref,
        remote_ref,
        set_upstream,
        ..
    } = write
    else {
        return None;
    };
    let mut args = vec!["push".to_string(), "--porcelain".to_string()];
    if *set_upstream {
        args.push("--set-upstream".to_string());
    }
    // Options end here: the remote comes from repository config and must
    // never be parsed as one, whatever preparation already checked.
    args.push("--".to_string());
    args.push(remote.clone());
    args.push(format!("{local_ref}:{remote_ref}"));
    Some(args)
}

fn git_command_line(root: &Path, args: &[String]) -> String {
    let mut command = format!("git -C {}", shell_quote(&root.to_string_lossy()));
    for arg in args {
        command.push(' ');
        command.push_str(&shell_quote(arg));
    }
    command
}

fn first_line_or(text: &str, fallback: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or(fallback)
        .to_string()
}

/// A remote name Git would accept for `git remote add` and that cannot be read
/// as an option: no leading `-`, and `refs/remotes/<name>/x` a valid ref name
/// (Git's own `valid_remote_name` rule). `check-ref-format` alone accepts
/// `refs/remotes/--force/x`, so the leading dash is checked here.
fn invalid_remote_refusal(root: &Path, remote: &str) -> Option<Refusal> {
    let valid = !remote.is_empty()
        && !remote.starts_with('-')
        && !remote.chars().any(|c| c.is_whitespace() || c.is_control())
        && run_user_git(
            root,
            &["check-ref-format", &format!("refs/remotes/{remote}/x")],
        )
        .is_ok();
    (!valid).then(|| {
        Refusal::new(
            "push_invalid_remote",
            format!(
                "The branch's remote is configured as `{remote}`, which is not a valid remote \
                 name. Nothing ran; fix `branch.<name>.remote` in your Git config."
            ),
        )
    })
}

fn is_object_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn validate_prepare_id(prepare_id: &str) -> Result<()> {
    let valid = !prepare_id.is_empty()
        && prepare_id.len() <= 160
        && prepare_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    if valid {
        Ok(())
    } else {
        Err(ClientError::InvalidInput(format!(
            "Invalid delivery preparation id: {prepare_id}"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push(remote: &str, branch: &str, set_upstream: bool) -> ExternalWrite {
        ExternalWrite::PushBranch {
            remote: remote.to_string(),
            local_ref: format!("refs/heads/{branch}"),
            remote_ref: format!("refs/heads/{branch}"),
            local_oid: "a".repeat(40),
            commits: Vec::new(),
            set_upstream,
        }
    }

    /// Requirement 7 by construction: the push variant has exactly these
    /// fields. Adding one (a `force` flag, say) stops this pattern compiling,
    /// so the change has to come through here and §5.4.
    #[test]
    fn a_push_cannot_express_force() {
        let ExternalWrite::PushBranch {
            remote: _,
            local_ref: _,
            remote_ref: _,
            local_oid: _,
            commits: _,
            set_upstream: _,
        } = push("origin", "feature", true)
        else {
            panic!("a push");
        };
    }

    #[test]
    fn no_built_push_argv_contains_a_force_form() {
        for (remote, branch, upstream) in [
            ("origin", "feature", true),
            ("origin", "feature", false),
            ("upstream", "+plus", true),
            ("origin", "f", false),
            ("origin", "fix/force-with-lease", true),
            // Preparation refuses these names; the argv is still safe without
            // that check, because they arrive after `--`.
            ("--force", "feature", true),
            ("--receive-pack=evil", "feature", false),
        ] {
            let args = push_args(&push(remote, branch, upstream)).unwrap();
            let separator = args
                .iter()
                .position(|arg| arg == "--")
                .expect("options end before the remote");
            assert_eq!(
                &args[separator + 1..],
                [
                    remote.to_string(),
                    format!("refs/heads/{branch}:refs/heads/{branch}")
                ]
            );
            for arg in &args[..separator] {
                assert!(
                    !matches!(arg.as_str(), "--force" | "-f" | "--force-if-includes")
                        && !arg.starts_with("--force-with-lease")
                        && !arg.starts_with('+'),
                    "{args:?}"
                );
            }
            let refspec = args.last().unwrap();
            assert!(refspec.starts_with("refs/heads/"), "{refspec}");
            assert_eq!(args[0], "push");
            assert_eq!(args.contains(&"--set-upstream".to_string()), upstream);
        }
    }

    #[test]
    fn a_pull_request_has_no_push_argv_and_its_own_approval_value() {
        let request = ExternalWrite::CreatePullRequest {
            transport: PullRequestTransportKind::Gh,
            repository: parse_github_remote("https://github.com/acme/widget").unwrap(),
            base: "main".to_string(),
            head: "feature".to_string(),
            head_oid: "a".repeat(40),
            title: "Title".to_string(),
            body_sha256: "b".repeat(64),
            body_bytes: 10,
            draft: false,
        };
        assert_eq!(push_args(&request), None);
        assert_eq!(request.approval_value(), "pull_request");
        assert_eq!(push("origin", "x", false).approval_value(), "push");
        assert_ne!(request.action(), push("origin", "x", false).action());
        let json = serde_json::to_string(&request).unwrap();
        let back: ExternalWrite = serde_json::from_str(&json).unwrap();
        assert_eq!(back, request);
    }

    #[test]
    fn a_stored_repository_is_validated_when_read_back() {
        let bad = r#"{"kind":"createPullRequest","transport":{"kind":"gh"},
            "repository":{"owner":"acme","name":"../etc"},"base":"main","head":"f",
            "headOid":"a","title":"t","bodySha256":"b","bodyBytes":1,"draft":false}"#;
        assert!(serde_json::from_str::<ExternalWrite>(bad).is_err());
    }

    #[test]
    fn prepare_ids_cannot_name_a_path() {
        assert!(validate_prepare_id("push_18a_2_3").is_ok());
        assert!(validate_prepare_id("../push").is_err());
        assert!(validate_prepare_id("").is_err());
    }
}
