//! Spec 125 Task 4: the conversation shows what was saved. The lines about
//! working memories, the view with the user's sentence, Undo and moving a
//! memory between this project and all projects.
//!
//! Every test writes to folders of its own below the system's temporary folder.

#[path = "support/engines.rs"]
mod engines;

use engines::without_setup_step;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use workspace_engine::hash::create_id;
use workspace_engine::{
    AuditLog, CancelToken, ChatTurnOptions, ClientError, Config, MockModelAdapter,
    ModelProviderConfig, NewWorkingMemory, SecretScanner, StoredWorkingMemory, ToolCall,
    TurnProgress, TurnSink, WorkingMemory, WorkingMemoryEventKind, WorkingMemoryKind,
    WorkingMemoryLine, WorkingMemoryMove, WorkingMemoryScope, WorkingMemoryStore,
    WorkingMemoryUndo, WorkspaceEngine,
};

const QUOTE: &str = "Don't push, I always do that myself.";
const TITLE: &str = "The user pushes, never Damaian";
const TEXT: &str = "The user pushes the branch themselves; Damaian never pushes.";

struct Fixture {
    base: PathBuf,
    repo: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "damaian-working-memory-view-{name}-{}",
            create_id("t")
        ));
        let repo = base.join("repo");
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join("README.md"), "# Working memory view test\n").unwrap();
        Self { base, repo }
    }

    fn other_repo(&self) -> PathBuf {
        let repo = self.base.join("other");
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join("README.md"), "# Another project\n").unwrap();
        repo
    }

    fn data_dir(&self) -> PathBuf {
        self.base.join("data")
    }

    fn config(&self) -> Config {
        let mut config = Config {
            data_dir: self.data_dir(),
            enable_index_watcher: false,
            ..Config::default()
        };
        config.model_providers.push(mock_provider());
        config.model_provider = "mock".to_string();
        config.model_name = "mock".to_string();
        config
    }

    fn engine(&self) -> WorkspaceEngine {
        self.engine_with(true, true)
    }

    fn engine_with(&self, enabled: bool, all_projects: bool) -> WorkspaceEngine {
        let mut config = self.config();
        config.working_memory_enabled = enabled;
        config.working_memory_all_projects_enabled = all_projects;
        let mut engine = without_setup_step(config);
        // The rollout constant is on since Task 4; naming the feature keeps
        // this test independent of it.
        engine.chat_orchestrator.enable_working_memory_for_tests();
        engine
    }

    fn store(&self) -> WorkingMemoryStore {
        let scanner = SecretScanner::new(Vec::new());
        let audit = AuditLog::new(self.data_dir(), true, scanner.clone());
        WorkingMemoryStore::new(self.data_dir(), scanner, audit)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn mock_provider() -> ModelProviderConfig {
    ModelProviderConfig {
        id: "mock".to_string(),
        label: "Mock".to_string(),
        base_url: String::new(),
        api_key_env: String::new(),
        models: vec!["mock".to_string()],
        supports_native_tools: true,
        max_output_tokens: None,
        context_token_budget: None,
        context_window: None,
        provider_reports_usage: true,
        price_per_million_input_tokens: None,
        price_per_million_output_tokens: None,
        price_per_million_cached_input_tokens: None,
        supports_explicit_cache_breakpoints: false,
        supports_image_input: None,
        image_token_rule: None,
    }
}

struct Turn {
    session: String,
    progress: Vec<TurnProgress>,
}

fn save_call(title: &str, text: &str, quote: &str) -> (&'static str, Value) {
    (
        "save_memory",
        json!({
            "title": title,
            "text": text,
            "kind": "how_to_work",
            "quote": quote,
        }),
    )
}

fn save_update_call(id: &str, title: &str, text: &str, quote: &str) -> (&'static str, Value) {
    (
        "save_memory",
        json!({
            "id": id,
            "title": title,
            "text": text,
            "kind": "how_to_work",
            "quote": quote,
        }),
    )
}

fn run_turn(
    engine: &WorkspaceEngine,
    repo: &Path,
    session: Option<&str>,
    prompt: &str,
    calls: &[(&str, Value)],
) -> Turn {
    let mut responses = vec![String::new(); calls.len()];
    responses.push("Done.".to_string());
    let mut tool_calls: Vec<Vec<ToolCall>> = calls
        .iter()
        .enumerate()
        .map(|(number, (name, arguments))| {
            vec![ToolCall {
                id: format!("call_{number}"),
                name: name.to_string(),
                arguments_json: arguments.to_string(),
            }]
        })
        .collect();
    tool_calls.push(Vec::new());
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(responses, tool_calls);
    let mut progress = Vec::new();
    let result = {
        let cancel = CancelToken::new();
        let mut on_token = |_token: &str| {};
        let mut on_progress = |event: TurnProgress| progress.push(event);
        let mut sink = TurnSink {
            on_token: &mut on_token,
            on_progress: &mut on_progress,
            cancel: &cancel,
            steering: None,
        };
        engine
            .chat_orchestrator
            .ask_with_session_with_options(
                repo,
                prompt,
                &[],
                session,
                &mut adapter,
                &mut sink,
                ChatTurnOptions {
                    typed: true,
                    ..ChatTurnOptions::interactive()
                },
            )
            .unwrap()
    };
    Turn {
        session: result.session.id,
        progress,
    }
}

fn live_lines(progress: &[TurnProgress]) -> Vec<WorkingMemoryLine> {
    progress
        .iter()
        .filter_map(|event| match event {
            TurnProgress::WorkingMemory(line) => Some(line.clone()),
            _ => None,
        })
        .collect()
}

fn saved_memory(engine: &WorkspaceEngine, fixture: &Fixture, prompt: &str) -> (String, String) {
    let turn = run_turn(
        engine,
        &fixture.repo,
        None,
        prompt,
        &[save_call(TITLE, TEXT, prompt)],
    );
    let events = engine
        .session_store
        .working_memory_events(&turn.session)
        .unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].kind, WorkingMemoryEventKind::Saved);
    (turn.session, events[0].memory_id.clone())
}

