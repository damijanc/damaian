//! Commit preparation: Damaian's first write to a user's Git repository.
//!
//! See `docs/specs/35_commit_preparation/proposal.md` and its `context.md`.
//! The module's whole reason for existing is that a commit is the one action
//! where being approximately right is unsafe:
//!
//! - **The user's staging area is theirs.** No tree is ever built from
//!   `.git/index`: every tree goes through a private `GIT_INDEX_FILE`, so a
//!   failure before the ref moves leaves the repository as it was. After the
//!   ref moves, the committed paths' entries in the real index are updated to
//!   match the new `HEAD` — only where the user has not staged anything else
//!   there, and exactly as `git commit --only` leaves them. Leaving them stale
//!   would make the user's next plain `git commit` revert the commit.
//! - **The preview is redacted; the commit is not.** The prepared record stores
//!   each candidate's exact blob identity, and `commit` recomputes it. A file
//!   that changed after review refuses the commit, so there is no window in
//!   which the approved preview and the committed bytes differ.
//! - **A repository's hooks are its own.** `commit-tree` runs none of them, so
//!   they are executed explicitly, in Git's order, with the private index in
//!   their environment. No `--no-verify`, no skip flag.
//! - **A commit is a capability.** Code mode, a profile that permits
//!   `allow_git_commits`, and a typed per-commit approval.

use crate::audit::AuditLog;
use crate::cancel::CancelToken;
use crate::checkpoint::{CheckpointOrigin, CheckpointStore};
use crate::command_purpose::CommandPurpose;
use crate::command_runner::{CommandRunOptions, CommandRunner};
use crate::config::Config;
use crate::diff::diff_file;
use crate::error::{ClientError, Result};
use crate::git_service::{DiffOptions, GitFileStatus, GitService};
use crate::hash::{create_id, now_millis, repository_id_for_root};
use crate::mode::SessionMode;
use crate::patch_engine::GeneratedSecretWarning;
use crate::path_policy::PathPolicy;
use crate::plan::TaskPlan;
use crate::secret_scanner::SecretScanner;
use crate::session::{ChangeEvent, SessionStore, TaskStatus};
use crate::verification::{VerificationReport, fold_verification};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// The hooks Git itself would run for a commit, in its order. `prepare-commit-msg`
/// is included because a repository that uses it expects it to run even though
/// `commit-tree` skips it (proposal §5.5 lists it; context §3 D4 runs it).
pub const GIT_COMMIT_HOOKS: [&str; 4] = [
    "pre-commit",
    "prepare-commit-msg",
    "commit-msg",
    "post-commit",
];

/// Where a candidate came from. The label the user reads is [`CommitCandidate::label`];
/// this is the machine-readable form the UI and tests branch on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitCandidateSource {
    /// Damaian applied it and the file is still exactly as Damaian left it.
    AcceptedPatch,
    /// Damaian wrote it by itself, and the user has not opened the review of
    /// it yet (spec 128). The file is still exactly as Damaian left it.
    ChangedByDamaian,
    /// Damaian applied it, then the file was edited by hand or another tool.
    AcceptedThenEdited,
    /// An approved command changed it (from the session's checkpoint).
    CommandEffect,
    /// A patch Damaian applied whose acceptance predates the decision record.
    DamaianChange,
    /// Present in `git status` and unknown to this session.
    External,
    /// Untracked and unknown to this session.
    Untracked,
    /// The working tree has an unresolved conflict at this path.
    Conflict,
    /// A submodule or a nested repository. Writing its gitlink from the
    /// working tree is not something this spec implements, so it is shown and
    /// can never be selected.
    Unsupported,
}

impl CommitCandidateSource {
    /// Whether this source is part of the commit's candidate set by default.
    fn selected_by_default(self) -> bool {
        matches!(self, Self::AcceptedPatch | Self::ChangedByDamaian)
    }

    fn label(self) -> &'static str {
        match self {
            Self::AcceptedPatch => "Accepted change",
            Self::ChangedByDamaian => "Changed by Damaian",
            Self::AcceptedThenEdited => {
                "Damaian changed this file, then it was edited by hand — not selected"
            }
            Self::CommandEffect => "Changed by an approved command — not selected",
            Self::DamaianChange => {
                "Damaian changed this file, but the session has no acceptance record — not selected"
            }
            Self::External => "Changed outside Damaian — not selected",
            Self::Untracked => "Untracked file — not selected",
            Self::Conflict => "Unresolved conflict — resolve it before committing",
            Self::Unsupported => {
                "Submodule or nested repository — not supported, so it cannot be committed"
            }
        }
    }
}

/// One path the commit dialog can show, with the exact bytes on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitCandidate {
    pub path: String,
    /// `added`, `modified` or `deleted`, as the commit will express it.
    pub status: String,
    pub source: CommitCandidateSource,
    pub label: String,
    pub selected_by_default: bool,
    /// Git's object id for the exact bytes on disk, or `None` for a deletion.
    /// Compared again at commit time; a mismatch is the redacted-preview trap's
    /// guard.
    pub blob_oid: Option<String>,
    /// SHA-256 of the exact bytes, when they were readable. This is what the
    /// session's applied hash records; `blob_oid` is Git's identity for the
    /// same bytes.
    pub content_sha256: Option<String>,
    /// `100644`, `100755` or `120000`; `None` for a deletion.
    pub mode: Option<String>,
    pub size: u64,
    /// True when the file was too large to scan for secrets, so the override
    /// is required even though no finding was produced.
    pub unscanned: bool,
    /// Categories and counts only — never matched text.
    pub secret_warnings: Vec<GeneratedSecretWarning>,
    /// The redacted diff for this path, for display. The commit never uses it.
    pub diff: String,
    /// The hunk ids the user accepted for this path, when recorded.
    pub accepted_hunks: Vec<String>,
    /// The source path of a rename. Selecting this path without also selecting
    /// the source deletion is refused, because committing only the new path
    /// would leave the old one behind (spec 35 §5.3).
    #[serde(default)]
    pub renamed_from: Option<String>,
    /// The target of a rename, on the synthesized source deletion. The pair
    /// moves together.
    #[serde(default)]
    pub renamed_to: Option<String>,
    /// The source path of a copy. A copy leaves its source in place, so there
    /// is no deletion to carry.
    #[serde(default)]
    pub copied_from: Option<String>,
}

/// One Git hook as the preparation reports it. The body is never summarised:
/// a confident description of arbitrary code is exactly the kind of claim that
/// would be wrong at the worst moment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHookInfo {
    pub name: String,
    pub path: String,
    pub exists: bool,
    pub executable: bool,
    pub size: u64,
    /// A content identity for the hook file (Git's blob id), so a same-size
    /// edit between the report and the commit is still a change. `None` when
    /// no file is there.
    #[serde(default)]
    pub content_hash: Option<String>,
    pub interpreter: Option<String>,
    /// Whether Damaian would run it: exists, is a file and has an execute bit.
    pub runs: bool,
    /// Why it will not run, when it exists but Git would skip it.
    pub skipped_reason: Option<String>,
}

/// The hooks a commit would trigger, and where they came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHookReport {
    pub directory: String,
    /// `"core.hooksPath"` or `"default"`.
    pub source: String,
    pub hooks: Vec<GitHookInfo>,
}

impl Default for GitHookReport {
    fn default() -> Self {
        Self {
            directory: String::new(),
            source: "default".to_string(),
            hooks: Vec::new(),
        }
    }
}

/// What #23's verification loop last said about the files being committed,
/// reduced to what a commit card needs. Staleness is decided against the bytes
/// on disk now, not against what was checked earlier.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitVerification {
    pub due: bool,
    pub passed: Vec<String>,
    pub failed: Vec<String>,
    pub skipped: Vec<String>,
    pub stale: Vec<String>,
    pub summary: String,
}

/// A prepared commit. The record behind it is durable, so a restart can still
/// commit what the user reviewed or explain why it cannot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitPreparation {
    pub prepare_id: String,
    pub repository_root: String,
    pub session_id: String,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub candidates: Vec<CommitCandidate>,
    pub hooks: GitHookReport,
    pub message: String,
    pub verification: CommitVerification,
    /// Why this commit cannot be created, in words a person reads. Empty when
    /// it can.
    pub refusals: Vec<String>,
    pub can_commit: bool,
    pub selected_count: usize,
    /// Always true today: the diff is redacted for display while the commit
    /// contains the real bytes. Sent explicitly so the UI cannot forget to say
    /// so.
    pub diff_redacted: bool,
}

/// The cheap answer the repo bar asks for: is there anything to commit, and
/// can this session commit it?
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitStatus {
    pub candidate_count: usize,
    pub selected_count: usize,
    pub can_commit: bool,
    pub refusal: Option<String>,
}

/// The approval. Owned strings because it crosses the shell boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitRequest {
    pub session_id: String,
    pub prepare_id: String,
    pub selected_paths: Vec<String>,
    pub message: String,
    pub allow_generated_secrets: bool,
    pub approved_by: String,
}

/// What happened to one hook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitHookOutcome {
    pub name: String,
    pub outcome: String,
    pub exit_code: Option<i32>,
    pub termination: String,
    /// Already truncated and redacted by `CommandRunner`.
    pub stdout: String,
    pub stderr: String,
}

/// A created commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitOutcome {
    pub commit_sha: String,
    pub branch: String,
    pub message: String,
    pub path_count: usize,
    pub hunk_count: usize,
    pub hook_outcomes: Vec<CommitHookOutcome>,
    /// Non-fatal problems, such as a failing `post-commit` hook. The commit
    /// exists; pretending it did not would be worse.
    pub warnings: Vec<String>,
    pub generated_secret_override: bool,
}

/// Why a commit did not happen, as a value the shell can branch on instead of
/// parsing prose. Every variant means the ref did not move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitError {
    /// A policy or state refusal, checked before anything was written.
    Refused { code: &'static str, message: String },
    /// A hook exited non-zero. `pre-commit`, `prepare-commit-msg` and
    /// `commit-msg` abort; `post-commit` does not and is a warning instead.
    HookFailed {
        name: String,
        exit_code: Option<i32>,
        termination: String,
        stdout: String,
        stderr: String,
    },
    /// `prepare-commit-msg` or `commit-msg` changed the approved message.
    /// Nothing was created; the user reviews the final text and approves again.
    MessageRewritten { message: String },
    /// An engine operation failed (an IO or git error). The ref did not move.
    Engine(String),
}

impl CommitError {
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
            Self::HookFailed { .. } => "commit_hook_failed",
            Self::MessageRewritten { .. } => "commit_message_rewritten",
            Self::Engine(_) => "commit_engine_error",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Refused { message, .. } => message.clone(),
            Self::HookFailed {
                name,
                exit_code,
                termination,
                stdout,
                stderr,
            } => {
                let code = exit_code
                    .map(|code| format!("exit code {code}"))
                    .unwrap_or_else(|| termination.clone());
                let detail = [stdout.trim(), stderr.trim()]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                if detail.is_empty() {
                    format!("The {name} hook failed ({code}). Nothing was committed.")
                } else {
                    format!("The {name} hook failed ({code}). Nothing was committed.\n{detail}")
                }
            }
            Self::MessageRewritten { .. } => {
                "A commit-message hook rewrote the message. Review the new text and commit \
                 again; nothing was committed."
                    .to_string()
            }
            Self::Engine(message) => message.clone(),
        }
    }
}

