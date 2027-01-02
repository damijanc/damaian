use crate::audit::AuditLog;
use crate::cancel::CancelToken;
use crate::chat::{ToolAction, apply_protected_paths_reminder};
use crate::checkpoint::{
    CheckpointConversation, CheckpointManifest, CheckpointOrigin, CheckpointPath,
    CheckpointRequest, CheckpointStore,
};
use crate::config::Config;
use crate::context_manager::{ContextManager, ContextPlan, ContextRequest, PromptSectionName};
use crate::error::{ClientError, Result};
use crate::finding::{Finding, FindingDraft, FindingSource, Severity};
use crate::hash::{create_id, repository_id_for_root};
use crate::hooks::{HookContext, HookDispatcher, HookEvent, HookOutcome, Verdict};
use crate::indexer::ProjectIndexer;
use crate::mode::{SessionMode, permits, profile_permits, refusal_message};
use crate::model::{ModelAdapter, ModelMessage, ModelRequest, ModelRun, TokenUsage};
use crate::patch_engine::{
    GeneratedSecretWarning, PatchApplyResult, PatchEngine, ProposedChange, ProposedPatch,
    StalePatch,
};
use crate::patch_rework::{
    PatchRework, rejection_notice, render_rejection_prompt, render_rework_prompt, rework_notice,
};
use crate::path_policy::PathPolicy;
use crate::protected_paths::{ensure_patch_paths_allowed, record_task_protected_paths_from_prompt};
use crate::secret_scanner::SecretScanner;
use crate::session::{
    CallModel, PatchEvents, PatchFileDecision, PatchFileState, PatchRolledBack, Session,
    SessionStore, Task, TaskStatus,
};
use crate::verification::{VerificationEvent, fold_verification};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const EDIT_FORMAT_HEADER: &str = "DAMAIAN_EDIT_V1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedEdit {
    pub summary: String,
    pub changes: Vec<ProposedChange>,
}

/// A change expressed as the text it replaces rather than the file it rewrites.
///
/// Spec 47 §5.3. The anchor must match **exactly once**: zero matches and two
/// matches are both refusals, because the alternative — picking one — is a
/// wrong-region write that only a human reading the diff would catch, and that
/// is the one review step this spec must not lean on harder than it already
/// does. A stale view of the file therefore lands in a refusal rather than in
/// the wrong place, which is why this anchors on text and not a line range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionEdit {
    pub path: String,
    pub old_text: String,
    pub new_text: String,
}

/// Converts anchored edits into the same [`ProposedChange`] a whole-file
/// proposal produces.
///
/// This is what keeps requirement 4's promise structurally rather than by
/// assertion: `PatchEngine::create_patch` re-reads the old file and diffs
/// against `new_content`, so it cannot tell a spliced change from a whole-file
/// one. Diff review, hunk selection, redaction, checkpointing and audit are
/// untouched because nothing downstream can distinguish them.
pub fn region_edits_to_changes(
    root: impl AsRef<Path>,
    path_policy: &crate::path_policy::PathPolicy,
    edits: &[RegionEdit],
) -> Result<Vec<ProposedChange>> {
    let mut changes: Vec<ProposedChange> = Vec::new();
    for edit in edits {
        if edit.old_text.is_empty() {
            return Err(ClientError::InvalidInput(format!(
                "{}: old_text is empty; use propose_patch to create a file",
                edit.path
            )));
        }
        let target = path_policy.resolve_for_write(&root, &edit.path)?;
        path_policy.assert_not_restricted(&target.relative_path, false)?;

        // A second edit to the same file builds on the first. Reading from disk
        // each time would compute the second against content the first already
        // replaced, and silently drop one of them.
        let current = match changes
            .iter()
            .find(|change| change.path == target.relative_path)
        {
            Some(existing) => existing.new_content.clone(),
            None => fs::read_to_string(&target.absolute_path)?,
        };

        let count = current.matches(&edit.old_text).count();
        if count == 0 {
            return Err(ClientError::InvalidInput(format!(
                "{}: old_text did not match; the file may have changed since you read it",
                target.relative_path
            )));
        }
        if count > 1 {
            return Err(ClientError::InvalidInput(format!(
                "{}: old_text matched {count} times; include more context so it matches once",
                target.relative_path
            )));
        }
        let new_content = current.replacen(&edit.old_text, &edit.new_text, 1);

        match changes
            .iter_mut()
            .find(|change| change.path == target.relative_path)
        {
            Some(existing) => existing.new_content = new_content,
            None => changes.push(ProposedChange {
                path: target.relative_path,
                new_content,
                status: Some("modified".to_string()),
                allow_restricted: false,
            }),
        }
    }
    Ok(changes)
}

// No `Eq`: it carries a `ModelRun`, whose `reported_cost` is an `Option<f64>`.
#[derive(Debug, Clone, PartialEq)]
pub struct EditProposalResult {
    pub session: Session,
    pub task: Task,
    pub model_run: ModelRun,
    pub patch: ProposedPatch,
    pub context_files: Vec<String>,
    pub raw_model_output: String,
}

/// The stored status of a patch refused because its files changed after its
/// preview (spec 115). Recovery and the pending-decision readers treat it as
/// settled; it is never applied.
pub const PATCH_SUPERSEDED: &str = "superseded";

/// One decided patch as a reloaded conversation shows it (spec 120 §5.4):
/// enough for its line, and no diff.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPatch {
    pub patch_id: String,
    pub task_id: String,
    /// `None` when the stored patch can no longer be read.
    pub title: Option<String>,
    pub files: Vec<SessionPatchFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPatchFile {
    pub path: String,
    pub state: PatchFileState,
    /// Empty means "not recorded" (see [`crate::session::PatchFileReview`]).
    pub accepted_hunks: Vec<String>,
    /// Lines added and removed: by the accepted hunks where those are
    /// recorded, otherwise by the file's whole change. `None` when the stored
    /// patch can no longer be read.
    pub additions: Option<usize>,
    pub deletions: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct PatchStore {
    data_dir: PathBuf,
}

impl PatchStore {
    pub fn new(data_dir: impl AsRef<Path>) -> Self {
        Self {
            data_dir: data_dir.as_ref().to_path_buf(),
        }
    }

    pub fn save(&self, patch: &ProposedPatch) -> Result<PathBuf> {
        let path = self.path_for(&patch.id);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, serialize_patch(patch))?;
        Ok(path)
    }

    pub fn load(&self, patch_id: &str) -> Result<ProposedPatch> {
        let path = self.path_for(patch_id);
        let content = fs::read_to_string(path)?;
        deserialize_patch(&content)
    }

    pub fn mark_rejected(&self, patch_id: &str, rejected_by: &str) -> Result<PathBuf> {
        let source = self.path_for(patch_id);
        let rejected = self
            .data_dir
            .join("patches")
            .join("rejected")
            .join(format!("{patch_id}.dpatch"));
        if let Some(parent) = rejected.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut content = fs::read_to_string(&source)?;
        content.push_str(&format!(
            "\nREJECTED_BY {}\n{}\n",
            rejected_by.len(),
            rejected_by
        ));
        fs::write(&rejected, content)?;
        Ok(rejected)
    }

    pub fn mark_rejected_paths(
        &self,
        patch: &ProposedPatch,
        rejected_paths: &[String],
        rejected_by: &str,
    ) -> Result<PathBuf> {
        let known_paths = patch
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>();
        let unknown = rejected_paths
            .iter()
            .find(|path| !known_paths.contains(&path.as_str()));
        if let Some(path) = unknown {
            return Err(ClientError::InvalidInput(format!(
                "Selected patch file was not found: {path}"
            )));
        }
        if rejected_paths.is_empty() {
            return Err(ClientError::InvalidInput(
                "No patch files selected for rejection".to_string(),
            ));
        }

        let rejected = self.data_dir.join("patches").join("rejected").join(format!(
            "{}-files-{}.dpatch",
            patch.id,
            create_id("reject")
        ));
        if let Some(parent) = rejected.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut content = serialize_patch(patch);
        content.push_str(&format!(
            "\nREJECTED_BY {}\n{}\nREJECTED_FILE_COUNT {}\n{}\n",
            rejected_by.len(),
            rejected_by,
            rejected_paths.len().to_string().len(),
            rejected_paths.len()
        ));
        for path in rejected_paths {
            write_field(&mut content, "REJECTED_PATH", path);
        }
        fs::write(&rejected, content)?;
        Ok(rejected)
    }

    fn path_for(&self, patch_id: &str) -> PathBuf {
        self.data_dir
            .join("patches")
            .join("pending")
            .join(format!("{patch_id}.dpatch"))
    }
}

/// Who a change is recorded for when nobody clicked (spec 128). Never the
/// name of a person or of the window.
pub(crate) const AUTO_APPLY_ACTOR: &str = "auto_apply";

/// What became of a change that nobody clicked for.
#[derive(Debug)]
pub(crate) enum AutomaticApply {
    Written(PatchApplyResult),
    /// Nothing was written: the patch has to wait for the user.
    NeedsReview(ReviewNeeded),
}

/// What only the apply step can find out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReviewNeeded {
    /// The id of the `before_patch_apply` hook that asked for an approval.
    Hook(String),
    NoCheckpoint,
}

/// Whether the turn's checkpoint can bring back every file of the patch.
fn holds_every_file(manifest: &CheckpointManifest, patch: &ProposedPatch) -> bool {
    patch.files.iter().all(|file| {
        manifest
            .files
            .iter()
            .any(|snapshot| snapshot.path == file.path)
    })
}

#[derive(Debug, Clone)]
pub struct EditOrchestrator {
    config: Config,
    scanner: SecretScanner,
    audit_log: AuditLog,
    indexer: ProjectIndexer,
    context_manager: ContextManager,
    session_store: SessionStore,
    patch_engine: PatchEngine,
    patch_store: PatchStore,
    checkpoint_store: CheckpointStore,
    hooks: HookDispatcher,
}

