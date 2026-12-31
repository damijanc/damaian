//! What one task changed, and the way back (spec 128 requirements 15 to 18).
//!
//! A task is a chain of turns: a check, a repair and **Continue** each run in a
//! task of their own. Every turn has a checkpoint, and here they are read as
//! one: a file's state before the task is in the first checkpoint that has it,
//! and what Damaian left is in the last.
//!
//! Between two of Damaian's changes a file belongs to the user. Where one
//! checkpoint does not begin with what the one before it left, somebody else
//! wrote the file, and going back past that would lose their work. Such a file
//! is never put back.

use crate::checkpoint::{
    CheckpointFile, CheckpointManifest, CheckpointOrigin, CheckpointStore, ObjectStore, write_back,
};
use crate::diff::{FileDiff, diff_file};
use crate::error::{ClientError, Result};
use crate::hash::{repository_id_for_root, sha256};
use crate::secret_scanner::SecretScanner;
use crate::session::{SessionStore, Task, TaskStatus};
use crate::visible_text::visible_line;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

/// A larger file is listed without its lines: comparing it takes too long for
/// something the user waits for.
const MAX_COMPARED_BYTES: usize = 2_000_000;

/// The most tasks of a session that are listed. Each has all its files read.
const MAX_LISTED_TASKS: usize = 20;

/// The most files that the note to the model names.
const MAX_NAMED_FILES: usize = 30;

/// Everything one task changed, against the state before it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskChanges {
    /// The task and what continued it, oldest first.
    pub task_ids: Vec<String>,
    /// By path. A file that is back at its start is not here.
    pub files: Vec<TaskFileChange>,
    /// Files that Damaian changed but keeps no copy of, by its rules for
    /// protected files. **Undo** leaves them as they are.
    pub not_kept: Vec<String>,
    /// False when it is not known what a command changed, so files may be
    /// missing here.
    pub commands_covered: bool,
    /// A checkpoint of the task was removed, so the state before the task is
    /// no longer known, and `files` may be incomplete.
    pub expired: bool,
    /// The user took changes of this task back, and none is left.
    pub undone: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskFileChange {
    pub path: String,
    pub status: TaskFileStatus,
    /// `None` for a file that is not text or too large to compare.
    pub lines: Option<ChangedLines>,
    /// An approved command changed it, alone or besides Damaian's own changes.
    pub by_command: bool,
    /// Somebody else changed it since, or between two changes of the task.
    /// **Undo** then refuses.
    pub changed_by_others: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskFileStatus {
    Added,
    Modified,
    Deleted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ChangedLines {
    pub added: usize,
    pub removed: usize,
}

/// One task of a session that changed files without a review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTaskChanges {
    #[serde(flatten)]
    pub changes: TaskChanges,
    /// The last turn did not end with the work done: it was stopped, failed,
    /// waits for the user or still runs.
    pub unfinished: bool,
    /// Nothing came after it in the session.
    pub latest: bool,
}

/// One file in the review of a task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskFileReview {
    pub change: TaskFileChange,
    /// Without credentials. `None` for a file that is not text or too large.
    pub diff: Option<FileDiff>,
}

/// What **Undo** did. With a conflict it did nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskUndo {
    pub restored_files: Vec<String>,
    pub deleted_files: Vec<String>,
    pub conflicted_files: Vec<String>,
}

/// The record of an **Undo** in the session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskChangesUndone {
    pub task_id: String,
    pub paths: Vec<String>,
}

/// The record that the user opened a task's review, with the hash of each file
/// as it was shown, or an empty one for a deleted file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskChangesReviewed {
    pub task_id: String,
    pub hashes: BTreeMap<String, String>,
}

/// One path over the whole task.
struct PathHistory {
    /// The state before the task, with the copy to go back to.
    before: CheckpointFile,
    /// What Damaian last left there: the hash, or `None` for no file.
    left: Option<String>,
    /// `left` was recorded. After a crash it is not, and nothing is known.
    left_known: bool,
    by_command: bool,
    changed_by_others: bool,
}

impl PathHistory {
    fn new(file: &CheckpointFile) -> Self {
        Self {
            before: file.clone(),
            left: file.left_state().map(str::to_string),
            left_known: file.expected_existed.is_some(),
            by_command: file.origin == CheckpointOrigin::Command || file.changed_by_command,
            changed_by_others: file.changed_by_others,
        }
    }