fn memory_of(fixture: &Fixture, id: &str) -> WorkingMemory {
    match fixture.store().get(id).unwrap() {
        Some(StoredWorkingMemory::Readable { memory, .. }) => memory,
        other => panic!("expected a readable memory, got {other:?}"),
    }
}

/// Where the store keeps a memory, in its project folder or the user folder.
fn stored_file(fixture: &Fixture, id: &str) -> PathBuf {
    let working = fixture.data_dir().join("memory/working");
    let user = working.join("user").join(format!("{id}.md"));
    if user.exists() {
        return user;
    }
    for entry in fs::read_dir(working.join("project")).unwrap() {
        let path = entry.unwrap().path().join(format!("{id}.md"));
        if path.exists() {
            return path;
        }
    }
    panic!("no stored file for {id} under {}", working.display());
}

/// Copies the memory file until its folder holds the 200-memory limit.
fn fill_scope(fixture: &Fixture, memory: &WorkingMemory) {
    let file = stored_file(fixture, &memory.id);
    let folder = file.parent().unwrap().to_path_buf();
    let content = fs::read_to_string(&file).unwrap();
    for number in 1..200 {
        let other = format!("w_copy{number}");
        fs::write(
            folder.join(format!("{other}.md")),
            content.replace(&memory.id, &other),
        )
        .unwrap();
    }
    let scope = match &memory.scope {
        WorkingMemoryScope::Project(key) => WorkingMemoryScope::Project(key.clone()),
        WorkingMemoryScope::AllProjects => WorkingMemoryScope::AllProjects,
    };
    assert_eq!(fixture.store().list(&scope).unwrap().len(), 200);
}