impl EditOrchestrator {
    // Dependency-injection constructor: every argument is a collaborator the
    // orchestrator needs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config: Config,
        scanner: SecretScanner,
        audit_log: AuditLog,
        indexer: ProjectIndexer,
        context_manager: ContextManager,
        session_store: SessionStore,
        patch_engine: PatchEngine,
        patch_store: PatchStore,
        checkpoint_store: CheckpointStore,
        hooks: HookDispatcher,
    ) -> Self {
        Self {
            config,
            scanner,
            audit_log,
            indexer,
            context_manager,
            session_store,
            patch_engine,
            patch_store,
            checkpoint_store,
            hooks,
        }
    }

    /// Marks a proposal's task failed and records why, then hands the error
    /// back so callers can keep using `?`. Both writes are best-effort: losing
    /// the journal or audit entry must not replace the real error with a
    /// bookkeeping one.
    fn record_edit_failure(
        &self,
        session_id: &str,
        task: &Task,
        error: ClientError,
    ) -> ClientError {
        let _ = self.session_store.update_task_status(
            task,
            TaskStatus::Failed,
            Some(&error.to_string()),
        );
        let _ = self.audit_log.record(
            "edit_failed",
            &[
                ("actor", "system".to_string()),
                ("sessionId", session_id.to_string()),
                ("taskId", task.id.clone()),
                ("status", error.code().to_string()),
                ("error", error.to_string()),
            ],
        );
        error
    }

    /// Refuses unless the permission profile and `session_id`'s mode both
    /// allow a mutation proposal. The profile is not a property of a session,
    /// so it is asked even with an empty id: the carve-out a legacy patch and
    /// the CLI's sessionless `propose-edit` rely on covers the mode only
    /// (spec 31 Task 5, deviation 6).
    fn refuse_unless_mode_and_profile_permit_patches(&self, session_id: &str) -> Result<()> {
        let action = ToolAction::ProposePatch(GeneratedEdit {
            summary: String::new(),
            changes: Vec::new(),
        });
        let capabilities = self.config.profile_capabilities();
        let permission = if session_id.is_empty() {
            profile_permits(&capabilities, &action, None)
        } else {
            permits(
                self.session_store.session_mode(session_id),
                &capabilities,
                &action,
                None,
                None,
            )
        };
        if permission.is_allowed() {
            Ok(())
        } else {
            // `AccessDenied`, not `PolicyBlocked`: the latter already means the
            // command policy blocked something, and a mode or profile is a
            // boundary the user chose, not a policy verdict.
            Err(ClientError::AccessDenied(refusal_message(permission)))
        }
    }

    /// Runs one patch event's hooks, then the commands they asked for, and
    /// answers the warnings a caller must show beside the result (spec 32
    /// `context.md` §4, §9, §10). Findings are recorded in the patch's
    /// session when it has one. A legacy patch has no log to record them in,
    /// and §9 refuses requested commands where there is no task, so those are
    /// reported as warnings instead of run.
    fn run_patch_hooks(
        &self,
        event: HookEvent,
        payload: serde_json::Value,
        session: Option<&Session>,
        task_id: Option<&str>,
        repository_root: &Path,
    ) -> (HookOutcome, Vec<String>) {
        let ctx = HookContext::root();
        let parts = self.hooks.envelope_parts(session, task_id, payload);
        let mut outcome = self.hooks.dispatch(event, parts, repository_root, &ctx);
        let mut warnings = outcome.warnings.clone();
        if outcome.verdict == Verdict::RequestApproval {
            warnings.extend(
                outcome
                    .reasons
                    .iter()
                    .map(|(hook_id, reason)| format!("hook `{hook_id}`: {reason}")),
            );
        }
        let mut findings = std::mem::take(&mut outcome.findings);
        match session {
            Some(session) => {
                if !outcome.commands.is_empty() {
                    let task = task_id.and_then(|id| {
                        self.session_store
                            .read_tasks(&session.id)
                            .ok()?
                            .into_iter()
                            .find(|task| task.id == id)
                    });
                    let mode = self.session_store.session_mode(&session.id);
                    let requested = self.hooks.run_requested_commands(
                        &mut outcome,
                        session,
                        task.as_ref(),
                        mode,
                        repository_root,
                        &ctx,
                    );
                    warnings.extend(
                        requested
                            .iter()
                            .map(|finding| finding.summary().to_string()),
                    );
                    findings.extend(requested);
                }
                for finding in &findings {
                    // A patch that applies is not undone by a finding that
                    // could not be journalled.
                    let _ = self.session_store.record_finding(&session.id, finding);
                }
            }
            None => {
                if !outcome.commands.is_empty() {
                    warnings.push(format!(
                        "{} requested command(s) were not run: the patch has no session",
                        outcome.commands.len()
                    ));
                    outcome.commands.clear();
                }
            }
        }
        (outcome, warnings)
    }

    /// Applies the narrow direct-user grammar to this flow's prompt and shows a
    /// refusal as an engine line. The edit flow starts its own task from the
    /// user's request, so this is an original direct-user boundary too.
    fn record_direct_prompt_protected_paths(
        &self,
        repository_root: &Path,
        session_id: &str,
        task_id: &str,
        prompt: &str,
    ) -> Result<()> {
        let result = record_task_protected_paths_from_prompt(
            &self.session_store,
            &PathPolicy::new(&self.config),
            repository_root,
            session_id,
            task_id,
            prompt,
        )?;
        match result {
            crate::protected_paths::ProtectedPathPromptResult::NoRequest => Ok(()),
            crate::protected_paths::ProtectedPathPromptResult::Refused(error) => self
                .announce_protected_path_refusal(
                    session_id,
                    task_id,
                    &format!("Protected paths were not recorded: {error}"),
                ),
            crate::protected_paths::ProtectedPathPromptResult::Recorded(update) => {
                for refusal in &update.refused {
                    self.announce_protected_path_refusal(
                        session_id,
                        task_id,
                        &format!("Protected path was not recorded: {}", refusal.message()),
                    )?;
                }
                Ok(())
            }
        }
    }

    fn announce_protected_path_refusal(
        &self,
        session_id: &str,
        task_id: &str,
        message: &str,
    ) -> Result<()> {
        self.session_store.append_message_with_kind(
            session_id,
            Some(task_id),
            "assistant",
            message,
            Some("protected_path_refusal"),
        )?;
        self.audit_log.record(
            "task_protected_path_refusal",
            &[
                ("actor", "system".to_string()),
                ("sessionId", session_id.to_string()),
                ("taskId", task_id.to_string()),
                ("message", message.to_string()),
            ],
        )?;
        Ok(())
    }

    fn ensure_patch_not_protected(
        &self,
        session_id: &str,
        task_id: &str,
        patch: &ProposedPatch,
    ) -> Result<()> {
        let active = self
            .session_store
            .task_protected_paths(session_id, task_id)?;
        ensure_patch_paths_allowed(&active, patch.files.iter().map(|file| file.path.as_str()))
    }

    /// Repeats the fence against the task's current protections at apply time.
    ///
    /// Only the selected files matter: a partial review may apply unrelated
    /// selected files and must still refuse a selected protected one. This runs
    /// before the apply marker, checkpoint and any write, so a refusal leaves
    /// no action, decision or `verification_due`.
    fn ensure_selected_patch_files_not_protected(
        &self,
        patch: &ProposedPatch,
        approved_paths: Option<&[String]>,
    ) -> Result<()> {
        if patch.session_id.is_empty() {
            return Ok(());
        }
        let Some(task_id) = patch.task_id.as_deref() else {
            return Ok(());
        };
        let active = self
            .session_store
            .task_protected_paths(&patch.session_id, task_id)?;
        let selected = patch
            .files
            .iter()
            .filter(|file| approved_paths.is_none_or(|paths| paths.contains(&file.path)))
            .map(|file| file.path.as_str());
        ensure_patch_paths_allowed(&active, selected)
    }

    /// Proposes a patch from one prompt, in a session of its own.
    ///
    /// `origin_session_id` is the chat session the user asked from, if any.
    /// Its mode is checked before anything is created or any model is called,
    /// and it is stored on the patch so apply re-checks it. The edit session
    /// itself has no mode event and would always read as Code, which is how an
    /// Ask-mode conversation used to get an applicable patch through this flow
    /// (spec 20 §7.3).
    pub fn propose_edit(
        &self,
        repository_root: impl AsRef<Path>,
        prompt: &str,
        explicit_paths: &[String],
        origin_session_id: Option<&str>,
        model_adapter: &mut dyn ModelAdapter,
    ) -> Result<EditProposalResult> {
        let origin_session_id = origin_session_id.unwrap_or_default();
        // An unknown id would read as Code, the default, so a typo or a stale
        // id must not pass as permission.
        if !origin_session_id.is_empty()
            && self
                .session_store
                .read_session(origin_session_id)?
                .is_none()
        {
            return Err(ClientError::InvalidInput(format!(
                "Unknown session: {origin_session_id}"
            )));
        }
        self.refuse_unless_mode_and_profile_permit_patches(origin_session_id)?;
        let index = crate::index_cache::IndexCache::get_or_build(&self.indexer, &repository_root)?;
        let session = self
            .session_store
            .create_session(&index.repository_id, &edit_session_title(prompt))?;
        // Before the turn's own events, so a rewind takes the prompt with it.
        let position = self.session_store.latest_event_seq(&session.id)?;
        let mut task = self.session_store.create_task(
            &session.id,
            prompt,
            &self.config.model_provider,
            &self.config.model_name,
        )?;
        // As in `chat.rs`: the next work is read-only context assembly.
        task = self
            .session_store
            .update_task_status(&task, TaskStatus::PreparingContext, None)?;
        let user_message =
            self.session_store
                .append_message(&session.id, Some(&task.id), "user", prompt)?;
        self.record_direct_prompt_protected_paths(
            repository_root.as_ref(),
            &session.id,
            &task.id,
            prompt,
        )?;
        // Best-effort, as in the chat flow: an edit proposal that cannot be
        // checkpointed is still worth showing the user.
        if let Err(error) = self.checkpoint_store.create_checkpoint(
            repository_root.as_ref(),
            CheckpointRequest {
                session_id: &session.id,
                task_id: Some(&task.id),
                user_message_id: Some(&user_message.id),
                summary: &format!("Before: {}", edit_session_title(prompt)),
                conversation: CheckpointConversation {
                    last_event_seq: position,
                    task_status: TaskStatus::PreparingContext.as_str().to_string(),
                },
                pending_approvals: Vec::new(),
                paths: Vec::new(),
            },
        ) {
            let _ = self.audit_log.record(
                "checkpoint_creation_failed",
                &[
                    ("actor", "system".to_string()),
                    ("sessionId", session.id.clone()),
                    ("taskId", task.id.clone()),
                    ("error", error.to_string()),
                ],
            );
        }

        // Spec 32 `context.md` §3: the edit flow is a context assembly too, so
        // a rule like "never put secrets/ into a prompt" holds here. No
        // approval step exists, so `request_approval` denies (§4).
        let hook_context = {
            let ctx = HookContext::root();
            let parts = self.hooks.envelope_parts(
                Some(&session),
                Some(&task.id),
                serde_json::json!({"flow": "edit", "explicitPaths": explicit_paths}),
            );
            let outcome = self.hooks.dispatch(
                HookEvent::BeforeContext,
                parts,
                repository_root.as_ref(),
                &ctx,
            );
            if matches!(outcome.verdict, Verdict::Deny | Verdict::RequestApproval) {
                return Err(self.record_edit_failure(
                    &session.id,
                    &task,
                    ClientError::PolicyBlocked(hook_refusal(&outcome)),
                ));
            }
            for finding in &outcome.findings {
                let _ = self.session_store.record_finding(&session.id, finding);
            }
            outcome.context
        };
        // The edit is proposed from the user's chat session, so that session's
        // pins and restriction govern it too (spec 27 §5.4). An edit with no
        // origin session has none.
        let context_pins = if origin_session_id.is_empty() {
            Vec::new()
        } else {
            self.session_store
                .context_pins(origin_session_id)
                .unwrap_or_default()
        };
        let context_restriction = if origin_session_id.is_empty() {
            None
        } else {
            self.session_store.context_restriction(origin_session_id)?
        };
        // Spec 118 §5.5, D15: an edit proposed within a task with an active
        // skill gets the same `skill_instruction` item and prompt sentence.
        // The skill is re-selected against the current package, so a file
        // changed since the user selected it is dropped rather than followed
        // under an old review.
        let skill = if origin_session_id.is_empty() {
            None
        } else {
            let origin_mode = self.session_store.session_mode(origin_session_id);
            let latest_task = self
                .session_store
                .read_tasks(origin_session_id)?
                .last()
                .map(|task| task.id.clone());
            match latest_task {
                Some(origin_task_id) => {
                    match self
                        .session_store
                        .selected_skill_for_task_chain(origin_session_id, &origin_task_id)?
                    {
                        Some(selection) => match crate::skills::select_skill(
                            &self.config,
                            repository_root.as_ref(),
                            origin_mode,
                            &selection.name,
                            selection.selected_by,
                        ) {
                            Ok(selected) => {
                                let record = selected.selection(&task.id);
                                self.session_store
                                    .record_skill_selected(&session.id, &record)?;
                                crate::skills::audit_skill_selected(&self.audit_log, &record)?;
                                for notice in &selected.need_notices {
                                    self.session_store.append_message_with_kind(
                                        &session.id,
                                        Some(&task.id),
                                        "assistant",
                                        &notice.message,
                                        Some(crate::session::message_kind::SKILL_REFUSED),
                                    )?;
                                }
                                Some(selected)
                            }
                            Err(refusal) => {
                                self.session_store.record_skill_refused(
                                    &session.id,
                                    &task.id,
                                    &refusal,
                                )?;
                                crate::skills::audit_skill_refused(
                                    &self.audit_log,
                                    &refusal,
                                    &task.id,
                                )?;
                                None
                            }
                        },
                        None => None,
                    }
                }
                None => None,
            }
        };
        let context = match self.context_manager.build_context_with_skill(
            ContextRequest {
                repository_root: repository_root.as_ref(),
                repository_id: &index.repository_id,
                task_id: &task.id,
                prompt,
                index: Some(&index),
                explicit_paths,
                limit: self.config.context_token_budget(),
                window: self.config.context_window(),
                hook_context: &hook_context,
                // A one-shot edit has no turn whose plan it could carry.
                plan: None,
                pinned: &context_pins,
                restriction: context_restriction.as_deref(),
                conversation_summary: None,
                external_references: &[],
                // A one-shot edit has no turn to recall for (spec 30 C5).
                memory: &[],
                command_runs: &[],
            },
            skill.as_ref(),
        ) {
            Ok(context) => context,
            // A required prompt that cannot fit is the user's to see, and the
            // edit task is marked failed like any other pre-model error.
            Err(error) => {
                return Err(self.record_edit_failure(&session.id, &task, error));
            }
        };
        let active_protected = self
            .session_store
            .task_protected_paths(&session.id, &task.id)?;
        let mut messages = vec![
            ModelMessage::system(edit_system_prompt(skill.is_some())),
            ModelMessage::user(build_edit_prompt(&context)),
        ];
        apply_protected_paths_reminder(&mut messages, &active_protected, &self.scanner);
        let request = ModelRequest {
            provider: self.config.model_provider.clone(),
            model: self.config.model_name.clone(),
            messages,
            temperature: Some("0".to_string()),
            reasoning_level: self.config.request_reasoning_level(),
            stream: true,
            tools: None,
            max_tokens: self.config.max_output_tokens(),
            request_usage: self.config.provider_reports_usage(),
            emit_cache_breakpoints: self.config.supports_explicit_cache_breakpoints(),
            image_token_rule: crate::provider_capabilities::ImageTokenRule::default(),
        };

        // One `context_assembled` event per assembly, beside
        // `edit_model_request_prepared` below (proposal §5.5, Correction C9).
        // Same manifest shape as the chat turn's; the manager records nothing.
        let mut context_fields = vec![
            ("actor", "system".to_string()),
            ("sessionId", session.id.clone()),
        ];
        context_fields.extend(context.manifest.audit_fields());
        self.audit_log
            .record("context_assembled", &context_fields)?;

        self.audit_log.record(
            "edit_model_request_prepared",
            &[
                ("actor", "system".to_string()),
                ("sessionId", session.id.clone()),
                ("taskId", task.id.clone()),
                ("repositoryId", index.repository_id.clone()),
                ("contextFiles", context.files.join(",")),
                ("tokenEstimate", context.token_estimate.to_string()),
            ],
        )?;

        let mut sink = |_token: &str| {};
        // Patch generation is not stoppable: `/api/propose-edit` is a plain JSON
        // POST with no stream for the client to abort, so there is nothing to
        // carry a stop signal. See spec 08 §8 follow-up 2.
        let never_cancelled = CancelToken::new();
        // Every failure from here on is recorded: a proposal can die after the
        // request goes out because the model answered in the wrong format or
        // named a file policy refuses, and those used to leave the task stuck at
        // `running` with nothing in the audit log to explain it.
        let run = model_adapter
            .stream_response(&request, &never_cancelled, &mut sink, &mut |_seconds| {})
            .map_err(|error| self.record_edit_failure(&session.id, &task, error))?;
        // The other place a model is called, and just as billed as the chat
        // loop's. No marker id: this call site has no action marker, because
        // patch generation is not stoppable and so cannot be interrupted
        // mid-action. Spec 19 §5.4.
        self.session_store.record_task_usage(
            &task,
            Some(CallModel::configured(&self.config)),
            &run.run_id,
            None,
            run.usage,
            run.reported_cost,
            None,
        )?;
        for attempt in 0..run.retry_count {
            self.session_store.record_task_usage(
                &task,
                Some(CallModel::configured(&self.config)),
                &format!("{}_retry{}", run.run_id, attempt + 1),
                None,
                TokenUsage::estimated(run.usage.input_tokens, 0),
                None,
                Some("retried_attempt"),
            )?;
        }
        run.record_quirks(&self.audit_log, &session.id, &task.id)?;
        let raw_output = self.scanner.redact(&run.content).text;
        let generated = parse_generated_edit(&raw_output)
            .and_then(|generated| {
                self.patch_engine
                    .refuse_emptied_files(&repository_root, &generated.changes)
                    .map(|()| generated)
            })
            .map_err(|error| self.record_edit_failure(&session.id, &task, error))?;
        let patch = self
            .patch_engine
            .create_patch(
                repository_root,
                &generated.changes,
                Some(&task.id),
                &generated.summary,
            )
            .map_err(|error| self.record_edit_failure(&session.id, &task, error))?;
        // The engine builds the patch without knowing about sessions; the
        // orchestrator that owns one records it, so the patch can later name
        // the log its marker and its recovery reattachment belong to.
        let mut patch = patch;
        patch.session_id = session.id.clone();
        patch.origin_session_id = origin_session_id.to_string();
        self.ensure_patch_not_protected(&session.id, &task.id, &patch)
            .map_err(|error| self.record_edit_failure(&session.id, &task, error))?;
        self.patch_store
            .save(&patch)
            .map_err(|error| self.record_edit_failure(&session.id, &task, error))?;
        self.session_store
            .append_message(&session.id, Some(&task.id), "assistant", &raw_output)?;
        // Records which proposal the task is waiting on, so a restart can
        // reattach it rather than showing a card rebuilt from guesswork (§5.5).
        task = self.session_store.await_approval(
            &task,
            &crate::session::PendingApprovalRef {
                kind: "patch".to_string(),
                proposal_id: patch.id.clone(),
            },
        )?;
        crate::pending_decisions::settle_older_pending_decisions(
            &self.session_store,
            &self.audit_log,
            &session.id,
            &task.id,
        )?;
        self.audit_log.record(
            "edit_patch_ready_for_approval",
            &[
                ("actor", "system".to_string()),
                ("sessionId", session.id.clone()),
                ("taskId", task.id.clone()),
                ("patchId", patch.id.clone()),
                ("originSessionId", patch.origin_session_id.clone()),
                (
                    "files",
                    patch
                        .files
                        .iter()
                        .map(|file| file.path.clone())
                        .collect::<Vec<_>>()
                        .join(","),
                ),
                ("summary", patch.summary.clone()),
            ],
        )?;

        Ok(EditProposalResult {
            session,
            task,
            model_run: run,
            patch,
            context_files: context.files,
            raw_model_output: raw_output,
        })
    }

    /// Reports which of the selected files the secret scanner flags, without
    /// applying anything, so a caller can warn the user and offer the override
    /// rather than dead-ending on a `PolicyBlocked` error.
    pub fn preview_stored_patch_secrets(
        &self,
        repository_root: impl AsRef<Path>,
        patch_id: &str,
        approved_paths: Option<&[String]>,
        hunk_selection: Option<&std::collections::HashMap<String, Vec<String>>>,
    ) -> Result<Vec<GeneratedSecretWarning>> {
        let patch = self.patch_store.load(patch_id)?;
        // Spec 115 requirement 4: the secret pre-check runs only for a patch
        // that is not stale. The shell runs this preview before the apply, so
        // a stale patch is superseded and reported here, never hidden behind a
        // secrets prompt for content that will not be written.
        self.supersede_if_stale(repository_root.as_ref(), &patch, approved_paths)?;
        self.patch_engine.preview_generated_secrets(
            repository_root,
            &patch,
            approved_paths,
            hunk_selection,
        )
    }

    /// `allow_generated_secrets` records an explicit, per-apply user decision
    /// to accept content the secret scanner flagged. It is never inferred and
    /// never persisted — each apply asks again.
    pub fn apply_stored_patch(
        &self,
        repository_root: impl AsRef<Path>,
        patch_id: &str,
        approved_paths: Option<&[String]>,
        hunk_selection: Option<&std::collections::HashMap<String, Vec<String>>>,
        approved_by: &str,
        allow_generated_secrets: bool,
    ) -> Result<PatchApplyResult> {
        match self.apply_patch_for(
            repository_root.as_ref(),
            patch_id,
            approved_paths,
            hunk_selection,
            approved_by,
            allow_generated_secrets,
            false,
        )? {
            AutomaticApply::Written(result) => Ok(result),
            // Only an automatic change stops for these.
            AutomaticApply::NeedsReview(_) => Err(ClientError::ApprovalRequired(format!(
                "Patch {patch_id} needs a review"
            ))),
        }
    }

    /// Writes a patch that nobody clicked for (spec 128), through the same
    /// steps as a click. It differs in two places: a hook that asks for an
    /// approval has nobody who gave one, and a file without a snapshot could
    /// not be taken back. Both leave the files alone and ask for a review.
    pub(crate) fn apply_without_review(
        &self,
        repository_root: &Path,
        patch_id: &str,
    ) -> Result<AutomaticApply> {
        self.apply_patch_for(
            repository_root,
            patch_id,
            None,
            None,
            AUTO_APPLY_ACTOR,
            false,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_patch_for(
        &self,
        repository_root: &Path,
        patch_id: &str,
        approved_paths: Option<&[String]>,
        hunk_selection: Option<&std::collections::HashMap<String, Vec<String>>>,
        approved_by: &str,
        allow_generated_secrets: bool,
        automatic: bool,
    ) -> Result<AutomaticApply> {
        let patch = self.patch_store.load(patch_id)?;
        // Spec 98 §2.5: resolve the patch task's current protections again.
        // The proposal-time fence cannot cover a path protected after the
        // preview, a recovered card, or a protection added while the review was
        // open. This runs before the mode and hook refusals, the action marker,
        // the checkpoint and every write, so a refusal leaves no ambiguous
        // outcome and no `verification_due`. The refusal is still durable: the
        // patch task's session log gets an engine line and the audit log its
        // matching event. It is not a patch-file rejection decision.
        if let Err(error) = self.ensure_selected_patch_files_not_protected(&patch, approved_paths) {
            if let ClientError::AccessDenied(message) = &error
                && !patch.session_id.is_empty()
                && let Some(task_id) = patch.task_id.as_deref()
            {
                self.announce_protected_path_refusal(&patch.session_id, task_id, message)?;
            }
            return Err(error);
        }
        // Layer 3 of spec 20's working modes: applying is its own decision,
        // made after the turn that proposed the patch has ended, so it answers
        // to the session's mode now — a patch proposed under Code is refused
        // once the session is in Ask. Checked before the marker and the
        // snapshot below, so a refusal leaves nothing to finish or undo. A
        // legacy patch with no session has no mode to read and stays
        // unrestricted, the same carve-out its marker gets.
        // A patch from the edit flow also names the conversation it was
        // proposed from, whose mode can change after the preview appears.
        self.refuse_unless_mode_and_profile_permit_patches(&patch.session_id)?;
        self.refuse_unless_mode_and_profile_permit_patches(&patch.origin_session_id)?;
        // Spec 115: every selected file is checked against its base before the
        // hooks, the marker and the checkpoint, so a stale patch runs no
        // `before_patch_apply` hook for a write that will not happen, opens no
        // action, and adds none of its paths to the turn's checkpoint — which
        // is what would otherwise offer them to commit preparation (spec 35).
        self.supersede_if_stale(repository_root, &patch, approved_paths)?;
        // Spec 109 D1: no baseline is taken before the patch writes. A check
        // that fails afterwards takes its baseline then, on the task-start tree.
        // Spec 32 `context.md` §3: the last hook before anything is written.
        // It sits after the mode and profile refusals and before the marker
        // and the snapshot, so a denial opens no marker, takes no checkpoint
        // and leaves no file touched. A legacy patch with no session still
        // runs the hooks (§8: they run in every mode and profile) but has no
        // log to record their findings in.
        let session = if patch.session_id.is_empty() {
            None
        } else {
            self.session_store.read_session(&patch.session_id)?
        };
        let task_id = patch.task_id.as_deref();
        let (before, hook_warnings) = self.run_patch_hooks(
            HookEvent::BeforePatchApply,
            patch_hook_payload(&patch, None),
            session.as_ref(),
            task_id,
            repository_root,
        );
        if before.verdict == Verdict::Deny {
            // A policy block, not a mode refusal: `refusal_message` stays the
            // mode/profile message, and this one names the hook so a user can
            // tell the two apart (`context.md` §10).
            return Err(ClientError::PolicyBlocked(hook_refusal(&before)));
        }
        if automatic && before.verdict == Verdict::RequestApproval {
            return Ok(AutomaticApply::NeedsReview(ReviewNeeded::Hook(
                before.deciding_hook.clone().unwrap_or_default(),
            )));
        }
        // Writing files is the most side-effecting action in the engine, so its
        // marker brackets the write itself rather than a caller. A patch stored
        // before `session_id` existed has no log to name, so it gets no marker —
        // recorded here rather than silently skipped, because a legacy patch
        // applied after a crash is exactly the case a reader would wonder about.
        let apply_marker = if patch.session_id.is_empty() {
            None
        } else {
            let task = Task {
                id: patch.task_id.clone().unwrap_or_default(),
                session_id: patch.session_id.clone(),
                status: TaskStatus::ApplyingPatch,
                user_prompt: String::new(),
                model_provider: String::new(),
                model_name: String::new(),
                created_at_ms: 0,
                completed_at_ms: None,
            };
            Some(
                self.session_store
                    .start_action(&task, "apply_patch", &patch.id, true)?,
            )
        };
        // Snapshot the target files before they are written, not after. This
        // one is not best-effort: a rewind that silently lost the pre-apply
        // content would be worse than an apply that says it could not snapshot.
        let checkpoint = self.checkpoint_for_patch(repository_root, &patch, approved_paths);
        // Nothing is written yet, so an automatic change can still ask.
        if automatic
            && !checkpoint.as_ref().is_ok_and(|manifest| {
                manifest
                    .as_ref()
                    .is_some_and(|manifest| holds_every_file(manifest, &patch))
            })
        {
            if let Some(marker) = apply_marker {
                self.session_store
                    .finish_action(marker, "awaiting_review")?;
            }
            return Ok(AutomaticApply::NeedsReview(ReviewNeeded::NoCheckpoint));
        }
        let checkpoint = checkpoint?;
        let applied = self.patch_engine.apply_patch(
            repository_root,
            &patch,
            approved_paths,
            hunk_selection,
            approved_by,
            allow_generated_secrets,
        );
        let mut result = match applied {
            Ok(result) => result,
            Err(error) => {
                // A stale file is detected in `prepare_files`, before any file
                // is written, so this outcome *is* known: nothing changed.
                // `supersede_if_stale` above normally catches it first; this is
                // a file that changed in between. Finish the marker, or it would
                // report a false unknown outcome.
                //
                // Any other failure may have happened mid-write, and
                // `apply_patch` writes files one at a time — so its marker is
                // left dangling deliberately. That is the honest answer: part of
                // the patch may be on disk.
                if let Some(marker) = apply_marker
                    && matches!(error, ClientError::PatchStale(_))
                {
                    self.session_store.finish_action(marker, "conflict")?;
                }
                return Err(error);
            }
        };
        // Sealing records what the apply left on disk, which is what a later
        // rewind compares against before it overwrites anything.
        let written = result.applied_files.clone();
        let sealed = checkpoint.map(|manifest| {
            self.checkpoint_store
                .seal_paths(repository_root, &manifest, &written)
                .unwrap_or(manifest)
        });
        // The before-event's advice travels on the result, beside the patch
        // engine's own warnings (`context.md` §10). Nothing here can change
        // what was written: the apply has already happened.
        result.hook_warnings = hook_warnings;
        self.audit_log.record(
            "stored_patch_applied",
            &[
                ("actor", "system".to_string()),
                ("patchId", patch_id.to_string()),
                ("approvedBy", approved_by.to_string()),
                ("files", result.applied_files.join(",")),
                // The audit trail must show that a flagged patch was applied
                // by explicit user override, not silently.
                (
                    "generatedSecretOverride",
                    allow_generated_secrets.to_string(),
                ),
            ],
        )?;
        if let Some(marker) = apply_marker {
            // Spec 21 §5.3. A patch is proposed in one turn and applied here,
            // after that turn has ended, so there is no in-memory plan to
            // attach this to — it goes onto whichever step is still open, via
            // the log. The hashes are the *applied* ones: for a partial-hunk
            // accept they differ from the patch's `new_hash`, and recording the
            // proposal's hash would make the evidence assert a file Damaian
            // never wrote.
            if let Some(task_id) = patch.task_id.as_deref()
                && !patch.session_id.is_empty()
            {
                self.session_store.append_step_evidence(
                    &patch.session_id,
                    task_id,
                    crate::plan::Evidence::PatchApplied {
                        marker_id: marker.id().to_string(),
                        files: result.applied.clone(),
                    },
                )?;
            }
            self.session_store.finish_action(marker, "ok")?;
        }
        // Spec 32 `context.md` §3, §4: after the marker is finished, so a
        // crash during it leaves a finished action. A denial cannot undo the
        // apply: it is an error finding and a warning, and the user rolls
        // back through the existing rollback if they agree.
        let (after, after_warnings) = self.run_patch_hooks(
            HookEvent::AfterPatchApply,
            patch_hook_payload(&patch, Some(&result.applied_files)),
            session.as_ref(),
            task_id,
            repository_root,
        );
        // Such a hook is often a formatter, and what it did to these files is
        // part of the change.
        if let Some(manifest) = sealed {
            let _ = self
                .checkpoint_store
                .seal_paths(repository_root, &manifest, &written);
        }
        result.hook_warnings.extend(after_warnings);
        if after.verdict == Verdict::Deny {
            let message = hook_refusal(&after);
            let mut finding = Finding::new(
                FindingDraft {
                    source: FindingSource::Hook,
                    severity: Severity::Error,
                    summary: message.clone(),
                    details: Some(
                        "the patch was already applied; nothing is rolled back".to_string(),
                    ),
                    range: None,
                    code: None,
                },
                &self.scanner,
            );
            if let Some(hook_id) = &after.deciding_hook {
                finding = finding.with_origin_ref(format!("hook:{hook_id}"));
            }
            if let Some(session) = &session {
                let _ = self.session_store.record_finding(&session.id, &finding);
            }
            result.hook_warnings.push(message);
        }
        // Spec 23 `context.md` §1: record the user's decision per file, then
        // mark verification due when that settles the patch. After the
        // `PatchApplied` evidence above, whose applied hashes are what the loop
        // later compares against.
        let applied_hashes = result
            .applied
            .iter()
            .map(|file| (file.path.clone(), file.applied_hash.clone()))
            .collect::<BTreeMap<_, _>>();
        // A partial-hunk accept has to record which hunks were taken: the
        // commit's candidate set is the accepted content, and the audit's
        // hunk count is not derivable from the file list alone.
        let accepted_hunks = patch
            .files
            .iter()
            .filter(|file| result.applied_files.contains(&file.path))
            .map(|file| {
                let ids = hunk_selection
                    .and_then(|selection| selection.get(&file.path))
                    .cloned()
                    .unwrap_or_else(|| file.hunks.iter().map(|hunk| hunk.id.clone()).collect());
                (file.path.clone(), ids)
            })
            .collect::<BTreeMap<_, _>>();
        self.record_patch_file_decision(
            &patch,
            &result.applied_files,
            &applied_hashes,
            &accepted_hunks,
            true,
            automatic,
        )?;
        Ok(AutomaticApply::Written(result))
    }

    /// Refuses a stale patch with its typed report and marks it superseded
    /// (spec 115 requirements 1–3, 6). Writes nothing to the working tree.
    ///
    /// The first refusal saves the patch as `superseded`, audits it and
    /// appends `patch_superseded` to its session's log. A later click on the
    /// same patch reports it again without a second record. A superseded patch
    /// whose files happen to match its base again is still refused: it was
    /// replaced by a rework, and applying it now would apply a change the
    /// session has moved past.
    fn supersede_if_stale(
        &self,
        repository_root: &Path,
        patch: &ProposedPatch,
        approved_paths: Option<&[String]>,
    ) -> Result<()> {
        let already_superseded = patch.status == PATCH_SUPERSEDED;
        // Every file, not only the selection, once the patch is superseded:
        // the report then describes the patch, not this click.
        let selection = if already_superseded {
            None
        } else {
            approved_paths
        };
        let (report, already_applied) = self.stale_report(repository_root, patch, selection)?;
        if report.is_none() && !already_applied.is_empty() && !already_superseded {
            return Err(ClientError::PatchConflict(format!(
                "Patch file already applied: {}",
                already_applied.join(", ")
            )));
        }
        let Some(report) = report else {
            if already_superseded {
                return Err(ClientError::PatchConflict(format!(
                    "Patch {} was superseded because its files changed after its preview",
                    patch.id
                )));
            }
            return Ok(());
        };
        if !already_superseded {
            let mut superseded = patch.clone();
            superseded.status = PATCH_SUPERSEDED.to_string();
            self.patch_store.save(&superseded)?;
            let paths = report
                .files
                .iter()
                .map(|file| file.path.clone())
                .collect::<Vec<_>>();
            self.audit_log.record(
                "patch_superseded",
                &[
                    ("actor", "system".to_string()),
                    ("taskId", patch.task_id.clone().unwrap_or_default()),
                    ("patchId", patch.id.clone()),
                    ("files", paths.join(",")),
                ],
            )?;
            if let Some(task_id) = patch.task_id.as_deref()
                && !patch.session_id.is_empty()
            {
                let event = crate::session::PatchSuperseded {
                    task_id: task_id.to_string(),
                    patch_id: patch.id.clone(),
                    paths,
                    files: report.files.clone(),
                };
                self.session_store
                    .append_patch_superseded(&patch.session_id, &event)?;
                // A one-shot proposal lives in an edit session of its own; the
                // chat it was asked from is the session the user reloads, so
                // its log carries the record too (spec 115 requirement 6).
                if !patch.origin_session_id.is_empty()
                    && patch.origin_session_id != patch.session_id
                {
                    self.session_store
                        .append_patch_superseded(&patch.origin_session_id, &event)?;
                }
            }
        }
        Err(ClientError::PatchStale(Box::new(report)))
    }

    /// The selected files that changed behind the patch's back, and the
    /// selected files this patch itself already applied.
    ///
    /// A file this patch already applied no longer hashes to its base, but
    /// nothing changed it behind the patch's back: re-selecting it is refused
    /// as already applied and supersedes nothing, so the patch's other files
    /// can still be decided (spec 23 decides file by file).
    fn stale_report(
        &self,
        repository_root: &Path,
        patch: &ProposedPatch,
        selection: Option<&[String]>,
    ) -> Result<(Option<StalePatch>, Vec<String>)> {
        let attribute = |event: &crate::patch_engine::FileModifiedEvent,
                         current_hash: Option<&str>| {
            self.attribute_file_change(repository_root, event, current_hash)
        };
        let mut report =
            self.patch_engine
                .find_stale(repository_root, patch, selection, &attribute)?;
        let mut already_applied = Vec::new();
        if let Some(stale) = report.as_mut() {
            let applied = self.applied_by_this_patch(repository_root, patch)?;
            stale.files.retain(|file| {
                let own = applied.contains(&file.path);
                if own {
                    already_applied.push(file.path.clone());
                }
                !own
            });
            if stale.files.is_empty() {
                report = None;
            }
        }
        Ok((report, already_applied))
    }

    /// The request that reworks a superseded patch against the current files
    /// (spec 115 requirements 7, 9, 10). Approves, applies and records
    /// nothing: the window sends the prompt as one turn in the patch's
    /// session, and that turn's new patch is applied only by its own Apply.
    ///
    /// The stale files are read again now, so a "Rework now" after a further
    /// change describes that change too. When no file is stale any more (the
    /// other change was undone) the files recorded when the patch was
    /// superseded are used. In a mode or profile that does not allow a patch
    /// the answer has no prompt and says why.
    pub fn patch_rework(
        &self,
        repository_root: impl AsRef<Path>,
        patch_id: &str,
    ) -> Result<PatchRework> {
        let repository_root = repository_root.as_ref();
        let patch = self.patch_store.load(patch_id)?;
        if patch.status != PATCH_SUPERSEDED {
            return Err(ClientError::InvalidInput(format!(
                "Patch {patch_id} is not superseded: only a patch whose files changed after its \
                 preview is reworked"
            )));
        }
        let session_id = rework_session(&patch)?;
        let (report, _) = self.stale_report(repository_root, &patch, None)?;
        let stale_files = match report {
            Some(report) => report.files,
            None if patch.session_id.is_empty() => Vec::new(),
            None => self
                .session_store
                .read_patch_superseded(&patch.session_id)?
                .into_iter()
                .rev()
                .find(|event| event.patch_id == patch.id)
                .map(|event| event.files)
                .unwrap_or_default(),
        };
        let notice = rework_notice(&stale_files);
        let (prompt, reason) =
            self.rework_request(&patch, || render_rework_prompt(&patch, &stale_files))?;
        Ok(PatchRework {
            patch_id: patch.id,
            session_id,
            prompt,
            reason,
            notice,
            stale_files,
        })
    }

    /// The request for a new patch after the user rejected this one and said
    /// what should change (spec 120 requirement 18, §5.6). Like
    /// [`Self::patch_rework`] it approves, applies and records nothing: the
    /// text is a request, and the new patch needs its own Apply.
    ///
    /// Refused unless every file is rejected. A pending file is still the
    /// user's to decide, and an applied one is not something to do over; a
    /// superseded patch has its own rework.
    pub fn rejected_patch_rework(&self, patch_id: &str, changes: &str) -> Result<PatchRework> {
        let changes = changes.trim();
        if changes.is_empty() {
            return Err(ClientError::InvalidInput(
                "Say what should change in the rejected patch".to_string(),
            ));
        }
        let patch = self.patch_store.load(patch_id)?;
        if patch.status == PATCH_SUPERSEDED {
            return Err(ClientError::InvalidInput(format!(
                "Patch {patch_id} was superseded because its files changed after its preview; it \
                 is reworked without a list of changes"
            )));
        }
        let session_id = rework_session(&patch)?;
        // A one-shot proposal's decisions are in the edit session it owns.
        let undone = self
            .session_store
            .read_patch_events(&patch.session_id)?
            .file_states(patch_id, Some(&patch_paths(&patch)))
            .into_iter()
            .filter(|file| file.state != PatchFileState::Rejected)
            .map(|file| file.path)
            .collect::<Vec<_>>();
        if patch.files.is_empty() || !undone.is_empty() {
            return Err(ClientError::InvalidInput(format!(
                "Patch {patch_id} is not rejected as a whole: {}",
                if undone.is_empty() {
                    "it has no files".to_string()
                } else {
                    format!("{} was not rejected", undone.join(", "))
                }
            )));
        }
        let (prompt, reason) =
            self.rework_request(&patch, || render_rejection_prompt(&patch, changes))?;
        Ok(PatchRework {
            // The window sends it back with the turn and the session keeps it,
            // so the user's text is redacted here too.
            notice: self.scanner.redact(&rejection_notice(&patch, changes)).text,
            patch_id: patch.id,
            session_id,
            prompt,
            reason,
            stale_files: Vec::new(),
        })
    }

    /// `render`'s request, or why the session's mode or the permission profile
    /// does not allow proposing a patch.
    fn rework_request(
        &self,
        patch: &ProposedPatch,
        render: impl FnOnce() -> String,
    ) -> Result<(Option<String>, Option<String>)> {
        let refusal = self
            .refuse_unless_mode_and_profile_permit_patches(&patch.session_id)
            .and_then(|()| {
                self.refuse_unless_mode_and_profile_permit_patches(&patch.origin_session_id)
            });
        match refusal {
            // The whole request is scanned, whatever its parts went through
            // before, because it leaves for the model.
            Ok(()) => Ok((Some(self.scanner.redact(&render()).text), None)),
            Err(ClientError::AccessDenied(message)) => Ok((None, Some(message))),
            Err(other) => Err(other),
        }
    }

    /// The paths whose current content is exactly what this patch's own
    /// recorded apply wrote there.
    fn applied_by_this_patch(
        &self,
        repository_root: &Path,
        patch: &ProposedPatch,
    ) -> Result<BTreeSet<String>> {
        let (Some(task_id), false) = (patch.task_id.as_deref(), patch.session_id.is_empty()) else {
            return Ok(BTreeSet::new());
        };
        let mut own = BTreeSet::new();
        for decision in self
            .session_store
            .read_patch_file_decisions(&patch.session_id, task_id)?
            .into_iter()
            .filter(|decision| decision.patch_id == patch.id && decision.applied)
        {
            for path in &decision.paths {
                let current = fs::read(repository_root.join(path))
                    .ok()
                    .map(crate::hash::sha256);
                let matches = match decision.applied_hashes.get(path) {
                    // A deletion records an empty hash, and the file is gone.
                    Some(hash) if hash.is_empty() => current.is_none(),
                    Some(hash) => current.as_deref() == Some(hash.as_str()),
                    // A decision from before spec 35 recorded no hash.
                    None => true,
                };
                if matches {
                    own.insert(path.clone());
                }
            }
        }
        Ok(own)
    }

    /// Who wrote one `file_modified` event, if it is this repository's: the
    /// audit log is shared by every repository, and it records paths
    /// relative to each root.
    ///
    /// An event is this repository's when its patch's session belongs to this
    /// root, or when it wrote exactly the bytes the file holds now — which
    /// also covers a session in a worktree, whose repository id differs.
    fn attribute_file_change(
        &self,
        repository_root: &Path,
        event: &crate::patch_engine::FileModifiedEvent,
        current_hash: Option<&str>,
    ) -> Option<crate::patch_engine::ChangedBy> {
        let wrote_current = match current_hash {
            Some(hash) => event.new_hash == hash,
            None => event.new_hash.is_empty(),
        };
        let session = self
            .patch_store
            .load(&event.patch_id)
            .ok()
            .filter(|writer| !writer.session_id.is_empty())
            .and_then(|writer| {
                self.session_store
                    .read_session(&writer.session_id)
                    .ok()
                    .flatten()
            });
        let same_repository = session.as_ref().is_some_and(|session| {
            session.repository_id == repository_id_for_root(repository_root)
        });
        if !same_repository && !wrote_current {
            return None;
        }
        Some(crate::patch_engine::ChangedBy::Patch {
            patch_id: event.patch_id.clone(),
            session_id: session
                .as_ref()
                .map(|session| session.id.clone())
                .unwrap_or_default(),
            session_title: session.map(|session| session.title).unwrap_or_default(),
            at_ms: u64::try_from(event.at_ms).unwrap_or(u64::MAX),
        })
    }

    /// Records one decision and, when it settles the patch, that verification
    /// is due.
    ///
    /// A patch is settled when the decisions in the log cover every file and at
    /// least one was applied. The one exception is a repair patch: a task with
    /// an unfinished verification attempt records a decision even when every
    /// file was rejected, so the attempt can close with `no_repair_applied`
    /// instead of leaving nothing to ask about (spec 23 `context.md` §1, §5).
    fn record_patch_file_decision(
        &self,
        patch: &ProposedPatch,
        paths: &[String],
        applied_hashes: &BTreeMap<String, String>,
        accepted_hunks: &BTreeMap<String, Vec<String>>,
        applied: bool,
        automatic: bool,
    ) -> Result<()> {
        let (Some(task_id), false) = (patch.task_id.as_deref(), patch.session_id.is_empty()) else {
            return Ok(());
        };
        if paths.is_empty() {
            return Ok(());
        }
        self.session_store.append_patch_file_decision(
            &patch.session_id,
            &PatchFileDecision {
                task_id: task_id.to_string(),
                patch_id: patch.id.clone(),
                paths: paths.to_vec(),
                applied,
                applied_hashes: applied_hashes.clone(),
                accepted_hunks: accepted_hunks.clone(),
                automatic,
            },
        )?;
        // The checks run once, when the model says that the task is done.
        if automatic {
            return Ok(());
        }
        self.record_verification_due_if_settled(patch, task_id)
    }

    fn record_verification_due_if_settled(
        &self,
        patch: &ProposedPatch,
        task_id: &str,
    ) -> Result<()> {
        // The loop is entered only in Code mode; a patch in Ask, Plan or Review
        // cannot be applied at all, but the mode can change between the apply
        // and this read (spec 23 proposal §5.1).
        if self.session_store.session_mode(&patch.session_id) != SessionMode::Code {
            return Ok(());
        }
        let events = self
            .session_store
            .read_verification_events(&patch.session_id, &[task_id])?;
        // Once per patch: a second settle of the same patch has no undecided
        // file to complete, and a repeated `Due` would offer the same run twice.
        if events.iter().any(|event| {
            matches!(event, VerificationEvent::Due { patch_id, .. } if patch_id == &patch.id)
        }) {
            return Ok(());
        }
        let decisions = self
            .session_store
            .read_patch_file_decisions(&patch.session_id, task_id)?;
        let mut decided = BTreeSet::new();
        let mut any_applied = false;
        for decision in decisions
            .iter()
            .filter(|decision| decision.patch_id == patch.id)
        {
            any_applied |= decision.applied;
            for path in &decision.paths {
                decided.insert(path.as_str());
            }
        }
        if patch
            .files
            .iter()
            .any(|file| !decided.contains(file.path.as_str()))
        {
            return Ok(());
        }
        // A repair turn starts an attempt before it proposes its patch, so a
        // selected check set with no `Finished` is the unfinished attempt
        // (spec 23 `context.md` §5).
        let state = fold_verification(events.iter());
        let unfinished = !state.selected.is_empty() && state.finished.is_none();
        if !any_applied && !unfinished {
            return Ok(());
        }
        self.session_store.append_verification_event(
            &patch.session_id,
            &VerificationEvent::Due {
                task_id: task_id.to_string(),
                patch_id: patch.id.clone(),
                paths: Vec::new(),
                checks: Vec::new(),
            },
        )
    }

    /// Adds the patch's selected files to the checkpoint of the turn that
    /// proposed it, snapshotting each as it is now. Returns `None` when the
    /// patch has no turn to attach to — a patch created outside a session, or
    /// one whose checkpoint could not be found.
    fn checkpoint_for_patch(
        &self,
        repository_root: impl AsRef<Path>,
        patch: &crate::patch_engine::ProposedPatch,
        approved_paths: Option<&[String]>,
    ) -> Result<Option<CheckpointManifest>> {
        let Some(task_id) = patch.task_id.as_deref() else {
            return Ok(None);
        };
        let repository_id = repository_id_for_root(repository_root.as_ref());
        let Some(manifest) = self
            .checkpoint_store
            .read_checkpoint_for_task(&repository_id, task_id)?
        else {
            return Ok(None);
        };
        let paths = patch
            .files
            .iter()
            .filter(|file| approved_paths.is_none_or(|paths| paths.contains(&file.path)))
            .map(|file| CheckpointPath {
                path: file.path.clone(),
                origin: CheckpointOrigin::Patch,
            })
            .collect::<Vec<_>>();
        Ok(Some(self.checkpoint_store.add_paths(
            repository_root,
            &manifest,
            paths,
        )?))
    }

    pub fn rollback_stored_patch(
        &self,
        repository_root: impl AsRef<Path>,
        patch_id: &str,
        selected_paths: Option<&[String]>,
        approved_by: &str,
    ) -> Result<crate::patch_engine::PatchRollbackResult> {
        let patch = self.patch_store.load(patch_id)?;
        let mut result = self.patch_engine.rollback_patch(
            repository_root,
            &patch,
            selected_paths,
            approved_by,
        )?;
        // Before the audit event, so that a failing audit log cannot keep the
        // rollback out of the conversation. The files are already restored: a
        // failure here is told, not returned as a rollback that did not happen.
        if let Err(error) = self.record_patch_rollback(&patch, &result) {
            result.warnings.push(format!(
                "The files were rolled back, but this could not be recorded in the session, so a \
                 reloaded conversation will still show them as applied: {error}"
            ));
        }
        self.audit_log.record(
            "stored_patch_rolled_back",
            &[
                ("actor", "user".to_string()),
                ("patchId", patch_id.to_string()),
                ("approvedBy", approved_by.to_string()),
                ("restoredFiles", result.restored_files.join(",")),
                ("deletedFiles", result.deleted_files.join(",")),
            ],
        )?;
        Ok(result)
    }

    fn record_patch_rollback(
        &self,
        patch: &ProposedPatch,
        result: &crate::patch_engine::PatchRollbackResult,
    ) -> Result<()> {
        let (Some(task_id), false) = (patch.task_id.as_deref(), patch.session_id.is_empty()) else {
            return Ok(());
        };
        let paths = [&result.restored_files[..], &result.deleted_files[..]].concat();
        if paths.is_empty() {
            return Ok(());
        }
        self.session_store.append_patch_rolled_back(
            &patch.session_id,
            &PatchRolledBack {
                task_id: task_id.to_string(),
                patch_id: patch.id.clone(),
                paths,
            },
        )
    }

    /// Every patch of the session that something was decided about, in log
    /// order. A patch with no decision yet is the pending card's to draw.
    pub fn session_patches(&self, session_id: &str) -> Result<Vec<SessionPatch>> {
        let events = self.session_store.read_patch_events(session_id)?;
        events
            .patches()
            .into_iter()
            .filter(|(patch_id, _)| !events.is_automatic(patch_id))
            .map(|(patch_id, task_id)| self.session_patch(session_id, &events, patch_id, task_id))
            .collect()
    }

    fn session_patch(
        &self,
        session_id: &str,
        events: &PatchEvents,
        patch_id: &str,
        task_id: &str,
    ) -> Result<SessionPatch> {
        // A patch that is gone or damaged must not fail the whole session: its
        // line gets shorter instead.
        let patch = self.patch_store.load(patch_id).ok();
        // A one-shot proposal's decisions are in the edit session it owns; the
        // chat it was asked from has only the copied `patch_superseded`.
        let own_events = match &patch {
            Some(patch) if !patch.session_id.is_empty() && patch.session_id != session_id => {
                Some(self.session_store.read_patch_events(&patch.session_id)?)
                    .filter(|own| own.patches().iter().any(|(id, _)| *id == patch_id))
            }
            _ => None,
        };
        let paths = patch.as_ref().map(patch_paths);
        let files = own_events
            .as_ref()
            .unwrap_or(events)
            .file_states(patch_id, paths.as_deref())
            .into_iter()
            .map(|file| {
                let counts = patch
                    .as_ref()
                    .and_then(|patch| patch.files.iter().find(|stored| stored.path == file.path))
                    .map(|stored| changed_lines(&stored.hunks, &file.accepted_hunks));
                SessionPatchFile {
                    path: file.path,
                    state: file.state,
                    accepted_hunks: file.accepted_hunks,
                    additions: counts.map(|(additions, _)| additions),
                    deletions: counts.map(|(_, deletions)| deletions),
                }
            })
            .collect();
        Ok(SessionPatch {
            patch_id: patch_id.to_string(),
            task_id: task_id.to_string(),
            title: patch.map(|patch| patch.summary),
            files,
        })
    }

    /// Whether the verification that is due in the patch's session is this
    /// patch's (spec 120 §5.6), so the window asks for one only when there is
    /// one to run.
    pub fn verification_due_for_patch(&self, patch_id: &str) -> Result<bool> {
        let patch = self.patch_store.load(patch_id)?;
        if patch.session_id.is_empty() {
            return Ok(false);
        }
        let events = self
            .session_store
            .read_verification_events(&patch.session_id, &[])?;
        Ok(fold_verification(events.iter())
            .due
            .is_some_and(|due| due.patch_id == patch.id))
    }

    pub fn reject_stored_patch(&self, patch_id: &str, rejected_by: &str) -> Result<PathBuf> {
        let patch = self.patch_store.load(patch_id)?;
        let path = self.patch_store.mark_rejected(patch_id, rejected_by)?;
        self.audit_log.record(
            "stored_patch_rejected",
            &[
                ("actor", "user".to_string()),
                ("patchId", patch_id.to_string()),
                ("rejectedBy", rejected_by.to_string()),
                ("resourcePath", path.to_string_lossy().to_string()),
            ],
        )?;
        let paths: Vec<String> = patch.files.iter().map(|file| file.path.clone()).collect();
        self.record_patch_file_decision(
            &patch,
            &paths,
            &BTreeMap::new(),
            &BTreeMap::new(),
            false,
            false,
        )?;
        Ok(path)
    }

    pub fn reject_stored_patch_files(
        &self,
        patch_id: &str,
        rejected_paths: &[String],
        rejected_by: &str,
    ) -> Result<PathBuf> {
        let patch = self.patch_store.load(patch_id)?;
        let path = self
            .patch_store
            .mark_rejected_paths(&patch, rejected_paths, rejected_by)?;
        self.audit_log.record(
            "stored_patch_files_rejected",
            &[
                ("actor", "user".to_string()),
                ("patchId", patch_id.to_string()),
                ("rejectedBy", rejected_by.to_string()),
                ("files", rejected_paths.join(",")),
                ("resourcePath", path.to_string_lossy().to_string()),
            ],
        )?;
        self.record_patch_file_decision(
            &patch,
            rejected_paths,
            &BTreeMap::new(),
            &BTreeMap::new(),
            false,
            false,
        )?;
        Ok(path)
    }
}

/// The conversation a patch is reworked in: the chat it was asked from, else
/// the session it is stored in.
fn rework_session(patch: &ProposedPatch) -> Result<String> {
    [&patch.origin_session_id, &patch.session_id]
        .into_iter()
        .find(|id| !id.is_empty())
        .cloned()
        .ok_or_else(|| {
            ClientError::InvalidInput(format!(
                "Patch {} names no session to rework it in",
                patch.id
            ))
        })
}

fn patch_paths(patch: &ProposedPatch) -> Vec<String> {
    patch.files.iter().map(|file| file.path.clone()).collect()
}

/// Lines added and removed by the accepted hunks, or by all of them when none
/// is recorded.
fn changed_lines(hunks: &[crate::diff::Hunk], accepted: &[String]) -> (usize, usize) {
    let count = |tag: &str| {
        hunks
            .iter()
            .filter(|hunk| accepted.is_empty() || accepted.contains(&hunk.id))
            .flat_map(|hunk| &hunk.lines)
            .filter(|line| line.tag == tag)
            .count()
    };
    (count("insert"), count("delete"))
}

/// A whole-file proposal that does not say what the file should hold.
pub(crate) fn missing_content(path: &str) -> ClientError {
    ClientError::InvalidInput(format!(
        "{path} has no `content`, and a proposal replaces the whole file. Nothing was changed. \
         Send the whole new content, change only some lines with edit_file, or set the status \
         to `deleted` to remove the file"
    ))
}

pub fn parse_generated_edit(raw: &str) -> Result<GeneratedEdit> {
    let mut lines = raw.lines().peekable();
    let mut saw_header = false;
    let mut summary = String::new();
    let mut changes = Vec::new();

    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed == EDIT_FORMAT_HEADER {
            saw_header = true;
            continue;
        }
        if let Some(value) = trimmed.strip_prefix("SUMMARY:") {
            summary = value.trim().to_string();
            continue;
        }
        if let Some(value) = trimmed.strip_prefix("FILE:") {
            let path = value.trim().to_string();
            if path.is_empty() {
                return Err(ClientError::InvalidInput(
                    "Generated edit contains an empty file path".to_string(),
                ));
            }
            let mut status: Option<String> = None;
            let mut content = String::new();
            let mut in_content = false;

            for file_line in lines.by_ref() {
                let file_trimmed = file_line.trim();
                if file_trimmed == "END_FILE" {
                    break;
                }
                if in_content {
                    content.push_str(file_line);
                    content.push('\n');
                    continue;
                }
                if let Some(value) = file_trimmed.strip_prefix("STATUS:") {
                    status = Some(value.trim().to_string());
                    continue;
                }
                if file_trimmed == "CONTENT:" {
                    in_content = true;
                    continue;
                }
            }

            if !in_content && status.as_deref() != Some("deleted") {
                return Err(missing_content(&path));
            }
            changes.push(ProposedChange {
                path,
                new_content: content,
                status,
                allow_restricted: false,
            });
            continue;
        }
        if trimmed == "END_PATCH" {
            break;
        }
    }

    if !saw_header {
        return Err(ClientError::InvalidInput(format!(
            "Generated edit must start with {EDIT_FORMAT_HEADER}"
        )));
    }
    if changes.is_empty() {
        return Err(ClientError::InvalidInput(
            "Generated edit did not contain any file changes".to_string(),
        ));
    }
    if summary.is_empty() {
        summary = "Proposed model edit".to_string();
    }
    Ok(GeneratedEdit { summary, changes })
}

