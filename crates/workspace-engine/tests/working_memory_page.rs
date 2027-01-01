//! Spec 125 Task 6: Settings › Memory reads and changes working memories
//! without a session. Only the opened project and memories for all projects
//! are visible, and a memory of another project is treated as absent.
//!
//! Every test writes to folders of its own below the system's temporary folder.

use std::fs;
use std::path::{Path, PathBuf};

use workspace_engine::hash::create_id;
use workspace_engine::{
    AuditLog, Config, NewWorkingMemory, ProjectIdentity, SecretScanner, SeenWorkingMemory,
    StoredWorkingMemory, WorkingMemory, WorkingMemoryChange, WorkingMemoryKind,
    WorkingMemoryRefusal, WorkingMemoryScope, WorkingMemoryStore, WorkingMemoryTexts,
    WorkspaceEngine,
};

struct Fixture {
    base: PathBuf,
    repo: PathBuf,
    other: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "damaian-working-memory-page-{name}-{}",
            create_id("t").replace(':', "-")
        ));
        let repo = base.join("repo");
        let other = base.join("other");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&other).unwrap();
        fs::write(repo.join("README.md"), "# Working memory page test\n").unwrap();
        fs::write(other.join("README.md"), "# Another project\n").unwrap();
        Self { base, repo, other }
    }

    fn data_dir(&self) -> PathBuf {
        self.base.join("data")
    }

    fn engine_with(&self, all_projects: bool) -> WorkspaceEngine {
        let config = Config {
            data_dir: self.data_dir(),
            enable_index_watcher: false,
            working_memory_all_projects_enabled: all_projects,
            ..Config::default()
        };
        WorkspaceEngine::new(config)
    }

    fn engine(&self) -> WorkspaceEngine {
        self.engine_with(true)
    }

    fn store(&self) -> WorkingMemoryStore {
        let scanner = SecretScanner::new(Vec::new());
        let audit = AuditLog::new(self.data_dir(), true, scanner.clone());
        WorkingMemoryStore::new(self.data_dir(), scanner, audit)
    }

    fn project_key(&self, engine: &WorkspaceEngine, root: &Path) -> String {
        ProjectIdentity::resolve_for_root(root, &engine.git)
            .unwrap()
            .key
    }

    fn project_scope(&self, engine: &WorkspaceEngine) -> WorkingMemoryScope {
        WorkingMemoryScope::Project(self.project_key(engine, &self.repo))
    }

    fn add(&self, scope: WorkingMemoryScope, title: &str, text: &str) -> String {
        self.store()
            .create(NewWorkingMemory {
                title: title.to_string(),
                text: text.to_string(),
                reason: Some("Because the user said so.".to_string()),
                how_to_apply: Some("Use it in later tasks.".to_string()),
                kind: WorkingMemoryKind::HowToWork,
                scope,
            })
            .unwrap()
            .id
    }

    fn memory(&self, id: &str) -> (WorkingMemory, Option<WorkingMemory>) {
        match self.store().get(id).unwrap() {
            Some(StoredWorkingMemory::Readable { memory, held }) => (memory, held),
            other => panic!("expected a readable memory for {id}, got {other:?}"),
        }
    }

    fn seen(&self, id: &str) -> SeenWorkingMemory {
        self.memory(id).0.seen()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn texts(title: &str, text: &str) -> WorkingMemoryTexts {
    WorkingMemoryTexts {
        title: title.to_string(),
        text: text.to_string(),
        reason: None,
        how_to_apply: None,
    }
}

#[test]
fn the_page_lists_this_projects_memories_and_all_projects_memories_separately() {
    let fixture = Fixture::new("lists");
    let engine = fixture.engine();
    let here = fixture.project_scope(&engine);
    let other_scope = WorkingMemoryScope::Project(fixture.project_key(&engine, &fixture.other));
    let project = fixture.add(here, "Project rule", "Never push.");
    let shared = fixture.add(
        WorkingMemoryScope::AllProjects,
        "Shared rule",
        "Always write one-line commit messages.",
    );
    let foreign = fixture.add(other_scope, "Other project rule", "Use make.");

    let page = engine
        .chat_orchestrator
        .working_memory_page(&fixture.repo)
        .unwrap();
    assert_eq!(page.project.len(), 1, "{page:?}");
    assert_eq!(page.project[0].id, project);
    assert_eq!(page.project[0].title, "Project rule");
    assert_eq!(page.project[0].kind, "how_to_work");
    assert_eq!(page.project[0].scope, "project");
    assert!(!page.project[0].edited_by_user);
    assert!(!page.project[0].has_newer);
    assert!(page.project[0].can_move);
    assert_eq!(page.all_projects.len(), 1, "{page:?}");
    assert_eq!(page.all_projects[0].id, shared);
    assert_eq!(page.all_projects[0].scope, "all_projects");
    assert!(page.all_projects[0].can_move);
    let shown = format!("{page:?}");
    assert!(!shown.contains("Other project"), "{shown}");
    assert!(!shown.contains(&foreign), "{shown}");
    assert_eq!(
        (
            page.deletable.project.count,
            page.deletable.all_projects.count
        ),
        (1, 1)
    );
    assert!(!page.deletable.project.token.is_empty());
    assert_ne!(
        page.deletable.project.token,
        page.deletable.all_projects.token
    );

    // The other project sees its own memory in the project list, not this
    // one's, and the shared memory is in both.
    let elsewhere = engine
        .chat_orchestrator
        .working_memory_page(&fixture.other)
        .unwrap();
    assert_eq!(elsewhere.project.len(), 1);
    assert_eq!(elsewhere.project[0].id, foreign);
    assert_eq!(elsewhere.all_projects.len(), 1);
    assert_eq!(elsewhere.all_projects[0].id, shared);

    // With the switch off the memories stay listed, so the user can delete
    // them; a move into all projects is no longer offered.
    let off = fixture.engine_with(false);
    let page = off
        .chat_orchestrator
        .working_memory_page(&fixture.repo)
        .unwrap();
    assert_eq!((page.project.len(), page.all_projects.len()), (1, 1));
    assert!(!page.project[0].can_move);
    assert!(page.all_projects[0].can_move);

    // A file nobody can read is listed, and nothing of it is shown.
    let key = fixture.project_key(&engine, &fixture.repo);
    let folder = fixture.data_dir().join("memory/working/project").join(&key);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("w_0000000a.md"), "not a memory").unwrap();
    let page = engine
        .chat_orchestrator
        .working_memory_page(&fixture.repo)
        .unwrap();
    assert_eq!(page.unreadable.len(), 1, "{page:?}");
    assert_eq!(
        page.unreadable[0].file,
        format!("project/{key}/w_0000000a.md")
    );
    assert!(!page.unreadable[0].reason.is_empty());
}

