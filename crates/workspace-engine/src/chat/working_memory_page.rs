//! Settings › Memory: memories of how the user works and what they decided,
//! and what the user does with them there (spec 125, Task 6).
//!
//! No session is involved, so only the opened project and memories for all
//! projects are visible. A memory of another project answers like one that
//! does not exist, and both are absent.

use super::code_memory::age_of;
use super::working_memory_view::{WorkingMemoryView, content_of};
use super::*;
use crate::working_memory::{
    SeenWorkingMemory, StoredWorkingMemory, WorkingMemory, WorkingMemoryError,
    WorkingMemoryRefusal, WorkingMemoryScope, WorkingMemoryStore, WorkingMemoryTexts,
};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkingMemoryPage {
    /// This project's memories, newest first.
    pub project: Vec<WorkingMemoryRow>,
    /// Memories for all projects, newest first. Settings lists them also when
    /// the switch is off, so the user can see and delete what stays.
    pub all_projects: Vec<WorkingMemoryRow>,
    pub unreadable: Vec<UnreadableWorkingMemory>,
    pub deletable: DeletableWorkingMemories,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkingMemoryRow {
    pub id: String,
    pub version: u32,
    pub title: String,
    pub kind: &'static str,
    pub scope: &'static str,
    pub age: String,
    pub edited_by_user: bool,
    /// Whether a newer version of Damaian's waits beside the user's.
    pub has_newer: bool,
    pub can_move: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnreadableWorkingMemory {
    /// Relative to the working-memory folder.
    pub file: String,
    pub reason: String,
}

/// What "Delete all" removes from each scope. The question names these
/// numbers, and the token makes sure the answer is about the same memories.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeletableWorkingMemories {
    pub project: DeletableWorkingMemoryScope,
    pub all_projects: DeletableWorkingMemoryScope,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeletableWorkingMemoryScope {
    pub count: usize,
    pub token: String,
}

/// What an edit, a deletion, a move or a choice came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkingMemoryChange {
    Done,
    /// It is not what the user saw any more, so nothing was changed.
    ChangedSince,
    /// There is no such memory for this project.
    Gone,
    /// The other scope holds its limit already.
    Full,
    /// Memories for all projects are turned off here.
    Off,
    Refused(WorkingMemoryRefusal),
}

fn page_failed(error: WorkingMemoryError) -> ClientError {
    ClientError::Io(error.to_string())
}

/// The same for the same memories with the same texts, and for nothing else.
fn token_of(memories: &[WorkingMemory]) -> String {
    let mut seen: Vec<String> = memories
        .iter()
        .map(|memory| {
            format!(
                "{} {} {}",
                memory.id,
                memory.version,
                memory.seen().texts_hash
            )
        })
        .collect();
    seen.sort();
    crate::hash::sha256(seen.join("\n"))
}

fn outcome(result: crate::working_memory::WorkingMemoryResult<()>) -> Result<WorkingMemoryChange> {
    match result {
        Ok(()) => Ok(WorkingMemoryChange::Done),
        Err(
            WorkingMemoryError::Conflict { .. }
            | WorkingMemoryError::EditedByUser
            | WorkingMemoryError::NothingHeld
            | WorkingMemoryError::NotEditedByUser,
        ) => Ok(WorkingMemoryChange::ChangedSince),
        Err(WorkingMemoryError::NotFound | WorkingMemoryError::Unreadable { .. }) => {
            Ok(WorkingMemoryChange::Gone)
        }
        Err(WorkingMemoryError::Refused(refusal)) => Ok(WorkingMemoryChange::Refused(refusal)),
        Err(error) => Err(page_failed(error)),
    }
}

impl ChatOrchestrator {
    fn working_memory_page_key(&self, repository_root: &Path) -> Result<String> {
        Ok(ProjectIdentity::resolve_for_root(repository_root, &self.git)?.key)
    }

    /// A memory that this project's Settings page may read and change. A
    /// memory of another project and one that cannot be read are both absent,
    /// so the page and the routes answer like for one that is not there.
    fn visible_working_memory(
        &self,
        store: &WorkingMemoryStore,
        here: &str,
        memory_id: &str,
    ) -> Result<Option<(WorkingMemory, Option<WorkingMemory>)>> {
        let (memory, held) = match store.get(memory_id) {
            Ok(Some(StoredWorkingMemory::Readable { memory, held })) => (memory, held),
            Ok(_) => return Ok(None),
            Err(WorkingMemoryError::Unreadable { .. }) => return Ok(None),
            Err(error) => return Err(page_failed(error)),
        };
        let visible = match &memory.scope {
            WorkingMemoryScope::Project(key) => key == here,
            WorkingMemoryScope::AllProjects => true,
        };
        if !visible {
            return Ok(None);
        }
        Ok(Some((memory, held)))
    }

    /// Everything the page lists. It works with the switch off too, since the
    /// memories stay and are the user's.
    pub fn working_memory_page(&self, repository_root: &Path) -> Result<WorkingMemoryPage> {
        let here = self.working_memory_page_key(repository_root)?;
        let store = self.working_memory_store();
        let mut unreadable = Vec::new();
        let mut project = Vec::new();
        let mut all_projects = Vec::new();
        for scope in [
            WorkingMemoryScope::Project(here.clone()),
            WorkingMemoryScope::AllProjects,
        ] {
            let mut readable: Vec<(WorkingMemory, bool)> = Vec::new();
            for stored in store.list(&scope).map_err(page_failed)? {
                match stored {
                    StoredWorkingMemory::Unreadable { file, reason } => {
                        unreadable.push(UnreadableWorkingMemory { file, reason });
                    }
                    StoredWorkingMemory::Readable { memory, held } => {
                        // A crash in the middle of a move can leave an old copy
                        // in its former folder; it is not listed there too.
                        if memory.scope != scope {
                            continue;
                        }
                        readable.push((memory, held.is_some()));
                    }
                }
            }
            readable.sort_by(|(left, _), (right, _)| {
                right
                    .updated_at_ms
                    .cmp(&left.updated_at_ms)
                    .then_with(|| left.id.cmp(&right.id))
            });
            if matches!(scope, WorkingMemoryScope::Project(_)) {
                project = readable;
            } else {
                all_projects = readable;
            }
        }
        let now = now_millis();
        let rows = |memories: &[(WorkingMemory, bool)]| -> Vec<WorkingMemoryRow> {
            memories
                .iter()
                .map(|(memory, has_newer)| WorkingMemoryRow {
                    id: memory.id.clone(),
                    version: memory.version,
                    title: memory.title.clone(),
                    kind: memory.kind.as_str(),
                    scope: memory.scope.kind(),
                    age: age_of(memory.updated_at_ms, now),
                    edited_by_user: memory.edited_by_user,
                    has_newer: *has_newer,
                    can_move: match memory.scope {
                        WorkingMemoryScope::AllProjects => true,
                        WorkingMemoryScope::Project(_) => {
                            self.config.working_memory_all_projects_enabled
                        }
                    },
                })
                .collect()
        };
        let memories_of = |memories: &[(WorkingMemory, bool)]| -> Vec<WorkingMemory> {
            memories.iter().map(|(memory, _)| memory.clone()).collect()
        };
        let deletable_scope = |memories: &[(WorkingMemory, bool)]| DeletableWorkingMemoryScope {
            count: memories.len(),
            token: token_of(&memories_of(memories)),
        };
        Ok(WorkingMemoryPage {
            project: rows(&project),
            all_projects: rows(&all_projects),
            unreadable,
            deletable: DeletableWorkingMemories {
                project: deletable_scope(&project),
                all_projects: deletable_scope(&all_projects),
            },
        })
    }

    /// One memory as Settings reads it, without a session's sentence.
    pub fn view_project_working_memory(
        &self,
        repository_root: &Path,
        memory_id: &str,
    ) -> Result<Option<WorkingMemoryView>> {
        let here = self.working_memory_page_key(repository_root)?;
        let store = self.working_memory_store();
        let Some((memory, held)) = self.visible_working_memory(&store, &here, memory_id)? else {
            return Ok(None);
        };
        Ok(Some(WorkingMemoryView {
            memory: content_of(&memory),
            quote: None,
            held: held.as_ref().map(content_of),
        }))
    }

    /// Writes the user's texts. The memory counts as theirs afterwards.
    pub fn edit_working_memory(
        &self,
        repository_root: &Path,
        memory_id: &str,
        seen: &SeenWorkingMemory,
        texts: WorkingMemoryTexts,
    ) -> Result<WorkingMemoryChange> {
        let here = self.working_memory_page_key(repository_root)?;
        let store = self.working_memory_store();
        if self
            .visible_working_memory(&store, &here, memory_id)?
            .is_none()
        {
            return Ok(WorkingMemoryChange::Gone);
        }
        outcome(store.edit(memory_id, seen, texts).map(drop))
    }

    pub fn delete_working_memory(
        &self,
        repository_root: &Path,
        memory_id: &str,
        seen: &SeenWorkingMemory,
    ) -> Result<WorkingMemoryChange> {
        let here = self.working_memory_page_key(repository_root)?;
        let store = self.working_memory_store();
        if self
            .visible_working_memory(&store, &here, memory_id)?
            .is_none()
        {
            return Ok(WorkingMemoryChange::Gone);
        }
        outcome(store.delete(memory_id, seen))
    }

    /// The user's choice between their version and the one held beside it.
    pub fn resolve_working_memory(
        &self,
        repository_root: &Path,
        memory_id: &str,
        seen_held: &SeenWorkingMemory,
        use_new: bool,
    ) -> Result<WorkingMemoryChange> {
        let here = self.working_memory_page_key(repository_root)?;
        let store = self.working_memory_store();
        let Some((_, held)) = self.visible_working_memory(&store, &here, memory_id)? else {
            return Ok(WorkingMemoryChange::Gone);
        };
        if held.is_none() {
            return Ok(WorkingMemoryChange::ChangedSince);
        }
        outcome(store.resolve_held(memory_id, seen_held, use_new).map(drop))
    }

    /// Moves a listed memory to the other scope. Moving to all projects needs
    /// the switch; moving back is always allowed.
    pub fn move_working_memory_on_page(
        &self,
        repository_root: &Path,
        memory_id: &str,
        expected_version: u32,
        to_all_projects: bool,
    ) -> Result<WorkingMemoryChange> {
        let here = self.working_memory_page_key(repository_root)?;
        let store = self.working_memory_store();
        if self
            .visible_working_memory(&store, &here, memory_id)?
            .is_none()
        {
            return Ok(WorkingMemoryChange::Gone);
        }
        let scope = if to_all_projects {
            if !self.config.working_memory_all_projects_enabled {
                return Ok(WorkingMemoryChange::Off);
            }
            WorkingMemoryScope::AllProjects
        } else {
            WorkingMemoryScope::Project(here)
        };
        match store.move_to(memory_id, expected_version, scope) {
            Ok(_) => Ok(WorkingMemoryChange::Done),
            Err(WorkingMemoryError::Conflict { .. }) => Ok(WorkingMemoryChange::ChangedSince),
            Err(WorkingMemoryError::NotFound | WorkingMemoryError::Unreadable { .. }) => {
                Ok(WorkingMemoryChange::Gone)
            }
            Err(WorkingMemoryError::Refused(WorkingMemoryRefusal::Full { .. })) => {
                Ok(WorkingMemoryChange::Full)
            }
            Err(WorkingMemoryError::Refused(refusal)) => Ok(WorkingMemoryChange::Refused(refusal)),
            Err(error) => Err(page_failed(error)),
        }
    }

    /// Deletes the memories of one scope that `token` counted. `None` when
    /// they are not the same any more, and then nothing is deleted. One that
    /// changes while this runs is left alone, so fewer can be deleted than
    /// were counted.
    pub fn delete_all_working_memories(
        &self,
        repository_root: &Path,
        all_projects: bool,
        token: &str,
    ) -> Result<Option<usize>> {
        let here = self.working_memory_page_key(repository_root)?;
        let store = self.working_memory_store();
        let scope = if all_projects {
            WorkingMemoryScope::AllProjects
        } else {
            WorkingMemoryScope::Project(here)
        };
        let mut readable = Vec::new();
        for stored in store.list(&scope).map_err(page_failed)? {
            if let StoredWorkingMemory::Readable { memory, .. } = stored
                && memory.scope == scope
            {
                readable.push(memory);
            }
        }
        if token_of(&readable) != token {
            return Ok(None);
        }
        let mut deleted = 0;
        for memory in readable {
            match store.delete(&memory.id, &memory.seen()) {
                Ok(()) => deleted += 1,
                Err(
                    WorkingMemoryError::Conflict { .. }
                    | WorkingMemoryError::NotFound
                    | WorkingMemoryError::Unreadable { .. },
                ) => {}
                Err(error) => return Err(page_failed(error)),
            }
        }
        Ok(Some(deleted))
    }
}