pub fn patch_diff_text(patch: &ProposedPatch) -> String {
    let mut output = String::new();
    output.push_str(&format!(
        "Patch: {}\nSummary: {}\n\n",
        patch.id, patch.summary
    ));
    for file in &patch.files {
        output.push_str(&format!("File: {} ({})\n", file.path, file.status));
        output.push_str(&file.diff);
        if !file.diff.ends_with('\n') {
            output.push('\n');
        }
        output.push('\n');
    }
    output
}

/// Lists each file's hunk ids alongside its `@@ ... @@` header, so a CLI
/// user can see the hunk ids to pass to `apply-patch --hunk-selection`.
/// Line numbers are 1-based to match the desktop hunk headers and standard
/// unified-diff convention.
pub fn patch_hunk_summary(patch: &ProposedPatch) -> String {
    let mut output = String::new();
    output.push_str(&format!(
        "Patch: {}\nSummary: {}\n",
        patch.id, patch.summary
    ));
    for file in &patch.files {
        output.push_str(&format!("\nFile: {} ({})\n", file.path, file.status));
        if file.hunks.is_empty() {
            output.push_str("  (no selectable hunks)\n");
            continue;
        }
        for hunk in &file.hunks {
            output.push_str(&format!(
                "  [{}] @@ -{},{} +{},{} @@\n",
                hunk.id,
                hunk.old_start + 1,
                hunk.old_lines,
                hunk.new_start + 1,
                hunk.new_lines
            ));
        }
    }
    output
}