#[test]
fn a_saved_memory_shows_a_line_live_and_after_a_reload() {
    let fixture = Fixture::new("saved-line");
    let engine = fixture.engine();
    let turn = run_turn(
        &engine,
        &fixture.repo,
        None,
        QUOTE,
        &[save_call(TITLE, TEXT, QUOTE)],
    );
    let live = live_lines(&turn.progress);
    assert_eq!(live.len(), 1, "{live:?}");
    let line = &live[0];
    assert_eq!(line.event.kind, WorkingMemoryEventKind::Saved);
    assert_eq!(line.event.title, TITLE);
    assert_eq!(line.event.scope, "project");
    assert_eq!(line.event.version, 1);
    assert!(line.can_move);
    let message = engine
        .session_store
        .read_messages(&turn.session)
        .unwrap()
        .into_iter()
        .find(|message| message.role == "user")
        .unwrap();
    assert_eq!(line.event.message_id.as_deref(), Some(message.id.as_str()));

    // The wire shape draws the title, the scope and the actions.
    let shape = serde_json::to_value(line).unwrap();
    assert_eq!(shape["kind"], "saved");
    assert_eq!(shape["title"], TITLE);
    assert_eq!(shape["scope"], "project");
    assert_eq!(shape["canMove"], true);

    // A reload reads the same line from the session log.
    let reloaded = fixture.engine();
    assert_eq!(
        reloaded
            .chat_orchestrator
            .working_memory_lines(&turn.session)
            .unwrap(),
        live
    );
}

#[test]
fn the_session_is_announced_before_the_first_memory_line() {
    let fixture = Fixture::new("first-message");
    let engine = fixture.engine();
    let prompt = "Remember that the user reviews every patch before it is applied.";
    let turn = run_turn(&engine, &fixture.repo, None, prompt, &[]);
    let events = engine
        .session_store
        .working_memory_events(&turn.session)
        .unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].kind, WorkingMemoryEventKind::Saved);
    let announced = turn
        .progress
        .iter()
        .position(|event| matches!(event, TurnProgress::Session(id) if id == &turn.session))
        .expect("the session is announced");
    let line = turn
        .progress
        .iter()
        .position(|event| matches!(event, TurnProgress::WorkingMemory(_)))
        .expect("the memory line is sent");
    assert!(
        announced < line,
        "the session is announced at {announced}, the memory line at {line}: {:?}",
        turn.progress
    );
}

#[test]
fn the_view_shows_the_memory_and_the_sentence_the_user_typed_without_storing_it() {
    let fixture = Fixture::new("view");
    let engine = fixture.engine();
    let prompt = format!(
        "Before the next task, please note this for later: {QUOTE} That is everything I wanted to say."
    );
    let turn = run_turn(
        &engine,
        &fixture.repo,
        None,
        &prompt,
        &[save_call(TITLE, TEXT, QUOTE)],
    );
    let session = turn.session;
    let events = engine
        .session_store
        .working_memory_events(&session)
        .unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
    let id = events[0].memory_id.clone();
    let message = engine
        .session_store
        .read_messages(&session)
        .unwrap()
        .into_iter()
        .find(|message| message.role == "user")
        .unwrap();
    assert_eq!(events[0].message_id.as_deref(), Some(message.id.as_str()));
    assert_eq!(events[0].quote.as_deref(), Some(QUOTE));
    let view = engine
        .chat_orchestrator
        .view_working_memory(&fixture.repo, &session, &id)
        .unwrap()
        .expect("the memory is visible here");
    assert_eq!(view.memory.id, id);
    assert_eq!(view.memory.title, TITLE);
    assert_eq!(view.memory.text, TEXT);
    assert_eq!(view.memory.reason, None);
    assert_eq!(view.memory.how_to_apply, None);
    assert_eq!(view.memory.kind, "how_to_work");
    assert_eq!(view.memory.scope, "project");
    assert_eq!(view.memory.version, 1);
    assert!(!view.memory.edited_by_user);
    // The checked sentence, not the whole message.
    assert_eq!(view.quote.as_deref(), Some(QUOTE));
    assert_ne!(view.quote.as_deref(), Some(prompt.as_str()));
    assert!(
        view.quote.as_deref().unwrap().chars().count() <= 300,
        "the quote stays bounded"
    );

    // The sentence is kept in the session's event, not in the memory file or
    // the audit log.
    let stored = fs::read_to_string(stored_file(&fixture, &id)).unwrap();
    assert!(!stored.contains("Don't push"), "{stored}");
    assert!(!stored.contains("I always do that myself"), "{stored}");
    let audit = fs::read_to_string(fixture.data_dir().join("audit").join("events.jsonl")).unwrap();
    assert!(audit.contains("working_memory_created"), "{audit}");
    for line in audit
        .lines()
        .filter(|line| line.contains("working_memory_"))
    {
        assert!(!line.contains("Don't push"), "{line}");
        assert!(!line.contains("I always do that myself"), "{line}");
    }

    // Another project sees nothing, and an unknown id is not available either.
    let other = fixture.other_repo();
    assert!(
        engine
            .chat_orchestrator
            .view_working_memory(&other, &session, &id)
            .unwrap()
            .is_none()
    );
    assert!(
        engine
            .chat_orchestrator
            .view_working_memory(&fixture.repo, &session, "w_missing")
            .unwrap()
            .is_none()
    );
}

