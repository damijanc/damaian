use crate::audit::AuditLog;
use crate::config::Config;
use crate::diff::{Hunk, diff_file, reconstruct_content};
use crate::error::{ClientError, Result};
use crate::hash::{create_id, file_hash, now_millis, sha256};
use crate::path_policy::PathPolicy;
use crate::secret_scanner::{SecretFinding, SecretScanner, redaction_placeholders};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Parses a hunk-selection JSON object mapping each file path to the list of
/// accepted hunk ids, e.g. `{"src/app.js":["hunk_0","hunk_1"]}`. Shared by
/// the desktop `/api/apply-patch` route and the CLI's `--hunk-selection`
/// flag so both entry points accept exactly the same wire format.
pub fn parse_hunk_selection(value: &str) -> Result<HashMap<String, Vec<String>>> {
    serde_json::from_str(value)
        .map_err(|error| ClientError::InvalidInput(format!("Invalid hunk selection: {error}")))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedFilePatch {
    pub path: String,
    pub status: String,
    pub base_hash: Option<String>,
    pub new_content: String,
    pub new_hash: String,
    pub diff: String,
    pub hunks: Vec<Hunk>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedPatch {
    pub id: String,
    pub task_id: Option<String>,
    /// The session this patch belongs to, or empty for a patch stored before
    /// the field existed.
    ///
    /// Needed because a patch's action marker and its recovery reattachment
    /// (spec 17 §5.5) both live in a *per-session* log, and `task_id` alone
    /// cannot name one. `PatchEngine` does not know about sessions, so
    /// `create_patch` leaves this empty and the orchestrator that owns the
    /// session fills it in before saving.
    pub session_id: String,
    /// The chat session the user proposed this patch from, when it differs
    /// from `session_id`, or empty. `EditOrchestrator::propose_edit` writes
    /// into a session of its own, which always reads as Code, so apply
    /// re-checks this session's mode instead: switching the conversation to
    /// Ask after the preview appears must still refuse the apply (spec 20
    /// §7.3).
    pub origin_session_id: String,
    pub summary: String,
    pub status: String,
    pub created_at_ms: u128,
    pub files: Vec<ProposedFilePatch>,
    /// The engine's typed repair-scope review (spec 102 Task 5), or `None` for
    /// an ordinary patch or a repair that stays inside its existing scope.
    ///
    /// Stored on the patch rather than rebuilt by a renderer so a live card, a
    /// reattached card, a worker result and a reloaded session all show the
    /// same one-shot expansion fact.
    pub repair_scope: Option<crate::repair_scope::RepairScopeReview>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchApplyResult {
    pub patch_id: String,
    pub applied_files: Vec<String>,
    /// The same files, each with the hash of what was actually written.
    ///
    /// Separate from `applied_files` rather than replacing it: every existing
    /// caller wants the path list and nothing else, and widening their type to
    /// carry a hash they ignore would be churn for no gain.
    ///
    /// The hash is the *applied* one, which for a partial-hunk accept differs
    /// from the patch's `new_hash` — see `RollbackSnapshot::applied_hash`.
    /// Spec 21's `Evidence::PatchApplied` is built from this, and a step's
    /// status rests on it, so reporting the proposal's hash would make the
    /// evidence assert a file Damaian never wrote.
    pub applied: Vec<crate::plan::PatchedFile>,
    pub warnings: Vec<String>,
    /// What the `before_patch_apply`/`after_patch_apply` hooks said that a
    /// caller should show beside the result (spec 32 `context.md` §10).
    /// Separate from `warnings`, which is the patch engine's own, so a caller
    /// can tell a hook's advice from a patch problem.
    pub hook_warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchRollbackResult {
    pub patch_id: String,
    pub restored_files: Vec<String>,
    pub deleted_files: Vec<String>,
    pub warnings: Vec<String>,
}

/// Pre-apply per-file snapshot used to roll back an applied patch. `content` is
/// the user's file exactly as it was, unredacted.
///
/// That is deliberate, and the same rule the checkpoint store follows (see
/// `docs/specs/16_session_checkpoints_and_rewind.md` §5.2): secret redaction
/// covers what leaves the user's control — model context, command output,
/// diffs, the audit log — and a rollback snapshot is a local copy made so a
/// file can be put back. Redacting it protects nothing and destroys the user's
/// file on rollback, which is the failure this capture exists to prevent. The
/// snapshot lives under `<data_dir>/rollback/` with the sessions and audit
/// data, and is not safe to share.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RollbackSnapshot {
    path: String,
    base_hash: String,
    /// Whether the file existed before the patch was applied. When false,
    /// the file was newly created by the patch, so rollback deletes it
    /// instead of writing back `content`.
    existed: bool,
    captured_at_ms: u128,
    content: String,
    /// Hash of the content actually written to disk when the patch was
    /// applied (which may differ from `ProposedFilePatch::new_hash` if only
    /// some hunks were accepted). Rollback's conflict check compares against
    /// this instead of `new_hash` so partial-hunk applies can still be
    /// safely rolled back.
    applied_hash: String,
}

/// One selected file whose generated content the secret scanner flagged.
///
/// Carries only the path, the distinct finding categories, and how many were
/// found — never the matched text, so surfacing this to the UI or the audit
/// log cannot leak a real credential.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeneratedSecretWarning {
    pub path: String,
    pub categories: Vec<String>,
    pub count: usize,
}

/// Why a stored patch could not be applied: one or more selected files no
/// longer hash to the patch's base (spec 115). Every stale selected file is
/// listed, not only the first, so the user and the rework turn see the whole
/// picture from one click.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StalePatch {
    pub patch_id: String,
    pub files: Vec<StaleFile>,
}

/// One selected file whose current content is not the content the patch was
/// made against.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StaleFile {
    pub path: String,
    /// The change since the patch was made, as a redacted unified diff from
    /// the patch's base to the current content. `None` when the base cannot be
    /// rebuilt exactly (its hunks were redacted, or they do not undo to
    /// `base_hash`): a guessed base would describe a change nobody made.
    pub change_diff: Option<String>,
    pub changed_by: ChangedBy,
}