    fn then(&mut self, file: &CheckpointFile) {
        let next = Self::new(file);
        // Nothing of Damaian's is left at this point, so the task begins anew
        // for this path. An undo ends here too.
        if self.left.as_deref() == self.before.captured_state() && !self.changed_by_others {
            *self = next;
            return;
        }
        let begins_with = file.captured_state();
        let is_known =
            begins_with == self.left.as_deref() || begins_with == self.before.captured_state();
        self.changed_by_others |= next.changed_by_others || !is_known;
        self.by_command |= next.by_command;
        self.left = next.left;
        self.left_known = next.left_known;
    }

    /// The task left the file as it was before, or it was undone. Whatever is
    /// there now came later and is not the task's.
    fn left_as_before(&self) -> bool {
        self.left_known
            && !self.changed_by_others
            && self.left.as_deref() == self.before.captured_state()
    }
}

/// The checkpoints of one task, read as one.
struct TaskCheckpoints {
    task_ids: Vec<String>,
    /// Oldest first.
    manifests: Vec<CheckpointManifest>,
    paths: BTreeMap<String, PathHistory>,
    expired: bool,
    undone: bool,
}

/// What the session's log and checkpoints say about all of its tasks.
struct SessionHistory {
    manifests: Vec<CheckpointManifest>,
    tasks: Vec<Task>,
    changed_files: HashSet<String>,
    undone: Vec<TaskChangesUndone>,
}

impl SessionHistory {
    /// The checkpoints of the task that these turns are.
    fn task(&self, chain: &HashSet<String>) -> TaskCheckpoints {
        let mut manifests: Vec<CheckpointManifest> = self
            .manifests
            .iter()
            .filter(|manifest| {
                manifest
                    .task_id
                    .as_ref()
                    .is_some_and(|task| chain.contains(task))
            })
            .cloned()
            .collect();
        let task_ids: Vec<String> = self
            .tasks
            .iter()
            .map(|task| task.id.clone())
            .filter(|task| chain.contains(task))
            .collect();
        // Two checkpoints of one millisecond are in the order of their tasks.
        manifests.sort_by_key(|manifest| {
            let position = task_ids
                .iter()
                .position(|task| manifest.task_id.as_ref() == Some(task));
            (manifest.created_at_ms, position)
        });

        let mut paths: BTreeMap<String, PathHistory> = BTreeMap::new();
        for file in manifests.iter().flat_map(|manifest| &manifest.files) {
            match paths.get_mut(&file.path) {
                Some(history) => history.then(file),
                None => {
                    paths.insert(file.path.clone(), PathHistory::new(file));
                }
            }
        }
        let kept: HashSet<&str> = manifests
            .iter()
            .filter_map(|manifest| manifest.task_id.as_deref())
            .collect();
        let expired = self
            .changed_files
            .iter()
            .any(|task| chain.contains(task) && !kept.contains(task.as_str()));
        TaskCheckpoints {
            expired,
            undone: self
                .undone
                .iter()
                .any(|event| chain.contains(&event.task_id)),
            task_ids,
            manifests,
            paths,
        }
    }
}

impl CheckpointStore {
    /// What the task changed, up to now. `task_id` is any task of the chain.
    pub fn task_changes(
        &self,
        repository_root: impl AsRef<Path>,
        session_id: &str,
        task_id: &str,
    ) -> Result<TaskChanges> {
        let root = self.path_policy.canonical_root(&repository_root)?;
        let task = self.task_checkpoints(&root, session_id, task_id)?;
        self.changes_of(&root, task)
    }

    /// The tasks of the session that changed files without a review, the
    /// newest first. A session with the setting on has none.
    pub fn session_task_changes(
        &self,
        repository_root: impl AsRef<Path>,
        session_id: &str,
    ) -> Result<Vec<SessionTaskChanges>> {
        let root = self.path_policy.canonical_root(&repository_root)?;
        let sessions = SessionStore::new(&self.config.data_dir);
        let automatic = sessions.tasks_with_automatic_changes(session_id)?;
        if automatic.is_empty() {
            return Ok(Vec::new());
        }
        let history = self.session_history(&root, session_id)?;
        sessions
            .whole_tasks(session_id)?
            .iter()
            .enumerate()
            .filter(|(_, chain)| !chain.is_disjoint(&automatic))
            .take(MAX_LISTED_TASKS)
            .map(|(age, chain)| {
                let last = history.tasks.iter().rfind(|task| chain.contains(&task.id));
                Ok(SessionTaskChanges {
                    changes: self.changes_of(&root, history.task(chain))?,
                    unfinished: last.is_none_or(|task| task.status != TaskStatus::Complete),
                    latest: age == 0,
                })
            })
            .collect()
    }