#[test]
fn an_older_event_without_the_quote_shows_the_message_it_names() {
    let fixture = Fixture::new("older-event");
    let engine = fixture.engine();
    let prompt = format!("Before the next task: {QUOTE} Please keep that in mind.");
    let turn = run_turn(
        &engine,
        &fixture.repo,
        None,
        &prompt,
        &[save_call(TITLE, TEXT, QUOTE)],
    );
    let id = engine
        .session_store
        .working_memory_events(&turn.session)
        .unwrap()[0]
        .memory_id
        .clone();

    // Drop the quote from the stored event, as an event written before the
    // quote was kept looks.
    let log = fixture
        .data_dir()
        .join("sessions")
        .join(format!("{}.jsonl", turn.session));
    let content = fs::read_to_string(&log).unwrap();
    let rewritten: String = content
        .lines()
        .map(|line| {
            let mut event: Value = serde_json::from_str(line).unwrap();
            if event["eventType"] == "working_memory_event" {
                event["payload"].as_object_mut().unwrap().remove("quote");
            }
            format!("{event}\n")
        })
        .collect();
    fs::write(&log, rewritten).unwrap();

    let events = engine
        .session_store
        .working_memory_events(&turn.session)
        .unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].quote, None);
    assert!(events[0].message_id.is_some());
    let view = engine
        .chat_orchestrator
        .view_working_memory(&fixture.repo, &turn.session, &id)
        .unwrap()
        .expect("the memory is visible");
    assert_eq!(view.quote.as_deref(), Some(prompt.as_str()));
}

#[test]
fn an_updated_memory_adds_a_line_and_undo_brings_the_first_version_back() {
    let fixture = Fixture::new("updated");
    let engine = fixture.engine();
    let (session, id) = saved_memory(&engine, &fixture, QUOTE);
    let correction = "Ask me before you push the branch.";
    let updated_text = "The user decides when the branch is pushed.";
    let turn = run_turn(
        &engine,
        &fixture.repo,
        Some(&session),
        correction,
        &[save_update_call(&id, TITLE, updated_text, correction)],
    );
    let live = live_lines(&turn.progress);
    assert_eq!(live.len(), 1, "{live:?}");
    assert_eq!(live[0].event.kind, WorkingMemoryEventKind::Updated);
    assert_eq!(live[0].event.version, 2);
    assert_eq!(live[0].event.title, TITLE);
    assert!(live[0].can_move);

    let lines = engine
        .chat_orchestrator
        .working_memory_lines(&session)
        .unwrap();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0].event.kind, WorkingMemoryEventKind::Saved);
    assert_eq!(lines[1].event.kind, WorkingMemoryEventKind::Updated);
    assert!(!lines[0].can_move, "only the latest change can move");
    assert!(lines[1].can_move);

    let updated_view = engine
        .chat_orchestrator
        .view_working_memory(&fixture.repo, &session, &id)
        .unwrap()
        .expect("the updated memory is visible");
    assert_eq!(updated_view.memory.text, updated_text);
    assert_eq!(updated_view.quote.as_deref(), Some(correction));

    let undone = engine
        .chat_orchestrator
        .undo_working_memory(&session, &id, 2)
        .unwrap();
    let WorkingMemoryUndo::Undone(line) = undone else {
        panic!("expected the update to be taken back, got {undone:?}");
    };
    assert_eq!(line.event.kind, WorkingMemoryEventKind::Undone);
    assert_eq!(line.event.title, TITLE);
    assert_eq!(line.event.scope, "project");
    assert_eq!(line.event.version, 2);

    let restored = memory_of(&fixture, &id);
    assert_eq!(restored.version, 1);
    assert_eq!(restored.text, TEXT);
    let view = engine
        .chat_orchestrator
        .view_working_memory(&fixture.repo, &session, &id)
        .unwrap()
        .expect("the restored memory is visible");
    assert_eq!(view.memory.text, TEXT);
    // The current version is the first one again, so the view shows the
    // sentence of that version, not the sentence of the update that was taken
    // back.
    assert_eq!(view.quote.as_deref(), Some(QUOTE));

    // The restored version is the current one again and can move; the line of
    // the change that was taken back cannot.
    let lines = engine
        .chat_orchestrator
        .working_memory_lines(&session)
        .unwrap();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0].event.kind, WorkingMemoryEventKind::Saved);
    assert!(lines[0].can_move);
    assert_eq!(lines[1].event.kind, WorkingMemoryEventKind::Undone);
    assert!(!lines[1].can_move);
}