/// Who made the change that made a file stale.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ChangedBy {
    /// The latest patch Damaian wrote to this path after the stale patch was
    /// created, from its `file_modified` audit event. `session_id` and
    /// `session_title` are empty when that patch names no readable session.
    #[serde(rename_all = "camelCase")]
    Patch {
        patch_id: String,
        session_id: String,
        session_title: String,
        /// `u64`, not the engine's usual `u128`: serde cannot read a `u128`
        /// back inside an internally tagged enum, and this is read back from
        /// the session log.
        at_ms: u64,
    },
    /// No Damaian patch wrote this path since: an editor, a command, `git`.
    Outside,
    /// The audit log is disabled, so Damaian cannot tell whether one of its
    /// own patches made the change. Saying "outside Damaian" then would be a
    /// guess presented as a fact.
    Unknown,
}

/// One `file_modified` audit event for a path, as stale-patch attribution
/// reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileModifiedEvent {
    pub patch_id: String,
    pub at_ms: u128,
    /// The hash of what that patch wrote, empty for a deletion.
    pub new_hash: String,
}

/// A selected file resolved against the working tree, with the exact content
/// it would receive.
struct PreparedFile<'patch> {
    file: &'patch ProposedFilePatch,
    absolute_path: PathBuf,
    current_content: Option<String>,
    content_to_write: String,
}