    /// Every file of the task against its state before it, to read.
    pub fn review_task_changes(
        &self,
        repository_root: impl AsRef<Path>,
        session_id: &str,
        task_id: &str,
        scanner: &SecretScanner,
    ) -> Result<(TaskChanges, Vec<TaskFileReview>)> {
        let mut changes = self.task_changes(&repository_root, session_id, task_id)?;
        let files = std::mem::take(&mut changes.files)
            .into_iter()
            .map(|change| {
                Ok(TaskFileReview {
                    diff: self.task_file_diff(
                        &repository_root,
                        session_id,
                        task_id,
                        &change.path,
                        scanner,
                    )?,
                    change,
                })
            })
            .collect::<Result<_>>()?;
        Ok((changes, files))
    }

    /// Records that the user has seen the task's changes as they are now.
    pub fn mark_task_changes_reviewed(
        &self,
        repository_root: impl AsRef<Path>,
        session_id: &str,
        task_id: &str,
    ) -> Result<()> {
        let root = self.path_policy.canonical_root(&repository_root)?;
        let task = self.task_checkpoints(&root, session_id, task_id)?;
        let mut hashes = BTreeMap::new();
        for path in task.paths.keys() {
            let state = self.current_bytes(&root, path)?.as_deref().map(sha256);
            hashes.insert(path.clone(), state.unwrap_or_default());
        }
        SessionStore::new(&self.config.data_dir).append_task_changes_reviewed(
            session_id,
            &TaskChangesReviewed {
                task_id: task_id.to_string(),
                hashes,
            },
        )
    }

    fn changes_of(&self, root: &Path, task: TaskCheckpoints) -> Result<TaskChanges> {
        let store = ObjectStore::open(&self.config.data_dir, &repository_id_for_root(root))?;
        let mut files = Vec::new();
        for (path, history) in &task.paths {
            if history.left_as_before() {
                continue;
            }
            let current = self.current_bytes(root, path)?;
            let state = current.as_deref().map(sha256);
            if state.as_deref() == history.before.captured_state() {
                continue;
            }
            let before = stored_bytes(&store, &history.before)?;
            files.push(TaskFileChange {
                path: path.clone(),
                status: match (&before, &current) {
                    (None, _) => TaskFileStatus::Added,
                    (Some(_), None) => TaskFileStatus::Deleted,
                    (Some(_), Some(_)) => TaskFileStatus::Modified,
                },
                lines: compared(before.as_deref(), current.as_deref(), path, str::to_string)
                    .map(|diff| changed_lines(&diff)),
                by_command: history.by_command,
                changed_by_others: history.changed_by_others || !is_as_left(history, &state),
            });
        }
        let not_kept: BTreeSet<String> = task
            .manifests
            .iter()
            .flat_map(|manifest| &manifest.excluded)
            .map(|excluded| excluded.path.clone())
            .collect();
        Ok(TaskChanges {
            undone: task.undone && files.is_empty(),
            files,
            not_kept: not_kept.into_iter().collect(),
            commands_covered: task
                .manifests
                .iter()
                .all(|manifest| manifest.command_effects_covered),
            expired: task.expired,
            task_ids: task.task_ids,
        })
    }

    /// One file of the task against its state before it, to read. Credentials
    /// are taken out. `None` for a file that is not text or too large.
    pub fn task_file_diff(
        &self,
        repository_root: impl AsRef<Path>,
        session_id: &str,
        task_id: &str,
        path: &str,
        scanner: &SecretScanner,
    ) -> Result<Option<FileDiff>> {
        let root = self.path_policy.canonical_root(&repository_root)?;
        let task = self.task_checkpoints(&root, session_id, task_id)?;
        let history = task.paths.get(path).ok_or_else(|| not_of_task(path))?;
        let store = ObjectStore::open(&self.config.data_dir, &repository_id_for_root(&root))?;
        let before = stored_bytes(&store, &history.before)?;
        let current = self.current_bytes(&root, path)?;
        Ok(compared(
            before.as_deref(),
            current.as_deref(),
            path,
            |text| scanner.redact(text).text,
        ))
    }