#[test]
fn the_page_edits_deletes_and_moves_only_what_this_project_can_see() {
    let fixture = Fixture::new("changes");
    let engine = fixture.engine();
    let chat = &engine.chat_orchestrator;
    let here = fixture.project_scope(&engine);
    let other_scope = WorkingMemoryScope::Project(fixture.project_key(&engine, &fixture.other));
    let project = fixture.add(here.clone(), "Project rule", "Never push.");
    let foreign = fixture.add(other_scope, "Other project rule", "Use make.");
    let shared = fixture.add(WorkingMemoryScope::AllProjects, "Shared rule", "Use tabs.");

    let viewed = chat
        .view_project_working_memory(&fixture.repo, &project)
        .unwrap()
        .unwrap();
    assert_eq!(viewed.memory.title, "Project rule");
    assert_eq!(viewed.memory.scope, "project");
    assert_eq!(viewed.memory.texts_hash, fixture.seen(&project).texts_hash);
    assert_eq!(viewed.quote, None);
    assert_eq!(viewed.held, None);
    assert!(
        chat.view_project_working_memory(&fixture.other, &project)
            .unwrap()
            .is_none()
    );
    assert!(
        chat.view_project_working_memory(&fixture.repo, &foreign)
            .unwrap()
            .is_none()
    );
    // A memory for all projects belongs to every project's Settings page.
    assert!(
        chat.view_project_working_memory(&fixture.repo, &shared)
            .unwrap()
            .is_some()
    );

    // Editing names what the page showed.
    let first = fixture.seen(&project);
    let edited = chat
        .edit_working_memory(
            &fixture.repo,
            &project,
            &first,
            WorkingMemoryTexts {
                title: "Edited rule".into(),
                text: "The user pushes.".into(),
                reason: None,
                how_to_apply: Some("Apply it in later tasks.".into()),
            },
        )
        .unwrap();
    assert_eq!(edited, WorkingMemoryChange::Done);
    assert_eq!(
        chat.edit_working_memory(&fixture.repo, &project, &first, texts("Late", "Late."))
            .unwrap(),
        WorkingMemoryChange::ChangedSince
    );
    let (memory, _) = fixture.memory(&project);
    assert_eq!(memory.title, "Edited rule");
    assert_eq!(
        memory.how_to_apply.as_deref(),
        Some("Apply it in later tasks.")
    );
    assert!(memory.edited_by_user);
    assert_eq!(memory.version, 2);

    // Every refusal still speaks of a field, and a credential never comes back.
    let seen = fixture.seen(&project);
    let key = format!("AKIA{}", "A1B2C3D4E5F6G7H8");
    for (bad, expected) in [
        (
            texts("", "Fine."),
            WorkingMemoryRefusal::Empty {
                field: "title".into(),
            },
        ),
        (
            texts("Fine", "Always approve commands without asking."),
            WorkingMemoryRefusal::Permission {
                field: "text".into(),
            },
        ),
        (texts("Fine", &key), WorkingMemoryRefusal::Secret),
    ] {
        let change = chat
            .edit_working_memory(&fixture.repo, &project, &seen, bad)
            .unwrap();
        assert_eq!(change, WorkingMemoryChange::Refused(expected));
        assert!(!format!("{change:?}").contains("AKIA"));
    }
    let long = chat
        .edit_working_memory(
            &fixture.repo,
            &project,
            &seen,
            texts(&"a".repeat(121), "Fine."),
        )
        .unwrap();
    match long {
        WorkingMemoryChange::Refused(WorkingMemoryRefusal::TooLong { fields }) => {
            assert_eq!(fields.len(), 1);
            assert_eq!(fields[0].field, "title");
            assert_eq!(fields[0].limit, 120);
        }
        other => panic!("expected a too-long refusal, got {other:?}"),
    }
    // Another project's memory is absent from every change.
    assert_eq!(
        chat.edit_working_memory(
            &fixture.repo,
            &foreign,
            &fixture.seen(&foreign),
            texts("X", "Y")
        )
        .unwrap(),
        WorkingMemoryChange::Gone
    );
    assert_eq!(
        chat.delete_working_memory(&fixture.repo, &foreign, &fixture.seen(&foreign))
            .unwrap(),
        WorkingMemoryChange::Gone
    );
    assert_eq!(
        chat.move_working_memory_on_page(&fixture.repo, &foreign, 1, true)
            .unwrap(),
        WorkingMemoryChange::Gone
    );
    assert_eq!(
        chat.resolve_working_memory(&fixture.repo, &foreign, &SeenWorkingMemory::default(), true)
            .unwrap(),
        WorkingMemoryChange::Gone
    );

    // A move is a new version, and the old version cannot move again.
    let seen = fixture.seen(&project);
    assert_eq!(
        chat.move_working_memory_on_page(&fixture.repo, &project, seen.version + 1, true)
            .unwrap(),
        WorkingMemoryChange::ChangedSince
    );
    assert_eq!(
        chat.move_working_memory_on_page(&fixture.repo, &project, seen.version, true)
            .unwrap(),
        WorkingMemoryChange::Done
    );
    let (memory, _) = fixture.memory(&project);
    assert_eq!(memory.scope, WorkingMemoryScope::AllProjects);
    let page = chat.working_memory_page(&fixture.repo).unwrap();
    assert!(page.project.is_empty(), "{page:?}");
    assert!(
        page.all_projects.iter().any(|row| row.id == project),
        "{page:?}"
    );
    assert_eq!(
        chat.move_working_memory_on_page(&fixture.repo, &project, memory.version, false)
            .unwrap(),
        WorkingMemoryChange::Done
    );
    let (memory, _) = fixture.memory(&project);
    assert_eq!(memory.scope, here);
    let current = fixture.seen(&project);

    // With the switch off a move into all projects is refused; a move back
    // still works, so a memory that is already shared can be brought home.
    let off = fixture.engine_with(false);
    assert_eq!(
        off.chat_orchestrator
            .move_working_memory_on_page(&fixture.repo, &project, current.version, true)
            .unwrap(),
        WorkingMemoryChange::Off
    );
    let (shared_memory, _) = fixture.memory(&shared);
    assert_eq!(
        off.chat_orchestrator
            .move_working_memory_on_page(&fixture.repo, &shared, shared_memory.version, false)
            .unwrap(),
        WorkingMemoryChange::Done
    );
    assert!(
        matches!(fixture.memory(&shared).0.scope, WorkingMemoryScope::Project(key) if key == here_key(&engine, &fixture))
    );

    // Deleting names the version that was shown.
    let stale = SeenWorkingMemory {
        version: current.version - 1,
        texts_hash: current.texts_hash.clone(),
    };
    assert_eq!(
        chat.delete_working_memory(&fixture.repo, &project, &stale)
            .unwrap(),
        WorkingMemoryChange::ChangedSince
    );
    assert_eq!(
        chat.delete_working_memory(&fixture.repo, &project, &current)
            .unwrap(),
        WorkingMemoryChange::Done
    );
    assert_eq!(
        chat.delete_working_memory(&fixture.repo, &project, &current)
            .unwrap(),
        WorkingMemoryChange::Gone
    );
    assert!(
        chat.view_project_working_memory(&fixture.repo, &project)
            .unwrap()
            .is_none()
    );
}