#[test]
fn undo_of_a_saved_memory_removes_it_and_another_session_cannot_act_on_it() {
    let fixture = Fixture::new("undo-saved");
    let engine = fixture.engine();
    let (session, id) = saved_memory(&engine, &fixture, QUOTE);

    // A second conversation in the same project shows no such version.
    let other_turn = run_turn(&engine, &fixture.repo, None, "A different question.", &[]);
    assert!(matches!(
        engine
            .chat_orchestrator
            .undo_working_memory(&other_turn.session, &id, 1),
        Err(ClientError::InvalidInput(_))
    ));
    assert!(matches!(
        engine.chat_orchestrator.move_working_memory(
            &fixture.repo,
            &other_turn.session,
            &id,
            1,
            true
        ),
        Err(ClientError::InvalidInput(_))
    ));
    assert_eq!(memory_of(&fixture, &id).version, 1);

    let undone = engine
        .chat_orchestrator
        .undo_working_memory(&session, &id, 1)
        .unwrap();
    let WorkingMemoryUndo::Undone(line) = undone else {
        panic!("expected the memory to be taken back, got {undone:?}");
    };
    assert_eq!(line.event.kind, WorkingMemoryEventKind::Undone);
    assert_eq!(line.event.title, TITLE);
    assert_eq!(line.event.scope, "project");
    assert!(fixture.store().get(&id).unwrap().is_none());

    let lines = engine
        .chat_orchestrator
        .working_memory_lines(&session)
        .unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].event.kind, WorkingMemoryEventKind::Undone);
    assert_eq!(lines[0].event.title, TITLE);
    assert!(!lines[0].can_move);

    // The view no longer has it, and another undo says it is gone.
    assert!(
        engine
            .chat_orchestrator
            .view_working_memory(&fixture.repo, &session, &id)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        engine
            .chat_orchestrator
            .undo_working_memory(&session, &id, 1)
            .unwrap(),
        WorkingMemoryUndo::Gone
    );
}

#[test]
fn undo_reports_when_the_memory_changed_was_deleted_or_too_old() {
    // Changed since: the line shows version 1 after the memory moved to 2.
    let fixture = Fixture::new("undo-changed");
    let engine = fixture.engine();
    let (session, id) = saved_memory(&engine, &fixture, QUOTE);
    assert!(matches!(
        engine
            .chat_orchestrator
            .move_working_memory(&fixture.repo, &session, &id, 1, true)
            .unwrap(),
        WorkingMemoryMove::Moved(_)
    ));
    assert_eq!(
        engine
            .chat_orchestrator
            .undo_working_memory(&session, &id, 1)
            .unwrap(),
        WorkingMemoryUndo::ChangedSince
    );
    assert_eq!(memory_of(&fixture, &id).version, 2);
    assert_eq!(
        engine
            .session_store
            .working_memory_events(&session)
            .unwrap()
            .iter()
            .filter(|event| event.kind == WorkingMemoryEventKind::Undone)
            .count(),
        0
    );

    // Gone: the file was deleted after the line was written.
    let fixture = Fixture::new("undo-gone");
    let engine = fixture.engine();
    let (session, id) = saved_memory(&engine, &fixture, QUOTE);
    let memory = memory_of(&fixture, &id);
    fixture.store().delete(&id, &memory.seen()).unwrap();
    assert_eq!(
        engine
            .chat_orchestrator
            .undo_working_memory(&session, &id, 1)
            .unwrap(),
        WorkingMemoryUndo::Gone
    );

    // Too old: the kept version before the current one is not there any more.
    let fixture = Fixture::new("undo-old");
    let engine = fixture.engine();
    let (session, id) = saved_memory(&engine, &fixture, QUOTE);
    let correction = "Ask me before you push the branch.";
    run_turn(
        &engine,
        &fixture.repo,
        Some(&session),
        correction,
        &[save_update_call(
            &id,
            TITLE,
            "The user decides when the branch is pushed.",
            correction,
        )],
    );
    assert_eq!(memory_of(&fixture, &id).version, 2);
    fs::remove_dir_all(fixture.data_dir().join("memory/working/versions").join(&id)).unwrap();
    assert_eq!(
        engine
            .chat_orchestrator
            .undo_working_memory(&session, &id, 2)
            .unwrap(),
        WorkingMemoryUndo::TooOld
    );
    assert_eq!(memory_of(&fixture, &id).version, 2);
}

