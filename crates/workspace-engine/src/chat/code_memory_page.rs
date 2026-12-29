//! Settings › Memory: all notes about the selected project, and what the user
//! does with them there (spec 124, Task 7).
//!
//! No session is involved, so its restriction does not count. A note of another
//! project and one that is withheld can be neither read nor changed here, and
//! both answer like one that does not exist.

use super::code_memory::{NotesHere, UsableNote, age, describe_states, has_changed};
use super::code_memory_view::store_failed;
use super::*;
use crate::code_notes::{
    NoteError, NoteRefusal, NoteResult, NoteTexts, PlaceState, SeenNote, StoredNote,
    check_place_again, repositories,
};
use serde::Serialize;
use std::time::{Duration, Instant};

/// What checking the steps may take for the whole page.
const PAGE_CHECK_TIME: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeMemoryPage {
    /// The one checked last comes first.
    pub notes: Vec<CodeNoteRow>,
    /// How many notes of this project may not be used now, since they name a file
    /// that is restricted or ignored.
    pub withheld: usize,
    /// Of all projects, since nobody can tell which one such a file belongs to.
    pub unreadable: Vec<UnreadableCodeNote>,
    pub deletable: DeletableCodeNotes,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeNoteRow {
    pub id: String,
    pub title: String,
    pub repositories: Vec<String>,
    /// Those of them that are not in the opened folder.
    pub also_in: Vec<String>,
    pub age: String,
    /// Such as "1 of 4 steps changed".
    pub state: String,
    pub has_changed: bool,
    pub edited_by_user: bool,
    /// Whether a newer version of Damaian's waits beside the user's.
    pub has_newer: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnreadableCodeNote {
    /// Relative to the notes folder.
    pub file: String,
    pub reason: String,
}

/// What "Delete all" removes. The question names these numbers, and the token
/// makes sure that the answer is about the same notes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeletableCodeNotes {
    pub count: usize,
    pub also_elsewhere: usize,
    pub token: String,
}

/// What an edit, a deletion or a choice came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeNoteChange {
    Done,
    /// It is not what the user saw any more, so nothing was changed.
    ChangedSince,
    /// There is no such note for this project.
    Gone,
    Refused(NoteRefusal),
}

impl NotesHere {
    fn row(&self, usable: &UsableNote, now_ms: u128, deadline: Instant) -> CodeNoteRow {
        let note = &usable.note;
        let states: Vec<PlaceState> = note
            .steps
            .iter()
            .map(|step| check_place_again(&step.place, &self.repositories, Some(deadline)))
            .collect();
        CodeNoteRow {
            id: note.id.clone(),
            title: note.title.clone(),
            repositories: repositories(&note.steps)
                .into_iter()
                .map(|repository| repository.name.clone())
                .collect(),
            also_in: self.repositories.closed_repositories_of(note),
            age: age(note, now_ms),
            state: describe_states(&states),
            has_changed: states.iter().any(has_changed),
            edited_by_user: usable.edited_by_user,
            has_newer: usable.held.is_some(),
        }
    }
}

/// The same for the same notes with the same texts, and for nothing else.
fn token_of(notes: &[UsableNote]) -> String {
    let mut seen: Vec<String> = notes
        .iter()
        .map(|usable| {
            let held = usable.held.as_ref().map(|held| held.seen());
            format!("{} {:?} {held:?}", usable.note.id, usable.note.seen())
        })
        .collect();
    seen.sort();
    crate::hash::sha256(seen.join("\n"))
}

fn outcome<T>(result: NoteResult<T>) -> Result<CodeNoteChange> {
    match result {
        Ok(_) => Ok(CodeNoteChange::Done),
        Err(NoteError::Conflict { .. } | NoteError::NothingHeld) => {
            Ok(CodeNoteChange::ChangedSince)
        }
        Err(NoteError::NotFound) => Ok(CodeNoteChange::Gone),
        Err(NoteError::Refused(refusal)) => Ok(CodeNoteChange::Refused(refusal)),
        Err(error) => Err(store_failed(error)),
    }
}