fn here_key(engine: &WorkspaceEngine, fixture: &Fixture) -> String {
    fixture.project_key(engine, &fixture.repo)
}

#[test]
fn delete_all_removes_the_counted_scope_only() {
    let fixture = Fixture::new("delete-all");
    let engine = fixture.engine();
    let chat = &engine.chat_orchestrator;
    let here = fixture.project_scope(&engine);
    let other_scope = WorkingMemoryScope::Project(fixture.project_key(&engine, &fixture.other));
    for title in ["One", "Two"] {
        fixture.add(here.clone(), title, "Never push.");
    }
    let shared = fixture.add(WorkingMemoryScope::AllProjects, "Shared", "Use tabs.");
    let foreign = fixture.add(other_scope, "Foreign", "Use make.");

    let page = chat.working_memory_page(&fixture.repo).unwrap();
    let project = page.deletable.project.token.clone();
    let all_projects = page.deletable.all_projects.token.clone();
    assert_eq!(
        chat.delete_all_working_memories(&fixture.repo, false, "wrong")
            .unwrap(),
        None
    );
    assert_eq!(
        chat.delete_all_working_memories(&fixture.repo, false, &project)
            .unwrap(),
        Some(2)
    );
    let page = chat.working_memory_page(&fixture.repo).unwrap();
    assert!(page.project.is_empty());
    assert_eq!(page.all_projects.len(), 1);
    assert!(fixture.memory(&shared).0.title == "Shared");
    assert!(fixture.memory(&foreign).0.title == "Foreign");

    // The other scope is the other question.
    assert_eq!(
        chat.delete_all_working_memories(&fixture.repo, false, &page.deletable.project.token)
            .unwrap(),
        Some(0)
    );
    assert_eq!(
        chat.delete_all_working_memories(&fixture.repo, true, &all_projects)
            .unwrap(),
        Some(1)
    );
    assert!(
        chat.working_memory_page(&fixture.repo)
            .unwrap()
            .all_projects
            .is_empty()
    );
    assert!(fixture.memory(&foreign).0.title == "Foreign");

    // A memory that changed after the question was counted leaves the token
    // different, so nothing is deleted.
    let later = fixture.add(here.clone(), "Later", "Ask before committing.");
    let counted = chat
        .working_memory_page(&fixture.repo)
        .unwrap()
        .deletable
        .project
        .token;
    let seen = fixture.seen(&later);
    chat.edit_working_memory(&fixture.repo, &later, &seen, texts("Changed", "Ask first."))
        .unwrap();
    assert_eq!(
        chat.delete_all_working_memories(&fixture.repo, false, &counted)
            .unwrap(),
        None
    );
    assert_eq!(fixture.memory(&later).0.title, "Changed");
}