    /// Puts every file of the task, or only one, back to its bytes before the
    /// task. The conversation stays.
    ///
    /// Everything is decided and read before the first write. When somebody
    /// else changed one of the files, their names are returned and nothing is
    /// changed.
    pub fn undo_task_changes(
        &self,
        repository_root: impl AsRef<Path>,
        session_id: &str,
        task_id: &str,
        only_path: Option<&str>,
        approved_by: &str,
    ) -> Result<TaskUndo> {
        let root = self.path_policy.canonical_root(&repository_root)?;
        let task = self.task_checkpoints(&root, session_id, task_id)?;
        if task.expired {
            return Err(ClientError::InvalidInput(
                "This task can no longer be undone: Damaian has removed its copy of the files \
                 from before the task."
                    .to_string(),
            ));
        }
        if let Some(path) = only_path
            && !task.paths.contains_key(path)
        {
            return Err(not_of_task(path));
        }

        let store = ObjectStore::open(&self.config.data_dir, &repository_id_for_root(&root))?;
        let mut undo = TaskUndo::default();
        let mut planned = Vec::new();
        for (path, history) in &task.paths {
            if only_path.is_some_and(|only| only != path) || history.left_as_before() {
                continue;
            }
            let state = self.current_bytes(&root, path)?.as_deref().map(sha256);
            if state.as_deref() == history.before.captured_state() {
                continue;
            }
            if history.changed_by_others || !is_as_left(history, &state) {
                undo.conflicted_files.push(path.clone());
                continue;
            }
            // Refused as a whole, because a task that is half undone fits
            // neither state.
            let resolved = self.path_policy.resolve_for_write(&root, path)?;
            if self
                .path_policy
                .is_restricted(&resolved.relative_path, false)
            {
                return Err(ClientError::AccessDenied(format!(
                    "Nothing was undone: {} is protected now, so Damaian does not write it.",
                    visible_line(path)
                )));
            }
            let bytes = stored_bytes(&store, &history.before)?;
            planned.push((path, history, resolved.absolute_path, state, bytes));
        }
        if !undo.conflicted_files.is_empty() {
            self.record_undo(session_id, task_id, approved_by, &undo)?;
            return Ok(undo);
        }

        let mut failed = None;
        for (path, history, absolute_path, state, bytes) in planned {
            match put_back(
                &absolute_path,
                &state,
                bytes.as_deref(),
                history.before.mode,
            ) {
                Ok(()) if bytes.is_some() => undo.restored_files.push(path.clone()),
                Ok(()) => undo.deleted_files.push(path.clone()),
                Err(error) => {
                    failed = Some(format!("{}: {error}", visible_line(path)));
                    break;
                }
            }
        }
        // Also after a failure, so that a second try finds what is done.
        let done = [&undo.restored_files[..], &undo.deleted_files[..]].concat();
        if !done.is_empty() {
            for manifest in &task.manifests {
                self.mark_undone(manifest, &done)?;
            }
            SessionStore::new(&self.config.data_dir).append_task_changes_undone(
                session_id,
                &TaskChangesUndone {
                    task_id: task_id.to_string(),
                    paths: done.clone(),
                },
            )?;
        }
        self.record_undo(session_id, task_id, approved_by, &undo)?;
        match failed {
            Some(reason) => Err(ClientError::Io(format!(
                "Undo stopped after {} of the files. {reason}",
                done.len()
            ))),
            None => Ok(undo),
        }
    }

    fn task_checkpoints(
        &self,
        root: &Path,
        session_id: &str,
        task_id: &str,
    ) -> Result<TaskCheckpoints> {
        let sessions = SessionStore::new(&self.config.data_dir);
        let chain = sessions.task_with_continuations(session_id, task_id)?;
        Ok(self.session_history(root, session_id)?.task(&chain))
    }

    fn session_history(&self, root: &Path, session_id: &str) -> Result<SessionHistory> {
        let sessions = SessionStore::new(&self.config.data_dir);
        let mut manifests = self.list_checkpoints(&repository_id_for_root(root))?;
        manifests.retain(|manifest| manifest.session_id == session_id);
        Ok(SessionHistory {
            manifests,
            tasks: sessions.read_tasks(session_id)?,
            changed_files: sessions.tasks_that_changed_files(session_id)?,
            undone: sessions.read_task_changes_undone(session_id)?,
        })
    }

    fn current_bytes(&self, root: &Path, path: &str) -> Result<Option<Vec<u8>>> {
        let absolute_path = self
            .path_policy
            .resolve_for_write(root, path)?
            .absolute_path;
        read_if_there(&absolute_path)
    }

