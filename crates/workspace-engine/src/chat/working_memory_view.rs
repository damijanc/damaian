//! What the user sees of the working memories in the conversation (spec 125,
//! Task 4): the lines, the memory itself with the sentence it rests on, Undo,
//! and moving it between this project and all projects.
//!
//! Undo and move act only on what this session's log shows. A memory of
//! another project is treated as absent, like any other one that cannot be
//! shown.

use super::*;
use crate::session::{WorkingMemoryEvent, WorkingMemoryEventKind};
use crate::working_memory::{
    StoredWorkingMemory, UndoOutcome, WorkingMemory, WorkingMemoryError, WorkingMemoryRefusal,
    WorkingMemoryScope,
};
use serde::Serialize;

/// One line of the conversation about a working memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkingMemoryLine {
    #[serde(flatten)]
    pub event: WorkingMemoryEvent,
    /// Whether moving it to the other scope still applies.
    pub can_move: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkingMemoryUndo {
    /// The line that replaces the one the user pressed Undo in. Undoing a
    /// save or an update leaves the "taken back" line; undoing a move brings
    /// back the earlier line the move had replaced, with its buttons. Boxed
    /// because a line carries the whole event while the other outcomes carry
    /// nothing.
    Undone(Box<WorkingMemoryLine>),
    /// The memory is at another version now, or the user edited it.
    ChangedSince,
    /// The version before this one is not kept any more.
    TooOld,
    /// There is no such memory any more.
    Gone,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkingMemoryMove {
    /// The line for the memory in its new scope, with Undo.
    Moved(WorkingMemoryEvent),
    /// The memory is at another version now.
    ChangedSince,
    /// There is no such memory any more.
    Gone,
    /// The other scope holds its limit already.
    Full,
    /// Memories for all projects are turned off here.
    Off,
}

/// A working memory as the user reads it. Every text comes redacted from the
/// store; the sentence it rests on comes from the session, not the memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkingMemoryView {
    pub memory: WorkingMemoryContent,
    pub quote: Option<String>,
    /// Damaian's newer version, beside one that the user edited. Filled for
    /// Settings, where the user picks between them; a conversation line has
    /// no such choice here.
    pub held: Option<WorkingMemoryContent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkingMemoryContent {
    pub id: String,
    pub version: u32,
    /// The body hash the user saw, so a later edit or deletion names this
    /// content and nothing else.
    pub texts_hash: String,
    pub title: String,
    pub text: String,
    pub reason: Option<String>,
    pub how_to_apply: Option<String>,
    pub kind: &'static str,
    pub scope: &'static str,
    pub created_at_ms: u128,
    pub updated_at_ms: u128,
    pub edited_by_user: bool,
}

pub(super) fn content_of(memory: &WorkingMemory) -> WorkingMemoryContent {
    let seen = memory.seen();
    WorkingMemoryContent {
        id: memory.id.clone(),
        version: memory.version,
        texts_hash: seen.texts_hash,
        title: memory.title.clone(),
        text: memory.text.clone(),
        reason: memory.reason.clone(),
        how_to_apply: memory.how_to_apply.clone(),
        kind: memory.kind.as_str(),
        scope: memory.scope.kind(),
        created_at_ms: memory.created_at_ms,
        updated_at_ms: memory.updated_at_ms,
        edited_by_user: memory.edited_by_user,
    }
}

fn is_change_kind(kind: WorkingMemoryEventKind) -> bool {
    matches!(
        kind,
        WorkingMemoryEventKind::Saved
            | WorkingMemoryEventKind::Updated
            | WorkingMemoryEventKind::Moved
    )
}

fn is_saved_working_memory_version(
    event: &WorkingMemoryEvent,
    memory_id: &str,
    version: u32,
) -> bool {
    is_change_kind(event.kind) && event.memory_id == memory_id && event.version == version
}

impl ChatOrchestrator {
    /// The lines about working memories in a conversation, oldest first. A
    /// change that was taken back has one line, in the place where it was
    /// saved, updated or moved.
    pub fn working_memory_lines(&self, session_id: &str) -> Result<Vec<WorkingMemoryLine>> {
        let mut lines: Vec<WorkingMemoryLine> = Vec::new();
        // What each move replaced, so undoing the move puts that line back.
        let mut moved_from: HashMap<(String, u32), WorkingMemoryEvent> = HashMap::new();
        for event in self.session_store.working_memory_events(session_id)? {
            match event.kind {
                WorkingMemoryEventKind::Moved => {
                    // A move replaces the line it was pressed in, so a reload
                    // shows the same one line the page showed live.
                    let index = lines.iter().rposition(|line| {
                        line.event.memory_id == event.memory_id && is_change_kind(line.event.kind)
                    });
                    match index {
                        Some(index) => {
                            let key = (event.memory_id.clone(), event.version);
                            let previous = std::mem::replace(&mut lines[index].event, event);
                            moved_from.insert(key, previous);
                        }
                        None => lines.push(WorkingMemoryLine {
                            event,
                            can_move: false,
                        }),
                    }
                }
                WorkingMemoryEventKind::Undone => {
                    let key = (event.memory_id.clone(), event.version);
                    // Undoing a move brings back the earlier line it replaced,
                    // with its buttons, because it is still saved.
                    if let Some(previous) = moved_from.remove(&key)
                        && let Some(index) = lines.iter().rposition(|line| {
                            line.event.memory_id == event.memory_id
                                && line.event.kind == WorkingMemoryEventKind::Moved
                                && line.event.version == event.version
                        })
                    {
                        lines[index].event = previous;
                        continue;
                    }
                    if let Some(index) = lines.iter().rposition(|line| {
                        is_saved_working_memory_version(
                            &line.event,
                            &event.memory_id,
                            event.version,
                        )
                    }) {
                        lines[index].event = event;
                        continue;
                    }
                    lines.push(WorkingMemoryLine {
                        event,
                        can_move: false,
                    });
                }
                _ => lines.push(WorkingMemoryLine {
                    event,
                    can_move: false,
                }),
            }
        }
        for index in 0..lines.len() {
            let event = lines[index].event.clone();
            if !is_change_kind(event.kind) {
                continue;
            }
            let scope_allows =
                event.scope == "all_projects" || self.config.working_memory_all_projects_enabled;
            // An undone change puts the change before it back in force, so it
            // does not supersede that earlier line.
            let superseded = lines[index + 1..].iter().any(|later| {
                later.event.memory_id == event.memory_id && is_change_kind(later.event.kind)
            });
            lines[index].can_move = scope_allows && !superseded;
        }
        Ok(lines)
    }

    /// Whether this session belongs to the repository it is asked about. A
    /// session of another repository is taken as absent, like a memory it may
    /// not show: the two would otherwise resolve a project key together that
    /// is neither repository's.
    fn session_is_in_repository(&self, repository_root: &Path, session_id: &str) -> bool {
        self.session_store
            .read_session(session_id)
            .ok()
            .flatten()
            .is_some_and(|session| session.repository_id == repository_id_for_root(repository_root))
    }

    /// One memory with the sentence of the user it rests on, read from this
    /// session. `None` for one that this session may not use, whatever the
    /// reason.
    pub fn view_working_memory(
        &self,
        repository_root: &Path,
        session_id: &str,
        memory_id: &str,
    ) -> Result<Option<WorkingMemoryView>> {
        if !self.session_is_in_repository(repository_root, session_id) {
            return Ok(None);
        }
        let Ok(here) = self.session_project_key(repository_root, session_id) else {
            return Ok(None);
        };
        let store = self.working_memory_store();
        let memory = match store.get(memory_id) {
            Ok(Some(StoredWorkingMemory::Readable { memory, .. })) => memory,
            Ok(_) => return Ok(None),
            Err(error) => return Err(ClientError::Io(error.to_string())),
        };
        if !self.memory_is_visible(&memory, &here) {
            return Ok(None);
        }
        Ok(Some(WorkingMemoryView {
            memory: content_of(&memory),
            quote: self.quote_of(session_id, memory_id, memory.version)?,
            held: None,
        }))
    }

    /// The checked sentence the current version of the memory rests on. The
    /// event of that version carries it; an event recorded before the quote was
    /// kept falls back to the whole message it names.
    fn quote_of(&self, session_id: &str, memory_id: &str, version: u32) -> Result<Option<String>> {
        let events = self.session_store.working_memory_events(session_id)?;
        let event = events
            .iter()
            .rev()
            .find(|event| {
                event.memory_id == memory_id
                    && event.version == version
                    && is_change_kind(event.kind)
            })
            .or_else(|| {
                events.iter().rev().find(|event| {
                    event.memory_id == memory_id
                        && (event.quote.is_some() || event.message_id.is_some())
                })
            });
        let Some(event) = event else {
            return Ok(None);
        };
        if let Some(quote) = &event.quote {
            return Ok(Some(quote.clone()));
        }
        let Some(message_id) = &event.message_id else {
            return Ok(None);
        };
        let messages = self.session_store.read_messages(session_id)?;
        Ok(messages
            .into_iter()
            .find(|message| message.id == *message_id)
            .map(|message| typed_text_of(&message)))
    }

    /// Takes back the change that a line of this session is about.
    pub fn undo_working_memory(
        &self,
        session_id: &str,
        memory_id: &str,
        version: u32,
    ) -> Result<WorkingMemoryUndo> {
        let saved = self
            .session_store
            .working_memory_events(session_id)?
            .into_iter()
            .rfind(|event| is_saved_working_memory_version(event, memory_id, version))
            .ok_or_else(not_from_here)?;
        let store = self.working_memory_store();
        let outcome = match store.undo(memory_id, version) {
            Ok(UndoOutcome::Restored { version }) => UndoOutcome::Restored { version },
            Ok(UndoOutcome::Removed) => UndoOutcome::Removed,
            Ok(UndoOutcome::ChangedSince) => return Ok(WorkingMemoryUndo::ChangedSince),
            Err(WorkingMemoryError::NothingToUndo) => return Ok(WorkingMemoryUndo::TooOld),
            Err(WorkingMemoryError::NotFound) => return Ok(WorkingMemoryUndo::Gone),
            Err(error) => return Err(ClientError::Io(error.to_string())),
        };
        let was_moved = saved.kind == WorkingMemoryEventKind::Moved;
        let mut undone = WorkingMemoryEvent {
            kind: WorkingMemoryEventKind::Undone,
            ..saved
        };
        // Undo of a move puts the memory back in the scope it came from, and
        // the recorded event says that scope.
        if was_moved
            && let Ok(Some(StoredWorkingMemory::Readable { memory, .. })) = store.get(memory_id)
        {
            let (scope, project_key) = scope_event_fields(&memory.scope);
            undone.scope = scope;
            undone.project_key = project_key;
        }
        self.session_store
            .record_working_memory_event(session_id, &undone)?;
        let lines = self.working_memory_lines(session_id)?;
        let line = if was_moved {
            let restored = match outcome {
                UndoOutcome::Restored { version } => Some(version),
                _ => None,
            };
            lines.into_iter().rev().find(|line| {
                line.event.memory_id == memory_id
                    && is_change_kind(line.event.kind)
                    && restored.is_none_or(|version| line.event.version == version)
            })
        } else {
            lines.into_iter().rev().find(|line| {
                line.event.memory_id == memory_id
                    && line.event.kind == WorkingMemoryEventKind::Undone
                    && line.event.version == version
            })
        };
        let Some(line) = line else {
            return Err(ClientError::Io(
                "The line about the memory could not be rebuilt.".to_string(),
            ));
        };
        Ok(WorkingMemoryUndo::Undone(Box::new(line)))
    }

    /// Moves a memory that a line of this session shows to the other scope.
    pub fn move_working_memory(
        &self,
        repository_root: &Path,
        session_id: &str,
        memory_id: &str,
        version: u32,
        to_all_projects: bool,
    ) -> Result<WorkingMemoryMove> {
        let saved = self
            .session_store
            .working_memory_events(session_id)?
            .into_iter()
            .rfind(|event| is_saved_working_memory_version(event, memory_id, version))
            .ok_or_else(not_from_here)?;
        let target = if to_all_projects {
            if !self.config.working_memory_all_projects_enabled {
                return Ok(WorkingMemoryMove::Off);
            }
            WorkingMemoryScope::AllProjects
        } else {
            if !self.session_is_in_repository(repository_root, session_id) {
                return Ok(WorkingMemoryMove::Gone);
            }
            match self.session_project_key(repository_root, session_id) {
                Ok(key) => WorkingMemoryScope::Project(key),
                Err(_) => return Ok(WorkingMemoryMove::Gone),
            }
        };
        let store = self.working_memory_store();
        let memory = match store.move_to(memory_id, version, target) {
            Ok(memory) => memory,
            Err(WorkingMemoryError::Conflict { .. }) => return Ok(WorkingMemoryMove::ChangedSince),
            Err(WorkingMemoryError::NotFound) => return Ok(WorkingMemoryMove::Gone),
            Err(WorkingMemoryError::Refused(WorkingMemoryRefusal::Full { .. })) => {
                return Ok(WorkingMemoryMove::Full);
            }
            Err(error) => return Err(ClientError::Io(error.to_string())),
        };
        let (scope, project_key) = scope_event_fields(&memory.scope);
        let moved = WorkingMemoryEvent {
            task_id: saved.task_id,
            kind: WorkingMemoryEventKind::Moved,
            memory_id: memory.id.clone(),
            version: memory.version,
            title: memory.title.clone(),
            scope,
            project_key,
            memory_date_ms: memory.updated_at_ms,
            message_id: saved.message_id,
            quote: saved.quote,
        };
        self.session_store
            .record_working_memory_event(session_id, &moved)?;
        Ok(WorkingMemoryMove::Moved(moved))
    }
}

fn not_from_here() -> ClientError {
    ClientError::InvalidInput("This conversation saved no such version of a memory.".to_string())
}
