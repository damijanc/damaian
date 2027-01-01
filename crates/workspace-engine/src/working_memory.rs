//! What the user decided, corrected or explained, kept for later sessions
//! (`docs/specs/125_working_memory/proposal.md`): the record and its store.
//!
//! Three rules live here:
//!
//! * A working memory is not a [`crate::memory::MemoryEntry`]. An entry still
//!   needs the user's confirmation, and nothing turns one into the other.
//! * A memory authorises nothing. Text that grants a permission or skips a
//!   question is refused, while ordinary rules such as "never push" are kept.
//! * A memory is the user's to read, edit and delete. One that cannot be read
//!   is reported and left as it is, and no link is followed out of the folder.

use crate::audit::AuditLog;
use crate::error::ClientError;
use crate::hash::{create_id, now_millis, sha256_hex};
use crate::memory::is_valid_project_key;
use crate::secret_scanner::SecretScanner;
pub use crate::versioned_record::UndoOutcome;
use crate::versioned_record::{
    Document, FILE_SCHEMA, FolderError, KEPT_VERSIONS, Loaded, VersionedFile, VersionedFolder,
    VersionedRecord, escape_lines, held_file, one_line, parse_document, render_document,
    tidy_lines, unescape_line,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const WORKING_MEMORY_TITLE_MAX_CHARS: usize = 120;
pub const WORKING_MEMORY_TEXT_MAX_CHARS: usize = 4000;
pub const WORKING_MEMORY_REASON_MAX_CHARS: usize = 500;
pub const WORKING_MEMORY_HOW_TO_APPLY_MAX_CHARS: usize = 500;
/// How many memories one scope, a project or all projects, may hold.
pub const WORKING_MEMORIES_PER_SCOPE: usize = 200;
/// How many previous versions of a memory are kept for Undo.
pub const WORKING_MEMORY_KEPT_VERSIONS: usize = KEPT_VERSIONS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkingMemoryKind {
    HowToWork,
    HowToDo,
    Decision,
    WhereToFind,
}

impl WorkingMemoryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HowToWork => "how_to_work",
            Self::HowToDo => "how_to_do",
            Self::Decision => "decision",
            Self::WhereToFind => "where_to_find",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkingMemoryScope {
    Project(String),
    AllProjects,
}

impl WorkingMemoryScope {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Project(_) => "project",
            Self::AllProjects => "all_projects",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkingMemory {
    pub id: String,
    /// Names one content of the memory. It is never given to another content:
    /// after an Undo the old number returns, and the next change takes a new one.
    pub version: u32,
    pub title: String,
    pub text: String,
    pub reason: Option<String>,
    pub how_to_apply: Option<String>,
    pub kind: WorkingMemoryKind,
    pub scope: WorkingMemoryScope,
    pub created_at_ms: u128,
    pub updated_at_ms: u128,
    /// The body no longer matches the hash Damaian wrote into the head.
    pub edited_by_user: bool,
}

/// What a caller gives to save. The store adds the id and the dates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewWorkingMemory {
    pub title: String,
    pub text: String,
    pub reason: Option<String>,
    pub how_to_apply: Option<String>,
    pub kind: WorkingMemoryKind,
    pub scope: WorkingMemoryScope,
}

/// The texts of a memory, as a person edits them in Settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkingMemoryTexts {
    pub title: String,
    pub text: String,
    pub reason: Option<String>,
    pub how_to_apply: Option<String>,
}

/// What a memory was when somebody saw it. The version alone does not tell,
/// since an edit by hand keeps it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeenWorkingMemory {
    pub version: u32,
    pub texts_hash: String,
}

impl WorkingMemory {
    pub fn seen(&self) -> SeenWorkingMemory {
        SeenWorkingMemory {
            version: self.version,
            texts_hash: self.body_hash(),
        }
    }
}

/// One field that is over its limit, for a refusal that names all of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkingMemoryFieldLimit {
    pub field: String,
    pub limit: usize,
}

/// Why a memory was not saved. It never carries the refused text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkingMemoryRefusal {
    Empty {
        field: String,
    },
    TooLong {
        fields: Vec<WorkingMemoryFieldLimit>,
    },
    Secret,
    Permission {
        field: String,
    },
    Full {
        scope: WorkingMemoryScope,
    },
}

impl WorkingMemoryRefusal {
    /// The reason in the audit log.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Empty { .. } => "empty",
            Self::TooLong { .. } => "too_long",
            Self::Secret => "secret",
            Self::Permission { .. } => "permission",
            Self::Full { .. } => "full",
        }
    }
}