    /// After an undo the checkpoint says that it left the files as it found
    /// them, so that a later change of the task starts from there.
    fn mark_undone(&self, manifest: &CheckpointManifest, paths: &[String]) -> Result<()> {
        let mut updated = manifest.clone();
        for file in &mut updated.files {
            if paths.contains(&file.path) {
                file.expected_hash = file.hash.clone();
                file.expected_existed = Some(file.existed);
                file.changed_by_others = false;
            }
        }
        if updated.files == manifest.files {
            return Ok(());
        }
        self.write_manifest(&updated)
    }

    fn record_undo(
        &self,
        session_id: &str,
        task_id: &str,
        approved_by: &str,
        undo: &TaskUndo,
    ) -> Result<()> {
        self.audit_log.record(
            if undo.conflicted_files.is_empty() {
                "task_changes_undone"
            } else {
                "task_undo_conflicted"
            },
            &[
                ("actor", "user".to_string()),
                ("approvedBy", approved_by.to_string()),
                ("sessionId", session_id.to_string()),
                ("taskId", task_id.to_string()),
                ("restoredFiles", undo.restored_files.join(",")),
                ("deletedFiles", undo.deleted_files.join(",")),
                ("conflictedFiles", undo.conflicted_files.join(",")),
            ],
        )?;
        Ok(())
    }
}

/// What the model reads with the next message after an undo.
pub(crate) fn undone_note(events: &[TaskChangesUndone]) -> Option<String> {
    let paths: BTreeSet<&str> = events
        .iter()
        .flat_map(|event| &event.paths)
        .map(String::as_str)
        .collect();
    if paths.is_empty() {
        return None;
    }
    let mut note = String::from(
        "The user took back changes that you made before. These files are again as they were \
         before that task, so read them before you rely on what you remember. Do not make the \
         same changes again unless the user asks for them.\n",
    );
    for path in paths.iter().take(MAX_NAMED_FILES) {
        note.push_str(&format!("- {}\n", visible_line(path)));
    }
    if paths.len() > MAX_NAMED_FILES {
        note.push_str(&format!("- and {} more\n", paths.len() - MAX_NAMED_FILES));
    }
    Some(note)
}

fn not_of_task(path: &str) -> ClientError {
    ClientError::InvalidInput(format!("This task did not change {}.", visible_line(path)))
}

fn is_as_left(history: &PathHistory, state: &Option<String>) -> bool {
    // A file that is gone holds no work to lose, as for a restore.
    state.is_none() || *state == history.left
}

fn read_if_there(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn stored_bytes(store: &ObjectStore, file: &CheckpointFile) -> Result<Option<Vec<u8>>> {
    if !file.existed {
        return Ok(None);
    }
    let oid = file.oid.as_deref().ok_or_else(|| {
        ClientError::Io(format!("There is no copy of {}", visible_line(&file.path)))
    })?;
    store.read_blob(oid).map(Some)
}

/// Writes `bytes`, or removes the file for `None`, if the file still is what
/// was decided about.
fn put_back(path: &PathBuf, state: &Option<String>, bytes: Option<&[u8]>, mode: u32) -> Result<()> {
    if read_if_there(path)?.as_deref().map(sha256) != *state {
        return Err(ClientError::PatchConflict(
            "the file changed just now".to_string(),
        ));
    }
    match bytes {
        Some(bytes) => write_back(path, bytes, mode),
        None => Ok(std::fs::remove_file(path)?),
    }
}

fn compared(
    before: Option<&[u8]>,
    after: Option<&[u8]>,
    path: &str,
    shown: impl Fn(&str) -> String,
) -> Option<FileDiff> {
    let text = |bytes: Option<&[u8]>| {
        let bytes = bytes.unwrap_or_default();
        (bytes.len() <= MAX_COMPARED_BYTES && !bytes.contains(&0))
            .then(|| std::str::from_utf8(bytes).ok().map(&shown))
            .flatten()
    };
    Some(diff_file(&text(before)?, &text(after)?, path))
}

fn changed_lines(diff: &FileDiff) -> ChangedLines {
    let count = |tag: &str| {
        diff.hunks
            .iter()
            .flat_map(|hunk| &hunk.lines)
            .filter(|line| line.tag == tag)
            .count()
    };
    ChangedLines {
        added: count("insert"),
        removed: count("delete"),
    }
}
