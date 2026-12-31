//! Which changes are written at once, and which wait for the user
//! (`docs/specs/128_review_at_the_end/proposal.md` requirements 3, 4 and 6–10).
//!
//! [`ChatOrchestrator::write_or_ask`] is the only place that decides. Whatever
//! it cannot find out counts as a reason to ask.

use super::dispatch::{CallContext, ToolResult};
use super::*;
use crate::edit::{AutomaticApply, EditOrchestrator, ReviewNeeded};
use std::path::Component;

pub(super) enum WriteOrAsk {
    /// The model's tool result: the change was written, or was refused and
    /// nobody has to decide anything.
    Written(ToolResult),
    Ask(ReviewReason),
}

/// Why a patch waits for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ReviewReason {
    /// **Review after each patch** is on. The turn then is what it was before
    /// spec 128, so this reason is neither shown nor recorded.
    SettingOn,
    SettingUnreadable(String),
    NotInCodeMode,
    /// A hook asked for an approval.
    Hook(String),
    /// A repair reaches beyond the files that the failure is about.
    RepairScope,
    /// The repair repeats one that did not help. The verification ends as
    /// stalled instead, so nobody reviews this patch.
    RepairStalled,
    SensitiveFile(String, SensitiveKind),
    NoCheckpoint,
    Credential(String),
    /// One of the questions above could not be answered.
    Unclear(String),
}

impl ReviewReason {
    fn code(&self) -> &'static str {
        match self {
            Self::SettingOn => "setting_on",
            Self::SettingUnreadable(_) => "setting_unreadable",
            Self::NotInCodeMode => "not_in_code_mode",
            Self::Hook(_) => "hook",
            Self::RepairScope => "repair_scope",
            Self::RepairStalled => "repair_stalled",
            Self::SensitiveFile(..) => "sensitive_file",
            Self::NoCheckpoint => "no_checkpoint",
            Self::Credential(_) => "credential",
            Self::Unclear(_) => "unclear",
        }
    }

    /// What the user reads above the review, or `None` when a review is what
    /// they chose.
    pub(super) fn line(&self) -> Option<String> {
        Some(match self {
            Self::SettingOn | Self::RepairStalled => return None,
            Self::SettingUnreadable(error) => {
                format!("It needs your review because the settings could not be read: {error}")
            }
            Self::NotInCodeMode => {
                "It needs your review because the session is not in Code mode.".to_string()
            }
            Self::Hook(id) => format!("It needs your review because the hook `{id}` asks for it."),
            Self::RepairScope => "It needs your review because this repair changes files that the \
                                  failure is not about."
                .to_string(),
            Self::SensitiveFile(path, kind) => {
                format!("It needs your review because `{path}` {}.", kind.why())
            }
            Self::NoCheckpoint => "It needs your review because there is no checkpoint to bring \
                                   the files back."
                .to_string(),
            Self::Credential(path) => {
                format!("It needs your review because `{path}` seems to contain a credential.")
            }
            Self::Unclear(error) => {
                format!("It needs your review because a check before writing failed: {error}")
            }
        })
    }
}

/// What makes a file one that always asks (requirement 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SensitiveKind {
    GitHook,
    CiWorkflow,
    AgentInstructions,
    DamaianFiles,
    EditorFiles,
}

impl SensitiveKind {
    fn why(self) -> &'static str {
        match self {
            Self::GitHook => "belongs to Git or its hooks, which run by themselves",
            Self::CiWorkflow => "is a CI workflow, which runs by itself",
            Self::AgentInstructions => "tells Damaian and other assistants what to do",
            Self::DamaianFiles => "belongs to Damaian's own settings for this project",
            Self::EditorFiles => "can start programs when the project is opened",
        }
    }
}