fn edit_system_prompt(skill_active: bool) -> String {
    let mut prompt = format!(
        "You are a coding assistant that proposes edits only. Follow repository context sections named `agent_instruction` when they apply; more specific nested AGENTS.md instructions override broader ones, while the user's request and Damaian's safety policy take precedence. Return exactly this format:\n{EDIT_FORMAT_HEADER}\nSUMMARY: short summary\nFILE: relative/path.ext\nSTATUS: modified\nCONTENT:\nfull replacement file content\nEND_FILE\nEND_PATCH\nDo not include Markdown fences. Do not include secrets. Use repository-relative paths only."
    );
    // Spec 118 §5.5, D15: the same sentence the chat prompt gets, only when a
    // skill is active. With no skill the edit prompt is byte-identical to
    // today's.
    if skill_active {
        prompt.push_str("\n\n");
        prompt.push_str(crate::skills::SKILL_INSTRUCTION_PARAGRAPH);
    }
    prompt
}

fn build_edit_prompt(plan: &ContextPlan) -> String {
    let mut context = String::new();
    let mut request = String::new();
    for section in plan.sections() {
        match section.name {
            PromptSectionName::RepositoryContext => context = section.text,
            PromptSectionName::UserRequest => request = section.text,
            // A one-shot edit has no conversation block.
            PromptSectionName::RecentConversation => {}
        }
    }

    // The request comes only from the plan's redacted `Required` item, never
    // from the caller's argument (Correction C17). The order stays
    // request-first: a one-shot edit makes a single call, so there is no cache
    // prefix to order and the existing shape is kept.
    let mut output = String::new();
    output.push_str("User edit request:\n");
    output.push_str(&request);
    output.push_str("\n\nRepository context:\n");
    output.push_str(&context);
    output
}