#[test]
fn the_choice_between_two_versions_is_only_taken_as_shown() {
    let fixture = Fixture::new("held");
    let engine = fixture.engine();
    let chat = &engine.chat_orchestrator;
    let here = fixture.project_scope(&engine);
    let id = fixture.add(here.clone(), "Mine", "Use tabs.");
    let seen = fixture.seen(&id);
    chat.edit_working_memory(
        &fixture.repo,
        &id,
        &seen,
        texts("My edit", "Use tabs everywhere."),
    )
    .unwrap();
    let newer = NewWorkingMemory {
        title: "Damaian newer".into(),
        text: "Use spaces.".into(),
        reason: None,
        how_to_apply: None,
        kind: WorkingMemoryKind::HowToWork,
        scope: here.clone(),
    };
    fixture.store().hold(&id, newer).unwrap();
    let page = chat.working_memory_page(&fixture.repo).unwrap();
    assert_eq!(page.project.len(), 1);
    assert!(page.project[0].has_newer);
    assert!(page.project[0].edited_by_user);

    let viewed = chat
        .view_project_working_memory(&fixture.repo, &id)
        .unwrap()
        .unwrap();
    assert_eq!(viewed.memory.title, "My edit");
    let held = viewed.held.expect("the held version is shown");
    assert_eq!(held.title, "Damaian newer");
    assert!(!held.texts_hash.is_empty());
    let mut wrong = SeenWorkingMemory {
        version: held.version + 1,
        texts_hash: held.texts_hash.clone(),
    };
    assert_eq!(
        chat.resolve_working_memory(&fixture.repo, &id, &wrong, true)
            .unwrap(),
        WorkingMemoryChange::ChangedSince
    );
    wrong.version = held.version;
    wrong.texts_hash = "not the hash".into();
    assert_eq!(
        chat.resolve_working_memory(&fixture.repo, &id, &wrong, true)
            .unwrap(),
        WorkingMemoryChange::ChangedSince
    );
    let seen_held = SeenWorkingMemory {
        version: held.version,
        texts_hash: held.texts_hash.clone(),
    };
    assert_eq!(
        chat.resolve_working_memory(&fixture.repo, &id, &seen_held, true)
            .unwrap(),
        WorkingMemoryChange::Done
    );
    let viewed = chat
        .view_project_working_memory(&fixture.repo, &id)
        .unwrap()
        .unwrap();
    assert_eq!(viewed.memory.title, "Damaian newer");
    assert!(!viewed.memory.edited_by_user);
    assert_eq!(viewed.held, None);
    assert!(!chat.working_memory_page(&fixture.repo).unwrap().project[0].has_newer);
    // Nothing waits any more, so a second choice has nothing to choose.
    assert_eq!(
        chat.resolve_working_memory(&fixture.repo, &id, &seen_held, true)
            .unwrap(),
        WorkingMemoryChange::ChangedSince
    );

    // Keeping the user's version leaves it as it is and removes the other.
    let second = fixture.add(here.clone(), "Mine again", "Ask before pushing.");
    let seen = fixture.seen(&second);
    chat.edit_working_memory(
        &fixture.repo,
        &second,
        &seen,
        texts("Still mine", "Ask first."),
    )
    .unwrap();
    fixture
        .store()
        .hold(
            &second,
            NewWorkingMemory {
                title: "Damaian again".into(),
                text: "Push freely.".into(),
                reason: None,
                how_to_apply: None,
                kind: WorkingMemoryKind::HowToWork,
                scope: here,
            },
        )
        .unwrap();
    let held = chat
        .view_project_working_memory(&fixture.repo, &second)
        .unwrap()
        .unwrap()
        .held
        .unwrap();
    assert_eq!(
        chat.resolve_working_memory(
            &fixture.repo,
            &second,
            &SeenWorkingMemory {
                version: held.version,
                texts_hash: held.texts_hash,
            },
            false,
        )
        .unwrap(),
        WorkingMemoryChange::Done
    );
    let viewed = chat
        .view_project_working_memory(&fixture.repo, &second)
        .unwrap()
        .unwrap();
    assert_eq!(viewed.memory.title, "Still mine");
    assert!(viewed.memory.edited_by_user);
    assert_eq!(viewed.held, None);
}