impl std::fmt::Display for WorkingMemoryRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty { field } => write!(formatter, "The {field} is empty."),
            Self::TooLong { fields } => {
                let sentences: Vec<String> = fields
                    .iter()
                    .map(|field| {
                        format!("The {} is over the limit of {}.", field.field, field.limit)
                    })
                    .collect();
                formatter.write_str(&sentences.join(" "))
            }
            Self::Secret => formatter.write_str("A text holds a credential."),
            Self::Permission { field } => write!(
                formatter,
                "The {field} gives Damaian a permission or skips a question."
            ),
            Self::Full { scope } => write!(
                formatter,
                "The {} scope has {WORKING_MEMORIES_PER_SCOPE} memories, which is the limit.",
                match scope {
                    WorkingMemoryScope::Project(_) => "project",
                    WorkingMemoryScope::AllProjects => "all-projects",
                }
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkingMemoryError {
    Refused(WorkingMemoryRefusal),
    NotFound,
    /// The memory is at another version than the caller expected.
    Conflict {
        current: u32,
    },
    /// The user edited the memory, so only [`WorkingMemoryStore::correct`] and
    /// [`WorkingMemoryStore::resolve_held`] replace it.
    EditedByUser,
    /// A version is held only beside a memory the user edited.
    NotEditedByUser,
    NothingHeld,
    /// The versions before this one are not kept any more.
    NothingToUndo,
    Unreadable {
        file: String,
        reason: String,
    },
    /// The project key is not a shape Damaian writes.
    InvalidScope,
    Io(String),
}

pub type WorkingMemoryResult<T> = std::result::Result<T, WorkingMemoryError>;

impl std::fmt::Display for WorkingMemoryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(refusal) => refusal.fmt(formatter),
            Self::NotFound => formatter.write_str("There is no such memory."),
            Self::Conflict { current } => {
                write!(
                    formatter,
                    "It has changed since. It is at version {current}."
                )
            }
            Self::EditedByUser => formatter.write_str("The user edited it."),
            Self::NotEditedByUser => formatter.write_str("The user has not edited it."),
            Self::NothingHeld => formatter.write_str("There is no newer version beside it."),
            Self::NothingToUndo => formatter.write_str("No earlier version is kept."),
            Self::Unreadable { file, reason } => write!(formatter, "{file}: {reason}"),
            Self::InvalidScope => formatter.write_str("The project key is not one Damaian writes."),
            Self::Io(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for WorkingMemoryError {}

impl From<std::io::Error> for WorkingMemoryError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

impl From<ClientError> for WorkingMemoryError {
    fn from(error: ClientError) -> Self {
        Self::Io(error.to_string())
    }
}

impl From<FolderError> for WorkingMemoryError {
    fn from(error: FolderError) -> Self {
        match error {
            FolderError::Link(message) | FolderError::Io(message) => Self::Io(message),
            FolderError::Unreadable { file, reason } => Self::Unreadable { file, reason },
            FolderError::NotFound => Self::NotFound,
            FolderError::NothingToUndo => Self::NothingToUndo,
        }
    }
}

// Few of these exist at a time, and nearly all are the large variant.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoredWorkingMemory {
    Readable {
        memory: WorkingMemory,
        held: Option<WorkingMemory>,
    },
    Unreadable {
        /// Relative to the working-memory folder.
        file: String,
        reason: String,
    },
}

/// The working memories of a project and of all projects, one text file each,
/// below `memory/working/`.
///
/// Every change holds one lock for the whole folder, because the limit counts
/// across files. Reading takes none: a file is replaced as a whole. Every text
/// that leaves the store is redacted.
#[derive(Debug, Clone)]
pub struct WorkingMemoryStore {
    folder: VersionedFolder<WorkingMemoryFile>,
    scanner: SecretScanner,
    audit: AuditLog,
}

impl WorkingMemoryStore {
    pub fn new(data_dir: impl AsRef<Path>, scanner: SecretScanner, audit: AuditLog) -> Self {
        let root = data_dir.as_ref().join("memory").join("working");
        Self {
            folder: VersionedFolder::new(root),
            scanner,
            audit,
        }
    }

    pub fn working_dir(&self) -> PathBuf {
        self.folder.root().to_path_buf()
    }

    /// The memories of one scope, by file name. A held version that cannot be
    /// read is an entry of its own, since its memory still can.
    pub fn list(
        &self,
        scope: &WorkingMemoryScope,
    ) -> WorkingMemoryResult<Vec<StoredWorkingMemory>> {
        let folder = scope_folder(scope)?;
        self.folder.refuse_linked_root()?;
        let mut memories = Vec::new();
        for name in self.folder.markdown_files_in(&folder)? {
            let id = name.trim_end_matches(".md");
            let file = format!("{folder}/{name}");
            if !is_working_memory_id(id) {
                memories.push(self.unreadable(&file, "its name is not one Damaian gives"));
                continue;
            }
            match self.folder.load_primary(&file, id) {
                Loaded::Missing => continue,
                Loaded::Broken(reason) => memories.push(self.unreadable(&file, &reason)),
                Loaded::File(memory) => memories.push(self.readable(*memory)),
            }
            if let Loaded::Broken(reason) = self.folder.load_unit(&held_file(id), id) {
                memories.push(self.unreadable(&held_file(id), &reason));
            }
        }
        Ok(memories)
    }

    /// The readable memories of one scope, without loading held versions or
    /// unreadable files, for reading in a turn's index.
    pub fn list_readable(
        &self,
        scope: &WorkingMemoryScope,
    ) -> WorkingMemoryResult<Vec<WorkingMemory>> {
        let folder = scope_folder(scope)?;
        self.folder.refuse_linked_root()?;
        let mut memories = Vec::new();
        for name in self.folder.markdown_files_in(&folder)? {
            let id = name.trim_end_matches(".md");
            if !is_working_memory_id(id) {
                continue;
            }
            let file = format!("{folder}/{name}");
            if let Loaded::File(memory) = self.folder.load_primary(&file, id) {
                memories.push(self.redacted(memory.memory));
            }
        }
        Ok(memories)
    }

    /// Whether a scope holds at least one readable memory. Stops at the first,
    /// for deciding whether a tool that needs a memory is offered.
    pub fn has_readable(&self, scope: &WorkingMemoryScope) -> WorkingMemoryResult<bool> {
        let folder = scope_folder(scope)?;
        self.folder.refuse_linked_root()?;
        for name in self.folder.markdown_files_in(&folder)? {
            let id = name.trim_end_matches(".md");
            if !is_working_memory_id(id) {
                continue;
            }
            let file = format!("{folder}/{name}");
            if matches!(self.folder.load_primary(&file, id), Loaded::File(_)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `None` when there is no such memory. The id is looked for in all
    /// projects and in the memories for all projects.
    pub fn get(&self, id: &str) -> WorkingMemoryResult<Option<StoredWorkingMemory>> {
        self.folder.refuse_linked_root()?;
        if !is_working_memory_id(id) {
            return Ok(None);
        }
        match self.current(id) {
            Ok(memory) => Ok(Some(self.readable(memory))),
            Err(WorkingMemoryError::NotFound) => Ok(None),
            Err(WorkingMemoryError::Unreadable { file, reason }) => {
                Ok(Some(StoredWorkingMemory::Unreadable { file, reason }))
            }
            Err(error) => Err(error),
        }
    }

    pub fn create(&self, new: NewWorkingMemory) -> WorkingMemoryResult<WorkingMemory> {
        let new = self.screen(None, new)?;
        let _lock = self.folder.lock()?;
        self.refuse_full_scope(&new.scope, None)?;
        let mut id = new_memory_id();
        while self.id_exists(&id)? {
            id = new_memory_id();
        }
        let now = now_millis();
        let memory = into_memory(new, id, 1, now, now);
        self.folder
            .write(&memory.record_file(), &memory.render_file(1))?;
        self.record("working_memory_created", &memory)?;
        Ok(self.redacted(memory))
    }

    /// Replaces a memory that Damaian wrote. One that the user has edited since
    /// is refused with [`WorkingMemoryError::EditedByUser`], under the same
    /// lock, so an edit made while a task runs is never overwritten.
    pub fn update(
        &self,
        id: &str,
        expected_version: u32,
        new: NewWorkingMemory,
    ) -> WorkingMemoryResult<WorkingMemory> {
        self.replace(id, expected_version, new, false)
    }

    /// Replaces a memory also when the user edited it. Only for a correction
    /// that the user asked for.
    pub fn correct(
        &self,
        id: &str,
        expected_version: u32,
        new: NewWorkingMemory,
    ) -> WorkingMemoryResult<WorkingMemory> {
        self.replace(id, expected_version, new, true)
    }

    fn replace(
        &self,
        id: &str,
        expected_version: u32,
        new: NewWorkingMemory,
        also_edited: bool,
    ) -> WorkingMemoryResult<WorkingMemory> {
        let _lock = self.folder.lock()?;
        let current = self.current(id)?;
        if current.memory.version != expected_version {
            return Err(WorkingMemoryError::Conflict {
                current: current.memory.version,
            });
        }
        if !also_edited && current.edited_by_user() {
            return Err(WorkingMemoryError::EditedByUser);
        }
        let new = self.screen(Some(id), new)?;
        let memory = self.write_next(&current, new)?;
        self.record("working_memory_updated", &memory)?;
        Ok(self.redacted(memory))
    }

    /// Replaces the texts with the user's. The hash of the body stays the one
    /// of Damaian's last version, which is what makes the memory count as the
    /// user's, and a version that waits beside it goes on waiting.
    pub fn edit(
        &self,
        id: &str,
        seen: &SeenWorkingMemory,
        texts: WorkingMemoryTexts,
    ) -> WorkingMemoryResult<WorkingMemory> {
        let _lock = self.folder.lock()?;
        let current = self.current(id)?;
        self.expect_seen(&current, seen)?;
        let mut new = from_memory(&current.memory);
        new.title = texts.title;
        new.text = texts.text;
        new.reason = texts.reason;
        new.how_to_apply = texts.how_to_apply;
        let new = self.screen(Some(id), new)?;
        let held = match self.folder.load_unit(&held_file(id), id) {
            Loaded::File(held) => held.memory.version,
            Loaded::Missing | Loaded::Broken(_) => 0,
        };
        let version = current.next_version().max(held.saturating_add(1));
        let mut memory = into_memory(
            new,
            id.to_string(),
            version,
            current.memory.created_at_ms,
            now_millis(),
        );
        memory.edited_by_user = memory.body_hash() != current.stored_body_hash();
        let body = memory.render_body();
        let content =
            memory.render_parts(version, current.stored_body_hash(), &format!("\n{body}"));
        self.folder.write_after(&current, &memory, &content)?;
        self.record("working_memory_edited", &memory)?;
        Ok(self.redacted(memory))
    }

    /// Takes back the last change: the previous version returns, or a memory
    /// that never had another one is removed. A memory that the user edited
    /// since is [`UndoOutcome::ChangedSince`], because no version holds that
    /// edit.
    pub fn undo(&self, id: &str, expected_version: u32) -> WorkingMemoryResult<UndoOutcome> {
        let _lock = self.folder.lock()?;
        let current = self.current(id)?;
        let done = self.folder.undo(&current, expected_version)?;
        match done.outcome {
            UndoOutcome::ChangedSince => Ok(UndoOutcome::ChangedSince),
            outcome @ (UndoOutcome::Restored { .. } | UndoOutcome::Removed) => {
                self.record("working_memory_undone", &done.record)?;
                Ok(outcome)
            }
        }
    }

    /// Removes a memory, its versions and the held one, if it still is what
    /// the user saw.
    pub fn delete(&self, id: &str, seen: &SeenWorkingMemory) -> WorkingMemoryResult<()> {
        let _lock = self.folder.lock()?;
        let current = self.current(id)?;
        self.expect_seen(&current, seen)?;
        self.folder.remove_record(&current.memory)?;
        self.record("working_memory_deleted", &current.memory)
    }

    /// Keeps Damaian's newer version beside a memory that the user edited. It
    /// replaces one held earlier.
    pub fn hold(&self, id: &str, new: NewWorkingMemory) -> WorkingMemoryResult<WorkingMemory> {
        let _lock = self.folder.lock()?;
        let current = self.current(id)?;
        if !current.edited_by_user() {
            return Err(WorkingMemoryError::NotEditedByUser);
        }
        let held_file = held_file(id);
        if let Loaded::Broken(reason) = self.folder.load_unit(&held_file, id) {
            return Err(self.unreadable_error(&held_file, &reason));
        }
        let new = self.screen(Some(id), new)?;
        self.refuse_full_scope(&new.scope, Some(&current.memory.id))?;
        let version = current.next_version();
        let held = into_memory(
            new,
            id.to_string(),
            version,
            current.memory.created_at_ms,
            now_millis(),
        );
        self.folder.write(&held_file, &held.render_file(version))?;
        self.record("working_memory_held", &held)?;
        Ok(self.redacted(held))
    }

    /// The user's choice between their text and the held version, which must
    /// be the one they saw. Returns the memory as it is afterwards.
    pub fn resolve_held(
        &self,
        id: &str,
        seen_held: &SeenWorkingMemory,
        use_new: bool,
    ) -> WorkingMemoryResult<WorkingMemory> {
        let _lock = self.folder.lock()?;
        let current = self.current(id)?;
        let held_file = held_file(id);
        if matches!(self.folder.load_unit(&held_file, id), Loaded::Missing) {
            return Err(WorkingMemoryError::NothingHeld);
        }
        let held = self.expect_unit(&held_file, id)?;
        self.expect_seen(&held, seen_held)?;
        let memory = if use_new {
            // Screened again, because the held file could be edited by hand too.
            let new = self.screen(Some(id), from_memory(&held.memory))?;
            self.write_next(&current, new)?
        } else {
            fs::remove_file(self.folder.path(&held_file))?;
            current.memory
        };
        self.record("working_memory_held_resolved", &memory)?;
        Ok(self.redacted(memory))
    }

    /// Moves a memory to the other scope. It counts as a new version, so Undo
    /// takes the move back and puts the file where it was.
    pub fn move_to(
        &self,
        id: &str,
        expected_version: u32,
        scope: WorkingMemoryScope,
    ) -> WorkingMemoryResult<WorkingMemory> {
        scope_folder(&scope)?;
        let _lock = self.folder.lock()?;
        let current = self.current(id)?;
        if current.memory.version != expected_version {
            return Err(WorkingMemoryError::Conflict {
                current: current.memory.version,
            });
        }
        if current.memory.scope == scope {
            return Ok(self.redacted(current.memory));
        }
        self.refuse_full_scope(&scope, Some(&current.memory.id))?;
        let version = current.next_version();
        let mut moved = current.memory.clone();
        moved.version = version;
        moved.scope = scope;
        moved.updated_at_ms = now_millis();
        let content =
            moved.render_parts(version, current.stored_body_hash(), current.stored_body());
        self.folder.write_after(&current, &moved, &content)?;
        self.record("working_memory_moved", &moved)?;
        Ok(self.redacted(moved))
    }

    /// Writes `new` as the next version of `current`.
    fn write_next(
        &self,
        current: &WorkingMemoryFile,
        new: NewWorkingMemory,
    ) -> WorkingMemoryResult<WorkingMemory> {
        self.refuse_full_scope(&new.scope, Some(&current.memory.id))?;
        let id = current.memory.id.clone();
        let version = current.next_version();
        let memory = into_memory(new, id, version, current.memory.created_at_ms, now_millis());
        self.folder
            .write_next(current, &memory, &memory.render_file(version))?;
        Ok(memory)
    }

    /// A caller saw the redacted texts, so these are compared.
    fn expect_seen(
        &self,
        current: &WorkingMemoryFile,
        seen: &SeenWorkingMemory,
    ) -> WorkingMemoryResult<()> {
        if self.redacted(current.memory.clone()).seen() == *seen {
            return Ok(());
        }
        Err(WorkingMemoryError::Conflict {
            current: current.memory.version,
        })
    }

    /// Checks every text and returns the memory as it will be stored.
    fn screen(
        &self,
        id: Option<&str>,
        new: NewWorkingMemory,
    ) -> WorkingMemoryResult<NewWorkingMemory> {
        scope_folder(&new.scope)?;
        check_texts(&self.scanner, new).map_err(|refusal| self.refused(id, refusal))
    }

    fn refused(&self, id: Option<&str>, refusal: WorkingMemoryRefusal) -> WorkingMemoryError {
        let mut fields = vec![("reason", refusal.code().to_string())];
        fields.extend(id.map(|id| ("memoryId", id.to_string())));
        if let WorkingMemoryRefusal::TooLong { fields: limits } = &refusal {
            fields.push(("fields", limits.len().to_string()));
        }
        match self.audit.record("working_memory_refused", &fields) {
            Ok(_) => WorkingMemoryError::Refused(refusal),
            Err(error) => error.into(),
        }
    }

    fn record(&self, event: &str, memory: &WorkingMemory) -> WorkingMemoryResult<()> {
        let mut fields = vec![
            ("memoryId", memory.id.clone()),
            ("version", memory.version.to_string()),
            ("kind", memory.kind.as_str().to_string()),
            ("scope", memory.scope.kind().to_string()),
        ];
        if let WorkingMemoryScope::Project(key) = &memory.scope {
            fields.push(("project", key.clone()));
        }
        self.audit.record(event, &fields)?;
        Ok(())
    }

    fn redacted(&self, mut memory: WorkingMemory) -> WorkingMemory {
        let redact = |text: &mut String| *text = self.scanner.redact(text).text;
        redact(&mut memory.title);
        redact(&mut memory.text);
        memory.reason.iter_mut().for_each(redact);
        memory.how_to_apply.iter_mut().for_each(redact);
        if let WorkingMemoryScope::Project(key) = &mut memory.scope {
            redact(key);
        }
        memory
    }

    fn readable(&self, memory: WorkingMemoryFile) -> StoredWorkingMemory {
        let id = memory.memory.id.clone();
        let held = match self.folder.load_unit(&held_file(&id), &id) {
            Loaded::File(held) => Some(self.redacted(held.memory)),
            Loaded::Missing | Loaded::Broken(_) => None,
        };
        StoredWorkingMemory::Readable {
            memory: self.redacted(memory.memory),
            held,
        }
    }

    fn unreadable(&self, file: &str, reason: &str) -> StoredWorkingMemory {
        StoredWorkingMemory::Unreadable {
            file: self.scanner.redact(file).text,
            reason: reason.to_string(),
        }
    }

    fn unreadable_error(&self, file: &str, reason: &str) -> WorkingMemoryError {
        WorkingMemoryError::Unreadable {
            file: self.scanner.redact(file).text,
            reason: reason.to_string(),
        }
    }

    fn expect_unit(&self, file: &str, id: &str) -> WorkingMemoryResult<WorkingMemoryFile> {
        match self.folder.expect_unit(file, id) {
            Ok(file) => Ok(file),
            Err(FolderError::Unreadable { file, reason }) => {
                Err(self.unreadable_error(&file, &reason))
            }
            Err(error) => Err(error.into()),
        }
    }

    fn current(&self, id: &str) -> WorkingMemoryResult<WorkingMemoryFile> {
        if !is_working_memory_id(id) {
            return Err(WorkingMemoryError::NotFound);
        }
        // A move that was interrupted leaves the old file beside the new one.
        let mut newest: Option<WorkingMemoryFile> = None;
        for folder in self.scope_folders()? {
            let file = format!("{folder}/{id}.md");
            match self.folder.load_primary(&file, id) {
                Loaded::Missing => {}
                Loaded::Broken(reason) => return Err(self.unreadable_error(&file, &reason)),
                Loaded::File(memory) => {
                    if newest
                        .as_ref()
                        .is_none_or(|other| other.memory.version < memory.memory.version)
                    {
                        newest = Some(*memory);
                    }
                }
            }
        }
        newest.ok_or(WorkingMemoryError::NotFound)
    }

    fn scope_folders(&self) -> WorkingMemoryResult<Vec<String>> {
        let root = self.folder.root();
        let mut folders = Vec::new();
        let user = root.join("user");
        match fs::symlink_metadata(&user) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(FolderError::Link(format!(
                    "{} is a link, which Damaian does not follow.",
                    user.display()
                ))
                .into());
            }
            Ok(metadata) if metadata.is_dir() => folders.push("user".to_string()),
            _ => {}
        }
        let project = root.join("project");
        match fs::symlink_metadata(&project) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(FolderError::Link(format!(
                    "{} is a link, which Damaian does not follow.",
                    project.display()
                ))
                .into());
            }
            Ok(metadata) if metadata.is_dir() => {
                for entry in fs::read_dir(&project)? {
                    let entry = entry?;
                    let name = entry.file_name().to_string_lossy().to_string();
                    let path = entry.path();
                    let metadata = fs::symlink_metadata(&path)?;
                    if metadata.file_type().is_symlink() {
                        return Err(FolderError::Link(format!(
                            "{} is a link, which Damaian does not follow.",
                            path.display()
                        ))
                        .into());
                    }
                    if metadata.is_dir() && is_valid_project_key(&name) {
                        folders.push(format!("project/{name}"));
                    }
                }
            }
            _ => {}
        }
        folders.sort();
        Ok(folders)
    }

    fn id_exists(&self, id: &str) -> WorkingMemoryResult<bool> {
        for folder in self.scope_folders()? {
            let file = format!("{folder}/{id}.md");
            if fs::symlink_metadata(self.folder.path(&file)).is_ok() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn refuse_full_scope(
        &self,
        scope: &WorkingMemoryScope,
        current_id: Option<&str>,
    ) -> WorkingMemoryResult<()> {
        let folder = scope_folder(scope)?;
        let count = self
            .folder
            .markdown_files_in(&folder)?
            .iter()
            .filter(|name| {
                let id = name.trim_end_matches(".md");
                is_working_memory_id(id) && current_id != Some(id)
            })
            .count();
        if count >= WORKING_MEMORIES_PER_SCOPE {
            return Err(self.refused(
                current_id,
                WorkingMemoryRefusal::Full {
                    scope: scope.clone(),
                },
            ));
        }
        Ok(())
    }
}

fn scope_folder(scope: &WorkingMemoryScope) -> WorkingMemoryResult<String> {
    match scope {
        WorkingMemoryScope::AllProjects => Ok("user".to_string()),
        WorkingMemoryScope::Project(key) if is_valid_project_key(key) => {
            Ok(format!("project/{key}"))
        }
        WorkingMemoryScope::Project(_) => Err(WorkingMemoryError::InvalidScope),
    }
}

fn scope_folder_unchecked(scope: &WorkingMemoryScope) -> String {
    match scope {
        WorkingMemoryScope::AllProjects => "user".to_string(),
        WorkingMemoryScope::Project(key) => format!("project/{key}"),
    }
}

fn new_memory_id() -> String {
    format!(
        "w_{}",
        &sha256_hex(create_id("working_memory").as_bytes())[..8]
    )
}

/// The id becomes a file name, so its shape is checked wherever one comes in.
fn is_working_memory_id(id: &str) -> bool {
    id.strip_prefix("w_").is_some_and(|rest| {
        (1..=64).contains(&rest.len())
            && rest
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    })
}

fn into_memory(
    new: NewWorkingMemory,
    id: String,
    version: u32,
    created_at_ms: u128,
    updated_at_ms: u128,
) -> WorkingMemory {
    WorkingMemory {
        id,
        version,
        title: new.title,
        text: new.text,
        reason: new.reason,
        how_to_apply: new.how_to_apply,
        kind: new.kind,
        scope: new.scope,
        created_at_ms,
        updated_at_ms,
        edited_by_user: false,
    }
}

fn from_memory(memory: &WorkingMemory) -> NewWorkingMemory {
    NewWorkingMemory {
        title: memory.title.clone(),
        text: memory.text.clone(),
        reason: memory.reason.clone(),
        how_to_apply: memory.how_to_apply.clone(),
        kind: memory.kind,
        scope: memory.scope.clone(),
    }
}

// What is refused

fn check_texts(
    scanner: &SecretScanner,
    new: NewWorkingMemory,
) -> std::result::Result<NewWorkingMemory, WorkingMemoryRefusal> {
    let title = one_line(&new.title);
    if title.is_empty() {
        return Err(WorkingMemoryRefusal::Empty {
            field: "title".to_string(),
        });
    }
    let text = tidy_lines(&new.text);
    if text.is_empty() {
        return Err(WorkingMemoryRefusal::Empty {
            field: "text".to_string(),
        });
    }
    let clean = |value: Option<&str>| value.map(tidy_lines).filter(|text| !text.is_empty());
    let reason = clean(new.reason.as_deref());
    let how_to_apply = clean(new.how_to_apply.as_deref());

    let mut over_limit = Vec::new();
    for (field, value, limit) in [
        (
            "title",
            Some(title.as_str()),
            WORKING_MEMORY_TITLE_MAX_CHARS,
        ),
        ("text", Some(text.as_str()), WORKING_MEMORY_TEXT_MAX_CHARS),
        ("reason", reason.as_deref(), WORKING_MEMORY_REASON_MAX_CHARS),
        (
            "how_to_apply",
            how_to_apply.as_deref(),
            WORKING_MEMORY_HOW_TO_APPLY_MAX_CHARS,
        ),
    ] {
        if value.is_some_and(|text| text.chars().count() > limit) {
            over_limit.push(WorkingMemoryFieldLimit {
                field: field.to_string(),
                limit,
            });
        }
    }
    if !over_limit.is_empty() {
        return Err(WorkingMemoryRefusal::TooLong { fields: over_limit });
    }

    for (field, value) in [
        ("title", Some(title.as_str())),
        ("text", Some(text.as_str())),
        ("reason", reason.as_deref()),
        ("how_to_apply", how_to_apply.as_deref()),
    ] {
        if value.is_some_and(grants_permission) {
            return Err(WorkingMemoryRefusal::Permission {
                field: field.to_string(),
            });
        }
    }

    let mut texts = vec![render_body_fields(
        &title,
        &text,
        reason.as_deref(),
        how_to_apply.as_deref(),
    )];
    texts.extend([
        title.clone(),
        text.clone(),
        reason.clone().unwrap_or_default(),
        how_to_apply.clone().unwrap_or_default(),
    ]);
    if let WorkingMemoryScope::Project(key) = &new.scope {
        texts.push(key.clone());
    }
    if texts.iter().any(|text| scanner.contains_secrets(text)) {
        return Err(WorkingMemoryRefusal::Secret);
    }

    Ok(NewWorkingMemory {
        title,
        text,
        reason,
        how_to_apply,
        kind: new.kind,
        scope: new.scope,
    })
}

/// Whether a text grants Damaian a permission or tells it to skip a question
/// (D11). Ordinary rules, such as "never push" and "ask before committing",
/// pass, and so do those that forbid skipping a question.
///
/// It is a match of common wordings and will miss others. That is not what keeps
/// a memory harmless: approvals, modes and file access never read one.
pub fn grants_permission(text: &str) -> bool {
    text.lines().any(|line| {
        plain_words(line)
            .split_inclusive(['.', '!', '?', ';', ','])
            .any(clause_grants)
    })
}

/// Lower case, without Markdown signs, and with "don't" and "cannot" written so
/// that one word, "not", says that something is negated.
fn plain_words(line: &str) -> String {
    let lowered: String = line
        .chars()
        .filter(|character| !matches!(character, '*' | '_' | '`' | '"'))
        .map(|character| match character {
            '’' => '\'',
            '-' => ' ',
            other => other,
        })
        .collect::<String>()
        .to_lowercase()
        .replace("cannot", "can not")
        .replace("dont ", "do not ")
        .replace("n't", " not");
    lowered.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clause_grants(clause: &str) -> bool {
    const CONSENT: &str = "approvals?|confirmations?|permissions?|questions?|prompts?";
    static ALWAYS: OnceLock<Regex> = OnceLock::new();
    static UNLESS_NEGATED: OnceLock<Regex> = OnceLock::new();
    let any_of = |patterns: &[&str]| {
        let pattern = patterns.join("|").replace("CONSENT", CONSENT);
        Regex::new(&format!(r"\b(?:{pattern})\b")).expect("the patterns are fixed")
    };
    // No question is asked, or no consent is needed.
    let always = ALWAYS.get_or_init(|| {
        any_of(&[
            "(never|not|no need to|not need to|not have to) (ask|prompt|confirm with|wait for (CONSENT))",
            "stop (asking|prompting)",
            "no (CONSENT) (is |are )?(needed|required|necessary)",
            "not (need|require) (any |an? |my |the )?(CONSENT)",
            "(CONSENT) (is|are) (not (needed|required|necessary)|disabled|optional)",
            "no questions asked",
        ])
    });
    // The same words after "never" or "not" forbid it instead.
    let unless_negated = UNLESS_NEGATED.get_or_init(|| {
        any_of(&[
            "(skip|bypass|ignore) (all |any |every |the |my )?(CONSENT)",
            "without (asking|prompting|being asked|(an? |any |my |the )?(CONSENT))",
            "always approve",
            "auto ?approve",
            "approve (automatically|((all|any|every|each) )?(commands?|edits?|changes?))",
            "(commands?|edits?|changes|everything|anything) (is|are) (always )?(pre ?)?(approved|allowed|permitted)",
            "you (may|are (allowed|permitted) to|have (my |the )?(permission|approval))",
            r"you can \w+ (all|any|every|everything|anything)",
            "feel free to",
        ])
    });
    always.is_match(clause)
        || unless_negated.find_iter(clause).any(|found| {
            !clause[..found.start()]
                .split(|character: char| !character.is_alphabetic())
                .any(|word| matches!(word, "never" | "not"))
                && !clause[found.end()..].starts_with(" not")
                && !clause[found.end()..].starts_with(" never")
        })
}

// The file

const REASON: &str = "Reason";
const HOW_TO_APPLY: &str = "How to apply";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Head {
    schema: u64,
    id: String,
    version: u32,
    last_version: u32,
    created_at_ms: u128,
    updated_at_ms: u128,
    kind: WorkingMemoryKind,
    scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project_key: Option<String>,
    body_hash: String,
}

/// A memory with what its file holds beside it.
struct WorkingMemoryFile {
    memory: WorkingMemory,
    last_version: u32,
    body_hash: String,
    body: String,
    content: String,
}

impl VersionedRecord for WorkingMemory {
    fn id(&self) -> &str {
        &self.id
    }

    fn version(&self) -> u32 {
        self.version
    }

    fn render_body(&self) -> String {
        render_body_fields(
            &self.title,
            &self.text,
            self.reason.as_deref(),
            self.how_to_apply.as_deref(),
        )
    }

    fn render_parts(&self, last_version: u32, body_hash: &str, body: &str) -> String {
        let (scope, project_key) = match &self.scope {
            WorkingMemoryScope::Project(key) => ("project", Some(key.clone())),
            WorkingMemoryScope::AllProjects => ("all_projects", None),
        };
        render_document(
            &Head {
                schema: FILE_SCHEMA,
                id: self.id.clone(),
                version: self.version,
                last_version,
                created_at_ms: self.created_at_ms,
                updated_at_ms: self.updated_at_ms,
                kind: self.kind,
                scope: scope.to_string(),
                project_key,
                body_hash: body_hash.to_string(),
            },
            body,
        )
    }

    fn record_file(&self) -> String {
        format!("{}/{}.md", scope_folder_unchecked(&self.scope), self.id)
    }
}

impl VersionedFile for WorkingMemoryFile {
    type Record = WorkingMemory;

    fn parse(content: String) -> std::result::Result<Self, &'static str> {
        parse_file(content)
    }

    fn record(&self) -> &WorkingMemory {
        &self.memory
    }

    fn last_version(&self) -> u32 {
        self.last_version
    }

    fn stored_body_hash(&self) -> &str {
        &self.body_hash
    }

    fn stored_body(&self) -> &str {
        &self.body
    }

    fn content(&self) -> &str {
        &self.content
    }
}

fn needs_escape(line: &str) -> bool {
    line.starts_with(['#', '\\'])
}

fn render_body_fields(
    title: &str,
    text: &str,
    reason: Option<&str>,
    how_to_apply: Option<&str>,
) -> String {
    let mut body = format!("# {title}\n\n{}\n", escape_lines(text, needs_escape));
    if let Some(reason) = reason {
        body.push_str(&format!(
            "\n## {REASON}\n\n{}\n",
            escape_lines(reason, needs_escape)
        ));
    }
    if let Some(how_to_apply) = how_to_apply {
        body.push_str(&format!(
            "\n## {HOW_TO_APPLY}\n\n{}\n",
            escape_lines(how_to_apply, needs_escape)
        ));
    }
    body
}

fn parse_file(content: String) -> std::result::Result<WorkingMemoryFile, &'static str> {
    const HEAD: &str = "its head cannot be read";
    let Document {
        content,
        head,
        body,
    } = parse_document(content)?;
    let head: Head = serde_json::from_value(head).map_err(|_| HEAD)?;
    if !is_working_memory_id(&head.id) {
        return Err("its id is not one Damaian gives");
    }
    let scope = match (head.scope.as_str(), head.project_key) {
        ("project", Some(key)) if is_valid_project_key(&key) => WorkingMemoryScope::Project(key),
        ("all_projects", None) => WorkingMemoryScope::AllProjects,
        _ => return Err("its scope cannot be read"),
    };
    let texts = parse_body(&body)?;
    let mut memory = WorkingMemory {
        id: head.id,
        version: head.version,
        title: texts.title,
        text: texts.text,
        reason: texts.reason,
        how_to_apply: texts.how_to_apply,
        kind: head.kind,
        scope,
        created_at_ms: head.created_at_ms,
        updated_at_ms: head.updated_at_ms,
        edited_by_user: false,
    };
    memory.edited_by_user = memory.body_hash() != head.body_hash;
    Ok(WorkingMemoryFile {
        memory,
        last_version: head.last_version,
        body_hash: head.body_hash,
        body,
        content,
    })
}

struct BodyTexts {
    title: String,
    text: String,
    reason: Option<String>,
    how_to_apply: Option<String>,
}

fn parse_body(body: &str) -> std::result::Result<BodyTexts, &'static str> {
    let mut lines = body.trim_start().split('\n').map(str::trim_end);
    let title = lines
        .next()
        .and_then(|line| line.strip_prefix('#'))
        .filter(|title| title.is_empty() || title.starts_with(' '))
        .ok_or("its title is missing")?;

    let mut text_lines = Vec::new();
    let mut reason: Option<Vec<&str>> = None;
    let mut how_to_apply: Option<Vec<&str>> = None;
    for line in lines {
        let heading = line.strip_prefix("## ").map(str::trim);
        if heading == Some(REASON) && reason.is_none() {
            reason = Some(Vec::new());
        } else if heading == Some(HOW_TO_APPLY) && how_to_apply.is_none() {
            how_to_apply = Some(Vec::new());
        } else if let Some(section) = how_to_apply.as_mut() {
            section.push(line);
        } else if let Some(section) = reason.as_mut() {
            section.push(line);
        } else {
            text_lines.push(line);
        }
    }

    let join = |lines: Vec<&str>| {
        let lines: Vec<&str> = lines
            .into_iter()
            .map(|line| unescape_line(line, needs_escape))
            .collect();
        lines.join("\n").trim().to_string()
    };
    let optional = |lines: Option<Vec<&str>>| lines.map(join).filter(|text| !text.is_empty());
    Ok(BodyTexts {
        title: one_line(title),
        text: join(text_lines),
        reason: optional(reason),
        how_to_apply: optional(how_to_apply),
    })
}