fn edit_session_title(prompt: &str) -> String {
    let title = prompt
        .split_whitespace()
        .take(8)
        .collect::<Vec<_>>()
        .join(" ");
    if title.is_empty() {
        format!("Edit {}", create_id("edit_title"))
    } else {
        title
    }
}

/// The refusal a hook denial produces: it names the deciding hook and its
/// reason, so a hook denial is distinguishable from a mode or profile refusal
/// (`context.md` §10). The reason is looked up by hook id because a later
/// `deny` outranks an earlier `request_approval`'s reason in `reasons`.
fn hook_refusal(outcome: &HookOutcome) -> String {
    let hook_id = outcome.deciding_hook.as_deref().unwrap_or("unknown");
    match outcome
        .reasons
        .iter()
        .find(|(id, _)| id == hook_id)
        .map(|(_, reason)| reason.as_str())
    {
        Some(reason) => format!("Refused by hook `{hook_id}`: {reason}"),
        None => format!("Refused by hook `{hook_id}`"),
    }
}

/// What a patch event's hooks see (`context.md` §6): paths and statuses, never
/// file content. `applied` is present only after the apply.
fn patch_hook_payload(patch: &ProposedPatch, applied: Option<&[String]>) -> serde_json::Value {
    let files: Vec<serde_json::Value> = patch
        .files
        .iter()
        .map(|file| serde_json::json!({"path": file.path, "status": file.status}))
        .collect();
    let mut payload = serde_json::json!({"patchId": patch.id, "files": files});
    if let Some(applied) = applied {
        payload["appliedFiles"] = serde_json::json!(applied);
    }
    payload
}