enum Name {
    /// A folder, or anything of that name, with all that is below it.
    Folder(&'static str),
    File(&'static str),
    /// A file name that starts and ends like this.
    Like(&'static str, &'static str),
}

/// In small letters, and matched at any depth: a project in a subfolder has
/// its own instructions and editor files.
const SENSITIVE: &[(Name, SensitiveKind)] = &[
    (Name::Folder(".git"), SensitiveKind::GitHook),
    (Name::Folder(".husky"), SensitiveKind::GitHook),
    (Name::Folder(".githooks"), SensitiveKind::GitHook),
    (Name::File("lefthook.yml"), SensitiveKind::GitHook),
    (Name::File("lefthook.yaml"), SensitiveKind::GitHook),
    (Name::File(".lefthook.yml"), SensitiveKind::GitHook),
    (Name::File(".lefthook.yaml"), SensitiveKind::GitHook),
    (
        Name::Like(".pre-commit-config.", ""),
        SensitiveKind::GitHook,
    ),
    (Name::Folder(".github/workflows"), SensitiveKind::CiWorkflow),
    (Name::Folder(".github/actions"), SensitiveKind::CiWorkflow),
    (Name::Like(".gitlab-ci.", ""), SensitiveKind::CiWorkflow),
    (Name::Folder(".gitlab/ci"), SensitiveKind::CiWorkflow),
    (Name::Folder(".circleci"), SensitiveKind::CiWorkflow),
    (
        Name::Like("bitbucket-pipelines.", ""),
        SensitiveKind::CiWorkflow,
    ),
    (
        Name::Like("azure-pipelines", ".yml"),
        SensitiveKind::CiWorkflow,
    ),
    (
        Name::Like("azure-pipelines", ".yaml"),
        SensitiveKind::CiWorkflow,
    ),
    (Name::Folder(".azure-pipelines"), SensitiveKind::CiWorkflow),
    (Name::Like("jenkinsfile", ""), SensitiveKind::CiWorkflow),
    (Name::Like("", ".jenkinsfile"), SensitiveKind::CiWorkflow),
    (Name::File("agents.md"), SensitiveKind::AgentInstructions),
    (
        Name::File("agents.override.md"),
        SensitiveKind::AgentInstructions,
    ),
    (Name::File("claude.md"), SensitiveKind::AgentInstructions),
    (
        Name::File("claude.local.md"),
        SensitiveKind::AgentInstructions,
    ),
    (Name::File("gemini.md"), SensitiveKind::AgentInstructions),
    (Name::Folder(".claude"), SensitiveKind::AgentInstructions),
    (Name::Folder(".agents"), SensitiveKind::AgentInstructions),
    (Name::Folder(".cursor"), SensitiveKind::AgentInstructions),
    (Name::File(".cursorrules"), SensitiveKind::AgentInstructions),
    (
        Name::File(".windsurfrules"),
        SensitiveKind::AgentInstructions,
    ),
    (
        Name::File("copilot-instructions.md"),
        SensitiveKind::AgentInstructions,
    ),
    (
        Name::Folder(".github/instructions"),
        SensitiveKind::AgentInstructions,
    ),
    (Name::Folder(".damaian"), SensitiveKind::DamaianFiles),
    (Name::Folder(".vscode"), SensitiveKind::EditorFiles),
    (Name::Folder(".idea"), SensitiveKind::EditorFiles),
    (
        Name::Like("", ".code-workspace"),
        SensitiveKind::EditorFiles,
    ),
    (Name::File(".envrc"), SensitiveKind::EditorFiles),
];

/// One spelling for every name that a file system without regard to case takes
/// for the same: upper case first, because `ſ` and the Kelvin sign become
/// plain letters only there. Characters that show nothing are left out.
fn plain_name(name: &str) -> String {
    name.chars()
        .filter(|character| {
            !matches!(*character,
                '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
        .collect::<String>()
        .to_uppercase()
        .to_lowercase()
}

fn sensitive_name(path: &Path) -> Option<SensitiveKind> {
    let parts: Vec<String> = path
        .components()
        .map(|part| plain_name(&part.as_os_str().to_string_lossy()))
        .collect();
    let file = parts.last()?;
    SENSITIVE
        .iter()
        .find(|(name, _)| match name {
            Name::Folder(folder) => {
                let folder: Vec<&str> = folder.split('/').collect();
                parts.windows(folder.len()).any(|window| window == folder)
            }
            Name::File(name) => file == name,
            Name::Like(start, end) => file.starts_with(start) && file.ends_with(end),
        })
        .map(|(_, kind)| *kind)
}

/// Whether writing `path` would write a file of the table, under this name or
/// under the one its links lead to. An error means that nobody can tell.
fn sensitive_file(root: &Path, path: &str) -> Result<Option<SensitiveKind>> {
    let path = Path::new(path);
    if !path
        .components()
        .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
    {
        return Err(ClientError::InvalidInput(format!(
            "{} is not a path inside the project",
            path.display()
        )));
    }
    if let Some(kind) = sensitive_name(path) {
        return Ok(Some(kind));
    }
    let root = std::fs::canonicalize(root)?;
    // The file may be new, and its folders too, so only what exists resolves.
    let mut existing = root.join(path);
    let mut rest = Vec::new();
    while std::fs::symlink_metadata(&existing).is_err() {
        let Some(name) = existing.file_name() else {
            break;
        };
        rest.push(name.to_os_string());
        existing.pop();
    }
    let mut resolved = std::fs::canonicalize(&existing)?;
    resolved.extend(rest.iter().rev());
    let inside = resolved.strip_prefix(&root).map_err(|_| {
        ClientError::AccessDenied(format!("{} leads outside the project", path.display()))
    })?;
    Ok(sensitive_name(inside))
}

impl ChatOrchestrator {
    /// Writes a stored patch without a click, or says why it has to wait.
    pub(super) fn write_or_ask(
        &self,
        cx: &mut CallContext<'_, '_>,
        patch: &ProposedPatch,
    ) -> Result<WriteOrAsk> {
        let edits = self.edit_orchestrator();
        let reason = match self.reason_to_ask(cx, patch, &edits) {
            Some(reason) => reason,
            None => match self.write_change(cx, patch, &edits)? {
                WriteOrAsk::Written(result) => return Ok(WriteOrAsk::Written(result)),
                WriteOrAsk::Ask(reason) => reason,
            },
        };
        if reason != ReviewReason::SettingOn {
            self.audit_log.record(
                "patch_waits_for_review",
                &[
                    ("actor", "system".to_string()),
                    ("sessionId", cx.session.id.clone()),
                    ("taskId", cx.task.id.clone()),
                    ("patchId", patch.id.clone()),
                    ("reason", reason.code().to_string()),
                ],
            )?;
        }
        Ok(WriteOrAsk::Ask(reason))
    }

    /// Every reason that can be seen before the apply step. The setting comes
    /// first: with it on, nothing else is looked at.
    fn reason_to_ask(
        &self,
        cx: &CallContext<'_, '_>,
        patch: &ProposedPatch,
        edits: &EditOrchestrator,
    ) -> Option<ReviewReason> {
        match self.review_after_each_patch() {
            Ok(false) => {}
            Ok(true) => return Some(ReviewReason::SettingOn),
            Err(error) => return Some(ReviewReason::SettingUnreadable(error.to_string())),
        }
        // The mode the turn started in, and the one the session has now.
        if cx.mode != SessionMode::Code
            || self.session_store.session_mode(&cx.session.id) != SessionMode::Code
        {
            return Some(ReviewReason::NotInCodeMode);
        }
        if let Some(hook) = &cx.hook_wants_review {
            return Some(ReviewReason::Hook(hook.clone()));
        }
        // Attached only when the repair leaves its scope.
        if patch.repair_scope.is_some() {
            return Some(ReviewReason::RepairScope);
        }
        for file in &patch.files {
            match sensitive_file(cx.repository_root, &file.path) {
                Ok(None) => {}
                Ok(Some(kind)) => {
                    return Some(ReviewReason::SensitiveFile(file.path.clone(), kind));
                }
                Err(error) => return Some(ReviewReason::Unclear(error.to_string())),
            }
        }
        match self
            .checkpoint_store
            .read_checkpoint_for_task(&cx.session.repository_id, &cx.task.id)
        {
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => return Some(ReviewReason::NoCheckpoint),
        }
        match edits.preview_stored_patch_secrets(cx.repository_root, &patch.id, None, None) {
            Ok(found) => found
                .into_iter()
                .next()
                .map(|warning| ReviewReason::Credential(warning.path)),
            // The file changed since the patch was made. The apply step
            // refuses it and tells the model.
            Err(ClientError::PatchStale(_)) => None,
            Err(error) => Some(ReviewReason::Unclear(error.to_string())),
        }
    }

    /// **Review after each patch**, read from the files again so that turning
    /// it on holds the next change of a turn that is already running. Turning
    /// it off waits for the next turn.
    pub(super) fn review_after_each_patch(&self) -> Result<bool> {
        if self.config.require_approval_for_file_edits {
            return Ok(true);
        }
        match &self.settings_files {
            Some(files) => files.review_after_each_patch(),
            None => Ok(false),
        }
    }

    fn write_change(
        &self,
        cx: &mut CallContext<'_, '_>,
        patch: &ProposedPatch,
        edits: &EditOrchestrator,
    ) -> Result<WriteOrAsk> {
        let summary = format!("Changed files: {}", patch.summary);
        if cx.sink.cancel.is_cancelled() {
            return Ok(WriteOrAsk::Written((
                summary,
                "The user stopped the turn, so this change was not written.".to_string(),
                ActionOutcome::Failed,
            )));
        }
        if cx.turn_options.verification_turn
            && self.repair_repeats_itself(cx.repository_root, cx.session, cx.task, patch)?
        {
            return Ok(WriteOrAsk::Ask(ReviewReason::RepairStalled));
        }
        // What the step has seen so far was there before the change, so it
        // goes to the log first.
        self.attach_step_evidence(cx.session, cx.task, cx.plan, cx.step_evidence);
        let applied = match edits.apply_without_review(cx.repository_root, &patch.id) {
            Ok(AutomaticApply::Written(applied)) => applied,
            Ok(AutomaticApply::NeedsReview(ReviewNeeded::Hook(id))) => {
                return Ok(WriteOrAsk::Ask(ReviewReason::Hook(id)));
            }
            Ok(AutomaticApply::NeedsReview(ReviewNeeded::NoCheckpoint)) => {
                return Ok(WriteOrAsk::Ask(ReviewReason::NoCheckpoint));
            }
            Err(error) => {
                let mut result = format!("Cannot write that change: {error}");
                // These are refused before the first byte. Anything else may
                // have stopped between two files.
                if !matches!(
                    error,
                    ClientError::PatchStale(_)
                        | ClientError::PatchConflict(_)
                        | ClientError::PolicyBlocked(_)
                        | ClientError::AccessDenied(_)
                ) {
                    result.push_str(
                        "\nSome of the files may have been changed. Read them again before you \
                         go on.",
                    );
                }
                return Ok(WriteOrAsk::Written((
                    summary,
                    result,
                    ActionOutcome::Failed,
                )));
            }
        };
        // The apply step wrote its evidence to the log, where the plan in
        // memory does not see it (P3).
        if cx.plan.is_some()
            && let Some(plan) = self
                .session_store
                .read_task_plan(&cx.session.id, &cx.task.id)?
        {
            cx.sink.plan(&plan);
            *cx.plan = Some(plan);
        }
        let mut result = format!(
            "Written to the project: {}. The files have the new content now, and the user \
             reviews all changes at the end. Go on with the next step.",
            applied
                .applied_files
                .iter()
                .map(|path| format!("`{path}`"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        for warning in applied.warnings.iter().chain(&applied.hook_warnings) {
            result.push_str("\nNote: ");
            result.push_str(warning);
        }
        if let Some(build) = self.build_after_change(
            cx.repository_root,
            cx.session,
            cx.task,
            cx.plan.as_ref(),
            patch,
            cx.sink,
        ) {
            result.push_str("\n\n");
            result.push_str(&build);
        }
        Ok(WriteOrAsk::Written((summary, result, ActionOutcome::Ok)))
    }

    /// The apply step the review's **Apply** runs, over this orchestrator's
    /// own collaborators.
    fn edit_orchestrator(&self) -> EditOrchestrator {
        EditOrchestrator::new(
            self.config.clone(),
            self.scanner.clone(),
            self.audit_log.clone(),
            self.indexer.clone(),
            self.context_manager.clone(),
            self.session_store.clone(),
            self.patch_engine.clone(),
            self.patch_store.clone(),
            self.checkpoint_store.clone(),
            self.hooks.clone(),
        )
    }
}

#[cfg(test)]
#[path = "tests/sensitive_file_tests.rs"]
mod sensitive_file_tests;
