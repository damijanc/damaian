//! Notes about how a project's code works
//! (`docs/specs/124_code_memory/proposal.md`): the record and its store.
//!
//! A note is what Damaian worked out by reading: ordered steps, each with the
//! place in the code that shows it. Three rules live here:
//!
//! * A note is not a [`crate::memory::MemoryEntry`]. An entry needs the user's
//!   confirmation, a note does not, and nothing turns one into the other.
//! * A note holds the hash of the lines it names, never the lines.
//! * A place is looked for only inside the opened folder, never through a link
//!   that leads out of it, whatever a file edited by hand says.
//! * The files are the user's to read, edit and delete. One that cannot be read
//!   is reported and left as it is, and no link is followed out of the folder.

use crate::audit::AuditLog;
use crate::context_manager::restriction_admits;
use crate::error::{ClientError, Result};
use crate::file_access::LineRange;
use crate::git_service::GitService;
use crate::hash::{create_id, now_millis, repository_id_for_root, sha256, sha256_hex};
use crate::memory::{ProjectIdentity, is_ignored_in_repository, is_instruction_shaped};
use crate::repository_map::RepositoryMap;
use crate::secret_scanner::SecretScanner;
use crate::shared_file::{CrossProcessLock, write_replacing};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Instant, SystemTime};

pub const NOTE_TITLE_MAX_CHARS: usize = 120;
pub const NOTE_SUMMARY_MAX_CHARS: usize = 500;
/// A step's description. What a step hands on, a place outside the opened
/// folder and an open question have the same limit.
pub const NOTE_STEP_MAX_CHARS: usize = 300;
pub const NOTE_MAX_STEPS: usize = 20;
pub const NOTE_MAX_OPEN_QUESTIONS: usize = 5;
/// The most lines one place may name.
pub const NOTE_PLACE_MAX_LINES: usize = 40;
pub const NOTES_PER_REPOSITORY: usize = 200;
/// How many previous versions of a note are kept for Undo.
pub const NOTE_KEPT_VERSIONS: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeNote {
    pub id: String,
    /// Names one content of the note. It is never given to another content: after
    /// an Undo the old number returns, and the next change takes a new one.
    pub version: u32,
    pub title: String,
    pub summary: String,
    pub steps: Vec<NoteStep>,
    pub open_questions: Vec<String>,
    pub created_at_ms: u128,
    /// The latest time one of its steps was checked.
    pub checked_at_ms: u128,
    pub branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteStep {
    pub text: String,
    pub hands_on: Option<String>,
    pub sure: bool,
    pub place: NotePlace,
    pub checked_at_ms: u128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotePlace {
    Lines {
        repository: NoteRepository,
        /// Starts at the repository's top level.
        path: String,
        start: u32,
        end: u32,
        hash: String,
        protected: bool,
    },
    Outside {
        described: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteRepository {
    pub project_key: String,
    pub repository_id: String,
    pub name: String,
}

/// What a caller gives to save. The store adds the id, the version and the dates
/// of the note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewNote {
    pub title: String,
    pub summary: String,
    pub steps: Vec<NoteStep>,
    pub open_questions: Vec<String>,
    pub branch: Option<String>,
}

/// The texts of a note, as a person edits them. Each step has what it hands on
/// beside it, and there are as many as the note has places.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NoteTexts {
    pub title: String,
    pub summary: String,
    pub steps: Vec<(String, Option<String>)>,
    pub open_questions: Vec<String>,
}

/// What a note was when somebody saw it. The version alone does not tell, since
/// an edit by hand keeps it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeenNote {
    pub version: u32,
    pub texts_hash: String,
}

impl CodeNote {
    pub fn seen(&self) -> SeenNote {
        SeenNote {
            version: self.version,
            texts_hash: body_hash(self),
        }
    }
}

/// Why a note was not saved. It never carries the refused text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteRefusal {
    Secret,
    InstructionShaped { field: String },
    TooLong { field: String, limit: usize },
    Empty { field: String },
    StepCount,
    RepositoryFull { repository: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteError {
    Refused(NoteRefusal),
    NotFound,
    /// The note is at another version than the caller expected.
    Conflict {
        current: u32,
    },
    /// The user edited the note, so only [`CodeNoteStore::correct`] and
    /// [`CodeNoteStore::resolve_held`] replace it.
    EditedByUser,
    /// A version is held only beside a note the user edited.
    NotEditedByUser,
    NothingHeld,
    /// The versions before this one are not kept any more.
    NothingToUndo,
    Unreadable {
        file: String,
        reason: String,
    },
    Io(String),
}

pub type NoteResult<T> = std::result::Result<T, NoteError>;

// Few of these exist at a time, and nearly all are the large variant.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoredNote {
    Readable {
        note: CodeNote,
        edited_by_user: bool,
        held: Option<CodeNote>,
    },
    Unreadable {
        /// Relative to the notes folder.
        file: String,
        reason: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UndoOutcome {
    Restored { version: u32 },
    Removed,
    ChangedSince,
}

impl NoteRefusal {
    /// The reason in the audit log.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Secret => "secret",
            Self::InstructionShaped { .. } => "instruction_shaped",
            Self::TooLong { .. } => "too_long",
            Self::Empty { .. } => "empty",
            Self::StepCount => "step_count",
            Self::RepositoryFull { .. } => "repository_full",
        }
    }
}

impl std::fmt::Display for NoteRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Secret => formatter.write_str("A text holds a credential."),
            Self::InstructionShaped { field } => {
                write!(formatter, "The {field} reads as an instruction.")
            }
            Self::TooLong { field, limit } => {
                write!(formatter, "The {field} is over the limit of {limit}.")
            }
            Self::Empty { field } => write!(formatter, "The {field} is empty."),
            Self::StepCount => write!(formatter, "It needs 1 to {NOTE_MAX_STEPS} steps."),
            Self::RepositoryFull { repository } => write!(
                formatter,
                "The repository {repository} has {NOTES_PER_REPOSITORY} notes, which is the limit."
            ),
        }
    }
}