#[test]
fn moving_a_memory_switches_its_scope_and_undo_puts_it_back() {
    let fixture = Fixture::new("move");
    let engine = fixture.engine();
    let (session, id) = saved_memory(&engine, &fixture, QUOTE);
    let saved_message = engine
        .session_store
        .working_memory_events(&session)
        .unwrap()[0]
        .message_id
        .clone();

    let moved = engine
        .chat_orchestrator
        .move_working_memory(&fixture.repo, &session, &id, 1, true)
        .unwrap();
    let WorkingMemoryMove::Moved(event) = moved else {
        panic!("expected the move to succeed, got {moved:?}");
    };
    assert_eq!(event.kind, WorkingMemoryEventKind::Moved);
    assert_eq!(event.scope, "all_projects");
    assert_eq!(event.version, 2);
    assert_eq!(event.title, TITLE);
    assert_eq!(event.message_id, saved_message);
    let memory = memory_of(&fixture, &id);
    assert_eq!(memory.scope, WorkingMemoryScope::AllProjects);
    assert_eq!(memory.version, 2);

    // A reload replaces the line the move was pressed in, as the page does
    // live: one line, now in the other scope.
    let lines = engine
        .chat_orchestrator
        .working_memory_lines(&session)
        .unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].event.kind, WorkingMemoryEventKind::Moved);
    assert_eq!(lines[0].event.scope, "all_projects");
    assert_eq!(lines[0].event.version, 2);
    assert!(lines[0].can_move);
    let view = engine
        .chat_orchestrator
        .view_working_memory(&fixture.repo, &session, &id)
        .unwrap()
        .expect("the moved memory is visible");
    assert_eq!(view.memory.scope, "all_projects");
    assert_eq!(view.quote.as_deref(), Some(QUOTE));

    // Undo brings back the line the move replaced, with its buttons, in this
    // project.
    let undone = engine
        .chat_orchestrator
        .undo_working_memory(&session, &id, 2)
        .unwrap();
    let WorkingMemoryUndo::Undone(line) = undone else {
        panic!("expected the move to be taken back, got {undone:?}");
    };
    assert_eq!(line.event.kind, WorkingMemoryEventKind::Saved);
    assert_eq!(line.event.scope, "project");
    assert_eq!(line.event.version, 1);
    assert!(line.can_move, "the restored line still offers to move");
    let restored = memory_of(&fixture, &id);
    assert_eq!(restored.version, 1);
    assert!(matches!(restored.scope, WorkingMemoryScope::Project(_)));
    let lines = engine
        .chat_orchestrator
        .working_memory_lines(&session)
        .unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].event.kind, WorkingMemoryEventKind::Saved);
    assert_eq!(lines[0].event.scope, "project");
    assert_eq!(lines[0].event.version, 1);
    assert!(lines[0].can_move, "the restored version can move again");

    // Out again from the restored line, then back, then undo once more: the
    // line the move back replaced comes back with its buttons.
    let moved = engine
        .chat_orchestrator
        .move_working_memory(&fixture.repo, &session, &id, 1, true)
        .unwrap();
    let WorkingMemoryMove::Moved(event) = moved else {
        panic!("expected the second move to succeed, got {moved:?}");
    };
    assert_eq!(event.scope, "all_projects");
    assert_eq!(event.version, 3);
    let back = engine
        .chat_orchestrator
        .move_working_memory(&fixture.repo, &session, &id, 3, false)
        .unwrap();
    let WorkingMemoryMove::Moved(event) = back else {
        panic!("expected the move back to succeed, got {back:?}");
    };
    assert_eq!(event.scope, "project");
    assert_eq!(event.version, 4);
    let undone = engine
        .chat_orchestrator
        .undo_working_memory(&session, &id, 4)
        .unwrap();
    let WorkingMemoryUndo::Undone(line) = undone else {
        panic!("expected the move back to be taken back, got {undone:?}");
    };
    assert_eq!(line.event.kind, WorkingMemoryEventKind::Moved);
    assert_eq!(line.event.scope, "all_projects");
    assert_eq!(line.event.version, 3);
    assert!(line.can_move);
    assert!(matches!(
        memory_of(&fixture, &id).scope,
        WorkingMemoryScope::AllProjects
    ));
    let lines = engine
        .chat_orchestrator
        .working_memory_lines(&session)
        .unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].event.kind, WorkingMemoryEventKind::Moved);
    assert_eq!(lines[0].event.scope, "all_projects");
    assert_eq!(lines[0].event.version, 3);
    assert!(lines[0].can_move);
}