impl From<ClientError> for CommitError {
    fn from(error: ClientError) -> Self {
        Self::Engine(error.to_string())
    }
}

/// The durable record behind a preparation. Recovery reads it to say what a
/// dangling `commit` action was doing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitRecord {
    pub prepare_id: String,
    pub repository_root: String,
    pub session_id: String,
    /// The synthetic task the marker belongs to. `None` for a record written
    /// before markers existed.
    #[serde(default)]
    pub task_id: Option<String>,
    /// The paths the user actually approved, which may be a subset of the
    /// candidates.
    #[serde(default)]
    pub selected_paths: Vec<String>,
    pub branch: Option<String>,
    pub expected_old: Option<String>,
    pub candidates: Vec<CommitCandidate>,
    pub hooks: GitHookReport,
    pub message: String,
    pub verification: CommitVerification,
    pub prepared_at_ms: u128,
    /// `prepared`, `created` or `failed`.
    pub state: String,
    pub prepared_commit: Option<String>,
    pub head_after: Option<String>,
    pub hook_outcomes: Vec<CommitHookOutcome>,
    pub generated_secret_override: bool,
    pub hunk_count: usize,
}

#[derive(Debug, Clone)]
pub struct CommitEngine {
    config: Config,
    audit_log: AuditLog,
    scanner: SecretScanner,
    path_policy: PathPolicy,
    session_store: SessionStore,
    checkpoint_store: CheckpointStore,
    git: GitService,
    command_runner: CommandRunner,
}

struct GitState {
    branch: Option<String>,
    head: Option<String>,
    refusal: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct IndexEntry {
    mode: String,
    oid: String,
}

#[derive(Debug, Clone)]
struct BlobInfo {
    oid: String,
    mode: String,
    size: u64,
    symlink: bool,
    /// SHA-256 of the bytes, when they were read for the secret check. `None`
    /// for a file past `max_file_bytes`, which cannot then be matched against
    /// the applied hash a decision recorded.
    content_sha256: Option<String>,
}

impl CommitEngine {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config: Config,
        audit_log: AuditLog,
        scanner: SecretScanner,
        path_policy: PathPolicy,
        session_store: SessionStore,
        checkpoint_store: CheckpointStore,
        git: GitService,
        command_runner: CommandRunner,
    ) -> Self {
        Self {
            config,
            audit_log,
            scanner,
            path_policy,
            session_store,
            checkpoint_store,
            git,
            command_runner,
        }
    }

    /// The repo bar's question, without the diffs, hooks or secret scans a
    /// preparation needs.
    pub fn status(&self, root: impl AsRef<Path>, session_id: &str) -> Result<CommitStatus> {
        let root = root.as_ref();
        let refusal = self.refusal(root, session_id)?;
        let candidates = self.candidates(root, session_id)?;
        let selected = candidates
            .iter()
            .filter(|candidate| candidate.selected_by_default)
            .count();
        Ok(CommitStatus {
            candidate_count: candidates.len(),
            selected_count: selected,
            can_commit: refusal.is_none() && selected > 0,
            refusal,
        })
    }

    /// The full preparation. Writes only Damaian's own record under
    /// `<data_dir>/commits/`; the repository, index and working tree are read.
    pub fn prepare(&self, root: impl AsRef<Path>, session_id: &str) -> Result<CommitPreparation> {
        let root = root.as_ref();
        let state = self.git_state(root)?;
        let refusal = self.refusal_from_state(root, session_id, &state)?;
        let mut candidates = self.candidates(root, session_id)?;
        for candidate in &mut candidates {
            candidate.diff = if candidate.source == CommitCandidateSource::Unsupported {
                "[Submodule or nested repository: no file diff is available.]\n".to_string()
            } else {
                self.diff_for(
                    root,
                    &candidate.path,
                    &candidate.status,
                    state.head.is_some(),
                )?
            };
        }
        let selected_paths = candidates
            .iter()
            .filter(|candidate| candidate.selected_by_default)
            .map(|candidate| candidate.path.clone())
            .collect::<Vec<_>>();
        let selected_count = selected_paths.len();
        let message = self.suggest_message(session_id, &selected_paths);
        let hooks = self.hook_report(root)?;
        let verification = self.verification(root, session_id, &candidates)?;
        let prepare_id = create_id("commit");
        let can_commit = refusal.is_none() && selected_count > 0;
        let preparation = CommitPreparation {
            prepare_id: prepare_id.clone(),
            repository_root: root.to_string_lossy().to_string(),
            session_id: session_id.to_string(),
            branch: state.branch.clone(),
            head: state.head.clone(),
            candidates: candidates.clone(),
            hooks: hooks.clone(),
            message,
            verification: verification.clone(),
            refusals: refusal.into_iter().collect(),
            can_commit,
            selected_count,
            diff_redacted: true,
        };
        let record = CommitRecord {
            prepare_id: prepare_id.clone(),
            repository_root: root.to_string_lossy().to_string(),
            session_id: session_id.to_string(),
            task_id: None,
            selected_paths: Vec::new(),
            branch: state.branch,
            expected_old: state.head,
            candidates,
            hooks,
            message: preparation.message.clone(),
            verification,
            prepared_at_ms: now_millis(),
            state: "prepared".to_string(),
            prepared_commit: None,
            head_after: None,
            hook_outcomes: Vec::new(),
            generated_secret_override: false,
            hunk_count: 0,
        };
        self.save_record(&record)?;
        self.audit_log.record(
            "commit_prepared",
            &[
                ("actor", "user".to_string()),
                ("sessionId", session_id.to_string()),
                ("prepareId", prepare_id),
                ("head", record.expected_old.clone().unwrap_or_default()),
                ("candidateCount", record.candidates.len().to_string()),
                (
                    "selectedCount",
                    record
                        .candidates
                        .iter()
                        .filter(|candidate| candidate.selected_by_default)
                        .count()
                        .to_string(),
                ),
                (
                    "secretWarningCount",
                    record
                        .candidates
                        .iter()
                        .filter(|candidate| !candidate.secret_warnings.is_empty())
                        .count()
                        .to_string(),
                ),
                (
                    "hookCount",
                    record
                        .hooks
                        .hooks
                        .iter()
                        .filter(|hook| hook.runs)
                        .count()
                        .to_string(),
                ),
                ("canCommit", can_commit.to_string()),
            ],
        )?;
        Ok(preparation)
    }

    /// Load a prepared record. The shell uses this after a restart and the
    /// recovery sweep uses it for a dangling action.
    pub fn load_record(&self, prepare_id: &str) -> Result<CommitRecord> {
        validate_prepare_id(prepare_id)?;
        let content = fs::read_to_string(self.record_path(prepare_id))?;
        serde_json::from_str(&content).map_err(|error| {
            ClientError::Io(format!("Commit record {prepare_id} is unreadable: {error}"))
        })
    }