impl ChatOrchestrator {
    /// Everything the page lists. It works with the switch off too, since the
    /// notes stay and are the user's.
    pub fn code_memory_page(&self, repository_root: &Path) -> Result<CodeMemoryPage> {
        let mut unreadable = Vec::new();
        let mut readable = Vec::new();
        for stored in self.code_note_store().list().map_err(store_failed)? {
            match stored {
                StoredNote::Unreadable { file, reason } => {
                    unreadable.push(UnreadableCodeNote { file, reason });
                }
                stored @ StoredNote::Readable { .. } => readable.push(stored),
            }
        }
        let mut withheld = 0;
        let mut notes = Vec::new();
        let mut rows = Vec::new();
        // Without a note the repositories are not asked for their keys (D13).
        if !readable.is_empty() {
            let here = self.notes_in(repository_root, None)?;
            for stored in readable {
                let StoredNote::Readable { note, .. } = &stored else {
                    continue;
                };
                if !here.repositories.holds_any_of(note) {
                    continue;
                }
                match here.usable(stored) {
                    Some(usable) => notes.push(usable),
                    None => withheld += 1,
                }
            }
            notes.sort_by_key(|usable| std::cmp::Reverse(usable.note.checked_at_ms));
            let (now, deadline) = (now_millis(), Instant::now() + PAGE_CHECK_TIME);
            rows = notes
                .iter()
                .map(|usable| here.row(usable, now, deadline))
                .collect();
        }
        let deletable = DeletableCodeNotes {
            count: rows.len(),
            also_elsewhere: rows.iter().filter(|row| !row.also_in.is_empty()).count(),
            token: token_of(&notes),
        };
        Ok(CodeMemoryPage {
            notes: rows,
            withheld,
            unreadable,
            deletable,
        })
    }

    /// A note as [`Self::view_code_note`] gives it, for the project alone.
    pub fn view_project_code_note(
        &self,
        repository_root: &Path,
        note_id: &str,
    ) -> Result<Option<CodeNoteView>> {
        Ok(self.notes_in(repository_root, None)?.view_note(note_id))
    }

    /// Writes the user's texts. The note counts as theirs afterwards.
    pub fn edit_code_note(
        &self,
        repository_root: &Path,
        note_id: &str,
        seen: &SeenNote,
        texts: NoteTexts,
    ) -> Result<CodeNoteChange> {
        self.change_code_note(repository_root, note_id, |notes| {
            notes.store.edit(note_id, seen, texts).map(drop)
        })
    }

    pub fn delete_code_note(
        &self,
        repository_root: &Path,
        note_id: &str,
        seen: &SeenNote,
    ) -> Result<CodeNoteChange> {
        self.change_code_note(repository_root, note_id, |notes| {
            notes.store.delete(note_id, seen)
        })
    }

    /// The user's choice between their version and the one held beside it.
    pub fn resolve_code_note(
        &self,
        repository_root: &Path,
        note_id: &str,
        seen_held: &SeenNote,
        use_new: bool,
    ) -> Result<CodeNoteChange> {
        self.change_code_note(repository_root, note_id, |notes| {
            // A held version can be withheld alone, and then it was not shown.
            if notes.get(note_id).is_ok_and(|usable| usable.held.is_none()) {
                return Err(NoteError::NothingHeld);
            }
            notes
                .store
                .resolve_held(note_id, seen_held, use_new)
                .map(drop)
        })
    }

    fn change_code_note(
        &self,
        repository_root: &Path,
        note_id: &str,
        change: impl FnOnce(&NotesHere) -> NoteResult<()>,
    ) -> Result<CodeNoteChange> {
        let notes = self.notes_in(repository_root, None)?;
        if notes.get(note_id).is_err() {
            return Ok(CodeNoteChange::Gone);
        }
        outcome(change(&notes))
    }

    /// Deletes the notes that `token` counted. `None` when they are not the same
    /// any more, and then nothing is deleted. One that changes while this runs
    /// is left alone, so fewer can be deleted than were counted.
    pub fn delete_all_code_notes(
        &self,
        repository_root: &Path,
        token: &str,
    ) -> Result<Option<usize>> {
        let notes = self.notes_in(repository_root, None)?;
        let usable = notes.list().map_err(ClientError::Io)?;
        if token_of(&usable) != token {
            return Ok(None);
        }
        let mut deleted = 0;
        for usable in usable {
            let result = notes.store.delete(&usable.note.id, &usable.note.seen());
            deleted += usize::from(outcome(result)? == CodeNoteChange::Done);
        }
        Ok(Some(deleted))
    }

    /// Where a file is that the page lists as unreadable. Any other name is
    /// refused, so this opens nothing else.
    pub fn unreadable_code_note(&self, file: &str) -> Result<PathBuf> {
        let store = self.code_note_store();
        let is_listed = store.list().map_err(store_failed)?.iter().any(
            |stored| matches!(stored, StoredNote::Unreadable { file: listed, .. } if listed == file),
        );
        if !is_listed {
            return Err(ClientError::InvalidInput(
                "This file is not there any more, or Damaian can read it now.".to_string(),
            ));
        }
        Ok(store.notes_dir().join(file))
    }
}