struct PreparedApply<'patch> {
    files: Vec<PreparedFile<'patch>>,
    excluded_hunks: Vec<(String, Vec<String>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedChange {
    pub path: String,
    pub new_content: String,
    pub status: Option<String>,
    pub allow_restricted: bool,
}

#[derive(Debug, Clone)]
pub struct PatchEngine {
    config: Config,
    audit_log: AuditLog,
    scanner: SecretScanner,
    path_policy: PathPolicy,
}

impl PatchEngine {
    pub fn new(
        config: Config,
        audit_log: AuditLog,
        scanner: SecretScanner,
        path_policy: PathPolicy,
    ) -> Self {
        Self {
            config,
            audit_log,
            scanner,
            path_policy,
        }
    }

    /// The changes whose file already holds exactly the proposed content, by
    /// their requested path. Such a change edits nothing, so a model's
    /// proposal leaves it out, and one that is all such changes is refused
    /// (observation 99).
    ///
    /// Path errors are left to [`Self::create_patch`], which reports them.
    pub fn unchanged_paths(
        &self,
        root_path: impl AsRef<Path>,
        changes: &[ProposedChange],
    ) -> Vec<String> {
        changes
            .iter()
            // A deletion carries empty content, so deleting an existing empty
            // file (`.gitkeep`, an empty `__init__.py`) would otherwise look
            // unchanged. Removing a file is always a change.
            .filter(|change| change.status.as_deref() != Some("deleted"))
            .filter(|change| {
                self.path_policy
                    .resolve_for_write(&root_path, &change.path)
                    .ok()
                    .and_then(|target| read_existing(&target.absolute_path).ok().flatten())
                    .is_some_and(|old| old == change.new_content)
            })
            .map(|change| change.path.clone())
            .collect()
    }

    /// Refuses a whole-file proposal that leaves nothing of a file with text,
    /// unless it deletes the file. Such a proposal is a model's mistake far
    /// more often than a wish, and applying it loses the file's text.
    ///
    /// Not part of [`Self::create_patch`], which also receives the changes of
    /// `edit_file`: those name the text they remove, so they may remove all.
    ///
    /// Path errors are left to [`Self::create_patch`], which reports them.
    pub fn refuse_emptied_files(
        &self,
        root_path: impl AsRef<Path>,
        changes: &[ProposedChange],
    ) -> Result<()> {
        for change in changes {
            if change.status.as_deref() == Some("deleted") || !change.new_content.trim().is_empty()
            {
                continue;
            }
            let Ok(target) = self.path_policy.resolve_for_write(&root_path, &change.path) else {
                continue;
            };
            let old = read_existing(&target.absolute_path).ok().flatten();
            if old.is_some_and(|old| !old.trim().is_empty()) {
                return Err(ClientError::InvalidInput(format!(
                    "{} has text, and the proposed content is empty. Nothing was changed. Send \
                     the whole new content, change only some lines with edit_file, or set the \
                     status to `deleted` to remove the file",
                    target.relative_path
                )));
            }
        }
        Ok(())
    }

    pub fn create_patch(
        &self,
        root_path: impl AsRef<Path>,
        changes: &[ProposedChange],
        task_id: Option<&str>,
        summary: &str,
    ) -> Result<ProposedPatch> {
        let mut files = Vec::new();
        for change in changes {
            let target = self
                .path_policy
                .resolve_for_write(&root_path, &change.path)?;
            self.path_policy
                .assert_not_restricted(&target.relative_path, change.allow_restricted)?;
            let old_content = read_existing(&target.absolute_path)?;
            refuse_copied_placeholders(
                &target.relative_path,
                old_content.as_deref().unwrap_or_default(),
                &change.new_content,
            )?;
            refuse_stand_in_content(
                &target.relative_path,
                old_content.as_deref().unwrap_or_default(),
                &change.new_content,
            )?;
            let status = old_content
                .as_ref()
                .map(|_| {
                    change
                        .status
                        .clone()
                        .unwrap_or_else(|| "modified".to_string())
                })
                .unwrap_or_else(|| "added".to_string());
            let file_diff = diff_file(
                old_content.as_deref().unwrap_or_default(),
                &change.new_content,
                &target.relative_path,
            );
            let diff = self.scanner.redact(&file_diff.text).text;
            let hunks = self.redact_hunks(file_diff.hunks);
            files.push(ProposedFilePatch {
                path: target.relative_path.clone(),
                status,
                base_hash: old_content.as_ref().map(sha256),
                new_hash: sha256(change.new_content.as_bytes()),
                diff,
                hunks,
                new_content: change.new_content.clone(),
            });
        }

        let patch = ProposedPatch {
            id: create_id("patch"),
            task_id: task_id.map(|value| value.to_string()),
            // Filled in by the caller that owns the session — see the field's
            // doc comment.
            session_id: String::new(),
            origin_session_id: String::new(),
            summary: summary.to_string(),
            status: "pending".to_string(),
            created_at_ms: now_millis(),
            files,
            repair_scope: None,
        };

        self.audit_log.record(
            "patch_proposed",
            &[
                ("actor", "assistant".to_string()),
                ("taskId", task_id.unwrap_or_default().to_string()),
                ("patchId", patch.id.clone()),
                ("status", "pending".to_string()),
                (
                    "files",
                    patch
                        .files
                        .iter()
                        .map(|file| file.path.clone())
                        .collect::<Vec<_>>()
                        .join(","),
                ),
                ("summary", summary.to_string()),
            ],
        )?;

        Ok(patch)
    }

    /// Redacts the display text of each hunk's lines. Position metadata
    /// (`old_start`/`old_lines`/`new_start`/`new_lines`) is left untouched
    /// since `reconstruct_content` only ever uses those offsets against
    /// freshly-recomputed, unredacted content at apply time — never the
    /// stored (possibly redacted) line text.
    fn redact_hunks(&self, hunks: Vec<Hunk>) -> Vec<Hunk> {
        hunks
            .into_iter()
            .map(|hunk| Hunk {
                lines: hunk
                    .lines
                    .into_iter()
                    .map(|line| crate::diff::DiffLine {
                        text: self.scanner.redact(&line.text).text,
                        ..line
                    })
                    .collect(),
                ..hunk
            })
            .collect()
    }

    /// The patch's files the caller selected, in patch order, refusing a
    /// selection that names a file the patch does not have.
    fn select_files<'patch>(
        patch: &'patch ProposedPatch,
        approved_paths: Option<&[String]>,
    ) -> Result<Vec<&'patch ProposedFilePatch>> {
        let selected_paths = approved_paths
            .map(|paths| paths.to_vec())
            .unwrap_or_else(|| patch.files.iter().map(|file| file.path.clone()).collect());
        if selected_paths.is_empty() {
            return Err(ClientError::InvalidInput(
                "No patch files selected for apply".to_string(),
            ));
        }
        let patch_paths = patch
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>();
        if let Some(path) = selected_paths
            .iter()
            .find(|path| !patch_paths.contains(&path.as_str()))
        {
            return Err(ClientError::InvalidInput(format!(
                "Selected patch file was not found: {path}"
            )));
        }
        let selected = patch
            .files
            .iter()
            .filter(|file| selected_paths.contains(&file.path))
            .collect::<Vec<_>>();
        if selected.is_empty() {
            return Err(ClientError::InvalidInput(
                "Selected patch files were not found in the stored patch".to_string(),
            ));
        }
        Ok(selected)
    }

    /// Checks every selected file against its base hash before anything is
    /// written, and reports all the stale ones (spec 115 requirements 1–3).
    ///
    /// `attribute` turns one `file_modified` event (newest first) into who
    /// changed the file, or `None` to look at the next older one: the patch
    /// engine knows the audit log but not sessions or repositories, so the
    /// orchestrator that does decides which event belongs to this repository
    /// and names its session. The hash comparison itself is the same strict
    /// equality the apply always used.
    pub fn find_stale(
        &self,
        root_path: impl AsRef<Path>,
        patch: &ProposedPatch,
        approved_paths: Option<&[String]>,
        attribute: &dyn Fn(&FileModifiedEvent, Option<&str>) -> Option<ChangedBy>,
    ) -> Result<Option<StalePatch>> {
        let mut stale = Vec::new();
        for file in Self::select_files(patch, approved_paths)? {
            let target = self.path_policy.resolve_for_write(&root_path, &file.path)?;
            // Before reading: a stale restricted file's change would otherwise
            // be described in a diff headed for the window and the model.
            self.path_policy
                .assert_not_restricted(&target.relative_path, false)?;
            let current_content = read_existing(&target.absolute_path)?;
            let current_hash = current_content.as_ref().map(sha256);
            if current_hash == file.base_hash {
                continue;
            }
            stale.push(StaleFile {
                path: file.path.clone(),
                change_diff: self.change_since(file, current_content.as_deref()),
                changed_by: self.changed_by(patch, &file.path, current_hash.as_deref(), attribute),
            });
        }
        Ok((!stale.is_empty()).then(|| StalePatch {
            patch_id: patch.id.clone(),
            files: stale,
        }))
    }

    /// The redacted diff from the patch's base to `current`, or `None` when
    /// the base cannot be rebuilt exactly.
    fn change_since(&self, file: &ProposedFilePatch, current: Option<&str>) -> Option<String> {
        let base = match &file.base_hash {
            Some(base_hash) => rebuild_base(file, base_hash)?,
            // The file did not exist when the patch was made.
            None => String::new(),
        };
        let text = diff_file(&base, current.unwrap_or_default(), &file.path).text;
        Some(self.scanner.redact(&text).text)
    }

    fn changed_by(
        &self,
        patch: &ProposedPatch,
        path: &str,
        current_hash: Option<&str>,
        attribute: &dyn Fn(&FileModifiedEvent, Option<&str>) -> Option<ChangedBy>,
    ) -> ChangedBy {
        if !self.audit_log.is_enabled() {
            return ChangedBy::Unknown;
        }
        let mut events = self
            .audit_log
            .read_events("file_modified")
            .into_iter()
            .filter(|event| event.get("resourcePath").map(String::as_str) == Some(path))
            .filter_map(|event| {
                let patch_id = event.get("patchId")?.clone();
                let at_ms = event.get("timestampMs")?.parse::<u128>().ok()?;
                Some(FileModifiedEvent {
                    patch_id,
                    at_ms,
                    new_hash: event.get("newHash").cloned().unwrap_or_default(),
                })
            })
            // Strictly after: an event at the patch's own millisecond was
            // already on disk when its preview read the file.
            .filter(|event| event.at_ms > patch.created_at_ms && event.patch_id != patch.id)
            .collect::<Vec<_>>();
        events.sort_by_key(|event| std::cmp::Reverse(event.at_ms));
        events
            .iter()
            .find_map(|event| attribute(event, current_hash))
            .unwrap_or(ChangedBy::Outside)
    }

    /// Resolves the selected files, verifies none has drifted since the patch
    /// was generated, and computes the exact bytes each one would receive.
    /// Shared by `apply_patch` and `preview_generated_secrets` so the content
    /// the user is warned about is byte-for-byte the content that would be
    /// written — including partial-hunk reconstruction.
    ///
    /// Every selected file is checked before any content is computed, and one
    /// stale file refuses the whole selection (spec 115 requirement 2): a
    /// patch's files usually depend on each other.
    ///
    /// Does not touch disk beyond reading the current files.
    fn prepare_files<'patch>(
        &self,
        root_path: impl AsRef<Path>,
        patch: &'patch ProposedPatch,
        approved_paths: Option<&[String]>,
        hunk_selection: Option<&HashMap<String, Vec<String>>>,
    ) -> Result<PreparedApply<'patch>> {
        // A caller of the bare engine has no sessions to name, so a Damaian
        // patch is attributed by its id alone.
        let by_patch_id = |event: &FileModifiedEvent, _: Option<&str>| {
            Some(ChangedBy::Patch {
                patch_id: event.patch_id.clone(),
                session_id: String::new(),
                session_title: String::new(),
                at_ms: u64::try_from(event.at_ms).unwrap_or(u64::MAX),
            })
        };
        if let Some(report) = self.find_stale(&root_path, patch, approved_paths, &by_patch_id)? {
            return Err(ClientError::PatchStale(Box::new(report)));
        }
        let selected = Self::select_files(patch, approved_paths)?;

        let mut files = Vec::new();
        // Per file, the hunk ids present in the patch but excluded by the
        // caller's `hunk_selection`. Recorded as an audit event after apply
        // so the trail reflects what was left out, not only what was applied.
        let mut excluded_hunks: Vec<(String, Vec<String>)> = Vec::new();
        for file in selected {
            let target = self.path_policy.resolve_for_write(&root_path, &file.path)?;
            self.path_policy
                .assert_not_restricted(&target.relative_path, false)?;
            let current_content = read_existing(&target.absolute_path)?;
            // Checked again on the content this loop will build from, so the
            // write can never rest on a read the stale check did not make.
            if current_content.as_ref().map(sha256) != file.base_hash {
                return Err(ClientError::PatchStale(Box::new(StalePatch {
                    patch_id: patch.id.clone(),
                    files: vec![StaleFile {
                        path: file.path.clone(),
                        change_diff: self.change_since(file, current_content.as_deref()),
                        changed_by: ChangedBy::Outside,
                    }],
                })));
            }

            let content_to_write = if file.status == "deleted" {
                String::new()
            } else {
                match hunk_selection.and_then(|selection| selection.get(&file.path)) {
                    Some(accepted_hunk_ids) => {
                        let excluded = file
                            .hunks
                            .iter()
                            .filter(|hunk| !accepted_hunk_ids.contains(&hunk.id))
                            .map(|hunk| hunk.id.clone())
                            .collect::<Vec<_>>();
                        if !excluded.is_empty() {
                            excluded_hunks.push((file.path.clone(), excluded));
                        }
                        reconstruct_content(
                            current_content.as_deref().unwrap_or_default(),
                            &file.new_content,
                            &file.hunks,
                            accepted_hunk_ids,
                        )
                    }
                    None => file.new_content.clone(),
                }
            };

            files.push(PreparedFile {
                file,
                absolute_path: target.absolute_path,
                current_content,
                content_to_write,
            });
        }

        Ok(PreparedApply {
            files,
            excluded_hunks,
        })
    }

    /// What the scanner flags in the content a file would receive, less what
    /// the file already holds (spec 88). A value already in the file is not
    /// generated by this patch: `chat.rs` keeps fake tokens in its tests, and
    /// every patch to it was flagged for them. Matched by value, per
    /// occurrence, so a second copy of an existing value is still new.
    fn added_secrets(&self, prepared_file: &PreparedFile<'_>) -> Vec<SecretFinding> {
        let new = &prepared_file.content_to_write;
        let mut existing = prepared_file
            .current_content
            .as_deref()
            .map(|old| {
                self.scanner
                    .scan(old)
                    .into_iter()
                    .map(|finding| &old[finding.start..finding.end])
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        self.scanner
            .scan(new)
            .into_iter()
            .filter(|finding| {
                let value = &new[finding.start..finding.end];
                match existing.iter().position(|known| *known == value) {
                    Some(position) => {
                        existing.swap_remove(position);
                        false
                    }
                    None => true,
                }
            })
            .collect()
    }

    /// Reports which selected files the secret scanner flags, without applying
    /// anything.
    ///
    /// This is what lets the UI warn *before* apply and then offer to go ahead
    /// anyway: `apply_patch` alone can only refuse, and an error string cannot
    /// tell the user which file tripped the check. Only category names and
    /// counts are reported — never the matched values.
    pub fn preview_generated_secrets(
        &self,
        root_path: impl AsRef<Path>,
        patch: &ProposedPatch,
        approved_paths: Option<&[String]>,
        hunk_selection: Option<&HashMap<String, Vec<String>>>,
    ) -> Result<Vec<GeneratedSecretWarning>> {
        let prepared = self.prepare_files(root_path, patch, approved_paths, hunk_selection)?;
        Ok(prepared
            .files
            .iter()
            .filter_map(|prepared_file| {
                let findings = self.added_secrets(prepared_file);
                if findings.is_empty() {
                    return None;
                }
                let mut categories = findings
                    .iter()
                    .map(|finding| finding.category.clone())
                    .collect::<Vec<_>>();
                categories.sort();
                categories.dedup();
                Some(GeneratedSecretWarning {
                    path: prepared_file.file.path.clone(),
                    categories,
                    count: findings.len(),
                })
            })
            .collect())
    }

    pub fn apply_patch(
        &self,
        root_path: impl AsRef<Path>,
        patch: &ProposedPatch,
        approved_paths: Option<&[String]>,
        hunk_selection: Option<&HashMap<String, Vec<String>>>,
        approved_by: &str,
        allow_generated_secrets: bool,
    ) -> Result<PatchApplyResult> {
        // Held from the hash check to the last write: two sessions' hosts in
        // one checkout could otherwise both find a file at its base hash and
        // the second write would silently undo the first (spec 110 D4).
        let _checkout = self.lock_checkout(root_path.as_ref())?;
        let PreparedApply {
            files: prepared,
            excluded_hunks,
        } = self.prepare_files(&root_path, patch, approved_paths, hunk_selection)?;

        let mut warnings = Vec::new();
        // Collect every flagged file before deciding, so a block names all of
        // them at once instead of making the user re-run apply per file.
        let mut blocked = Vec::new();
        for prepared_file in &prepared {
            let findings = self.added_secrets(prepared_file);
            if findings.is_empty() {
                continue;
            }
            warnings.push(format!(
                "{}: generated_secret:{}",
                prepared_file.file.path,
                findings.len()
            ));
            blocked.push(prepared_file.file.path.clone());
        }
        if !blocked.is_empty() && self.config.block_generated_secrets && !allow_generated_secrets {
            return Err(ClientError::PolicyBlocked(format!(
                "Generated content appears to contain a hardcoded secret ({}). \
                 Review the diff and apply again with the override to accept it.",
                blocked.join(", ")
            )));
        }

        let rollback_dir = self.config.data_dir.join("rollback").join(&patch.id);
        fs::create_dir_all(&rollback_dir)?;
        let mut applied_files = Vec::new();
        let mut applied = Vec::new();

        for PreparedFile {
            file,
            absolute_path,
            current_content,
            content_to_write,
        } in prepared
        {
            let rollback_path = rollback_dir.join(file.path.replace('/', "__"));
            let rollback_content = current_content.clone().unwrap_or_default();
            let snapshot = RollbackSnapshot {
                path: file.path.clone(),
                base_hash: file.base_hash.clone().unwrap_or_default(),
                existed: current_content.is_some(),
                captured_at_ms: now_millis(),
                content: rollback_content,
                applied_hash: if file.status == "deleted" {
                    String::new()
                } else {
                    sha256(content_to_write.as_bytes())
                },
            };
            let serialized = serde_json::to_string(&snapshot).map_err(|error| {
                ClientError::Io(format!("Failed to write rollback snapshot: {error}"))
            })?;
            fs::write(&rollback_path, serialized)?;

            if file.status == "deleted" {
                if current_content.is_none() {
                    return Err(ClientError::AccessDenied(
                        "Cannot delete a file that does not exist".to_string(),
                    ));
                }
                fs::remove_file(&absolute_path)?;
            } else {
                if let Some(parent) = absolute_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                let temp_path = temp_path_for(&absolute_path);
                fs::write(&temp_path, &content_to_write)?;
                fs::rename(&temp_path, &absolute_path)?;
            }

            self.audit_log.record(
                "file_modified",
                &[
                    ("actor", "system".to_string()),
                    ("taskId", patch.task_id.clone().unwrap_or_default()),
                    ("patchId", patch.id.clone()),
                    ("approvedBy", approved_by.to_string()),
                    ("resourcePath", file.path.clone()),
                    ("status", file.status.clone()),
                    ("baseHash", file.base_hash.clone().unwrap_or_default()),
                    (
                        "newHash",
                        if file.status == "deleted" {
                            String::new()
                        } else {
                            file_hash(&absolute_path)?
                        },
                    ),
                    ("rollbackPath", rollback_path.to_string_lossy().to_string()),
                ],
            )?;
            applied_files.push(file.path.clone());
            // Taken from the snapshot rather than recomputed: it is the hash of
            // the bytes this loop wrote, and a second read could observe a file
            // something else has since touched.
            applied.push(crate::plan::PatchedFile {
                path: file.path.clone(),
                applied_hash: snapshot.applied_hash.clone(),
            });
        }

        self.audit_log.record(
            "patch_applied",
            &[
                ("actor", "system".to_string()),
                ("taskId", patch.task_id.clone().unwrap_or_default()),
                ("patchId", patch.id.clone()),
                ("approvedBy", approved_by.to_string()),
                ("status", "applied".to_string()),
                ("files", applied_files.join(",")),
                ("warningCount", warnings.len().to_string()),
            ],
        )?;

        for (path, hunk_ids) in &excluded_hunks {
            self.audit_log.record(
                "patch_hunks_rejected",
                &[
                    ("actor", "user".to_string()),
                    ("taskId", patch.task_id.clone().unwrap_or_default()),
                    ("patchId", patch.id.clone()),
                    ("approvedBy", approved_by.to_string()),
                    ("resourcePath", path.clone()),
                    ("hunks", hunk_ids.join(",")),
                ],
            )?;
        }

        Ok(PatchApplyResult {
            patch_id: patch.id.clone(),
            applied_files,
            applied,
            warnings,
            // The engine never runs hooks (spec 32 Task 6); the orchestrator
            // that owns a dispatcher fills this in.
            hook_warnings: Vec::new(),
        })
    }

    /// The cross-process lock every patch write in the checkout at `root`
    /// holds, kept in the data directory rather than the user's repository.
    /// It orders Damaian's own writers only; the hash check still catches an
    /// edit made from outside.
    fn lock_checkout(&self, root: &Path) -> Result<crate::shared_file::CrossProcessLock> {
        let repository_id = crate::hash::repository_id_for_root(root);
        crate::shared_file::CrossProcessLock::acquire(
            &self
                .config
                .data_dir
                .join("locks")
                .join(format!("patch-{repository_id}.lock")),
        )
    }

    /// Restores the workspace to its pre-apply state using the redacted
    /// snapshot captured in `apply_patch`. Refuses per-file if the target has
    /// changed since the patch was applied (mirroring the conflict check in
    /// `apply_patch`), so an unrelated later edit is never clobbered.
    pub fn rollback_patch(
        &self,
        root_path: impl AsRef<Path>,
        patch: &ProposedPatch,
        selected_paths: Option<&[String]>,
        approved_by: &str,
    ) -> Result<PatchRollbackResult> {
        let rollback_dir = self.config.data_dir.join("rollback").join(&patch.id);
        if !rollback_dir.exists() {
            return Err(ClientError::InvalidInput(format!(
                "No rollback snapshot found for patch {}",
                patch.id
            )));
        }
        if let Some(paths) = selected_paths {
            let patch_paths = patch
                .files
                .iter()
                .map(|file| file.path.as_str())
                .collect::<Vec<_>>();
            if let Some(path) = paths
                .iter()
                .find(|path| !patch_paths.contains(&path.as_str()))
            {
                return Err(ClientError::InvalidInput(format!(
                    "Selected patch file was not found: {path}"
                )));
            }
        }

        self.audit_log.record(
            "patch_rollback_started",
            &[
                ("actor", "user".to_string()),
                ("taskId", patch.task_id.clone().unwrap_or_default()),
                ("patchId", patch.id.clone()),
                ("approvedBy", approved_by.to_string()),
            ],
        )?;

        let mut restored_files = Vec::new();
        let mut deleted_files = Vec::new();
        let mut warnings = Vec::new();

        // The same lock as `apply_patch`: the conflict check below must still
        // hold when the snapshot is written back.
        let _checkout = self.lock_checkout(root_path.as_ref())?;
        let files_to_roll_back = patch
            .files
            .iter()
            .filter(|file| selected_paths.is_none_or(|paths| paths.contains(&file.path)));

        for file in files_to_roll_back {
            let rollback_path = rollback_dir.join(file.path.replace('/', "__"));
            if !rollback_path.exists() {
                warnings.push(format!(
                    "{}: no rollback snapshot available, skipped",
                    file.path
                ));
                continue;
            }
            let raw_snapshot = fs::read_to_string(&rollback_path)?;
            let snapshot: RollbackSnapshot =
                serde_json::from_str(&raw_snapshot).map_err(|error| {
                    ClientError::Io(format!(
                        "Corrupt rollback snapshot for {}: {error}",
                        file.path
                    ))
                })?;

            let target = self.path_policy.resolve_for_write(&root_path, &file.path)?;
            self.path_policy
                .assert_not_restricted(&target.relative_path, false)?;
            let current_content = read_existing(&target.absolute_path)?;

            let conflict = if file.status == "deleted" {
                // apply_patch removed this file; its reappearance means something
                // else recreated it after the patch was applied.
                current_content.is_some()
            } else {
                // Compare against what was actually written (`applied_hash`), not
                // `file.new_hash`, since a partial hunk accept writes content that
                // differs from the patch's full proposed `new_content`.
                current_content.as_ref().map(sha256).as_deref()
                    != Some(snapshot.applied_hash.as_str())
            };
            if conflict {
                return Err(ClientError::PatchConflict(format!(
                    "Target file changed since the patch was applied, refusing rollback: {}",
                    file.path
                )));
            }

            if snapshot.existed {
                if let Some(parent) = target.absolute_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                let temp_path = temp_path_for(&target.absolute_path);
                fs::write(&temp_path, &snapshot.content)?;
                fs::rename(&temp_path, &target.absolute_path)?;
                restored_files.push(file.path.clone());
            } else if target.absolute_path.exists() {
                fs::remove_file(&target.absolute_path)?;
                deleted_files.push(file.path.clone());
            } else {
                deleted_files.push(file.path.clone());
            }

            self.audit_log.record(
                "file_restored",
                &[
                    ("actor", "user".to_string()),
                    ("taskId", patch.task_id.clone().unwrap_or_default()),
                    ("patchId", patch.id.clone()),
                    ("approvedBy", approved_by.to_string()),
                    ("resourcePath", file.path.clone()),
                    (
                        "status",
                        if snapshot.existed {
                            "restored"
                        } else {
                            "deleted"
                        }
                        .to_string(),
                    ),
                ],
            )?;
        }

        self.audit_log.record(
            "patch_rolled_back",
            &[
                ("actor", "user".to_string()),
                ("taskId", patch.task_id.clone().unwrap_or_default()),
                ("patchId", patch.id.clone()),
                ("approvedBy", approved_by.to_string()),
                ("restoredFiles", restored_files.join(",")),
                ("deletedFiles", deleted_files.join(",")),
                ("warningCount", warnings.len().to_string()),
            ],
        )?;

        Ok(PatchRollbackResult {
            patch_id: patch.id.clone(),
            restored_files,
            deleted_files,
            warnings,
        })
    }
}

/// Refuses new content that holds a redaction placeholder the file does not
/// already hold (spec 84).
///
/// The model reads files through the secret scanner, so where it saw a
/// `[REDACTED_…]` marker the file holds other text. Content that carries the
/// marker would write it over that text: the real code, or a real secret the
/// user meant to keep. A placeholder the file already contains, counted per
/// occurrence, is the file's own text and may stay.
fn refuse_copied_placeholders(path: &str, old_content: &str, new_content: &str) -> Result<()> {
    let mut existing = redaction_placeholders(old_content);
    for (line_index, line) in new_content.lines().enumerate() {
        for placeholder in redaction_placeholders(line) {
            if let Some(position) = existing.iter().position(|known| *known == placeholder) {
                existing.swap_remove(position);
                continue;
            }
            return Err(ClientError::InvalidInput(format!(
                "{path} line {} would contain {placeholder}, a redaction marker. Damaian \
                 hid text it took for a secret from what you read and showed you this marker \
                 instead, so writing it would replace the file's real text with the marker. \
                 Leave the lines that held it unchanged (edit only the other lines with \
                 edit_file), or write the line without the hidden text, for example by \
                 renaming the variable.",
                line_index + 1
            )));
        }
    }
    Ok(())
}

/// The fewest lines with text a file has for its replacement by one word to be
/// taken for a mistake.
const REAL_FILE_LINES: usize = 10;

/// Refuses content that only stands in for a file, such as `PLACEHOLDER` or
/// `// rest unchanged`, where the file itself has real text.
///
/// A model that must send whole files sometimes sends such a word instead, and
/// applying it deletes the file's text. A one-line file that is code, such as
/// `module.exports = require('./new')`, has more than one word and no comment
/// sign, so it passes.
fn refuse_stand_in_content(path: &str, old_content: &str, new_content: &str) -> Result<()> {
    let mut lines = new_content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let (Some(line), None) = (lines.next(), lines.next()) else {
        return Ok(());
    };
    let is_comment = ["//", "#", "/*", "<!--", "...", "…"]
        .iter()
        .any(|sign| line.starts_with(sign));
    let old_lines = old_content
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count();
    if old_lines < REAL_FILE_LINES || !(is_comment || line.split_whitespace().count() == 1) {
        return Ok(());
    }
    Err(ClientError::InvalidInput(format!(
        "{path} has {old_lines} lines of text, and the proposed content is one line that only \
         stands in for them, so applying it would delete the file's text. Change the lines you \
         mean with edit_file, or send the whole file."
    )))
}

/// The file as it was when the patch was made, rebuilt by undoing the patch's
/// hunks on its `new_content`, or `None` unless it hashes to `base_hash`.
///
/// A stored patch keeps no base content. Its hunks hold the old side of every
/// changed region, but their text may be redacted, and a line's ending is not
/// stored, so the result is only trusted when its hash proves it exact.
fn rebuild_base(file: &ProposedFilePatch, base_hash: &str) -> Option<String> {
    let new_lines = file.new_content.split_inclusive('\n').collect::<Vec<_>>();
    let mut base = String::new();
    let mut cursor = 0usize;
    for hunk in &file.hunks {
        let end = hunk.new_start.checked_add(hunk.new_lines)?;
        if hunk.new_start < cursor || end > new_lines.len() {
            return None;
        }
        new_lines[cursor..hunk.new_start]
            .iter()
            .for_each(|line| base.push_str(line));
        for line in hunk.lines.iter().filter(|line| line.tag != "insert") {
            base.push_str(&line.text);
            base.push('\n');
        }
        cursor = end;
    }
    new_lines[cursor..]
        .iter()
        .for_each(|line| base.push_str(line));
    if sha256(&base) == base_hash {
        return Some(base);
    }
    // The base's last line may have had no newline; a hunk line does not say.
    if base.ends_with('\n') {
        base.pop();
        if sha256(&base) == base_hash {
            return Some(base);
        }
    }
    None
}

fn read_existing(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(ClientError::from(error)),
    }
}