    /// Create the commit. Everything before `update-ref` is a refusal with
    /// nothing written; a failure after it is reported as a created commit,
    /// because that is what happened.
    pub fn commit(
        &self,
        root: impl AsRef<Path>,
        request: &CommitRequest,
        cancel: &CancelToken,
    ) -> std::result::Result<CommitOutcome, CommitError> {
        let root = root.as_ref();
        if let Some(refusal) = self.refusal(root, &request.session_id)? {
            return Err(CommitError::refused("commit_not_allowed", refusal));
        }
        if validate_prepare_id(&request.prepare_id).is_err() {
            // The id names both a record file and a directory this module
            // deletes, so `../` is refused before it reaches either.
            return Err(CommitError::refused(
                "commit_not_prepared",
                "That is not a commit preparation this session created.",
            ));
        }
        let mut record = self
            .load_record(&request.prepare_id)
            .map_err(CommitError::from)?;
        if record.session_id != request.session_id {
            return Err(CommitError::refused(
                "commit_not_prepared",
                "That preparation belongs to a different session.",
            ));
        }
        let prepared_root = Path::new(&record.repository_root);
        if fs::canonicalize(prepared_root).ok() != fs::canonicalize(root).ok() {
            return Err(CommitError::refused(
                "commit_not_prepared",
                "That preparation belongs to a different repository.",
            ));
        }
        if record.state != "prepared" {
            return Err(CommitError::refused(
                "commit_not_prepared",
                "That commit preparation is no longer current. Prepare it again.",
            ));
        }
        let selected = self.selected_candidates(&record, &request.selected_paths)?;
        for candidate in &selected {
            // A symlink's blob is its target string; the commit never reads the
            // target, so containment is judged on the link path rather than on
            // where the link points. Everything else must resolve inside the
            // checkout.
            let symlink = fs::symlink_metadata(root.join(&candidate.path))
                .ok()
                .is_some_and(|metadata| metadata.file_type().is_symlink());
            let contained = if symlink {
                !candidate.path.starts_with('/')
                    && !candidate.path.split('/').any(|part| part == "..")
            } else {
                self.path_policy
                    .resolve_for_write(root, &candidate.path)
                    .is_ok()
            };
            if !contained || self.path_is_restricted(&candidate.path) {
                return Err(CommitError::refused(
                    "commit_restricted_path",
                    format!(
                        "{} is outside this checkout or is restricted, so it cannot be committed.",
                        candidate.path
                    ),
                ));
            }
        }
        let message = request.message.trim_end().to_string();
        if message.trim().is_empty() {
            return Err(CommitError::refused(
                "commit_message_required",
                "A commit needs a message.",
            ));
        }
        let state = self.git_state(root).map_err(CommitError::from)?;
        if let Some(refusal) = state.refusal {
            return Err(CommitError::refused("commit_git_state", refusal));
        }
        if state.head != record.expected_old {
            return Err(CommitError::refused(
                "commit_head_moved",
                format!(
                    "HEAD moved from {} to {} since you reviewed this commit. \
                     Nothing was committed; prepare it again.",
                    record.expected_old.as_deref().unwrap_or("no commit"),
                    state.head.as_deref().unwrap_or("no commit"),
                ),
            ));
        }
        let branch = state.branch.clone().ok_or_else(|| {
            CommitError::refused(
                "commit_git_state",
                "HEAD is detached. Check out a branch before committing.",
            )
        })?;
        if record.branch.as_deref() != Some(branch.as_str()) {
            return Err(CommitError::refused(
                "commit_head_moved",
                "The checked-out branch changed since you reviewed this commit. Nothing was \
                 committed; prepare it again.",
            ));
        }
        // A hook added or changed after the report was shown would run against
        // a review that did not include it.
        let hooks_now = self.hook_report(root).map_err(CommitError::from)?;
        if hooks_now != record.hooks {
            return Err(CommitError::refused(
                "commit_hooks_changed",
                "The repository's Git hooks changed since you reviewed this commit. Nothing was \
                 committed; prepare it again.",
            ));
        }
        // The redacted-preview trap: the preview was redacted, so the bytes
        // that will be committed are proven here, not inferred from it.
        let mut fresh = Vec::new();
        let mut secret_warnings = Vec::new();
        let mut unscanned = Vec::new();
        let file_mode = self.file_mode_enabled(root).map_err(CommitError::from)?;
        // `git hash-object` applies clean and EOL filters, so the working-tree
        // file is not always the bytes Git stores. The blob is hashed and read
        // back from this throwaway object directory: the scan sees exactly the
        // committed bytes, and nothing reaches `.git/objects` before the
        // override is granted.
        let scan_objects = ScanObjects::create(&self.config.data_dir, &record.prepare_id)?;
        for candidate in &selected {
            let blob = self
                .blob_info(root, &candidate.path, file_mode)
                .map_err(CommitError::from)?;
            let matches = match (&blob, &candidate.blob_oid, &candidate.mode) {
                (None, None, None) => true,
                (Some(blob), Some(oid), Some(mode)) => &blob.oid == oid && &blob.mode == mode,
                _ => false,
            };
            if !matches {
                return Err(CommitError::refused(
                    "commit_content_changed",
                    format!(
                        "{} changed after you reviewed it. Nothing was committed. \
                         Prepare the commit again.",
                        candidate.path
                    ),
                ));
            }
            if blob.as_ref().is_some_and(|blob| blob.symlink) {
                // A symlink's bytes are its target; scanning it as a file is
                // meaningless and a secret in a path is not this check's job.
                fresh.push((candidate.clone(), blob));
                continue;
            }
            if let Some(blob) = &blob {
                if blob.size > self.config.max_file_bytes {
                    unscanned.push(candidate.path.clone());
                } else {
                    match self
                        .blob_bytes(root, scan_objects.path(), &candidate.path, &blob.oid)
                        .map_err(CommitError::from)?
                    {
                        Some(bytes) => {
                            secret_warnings.extend(self.scan_bytes(&candidate.path, &bytes));
                        }
                        // A clean filter can expand a small file past the
                        // scan limit; that is the same "unscanned" case as a
                        // large file rather than a silent scan of nothing.
                        None => unscanned.push(candidate.path.clone()),
                    }
                }
                fresh.push((candidate.clone(), Some(blob.clone())));
            } else {
                fresh.push((candidate.clone(), None));
            }
        }
        drop(scan_objects);
        for path in &unscanned {
            secret_warnings.push(GeneratedSecretWarning {
                path: path.clone(),
                categories: vec!["unscanned".to_string()],
                count: 1,
            });
        }
        if !secret_warnings.is_empty() && !request.allow_generated_secrets {
            let paths = secret_warnings
                .iter()
                .map(|warning| warning.path.clone())
                .collect::<Vec<_>>()
                .join(", ");
            self.audit_refusal(&request.session_id, "secrets_require_override", &paths);
            return Err(CommitError::refused(
                "commit_secrets_require_override",
                format!(
                    "The content that would be committed contains something the secret scanner \
                     flags ({paths}). The displayed diff is redacted; the commit is not. \
                     Review the files and approve with the override to commit them anyway."
                ),
            ));
        }
        if !secret_warnings.is_empty() {
            for warning in &secret_warnings {
                self.audit_log
                    .record(
                        "commit_secret_override",
                        &[
                            ("actor", "user".to_string()),
                            ("sessionId", request.session_id.clone()),
                            ("prepareId", request.prepare_id.clone()),
                            ("approvedBy", request.approved_by.clone()),
                            ("resourcePath", warning.path.clone()),
                            ("categories", warning.categories.join(",")),
                            ("count", warning.count.to_string()),
                        ],
                    )
                    .map_err(CommitError::from)?;
            }
        }
        // A commit is a side-effecting action with an unknown-outcome window
        // (spec 17). The synthetic task exists so a crash between the markers
        // classifies as `unknown_external_outcome` instead of being invisible;
        // it carries no plan and no model call.
        let task = self
            .session_store
            .create_task(
                &request.session_id,
                // Not a prompt: an empty one keeps a crash-interrupted commit
                // task from being offered a "resume" that would run a chat
                // turn. The recovery card explains the action instead.
                "",
                &self.config.model_provider,
                &self.config.model_name,
            )
            .map_err(CommitError::from)?;
        let task = self
            .session_store
            .update_task_status(&task, TaskStatus::RunningTool, None)
            .map_err(CommitError::from)?;
        let marker = self
            .session_store
            .start_action(&task, "commit", &record.prepare_id, true)
            .map_err(CommitError::from)?;
        record.task_id = Some(task.id.clone());
        record.selected_paths = selected
            .iter()
            .map(|candidate| candidate.path.clone())
            .collect();
        let _ = self.save_record(&record);
        let private = self.private_dir(&record.prepare_id)?;
        let outcome = self.compose_and_commit(
            root,
            &mut record,
            &selected,
            &fresh,
            &message,
            &branch,
            &private,
            cancel,
            !secret_warnings.is_empty(),
        );
        let _ = fs::remove_dir_all(&private);
        match &outcome {
            Ok(_) => {
                let _ = self
                    .session_store
                    .update_task_status(&task, TaskStatus::Complete, None);
                let _ = self.session_store.finish_action(marker, "ok");
            }
            Err(error) => {
                // A rewritten message or a failed hook is a review outcome,
                // not a dead preparation: the user fixes it and approves the
                // same record again. Only an engine failure may have left the
                // repository in an unknown state, so only that retires it.
                if matches!(error, CommitError::Engine(_)) {
                    record.state = "failed".to_string();
                    let _ = self.save_record(&record);
                }
                let _ = self.session_store.update_task_status(
                    &task,
                    TaskStatus::Failed,
                    Some(&error.message()),
                );
                let _ = self.session_store.finish_action(marker, "failed");
            }
        }
        let outcome = outcome?;
        record.state = "created".to_string();
        record.prepared_commit = Some(outcome.commit_sha.clone());
        record.head_after = Some(outcome.commit_sha.clone());
        record.hook_outcomes = outcome.hook_outcomes.clone();
        record.generated_secret_override = outcome.generated_secret_override;
        record.hunk_count = outcome.hunk_count;
        let _ = self.save_record(&record);
        let _ = self.session_store.append_commit_created(
            &request.session_id,
            &crate::session::CommitSessionEvent {
                task_id: task.id.clone(),
                prepare_id: record.prepare_id.clone(),
                commit_sha: outcome.commit_sha.clone(),
                paths: selected
                    .iter()
                    .map(|candidate| candidate.path.clone())
                    .collect(),
            },
        );
        let hook_summary = outcome
            .hook_outcomes
            .iter()
            .map(|hook| format!("{}:{}", hook.name, hook.outcome))
            .collect::<Vec<_>>()
            .join(",");
        let _ = self.audit_log.record(
            "commit_created",
            &[
                ("actor", "user".to_string()),
                ("sessionId", request.session_id.clone()),
                ("prepareId", record.prepare_id.clone()),
                ("approvedBy", request.approved_by.clone()),
                ("commitSha", outcome.commit_sha.clone()),
                ("branch", branch.clone()),
                ("pathCount", outcome.path_count.to_string()),
                ("hunkCount", outcome.hunk_count.to_string()),
                ("messageLength", outcome.message.chars().count().to_string()),
                ("hooks", hook_summary),
                (
                    "generatedSecretOverride",
                    outcome.generated_secret_override.to_string(),
                ),
                ("warningCount", outcome.warnings.len().to_string()),
            ],
        );
        Ok(outcome)
    }