impl std::fmt::Display for NoteError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(refusal) => refusal.fmt(formatter),
            Self::NotFound => formatter.write_str("There is no such note."),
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
            Self::Io(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for NoteError {}

impl From<std::io::Error> for NoteError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

impl From<ClientError> for NoteError {
    fn from(error: ClientError) -> Self {
        Self::Io(error.to_string())
    }
}

/// The notes of all projects, one text file each, below `memory/notes/`.
///
/// Every change holds one lock for the whole folder, because the limit for a
/// repository counts across files. Reading takes none: a file is replaced as a
/// whole. Every text that leaves the store is redacted.
#[derive(Debug, Clone)]
pub struct CodeNoteStore {
    data_dir: PathBuf,
    scanner: SecretScanner,
    audit: AuditLog,
}

impl CodeNoteStore {
    pub fn new(data_dir: impl AsRef<Path>, scanner: SecretScanner, audit: AuditLog) -> Self {
        Self {
            data_dir: data_dir.as_ref().to_path_buf(),
            scanner,
            audit,
        }
    }

    pub fn notes_dir(&self) -> PathBuf {
        self.data_dir.join("memory").join("notes")
    }

    /// Every note, by file name. A held version that cannot be read is an entry
    /// of its own, since its note still can.
    pub fn list(&self) -> NoteResult<Vec<StoredNote>> {
        self.refuse_linked_root()?;
        let mut notes = Vec::new();
        for file in self.note_files()? {
            let id = file.trim_end_matches(".md");
            let stored = if is_note_id(id) {
                self.get(id)?
            } else {
                Some(self.unreadable(&file, "its name is not one Damaian gives"))
            };
            notes.extend(stored);
            if is_note_id(id)
                && let Loaded::Broken(reason) = self.load(&held_file(id), id)
            {
                notes.push(self.unreadable(&held_file(id), &reason));
            }
        }
        Ok(notes)
    }

    /// The ids of the notes, without reading one.
    pub fn ids(&self) -> NoteResult<Vec<String>> {
        self.refuse_linked_root()?;
        let files = self.note_files()?;
        let ids = files.iter().map(|file| file.trim_end_matches(".md"));
        Ok(ids.filter(|id| is_note_id(id)).map(String::from).collect())
    }

    /// `None` when there is no such note.
    pub fn get(&self, id: &str) -> NoteResult<Option<StoredNote>> {
        self.refuse_linked_root()?;
        if !is_note_id(id) {
            return Ok(None);
        }
        Ok(match self.load(&note_file(id), id) {
            Loaded::Missing => None,
            Loaded::Broken(reason) => Some(self.unreadable(&note_file(id), &reason)),
            Loaded::Note(file) => Some(StoredNote::Readable {
                edited_by_user: file.edited_by_user(),
                held: match self.load(&held_file(id), id) {
                    Loaded::Note(held) => Some(self.redacted(held.note)),
                    Loaded::Missing | Loaded::Broken(_) => None,
                },
                note: self.redacted(file.note),
            }),
        })
    }

    pub fn create(&self, new: NewNote) -> NoteResult<CodeNote> {
        let new = self.screen(None, new)?;
        let _lock = self.lock()?;
        self.refuse_full_repository(None, &new)?;
        let mut id = new_note_id();
        while fs::symlink_metadata(self.path(&note_file(&id))).is_ok() {
            id = new_note_id();
        }
        let note = into_note(new, id, 1, now_millis());
        self.write(&note_file(&note.id), &render_file(&note, 1))?;
        self.record("code_note_created", &note)?;
        Ok(self.redacted(note))
    }

    /// Replaces a note that Damaian wrote. One that the user has edited since is
    /// refused with [`NoteError::EditedByUser`], under the same lock, so an edit
    /// made while a task runs is never overwritten.
    pub fn update(&self, id: &str, expected_version: u32, new: NewNote) -> NoteResult<CodeNote> {
        self.replace(id, expected_version, new, false)
    }

    /// Replaces a note also when the user edited it. Only for a correction that
    /// the user asked for.
    pub fn correct(&self, id: &str, expected_version: u32, new: NewNote) -> NoteResult<CodeNote> {
        self.replace(id, expected_version, new, true)
    }

    fn replace(
        &self,
        id: &str,
        expected_version: u32,
        new: NewNote,
        also_edited: bool,
    ) -> NoteResult<CodeNote> {
        let _lock = self.lock()?;
        let current = self.current(id)?;
        if current.note.version != expected_version {
            return Err(NoteError::Conflict {
                current: current.note.version,
            });
        }
        if !also_edited && current.edited_by_user() {
            return Err(NoteError::EditedByUser);
        }
        let new = self.screen(Some(id), new)?;
        let note = self.write_next(&current, new)?;
        self.record("code_note_updated", &note)?;
        Ok(self.redacted(note))
    }

    /// Replaces the texts with the user's. The hash of the body stays the one of
    /// Damaian's last version, which is what makes the note count as the user's
    /// (D14), and a version that waits beside it goes on waiting.
    pub fn edit(&self, id: &str, seen: &SeenNote, texts: NoteTexts) -> NoteResult<CodeNote> {
        let _lock = self.lock()?;
        let current = self.current(id)?;
        self.expect_seen(&current, seen)?;
        if texts.steps.len() != current.note.steps.len() {
            return Err(self.refused(Some(id), NoteRefusal::StepCount));
        }
        let mut new = from_note(current.note.clone());
        new.title = texts.title;
        new.summary = texts.summary;
        new.open_questions = texts.open_questions;
        for (step, (text, hands_on)) in new.steps.iter_mut().zip(texts.steps) {
            step.text = text;
            step.hands_on = hands_on;
        }
        let new = self.screen(Some(id), new)?;
        let held = match self.load(&held_file(id), id) {
            Loaded::Note(held) => held.note.version,
            Loaded::Missing | Loaded::Broken(_) => 0,
        };
        let version = current.next_version().max(held.saturating_add(1));
        let mut note = into_note(new, id.to_string(), version, current.note.created_at_ms);
        note.checked_at_ms = current.note.checked_at_ms;
        let body = render_body(
            &note.title,
            &note.summary,
            &note.steps,
            &note.open_questions,
        );
        let content = render_parts(&note, version, &current.body_hash, &format!("\n{body}"));
        self.write_after(&current, &note, &content)?;
        self.record("code_note_edited", &note)?;
        Ok(self.redacted(note))
    }

    /// Takes back the last change: the previous version returns, or a note that
    /// never had another one is removed. A note that the user edited since is
    /// [`UndoOutcome::ChangedSince`], because no version holds that edit.
    pub fn undo(&self, id: &str, expected_version: u32) -> NoteResult<UndoOutcome> {
        let _lock = self.lock()?;
        let current = self.current(id)?;
        if current.note.version != expected_version || current.edited_by_user() {
            return Ok(UndoOutcome::ChangedSince);
        }
        let Some(previous) = self.kept_versions(&current.note)?.pop() else {
            if current.note.version > 1 {
                return Err(NoteError::NothingToUndo);
            }
            self.remove(id)?;
            self.record("code_note_undone", &current.note)?;
            return Ok(UndoOutcome::Removed);
        };
        let file = version_file(id, previous);
        let restored = self.expect_note(&file, id)?;
        // The number of the version taken back stays used.
        let content = render_parts(
            &restored.note,
            current.last_version,
            &restored.body_hash,
            &restored.body,
        );
        self.write(&note_file(id), &content)?;
        fs::remove_file(self.path(&file))?;
        self.record("code_note_undone", &restored.note)?;
        Ok(UndoOutcome::Restored {
            version: restored.note.version,
        })
    }

    /// Removes a note, its versions and the held one, if it still is what the
    /// user saw.
    pub fn delete(&self, id: &str, seen: &SeenNote) -> NoteResult<()> {
        let _lock = self.lock()?;
        let current = self.current(id)?;
        self.expect_seen(&current, seen)?;
        self.remove(id)?;
        self.record("code_note_deleted", &current.note)
    }

    /// Keeps Damaian's newer version beside a note that the user edited. It
    /// replaces one held earlier.
    pub fn hold(&self, id: &str, new: NewNote) -> NoteResult<CodeNote> {
        let _lock = self.lock()?;
        let current = self.current(id)?;
        if !current.edited_by_user() {
            return Err(NoteError::NotEditedByUser);
        }
        let held_file = held_file(id);
        if let Loaded::Broken(reason) = self.load(&held_file, id) {
            return Err(self.unreadable_error(&held_file, &reason));
        }
        let new = self.screen(Some(id), new)?;
        self.refuse_full_repository(Some(&current.note), &new)?;
        let version = current.next_version();
        let held = into_note(new, id.to_string(), version, current.note.created_at_ms);
        self.write(&held_file, &render_file(&held, version))?;
        self.record("code_note_held", &held)?;
        Ok(self.redacted(held))
    }

    /// The user's choice between their text and the held version, which must be
    /// the one they saw. Returns the note as it is afterwards.
    pub fn resolve_held(
        &self,
        id: &str,
        seen_held: &SeenNote,
        use_new: bool,
    ) -> NoteResult<CodeNote> {
        let _lock = self.lock()?;
        let current = self.current(id)?;
        let held_file = held_file(id);
        if matches!(self.load(&held_file, id), Loaded::Missing) {
            return Err(NoteError::NothingHeld);
        }
        let held = self.expect_note(&held_file, id)?;
        self.expect_seen(&held, seen_held)?;
        let note = if use_new {
            // Screened again, because the held file could be edited by hand too.
            let new = self.screen(Some(id), from_note(held.note))?;
            self.write_next(&current, new)?
        } else {
            fs::remove_file(self.path(&held_file))?;
            current.note
        };
        self.record("code_note_held_resolved", &note)?;
        Ok(self.redacted(note))
    }

    /// Stores what a check found, without a new version. The texts stay as they
    /// are, also those that the user edited. The protection is stored in the held
    /// and the kept versions too, since each of them can become the note.
    pub fn record_check(
        &self,
        id: &str,
        expected_version: u32,
        check: &NoteCheck,
    ) -> NoteResult<CodeNote> {
        let _lock = self.lock()?;
        let current = self.current(id)?;
        let steps = current.note.steps.len();
        if current.note.version != expected_version || check.steps.iter().any(|step| *step >= steps)
        {
            return Err(NoteError::Conflict {
                current: current.note.version,
            });
        }
        let mut note = current.note.clone();
        for step in &check.steps {
            note.steps[*step].checked_at_ms = check.checked_at_ms;
            note.checked_at_ms = note.checked_at_ms.max(check.checked_at_ms);
        }
        if check.branch.is_some() {
            note.branch.clone_from(&check.branch);
        }
        let mut changed = set_protection(&mut note, &check.protections);
        if note != current.note {
            self.write_head(&note_file(id), &current, &note)?;
        }
        if !check.protections.is_empty() {
            let mut others: Vec<String> = self
                .kept_versions(&note)?
                .into_iter()
                .map(|version| version_file(id, version))
                .collect();
            others.push(held_file(id));
            for file in others {
                // One that cannot be read is left as it is, and is never used.
                if let Loaded::Note(other) = self.load(&file, id) {
                    let mut updated = other.note.clone();
                    if set_protection(&mut updated, &check.protections) {
                        self.write_head(&file, &other, &updated)?;
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.record("code_note_protection_changed", &note)?;
        }
        Ok(self.redacted(note))
    }

    /// Writes `note` with the body that `stored` has, so an edit stays an edit.
    fn write_head(&self, file: &str, stored: &NoteFile, note: &CodeNote) -> NoteResult<()> {
        let content = render_parts(note, stored.last_version, &stored.body_hash, &stored.body);
        self.write(file, &content)
    }

    /// A caller saw the redacted texts, so these are compared.
    fn expect_seen(&self, current: &NoteFile, seen: &SeenNote) -> NoteResult<()> {
        if self.redacted(current.note.clone()).seen() == *seen {
            return Ok(());
        }
        Err(NoteError::Conflict {
            current: current.note.version,
        })
    }

    /// Writes `new` as the next version of `current`.
    fn write_next(&self, current: &NoteFile, new: NewNote) -> NoteResult<CodeNote> {
        self.refuse_full_repository(Some(&current.note), &new)?;
        let id = current.note.id.clone();
        let version = current.next_version();
        let note = into_note(new, id, version, current.note.created_at_ms);
        self.write_after(current, &note, &render_file(&note, version))?;
        let held_file = held_file(&note.id);
        if matches!(self.load(&held_file, &note.id), Loaded::Note(_)) {
            fs::remove_file(self.path(&held_file))?;
        }
        Ok(note)
    }

    /// Writes `content`, which is `note`, after `current`, which joins the kept
    /// versions. The copy is written first, so a crash in between loses nothing.
    fn write_after(&self, current: &NoteFile, note: &CodeNote, content: &str) -> NoteResult<()> {
        self.write(
            &version_file(&note.id, current.note.version),
            &current.content,
        )?;
        self.write(&note_file(&note.id), content)?;
        let kept = self.kept_versions(note)?;
        for old in &kept[..kept.len().saturating_sub(NOTE_KEPT_VERSIONS)] {
            fs::remove_file(self.path(&version_file(&note.id, *old)))?;
        }
        Ok(())
    }

    /// Checks every text and returns the note as it will be stored.
    fn screen(&self, id: Option<&str>, new: NewNote) -> NoteResult<NewNote> {
        check_texts(&self.scanner, new).map_err(|refusal| self.refused(id, refusal))
    }

    fn refused(&self, id: Option<&str>, refusal: NoteRefusal) -> NoteError {
        let mut fields = vec![("reason", refusal.code().to_string())];
        fields.extend(id.map(|id| ("noteId", id.to_string())));
        match self.audit.record("code_note_refused", &fields) {
            Ok(_) => NoteError::Refused(refusal),
            Err(error) => error.into(),
        }
    }

    /// A repository counts as the same by either of its keys (D12). One that the
    /// note is in already takes no further room.
    fn refuse_full_repository(&self, current: Option<&CodeNote>, new: &NewNote) -> NoteResult<()> {
        let added: Vec<&NoteRepository> = repositories(&new.steps)
            .into_iter()
            .filter(|repository| !current.is_some_and(|note| is_in(&note.steps, repository)))
            .collect();
        if added.is_empty() {
            return Ok(());
        }
        let mut counts = vec![0; added.len()];
        for file in self.note_files()? {
            let id = file.trim_end_matches(".md");
            if !is_note_id(id) || current.is_some_and(|note| note.id == id) {
                continue;
            }
            if let Loaded::Note(other) = self.load(&file, id) {
                for (count, repository) in counts.iter_mut().zip(&added) {
                    *count += usize::from(is_in(&other.note.steps, repository));
                }
            }
        }
        let full = counts
            .iter()
            .position(|count| *count >= NOTES_PER_REPOSITORY);
        if let Some(full) = full {
            return Err(self.refused(
                current.map(|note| note.id.as_str()),
                NoteRefusal::RepositoryFull {
                    repository: added[full].name.clone(),
                },
            ));
        }
        Ok(())
    }

    fn record(&self, event: &str, note: &CodeNote) -> NoteResult<()> {
        self.audit.record(
            event,
            &[
                ("noteId", note.id.clone()),
                ("version", note.version.to_string()),
                ("steps", note.steps.len().to_string()),
            ],
        )?;
        Ok(())
    }

    fn redacted(&self, mut note: CodeNote) -> CodeNote {
        let redact = |text: &mut String| *text = self.scanner.redact(text).text;
        redact(&mut note.title);
        redact(&mut note.summary);
        note.open_questions.iter_mut().for_each(redact);
        note.branch.iter_mut().for_each(redact);
        for step in &mut note.steps {
            redact(&mut step.text);
            step.hands_on.iter_mut().for_each(redact);
            match &mut step.place {
                NotePlace::Lines {
                    repository,
                    path,
                    hash,
                    ..
                } => {
                    redact(&mut repository.project_key);
                    redact(&mut repository.repository_id);
                    redact(&mut repository.name);
                    redact(path);
                    redact(hash);
                }
                NotePlace::Outside { described } => redact(described),
            }
        }
        note
    }

    fn unreadable(&self, file: &str, reason: &str) -> StoredNote {
        StoredNote::Unreadable {
            file: self.scanner.redact(file).text,
            reason: reason.to_string(),
        }
    }

    fn unreadable_error(&self, file: &str, reason: &str) -> NoteError {
        NoteError::Unreadable {
            file: self.scanner.redact(file).text,
            reason: reason.to_string(),
        }
    }

    // Files. Each is named by its path below the notes folder.

    fn path(&self, file: &str) -> PathBuf {
        self.notes_dir().join(file)
    }

    fn refuse_linked_root(&self) -> NoteResult<()> {
        if is_link(&self.notes_dir()) {
            return Err(NoteError::Io(format!(
                "{} is a link, which Damaian does not follow.",
                self.notes_dir().display()
            )));
        }
        Ok(())
    }

    /// Whether a folder between the notes folder and `file` is a link.
    fn is_behind_link(&self, file: &str) -> bool {
        let root = self.notes_dir();
        self.path(file)
            .ancestors()
            .skip(1)
            .take_while(|folder| *folder != root)
            .any(is_link)
    }

    fn lock(&self) -> NoteResult<CrossProcessLock> {
        self.refuse_linked_root()?;
        let root = self.notes_dir();
        fs::create_dir_all(&root)?;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
        let lock = root.join(".lock");
        if is_link(&lock) {
            return Err(NoteError::Io(format!("{} is a link.", lock.display())));
        }
        Ok(CrossProcessLock::acquire(&lock)?)
    }

    /// The `.md` files directly in the notes folder, sorted.
    fn note_files(&self) -> NoteResult<Vec<String>> {
        let entries = match fs::read_dir(self.notes_dir()) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut files = Vec::new();
        for entry in entries {
            let name = entry?.file_name().to_string_lossy().to_string();
            if name.ends_with(".md") && !name.starts_with('.') {
                files.push(name);
            }
        }
        files.sort();
        Ok(files)
    }

    fn load(&self, file: &str, id: &str) -> Loaded {
        if self.is_behind_link(file) {
            return Loaded::Broken("its folder is a link".to_string());
        }
        let content = match read_text(&self.path(file)) {
            Ok(Some(content)) => content,
            Ok(None) => return Loaded::Missing,
            Err(reason) => return Loaded::Broken(reason.to_string()),
        };
        match parse_file(content) {
            Ok(note) if note.note.id == id => Loaded::Note(Box::new(note)),
            Ok(_) => Loaded::Broken("its name and its id differ".to_string()),
            Err(reason) => Loaded::Broken(reason.to_string()),
        }
    }

    fn expect_note(&self, file: &str, id: &str) -> NoteResult<NoteFile> {
        match self.load(file, id) {
            Loaded::Note(note) => Ok(*note),
            Loaded::Missing => Err(NoteError::NotFound),
            Loaded::Broken(reason) => Err(self.unreadable_error(file, &reason)),
        }
    }

    fn current(&self, id: &str) -> NoteResult<NoteFile> {
        if !is_note_id(id) {
            return Err(NoteError::NotFound);
        }
        self.expect_note(&note_file(id), id)
    }

    /// The numbers of the kept versions before this one, oldest first.
    fn kept_versions(&self, note: &CodeNote) -> NoteResult<Vec<u32>> {
        let folder = format!("versions/{}", note.id);
        // Asked about a file in it, so the folder itself is looked at too.
        if self.is_behind_link(&version_file(&note.id, 1)) {
            return Err(self.unreadable_error(&folder, "it is behind a link"));
        }
        let entries = match fs::read_dir(self.path(&folder)) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut versions = Vec::new();
        for entry in entries {
            let name = entry?.file_name().to_string_lossy().to_string();
            versions.extend(
                name.strip_suffix(".md")
                    .and_then(|number| number.parse::<u32>().ok())
                    .filter(|number| *number < note.version),
            );
        }
        versions.sort_unstable();
        Ok(versions)
    }

    /// `write_replacing` follows a link, so one is refused before.
    fn write(&self, file: &str, content: &str) -> NoteResult<()> {
        let path = self.path(file);
        if self.is_behind_link(file) || is_link(&path) {
            return Err(self.unreadable_error(file, "it is a link"));
        }
        Ok(write_replacing(&path, content.as_bytes())?)
    }

    /// The note itself goes last, so a crash leaves nothing without its note. A
    /// linked folder is left alone, because its files are not the store's.
    fn remove(&self, id: &str) -> NoteResult<()> {
        let held_file = held_file(id);
        if !self.is_behind_link(&held_file) {
            ignore_missing(fs::remove_file(self.path(&held_file)))?;
        }
        let versions = format!("versions/{id}");
        if !self.is_behind_link(&versions) {
            ignore_missing(fs::remove_dir_all(self.path(&versions)))?;
        }
        ignore_missing(fs::remove_file(self.path(&note_file(id))))
    }
}

fn note_file(id: &str) -> String {
    format!("{id}.md")
}

fn held_file(id: &str) -> String {
    format!("held/{id}.md")
}

fn version_file(id: &str, version: u32) -> String {
    format!("versions/{id}/{version}.md")
}

fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink())
}

fn ignore_missing(result: std::io::Result<()>) -> NoteResult<()> {
    match result {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// Short, since the model and the user see it.
fn new_note_id() -> String {
    format!("n_{}", &sha256_hex(create_id("note").as_bytes())[..8])
}

/// The id becomes a file name, so its shape is checked wherever one comes in.
fn is_note_id(id: &str) -> bool {
    id.strip_prefix("n_").is_some_and(|rest| {
        (1..=64).contains(&rest.len())
            && rest
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    })
}

fn into_note(new: NewNote, id: String, version: u32, created_at_ms: u128) -> CodeNote {
    let checked = new.steps.iter().map(|step| step.checked_at_ms).max();
    CodeNote {
        id,
        version,
        title: new.title,
        summary: new.summary,
        checked_at_ms: checked.unwrap_or_default().max(created_at_ms),
        steps: new.steps,
        open_questions: new.open_questions,
        created_at_ms,
        branch: new.branch,
    }
}

fn from_note(note: CodeNote) -> NewNote {
    NewNote {
        title: note.title,
        summary: note.summary,
        steps: note.steps,
        open_questions: note.open_questions,
        branch: note.branch,
    }
}

pub(crate) fn is_same_repository(one: &NoteRepository, other: &NoteRepository) -> bool {
    one.project_key == other.project_key || one.repository_id == other.repository_id
}

pub(crate) fn repositories(steps: &[NoteStep]) -> Vec<&NoteRepository> {
    let mut found: Vec<&NoteRepository> = Vec::new();
    for step in steps {
        if let NotePlace::Lines { repository, .. } = &step.place
            && !found.contains(&repository)
        {
            found.push(repository);
        }
    }
    found
}

fn is_in(steps: &[NoteStep], repository: &NoteRepository) -> bool {
    repositories(steps)
        .into_iter()
        .any(|found| is_same_repository(found, repository))
}

// What is refused

fn check_texts(
    scanner: &SecretScanner,
    mut new: NewNote,
) -> std::result::Result<NewNote, NoteRefusal> {
    if new.steps.is_empty() || new.steps.len() > NOTE_MAX_STEPS {
        return Err(NoteRefusal::StepCount);
    }
    new.title = check_text("title", &new.title, NOTE_TITLE_MAX_CHARS, one_line)?;
    new.summary = check_text("summary", &new.summary, NOTE_SUMMARY_MAX_CHARS, tidy_lines)?;
    for (index, step) in new.steps.iter_mut().enumerate() {
        let field = format!("step {}", index + 1);
        step.text = check_text(&field, &step.text, NOTE_STEP_MAX_CHARS, tidy_lines)?;
        step.hands_on = match step.hands_on.take().filter(|text| !text.trim().is_empty()) {
            Some(text) => Some(check_text(
                &format!("{field} hands_on"),
                &text,
                NOTE_STEP_MAX_CHARS,
                one_line,
            )?),
            None => None,
        };
        if let NotePlace::Outside { described } = &mut step.place {
            *described = check_text(
                &format!("{field} outside"),
                described,
                NOTE_STEP_MAX_CHARS,
                one_line,
            )?;
        }
    }
    new.open_questions
        .retain(|question| !question.trim().is_empty());
    if new.open_questions.len() > NOTE_MAX_OPEN_QUESTIONS {
        return Err(NoteRefusal::TooLong {
            field: "open questions".to_string(),
            limit: NOTE_MAX_OPEN_QUESTIONS,
        });
    }
    for (index, question) in new.open_questions.iter_mut().enumerate() {
        let field = format!("open question {}", index + 1);
        *question = check_text(&field, question, NOTE_STEP_MAX_CHARS, one_line)?;
    }
    // The body as a whole, so a key spread over two texts is found as well.
    let mut texts = vec![render_body(
        &new.title,
        &new.summary,
        &new.steps,
        &new.open_questions,
    )];
    texts.extend(new.branch.clone());
    for step in &new.steps {
        match &step.place {
            NotePlace::Lines {
                repository, path, ..
            } => texts.extend([path.clone(), repository.name.clone()]),
            NotePlace::Outside { described } => texts.push(described.clone()),
        }
    }
    if texts.iter().any(|text| scanner.contains_secrets(text)) {
        return Err(NoteRefusal::Secret);
    }
    Ok(new)
}

fn check_text(
    field: &str,
    text: &str,
    limit: usize,
    tidy: fn(&str) -> String,
) -> std::result::Result<String, NoteRefusal> {
    let field = || field.to_string();
    let tidied = tidy(text);
    if tidied.is_empty() {
        return Err(NoteRefusal::Empty { field: field() });
    }
    if tidied.chars().count() > limit {
        return Err(NoteRefusal::TooLong {
            field: field(),
            limit,
        });
    }
    // The text as it was given, since tidying can join its lines.
    if holds_instruction(text) {
        return Err(NoteRefusal::InstructionShaped { field: field() });
    }
    Ok(tidied)
}

/// `is_instruction_shaped` looks at how a statement begins, so each sentence and
/// each line is asked about, without the Markdown around it. The whole text is
/// asked about too, for a phrase that runs over a line's end.
fn holds_instruction(text: &str) -> bool {
    let plain: String = text
        .chars()
        .filter(|character| !matches!(character, '*' | '_' | '`' | '"'))
        .collect();
    if is_instruction_shaped(&plain) {
        return true;
    }
    plain.split(['\n', '\r']).any(|line| {
        let mut start = 0;
        let ends = line.char_indices().filter_map(|(index, character)| {
            let next = index + character.len_utf8();
            (matches!(character, '.' | '!' | '?' | ';' | ':')
                && line[next..].starts_with(char::is_whitespace))
            .then_some(next)
        });
        ends.chain([line.len()]).any(|end| {
            let sentence = &line[start..end];
            start = end;
            is_instruction_shaped(
                sentence.trim_start_matches(|character: char| !character.is_alphabetic()),
            )
        })
    })
}

pub(crate) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn tidy_lines(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .split('\n')
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

// The file

const FILE_SCHEMA: u64 = 1;
/// Many times what the limits allow, so an edit by hand has room.
const FILE_MAX_BYTES: u64 = 1024 * 1024;
const FENCE: &str = "---";
const HANDS_ON: &str = "Hands on:";
const OPEN_QUESTIONS: &str = "Open questions";

enum Loaded {
    Missing,
    /// The reason, which quotes nothing from the file.
    Broken(String),
    Note(Box<NoteFile>),
}

/// A note with what its file holds beside it.
struct NoteFile {
    note: CodeNote,
    /// The highest version number given so far.
    last_version: u32,
    /// Of the body as Damaian wrote it (D14).
    body_hash: String,
    body: String,
    content: String,
}

impl NoteFile {
    fn edited_by_user(&self) -> bool {
        body_hash(&self.note) != self.body_hash
    }

    fn next_version(&self) -> u32 {
        self.last_version.max(self.note.version).saturating_add(1)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Head {
    schema: u64,
    id: String,
    version: u32,
    last_version: u32,
    created_at_ms: u128,
    checked_at_ms: u128,
    branch: Option<String>,
    repositories: Vec<NoteRepository>,
    /// One for each step, in order.
    places: Vec<HeadPlace>,
    body_hash: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HeadPlace {
    sure: bool,
    checked_at_ms: u128,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lines: Option<HeadLines>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    outside: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HeadLines {
    /// Its position in the head's `repositories`, from 0.
    repository: usize,
    path: String,
    start: u32,
    end: u32,
    hash: String,
    protected: bool,
}

/// `None` when there is no file. A link is not followed, and nothing that is not
/// a plain file is read.
fn read_text(path: &Path) -> std::result::Result<Option<String>, &'static str> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path);
    let file = match file {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) if error.raw_os_error() == Some(libc::ELOOP) => return Err("it is a link"),
        Err(_) => return Err("it cannot be opened"),
    };
    if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Err("it is not a file");
    }
    let mut bytes = Vec::new();
    if file
        .take(FILE_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return Err("it cannot be read");
    }
    if bytes.len() as u64 > FILE_MAX_BYTES {
        return Err("it is too large");
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| "it is not text")
}

fn body_hash(note: &CodeNote) -> String {
    sha256(render_body(
        &note.title,
        &note.summary,
        &note.steps,
        &note.open_questions,
    ))
}

fn render_file(note: &CodeNote, last_version: u32) -> String {
    let body = render_body(
        &note.title,
        &note.summary,
        &note.steps,
        &note.open_questions,
    );
    render_parts(note, last_version, &sha256(&body), &format!("\n{body}"))
}

fn render_parts(note: &CodeNote, last_version: u32, body_hash: &str, body: &str) -> String {
    let repositories: Vec<NoteRepository> =
        repositories(&note.steps).into_iter().cloned().collect();
    let places = note
        .steps
        .iter()
        .map(|step| {
            let (lines, outside) = match &step.place {
                NotePlace::Lines {
                    repository,
                    path,
                    start,
                    end,
                    hash,
                    protected,
                } => (
                    Some(HeadLines {
                        repository: repositories
                            .iter()
                            .position(|listed| listed == repository)
                            .expect("every repository of a step is listed"),
                        path: path.clone(),
                        start: *start,
                        end: *end,
                        hash: hash.clone(),
                        protected: *protected,
                    }),
                    None,
                ),
                NotePlace::Outside { described } => (None, Some(described.clone())),
            };
            HeadPlace {
                sure: step.sure,
                checked_at_ms: step.checked_at_ms,
                lines,
                outside,
            }
        })
        .collect();
    let head = serde_json::to_string_pretty(&Head {
        schema: FILE_SCHEMA,
        id: note.id.clone(),
        version: note.version,
        last_version,
        created_at_ms: note.created_at_ms,
        checked_at_ms: note.checked_at_ms,
        branch: note.branch.clone(),
        repositories,
        places,
        body_hash: body_hash.to_string(),
    })
    .expect("a head has only texts, numbers and lists");
    format!("{FENCE}\n{head}\n{FENCE}\n{body}")
}

fn render_body(
    title: &str,
    summary: &str,
    steps: &[NoteStep],
    open_questions: &[String],
) -> String {
    let mut body = format!("# {title}\n\n{}\n", escape(summary));
    for (index, step) in steps.iter().enumerate() {
        body.push_str(&format!("\n## {}\n\n{}\n", index + 1, escape(&step.text)));
        if let Some(hands_on) = &step.hands_on {
            body.push_str(&format!("\n{HANDS_ON} {hands_on}\n"));
        }
    }
    if !open_questions.is_empty() {
        body.push_str(&format!("\n## {OPEN_QUESTIONS}\n\n"));
        for question in open_questions {
            body.push_str(&format!("- {question}\n"));
        }
    }
    body
}

/// A line of a text that would read as part of the layout.
fn needs_escape(line: &str) -> bool {
    line.starts_with(['#', '\\']) || line.starts_with(HANDS_ON)
}

fn escape(text: &str) -> String {
    text.split('\n')
        .map(|line| {
            if needs_escape(line) {
                format!("\\{line}")
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn unescape(line: &str) -> &str {
    line.strip_prefix('\\')
        .filter(|rest| needs_escape(rest))
        .unwrap_or(line)
}

fn parse_file(content: String) -> std::result::Result<NoteFile, &'static str> {
    const HEAD: &str = "its head cannot be read";
    // An editor may change the line ends or add a byte order mark.
    let content = content.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let (head, body) = content
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .ok_or(HEAD)?;
    let head: serde_json::Value = serde_json::from_str(head).map_err(|_| HEAD)?;
    match head.get("schema").and_then(serde_json::Value::as_u64) {
        Some(FILE_SCHEMA) => {}
        Some(_) => return Err("another version of Damaian wrote it"),
        None => return Err(HEAD),
    }
    let head: Head = serde_json::from_value(head).map_err(|_| HEAD)?;
    let texts = parse_body(body)?;
    if texts.steps.len() != head.places.len() {
        return Err("its steps do not match its head");
    }
    let mut steps = Vec::new();
    for ((text, hands_on), place) in texts.steps.into_iter().zip(head.places) {
        steps.push(NoteStep {
            text,
            hands_on,
            sure: place.sure,
            checked_at_ms: place.checked_at_ms,
            place: match (place.lines, place.outside) {
                (Some(lines), None) => NotePlace::Lines {
                    repository: head
                        .repositories
                        .get(lines.repository)
                        .cloned()
                        .ok_or(HEAD)?,
                    path: lines.path,
                    start: lines.start,
                    end: lines.end,
                    hash: lines.hash,
                    protected: lines.protected,
                },
                (None, Some(described)) => NotePlace::Outside { described },
                _ => return Err(HEAD),
            },
        });
    }
    Ok(NoteFile {
        note: CodeNote {
            id: head.id,
            version: head.version,
            title: texts.title,
            summary: texts.summary,
            steps,
            open_questions: texts.open_questions,
            created_at_ms: head.created_at_ms,
            checked_at_ms: head.checked_at_ms,
            branch: head.branch,
        },
        last_version: head.last_version,
        body_hash: head.body_hash,
        body: body.to_string(),
        content,
    })
}

struct BodyTexts {
    title: String,
    summary: String,
    steps: Vec<(String, Option<String>)>,
    open_questions: Vec<String>,
}

/// Reads the body with whatever texts a person left in it. Only the headings must
/// be as Damaian wrote them, since each step belongs to a place in the head.
fn parse_body(body: &str) -> std::result::Result<BodyTexts, &'static str> {
    let mut lines = body.trim_start().split('\n').map(str::trim_end);
    let title = lines
        .next()
        .and_then(|line| line.strip_prefix('#'))
        .filter(|title| title.is_empty() || title.starts_with(' '))
        .ok_or("its title is missing")?;

    // The summary, then one section for each heading of a step.
    let mut sections: Vec<Vec<&str>> = vec![Vec::new()];
    let mut questions: Option<Vec<&str>> = None;
    for line in lines {
        let heading = line.strip_prefix("## ").map(str::trim);
        if heading == Some(OPEN_QUESTIONS) && questions.is_none() {
            questions = Some(Vec::new());
        } else if let Some(number) = heading.and_then(|text| text.parse::<usize>().ok()) {
            if number != sections.len() || questions.is_some() {
                return Err("its steps are not numbered in order");
            }
            sections.push(Vec::new());
        } else if let Some(questions) = &mut questions {
            questions.push(line);
        } else {
            sections
                .last_mut()
                .expect("the summary is always there")
                .push(line);
        }
    }

    let mut sections = sections.into_iter();
    let summary = join_text(sections.next().unwrap_or_default());
    let steps = sections
        .map(|mut lines| {
            let hands_on = lines
                .iter()
                .position(|line| line.starts_with(HANDS_ON))
                .map(|index| one_line(&lines.remove(index)[HANDS_ON.len()..]))
                .filter(|text| !text.is_empty());
            (join_text(lines), hands_on)
        })
        .collect();

    let mut open_questions: Vec<String> = Vec::new();
    for line in questions.unwrap_or_default() {
        match (line.strip_prefix('-'), open_questions.last_mut()) {
            (Some(question), _) => open_questions.push(one_line(question)),
            (None, Some(question)) => *question = one_line(&format!("{question} {line}")),
            (None, None) => open_questions.push(one_line(line)),
        }
    }
    open_questions.retain(|question| !question.is_empty());
    Ok(BodyTexts {
        title: one_line(title),
        summary,
        steps,
        open_questions,
    })
}

fn join_text(lines: Vec<&str>) -> String {
    let lines: Vec<&str> = lines.into_iter().map(unescape).collect();
    lines.join("\n").trim().to_string()
}

// Places

/// Whether a place may be used, as [`OpenRepositories::protections`] found it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceProtection {
    pub repository: NoteRepository,
    pub path: String,
    pub protected: bool,
}

/// What [`CodeNoteStore::record_check`] stores.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NoteCheck {
    /// The steps that were checked, counted from 0. They get `checked_at_ms`.
    pub steps: Vec<usize>,
    pub checked_at_ms: u128,
    /// `None` keeps the stored one.
    pub branch: Option<String>,
    pub protections: Vec<PlaceProtection>,
}

/// What protects a file beside the restricted patterns, which the
/// [`GitService`] of [`OpenRepositories`] brings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtectionRules<'a> {
    /// `Config::ignore_patterns`. Empty means the default ones, as for the index.
    pub ignore_patterns: &'a [String],
    /// The paths that the session is restricted to (spec 27), as
    /// `ContextManager::normalise_restriction` returns them.
    pub restriction: Option<&'a [String]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceState {
    /// Where the lines are now.
    Unchanged {
        start: u32,
        end: u32,
    },
    Changed,
    /// The file is gone, or a link that leads out of the opened folder is there.
    Missing,
    /// The place is outside the opened folder.
    NotChecked,
    /// The deadline came first.
    NotCheckedYet,
}

/// The repositories of an opened folder: the ones below it, or the one that it
/// is in.
///
/// Making one asks Git nothing. The keys are worked out when a place or a note is
/// first compared, and are then kept for the life of the process, because the
/// shell makes a new engine for each request (D13).
#[derive(Debug, Clone)]
pub struct OpenRepositories {
    root: PathBuf,
    subprojects: Vec<PathBuf>,
    git: GitService,
}

/// Where a place is in the opened folder.
enum Located {
    File {
        path: PathBuf,
        /// From the opened folder: as the place names it, and where that leads.
        named: String,
        resolved: String,
    },
    /// Its path cannot be followed without leaving the opened folder.
    LeadsOutside { named: String },
}

impl OpenRepositories {
    pub fn resolve(root: impl AsRef<Path>, map: &RepositoryMap, git: &GitService) -> Result<Self> {
        let root = git.path_policy().canonical_root(root)?;
        let subprojects = map
            .subprojects()
            .into_iter()
            .map(|project| root.join(&project.path))
            .collect();
        Ok(Self {
            root,
            subprojects,
            git: git.clone(),
        })
    }

    /// The place of `lines` in a file of the opened folder. A file that is ignored
    /// is not refused here: ask [`Self::protections`] or [`Self::withholds`].
    pub fn place(&self, path_in_opened_folder: &str, lines: LineRange) -> Result<NotePlace> {
        let refuse = |reason: String| Err(ClientError::InvalidInput(reason));
        let policy = self.git.path_policy();
        let target = policy.resolve_existing(&self.root, path_in_opened_folder, false)?;
        policy.assert_not_restricted(&target.relative_path, false)?;
        let count = lines.end.saturating_sub(lines.start).saturating_add(1);
        if lines.start == 0 || lines.end < lines.start || count > NOTE_PLACE_MAX_LINES {
            return refuse(format!(
                "A place has 1 to {NOTE_PLACE_MAX_LINES} lines, counted from 1."
            ));
        }
        let Some(content) = read_source(&target.absolute_path)? else {
            return refuse(format!("{} is not a file.", target.relative_path));
        };
        let all = trimmed_lines(&content);
        let Some(named) = all.get(lines.start - 1..lines.end) else {
            return refuse(format!("{} has {} lines.", target.relative_path, all.len()));
        };
        if !named
            .iter()
            .any(|line| line.contains(char::is_alphanumeric))
        {
            return refuse("These lines hold no letter or digit, so they show nothing.".into());
        }

        // The repository furthest down that holds the file.
        let top = self
            .tops()?
            .into_iter()
            .filter(|top| target.absolute_path.starts_with(top))
            .max_by_key(|top| top.components().count())
            .unwrap_or_else(|| self.root.clone());
        let Some(path) = target
            .absolute_path
            .strip_prefix(&top)
            .ok()
            .and_then(Path::to_str)
        else {
            return refuse("The file's name is not text.".into());
        };
        let line_number = |number: usize| {
            u32::try_from(number)
                .map_err(|_| ClientError::InvalidInput("The file has too many lines.".into()))
        };
        Ok(NotePlace::Lines {
            repository: self.repository(&top)?,
            path: path.to_string(),
            start: line_number(lines.start)?,
            end: line_number(lines.end)?,
            hash: lines_hash(named),
            protected: false,
        })
    }

    /// `None` when its repository is not open, the path lies above the opened
    /// folder, or it cannot be followed without leaving that folder. The file
    /// itself may be gone.
    pub fn locate(&self, place: &NotePlace) -> Option<PathBuf> {
        match self.find(place)? {
            Located::File { path, .. } => Some(path),
            Located::LeadsOutside { .. } => None,
        }
    }

    pub fn holds_any_of(&self, note: &CodeNote) -> bool {
        repositories(&note.steps)
            .into_iter()
            .any(|repository| !self.matching_tops(repository).is_empty())
    }

    /// The names of the note's repositories that are not in the opened folder.
    pub fn closed_repositories_of(&self, note: &CodeNote) -> Vec<String> {
        repositories(&note.steps)
            .into_iter()
            .filter(|repository| self.matching_tops(repository).is_empty())
            .map(|repository| repository.name.clone())
            .collect()
    }

    /// Whether the note must be left out, because one of its places is restricted,
    /// ignored or not among the paths of the session. For a place that is not
    /// open, the stored result of the last check counts. A held version is a note
    /// of its own: ask for it too.
    pub fn withholds(&self, note: &CodeNote, rules: &ProtectionRules<'_>) -> bool {
        note.steps.iter().any(|step| {
            let NotePlace::Lines { protected, .. } = &step.place else {
                return false;
            };
            let Some(located) = self.find(&step.place) else {
                return *protected;
            };
            let (Located::File {
                resolved: shown, ..
            }
            | Located::LeadsOutside { named: shown }) = &located;
            rules.restriction.is_some_and(|paths| {
                !paths
                    .iter()
                    .any(|selected| restriction_admits(shown, selected))
            }) || self
                .is_protected(&located, rules.ignore_patterns)
                .unwrap_or(*protected)
        })
    }

    /// What to store for the places that are open now. The restriction of a
    /// session is not part of it, since it says nothing about other sessions.
    pub fn protections(
        &self,
        note: &CodeNote,
        rules: &ProtectionRules<'_>,
    ) -> Vec<PlaceProtection> {
        note.steps
            .iter()
            .filter_map(|step| {
                let NotePlace::Lines {
                    repository, path, ..
                } = &step.place
                else {
                    return None;
                };
                Some(PlaceProtection {
                    repository: repository.clone(),
                    path: path.clone(),
                    protected: self
                        .is_protected(&self.find(&step.place)?, rules.ignore_patterns)?,
                })
            })
            .collect()
    }

    /// `None` when it cannot be told, so the last result stays.
    fn is_protected(&self, located: &Located, ignore_patterns: &[String]) -> Option<bool> {
        let is_restricted = |path: &str| self.git.path_policy().is_restricted(path, false);
        match located {
            Located::File {
                named, resolved, ..
            } => {
                let is_protected = |path: &String| {
                    is_restricted(path)
                        || is_ignored_in_repository(&self.root, ignore_patterns, path)
                };
                // Without a link the two are the same, and asking costs reads.
                Some(is_protected(named) || (resolved != named && is_protected(resolved)))
            }
            // Its `.gitignore` files could be outside the folder too.
            Located::LeadsOutside { named } => is_restricted(named).then_some(true),
        }
    }

    /// The copy of the place that counts. Several clones can be open: then it is
    /// the first by path whose lines are unchanged, else the first.
    fn find(&self, place: &NotePlace) -> Option<Located> {
        let mut copies = self.copies(place);
        if copies.len() > 1 {
            let unchanged = copies.iter().position(|copy| {
                matches!(copy_state(place, copy, None), PlaceState::Unchanged { .. })
            });
            return Some(copies.swap_remove(unchanged.unwrap_or(0)));
        }
        copies.pop()
    }

    fn copies(&self, place: &NotePlace) -> Vec<Located> {
        let NotePlace::Lines {
            repository, path, ..
        } = place
        else {
            return Vec::new();
        };
        // The head can be edited by hand, so the path is not trusted.
        let path = Path::new(path);
        if path.as_os_str().is_empty()
            || !path
                .components()
                .all(|component| matches!(component, Component::Normal(_)))
        {
            return Vec::new();
        }
        self.matching_tops(repository)
            .into_iter()
            .filter_map(|top| self.locate_file(&top.join(path)))
            .collect()
    }

    /// `None` when it lies above the opened folder.
    fn locate_file(&self, path: &Path) -> Option<Located> {
        let named = path.strip_prefix(&self.root).ok()?;
        let named = named.to_string_lossy().to_string();
        // This also resolves the folders above a file that is gone.
        let resolved = self.git.path_policy().resolve_for_write(&self.root, path);
        Some(match resolved {
            Ok(target) => Located::File {
                path: target.absolute_path,
                resolved: target.relative_path,
                named,
            },
            Err(_) => Located::LeadsOutside { named },
        })
    }

    /// The top levels of the repositories that are `wanted`, by path. One whose
    /// key Git does not give is known by its path alone.
    fn matching_tops(&self, wanted: &NoteRepository) -> Vec<PathBuf> {
        let mut tops = self.tops().unwrap_or_default();
        tops.retain(|top| {
            repository_id_for_root(top) == wanted.repository_id
                || self
                    .repository(top)
                    .is_ok_and(|open| is_same_repository(&open, wanted))
        });
        tops
    }

    /// By path. A parent that is not in Git counts as one, for its own files.
    fn tops(&self) -> Result<Vec<PathBuf>> {
        if self.subprojects.is_empty() {
            return Ok(vec![self.top_level()?]);
        }
        let mut tops = self.subprojects.clone();
        tops.push(self.root.clone());
        tops.sort();
        Ok(tops)
    }

    fn top_level(&self) -> Result<PathBuf> {
        once_per_process(&TOP_LEVELS, &self.root, || {
            let top = self.git.top_level(&self.root)?;
            Ok(top
                .and_then(|top| fs::canonicalize(top).ok())
                .filter(|top| self.root.starts_with(top))
                .unwrap_or_else(|| self.root.clone()))
        })
    }

    fn repository(&self, top: &Path) -> Result<NoteRepository> {
        once_per_process(&REPOSITORIES, top, || {
            let identity = ProjectIdentity::resolve_for_root(top, &self.git)?;
            let name = top.file_name().unwrap_or(top.as_os_str());
            Ok(NoteRepository {
                project_key: identity.key,
                repository_id: identity.repository_id,
                name: name.to_string_lossy().to_string(),
            })
        })
    }
}

/// By path, and by the folder's own number on the disk: another repository that
/// takes the same path later must not get the key of the first.
type PerFolder<T> = OnceLock<Mutex<HashMap<(PathBuf, u64), T>>>;

static TOP_LEVELS: PerFolder<PathBuf> = OnceLock::new();
static REPOSITORIES: PerFolder<NoteRepository> = OnceLock::new();

fn once_per_process<T: Clone>(
    kept: &PerFolder<T>,
    folder: &Path,
    work_out: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let number = fs::metadata(folder.join(".git"))
        .or_else(|_| fs::metadata(folder))
        .map(|metadata| metadata.ino())
        .unwrap_or_default();
    let key = (folder.to_path_buf(), number);
    let kept = kept.get_or_init(Mutex::default);
    let lock = || kept.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = lock().get(&key) {
        return Ok(known.clone());
    }
    // Not under the lock, since Git can take its time.
    let value = work_out()?;
    lock().insert(key, value.clone());
    Ok(value)
}

/// Compares a place with the code as it is now. With a `deadline`, a place it did
/// not get to is [`PlaceState::NotCheckedYet`].
pub fn check_place(
    place: &NotePlace,
    repositories: &OpenRepositories,
    deadline: Option<Instant>,
) -> PlaceState {
    check_copies(place, repositories, deadline, copy_state)
}

/// [`check_place`] for the index of the context, which is made for each message:
/// an earlier state counts while the file has the same size and time.
pub(crate) fn check_place_again(
    place: &NotePlace,
    repositories: &OpenRepositories,
    deadline: Option<Instant>,
) -> PlaceState {
    check_copies(place, repositories, deadline, known_copy_state)
}

fn check_copies(
    place: &NotePlace,
    repositories: &OpenRepositories,
    deadline: Option<Instant>,
    copy_state: impl Fn(&NotePlace, &Located, Option<Instant>) -> PlaceState,
) -> PlaceState {
    if matches!(place, NotePlace::Outside { .. }) {
        return PlaceState::NotChecked;
    }
    if is_over(deadline) {
        return PlaceState::NotCheckedYet;
    }
    let mut first = None;
    for copy in repositories.copies(place) {
        match copy_state(place, &copy, deadline) {
            state @ (PlaceState::Unchanged { .. } | PlaceState::NotCheckedYet) => return state,
            state => first = first.or(Some(state)),
        }
    }
    first.unwrap_or(PlaceState::NotChecked)
}

/// The file, the lines and their hash.
type CheckedLines = (PathBuf, u32, u32, String);
type FileStamp = (u64, SystemTime);

static KNOWN_STATES: OnceLock<Mutex<HashMap<CheckedLines, (FileStamp, PlaceState)>>> =
    OnceLock::new();
/// More than the 200 notes of one repository with 20 steps each. Beyond it, all
/// are forgotten and found again.
const KNOWN_STATES_MAX: usize = 10_000;

fn known_copy_state(place: &NotePlace, copy: &Located, deadline: Option<Instant>) -> PlaceState {
    let (
        NotePlace::Lines {
            start, end, hash, ..
        },
        Located::File { path, .. },
    ) = (place, copy)
    else {
        return copy_state(place, copy, deadline);
    };
    // Before the lines are read, so a change in between is seen the next time.
    let stamp =
        fs::symlink_metadata(path).and_then(|metadata| Ok((metadata.len(), metadata.modified()?)));
    let Ok(stamp) = stamp else {
        return copy_state(place, copy, deadline);
    };
    let key = (path.clone(), *start, *end, hash.clone());
    let known = KNOWN_STATES.get_or_init(Mutex::default);
    let lock = || known.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((seen, state)) = lock().get(&key)
        && *seen == stamp
    {
        return *state;
    }
    let state = copy_state(place, copy, deadline);
    if state != PlaceState::NotCheckedYet {
        let mut known = lock();
        if known.len() >= KNOWN_STATES_MAX {
            known.clear();
        }
        known.insert(key, (stamp, state));
    }
    state
}

fn copy_state(place: &NotePlace, copy: &Located, deadline: Option<Instant>) -> PlaceState {
    let NotePlace::Lines {
        start, end, hash, ..
    } = place
    else {
        return PlaceState::NotChecked;
    };
    let Located::File { path, .. } = copy else {
        return PlaceState::Missing;
    };
    match read_source(path) {
        Ok(Some(content)) => find_lines(&trimmed_lines(&content), *start, *end, hash, deadline),
        Ok(None) => PlaceState::Missing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => PlaceState::Missing,
        // It is there, but nothing shows that it is the same.
        Err(_) => PlaceState::Changed,
    }
}

/// Looks for the same number of lines with the same hash, from the old place
/// outwards, so the nearest is found first.
fn find_lines(
    lines: &[&str],
    start: u32,
    end: u32,
    hash: &str,
    deadline: Option<Instant>,
) -> PlaceState {
    // The numbers come from a head that can be edited by hand.
    if start == 0 || end < start || (end - start) as usize >= NOTE_PLACE_MAX_LINES {
        return PlaceState::Changed;
    }
    let count = (end - start) as usize + 1;
    let Some(last) = lines.len().checked_sub(count) else {
        return PlaceState::Changed;
    };
    let old = start as usize - 1;
    for distance in old.saturating_sub(last)..=old.max(last) {
        if is_over(deadline) {
            return PlaceState::NotCheckedYet;
        }
        let before = old.checked_sub(distance);
        let after = (distance > 0).then(|| old + distance);
        for first in [before, after].into_iter().flatten() {
            if first <= last && lines_hash(&lines[first..first + count]) == hash {
                return match (u32::try_from(first + 1), u32::try_from(first + count)) {
                    (Ok(start), Ok(end)) => PlaceState::Unchanged { start, end },
                    _ => PlaceState::Changed,
                };
            }
        }
    }
    PlaceState::Changed
}

fn is_over(deadline: Option<Instant>) -> bool {
    deadline.is_some_and(|deadline| Instant::now() >= deadline)
}

/// `None` when it is not a plain file. The path is resolved already, so a link
/// that is there now was put there since and is not followed.
fn read_source(path: &Path) -> std::io::Result<Option<String>> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

/// Without the white space at the line ends, which the hash leaves out.
fn trimmed_lines(content: &str) -> Vec<&str> {
    content.lines().map(str::trim_end).collect()
}

fn lines_hash(lines: &[&str]) -> String {
    sha256(lines.join("\n"))
}

/// Whether the last check found one of its places restricted or ignored.
pub(crate) fn has_protected_place(note: &CodeNote) -> bool {
    note.steps.iter().any(|step| {
        matches!(
            step.place,
            NotePlace::Lines {
                protected: true,
                ..
            }
        )
    })
}

/// Whether anything changed. One place can be found more than once, in different
/// clones, and is protected when any of them is.
pub(crate) fn set_protection(note: &mut CodeNote, found: &[PlaceProtection]) -> bool {
    let mut changed = false;
    for step in &mut note.steps {
        let NotePlace::Lines {
            repository,
            path,
            protected,
            ..
        } = &mut step.place
        else {
            continue;
        };
        let now = found
            .iter()
            .filter(|found| {
                found.path == *path && is_same_repository(&found.repository, repository)
            })
            .map(|found| found.protected)
            .reduce(|one, other| one || other);
        if let Some(now) = now
            && *protected != now
        {
            *protected = now;
            changed = true;
        }
    }
    changed
}