fn serialize_patch(patch: &ProposedPatch) -> String {
    let mut output = String::new();
    output.push_str("DAMAIAN_STORED_PATCH_V4\n");
    write_field(&mut output, "PATCH_ID", &patch.id);
    write_field(&mut output, "SESSION_ID", &patch.session_id);
    write_field(&mut output, "ORIGIN_SESSION_ID", &patch.origin_session_id);
    write_field(
        &mut output,
        "TASK_ID",
        patch.task_id.as_deref().unwrap_or_default(),
    );
    write_field(&mut output, "SUMMARY", &patch.summary);
    write_field(&mut output, "STATUS", &patch.status);
    write_field(
        &mut output,
        "CREATED_AT_MS",
        &patch.created_at_ms.to_string(),
    );
    // V4 adds the typed repair-scope review. An ordinary patch writes `null`,
    // so a reload reads the same absence the live proposal had.
    write_field(
        &mut output,
        "REPAIR_SCOPE",
        &serde_json::to_string(&patch.repair_scope).unwrap_or_else(|_| "null".to_string()),
    );
    write_field(&mut output, "FILE_COUNT", &patch.files.len().to_string());
    for file in &patch.files {
        output.push_str("FILE\n");
        write_field(&mut output, "PATH", &file.path);
        write_field(&mut output, "FILE_STATUS", &file.status);
        write_field(
            &mut output,
            "BASE_HASH",
            file.base_hash.as_deref().unwrap_or_default(),
        );
        write_field(&mut output, "NEW_HASH", &file.new_hash);
        write_field(&mut output, "NEW_CONTENT", &file.new_content);
        write_field(&mut output, "DIFF", &file.diff);
        write_field(
            &mut output,
            "HUNKS",
            &serde_json::to_string(&file.hunks).unwrap_or_default(),
        );
        output.push_str("END_FILE\n");
    }
    output.push_str("END_PATCH\n");
    output
}