    #[allow(clippy::too_many_arguments)]
    fn compose_and_commit(
        &self,
        root: &Path,
        record: &mut CommitRecord,
        selected: &[CommitCandidate],
        fresh: &[(CommitCandidate, Option<BlobInfo>)],
        message: &str,
        branch: &str,
        private: &Path,
        cancel: &CancelToken,
        generated_secret_override: bool,
    ) -> std::result::Result<CommitOutcome, CommitError> {
        let index = private.join("index");
        let expected_old = record.expected_old.clone();
        let head = expected_old.as_deref();
        let mut command = git(root, Some(&index));
        command.args(["read-tree"]);
        command.arg(if head.is_some() { "HEAD" } else { "--empty" });
        expect_success(command, "read-tree")?;

        let mut expected = self.tree_entries(root, head).map_err(CommitError::from)?;
        for (candidate, blob) in fresh {
            match blob {
                Some(blob) => {
                    let oid = self
                        .write_blob(root, &candidate.path, blob)
                        .map_err(CommitError::from)?;
                    if oid != blob.oid {
                        return Err(CommitError::Engine(format!(
                            "The blob for {} changed while it was being written.",
                            candidate.path
                        )));
                    }
                    let info = format!("{} {}\t{}\0", blob.mode, oid, candidate.path);
                    let mut command = git(root, Some(&index));
                    command.args(["update-index", "-z", "--index-info"]);
                    command.stdin(Stdio::piped());
                    let mut child = command.spawn().map_err(git_spawn_error)?;
                    child
                        .stdin
                        .as_mut()
                        .expect("stdin was piped")
                        .write_all(info.as_bytes())
                        .map_err(|error| CommitError::Engine(error.to_string()))?;
                    let output = child
                        .wait_with_output()
                        .map_err(|error| CommitError::Engine(error.to_string()))?;
                    if !output.status.success() {
                        return Err(CommitError::Engine(format!(
                            "update-index failed: {}",
                            String::from_utf8_lossy(&output.stderr).trim()
                        )));
                    }
                    expected.insert(candidate.path.clone(), (blob.mode.clone(), oid));
                }
                None => {
                    let mut command = git(root, Some(&index));
                    command.args(["update-index", "--force-remove", "--"]);
                    command.arg(&candidate.path);
                    expect_success(command, "update-index --force-remove")?;
                    expected.remove(&candidate.path);
                }
            }
        }
        let tree = write_tree(root, &index)?;
        // Requirement 1 proved against the commit's tree, not the working
        // tree: the tree contains exactly the expected entries.
        let actual = self
            .tree_entries_for(root, Some(&tree))
            .map_err(CommitError::from)?;
        if actual != expected {
            return Err(CommitError::Engine(
                "The composed tree did not match the selected set; nothing was committed."
                    .to_string(),
            ));
        }
        let message_path = private.join("COMMIT_EDITMSG");
        fs::write(&message_path, format!("{message}\n"))
            .map_err(|error| CommitError::Engine(error.to_string()))?;
        let mut warnings = Vec::new();
        let hooks = self
            .run_hooks(root, &index, &message_path, cancel, record)
            .map_err(CommitError::from)?;
        let final_message = fs::read_to_string(&message_path)
            .map_err(|error| CommitError::Engine(error.to_string()))?;
        // `git commit` cleans the message before writing it: trailing
        // whitespace, blank-line runs and `#` comment lines are dropped.
        // `commit-tree -F` does none of that, so a hook that appends a comment
        // would differ from the approved text on every attempt and the commit
        // could never be made.
        let approved_message = self.cleanup_message(root, message)?;
        let final_message = self.cleanup_message(root, &final_message)?;
        if final_message != approved_message {
            return Err(CommitError::MessageRewritten {
                message: final_message,
            });
        }
        if final_message.is_empty() {
            return Err(CommitError::refused(
                "commit_message_required",
                "The commit message is empty once comment lines are removed. Nothing was \
                 committed.",
            ));
        }
        // `commit-tree` writes the file verbatim, so give it the cleaned text
        // that was approved rather than the hook's commented-up copy.
        fs::write(&message_path, format!("{final_message}\n"))
            .map_err(|error| CommitError::Engine(error.to_string()))?;
        let mut outcomes = hooks;
        if let Some(failure) = outcomes.iter().find(|hook| hook.outcome != "ok") {
            return Err(CommitError::HookFailed {
                name: failure.name.clone(),
                exit_code: failure.exit_code,
                termination: failure.termination.clone(),
                stdout: failure.stdout.clone(),
                stderr: failure.stderr.clone(),
            });
        }
        // `git commit` would use the index a hook just changed. This flow
        // deliberately commits the bytes the user reviewed, so a hook that
        // reformats and stages (lint-staged) must not lose its work silently:
        // the commit keeps the reviewed bytes and the warning says where the
        // hook's changes are. A hook that leaves the private index unreadable
        // is a warning too, not a failed commit.
        match write_tree(root, &index) {
            Ok(after) if after != tree => {
                let names = outcomes
                    .iter()
                    .filter(|hook| hook.name != "post-commit" && hook.outcome == "ok")
                    .map(|hook| hook.name.as_str())
                    .collect::<Vec<_>>();
                let who = if names.contains(&"pre-commit") {
                    "The pre-commit hook".to_string()
                } else if names.is_empty() {
                    "A Git hook".to_string()
                } else {
                    format!("The {} hook", names.join(", "))
                };
                warnings.push(format!(
                    "{who} changed the index while committing. The commit contains the bytes \
                     you reviewed; the hook's staged changes remain uncommitted in the working \
                     tree."
                ));
            }
            Ok(_) => {}
            Err(_) => warnings.push(
                "A Git hook left the private index unreadable, so its staged changes could \
                 not be checked. The commit contains the bytes you reviewed."
                    .to_string(),
            ),
        }
        let mut command = git(root, Some(&index));
        command.args(["commit-tree", &tree]);
        if let Some(head) = head {
            command.args(["-p", head]);
        }
        command.args(["-F"]).arg(&message_path);
        let output = command
            .output()
            .map_err(|error| CommitError::Engine(error.to_string()))?;
        if !output.status.success() {
            return Err(CommitError::Engine(format!(
                "commit-tree failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        let commit = String::from_utf8_lossy(&output.stdout).trim().to_string();
        // Recorded before the ref moves, so a crash in this window can still
        // be inspected: the prepared commit and the expected old are both on
        // disk (spec 35 §5.7).
        record.prepared_commit = Some(commit.clone());
        let _ = self.save_record(record);
        let now = self.git_state(root).map_err(CommitError::from)?;
        if now.head != record.expected_old {
            return Err(CommitError::refused(
                "commit_head_moved",
                "HEAD moved while the commit was being prepared. Nothing was committed.",
            ));
        }
        let old = record.expected_old.clone().unwrap_or_default();
        let mut command = git(root, None);
        command.args(["update-ref"]);
        command.arg(format!("refs/heads/{branch}"));
        command.arg(&commit);
        command.arg(old);
        let output = command
            .output()
            .map_err(|error| CommitError::Engine(error.to_string()))?;
        if !output.status.success() {
            return Err(CommitError::refused(
                "commit_head_moved",
                format!(
                    "HEAD moved while the commit was being created, so the ref was not \
                     updated. Nothing was committed. {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
            ));
        }
        // From here the commit exists: the ref moved. Everything that follows
        // is reported as a warning, never raised, because an error now would
        // mark a real commit as failed and skip its record and audit entry.
        //
        // The user's index still describes the old HEAD at every committed
        // path, so a plain `git commit` would stage the reversal of this one
        // (and delete the files it added). Update those entries the way
        // `git commit --only` does, and only where the user has not staged
        // something else at that path.
        if let Err(error) = self.sync_user_index(root, selected, head, &commit) {
            warnings.push(format!(
                "The commit was created as {commit}, but the staged copy of the committed \
                 paths could not be updated ({error}). Run `git status` before your next \
                 plain `git commit`."
            ));
        }
        match self.git_line(root, &["rev-parse", "HEAD"]) {
            Ok(Some(head_now)) if head_now == commit => {}
            Ok(Some(head_now)) => warnings.push(format!(
                "The commit was created as {commit}, but HEAD reads back as {head_now}. \
                 Check the repository before relying on it."
            )),
            Ok(None) => warnings.push(format!(
                "The commit was created as {commit}, but HEAD could not be read back. \
                 Check the repository before relying on it."
            )),
            Err(error) => warnings.push(format!(
                "The commit was created as {commit}, but HEAD could not be read back \
                 ({error}). Check the repository before relying on it."
            )),
        }
        // post-commit runs after the ref moves. A failure is a warning: the
        // commit is real, and pretending otherwise would be worse.
        match self.run_post_commit(root, &index, cancel, record) {
            Ok(Some(post)) => {
                if post.outcome == "failed" {
                    warnings.push(format!(
                        "The post-commit hook failed ({}). The commit was created.",
                        post.exit_code
                            .map(|code| format!("exit code {code}"))
                            .unwrap_or_else(|| post.termination.clone())
                    ));
                }
                outcomes.push(post);
            }
            Ok(None) => {}
            Err(error) => warnings.push(format!(
                "The post-commit hook could not be run ({}). The commit was created.",
                error.message()
            )),
        }
        let hunk_count = selected
            .iter()
            .map(|candidate| candidate.accepted_hunks.len())
            .sum();
        Ok(CommitOutcome {
            commit_sha: commit,
            branch: branch.to_string(),
            message: final_message,
            path_count: selected.len(),
            hunk_count,
            hook_outcomes: outcomes,
            warnings,
            generated_secret_override,
        })
    }

    fn selected_candidates(
        &self,
        record: &CommitRecord,
        paths: &[String],
    ) -> std::result::Result<Vec<CommitCandidate>, CommitError> {
        if paths.is_empty() {
            return Err(CommitError::refused(
                "commit_selection_empty",
                "Select at least one file to commit.",
            ));
        }
        let unique = paths.iter().collect::<BTreeSet<_>>();
        if unique.len() != paths.len() {
            return Err(CommitError::refused(
                "commit_selection_invalid",
                "A file was selected twice.",
            ));
        }
        let mut selected = Vec::new();
        for path in paths {
            let Some(candidate) = record
                .candidates
                .iter()
                .find(|candidate| &candidate.path == path)
            else {
                return Err(CommitError::refused(
                    "commit_selection_invalid",
                    format!("{path} was not part of this preparation."),
                ));
            };
            if candidate.source == CommitCandidateSource::Conflict {
                return Err(CommitError::refused(
                    "commit_git_state",
                    format!("{path} has an unresolved conflict."),
                ));
            }
            if candidate.source == CommitCandidateSource::Unsupported {
                return Err(CommitError::refused(
                    "commit_not_supported",
                    format!("{path} is a submodule or nested repository and cannot be committed."),
                ));
            }
            selected.push(candidate.clone());
        }
        // A rename is one change in two paths. Selecting only the target would
        // commit the new path and leave the old one behind — exactly the copy
        // the old status parser produced — so both halves are required.
        let selected_paths = selected
            .iter()
            .map(|candidate| candidate.path.as_str())
            .collect::<BTreeSet<_>>();
        for candidate in &selected {
            if let Some(source) = &candidate.renamed_from
                && !selected_paths.contains(source.as_str())
            {
                return Err(CommitError::refused(
                    "commit_rename_incomplete",
                    format!(
                        "{} is the target of a rename from {source}. Select the deletion of \
                         {source} too, or neither; committing only the target would leave the \
                         old path behind.",
                        candidate.path
                    ),
                ));
            }
            if let Some(target) = &candidate.renamed_to
                && !selected_paths.contains(target.as_str())
            {
                return Err(CommitError::refused(
                    "commit_rename_incomplete",
                    format!(
                        "{} is the source of a rename to {target}. Select {target} too, or \
                         neither.",
                        candidate.path
                    ),
                ));
            }
        }
        Ok(selected)
    }

    /// Everything a commit needs about the repository's state, and why a commit
    /// cannot happen when it cannot.
    fn git_state(&self, root: &Path) -> Result<GitState> {
        let inside = self.git_line(root, &["rev-parse", "--is-inside-work-tree"])?;
        if inside.as_deref() != Some("true") {
            return Ok(GitState {
                branch: None,
                head: None,
                refusal: Some("This folder is not a Git repository.".to_string()),
            });
        }
        let branch = self.git_line(root, &["symbolic-ref", "--short", "-q", "HEAD"])?;
        let head = self.git_line(root, &["rev-parse", "--verify", "-q", "HEAD"])?;
        let top = self
            .git_line(root, &["rev-parse", "--show-toplevel"])?
            .map(PathBuf::from)
            .unwrap_or_else(|| root.to_path_buf());
        let mut refusal = None;
        if branch.is_none() {
            refusal = Some("HEAD is detached. Check out a branch before committing.".to_string());
        } else if let Some(branch) = &branch {
            // A branch checked out in another worktree is that worktree's
            // HEAD. Moving it would change a checkout this session is not in.
            if let Ok(entries) = self.git.worktrees(root) {
                let canonical = fs::canonicalize(&top).unwrap_or_else(|_| top.clone());
                let elsewhere = entries.iter().any(|entry| {
                    entry.branch.as_deref() == Some(branch.as_str())
                        && fs::canonicalize(&entry.path)
                            .map(|path| path != canonical)
                            .unwrap_or(false)
                });
                if elsewhere {
                    refusal = Some(format!(
                        "The branch {branch} is checked out in another worktree. Commit there, \
                         or switch this worktree to its own branch."
                    ));
                }
            }
        }
        for marker in [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "rebase-merge",
            "rebase-apply",
            "sequencer",
        ] {
            let path = self.git_path(root, marker)?;
            if path.exists() {
                refusal = Some(format!(
                    "A Git operation is in progress ({marker}). Finish or abort it before \
                     committing."
                ));
                break;
            }
        }
        if refusal.is_none() && self.git.changes(root)?.iter().any(|file| file.conflicted) {
            refusal = Some(
                "The working tree has unresolved conflicts. Resolve them before committing."
                    .to_string(),
            );
        }
        if refusal.is_none() {
            let identity = self.git_output(root, &["var", "GIT_COMMITTER_IDENT"])?;
            if !identity.status.success() {
                refusal = Some(
                    "Git has no committer identity. Set user.name and user.email in this \
                     repository or globally; Damaian does not set them for you."
                        .to_string(),
                );
            }
        }
        Ok(GitState {
            branch,
            head,
            refusal,
        })
    }

    fn refusal(&self, root: &Path, session_id: &str) -> Result<Option<String>> {
        let state = self.git_state(root)?;
        self.refusal_from_state(root, session_id, &state)
    }

    fn refusal_from_state(
        &self,
        _root: &Path,
        session_id: &str,
        state: &GitState,
    ) -> Result<Option<String>> {
        if self.session_store.read_session(session_id)?.is_none() {
            return Ok(Some(
                "Unknown session. Open a session before committing.".to_string(),
            ));
        }
        let mode = self.session_store.session_mode(session_id);
        if mode != SessionMode::Code {
            return Ok(Some(format!(
                "Committing is available in Code mode only. This session is in {} mode.",
                mode.label()
            )));
        }
        let capabilities = self.config.profile_capabilities();
        if !capabilities.allow_git_commits {
            return Ok(Some(
                "The permission profile does not allow Git commits (allow_git_commits=false). \
                 Switching mode will not allow it."
                    .to_string(),
            ));
        }
        Ok(state.refusal.clone())
    }

    /// The session's uncommitted accepted changes, then everything else the
    /// working tree reports, each with the label that explains why it is there.
    fn candidates(&self, root: &Path, session_id: &str) -> Result<Vec<CommitCandidate>> {
        let changes = self.git.changes(root)?;
        if changes.is_empty() {
            return Ok(Vec::new());
        }
        let mut pending = BTreeMap::<String, PendingAcceptance>::new();
        // Taken back and not changed again: what is there now is the user's.
        let mut undone = BTreeSet::new();
        let mut reviewed = BTreeMap::new();
        for event in self.session_store.read_change_timeline(session_id)? {
            match event {
                ChangeEvent::Applied {
                    paths,
                    applied_hashes,
                    accepted_hunks,
                    automatic,
                } => {
                    for path in paths {
                        undone.remove(&path);
                        let unseen = pending.get(&path).is_some_and(|before| before.automatic);
                        pending.insert(
                            path.clone(),
                            PendingAcceptance {
                                applied_hash: applied_hashes.get(&path).cloned(),
                                hunks: accepted_hunks.get(&path).cloned().unwrap_or_default(),
                                // An accepted patch on top of a change that
                                // nobody saw does not show that change.
                                automatic: automatic || unseen,
                            },
                        );
                    }
                }
                ChangeEvent::Committed { paths } => {
                    for path in paths {
                        pending.remove(&path);
                    }
                }
                ChangeEvent::Reviewed { hashes } => reviewed.extend(hashes),
                ChangeEvent::Undone { paths } => {
                    for path in paths {
                        pending.remove(&path);
                        undone.insert(path);
                    }
                }
            }
        }
        let checkpoint = self.checkpoint_paths(root, session_id)?;
        let file_mode = self.file_mode_enabled(root)?;
        let mut candidates = Vec::new();
        for change in changes {
            let path = change.path.clone();
            let acceptance = pending.get(&path);
            let checkpoint_entry = checkpoint.get(&path).filter(|_| !undone.contains(&path));
            let metadata = fs::symlink_metadata(root.join(&path)).ok();
            if metadata.as_ref().is_some_and(|meta| meta.is_dir()) {
                candidates.push(CommitCandidate {
                    path,
                    status: "unsupported".to_string(),
                    source: CommitCandidateSource::Unsupported,
                    label: CommitCandidateSource::Unsupported.label().to_string(),
                    selected_by_default: false,
                    blob_oid: None,
                    content_sha256: None,
                    mode: None,
                    size: 0,
                    unscanned: false,
                    secret_warnings: Vec::new(),
                    diff: String::new(),
                    accepted_hunks: Vec::new(),
                    renamed_from: None,
                    renamed_to: None,
                    copied_from: None,
                });
                continue;
            }
            let blob = self.blob_info(root, &path, file_mode)?;
            // Nothing in the working tree differs from HEAD: there is nothing
            // to commit at this path, whatever the index may say. The user's
            // staged copy is deliberately not the commit's base. Mode is part
            // of the comparison, or a chmod-only change — same blob id, new
            // mode — would be dropped here and never committable.
            if let Some(blob) = &blob
                && let Some((head_mode, head_oid)) = self.head_entry(root, &path)?
                && head_mode == blob.mode
                && head_oid == blob.oid
            {
                continue;
            }
            let (content_sha256, warnings) = match &blob {
                Some(blob) if !blob.symlink => {
                    if blob.size > self.config.max_file_bytes {
                        // Too large to scan, but still hashed: the acceptance
                        // record is a SHA-256, and refusing to recognise an
                        // accepted file because it is big would mislabel it as
                        // hand-edited. Reading it once to hash is the price of
                        // committing it at all.
                        (
                            Some(crate::hash::file_hash(root.join(&path))?),
                            vec![GeneratedSecretWarning {
                                path: path.clone(),
                                categories: vec!["unscanned".to_string()],
                                count: 1,
                            }],
                        )
                    } else {
                        let bytes = fs::read(root.join(&path))?;
                        (
                            Some(crate::hash::sha256(&bytes)),
                            self.scan_bytes(&path, &bytes),
                        )
                    }
                }
                Some(blob) => (blob.content_sha256.clone(), Vec::new()),
                None => (None, Vec::new()),
            };
            let status = match &blob {
                Some(_) => {
                    if self.head_has(root, &path)? {
                        "modified"
                    } else {
                        "added"
                    }
                }
                None => "deleted",
            };
            let source = if change.conflicted {
                CommitCandidateSource::Conflict
            } else if checkpoint_entry.is_some_and(|entry| {
                acceptance.map_or(entry.unreviewed_task, |own| own.automatic)
                    && entry.file.is_damaians_work(content_sha256.as_deref())
            }) {
                if reviewed.get(&path).map(String::as_str)
                    == Some(content_sha256.as_deref().unwrap_or_default())
                {
                    CommitCandidateSource::AcceptedPatch
                } else {
                    CommitCandidateSource::ChangedByDamaian
                }
            } else if let Some(acceptance) = acceptance {
                let recorded = acceptance.applied_hash.as_deref();
                let matches = match recorded {
                    // A deletion records an empty hash, and the file is gone.
                    Some(hash) if hash.is_empty() && blob.is_none() => true,
                    // A recorded hash is SHA-256 of what Damaian wrote.
                    Some(hash) => content_sha256.as_deref() == Some(hash),
                    // A decision written before spec 35 has no hash; fall back
                    // to what the checkpoint says Damaian last left.
                    None => {
                        checkpoint_entry
                            .and_then(|entry| entry.file.expected_hash.as_deref())
                            .is_some_and(|hash| content_sha256.as_deref() == Some(hash))
                            || (blob.is_none() && acceptance.hunks.is_empty())
                    }
                };
                if matches {
                    CommitCandidateSource::AcceptedPatch
                } else {
                    CommitCandidateSource::AcceptedThenEdited
                }
            } else if let Some(entry) = checkpoint_entry {
                match entry.file.origin {
                    CheckpointOrigin::Command => CommitCandidateSource::CommandEffect,
                    CheckpointOrigin::Patch => {
                        if content_sha256.as_deref() == entry.file.expected_hash.as_deref() {
                            CommitCandidateSource::AcceptedPatch
                        } else {
                            CommitCandidateSource::DamaianChange
                        }
                    }
                }
            } else if change.untracked {
                CommitCandidateSource::Untracked
            } else {
                CommitCandidateSource::External
            };
            let hunks = acceptance
                .map(|acceptance| acceptance.hunks.clone())
                .unwrap_or_default();
            let mut copied_from = change.copied_from.clone();
            let mut renamed_source = None;
            if carries_rename_source(&change)
                && let Some(original) = &change.renamed_from
            {
                let source_absent = fs::symlink_metadata(root.join(original)).is_err();
                let source_in_head = self.head_entry(root, original)?.is_some();
                if source_absent && source_in_head {
                    renamed_source = Some(original.clone());
                } else if source_absent {
                    // Renamed from a path HEAD never had (a staged new file):
                    // the net change is only the target, so there is no
                    // deletion to carry.
                    renamed_source = None;
                } else {
                    // Git called it a rename but the source is still there;
                    // treat it as a copy rather than deleting a live path.
                    copied_from = Some(original.clone());
                }
            }
            let selected_by_default = source.selected_by_default();
            let mut label = source.label().to_string();
            if let Some(original) = &renamed_source {
                label = format!("Renamed from {original} — {label}");
            } else if let Some(original) = &copied_from {
                label = format!("Copied from {original} — {label}");
            }
            candidates.push(CommitCandidate {
                path: path.clone(),
                status: if change.conflicted {
                    "conflicted".to_string()
                } else {
                    status.to_string()
                },
                source,
                label,
                selected_by_default,
                blob_oid: blob.as_ref().map(|blob| blob.oid.clone()),
                content_sha256,
                mode: blob.as_ref().map(|blob| blob.mode.clone()),
                size: blob.as_ref().map(|blob| blob.size).unwrap_or(0),
                unscanned: warnings.iter().any(|warning| {
                    warning
                        .categories
                        .iter()
                        .any(|category| category == "unscanned")
                }),
                secret_warnings: warnings,
                diff: String::new(),
                accepted_hunks: hunks,
                renamed_from: renamed_source.clone(),
                renamed_to: None,
                copied_from,
            });
            if let Some(source_path) = renamed_source
                && !candidates
                    .iter()
                    .any(|candidate| candidate.path == source_path)
            {
                candidates.push(CommitCandidate {
                    path: source_path.clone(),
                    status: "deleted".to_string(),
                    source: CommitCandidateSource::External,
                    label: format!("Rename source for {path} — moves with the target"),
                    selected_by_default,
                    blob_oid: None,
                    content_sha256: None,
                    mode: None,
                    size: 0,
                    unscanned: false,
                    secret_warnings: Vec::new(),
                    diff: String::new(),
                    accepted_hunks: Vec::new(),
                    renamed_from: None,
                    renamed_to: Some(path.clone()),
                    copied_from: None,
                });
            }
        }
        candidates.sort_by(|left, right| left.path.cmp(&right.path));
        Ok(candidates)
    }

    /// Whether Git tracks the executable bit for this repository. The default
    /// is true on Unix; `core.fileMode=false` means a chmod is not a change.
    fn file_mode_enabled(&self, root: &Path) -> Result<bool> {
        Ok(self
            .git_line(root, &["config", "--bool", "core.fileMode"])?
            .as_deref()
            != Some("false"))
    }

    fn path_is_restricted(&self, path: &str) -> bool {
        self.path_policy.is_restricted(path, false)
            || path
                .match_indices('/')
                .any(|(at, _)| self.path_policy.is_restricted(&path[..at], true))
    }

    fn checkpoint_paths(
        &self,
        root: &Path,
        session_id: &str,
    ) -> Result<BTreeMap<String, CheckpointEntry>> {
        let unreviewed = self
            .session_store
            .tasks_changed_without_review(session_id)?;
        let repository_id = repository_id_for_root(root);
        let manifests = self.checkpoint_store.list_checkpoints(&repository_id)?;
        let mut paths = BTreeMap::new();
        for manifest in manifests {
            if manifest.session_id != session_id {
                continue;
            }
            let unreviewed_task = manifest
                .task_id
                .is_some_and(|task| unreviewed.contains(&task));
            for file in manifest.files {
                paths.entry(file.path.clone()).or_insert(CheckpointEntry {
                    file,
                    unreviewed_task,
                });
            }
        }
        Ok(paths)
    }

    fn scan_bytes(&self, path: &str, bytes: &[u8]) -> Vec<GeneratedSecretWarning> {
        let text = String::from_utf8_lossy(bytes);
        let findings = self.scanner.scan(&text);
        if findings.is_empty() {
            return Vec::new();
        }
        let mut categories = findings
            .iter()
            .map(|finding| finding.category.clone())
            .collect::<Vec<_>>();
        categories.sort();
        categories.dedup();
        vec![GeneratedSecretWarning {
            path: path.to_string(),
            categories,
            count: findings.len(),
        }]
    }

    /// The draft names the latest request the user typed, read from the
    /// session's tasks rather than its messages (spec 89). Damaian appends some
    /// notes in the user's role, such as a plan approval's continuation, and
    /// the draft once read "chore: <file> The user reviewed the plan…".
    fn suggest_message(&self, session_id: &str, selected_paths: &[String]) -> String {
        let summary = self
            .session_store
            .read_tasks(session_id)
            .unwrap_or_default()
            .into_iter()
            .rev()
            .map(|task| task.user_prompt)
            .find(|prompt| {
                !crate::chat::is_damaian_task_prompt(prompt) && !is_bare_continuation(prompt)
            })
            .map(|prompt| commit_summary(&prompt))
            .unwrap_or_default();
        self.git.suggest_commit_message(&summary, selected_paths)
    }

    fn verification(
        &self,
        root: &Path,
        session_id: &str,
        candidates: &[CommitCandidate],
    ) -> Result<CommitVerification> {
        let plans = self.session_store.read_session_plans(session_id)?;
        let tasks = self.session_store.read_tasks(session_id)?;
        let latest = tasks.last().map(|task| task.id.clone()).unwrap_or_default();
        let plan = plans
            .get(&latest)
            .cloned()
            .unwrap_or_else(|| TaskPlan::new(latest, 0));
        let files = candidates
            .iter()
            .map(|candidate| candidate.path.clone())
            .collect::<Vec<_>>();
        let Some(report) =
            session_verification_report(&self.session_store, session_id, root, &files, &plan)?
        else {
            return Ok(CommitVerification {
                summary: "No check evidence was recorded for this session.".to_string(),
                ..CommitVerification::default()
            });
        };
        Ok(CommitVerification {
            due: report.due,
            passed: report.passed.iter().map(|check| check.label()).collect(),
            failed: report
                .failed
                .iter()
                .map(|check| format!("{} — {}", check.check.label(), check.reason))
                .collect(),
            skipped: report
                .skipped
                .iter()
                .map(|check| check.check.label())
                .collect(),
            stale: report.stale.iter().map(|check| check.label()).collect(),
            summary: verification_summary(&report),
        })
    }

    fn diff_for(&self, root: &Path, path: &str, status: &str, has_head: bool) -> Result<String> {
        if status != "deleted" {
            let full = root.join(path);
            if fs::symlink_metadata(&full)
                .ok()
                .is_some_and(|metadata| metadata.file_type().is_symlink())
            {
                let target = fs::read_link(&full)?;
                return Ok(format!(
                    "[Symlink: {path} -> {}]\n",
                    target.to_string_lossy()
                ));
            }
        }
        if has_head {
            let diff = self.git.diff_in(
                root,
                None,
                &DiffOptions {
                    paths: vec![path.to_string()],
                    ..DiffOptions::default()
                },
            )?;
            if !diff.trim().is_empty() {
                return Ok(diff);
            }
        }
        if status == "deleted" {
            return Ok(format!("[Deleted file: {path}]\n"));
        }
        let full = root.join(path);
        let metadata = match fs::symlink_metadata(&full) {
            Ok(metadata) => metadata,
            Err(_) => return Ok(String::new()),
        };
        if metadata.is_dir() {
            return Ok(
                "[Submodule or nested repository: no file diff is available.]\n".to_string(),
            );
        }
        if metadata.len() > self.config.max_file_bytes {
            return Ok(format!(
                "[File is {} bytes; the diff is not shown here.]\n",
                metadata.len()
            ));
        }
        let bytes = fs::read(&full)?;
        if bytes[..bytes.len().min(8 * 1024)].contains(&0) {
            return Ok(format!("[Binary file: {} bytes]\n", bytes.len()));
        }
        let text = String::from_utf8_lossy(&bytes);
        let diff = diff_file("", &text, path).text;
        Ok(self.scanner.redact(&diff).text)
    }

    fn hook_report(&self, root: &Path) -> Result<GitHookReport> {
        let (directory, source) = self.hook_directory(root)?;
        let mut hooks = Vec::new();
        for name in GIT_COMMIT_HOOKS {
            let path = directory.join(name);
            // Follow a symlink, as Git does: skipping a linked hook would
            // silently defeat a protection the repository relies on. The report
            // names the link Git would run.
            let metadata = fs::metadata(&path).ok();
            let exists = metadata.is_some();
            let is_file = metadata.as_ref().is_some_and(|meta| meta.is_file());
            let executable = metadata
                .as_ref()
                .is_some_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0);
            let size = metadata.as_ref().map(|meta| meta.len()).unwrap_or(0);
            // A clone controls `.git/hooks`, so neither the hash nor the
            // interpreter read may load an arbitrarily large file into memory.
            // `hash-object` streams; the interpreter is read from the first
            // 8 KiB, where a shebang lives.
            let content_hash = if is_file {
                self.hash_object_path(root, &path.to_string_lossy(), false)
                    .ok()
            } else {
                None
            };
            let interpreter = if is_file {
                fs::File::open(&path).ok().and_then(|file| {
                    let mut buffer = Vec::new();
                    file.take(8 * 1024).read_to_end(&mut buffer).ok()?;
                    let first = buffer
                        .split(|&byte| byte == b'\n')
                        .next()
                        .map(String::from_utf8_lossy)
                        .map(|line| line.trim().to_string());
                    first
                        .filter(|line| line.starts_with("#!"))
                        .map(|line| line.chars().take(120).collect::<String>())
                })
            } else {
                None
            };
            let runs = exists && is_file && executable;
            let skipped_reason = if exists && !is_file {
                Some("not a file".to_string())
            } else if exists && !executable {
                Some("not executable, so Git would not run it".to_string())
            } else {
                None
            };
            hooks.push(GitHookInfo {
                name: name.to_string(),
                path: path.to_string_lossy().to_string(),
                exists,
                executable,
                size,
                content_hash,
                interpreter,
                runs,
                skipped_reason,
            });
        }
        Ok(GitHookReport {
            directory: directory.to_string_lossy().to_string(),
            source,
            hooks,
        })
    }

    fn hook_directory(&self, root: &Path) -> Result<(PathBuf, String)> {
        let configured = self
            .git_line(root, &["config", "--get", "core.hooksPath"])?
            .filter(|value| !value.trim().is_empty());
        if let Some(configured) = configured {
            let path = if let Some(rest) = configured.strip_prefix("~/") {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .map(|home| home.join(rest))
                    .unwrap_or_else(|| PathBuf::from(&configured))
            } else {
                PathBuf::from(&configured)
            };
            let path = if path.is_absolute() {
                path
            } else {
                root.join(path)
            };
            return Ok((path, "core.hooksPath".to_string()));
        }
        let relative = self
            .git_line(root, &["rev-parse", "--git-path", "hooks"])?
            .unwrap_or_else(|| ".git/hooks".to_string());
        let path = PathBuf::from(relative);
        let path = if path.is_absolute() {
            path
        } else {
            root.join(path)
        };
        Ok((path, "default".to_string()))
    }

    /// Runs `pre-commit`, `prepare-commit-msg` and `commit-msg`, in Git's
    /// order, with the private index in the environment. Returns every outcome;
    /// the caller decides which failure aborts.
    fn run_hooks(
        &self,
        root: &Path,
        index: &Path,
        message_path: &Path,
        cancel: &CancelToken,
        record: &CommitRecord,
    ) -> Result<Vec<CommitHookOutcome>> {
        let mut outcomes = Vec::new();
        let env = self.hook_env(root, index)?;
        for (name, args) in [
            ("pre-commit", Vec::new()),
            (
                "prepare-commit-msg",
                vec![
                    message_path.to_string_lossy().to_string(),
                    "message".to_string(),
                ],
            ),
            (
                "commit-msg",
                vec![message_path.to_string_lossy().to_string()],
            ),
        ] {
            let Some(hook) = record.hooks.hooks.iter().find(|hook| hook.name == name) else {
                continue;
            };
            if !hook.runs {
                continue;
            }
            let outcome = self.run_one_hook(
                root,
                &hook.path,
                &args,
                name,
                &env,
                cancel,
                &record.prepare_id,
            )?;
            let failed = outcome.outcome != "ok";
            outcomes.push(outcome);
            if failed {
                // Return now: the caller turns the last `failed` outcome into
                // the typed error. Later hooks must not run.
                return Ok(outcomes);
            }
        }
        Ok(outcomes)
    }

    fn run_post_commit(
        &self,
        root: &Path,
        index: &Path,
        cancel: &CancelToken,
        record: &CommitRecord,
    ) -> std::result::Result<Option<CommitHookOutcome>, CommitError> {
        let Some(hook) = record
            .hooks
            .hooks
            .iter()
            .find(|hook| hook.name == "post-commit")
        else {
            return Ok(None);
        };
        if !hook.runs {
            return Ok(None);
        }
        let env = self.hook_env(root, index).map_err(CommitError::from)?;
        let outcome = self
            .run_one_hook(
                root,
                &hook.path,
                &[],
                "post-commit",
                &env,
                cancel,
                &record.prepare_id,
            )
            .map_err(CommitError::from)?;
        Ok(Some(outcome))
    }

    #[allow(clippy::too_many_arguments)]
    fn run_one_hook(
        &self,
        root: &Path,
        path: &str,
        args: &[String],
        name: &str,
        env: &[(&str, String)],
        cancel: &CancelToken,
        prepare_id: &str,
    ) -> Result<CommitHookOutcome> {
        let mut command = shell_quote(path);
        for arg in args {
            command.push(' ');
            command.push_str(&shell_quote(arg));
        }
        let mut on_output = |_chunk: &str| {};
        let execution = self.command_runner.run_at_with_env(
            &command,
            root,
            root,
            &format!("Git hook {name}"),
            CommandRunOptions {
                approved: true,
                approved_by: Some("git_hook"),
                task_id: Some(prepare_id),
                cancel,
                on_output: &mut on_output,
                purpose: if name == "pre-commit" {
                    CommandPurpose::Check
                } else {
                    CommandPurpose::Other
                },
            },
            env,
        )?;
        let outcome = match execution.termination.as_str() {
            "exited" if execution.exit_code == Some(0) => "ok",
            "timed_out" => "timed_out",
            "cancelled" => "cancelled",
            _ => "failed",
        };
        Ok(CommitHookOutcome {
            name: name.to_string(),
            outcome: outcome.to_string(),
            exit_code: execution.exit_code,
            termination: execution.termination.as_str().to_string(),
            stdout: execution.stdout,
            stderr: execution.stderr,
        })
    }

    fn hook_env(&self, root: &Path, index: &Path) -> Result<Vec<(&'static str, String)>> {
        let git_dir = self
            .git_line(root, &["rev-parse", "--absolute-git-dir"])?
            .unwrap_or_else(|| root.join(".git").to_string_lossy().to_string());
        let top = self
            .git_line(root, &["rev-parse", "--show-toplevel"])?
            .unwrap_or_else(|| root.to_string_lossy().to_string());
        Ok(vec![
            ("GIT_DIR", git_dir),
            ("GIT_WORK_TREE", top),
            ("GIT_INDEX_FILE", index.to_string_lossy().to_string()),
        ])
    }

    fn private_dir(&self, prepare_id: &str) -> Result<PathBuf> {
        validate_prepare_id(prepare_id)?;
        let dir = self.config.data_dir.join("commits").join(prepare_id);
        if dir.exists() {
            fs::remove_dir_all(&dir)?;
        }
        fs::create_dir_all(&dir)?;
        // `GIT_INDEX_FILE` and hook arguments are interpreted by child
        // processes whose working directory is the repository, so a relative
        // `data_dir` (the documented `DAMAIAN_DATA_DIR=.damaian` form) must be
        // resolved here, not left relative.
        Ok(fs::canonicalize(&dir)?)
    }

    fn record_path(&self, prepare_id: &str) -> PathBuf {
        self.config
            .data_dir
            .join("commits")
            .join(format!("{prepare_id}.json"))
    }

    fn save_record(&self, record: &CommitRecord) -> Result<()> {
        validate_prepare_id(&record.prepare_id)?;
        let path = self.record_path(&record.prepare_id);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let content = serde_json::to_string_pretty(record)
            .map_err(|error| ClientError::Io(format!("commit record serialization: {error}")))?;
        fs::write(path, content)?;
        Ok(())
    }

    fn audit_refusal(&self, session_id: &str, reason: &str, detail: &str) {
        let _ = self.audit_log.record(
            "commit_refused",
            &[
                ("actor", "user".to_string()),
                ("sessionId", session_id.to_string()),
                ("reason", reason.to_string()),
                ("detail", detail.to_string()),
            ],
        );
    }

    /// A file's blob identity without writing anything. A symlink's blob is
    /// its target, not the file it points at.
    fn blob_info(&self, root: &Path, path: &str, file_mode: bool) -> Result<Option<BlobInfo>> {
        let full = root.join(path);
        let metadata = match fs::symlink_metadata(&full) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let symlink = metadata.file_type().is_symlink();
        if !symlink && !metadata.is_file() {
            return Ok(None);
        }
        let (oid, content_sha256) = if symlink {
            let target = fs::read_link(&full)?;
            let bytes = target.as_os_str().as_bytes();
            (
                self.hash_object_stdin(root, bytes, false)?,
                Some(crate::hash::sha256(bytes)),
            )
        } else {
            (self.hash_object_path(root, path, false)?, None)
        };
        // The mode is the working tree's, not HEAD's: a chmod-only change has
        // the same blob id, and a file replaced by a symlink must become a
        // 120000 entry rather than its target's bytes under HEAD's mode. A
        // repository with `core.fileMode=false` ignores the executable bit, so
        // there the mode is HEAD's rather than inventing a change Git would not
        // report.
        let mode = if symlink {
            "120000".to_string()
        } else if file_mode {
            if metadata.permissions().mode() & 0o111 != 0 {
                "100755".to_string()
            } else {
                "100644".to_string()
            }
        } else {
            self.head_entry(root, path)?
                .map(|(mode, _)| mode)
                .unwrap_or_else(|| "100644".to_string())
        };
        Ok(Some(BlobInfo {
            oid,
            mode,
            size: metadata.len(),
            symlink,
            content_sha256,
        }))
    }

    fn write_blob(&self, root: &Path, path: &str, blob: &BlobInfo) -> Result<String> {
        if blob.symlink {
            let target = fs::read_link(root.join(path))?;
            self.hash_object_stdin(root, target.as_os_str().as_bytes(), true)
        } else {
            self.hash_object_path(root, path, true)
        }
    }

    fn hash_object_path(&self, root: &Path, path: &str, write: bool) -> Result<String> {
        let mut command = git(root, None);
        command.arg("hash-object");
        if write {
            command.arg("-w");
        }
        command.arg("--").arg(path);
        let output = command.output()?;
        if !output.status.success() {
            return Err(ClientError::Git(
                String::from_utf8_lossy(&output.stderr).to_string(),
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    fn hash_object_stdin(&self, root: &Path, bytes: &[u8], write: bool) -> Result<String> {
        // `-C root` so `-w` writes to this repository's object directory, not
        // whatever the shell's current directory happens to be.
        let mut command = git(root, None);
        command.args(["hash-object"]);
        if write {
            command.arg("-w");
        }
        command.arg("--stdin");
        command.stdin(Stdio::piped());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        let mut child = command.spawn()?;
        child
            .stdin
            .as_mut()
            .expect("stdin was piped")
            .write_all(bytes)?;
        let output = child.wait_with_output()?;
        if !output.status.success() {
            return Err(ClientError::Git(
                String::from_utf8_lossy(&output.stderr).to_string(),
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    /// The exact bytes Git will store for `path`, hashed and read back from a
    /// throwaway object directory. `hash-object` applies clean and EOL
    /// filters, so the working-tree file is not always the committed blob;
    /// the secret check has to see the blob itself. `None` when the blob is
    /// over `max_file_bytes` and therefore cannot be scanned.
    fn blob_bytes(
        &self,
        root: &Path,
        objects: &Path,
        path: &str,
        expected_oid: &str,
    ) -> Result<Option<Vec<u8>>> {
        let mut command = git(root, None);
        command.env("GIT_OBJECT_DIRECTORY", objects);
        command.args(["hash-object", "-w", "--"]).arg(path);
        let output = command.output()?;
        if !output.status.success() {
            return Err(ClientError::Git(format!(
                "hash-object failed for {path}: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        let oid = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if oid != expected_oid {
            return Err(ClientError::Git(format!(
                "The blob for {path} changed while it was being scanned."
            )));
        }
        let mut command = git(root, None);
        command.env("GIT_OBJECT_DIRECTORY", objects);
        command.args(["cat-file", "-s", expected_oid]);
        let output = command.output()?;
        if !output.status.success() {
            return Err(ClientError::Git(format!(
                "cat-file failed for {path}: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        let size = String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse::<u64>()
            .unwrap_or(0);
        if size > self.config.max_file_bytes {
            return Ok(None);
        }
        let mut command = git(root, None);
        command.env("GIT_OBJECT_DIRECTORY", objects);
        command.args(["cat-file", "blob", expected_oid]);
        let output = command.output()?;
        if !output.status.success() {
            return Err(ClientError::Git(format!(
                "cat-file failed for {path}: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(Some(output.stdout))
    }

    /// `git commit`'s message cleanup: trailing whitespace, blank-line runs
    /// and `#` comment lines are removed. `commit-tree -F` writes the file
    /// verbatim, so the comparison and the committed text both need this.
    fn cleanup_message(
        &self,
        root: &Path,
        message: &str,
    ) -> std::result::Result<String, CommitError> {
        let mut command = git(root, None);
        command.args(["stripspace", "--strip-comments"]);
        command.stdin(Stdio::piped());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|error| CommitError::Engine(error.to_string()))?;
        child
            .stdin
            .as_mut()
            .expect("stdin was piped")
            .write_all(message.as_bytes())
            .map_err(|error| CommitError::Engine(error.to_string()))?;
        let output = child
            .wait_with_output()
            .map_err(|error| CommitError::Engine(error.to_string()))?;
        if !output.status.success() {
            return Err(CommitError::Engine(format!(
                "stripspace failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_string())
    }

    /// The stage-0 entry the user's real index holds for `path`, if exactly
    /// one. An unmerged path has several and is left alone.
    fn index_entry(&self, root: &Path, path: &str) -> Result<Option<IndexEntry>> {
        let output = self.git_output(root, &["ls-files", "-s", "-z", "--", path])?;
        if !output.status.success() {
            return Ok(None);
        }
        let mut entries = Vec::new();
        for record in output.stdout.split(|&byte| byte == 0) {
            if record.is_empty() {
                continue;
            }
            let text = String::from_utf8_lossy(record);
            let Some((meta, _name)) = text.split_once('\t') else {
                continue;
            };
            let mut fields = meta.split_whitespace();
            let mode = fields.next().unwrap_or_default().to_string();
            let oid = fields.next().unwrap_or_default().to_string();
            let stage = fields.next().unwrap_or_default();
            entries.push((mode, oid, stage.to_string()));
        }
        match entries.as_slice() {
            [(mode, oid, stage)] if stage == "0" => Ok(Some(IndexEntry {
                mode: mode.clone(),
                oid: oid.clone(),
            })),
            _ => Ok(None),
        }
    }

    /// Make the real index agree with the new commit for the committed paths,
    /// the way `git commit --only` leaves it. An entry is only rewritten when
    /// it still equals the old HEAD's entry; a path the user staged
    /// differently is theirs and stays untouched.
    fn sync_user_index(
        &self,
        root: &Path,
        selected: &[CommitCandidate],
        old_head: Option<&str>,
        new_commit: &str,
    ) -> Result<()> {
        if selected.is_empty() {
            return Ok(());
        }
        let old = self.tree_entries_for(root, old_head)?;
        let new = self.tree_entries_for(root, Some(new_commit))?;
        let zero = "0".repeat(new_commit.len());
        let mut info = String::new();
        for candidate in selected {
            let path = &candidate.path;
            let current = self.index_entry(root, path)?;
            let matches_old = match (&current, old.get(path)) {
                (Some(entry), Some((mode, oid))) => &entry.mode == mode && &entry.oid == oid,
                (None, None) => true,
                _ => false,
            };
            if !matches_old {
                continue;
            }
            match new.get(path) {
                Some((mode, oid)) => info.push_str(&format!("{mode} {oid}\t{path}\0")),
                None => info.push_str(&format!("0 {zero}\t{path}\0")),
            }
        }
        if info.is_empty() {
            return Ok(());
        }
        let mut command = git(root, None);
        command.args(["update-index", "-z", "--index-info"]);
        command.stdin(Stdio::piped());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        let mut child = command.spawn()?;
        child
            .stdin
            .as_mut()
            .expect("stdin was piped")
            .write_all(info.as_bytes())?;
        let output = child.wait_with_output()?;
        if !output.status.success() {
            return Err(ClientError::Git(format!(
                "update-index failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(())
    }

    fn head_entry(&self, root: &Path, path: &str) -> Result<Option<(String, String)>> {
        if self
            .git_line(root, &["rev-parse", "--verify", "-q", "HEAD"])?
            .is_none()
        {
            return Ok(None);
        }
        let mut command = git(root, None);
        command.args(["ls-tree", "-z", "HEAD", "--"]).arg(path);
        let output = command.output()?;
        if !output.status.success() {
            return Ok(None);
        }
        let record = output
            .stdout
            .split(|&byte| byte == 0)
            .find(|record| !record.is_empty());
        let Some(record) = record else {
            return Ok(None);
        };
        let text = String::from_utf8_lossy(record);
        let Some((meta, _name)) = text.split_once('\t') else {
            return Ok(None);
        };
        let mut fields = meta.split_whitespace();
        let mode = fields.next().unwrap_or_default().to_string();
        let _kind = fields.next();
        let oid = fields.next().unwrap_or_default().to_string();
        Ok(Some((mode, oid)))
    }

    fn head_has(&self, root: &Path, path: &str) -> Result<bool> {
        Ok(self.head_entry(root, path)?.is_some())
    }

    fn tree_entries(
        &self,
        root: &Path,
        head: Option<&str>,
    ) -> Result<BTreeMap<String, (String, String)>> {
        self.tree_entries_for(root, head)
    }

    fn tree_entries_for(
        &self,
        root: &Path,
        revision: Option<&str>,
    ) -> Result<BTreeMap<String, (String, String)>> {
        let Some(revision) = revision else {
            return Ok(BTreeMap::new());
        };
        let mut command = git(root, None);
        command
            .args(["ls-tree", "-r", "-z", "--full-tree"])
            .arg(revision);
        let output = command.output()?;
        if !output.status.success() {
            return Err(ClientError::Git(
                String::from_utf8_lossy(&output.stderr).to_string(),
            ));
        }
        let mut entries = BTreeMap::new();
        for record in output.stdout.split(|&byte| byte == 0) {
            if record.is_empty() {
                continue;
            }
            let text = String::from_utf8_lossy(record);
            let Some((meta, path)) = text.split_once('\t') else {
                continue;
            };
            let mut fields = meta.split_whitespace();
            let mode = fields.next().unwrap_or_default().to_string();
            let _kind = fields.next();
            let oid = fields.next().unwrap_or_default().to_string();
            entries.insert(path.to_string(), (mode, oid));
        }
        Ok(entries)
    }

    fn git_path(&self, root: &Path, name: &str) -> Result<PathBuf> {
        let value = self
            .git_line(root, &["rev-parse", "--git-path", name])?
            .unwrap_or_else(|| name.to_string());
        let path = PathBuf::from(value);
        Ok(if path.is_absolute() {
            path
        } else {
            root.join(path)
        })
    }

    fn git_line(&self, root: &Path, args: &[&str]) -> Result<Option<String>> {
        let output = self.git_output(root, args)?;
        let line = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Ok((output.status.success() && !line.is_empty()).then_some(line))
    }

    fn git_output(&self, root: &Path, args: &[&str]) -> Result<Output> {
        let mut command = git(root, None);
        command.args(args);
        Ok(command.output()?)
    }
}

struct PendingAcceptance {
    applied_hash: Option<String>,
    hunks: Vec<String>,
    /// Damaian wrote it, or an earlier uncommitted change of it, by itself.
    automatic: bool,
}

/// What the newest checkpoint of the session says about a path.
struct CheckpointEntry {
    file: crate::checkpoint::CheckpointFile,
    /// Its task wrote changes without a review, so the files that a command of
    /// the task changed belong to it too.
    unreviewed_task: bool,
}

/// A rename carries a source deletion; a copy does not, because its source
/// stays in place. Kept as a function so the copy case is testable without
/// depending on a Git version that reports `C` records.
fn carries_rename_source(change: &GitFileStatus) -> bool {
    change.renamed_from.is_some() && change.copied_from.is_none()
}

/// The session's recorded check evidence, judged against `files` as they are
/// on disk now, or `None` when the session recorded none. The reduction both a
/// commit (spec 35) and a pull request's validation section (spec 37 §5.6)
/// quote: a check whose files changed since it ran is `stale`, whatever its
/// exit code was.
pub(crate) fn session_verification_report(
    store: &SessionStore,
    session_id: &str,
    root: &Path,
    files: &[String],
    plan: &TaskPlan,
) -> Result<Option<VerificationReport>> {
    let events = store.read_verification_events(session_id, &[])?;
    if events.is_empty() {
        return Ok(None);
    }
    let state = fold_verification(events.iter());
    let mut paths = files.iter().cloned().collect::<BTreeSet<_>>();
    for run in state.checks.values() {
        paths.extend(run.file_hashes.keys().cloned());
    }
    let mut current_hashes = BTreeMap::new();
    for path in paths {
        let full = root.join(&path);
        if full.exists()
            && let Ok(hash) = crate::hash::file_hash(full)
        {
            current_hashes.insert(path, hash);
        }
    }
    Ok(Some(VerificationReport::build(
        &state,
        plan,
        files,
        &current_hashes,
    )))
}

fn verification_summary(report: &VerificationReport) -> String {
    if report.due {
        return "Verification is due and has not run.".to_string();
    }
    if report.passed.is_empty()
        && report.failed.is_empty()
        && report.stale.is_empty()
        && report.skipped.is_empty()
    {
        return "No passing check evidence.".to_string();
    }
    let mut parts = Vec::new();
    if !report.passed.is_empty() {
        parts.push(format!("{} checks passed", report.passed.len()));
    }
    if !report.failed.is_empty() {
        parts.push(format!("{} failed", report.failed.len()));
    }
    if !report.stale.is_empty() {
        parts.push(format!("{} stale", report.stale.len()));
    }
    if !report.skipped.is_empty() {
        parts.push(format!("{} skipped", report.skipped.len()));
    }
    format!("Verification: {}.", parts.join(", "))
}

/// A preparation id is Damaian's own file name, never a path. It arrives from
/// the shell and names both a record file and a directory this module deletes,
/// so `../` must be refused rather than resolved.
fn validate_prepare_id(prepare_id: &str) -> Result<()> {
    let valid = prepare_id.strip_prefix("commit_").is_some_and(|rest| {
        !rest.is_empty()
            && rest.len() <= 128
            && rest
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    });
    if valid {
        Ok(())
    } else {
        Err(ClientError::InvalidInput(format!(
            "Invalid commit preparation id: {prepare_id}"
        )))
    }
}

/// A throwaway object directory. `git hash-object -w` writes the filtered blob
/// here so the secret scan can read exactly the bytes Git would store, without
/// putting an unapproved secret into the repository's own object store.
struct ScanObjects {
    path: PathBuf,
}

impl ScanObjects {
    fn create(data_dir: &Path, prepare_id: &str) -> Result<Self> {
        let path = data_dir
            .join("commits")
            .join(prepare_id)
            .join("scan-objects");
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScanObjects {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn git(root: &Path, index: Option<&Path>) -> Command {
    let mut command = Command::new("git");
    command
        .args(["--no-optional-locks", "-c", "core.fsmonitor=false", "-C"])
        .arg(root)
        .stdin(Stdio::null());
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    command
}

fn expect_success(mut command: Command, step: &str) -> std::result::Result<(), CommitError> {
    let output = command
        .output()
        .map_err(|error| CommitError::Engine(format!("{step} could not run: {error}")))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(CommitError::Engine(format!(
            "{step} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

fn write_tree(root: &Path, index: &Path) -> std::result::Result<String, CommitError> {
    let mut command = git(root, Some(index));
    command.arg("write-tree");
    let output = command
        .output()
        .map_err(|error| CommitError::Engine(error.to_string()))?;
    if !output.status.success() {
        return Err(CommitError::Engine(format!(
            "write-tree failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn git_spawn_error(error: std::io::Error) -> CommitError {
    CommitError::Engine(format!("git could not start: {error}"))
}

/// Single-quote a path for the configured shell. Hooks are executed through
/// the shell path `CommandRunner` already uses, so a path with a space or a
/// quote must arrive as one word.
pub(crate) fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// A prompt that only says to go on names nothing a commit did (spec 89).
fn is_bare_continuation(prompt: &str) -> bool {
    let words = prompt
        .trim()
        .trim_end_matches(['.', '!'])
        .to_ascii_lowercase();
    matches!(
        words.as_str(),
        "continue" | "go on" | "go ahead" | "proceed" | "next" | "yes" | "ok" | "okay" | "do it"
    )
}

/// The first line of a prompt, cut at a word to at most 72 characters, so a
/// long request does not become the whole subject line (spec 89).
fn commit_summary(prompt: &str) -> String {
    const LIMIT: usize = 72;
    let line = prompt
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    if line.chars().count() <= LIMIT {
        return line.to_string();
    }
    let cut: String = line.chars().take(LIMIT).collect();
    match cut.rfind(' ') {
        Some(space) if space > 0 => cut[..space].to_string(),
        _ => cut,
    }
}

/// Kept so a test can prove the private index is a file under the data
/// directory rather than the repository's own, without duplicating the layout.
#[cfg(test)]
fn private_index_path(data_dir: &Path, prepare_id: &str) -> PathBuf {
    data_dir.join("commits").join(prepare_id).join("index")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_commit_summary_is_the_prompts_first_line_cut_at_a_word() {
        assert_eq!(commit_summary("Add a commit flow"), "Add a commit flow");
        assert_eq!(
            commit_summary("\nImplement a new spec end to end.\nMore detail."),
            "Implement a new spec end to end."
        );
        let long = "word ".repeat(30);
        let summary = commit_summary(&long);
        assert!(summary.chars().count() <= 72, "{summary}");
        assert!(!summary.ends_with(' '));
    }

    #[test]
    fn a_bare_continuation_names_nothing() {
        for prompt in ["continue", "Continue.", " go on ", "OK"] {
            assert!(is_bare_continuation(prompt), "{prompt}");
        }
        assert!(!is_bare_continuation("continue the refactor of the parser"));
    }

    #[test]
    fn a_hook_path_is_quoted_as_one_shell_word() {
        assert_eq!(shell_quote("/tmp/a b"), "'/tmp/a b'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn the_private_index_lives_under_the_data_directory() {
        let path = private_index_path(Path::new("/data"), "commit_x");
        assert_eq!(path, Path::new("/data/commits/commit_x/index"));
        assert!(!path.starts_with(".git"));
    }

    #[test]
    fn a_copy_record_carries_no_rename_source() {
        let copy = GitFileStatus {
            path: "c.txt".to_string(),
            raw: String::new(),
            staged: true,
            worktree: false,
            untracked: false,
            conflicted: false,
            renamed_from: None,
            copied_from: Some("a.txt".to_string()),
        };
        assert!(!carries_rename_source(&copy));
        let rename = GitFileStatus {
            path: "b.txt".to_string(),
            renamed_from: Some("a.txt".to_string()),
            copied_from: None,
            ..copy
        };
        assert!(carries_rename_source(&rename));
    }

    #[test]
    fn a_candidate_label_explains_an_edited_acceptance() {
        assert!(
            CommitCandidateSource::AcceptedThenEdited
                .label()
                .contains("edited by hand")
        );
        assert!(!CommitCandidateSource::AcceptedThenEdited.selected_by_default());
        assert!(CommitCandidateSource::AcceptedPatch.selected_by_default());
    }
}
