//! What the user sees of the notes about how the code works, and what they do
//! with them in the conversation (spec 124, Task 5): the lines, the note itself,
//! Undo, and the choice between their version and Damaian's.
//!
//! These work with the switch off too, since the notes stay and are the user's.

use super::code_memory::{NotesHere, note_event};
use super::*;
use crate::code_notes::{
    CodeNote, NoteError, NotePlace, NoteStep, PlaceState, SeenNote, StoredNote, UndoOutcome,
    check_place,
};
use crate::session::{CodeNoteEvent, CodeNoteEventKind, CodeNoteFile};
use serde::Serialize;

/// One line of the conversation about a note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeNoteLine {
    #[serde(flatten)]
    pub event: CodeNoteEvent,
    /// Whether the user can still choose between their version and this one.
    pub can_choose: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeNoteUndo {
    /// The line that replaces the one the user pressed Undo in.
    Undone(CodeNoteEvent),
    /// The note is at another version now, or the user edited it.
    ChangedSince,
    /// The version before this one is not kept any more.
    TooOld,
    /// There is no such note any more.
    Gone,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeNoteChoice {
    /// Damaian's version is the note now. This is its own line, with Undo.
    Updated(CodeNoteEvent),
    /// The user's version stays, and the other one is gone.
    Kept,
    /// The version that the line is about is not waiting any more.
    ChangedSince,
}

/// A note as the user reads it. Every text comes redacted from the store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeNoteView {
    pub note: CodeNoteContent,
    pub edited_by_user: bool,
    /// Damaian's newer version, beside one that the user edited.
    pub held: Option<CodeNoteContent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeNoteContent {
    pub id: String,
    pub version: u32,
    pub title: String,
    pub summary: String,
    pub branch: Option<String>,
    pub checked_at_ms: u128,
    pub steps: Vec<CodeNoteStepView>,
    pub open_questions: Vec<String>,
    /// What a later edit or deletion names, so that it finds this content.
    #[serde(skip)]
    pub seen: SeenNote,
    pub texts_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeNoteStepView {
    pub text: String,
    pub hands_on: Option<String>,
    pub sure: bool,
    /// Where it is, in words.
    pub place: String,
    /// The file to open, from the opened folder. `None` when there is none.
    pub file: Option<String>,
    pub line: Option<u32>,
    pub state: &'static str,
}

fn state_name(state: PlaceState) -> &'static str {
    match state {
        PlaceState::Unchanged { .. } => "unchanged",
        PlaceState::Changed => "changed",
        PlaceState::Missing => "missing",
        PlaceState::NotChecked => "not_checked",
        PlaceState::NotCheckedYet => "not_checked_yet",
    }
}

impl NotesHere {
    fn view(&self, note: CodeNote) -> CodeNoteContent {
        let seen = note.seen();
        CodeNoteContent {
            texts_hash: seen.texts_hash.clone(),
            seen,
            steps: note.steps.iter().map(|step| self.view_step(step)).collect(),
            id: note.id,
            version: note.version,
            title: note.title,
            summary: note.summary,
            branch: note.branch,
            checked_at_ms: note.checked_at_ms,
            open_questions: note.open_questions,
        }
    }

    pub(super) fn view_note(&self, note_id: &str) -> Option<CodeNoteView> {
        self.get(note_id).ok().map(|usable| CodeNoteView {
            note: self.view(usable.note),
            edited_by_user: usable.edited_by_user,
            held: usable.held.map(|held| self.view(held)),
        })
    }

    fn view_step(&self, step: &NoteStep) -> CodeNoteStepView {
        let state = check_place(&step.place, &self.repositories, None);
        let (place, file, line) = match &step.place {
            NotePlace::Outside { described } => (described.clone(), None, None),
            NotePlace::Lines { .. } => {
                let (start, _) = Self::lines_now(&step.place, state);
                let file = self
                    .path_in_folder(&step.place)
                    .filter(|_| state != PlaceState::Missing);
                let line = file.as_ref().map(|_| start);
                (self.name_place(&step.place, state), file, line)
            }
        };
        CodeNoteStepView {
            text: step.text.clone(),
            hands_on: step.hands_on.clone(),
            sure: step.sure,
            place,
            file,
            line,
            state: state_name(state),
        }
    }
}

impl ChatOrchestrator {
    /// The lines about notes in a conversation, oldest first. A change that was
    /// taken back has one line, in the place where it was saved.
    pub fn code_note_lines(&self, session_id: &str) -> Result<Vec<CodeNoteLine>> {
        let mut lines: Vec<CodeNoteLine> = Vec::new();
        for event in self.session_store.code_note_events(session_id)? {
            let undone = (event.kind == CodeNoteEventKind::Undone)
                .then(|| {
                    lines
                        .iter_mut()
                        .rev()
                        .find(|line| is_saved_version(&line.event, &event.note_id, event.version))
                })
                .flatten();
            if let Some(line) = undone {
                line.event = event;
                continue;
            }
            // Only the last one can still be waiting.
            for line in &mut lines {
                line.can_choose &=
                    line.event.note_id != event.note_id || event.kind != CodeNoteEventKind::Held;
            }
            lines.push(CodeNoteLine {
                can_choose: event.kind == CodeNoteEventKind::Held && self.held_by(&event).is_some(),
                event,
            });
        }
        Ok(lines)
    }

    /// The version that `event` is about, while it still waits beside the
    /// user's. The number alone does not tell: two versions held one after the
    /// other have the same.
    fn held_by(&self, event: &CodeNoteEvent) -> Option<SeenNote> {
        let Ok(Some(StoredNote::Readable {
            held: Some(held), ..
        })) = self.code_note_store().get(&event.note_id)
        else {
            return None;
        };
        (held.version == event.version && held.checked_at_ms == event.note_date_ms)
            .then(|| held.seen())
    }

    /// A note with the state of each step, as it is now. `None` for one that this
    /// session may not use, whatever the reason, so that nothing is said about it.
    pub fn view_code_note(
        &self,
        repository_root: &Path,
        session_id: &str,
        note_id: &str,
    ) -> Result<Option<CodeNoteView>> {
        let notes = self.notes_here(repository_root, session_id)?;
        Ok(notes.view_note(note_id))
    }

    /// Takes back the change that a line of this session is about. It says
    /// nothing about the note, so it also works for one that is withheld by now.
    pub fn undo_code_note(
        &self,
        session_id: &str,
        note_id: &str,
        version: u32,
    ) -> Result<CodeNoteUndo> {
        let saved = self
            .session_store
            .code_note_events(session_id)?
            .into_iter()
            .rfind(|event| is_saved_version(event, note_id, version))
            .ok_or_else(not_from_here)?;
        let store = self.code_note_store();
        let files = match store.get(note_id).map_err(store_failed)? {
            Some(StoredNote::Readable { note, .. }) => files_of(&note),
            _ => Vec::new(),
        };
        match store.undo(note_id, version) {
            Ok(UndoOutcome::Restored { .. } | UndoOutcome::Removed) => {}
            Ok(UndoOutcome::ChangedSince) => return Ok(CodeNoteUndo::ChangedSince),
            Err(NoteError::NothingToUndo) => return Ok(CodeNoteUndo::TooOld),
            Err(NoteError::NotFound) => return Ok(CodeNoteUndo::Gone),
            Err(error) => return Err(store_failed(error)),
        }
        let undone = CodeNoteEvent {
            kind: CodeNoteEventKind::Undone,
            files,
            ..saved
        };
        self.session_store
            .record_code_note_event(session_id, &undone)?;
        Ok(CodeNoteUndo::Undone(undone))
    }

    /// The user's choice in the line about a version held beside theirs.
    pub fn choose_code_note_version(
        &self,
        session_id: &str,
        note_id: &str,
        use_new: bool,
    ) -> Result<CodeNoteChoice> {
        let held = self
            .session_store
            .code_note_events(session_id)?
            .into_iter()
            .rfind(|event| event.kind == CodeNoteEventKind::Held && event.note_id == note_id)
            .ok_or_else(not_from_here)?;
        let Some(seen) = self.held_by(&held) else {
            return Ok(CodeNoteChoice::ChangedSince);
        };
        let resolved = self.code_note_store().resolve_held(note_id, &seen, use_new);
        let note = match resolved {
            Ok(note) => note,
            Err(NoteError::NothingHeld | NoteError::NotFound | NoteError::Conflict { .. }) => {
                return Ok(CodeNoteChoice::ChangedSince);
            }
            Err(error) => return Err(store_failed(error)),
        };
        if !use_new {
            return Ok(CodeNoteChoice::Kept);
        }
        let updated = note_event(&held.task_id, CodeNoteEventKind::Updated, &note, 0);
        self.session_store
            .record_code_note_event(session_id, &updated)?;
        Ok(CodeNoteChoice::Updated(updated))
    }
}

fn is_saved_version(event: &CodeNoteEvent, note_id: &str, version: u32) -> bool {
    matches!(
        event.kind,
        CodeNoteEventKind::Saved | CodeNoteEventKind::Updated
    ) && event.note_id == note_id
        && event.version == version
}

fn files_of(note: &CodeNote) -> Vec<CodeNoteFile> {
    super::code_memory::files(&note.steps)
        .into_iter()
        .map(|(repository, path)| CodeNoteFile {
            repository: repository.clone(),
            path: path.to_string(),
        })
        .collect()
}

fn not_from_here() -> ClientError {
    ClientError::InvalidInput("This conversation saved no such version of a note.".to_string())
}

pub(super) fn store_failed(error: NoteError) -> ClientError {
    ClientError::Io(error.to_string())
}