fn deserialize_patch(raw: &str) -> Result<ProposedPatch> {
    let mut cursor = Cursor::new(raw);
    // Every version is accepted. V1 predates `SESSION_ID`, V2 predates
    // `ORIGIN_SESSION_ID` and V3 predates `REPAIR_SCOPE`; nothing is converted
    // and no file is rewritten, so a patch already on disk keeps working and
    // simply has no session, no origin, or no repair-scope review.
    // `read_field` is name-checked, so a version mismatch fails closed rather
    // than silently reading the next field's value.
    let version = cursor.read_line()?;
    let (has_session, has_origin, has_repair_scope) = match version.as_str() {
        "DAMAIAN_STORED_PATCH_V4" => (true, true, true),
        "DAMAIAN_STORED_PATCH_V3" => (true, true, false),
        "DAMAIAN_STORED_PATCH_V2" => (true, false, false),
        "DAMAIAN_STORED_PATCH_V1" => (false, false, false),
        other => {
            return Err(ClientError::InvalidInput(format!(
                "Unknown stored patch format: {other}"
            )));
        }
    };
    let id = cursor.read_field("PATCH_ID")?;
    let session_id = if has_session {
        cursor.read_field("SESSION_ID")?
    } else {
        String::new()
    };
    let origin_session_id = if has_origin {
        cursor.read_field("ORIGIN_SESSION_ID")?
    } else {
        String::new()
    };
    let task_id = empty_to_none(cursor.read_field("TASK_ID")?);
    let summary = cursor.read_field("SUMMARY")?;
    let status = cursor.read_field("STATUS")?;
    let created_at_ms = cursor
        .read_field("CREATED_AT_MS")?
        .parse()
        .map_err(|_| ClientError::InvalidInput("Stored patch has invalid timestamp".to_string()))?;
    let repair_scope = if has_repair_scope {
        let raw = cursor.read_field("REPAIR_SCOPE")?;
        serde_json::from_str(&raw).map_err(|error| {
            ClientError::InvalidInput(format!("Stored patch has an invalid repair scope: {error}"))
        })?
    } else {
        None
    };
    let file_count: usize = cursor.read_field("FILE_COUNT")?.parse().map_err(|_| {
        ClientError::InvalidInput("Stored patch has invalid file count".to_string())
    })?;
    let mut files = Vec::new();
    for _ in 0..file_count {
        cursor.expect_line("FILE")?;
        let path = cursor.read_field("PATH")?;
        let status = cursor.read_field("FILE_STATUS")?;
        let base_hash = empty_to_none(cursor.read_field("BASE_HASH")?);
        let new_hash = cursor.read_field("NEW_HASH")?;
        let new_content = cursor.read_field("NEW_CONTENT")?;
        let diff = cursor.read_field("DIFF")?;
        let hunks: Vec<crate::diff::Hunk> =
            serde_json::from_str(&cursor.read_field("HUNKS")?).unwrap_or_default();
        cursor.expect_line("END_FILE")?;
        files.push(crate::patch_engine::ProposedFilePatch {
            path,
            status,
            base_hash,
            new_content,
            new_hash,
            diff,
            hunks,
        });
    }
    Ok(ProposedPatch {
        id,
        session_id,
        origin_session_id,
        task_id,
        summary,
        status,
        created_at_ms,
        files,
        repair_scope,
    })
}