#[test]
fn a_move_replaces_the_line_it_was_pressed_in_and_undo_brings_it_back() {
    let fixture = Fixture::new("move-updated");
    let engine = fixture.engine();
    let (session, id) = saved_memory(&engine, &fixture, QUOTE);
    let correction = "Ask me before you push the branch.";
    let updated_text = "The user decides when the branch is pushed.";
    run_turn(
        &engine,
        &fixture.repo,
        Some(&session),
        correction,
        &[save_update_call(&id, TITLE, updated_text, correction)],
    );
    let moved = engine
        .chat_orchestrator
        .move_working_memory(&fixture.repo, &session, &id, 2, true)
        .unwrap();
    let WorkingMemoryMove::Moved(event) = moved else {
        panic!("expected the move to succeed, got {moved:?}");
    };
    assert_eq!(event.scope, "all_projects");
    assert_eq!(event.version, 3);
    let lines = engine
        .chat_orchestrator
        .working_memory_lines(&session)
        .unwrap();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0].event.kind, WorkingMemoryEventKind::Saved);
    assert!(!lines[0].can_move);
    assert_eq!(lines[1].event.kind, WorkingMemoryEventKind::Moved);
    assert_eq!(lines[1].event.scope, "all_projects");
    assert_eq!(lines[1].event.version, 3);
    assert!(lines[1].can_move);

    let undone = engine
        .chat_orchestrator
        .undo_working_memory(&session, &id, 3)
        .unwrap();
    let WorkingMemoryUndo::Undone(line) = undone else {
        panic!("expected the move to be taken back, got {undone:?}");
    };
    assert_eq!(line.event.kind, WorkingMemoryEventKind::Updated);
    assert_eq!(line.event.scope, "project");
    assert_eq!(line.event.version, 2);
    assert!(line.can_move, "the restored updated line has its buttons");
    let lines = engine
        .chat_orchestrator
        .working_memory_lines(&session)
        .unwrap();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0].event.kind, WorkingMemoryEventKind::Saved);
    assert!(!lines[0].can_move);
    assert_eq!(lines[1].event.kind, WorkingMemoryEventKind::Updated);
    assert_eq!(lines[1].event.version, 2);
    assert!(lines[1].can_move);
    let view = engine
        .chat_orchestrator
        .view_working_memory(&fixture.repo, &session, &id)
        .unwrap()
        .expect("the restored memory is visible");
    assert_eq!(view.memory.text, updated_text);
    assert_eq!(view.quote.as_deref(), Some(correction));
}