/// What one applied patch's rollback snapshot says a file held just before the
/// patch wrote it (spec 109 D2). Read-only: the failure-time baseline uses it
/// to rebuild the task-start tree and never writes it back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PreApplyContent {
    /// `None` when the patch created the file.
    pub content: Option<String>,
    /// The base hash the patch was reviewed against, which the snapshot's
    /// content must match.
    pub base_hash: String,
    pub captured_at_ms: u128,
}

impl PreApplyContent {
    /// Whether the snapshot's bytes are the ones the patch was reviewed
    /// against. A file the patch created has no bytes and no base hash.
    pub(crate) fn verified(&self) -> bool {
        match &self.content {
            Some(content) => !self.base_hash.is_empty() && sha256(content) == self.base_hash,
            None => self.base_hash.is_empty(),
        }
    }
}

/// The rollback snapshot `apply_patch` wrote for `path` of `patch_id`, or
/// `None` when there is none.
pub(crate) fn read_pre_apply_content(
    data_dir: &Path,
    patch_id: &str,
    path: &str,
) -> Result<Option<PreApplyContent>> {
    let snapshot_path = data_dir
        .join("rollback")
        .join(patch_id)
        .join(path.replace('/', "__"));
    let raw = match fs::read_to_string(&snapshot_path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let Ok(snapshot) = serde_json::from_str::<RollbackSnapshot>(&raw) else {
        return Ok(None);
    };
    // The file name flattens `/` to `__`, so two paths can share one file; the
    // snapshot names its own path, and a different one is not this file's.
    if snapshot.path != path {
        return Ok(None);
    }
    Ok(Some(PreApplyContent {
        content: snapshot.existed.then_some(snapshot.content),
        base_hash: snapshot.base_hash,
        captured_at_ms: snapshot.captured_at_ms,
    }))
}

fn temp_path_for(path: &Path) -> PathBuf {
    let mut temp_path = path.to_path_buf();
    let extension = format!(
        "damaian-{}-{}.tmp",
        std::process::id(),
        crate::hash::now_millis()
    );
    temp_path.set_extension(extension);
    temp_path
}