fn write_field(output: &mut String, name: &str, value: &str) {
    output.push_str(&format!("{name} {}\n", value.len()));
    output.push_str(value);
    output.push('\n');
}

fn empty_to_none(value: String) -> Option<String> {
    if value.is_empty() { None } else { Some(value) }
}

struct Cursor<'a> {
    raw: &'a str,
    position: usize,
}

impl<'a> Cursor<'a> {
    fn new(raw: &'a str) -> Self {
        Self { raw, position: 0 }
    }

    fn expect_line(&mut self, expected: &str) -> Result<()> {
        let line = self.read_line()?;
        if line == expected {
            Ok(())
        } else {
            Err(ClientError::InvalidInput(format!(
                "Expected {expected}, found {line}"
            )))
        }
    }

    fn read_field(&mut self, name: &str) -> Result<String> {
        let header = self.read_line()?;
        let expected_prefix = format!("{name} ");
        let Some(length_text) = header.strip_prefix(&expected_prefix) else {
            return Err(ClientError::InvalidInput(format!(
                "Expected field {name}, found {header}"
            )));
        };
        let length: usize = length_text
            .parse()
            .map_err(|_| ClientError::InvalidInput(format!("Invalid length for {name}")))?;
        if self.position + length > self.raw.len() {
            return Err(ClientError::InvalidInput(format!(
                "Stored field {name} is truncated"
            )));
        }
        let value = self.raw[self.position..self.position + length].to_string();
        self.position += length;
        if self.raw.as_bytes().get(self.position) == Some(&b'\n') {
            self.position += 1;
        }
        Ok(value)
    }

    fn read_line(&mut self) -> Result<String> {
        if self.position >= self.raw.len() {
            return Err(ClientError::InvalidInput(
                "Unexpected end of stored patch".to_string(),
            ));
        }
        let rest = &self.raw[self.position..];
        let Some(offset) = rest.find('\n') else {
            return Err(ClientError::InvalidInput(
                "Stored patch line is missing newline".to_string(),
            ));
        };
        let line = &rest[..offset];
        self.position += offset + 1;
        Ok(line.to_string())
    }
}