#[test]
fn a_move_to_all_projects_is_refused_when_the_switch_is_off() {
    let fixture = Fixture::new("move-off");
    let engine = fixture.engine_with(true, false);
    let (session, id) = saved_memory(&engine, &fixture, QUOTE);
    assert_eq!(
        engine
            .chat_orchestrator
            .move_working_memory(&fixture.repo, &session, &id, 1, true)
            .unwrap(),
        WorkingMemoryMove::Off
    );
    let memory = memory_of(&fixture, &id);
    assert_eq!(memory.version, 1);
    assert!(matches!(memory.scope, WorkingMemoryScope::Project(_)));
    let events = engine
        .session_store
        .working_memory_events(&session)
        .unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].kind, WorkingMemoryEventKind::Saved);
    let lines = engine
        .chat_orchestrator
        .working_memory_lines(&session)
        .unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(!lines[0].can_move, "all projects is turned off here");
}

#[test]
fn a_move_to_all_projects_is_refused_when_that_scope_is_full() {
    let fixture = Fixture::new("move-full");
    let engine = fixture.engine();
    let (session, id) = saved_memory(&engine, &fixture, QUOTE);
    let user = fixture
        .store()
        .create(NewWorkingMemory {
            title: "Use tabs everywhere".to_string(),
            text: "The user prefers tabs in every project.".to_string(),
            reason: None,
            how_to_apply: None,
            kind: WorkingMemoryKind::HowToWork,
            scope: WorkingMemoryScope::AllProjects,
        })
        .unwrap();
    fill_scope(&fixture, &user);
    assert_eq!(
        engine
            .chat_orchestrator
            .move_working_memory(&fixture.repo, &session, &id, 1, true)
            .unwrap(),
        WorkingMemoryMove::Full
    );
    let memory = memory_of(&fixture, &id);
    assert_eq!(memory.version, 1);
    assert!(matches!(memory.scope, WorkingMemoryScope::Project(_)));
    let events = engine
        .session_store
        .working_memory_events(&session)
        .unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].kind, WorkingMemoryEventKind::Saved);
    let lines = engine
        .chat_orchestrator
        .working_memory_lines(&session)
        .unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].can_move,
        "a refused move leaves the line as it was"
    );
}

#[test]
fn a_full_scope_shows_one_limit_line_live_and_after_a_reload() {
    let fixture = Fixture::new("limit-line");
    let engine = fixture.engine();
    let (session, id) = saved_memory(&engine, &fixture, QUOTE);
    fill_scope(&fixture, &memory_of(&fixture, &id));

    let prompt = "Deploy from the release script.";
    let turn = run_turn(
        &engine,
        &fixture.repo,
        Some(&session),
        prompt,
        &[save_call(
            "Deploy from the release script",
            "Run the release script.",
            prompt,
        )],
    );
    let live = live_lines(&turn.progress);
    assert_eq!(live.len(), 1, "{live:?}");
    assert_eq!(live[0].event.kind, WorkingMemoryEventKind::LimitReached);
    assert_eq!(live[0].event.scope, "project");
    assert_eq!(live[0].event.memory_id, "");
    assert_eq!(live[0].event.message_id, None);
    assert!(!live[0].can_move);
    let shape = serde_json::to_value(&live[0]).unwrap();
    assert_eq!(shape["kind"], "limit_reached");
    assert_eq!(shape["scope"], "project");

    // A second refused save in the same conversation does not repeat the line.
    let second_prompt = "Publish the package with the script.";
    let second = run_turn(
        &engine,
        &fixture.repo,
        Some(&session),
        second_prompt,
        &[save_call(
            "Publish from the release script",
            "Run the release script to publish.",
            second_prompt,
        )],
    );
    assert!(live_lines(&second.progress).is_empty());
    let limits = engine
        .session_store
        .working_memory_events(&session)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == WorkingMemoryEventKind::LimitReached)
        .count();
    assert_eq!(limits, 1, "the limit is said once in a conversation");

    let lines = engine
        .chat_orchestrator
        .working_memory_lines(&session)
        .unwrap();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0].event.kind, WorkingMemoryEventKind::Saved);
    assert_eq!(lines[1].event.kind, WorkingMemoryEventKind::LimitReached);
    assert_eq!(lines[1].event.scope, "project");
    assert!(!lines[1].can_move);
}
