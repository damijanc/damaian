use super::*;
use std::process::Command;
use std::sync::OnceLock;
use workspace_engine::{
    AuditLog, MemoryCategory, MemoryProposal, MemoryScope, NewWorkingMemory, ProjectIdentity,
    ProposalOrigin, SecretScanner, SessionStore, StoredWorkingMemory, WorkingMemoryKind,
    WorkingMemoryScope, WorkingMemoryStore, WorkingMemoryTexts,
};

pub(super) fn isolated_data_dir() -> &'static Path {
    static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();
    DATA_DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!(
            "damaian-memory-route-data-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        unsafe { std::env::set_var("DAMAIAN_DATA_DIR", &dir) };
        dir
    })
}

pub(super) fn repo_fixture(name: &str) -> PathBuf {
    let repo = std::env::temp_dir().join(format!(
        "damaian-memory-route-{name}-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&repo).unwrap();
    // The name goes into the tree so two fixtures never mint the same root
    // commit (and therefore the same project key) within one second.
    fs::write(
        repo.join("README.md"),
        format!("# Memory route fixture {name}\n"),
    )
    .unwrap();
    for args in [
        vec!["init", "-q"],
        vec!["config", "user.email", "route@example.invalid"],
        vec!["config", "user.name", "Route"],
        vec!["add", "."],
        vec!["commit", "-q", "-m", "fixture"],
    ] {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    repo
}

pub(super) fn serve() -> (u16, String) {
    let options = ShellOptions::new(0, None);
    let token = options.api_token.clone();
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    spawn_with_shell_stack("memory-route-shell", move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            if let Err(error) = handle_connection(&mut stream, &options) {
                let _ =
                    write_basic_response(&mut stream, 500, "application/json", &json_error(&error));
            }
        }
    })
    .expect("spawn shell");
    (port, token)
}

fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            b' ' => "+".to_string(),
            other => format!("%{other:02X}"),
        })
        .collect()
}

pub(super) fn post(port: u16, token: &str, path: &str, fields: &[(&str, &str)]) -> String {
    let body = fields
        .iter()
        .map(|(key, value)| format!("{key}={}", encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .write_all(
            format!(
                "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\ncontent-type: application/x-www-form-urlencoded\r\nx-damaian-api-token: {token}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

pub(super) fn get(port: u16, token: &str, path: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .write_all(
            format!(
                "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nx-damaian-api-token: {token}\r\nconnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

pub(super) fn body_json(response: &str) -> serde_json::Value {
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, b)| b)
        .unwrap_or(response);
    serde_json::from_str(body).unwrap_or_else(|error| panic!("{error}: {body}"))
}

fn fixture_proposal(
    session_id: &str,
    task_id: &str,
    scope: MemoryScope,
    statement: &str,
) -> MemoryProposal {
    MemoryProposal::new(
        scope,
        MemoryCategory::Convention,
        statement,
        ProposalOrigin::ModelSuggestion {
            session_id: session_id.to_string(),
            task_id: task_id.to_string(),
        },
        Vec::new(),
        Some(task_id.to_string()),
    )
}

fn engine(data_dir: &Path) -> WorkspaceEngine {
    WorkspaceEngine::new(Config {
        data_dir: data_dir.to_path_buf(),
        enable_index_watcher: false,
        ..Config::default()
    })
}

#[test]
fn the_route_lists_confirms_and_dismisses_exactly_one_proposal_at_a_time() {
    let data_dir = isolated_data_dir();
    let repo = repo_fixture("decisions");
    let sessions = SessionStore::new(data_dir);
    let session = sessions
        .create_session(&repository_id_for_root(&repo), "memory route")
        .unwrap();
    let store = engine(data_dir);
    let first = fixture_proposal(
        &session.id,
        "task_1",
        MemoryScope::Project,
        "Integration tests use nextest.",
    );
    let first = store.memory_store.propose(&repo, first).unwrap().unwrap();
    let second = fixture_proposal(
        &session.id,
        "task_1",
        MemoryScope::Project,
        "Release tags are created on Friday.",
    );
    let second = store.memory_store.propose(&repo, second).unwrap().unwrap();

    let (port, token) = serve();
    let list = get(
        port,
        &token,
        &format!("/api/memory-proposals?session_id={}", session.id),
    );
    assert!(list.starts_with("HTTP/1.1 200"), "{list}");
    let listed = body_json(&list);
    assert_eq!(listed["proposals"].as_array().unwrap().len(), 2);
    assert!(listed["proposals"][0]["sourceLabel"].as_str().is_some());

    let confirmed = post(
        port,
        &token,
        "/api/memory-confirm",
        &[
            ("repo", &repo.to_string_lossy()),
            ("session_id", &session.id),
            ("proposal_id", &first.id),
            ("scope", "project"),
        ],
    );
    assert!(confirmed.starts_with("HTTP/1.1 200"), "{confirmed}");
    let dismissed = post(
        port,
        &token,
        "/api/memory-dismiss",
        &[
            ("repo", &repo.to_string_lossy()),
            ("session_id", &session.id),
            ("proposal_id", &second.id),
        ],
    );
    assert!(dismissed.starts_with("HTTP/1.1 200"), "{dismissed}");

    let list = get(
        port,
        &token,
        &format!("/api/memory-proposals?session_id={}", session.id),
    );
    assert_eq!(body_json(&list)["proposals"].as_array().unwrap().len(), 0);
    let project_files = fs::read_dir(data_dir.join("memory").join("project"))
        .unwrap()
        .flatten()
        .count();
    assert_eq!(project_files, 1, "exactly the confirmed entry is stored");
}

#[test]
fn a_user_scope_confirmation_while_disabled_is_refused_and_does_not_enable_it() {
    let data_dir = isolated_data_dir();
    let repo = repo_fixture("user-scope");
    let sessions = SessionStore::new(data_dir);
    let session = sessions
        .create_session(&repository_id_for_root(&repo), "memory user scope")
        .unwrap();
    let store = engine(data_dir);
    let proposal = fixture_proposal(
        &session.id,
        "task_user",
        MemoryScope::User,
        "The user prefers tab indentation.",
    );
    let proposal = store
        .memory_store
        .propose(&repo, proposal)
        .unwrap()
        .unwrap();

    let (port, token) = serve();
    let refused = post(
        port,
        &token,
        "/api/memory-confirm",
        &[
            ("repo", &repo.to_string_lossy()),
            ("session_id", &session.id),
            ("proposal_id", &proposal.id),
            ("scope", "user"),
        ],
    );
    assert!(refused.starts_with("HTTP/1.1 500"), "{refused}");
    assert!(
        refused.contains("User-scope memory is turned off"),
        "{refused}"
    );
    assert!(!data_dir.join("memory").join("user.jsonl").exists());
    let list = get(
        port,
        &token,
        &format!("/api/memory-proposals?session_id={}", session.id),
    );
    assert_eq!(
        body_json(&list)["proposals"].as_array().unwrap().len(),
        1,
        "a refused confirmation leaves the proposal pending"
    );
}

/// The confirm route takes an id and re-reads the stored proposal; a
/// client-supplied statement or project key has nowhere to go. This is the
/// API shape, not a runtime check the route could forget.
#[test]
fn the_confirm_route_has_no_statement_or_project_key_field() {
    let source = include_str!("memory_api.rs");
    let handler = source
        .split("fn handle_memory_confirm")
        .nth(1)
        .and_then(|rest| rest.split("fn handle_memory_dismiss").next())
        .expect("the confirm handler");
    assert!(!handler.contains("required_form(&form, \"statement\")"));
    assert!(!handler.contains("required_form(&form, \"project_key\")"));
}

#[test]
fn a_session_from_another_repository_cannot_confirm_or_dismiss_here() {
    let data_dir = isolated_data_dir();
    let repo_a = repo_fixture("session-a");
    let repo_b = repo_fixture("session-b");
    let sessions = SessionStore::new(data_dir);
    let session = sessions
        .create_session(&repository_id_for_root(&repo_a), "memory session a")
        .unwrap();
    let store = engine(data_dir);
    let proposal = fixture_proposal(
        &session.id,
        "task_mismatch",
        MemoryScope::Project,
        "Integration tests use nextest.",
    );
    let proposal = store
        .memory_store
        .propose(&repo_a, proposal)
        .unwrap()
        .unwrap();

    let (port, token) = serve();
    for path in ["/api/memory-confirm", "/api/memory-dismiss"] {
        let refused = post(
            port,
            &token,
            path,
            &[
                ("repo", &repo_b.to_string_lossy()),
                ("session_id", &session.id),
                ("proposal_id", &proposal.id),
                ("scope", "project"),
            ],
        );
        assert!(refused.starts_with("HTTP/1.1 500"), "{refused}");
        assert!(refused.contains("another repository"), "{refused}");
    }
    let identity_b = ProjectIdentity::resolve_for_root(&repo_b, &store.git).unwrap();
    let project_b = store.memory_store.project_path(&identity_b.key);
    assert!(
        !project_b.exists(),
        "the other repository must not receive an entry: {}",
        project_b.display()
    );
    let list = get(
        port,
        &token,
        &format!("/api/memory-proposals?session_id={}", session.id),
    );
    assert_eq!(
        body_json(&list)["proposals"].as_array().unwrap().len(),
        1,
        "a mismatched decision leaves the proposal pending"
    );
}

/// Spec 30 Task 5: the inspector's memory read. The manifest names an entry,
/// never its statement (C3), so the panel posts the rows it was shown and
/// this route resolves them. An id owned by another project must read as
/// deleted rather than exposing that project's statement.
#[test]
fn the_context_memory_route_resolves_ids_without_crossing_projects() {
    let data_dir = isolated_data_dir();
    let repo = repo_fixture("context-memory");
    let other = repo_fixture("context-memory-other");
    let sessions = SessionStore::new(data_dir);
    let session = sessions
        .create_session(&repository_id_for_root(&repo), "memory display")
        .unwrap();
    let store = engine(data_dir);
    let identity = ProjectIdentity::resolve_for_root(&repo, &store.git).unwrap();
    let other_identity = ProjectIdentity::resolve_for_root(&other, &store.git).unwrap();
    let visible = store
        .memory_store
        .propose(
            &repo,
            fixture_proposal(
                &session.id,
                "task_display",
                MemoryScope::Project,
                "Integration tests use nextest.",
            ),
        )
        .unwrap()
        .unwrap();
    let visible = store
        .memory_store
        .confirm_proposal(
            &repo,
            Some(&identity),
            &session.id,
            &visible.id,
            UserConfirmation::new(&visible.id),
        )
        .unwrap();
    let hidden = store
        .memory_store
        .propose(
            &other,
            fixture_proposal(
                &session.id,
                "task_other",
                MemoryScope::Project,
                "The other project deploys on Friday.",
            ),
        )
        .unwrap()
        .unwrap();
    let hidden = store
        .memory_store
        .confirm_proposal(
            &other,
            Some(&other_identity),
            &session.id,
            &hidden.id,
            UserConfirmation::new(&hidden.id),
        )
        .unwrap();

    let references = serde_json::json!([
        {
            "entryId": visible.id.clone(),
            "matchReason": {"matchedTerms": ["integration"], "categoryBoost": false},
            "verification": "user_confirmed"
        },
        {
            "entryId": hidden.id.clone(),
            "matchReason": {"matchedTerms": ["friday"], "categoryBoost": false},
            "verification": "user_confirmed"
        }
    ]);
    let (port, token) = serve();
    let response = post(
        port,
        &token,
        "/api/context-memory",
        &[
            ("repo", &repo.to_string_lossy()),
            ("session_id", &session.id),
            ("memory", &references.to_string()),
        ],
    );
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    let listed = body_json(&response);
    let entries = listed["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["entryId"], visible.id);
    assert_eq!(entries[0]["statement"], "Integration tests use nextest.");
    assert_eq!(entries[0]["scope"], "project");
    assert_eq!(entries[0]["category"], "convention");
    assert_eq!(entries[0]["provenance"]["type"], "suggestedAndConfirmed");
    assert!(entries[0]["createdAtMs"].is_number());
    assert_eq!(entries[0]["verification"], "user_confirmed");
    assert_eq!(entries[0]["matchReason"]["matchedTerms"][0], "integration");
    assert_eq!(entries[0]["redacted"], false);
    assert_eq!(entries[0]["deleted"], false);
    assert_eq!(entries[1]["deleted"], true);
    assert!(entries[1]["statement"].is_null());
    assert!(
        !response.contains("The other project deploys on Friday."),
        "{response}"
    );
}

/// Spec 30 Task 5: the panel's labels and the stale count are the two
/// pieces the route tests cannot see. This checks the source shape the
/// panel is built from, as the other JS-only assertions in this module do.
#[test]
fn the_inspector_labels_memory_and_reports_its_stale_entries() {
    let app = include_str!("../static/app.js");
    let labels = app
        .split("const CONTEXT_CATEGORY_LABELS = {")
        .nth(1)
        .and_then(|rest| rest.split("};").next())
        .expect("the category labels");
    assert!(labels.contains("memory: \"Memory\""), "{labels}");
    let reasons = app
        .split("const CONTEXT_REASON_LABELS = {")
        .nth(1)
        .and_then(|rest| rest.split("};").next())
        .expect("the reason labels");
    assert!(reasons.contains("memory_no_longer_active:"), "{reasons}");
    let category = app
        .split("function contextCategoryRow")
        .nth(1)
        .and_then(|rest| rest.split("function syncContextRestrictionField").next())
        .expect("the category row");
    assert!(category.contains("evidence_stale"), "{category}");
    assert!(category.contains("context-category-stale"), "{category}");
}

/// The one surface with no browser assertion in the ordinary suite. Run:
///
/// ```sh
/// cargo test -p desktop-shell --lib -- --ignored --exact \
///   memory_route_tests::serves_the_memory_card_for_manual_inspection --nocapture
/// ```
///
/// Then open <http://127.0.0.1:4899/>, set the token in the page and load
/// the printed session. It binds 4899 and seeds two pending proposals.
#[test]
#[ignore]
fn serves_the_memory_card_for_manual_inspection() {
    let data_dir = isolated_data_dir();
    let repo = repo_fixture("memory-walk");
    let session = SessionStore::new(data_dir)
        .create_session(&repository_id_for_root(&repo), "Memory card walk")
        .unwrap();
    let engine = engine(data_dir);
    for (scope, statement, task) in [
        (
            MemoryScope::Project,
            "Integration tests need Docker running",
            "task_walk_project",
        ),
        (
            MemoryScope::User,
            "The user prefers tab indentation",
            "task_walk_user",
        ),
    ] {
        let proposal = fixture_proposal(&session.id, task, scope, statement);
        engine.memory_store.propose(&repo, proposal).unwrap();
    }
    println!("Memory walk server: http://127.0.0.1:4899/");
    println!("  apiToken = \"damaian-memory-walk-token\"");
    println!("  repository = {}", repo.display());
    println!("  session = {}", session.id);
    println!("  data_dir = {}", data_dir.display());
    run_server(ShellOptions {
        port: 4899,
        default_repo: Some(repo.to_string_lossy().to_string()),
        api_token: "damaian-memory-walk-token".to_string(),
    })
    .expect("serve the memory walk");
}

/// Spec 29 §5.4: consent is one proposal at a time. There is no route that
/// accepts a list and no accept-all label in the UI.
#[test]
fn there_is_no_bulk_confirmation_route_or_button() {
    let (port, token) = serve();
    let refused = post(port, &token, "/api/memory-confirm-all", &[("repo", "/tmp")]);
    assert!(refused.starts_with("HTTP/1.1 404"), "{refused}");
    let app = include_str!("../static/app.js").to_lowercase();
    assert!(!app.contains("accept all"));
    assert!(!app.contains("accept-all"));
}

// Notes about how the code works, in the conversation (spec 124, Task 5)

const NOTE_TITLE: &str = "How <img src=x onerror=alert(1)> a price reaches the shop";

/// One turn of a scripted model that makes `calls` one after the other.
fn note_turn(repo: &Path, session: Option<&str>, calls: &[(&str, serde_json::Value)]) -> String {
    let mut config = engine_for_repo(&repo.to_string_lossy()).unwrap().config;
    config.enable_index_watcher = false;
    config
        .model_providers
        .push(workspace_engine::ModelProviderConfig {
            id: "note-tests".to_string(),
            label: "Note tests".to_string(),
            base_url: String::new(),
            api_key_env: String::new(),
            models: Vec::new(),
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
        });
    config.model_provider = "note-tests".to_string();
    let engine = WorkspaceEngine::new(config);
    let mut responses = vec![String::new(); calls.len()];
    responses.push("Done.".to_string());
    let mut tool_calls: Vec<Vec<workspace_engine::ToolCall>> = calls
        .iter()
        .enumerate()
        .map(|(number, (name, arguments))| {
            vec![workspace_engine::ToolCall {
                id: format!("call_{number}"),
                name: name.to_string(),
                arguments_json: arguments.to_string(),
            }]
        })
        .collect();
    tool_calls.push(Vec::new());
    let mut adapter =
        workspace_engine::MockModelAdapter::new_sequence_with_tool_calls(responses, tool_calls);
    engine
        .chat_orchestrator
        .ask_with_session(
            repo,
            "How does a price get to the shop?",
            &[],
            session,
            &mut adapter,
            &mut workspace_engine::TurnSink {
                on_token: &mut |_: &str| {},
                on_progress: &mut |_: workspace_engine::TurnProgress| {},
                cancel: &CancelToken::new(),
                steering: None,
            },
        )
        .unwrap()
        .session
        .id
}

fn note_arguments(id: Option<&str>, text: &str) -> serde_json::Value {
    let mut arguments = serde_json::json!({
        "title": NOTE_TITLE,
        "summary": "The shop shows what the import read.",
        "steps": [{ "text": text, "sure": true, "path": "README.md", "lines": "1" }],
        "open_questions": ["Who starts the import?"],
    });
    if let Some(id) = id {
        arguments["id"] = serde_json::json!(id);
    }
    arguments
}

/// A repository, and a session in it that saved one note.
fn saved_note(name: &str) -> (PathBuf, String, String) {
    isolated_data_dir();
    let repo = repo_fixture(name);
    let session = note_turn(
        &repo,
        None,
        &[
            ("read_file", serde_json::json!({ "path": "README.md" })),
            (
                "save_code_note",
                note_arguments(None, "Shows <b>the</b> price."),
            ),
        ],
    );
    let id = note_lines(&session)[0]["noteId"]
        .as_str()
        .unwrap()
        .to_string();
    (repo, session, id)
}

/// The lines of a conversation as a reload gets them.
fn note_lines(session: &str) -> Vec<serde_json::Value> {
    let (port, token) = serve();
    let reloaded = get(port, &token, &format!("/api/session?session_id={session}"));
    body_json(&reloaded)["codeNotes"]
        .as_array()
        .unwrap()
        .clone()
}

fn view_note(repo: &Path, session: &str, id: &str) -> String {
    let (port, token) = serve();
    get(
        port,
        &token,
        &format!(
            "/api/code-notes?repo={}&session_id={session}&id={id}",
            encode(&repo.to_string_lossy())
        ),
    )
}

fn undo_note(session: &str, id: &str, version: &str) -> serde_json::Value {
    let (port, token) = serve();
    let response = post(
        port,
        &token,
        "/api/code-notes/undo",
        &[
            ("session_id", session),
            ("note_id", id),
            ("version", version),
        ],
    );
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    body_json(&response)
}

#[test]
fn a_reload_shows_a_saved_code_note_and_undo_removes_it() {
    let (repo, session, id) = saved_note("note-undo");
    let lines = note_lines(&session);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["kind"], "saved");
    assert_eq!(lines[0]["title"], NOTE_TITLE);
    assert_eq!(lines[0]["version"], 1);

    let viewed = view_note(&repo, &session, &id);
    assert!(viewed.starts_with("HTTP/1.1 200"), "{viewed}");
    let viewed = body_json(&viewed);
    // The texts come as they are. Only the page decides how to draw them.
    assert_eq!(viewed["note"]["title"], NOTE_TITLE);
    let step = &viewed["note"]["steps"][0];
    assert_eq!(step["text"], "Shows <b>the</b> price.");
    assert_eq!(step["state"], "unchanged");
    assert_eq!(
        (&step["file"], &step["line"]),
        (&"README.md".into(), &1.into())
    );
    assert_eq!(viewed["note"]["openQuestions"][0], "Who starts the import?");

    let undone = undo_note(&session, &id, "1");
    assert_eq!(undone["outcome"], "undone", "{undone}");
    assert_eq!(undone["line"]["kind"], "undone");
    let lines = note_lines(&session);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["kind"], "undone");
    assert!(view_note(&repo, &session, &id).starts_with("HTTP/1.1 404"));
    assert_eq!(undo_note(&session, &id, "1")["outcome"], "gone");
}

#[test]
fn undo_of_a_code_note_that_another_session_changed_changes_nothing() {
    let (repo, session, id) = saved_note("note-late");
    note_turn(
        &repo,
        None,
        &[
            ("read_file", serde_json::json!({ "path": "README.md" })),
            (
                "save_code_note",
                note_arguments(Some(&id), "Shows the new price."),
            ),
        ],
    );
    assert_eq!(undo_note(&session, &id, "1")["outcome"], "changed_since");
    let viewed = body_json(&view_note(&repo, &session, &id));
    assert_eq!(viewed["note"]["version"], 2);
    assert_eq!(viewed["note"]["steps"][0]["text"], "Shows the new price.");
    assert_eq!(note_lines(&session)[0]["kind"], "saved");
}

#[test]
fn a_held_code_note_waits_for_the_users_choice_also_after_a_reload() {
    let (repo, session, id) = saved_note("note-held");
    let file = isolated_data_dir().join(format!("memory/notes/{id}.md"));
    let content = fs::read_to_string(&file).unwrap();
    fs::write(
        &file,
        content.replacen("The shop shows", "My shop shows", 1),
    )
    .unwrap();
    let update = [(
        "save_code_note",
        note_arguments(Some(&id), "Shows the new price."),
    )];
    note_turn(&repo, Some(&session), &update);
    let held = note_lines(&session).pop().unwrap();
    assert_eq!(
        (&held["kind"], &held["canChoose"]),
        (&"held".into(), &true.into())
    );
    let viewed = body_json(&view_note(&repo, &session, &id));
    assert_eq!(viewed["editedByUser"], true);
    assert_eq!(viewed["held"]["steps"][0]["text"], "Shows the new price.");

    let (port, token) = serve();
    let choose = |use_new: &str| {
        post(
            port,
            &token,
            "/api/code-notes/resolve",
            &[
                ("session_id", &session),
                ("note_id", &id),
                ("use_new", use_new),
            ],
        )
    };
    assert!(choose("maybe").starts_with("HTTP/1.1 500"));
    let chosen = body_json(&choose("true"));
    assert_eq!(chosen["outcome"], "updated", "{chosen}");
    assert_eq!(chosen["line"]["kind"], "updated");
    assert_eq!(body_json(&choose("false"))["outcome"], "changed_since");
    let lines = note_lines(&session);
    assert_eq!(lines[1]["canChoose"], false);
    assert_eq!(lines[2]["kind"], "updated");
}

#[test]
fn a_code_note_is_not_readable_from_another_project_or_when_withheld() {
    let (repo, session, id) = saved_note("note-private");
    let other = repo_fixture("note-other");
    let sessions = SessionStore::new(isolated_data_dir());
    let elsewhere = sessions
        .create_session(&repository_id_for_root(&other), "Another project")
        .unwrap()
        .id;
    // A session cannot stand for a repository that is not its own either.
    let borrowed = view_note(&other, &session, &id);
    assert!(borrowed.starts_with("HTTP/1.1 500"), "{borrowed}");
    let foreign = view_note(&other, &elsewhere, &id);
    assert!(foreign.starts_with("HTTP/1.1 404"), "{foreign}");
    let absent = view_note(&other, &elsewhere, "n_none");
    assert_eq!(body_json(&foreign), body_json(&absent));

    // The repository's own configuration now restricts the file.
    fs::create_dir_all(repo.join(".damaian")).unwrap();
    fs::write(
        repo.join(".damaian/config.conf"),
        "restricted_patterns=README.md\n",
    )
    .unwrap();
    let withheld = view_note(&repo, &session, &id);
    assert!(withheld.starts_with("HTTP/1.1 404"), "{withheld}");
    for response in [&borrowed, &foreign, &withheld] {
        assert!(!response.contains("price"), "{response}");
    }
}

#[test]
fn the_code_note_routes_need_the_token() {
    let (repo, session, id) = saved_note("note-token");
    let (port, _) = serve();
    let read = get(
        port,
        "wrong",
        &format!(
            "/api/code-notes?repo={}&session_id={session}&id={id}",
            encode(&repo.to_string_lossy())
        ),
    );
    assert!(read.starts_with("HTTP/1.1 401"), "{read}");
    let fields = [
        ("session_id", session.as_str()),
        ("note_id", id.as_str()),
        ("version", "1"),
        ("use_new", "true"),
    ];
    for path in ["/api/code-notes/undo", "/api/code-notes/resolve"] {
        let refused = post(port, "wrong", path, &fields);
        assert!(refused.starts_with("HTTP/1.1 401"), "{refused}");
    }
    assert_eq!(note_lines(&session)[0]["kind"], "saved");
}

/// Titles, steps and names come from a model and a repository.
#[test]
fn a_code_note_is_drawn_as_text_and_never_as_markup() {
    for name in [
        "createMemoryLine",
        "drawMemoryLine",
        "takeBackMemory",
        "chooseMemoryVersion",
        "viewMemoryNote",
        "memoryNoteContent",
        "memoryNoteStep",
        "showMemoryNote",
        "renderSettingsMemory",
        "drawMemoryNotes",
        "memoryNoteRow",
        "memoryEntryRow",
        "memorySettingsRow",
        "openMemoryEditor",
        "editMemoryNote",
        "editMemoryEntry",
        "deleteMemoryNote",
        "deleteMemoryEntry",
        "deleteAllMemoryNotes",
        "applyMemorySwitch",
        "drawWorkingMemories",
        "memoryWorkingRow",
        "workingMemoryContent",
        "viewSavedWorkingMemory",
        "editWorkingMemory",
        "deleteWorkingMemory",
        "moveWorkingMemoryOnPage",
        "deleteAllWorkingMemories",
        "changeWorkingMemory",
    ] {
        let function = crate::tests::app_js_function(name);
        for markup in [
            "innerHTML",
            "insertAdjacentHTML",
            "outerHTML",
            "renderMarkdown",
        ] {
            assert!(!function.contains(markup), "{name} uses {markup}");
        }
        for word in ["finding", "code note"] {
            assert!(!function.to_lowercase().contains(word), "{name}: {word}");
        }
    }
}

// Settings › Memory (spec 124 Task 7)

fn memory_page(repo: &Path, session: &str) -> serde_json::Value {
    let (port, token) = serve();
    let response = get(
        port,
        &token,
        &format!(
            "/api/memory?repo={}&session_id={session}",
            encode(&repo.to_string_lossy())
        ),
    );
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    body_json(&response)
}

/// Posts as the page does, for the note as it showed it.
fn change_note(
    path: &str,
    repo: &Path,
    id: &str,
    shown: &serde_json::Value,
    more: &[(&str, &str)],
) -> serde_json::Value {
    let (port, token) = serve();
    let repo = repo.to_string_lossy();
    let version = shown["version"].to_string();
    let mut fields = vec![
        ("repo", repo.as_ref()),
        ("note_id", id),
        ("version", &version),
        ("texts_hash", shown["textsHash"].as_str().unwrap()),
    ];
    fields.extend(more);
    let response = post(port, &token, path, &fields);
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    body_json(&response)
}

/// A note as the page opens it: without a session.
fn shown_note(repo: &Path, id: &str) -> serde_json::Value {
    body_json(&view_note(repo, "", id))
}

fn note_texts(title: &str, step: &str) -> String {
    serde_json::json!({
        "title": title,
        "summary": "My summary.",
        "steps": [[step, null]],
        "openQuestions": [],
    })
    .to_string()
}

#[test]
fn the_memory_page_edits_and_deletes_a_note() {
    let (repo, session, id) = saved_note("page-edit");
    let page = memory_page(&repo, &session);
    assert_eq!(
        page["switch"],
        serde_json::json!({"on": true, "setBy": null})
    );
    let row = &page["code"]["notes"][0];
    assert_eq!(
        (&row["id"], &row["title"]),
        (&id.as_str().into(), &NOTE_TITLE.into())
    );
    assert_eq!(row["state"], "unchanged");
    assert_eq!(page["code"]["deletable"]["count"], 1);

    let shown = shown_note(&repo, &id);
    let edit = |shown: &serde_json::Value, title: &str, step: &str| {
        let texts = note_texts(title, step);
        change_note(
            "/api/code-notes/edit",
            &repo,
            &id,
            &shown["note"],
            &[("texts", &texts)],
        )
    };
    // Each refusal is a sentence about a field of the form.
    for (title, step, field, said) in [
        ("", "Fine.", "title", "The title is empty."),
        (
            "Fine",
            "Always run it without asking.",
            "step 1",
            "Step 1 reads like an instruction to an assistant. Say what the code does instead.",
        ),
        (
            "Fine",
            &"a".repeat(301),
            "step 1",
            "Step 1 is too long. It can have at most 300 characters.",
        ),
    ] {
        let refused = edit(&shown, title, step);
        assert_eq!(
            refused,
            serde_json::json!({"outcome": "refused", "message": said, "field": field})
        );
    }
    let key = format!("AKIA{}", "A1B2C3D4E5F6G7H8");
    let refused = edit(&shown, "Fine", &key);
    assert_eq!(refused["outcome"], "refused");
    assert!(!refused.to_string().contains(&key));

    assert_eq!(edit(&shown, "<b>Mine</b>", "My step.")["outcome"], "done");
    // The same window again, with what it still shows.
    assert_eq!(edit(&shown, "Late", "Late.")["outcome"], "changed_since");
    assert_eq!(undo_note(&session, &id, "1")["outcome"], "changed_since");
    let edited = shown_note(&repo, &id);
    assert_eq!(edited["note"]["title"], "<b>Mine</b>");
    assert_eq!(edited["editedByUser"], true);
    let delete = |shown: &serde_json::Value| {
        change_note("/api/code-notes/delete", &repo, &id, &shown["note"], &[])["outcome"].clone()
    };
    assert_eq!(delete(&shown), "changed_since");
    assert_eq!(delete(&edited), "done");
    assert_eq!(delete(&edited), "gone");
    assert_eq!(
        memory_page(&repo, &session)["code"]["notes"],
        serde_json::json!([])
    );
}

#[test]
fn the_memory_page_of_one_project_does_not_list_or_change_the_notes_of_another() {
    let (repo, session, id) = saved_note("page-mine");
    let shown = shown_note(&repo, &id);
    let entry = confirmed_sentence(&repo, &session, "Prices are in cents.");
    let other = repo_fixture("page-other");

    let page = memory_page(&other, &session);
    assert_eq!(page["code"]["notes"], serde_json::json!([]));
    assert_eq!(page["code"]["withheld"], 0);
    assert_eq!(page["entries"], serde_json::json!([]));
    assert!(view_note(&other, "", &id).starts_with("HTTP/1.1 404"));
    let texts = note_texts("Taken over", "Mine.");
    for (path, more) in [
        ("/api/code-notes/edit", vec![("texts", texts.as_str())]),
        ("/api/code-notes/delete", vec![]),
        ("/api/code-notes/resolve", vec![("use_new", "true")]),
    ] {
        let answer = change_note(path, &other, &id, &shown["note"], &more);
        assert_eq!(answer["outcome"], "gone", "{path}: {answer}");
    }
    let (port, token) = serve();
    for path in ["/api/memory/edit", "/api/memory/delete"] {
        for scope in ["project", "session"] {
            let answer = post(
                port,
                &token,
                path,
                &[
                    ("repo", &other.to_string_lossy()),
                    ("id", &entry),
                    ("scope", scope),
                    ("session_id", &session),
                    ("statement", "Taken over."),
                ],
            );
            assert!(answer.starts_with("HTTP/1.1 500"), "{answer}");
        }
    }
    let page = memory_page(&repo, &session);
    assert_eq!(page["code"]["notes"][0]["title"], NOTE_TITLE);
    assert_eq!(page["entries"][0]["statement"], "Prices are in cents.");
}

fn confirmed_sentence(repo: &Path, session: &str, statement: &str) -> String {
    let engine = engine(isolated_data_dir());
    let proposal = fixture_proposal(session, "task_page", MemoryScope::Project, statement);
    let proposal = engine
        .memory_store
        .propose(repo, proposal)
        .unwrap()
        .unwrap();
    let (port, token) = serve();
    let response = post(
        port,
        &token,
        "/api/memory-confirm",
        &[
            ("repo", &repo.to_string_lossy()),
            ("session_id", session),
            ("proposal_id", &proposal.id),
            ("scope", "project"),
        ],
    );
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    body_json(&response)["entry"]["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn a_confirmed_sentence_is_listed_edited_and_deleted() {
    let (repo, session, _) = saved_note("page-sentence");
    let id = confirmed_sentence(&repo, &session, "Prices are in cents.");
    let entries = || memory_page(&repo, &session)["entries"].clone();
    assert_eq!(entries()[0]["scope"], "project");
    assert_eq!(
        entries()[0]["source"],
        "Damaian suggested it and you confirmed it"
    );
    let (port, token) = serve();
    let send = |path: &str, statement: &str| {
        post(
            port,
            &token,
            path,
            &[
                ("repo", &repo.to_string_lossy()),
                ("id", &id),
                ("scope", "project"),
                ("statement", statement),
            ],
        )
    };
    let key = format!("The key is AKIA{}.", "A1B2C3D4E5F6G7H8");
    for refused in [key.as_str(), &"a".repeat(281), "One.\nTwo."] {
        let answer = send("/api/memory/edit", refused);
        assert!(answer.starts_with("HTTP/1.1 500"), "{answer}");
        assert!(!answer.contains("AKIA"), "{answer}");
    }
    assert!(send("/api/memory/edit", "Prices are in euros.").starts_with("HTTP/1.1 200"));
    assert_eq!(entries()[0]["statement"], "Prices are in euros.");
    assert!(send("/api/memory/delete", "").starts_with("HTTP/1.1 200"));
    assert_eq!(entries(), serde_json::json!([]));
    // What was deleted does not come back through an edit.
    assert!(send("/api/memory/edit", "Back again.").starts_with("HTTP/1.1 500"));
}

#[test]
fn delete_all_asks_for_the_notes_that_were_counted() {
    let (repo, session, id) = saved_note("page-all");
    confirmed_sentence(&repo, &session, "Prices are in cents.");
    let (port, token) = serve();
    let delete_all = |counted: &str| {
        body_json(&post(
            port,
            &token,
            "/api/code-notes/delete-all",
            &[("repo", &repo.to_string_lossy()), ("token", counted)],
        ))
    };
    assert_eq!(delete_all("another")["outcome"], "changed_since");
    let page = memory_page(&repo, &session);
    let counted = page["code"]["deletable"]["token"].as_str().unwrap();
    assert_eq!(
        delete_all(counted),
        serde_json::json!({"outcome": "done", "deleted": 1})
    );
    let page = memory_page(&repo, &session);
    assert_eq!(page["code"]["notes"], serde_json::json!([]));
    // The sentences are not part of it.
    assert_eq!(page["entries"].as_array().unwrap().len(), 1);
    assert_eq!(undo_note(&session, &id, "1")["outcome"], "gone");
}

#[test]
fn a_repository_that_turned_notes_off_locks_the_switch() {
    let (repo, session, _) = saved_note("page-switch");
    fs::create_dir_all(repo.join(".damaian")).unwrap();
    let configure = |line: &str| {
        fs::write(repo.join(".damaian/config.conf"), line).unwrap();
        memory_page(&repo, &session)
    };
    let off = configure("code_memory_enabled=false\n");
    assert_eq!(
        off["switch"],
        serde_json::json!({"on": false, "setBy": "repository"})
    );
    // The notes stay, and are still the user's to see.
    assert_eq!(off["code"]["notes"].as_array().unwrap().len(), 1);
    // It may not turn them on, so then it does not decide.
    let on = configure("code_memory_enabled=true\n");
    assert_eq!(on["switch"]["setBy"], serde_json::Value::Null);
}

#[test]
fn only_a_listed_unreadable_file_is_shown_in_finder() {
    let (repo, session, id) = saved_note("page-unreadable");
    let notes = isolated_data_dir().join("memory/notes");
    let name = "n_unreadable7.md";
    fs::write(notes.join(name), "not a note").unwrap();
    let page = memory_page(&repo, &session);
    let listed = page["code"]["unreadable"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["file"] == name)
        .unwrap_or_else(|| panic!("{page}"));
    assert_eq!(listed["reason"], "its head cannot be read");

    let reveal = |file: &str| {
        let mut shown = None;
        let form = HashMap::from([("file".to_string(), file.to_string())]);
        let result = reveal_code_note_for_form(&form, |path| {
            shown = Some(path.to_path_buf());
            Ok(())
        });
        (result.is_ok(), shown)
    };
    assert_eq!(reveal(name), (true, Some(notes.join(name))));
    for file in [&format!("{id}.md"), "../../config/user.conf", "/etc/hosts"] {
        assert_eq!(reveal(file), (false, None), "{file}");
    }
    fs::remove_file(notes.join(name)).unwrap();
}

#[test]
fn the_routes_of_the_memory_page_need_the_token() {
    let (repo, _, id) = saved_note("page-token");
    let shown = shown_note(&repo, &id);
    let (port, _) = serve();
    let repo = repo.to_string_lossy();
    let read = get(
        port,
        "wrong",
        &format!("/api/memory?repo={}", encode(&repo)),
    );
    assert!(read.starts_with("HTTP/1.1 401"), "{read}");
    for path in [
        "/api/code-notes/edit",
        "/api/code-notes/delete",
        "/api/code-notes/delete-all",
        "/api/code-notes/reveal",
        "/api/memory/edit",
        "/api/memory/delete",
    ] {
        let version = shown["note"]["version"].to_string();
        let refused = post(
            port,
            "wrong",
            path,
            &[
                ("repo", &repo),
                ("note_id", &id),
                ("version", &version),
                ("texts_hash", shown["note"]["textsHash"].as_str().unwrap()),
            ],
        );
        assert!(refused.starts_with("HTTP/1.1 401"), "{path}: {refused}");
    }
    assert!(view_note(Path::new(repo.as_ref()), "", &id).starts_with("HTTP/1.1 200"));
}

#[test]
fn the_memory_page_offers_both_versions_and_takes_the_one_it_showed() {
    let (repo, session, id) = saved_note("page-held");
    let file = isolated_data_dir().join(format!("memory/notes/{id}.md"));
    let content = fs::read_to_string(&file).unwrap();
    fs::write(
        &file,
        content.replacen("The shop shows", "My shop shows", 1),
    )
    .unwrap();
    let keep = |text: &str| {
        note_turn(
            &repo,
            Some(&session),
            &[("save_code_note", note_arguments(Some(&id), text))],
        );
        shown_note(&repo, &id)
    };
    let first = keep("Shows the new price.");
    let row = memory_page(&repo, &session)["code"]["notes"][0].clone();
    assert_eq!(
        (&row["editedByUser"], &row["hasNewer"]),
        (&true.into(), &true.into())
    );
    let second = keep("Shows the newest price.");
    let resolve = |held: &serde_json::Value| {
        change_note(
            "/api/code-notes/resolve",
            &repo,
            &id,
            held,
            &[("use_new", "true")],
        )["outcome"]
            .clone()
    };
    assert_eq!(resolve(&first["held"]), "changed_since");
    assert_eq!(resolve(&second["held"]), "done");
    let now = shown_note(&repo, &id);
    assert_eq!(now["note"]["steps"][0]["text"], "Shows the newest price.");
    assert_eq!(now["held"], serde_json::Value::Null);
}

#[test]
fn a_withheld_note_is_counted_on_the_memory_page_and_nothing_else() {
    let (repo, session, id) = saved_note("page-withheld");
    let shown = shown_note(&repo, &id);
    fs::create_dir_all(repo.join(".damaian")).unwrap();
    fs::write(
        repo.join(".damaian/config.conf"),
        "restricted_patterns=README.md\n",
    )
    .unwrap();
    let page = memory_page(&repo, &session);
    assert_eq!(page["code"]["notes"], serde_json::json!([]));
    assert_eq!(page["code"]["withheld"], 1);
    assert_eq!(page["code"]["deletable"]["count"], 0);
    assert!(!page.to_string().contains("price"), "{page}");
    assert!(view_note(&repo, "", &id).starts_with("HTTP/1.1 404"));
    let texts = note_texts("Taken over", "Mine.");
    for (path, more) in [
        ("/api/code-notes/edit", vec![("texts", texts.as_str())]),
        ("/api/code-notes/delete", vec![]),
    ] {
        let answer = change_note(path, &repo, &id, &shown["note"], &more);
        assert_eq!(answer["outcome"], "gone", "{path}: {answer}");
    }
}

/// Requirement 19, word for word, and no label about where the notes live.
#[test]
fn the_memory_switch_says_what_is_saved_and_what_is_sent() {
    let html = include_str!("../static/index.html");
    let start = html.find("id=\"settings-page-memory\"").unwrap();
    let page = &html[start
        ..start
            + html[start..]
                .find("id=\"settings-page-providers\"")
                .unwrap()];
    let words = page.split_whitespace().collect::<Vec<_>>().join(" ");
    for text in [
        "What you decide and how you work",
        "Memory for all projects",
        "How the code works",
        "Damaian remembers decisions, corrections and instructions you give it, and uses them \
         later. It tells you each time it saves something.",
        "Damaian keeps notes about how your code works, so it does not have to work it out \
         again.",
        "Memory stays on this computer. What Damaian uses is sent to your model provider with \
         your request.",
    ] {
        assert!(
            words.contains(&text.split_whitespace().collect::<Vec<_>>().join(" ")),
            "{text}"
        );
    }
    for word in ["local only", "finding", "code note"] {
        assert!(!words.to_lowercase().contains(word), "{word}");
    }
    let working = page.find("id=\"working-memory-input\"").unwrap();
    let all = page
        .find("id=\"working-memory-all-projects-input\"")
        .unwrap();
    let code = page.find("id=\"code-memory-input\"").unwrap();
    let working_list = page.find("id=\"memory-working-list\"").unwrap();
    let note_list = page.find("id=\"memory-note-list\"").unwrap();
    let entry_list = page.find("id=\"memory-entry-list\"").unwrap();
    assert!(working < all && all < code);
    assert!(code < working_list);
    assert!(working_list < note_list && note_list < entry_list);
    assert!(page.contains("id=\"memory-working-filter\""));
}

// Working memories in Settings › Memory (spec 125, Task 6)

fn working_store() -> WorkingMemoryStore {
    let scanner = SecretScanner::new(Vec::new());
    let audit = AuditLog::new(isolated_data_dir(), true, scanner.clone());
    WorkingMemoryStore::new(isolated_data_dir(), scanner, audit)
}

/// Memories for the manual look at Settings › Memory (spec 125 Task 6): two
/// for this project, one with a newer version waiting, one for all projects,
/// and a file Damaian cannot read.
pub(super) fn seed_inspection_working_memories(
    engine: &WorkspaceEngine,
    repo: &Path,
    data_dir: &Path,
) {
    let scanner = SecretScanner::new(Vec::new());
    let audit = AuditLog::new(data_dir, true, scanner.clone());
    let store = WorkingMemoryStore::new(data_dir, scanner, audit);
    let key = ProjectIdentity::resolve_for_root(repo, &engine.git)
        .unwrap()
        .key;
    let project = WorkingMemoryScope::Project(key.clone());
    let add = |scope: WorkingMemoryScope,
               title: &str,
               text: &str,
               reason: Option<&str>,
               how_to_apply: Option<&str>,
               kind: WorkingMemoryKind| {
        store
            .create(NewWorkingMemory {
                title: title.to_string(),
                text: text.to_string(),
                reason: reason.map(str::to_string),
                how_to_apply: how_to_apply.map(str::to_string),
                kind,
                scope,
            })
            .unwrap()
            .id
    };
    add(
        project.clone(),
        "The user pushes commits themselves",
        "The user handles git push. Do not push commits or branches; leave them local for the user.",
        Some("The user told Damaian so."),
        Some("Prepare commits locally and stop there."),
        WorkingMemoryKind::HowToWork,
    );
    let edited = add(
        project.clone(),
        "Use tabs, never spaces",
        "Indent with tabs.",
        None,
        Some("Apply it to every new file."),
        WorkingMemoryKind::Decision,
    );
    if let Some(StoredWorkingMemory::Readable { memory, .. }) = store.get(&edited).unwrap() {
        store
            .edit(
                &edited,
                &memory.seen(),
                WorkingMemoryTexts {
                    title: "Use tabs, never spaces".into(),
                    text: "Indent every new file with tabs, not spaces.".into(),
                    reason: None,
                    how_to_apply: None,
                },
            )
            .unwrap();
    }
    store
        .hold(
            &edited,
            NewWorkingMemory {
                title: "Use tabs, never spaces".into(),
                text: "Indent with tabs in code and two spaces in Markdown.".into(),
                reason: None,
                how_to_apply: None,
                kind: WorkingMemoryKind::Decision,
                scope: project,
            },
        )
        .unwrap();
    add(
        WorkingMemoryScope::AllProjects,
        "Hand off tasks with a note",
        "Write the task into handoffs/ first, then run tools/handoff.sh with that file.",
        None,
        Some("Check the working tree is clean before running it."),
        WorkingMemoryKind::HowToDo,
    );
    let folder = data_dir.join("memory/working/project").join(&key);
    let _ = fs::create_dir_all(&folder);
    let _ = fs::write(folder.join("w_0000000b.md"), "not a memory");
}

fn add_working_memory(scope: WorkingMemoryScope, title: &str, text: &str) -> String {
    working_store()
        .create(NewWorkingMemory {
            title: title.to_string(),
            text: text.to_string(),
            reason: Some("Because you said so.".to_string()),
            how_to_apply: Some("Keep it in mind.".to_string()),
            kind: WorkingMemoryKind::HowToWork,
            scope,
        })
        .unwrap()
        .id
}

fn project_key_for(repo: &Path) -> String {
    let engine = engine_for_repo(&repo.to_string_lossy()).unwrap();
    ProjectIdentity::resolve_for_root(repo, &engine.git)
        .unwrap()
        .key
}

fn shown_working_memory(repo: &Path, id: &str) -> serde_json::Value {
    let (port, token) = serve();
    let response = get(
        port,
        &token,
        &format!(
            "/api/working-memories?repo={}&id={id}",
            encode(&repo.to_string_lossy())
        ),
    );
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    body_json(&response)
}

fn change_working_memory(
    action: &str,
    repo: &Path,
    id: &str,
    seen: &serde_json::Value,
    more: &[(&str, &str)],
) -> serde_json::Value {
    let (port, token) = serve();
    let repo = repo.to_string_lossy();
    let version = seen["version"].to_string();
    let mut fields = vec![
        ("repo", repo.as_ref()),
        ("memory_id", id),
        ("version", &version),
        ("texts_hash", seen["textsHash"].as_str().unwrap()),
    ];
    fields.extend(more);
    let response = post(
        port,
        &token,
        &format!("/api/working-memories/{action}"),
        &fields,
    );
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    body_json(&response)
}

#[test]
fn the_memory_page_lists_and_changes_working_memories_in_each_scope() {
    let repo = repo_fixture("working-page");
    let other = repo_fixture("working-page-other");
    let here = WorkingMemoryScope::Project(project_key_for(&repo));
    let elsewhere = WorkingMemoryScope::Project(project_key_for(&other));
    let project = add_working_memory(here.clone(), "Project rule", "Never push.");
    let shared = add_working_memory(WorkingMemoryScope::AllProjects, "Shared rule", "Use tabs.");
    let foreign = add_working_memory(elsewhere, "Other rule", "Use make.");

    let page = memory_page(&repo, "");
    assert_eq!(
        page["workingSwitch"],
        serde_json::json!({"on": true, "setBy": null})
    );
    assert_eq!(
        page["allProjectsSwitch"],
        serde_json::json!({"on": true, "setBy": null})
    );
    assert_eq!(page["working"]["project"][0]["id"], project.as_str());
    assert_eq!(page["working"]["project"][0]["title"], "Project rule");
    assert_eq!(page["working"]["project"][0]["scope"], "project");
    assert_eq!(
        page["working"]["project"][0]["canMove"],
        serde_json::json!(true)
    );
    assert_eq!(page["working"]["allProjects"][0]["id"], shared.as_str());
    assert_eq!(page["working"]["deletable"]["project"]["count"], 1);
    assert_eq!(page["working"]["deletable"]["allProjects"]["count"], 1);
    assert!(!page.to_string().contains("Other rule"), "{page}");
    assert!(!page.to_string().contains(&foreign), "{page}");

    // Settings reads one memory without a session and without its sentence.
    let shown = shown_working_memory(&repo, &project);
    assert_eq!(shown["memory"]["title"], "Project rule");
    assert!(shown["memory"]["textsHash"].as_str().is_some());
    assert_eq!(shown["quote"], serde_json::Value::Null);
    assert_eq!(shown["held"], serde_json::Value::Null);

    // Editing names the texts, and every refusal speaks of a field.
    let texts = serde_json::json!({
        "title": "Edited rule",
        "text": "The user pushes.",
        "reason": null,
        "howToApply": "Keep it in mind.",
    })
    .to_string();
    assert_eq!(
        change_working_memory(
            "edit",
            &repo,
            &project,
            &shown["memory"],
            &[("texts", texts.as_str())],
        ),
        serde_json::json!({"outcome": "done"})
    );
    let page = memory_page(&repo, "");
    assert_eq!(page["working"]["project"][0]["title"], "Edited rule");
    let edited = shown_working_memory(&repo, &project);
    assert_eq!(edited["memory"]["version"], 2);
    assert_eq!(edited["memory"]["editedByUser"], serde_json::json!(true));
    let empty = serde_json::json!({
        "title": "",
        "text": "Fine.",
        "reason": null,
        "howToApply": null,
    });
    assert_eq!(
        change_working_memory(
            "edit",
            &repo,
            &project,
            &edited["memory"],
            &[("texts", &empty.to_string())],
        ),
        serde_json::json!({
            "outcome": "refused",
            "message": "The title is empty.",
            "field": "title",
        })
    );
    let key = format!("AKIA{}", "A1B2C3D4E5F6G7H8");
    let secret = serde_json::json!({
        "title": "Fine",
        "text": format!("The key is {key}."),
        "reason": null,
        "howToApply": null,
    });
    let refused = change_working_memory(
        "edit",
        &repo,
        &project,
        &edited["memory"],
        &[("texts", &secret.to_string())],
    );
    assert_eq!(refused["outcome"], "refused");
    assert!(!refused.to_string().contains("AKIA"), "{refused}");

    // Moving to all projects and back is a row action without a session.
    let moved = change_working_memory(
        "move",
        &repo,
        &project,
        &edited["memory"],
        &[("to_all_projects", "true")],
    );
    assert_eq!(moved["outcome"], "moved", "{moved}");
    let page = memory_page(&repo, "");
    assert!(page["working"]["project"].as_array().unwrap().is_empty());
    assert_eq!(page["working"]["allProjects"].as_array().unwrap().len(), 2);
    let moved_view = shown_working_memory(&repo, &project);
    assert_eq!(moved_view["memory"]["scope"], "all_projects");
    let back = change_working_memory(
        "move",
        &repo,
        &project,
        &moved_view["memory"],
        &[("to_all_projects", "false")],
    );
    assert_eq!(back["outcome"], "moved", "{back}");
    assert_eq!(
        shown_working_memory(&repo, &project)["memory"]["scope"],
        "project"
    );

    // Another project can neither see nor change this one's memory.
    let other_page = memory_page(&other, "");
    assert_eq!(other_page["working"]["project"][0]["id"], foreign.as_str());
    assert_eq!(
        other_page["working"]["project"].as_array().unwrap().len(),
        1
    );
    assert!(
        !other_page.to_string().contains("Edited rule"),
        "{other_page}"
    );
    assert!(!other_page.to_string().contains(&project), "{other_page}");
    let (port, token) = serve();
    let read = get(
        port,
        &token,
        &format!(
            "/api/working-memories?repo={}&id={project}",
            encode(&other.to_string_lossy())
        ),
    );
    assert!(read.starts_with("HTTP/1.1 404"), "{read}");
    let current = shown_working_memory(&repo, &project);
    let texts = serde_json::json!({
        "title": "Taken over",
        "text": "Mine.",
        "reason": null,
        "howToApply": null,
    })
    .to_string();
    for (action, more) in [
        ("edit", vec![("texts", texts.as_str())]),
        ("delete", vec![]),
        ("move", vec![("to_all_projects", "true")]),
        ("resolve", vec![("use_new", "true")]),
    ] {
        assert_eq!(
            change_working_memory(action, &other, &project, &current["memory"], &more)["outcome"],
            "gone",
            "{action}"
        );
    }
    assert_eq!(
        shown_working_memory(&repo, &project)["memory"]["title"],
        "Edited rule"
    );

    // Delete all is for the counted scope only, and one memory deletes alone.
    let delete_all = |scope: &str, counted: &str| {
        body_json(&post(
            port,
            &token,
            "/api/working-memories/delete-all",
            &[
                ("repo", &repo.to_string_lossy()),
                ("scope", scope),
                ("token", counted),
            ],
        ))
    };
    assert_eq!(delete_all("project", "wrong")["outcome"], "changed_since");
    let token = memory_page(&repo, "")["working"]["deletable"]["project"]["token"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        delete_all("project", &token),
        serde_json::json!({"outcome": "done", "deleted": 1})
    );
    let page = memory_page(&repo, "");
    assert!(page["working"]["project"].as_array().unwrap().is_empty());
    assert_eq!(page["working"]["allProjects"].as_array().unwrap().len(), 1);
    let current = shown_working_memory(&repo, &shared);
    assert_eq!(
        change_working_memory("delete", &repo, &shared, &current["memory"], &[])["outcome"],
        "done"
    );
    assert_eq!(
        change_working_memory("delete", &repo, &shared, &current["memory"], &[])["outcome"],
        "gone"
    );
}

#[test]
fn a_repository_that_turned_working_memory_off_locks_the_switches() {
    let repo = repo_fixture("working-page-switch");
    let here = WorkingMemoryScope::Project(project_key_for(&repo));
    let project = add_working_memory(here, "Project rule", "Never push.");
    let shared = add_working_memory(WorkingMemoryScope::AllProjects, "Shared rule", "Use tabs.");
    fs::create_dir_all(repo.join(".damaian")).unwrap();
    let configure = |lines: &str| {
        fs::write(repo.join(".damaian/config.conf"), lines).unwrap();
        memory_page(&repo, "")
    };
    let off =
        configure("working_memory_enabled=false\nworking_memory_all_projects_enabled=false\n");
    assert_eq!(
        off["workingSwitch"],
        serde_json::json!({"on": false, "setBy": "repository"})
    );
    assert_eq!(
        off["allProjectsSwitch"],
        serde_json::json!({"on": false, "setBy": "repository"})
    );
    assert_eq!(off["switch"]["on"], true);
    // The memories stay and are still the user's to see and change.
    assert_eq!(off["working"]["project"].as_array().unwrap().len(), 1);
    assert_eq!(off["working"]["allProjects"].as_array().unwrap().len(), 1);
    let current = shown_working_memory(&repo, &project);
    let refused = change_working_memory(
        "move",
        &repo,
        &project,
        &current["memory"],
        &[("to_all_projects", "true")],
    );
    assert_eq!(refused["outcome"], "off", "{refused}");
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("all projects")
    );
    // A memory that is already for all projects can still come home.
    let current = shown_working_memory(&repo, &shared);
    assert_eq!(
        change_working_memory(
            "move",
            &repo,
            &shared,
            &current["memory"],
            &[("to_all_projects", "false")],
        )["outcome"],
        "moved"
    );
    // A repository cannot turn a switch on by naming it.
    let on = configure("working_memory_enabled=true\nworking_memory_all_projects_enabled=true\n");
    assert_eq!(on["workingSwitch"]["setBy"], serde_json::Value::Null);
    assert_eq!(on["allProjectsSwitch"]["setBy"], serde_json::Value::Null);
}

#[test]
fn the_memory_page_offers_both_working_memory_versions() {
    let repo = repo_fixture("working-page-held");
    let here = WorkingMemoryScope::Project(project_key_for(&repo));
    let id = add_working_memory(here.clone(), "Mine", "Use tabs.");
    let store = working_store();
    let Some(StoredWorkingMemory::Readable { memory, .. }) = store.get(&id).unwrap() else {
        panic!("the memory is readable");
    };
    store
        .edit(
            &id,
            &memory.seen(),
            WorkingMemoryTexts {
                title: "My edit".into(),
                text: "Use tabs everywhere.".into(),
                reason: None,
                how_to_apply: None,
            },
        )
        .unwrap();
    store
        .hold(
            &id,
            NewWorkingMemory {
                title: "Damaian newer".into(),
                text: "Use spaces.".into(),
                reason: None,
                how_to_apply: None,
                kind: WorkingMemoryKind::HowToWork,
                scope: here,
            },
        )
        .unwrap();
    let page = memory_page(&repo, "");
    assert_eq!(
        page["working"]["project"][0]["hasNewer"],
        serde_json::json!(true)
    );
    let shown = shown_working_memory(&repo, &id);
    assert_eq!(shown["memory"]["title"], "My edit");
    assert_eq!(shown["held"]["title"], "Damaian newer");
    // A wrong hash is not the version the page showed.
    let wrong = serde_json::json!({
        "version": shown["held"]["version"],
        "textsHash": "not the hash",
    });
    assert_eq!(
        change_working_memory("resolve", &repo, &id, &wrong, &[("use_new", "true")],)["outcome"],
        "changed_since"
    );
    assert_eq!(
        change_working_memory(
            "resolve",
            &repo,
            &id,
            &shown["held"],
            &[("use_new", "true")],
        )["outcome"],
        "done"
    );
    let shown = shown_working_memory(&repo, &id);
    assert_eq!(shown["memory"]["title"], "Damaian newer");
    assert_eq!(shown["held"], serde_json::Value::Null);
    assert_eq!(
        change_working_memory(
            "resolve",
            &repo,
            &id,
            &shown["memory"],
            &[("use_new", "false")],
        )["outcome"],
        "changed_since"
    );
}

#[test]
fn the_routes_of_the_working_memory_page_need_the_token() {
    let repo = repo_fixture("working-page-token");
    let here = WorkingMemoryScope::Project(project_key_for(&repo));
    let project = add_working_memory(here, "Project rule", "Never push.");
    let current = shown_working_memory(&repo, &project);
    let (port, _) = serve();
    let read = get(
        port,
        "wrong",
        &format!(
            "/api/working-memories?repo={}&id={project}",
            encode(&repo.to_string_lossy())
        ),
    );
    assert!(read.starts_with("HTTP/1.1 401"), "{read}");
    let repo_text = repo.to_string_lossy().into_owned();
    for (action, more) in [
        ("edit", vec![("texts", "{}")]),
        ("delete", vec![]),
        ("delete-all", vec![("scope", "project"), ("token", "x")]),
        ("resolve", vec![("use_new", "true")]),
        ("move", vec![("to_all_projects", "true")]),
    ] {
        let version = current["memory"]["version"].to_string();
        let mut fields = vec![
            ("repo", repo_text.as_str()),
            ("memory_id", project.as_str()),
            ("version", version.as_str()),
            (
                "texts_hash",
                current["memory"]["textsHash"].as_str().unwrap(),
            ),
        ];
        fields.extend(more);
        let refused = post(
            port,
            "wrong",
            &format!("/api/working-memories/{action}"),
            &fields,
        );
        assert!(refused.starts_with("HTTP/1.1 401"), "{action}: {refused}");
    }
    assert_eq!(
        shown_working_memory(&repo, &project)["memory"]["title"],
        "Project rule"
    );
}

#[test]
fn app_js_settings_memory_draws_the_working_list_and_its_choices() {
    let row = crate::tests::app_js_function("memoryWorkingRow");
    for action in [
        "View",
        "Edit",
        "Delete",
        "Use in all projects",
        "Only this project",
    ] {
        assert!(row.contains(action), "the row offers {action}: {row}");
    }
    let draw = crate::tests::app_js_function("drawWorkingMemories");
    assert!(draw.contains("memoryWorkingFilter"), "{draw}");
    assert!(draw.contains("deletable"), "{draw}");
    assert!(draw.contains("unreadable"), "{draw}");
    let delete_all = crate::tests::app_js_function("deleteAllWorkingMemories");
    assert!(delete_all.contains("confirmDialog"), "{delete_all}");
    assert!(delete_all.contains("count"), "{delete_all}");
    assert!(
        delete_all.contains("/api/working-memories/delete-all"),
        "{delete_all}"
    );
    assert!(
        delete_all.contains("Things you confirmed stay"),
        "{delete_all}"
    );
    let edit = crate::tests::app_js_function("editWorkingMemory");
    assert!(edit.contains("changeWorkingMemory(\"edit\""), "{edit}");
    assert!(edit.contains("howToApply"), "{edit}");
    let view = crate::tests::app_js_function("viewSavedWorkingMemory");
    assert!(view.contains("changeWorkingMemory(\"resolve\""), "{view}");
    assert!(view.contains("Use new version"), "{view}");
    assert!(view.contains("Keep mine"), "{view}");
    let switch_fn = crate::tests::app_js_function("applyMemorySwitch");
    assert!(switch_fn.contains("MEMORY_LOCKED_BY"), "{switch_fn}");
    assert!(switch_fn.contains("disabled"), "{switch_fn}");
    let app = crate::APP_JS;
    for key in [
        "working_memory_enabled",
        "working_memory_all_projects_enabled",
        "code_memory_enabled",
    ] {
        assert!(app.contains(key), "app.js sets {key}");
    }
    let shown = crate::tests::app_js_function("showWorkingMemory");
    assert!(shown.contains("workingMemoryContent(held"), "{shown}");
    assert!(shown.contains("choices"), "{shown}");
}

// Working memories in the conversation (spec 125, Task 4)

const WORKING_TITLE: &str = "The user pushes, never Damaian";
const WORKING_TEXT: &str = "The user pushes the branch themselves; Damaian never pushes.";
const WORKING_QUOTE: &str = "Don't push, I always do that myself.";

/// One turn of a scripted model that calls `calls` in order, from a typed
/// composer message: only typed words may start a working memory.
fn working_memory_turn(
    repo: &Path,
    session: Option<&str>,
    prompt: &str,
    calls: &[(&str, serde_json::Value)],
) -> String {
    let mut config = engine_for_repo(&repo.to_string_lossy()).unwrap().config;
    config.enable_index_watcher = false;
    config
        .model_providers
        .push(workspace_engine::ModelProviderConfig {
            id: "working-memory-tests".to_string(),
            label: "Working memory tests".to_string(),
            base_url: String::new(),
            api_key_env: String::new(),
            models: Vec::new(),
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
        });
    config.model_provider = "working-memory-tests".to_string();
    let mut engine = WorkspaceEngine::new(config);
    engine.chat_orchestrator.disable_setup_step_for_tests();
    let mut responses = vec![String::new(); calls.len()];
    responses.push("Done.".to_string());
    let mut tool_calls: Vec<Vec<workspace_engine::ToolCall>> = calls
        .iter()
        .enumerate()
        .map(|(number, (name, arguments))| {
            vec![workspace_engine::ToolCall {
                id: format!("call_{number}"),
                name: name.to_string(),
                arguments_json: arguments.to_string(),
            }]
        })
        .collect();
    tool_calls.push(Vec::new());
    let mut adapter =
        workspace_engine::MockModelAdapter::new_sequence_with_tool_calls(responses, tool_calls);
    let cancel = CancelToken::new();
    engine
        .chat_orchestrator
        .ask_with_session_with_options(
            repo,
            prompt,
            &[],
            session,
            &mut adapter,
            &mut workspace_engine::TurnSink {
                on_token: &mut |_: &str| {},
                on_progress: &mut |_: workspace_engine::TurnProgress| {},
                cancel: &cancel,
                steering: None,
            },
            ChatTurnOptions {
                typed: true,
                ..ChatTurnOptions::interactive()
            },
        )
        .unwrap()
        .session
        .id
}

fn memory_call(title: &str, text: &str, quote: &str) -> (&'static str, serde_json::Value) {
    (
        "save_memory",
        serde_json::json!({
            "title": title,
            "text": text,
            "kind": "how_to_work",
            "quote": quote,
        }),
    )
}

fn memory_update_call(
    id: &str,
    title: &str,
    text: &str,
    quote: &str,
) -> (&'static str, serde_json::Value) {
    (
        "save_memory",
        serde_json::json!({
            "id": id,
            "title": title,
            "text": text,
            "kind": "how_to_work",
            "quote": quote,
        }),
    )
}

/// The lines of a conversation about working memories, as a reload gets them.
fn working_memory_lines(repo: &Path, session: &str) -> Vec<serde_json::Value> {
    let (port, token) = serve();
    let reloaded = get(
        port,
        &token,
        &format!(
            "/api/session?repo={}&session_id={session}",
            encode(&repo.to_string_lossy())
        ),
    );
    body_json(&reloaded)["workingMemories"]
        .as_array()
        .unwrap()
        .clone()
}

/// A repository and a session in it that saved one working memory.
fn saved_working_memory(name: &str) -> (PathBuf, String, String) {
    isolated_data_dir();
    let repo = repo_fixture(name);
    let session = working_memory_turn(
        &repo,
        None,
        WORKING_QUOTE,
        &[memory_call(WORKING_TITLE, WORKING_TEXT, WORKING_QUOTE)],
    );
    let lines = working_memory_lines(&repo, &session);
    assert_eq!(lines.len(), 1, "{lines:?}");
    let id = lines[0]["memoryId"].as_str().unwrap().to_string();
    (repo, session, id)
}

fn view_working_memory(repo: &Path, session: &str, id: &str) -> String {
    let (port, token) = serve();
    get(
        port,
        &token,
        &format!(
            "/api/working-memories?repo={}&session_id={session}&id={id}",
            encode(&repo.to_string_lossy())
        ),
    )
}

fn undo_working_memory(session: &str, id: &str, version: &str) -> String {
    let (port, token) = serve();
    post(
        port,
        &token,
        "/api/working-memories/undo",
        &[
            ("session_id", session),
            ("memory_id", id),
            ("version", version),
        ],
    )
}

fn move_working_memory(
    repo: &Path,
    session: &str,
    id: &str,
    version: &str,
    to_all_projects: &str,
) -> String {
    let (port, token) = serve();
    let repo_text = repo.to_string_lossy().into_owned();
    post(
        port,
        &token,
        "/api/working-memories/move",
        &[
            ("repo", repo_text.as_str()),
            ("session_id", session),
            ("memory_id", id),
            ("version", version),
            ("to_all_projects", to_all_projects),
        ],
    )
}

#[test]
fn a_reload_shows_a_saved_working_memory_and_undo_removes_it() {
    let (repo, session, id) = saved_working_memory("working-undo");
    let lines = working_memory_lines(&repo, &session);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["kind"], "saved");
    assert_eq!(lines[0]["title"], WORKING_TITLE);
    assert_eq!(lines[0]["scope"], "project");
    assert_eq!(lines[0]["version"], 1);
    assert_eq!(lines[0]["canMove"], true);

    let viewed = view_working_memory(&repo, &session, &id);
    assert!(viewed.starts_with("HTTP/1.1 200"), "{viewed}");
    let viewed = body_json(&viewed);
    assert_eq!(viewed["memory"]["id"], id.as_str());
    assert_eq!(viewed["memory"]["title"], WORKING_TITLE);
    assert_eq!(viewed["memory"]["text"], WORKING_TEXT);
    assert_eq!(viewed["memory"]["kind"], "how_to_work");
    assert_eq!(viewed["memory"]["scope"], "project");
    assert_eq!(viewed["memory"]["version"], 1);
    // The sentence is read from the session, not stored in the memory.
    assert_eq!(viewed["quote"], WORKING_QUOTE);

    let undone = undo_working_memory(&session, &id, "1");
    assert!(undone.starts_with("HTTP/1.1 200"), "{undone}");
    let undone = body_json(&undone);
    assert_eq!(undone["outcome"], "undone", "{undone}");
    assert_eq!(undone["line"]["kind"], "undone");
    assert_eq!(undone["line"]["title"], WORKING_TITLE);
    assert_eq!(undone["line"]["canMove"], false);

    let lines = working_memory_lines(&repo, &session);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["kind"], "undone");
    assert!(view_working_memory(&repo, &session, &id).starts_with("HTTP/1.1 404"));
    assert_eq!(
        body_json(&undo_working_memory(&session, &id, "1"))["outcome"],
        "gone"
    );
}

#[test]
fn a_working_memory_moves_between_scopes_and_undo_returns_it() {
    let (repo, session, id) = saved_working_memory("working-move");
    let moved = move_working_memory(&repo, &session, &id, "1", "true");
    assert!(moved.starts_with("HTTP/1.1 200"), "{moved}");
    let moved = body_json(&moved);
    assert_eq!(moved["outcome"], "moved", "{moved}");
    assert_eq!(moved["line"]["kind"], "moved");
    assert_eq!(moved["line"]["scope"], "all_projects");
    assert_eq!(moved["line"]["version"], 2);
    assert_eq!(moved["line"]["canMove"], true);

    // A move replaces the line it was pressed in, as the page shows live, so
    // a reload shows one line, now in the other scope.
    let lines = working_memory_lines(&repo, &session);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["kind"], "moved");
    assert_eq!(lines[0]["scope"], "all_projects");
    assert_eq!(lines[0]["version"], 2);
    assert_eq!(lines[0]["canMove"], true);
    let viewed = body_json(&view_working_memory(&repo, &session, &id));
    assert_eq!(viewed["memory"]["scope"], "all_projects");
    assert_eq!(viewed["quote"], WORKING_QUOTE);

    // Undoing the move brings back the line it replaced, still saved, with
    // its buttons.
    let undone = body_json(&undo_working_memory(&session, &id, "2"));
    assert_eq!(undone["outcome"], "undone", "{undone}");
    assert_eq!(undone["line"]["kind"], "saved");
    assert_eq!(undone["line"]["scope"], "project");
    assert_eq!(undone["line"]["version"], 1);
    assert_eq!(undone["line"]["canMove"], true);
    let lines = working_memory_lines(&repo, &session);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["kind"], "saved");
    assert_eq!(lines[0]["scope"], "project");
    assert_eq!(lines[0]["canMove"], true);

    // Out again, back, then undo of the move back brings the moved line back
    // with its buttons.
    let moved = body_json(&move_working_memory(&repo, &session, &id, "1", "true"));
    assert_eq!(moved["line"]["scope"], "all_projects");
    assert_eq!(moved["line"]["version"], 3);
    let back = body_json(&move_working_memory(&repo, &session, &id, "3", "false"));
    assert_eq!(back["outcome"], "moved", "{back}");
    assert_eq!(back["line"]["scope"], "project");
    assert_eq!(back["line"]["version"], 4);
    let undone = body_json(&undo_working_memory(&session, &id, "4"));
    assert_eq!(undone["outcome"], "undone", "{undone}");
    assert_eq!(undone["line"]["kind"], "moved");
    assert_eq!(undone["line"]["scope"], "all_projects");
    assert_eq!(undone["line"]["version"], 3);
    assert_eq!(undone["line"]["canMove"], true);
    let lines = working_memory_lines(&repo, &session);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["kind"], "moved");
    assert_eq!(lines[0]["scope"], "all_projects");
    assert_eq!(lines[0]["version"], 3);
    assert_eq!(lines[0]["canMove"], true);
    assert_eq!(
        body_json(&view_working_memory(&repo, &session, &id))["memory"]["scope"],
        "all_projects"
    );
    // Anything but true or false is refused and changes nothing.
    assert!(move_working_memory(&repo, &session, &id, "4", "maybe").starts_with("HTTP/1.1 500"));
}

#[test]
fn after_undo_the_view_shows_the_sentence_of_the_version_that_is_current() {
    isolated_data_dir();
    let repo = repo_fixture("working-quote");
    let prompt = format!(
        "A long message before the sentence that matters, so this is not the quote \
         itself: {WORKING_QUOTE} And here is a lot more of what I was doing today, which \
         belongs to no memory."
    );
    let session = working_memory_turn(
        &repo,
        None,
        &prompt,
        &[memory_call(WORKING_TITLE, WORKING_TEXT, WORKING_QUOTE)],
    );
    let lines = working_memory_lines(&repo, &session);
    let id = lines[0]["memoryId"].as_str().unwrap().to_string();
    let viewed = body_json(&view_working_memory(&repo, &session, &id));
    assert_eq!(
        viewed["quote"], WORKING_QUOTE,
        "the checked sentence, not the whole message"
    );
    assert_ne!(viewed["quote"], prompt.as_str());

    // An update rests on the correction; its sentence is shown while it is
    // current and the first sentence is not.
    let correction = "Ask me before you push the branch.";
    let updated_text = "The user decides when the branch is pushed.";
    working_memory_turn(
        &repo,
        Some(&session),
        correction,
        &[memory_update_call(
            &id,
            WORKING_TITLE,
            updated_text,
            correction,
        )],
    );
    let updated = body_json(&view_working_memory(&repo, &session, &id));
    assert_eq!(updated["memory"]["text"], updated_text);
    assert_eq!(updated["memory"]["version"], 2);
    assert_eq!(updated["quote"], correction);

    // Taking the update back makes the first version current again, so the
    // view shows the sentence that belongs to it.
    let undone = body_json(&undo_working_memory(&session, &id, "2"));
    assert_eq!(undone["outcome"], "undone", "{undone}");
    let restored = body_json(&view_working_memory(&repo, &session, &id));
    assert_eq!(restored["memory"]["text"], WORKING_TEXT);
    assert_eq!(restored["memory"]["version"], 1);
    assert_eq!(restored["quote"], WORKING_QUOTE);

    // The sentence is kept in the session's event, not in the memory file or
    // the audit log.
    let log = isolated_data_dir()
        .join("sessions")
        .join(format!("{session}.jsonl"));
    let log = fs::read_to_string(&log).unwrap();
    assert!(log.contains("working_memory_event"), "{log}");
    assert!(log.contains(WORKING_QUOTE), "{log}");
    let mut folders = vec![isolated_data_dir().join("memory").join("working")];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            let text = fs::read_to_string(&path).unwrap();
            assert!(!text.contains(WORKING_QUOTE), "{}: {text}", path.display());
        }
    }
    let audit = fs::read_to_string(isolated_data_dir().join("audit").join("events.jsonl")).unwrap();
    for line in audit
        .lines()
        .filter(|line| line.contains("working_memory_"))
    {
        assert!(!line.contains(WORKING_QUOTE), "{line}");
        assert!(!line.contains(correction), "{line}");
    }
}

#[test]
fn a_repository_that_turned_all_projects_off_cannot_move_to_it() {
    isolated_data_dir();
    let repo = repo_fixture("working-off");
    fs::create_dir_all(repo.join(".damaian")).unwrap();
    fs::write(
        repo.join(".damaian/config.conf"),
        "working_memory_all_projects_enabled=false\n",
    )
    .unwrap();
    let session = working_memory_turn(
        &repo,
        None,
        WORKING_QUOTE,
        &[memory_call(WORKING_TITLE, WORKING_TEXT, WORKING_QUOTE)],
    );
    let lines = working_memory_lines(&repo, &session);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["canMove"], false, "{lines:?}");
    let id = lines[0]["memoryId"].as_str().unwrap().to_string();
    let moved = body_json(&move_working_memory(&repo, &session, &id, "1", "true"));
    assert_eq!(moved["outcome"], "off", "{moved}");
    let lines = working_memory_lines(&repo, &session);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["kind"], "saved");
    let viewed = body_json(&view_working_memory(&repo, &session, &id));
    assert_eq!(viewed["memory"]["scope"], "project");
    assert_eq!(viewed["memory"]["version"], 1);
}

#[test]
fn a_working_memory_is_not_readable_in_another_project_or_from_another_session() {
    let (repo, session, id) = saved_working_memory("working-private");
    let other = repo_fixture("working-other");
    let sessions = SessionStore::new(isolated_data_dir());
    let elsewhere = sessions
        .create_session(&repository_id_for_root(&other), "Another project")
        .unwrap()
        .id;
    // A session cannot stand for a repository that is not its own.
    let borrowed = view_working_memory(&other, &session, &id);
    assert!(borrowed.starts_with("HTTP/1.1 500"), "{borrowed}");
    let mismatched = view_working_memory(&repo, &elsewhere, &id);
    assert!(mismatched.starts_with("HTTP/1.1 500"), "{mismatched}");
    let foreign = view_working_memory(&other, &elsewhere, &id);
    assert!(foreign.starts_with("HTTP/1.1 404"), "{foreign}");
    let absent = view_working_memory(&other, &elsewhere, "w_none");
    assert_eq!(body_json(&foreign), body_json(&absent));
    for response in [&borrowed, &mismatched, &foreign] {
        assert!(!response.contains(WORKING_TEXT), "{response}");
        assert!(!response.contains(WORKING_QUOTE), "{response}");
    }
}

#[test]
fn a_memory_moved_to_all_projects_is_readable_elsewhere_without_its_sentence() {
    let (repo, session, id) = saved_working_memory("working-all");
    let other = repo_fixture("working-all-other");
    let sessions = SessionStore::new(isolated_data_dir());
    let elsewhere = sessions
        .create_session(&repository_id_for_root(&other), "Another project")
        .unwrap()
        .id;
    assert!(view_working_memory(&other, &elsewhere, &id).starts_with("HTTP/1.1 404"));
    let moved = body_json(&move_working_memory(&repo, &session, &id, "1", "true"));
    assert_eq!(moved["outcome"], "moved", "{moved}");
    let after = view_working_memory(&other, &elsewhere, &id);
    assert!(after.starts_with("HTTP/1.1 200"), "{after}");
    let after = body_json(&after);
    assert_eq!(after["memory"]["scope"], "all_projects");
    assert_eq!(after["memory"]["title"], WORKING_TITLE);
    // The sentence lives in the session that saved it and is not shown here.
    assert_eq!(after["quote"], serde_json::Value::Null);
}

#[test]
fn undo_and_move_act_only_on_what_this_session_saved() {
    let (repo, session, id) = saved_working_memory("working-session");
    let other_session = working_memory_turn(&repo, None, "A different question.", &[]);
    let refused = undo_working_memory(&other_session, &id, "1");
    assert!(refused.starts_with("HTTP/1.1 500"), "{refused}");
    assert!(refused.contains("saved no such version"), "{refused}");
    let refused = move_working_memory(&repo, &other_session, &id, "1", "true");
    assert!(refused.starts_with("HTTP/1.1 500"), "{refused}");
    assert!(refused.contains("saved no such version"), "{refused}");
    let refused = undo_working_memory(&session, &id, "2");
    assert!(refused.starts_with("HTTP/1.1 500"), "{refused}");
    let lines = working_memory_lines(&repo, &session);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["kind"], "saved");
    let viewed = body_json(&view_working_memory(&repo, &session, &id));
    assert_eq!(viewed["memory"]["version"], 1);
    assert_eq!(viewed["memory"]["scope"], "project");
}

#[test]
fn the_working_memory_routes_need_the_token() {
    let (repo, session, id) = saved_working_memory("working-token");
    let (port, _) = serve();
    let read = get(
        port,
        "wrong",
        &format!(
            "/api/working-memories?repo={}&session_id={session}&id={id}",
            encode(&repo.to_string_lossy())
        ),
    );
    assert!(read.starts_with("HTTP/1.1 401"), "{read}");
    let repo_text = repo.to_string_lossy().into_owned();
    let fields = [
        ("repo", repo_text.as_str()),
        ("session_id", session.as_str()),
        ("memory_id", id.as_str()),
        ("version", "1"),
        ("to_all_projects", "true"),
    ];
    for path in ["/api/working-memories/undo", "/api/working-memories/move"] {
        let refused = post(port, "wrong", path, &fields);
        assert!(refused.starts_with("HTTP/1.1 401"), "{path}: {refused}");
    }
    let lines = working_memory_lines(&repo, &session);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["kind"], "saved");
}

#[test]
fn a_working_memory_is_drawn_as_text_and_never_as_markup() {
    for name in [
        "isWorkingMemoryLine",
        "workingMemoryScopeLabel",
        "workingMemoryLineText",
        "memoryLineKey",
        "createMemoryLine",
        "drawMemoryLine",
        "takeBackWorkingMemory",
        "moveWorkingMemory",
        "viewWorkingMemory",
        "showWorkingMemory",
        "workingMemoryContent",
        "drawWorkingMemories",
        "memoryWorkingRow",
        "editWorkingMemory",
        "insertLiveMemoryLine",
        "renderMemoryLines",
    ] {
        let function = crate::tests::app_js_function(name);
        for markup in [
            "innerHTML",
            "insertAdjacentHTML",
            "outerHTML",
            "renderMarkdown",
        ] {
            assert!(!function.contains(markup), "{name} uses {markup}");
        }
    }
    let text = crate::tests::app_js_function("workingMemoryLineText");
    for kind in ["saved", "updated", "moved", "undone", "limit_reached"] {
        assert!(text.contains(&format!("case \"{kind}\"")), "{text}");
    }
    assert!(text.contains("event.title"), "{text}");
    let drawn = crate::tests::app_js_function("drawMemoryLine");
    for action in ["View", "Undo", "Use in all projects", "Only this project"] {
        assert!(drawn.contains(action), "the line offers {action}: {drawn}");
    }
    assert!(drawn.contains("textContent"), "{drawn}");
    let shown = [
        crate::tests::app_js_function("showWorkingMemory"),
        crate::tests::app_js_function("workingMemoryContent"),
    ]
    .concat();
    for part in [
        "memory.title",
        "memory.text",
        "memory.reason",
        "memory.howToApply",
        "quote",
        "From your message",
        "openMemoryDialog(dialog)",
    ] {
        assert!(shown.contains(part), "the dialog shows {part}: {shown}");
    }
    let undo = crate::tests::app_js_function("takeBackWorkingMemory");
    assert!(undo.contains("/api/working-memories/undo"), "{undo}");
    assert!(undo.contains("session_id: sessionId"), "{undo}");
    let moved = crate::tests::app_js_function("moveWorkingMemory");
    assert!(moved.contains("/api/working-memories/move"), "{moved}");
    assert!(moved.contains("session_id: sessionId"), "{moved}");
    assert!(moved.contains("repo: memoryRepo"), "{moved}");
    let view = crate::tests::app_js_function("viewWorkingMemory");
    assert!(view.contains("/api/working-memories?"), "{view}");
    assert!(view.contains("session_id: line.sessionId"), "{view}");
    let sse = crate::tests::app_js_function("processSseEvent");
    assert!(sse.contains("event === \"working_memory\""), "{sse}");
    assert!(
        sse.contains("insertLiveMemoryLine(payload, turn.sessionId)"),
        "{sse}"
    );
    let reload = crate::tests::app_js_function("loadSession");
    assert!(
        reload.contains("renderMemoryLines(payload.workingMemories, currentSessionId)"),
        "{reload}"
    );
}

#[test]
fn a_working_memory_line_reaches_the_stream_after_the_session_it_belongs_to() {
    let line = workspace_engine::WorkingMemoryLine {
        event: workspace_engine::WorkingMemoryEvent {
            task_id: "task_1".to_string(),
            kind: workspace_engine::WorkingMemoryEventKind::Saved,
            memory_id: "w_00000001".to_string(),
            version: 1,
            title: WORKING_TITLE.to_string(),
            scope: "project".to_string(),
            project_key: Some("root_abc".to_string()),
            memory_date_ms: 1_700_000_000_000,
            message_id: Some("message_1".to_string()),
            quote: Some(WORKING_QUOTE.to_string()),
        },
        can_move: true,
    };
    let Some(turn_event) = turn_progress_event(workspace_engine::TurnProgress::WorkingMemory(line))
    else {
        panic!("a working memory line is streamed");
    };
    let (sender, receiver) = std::sync::mpsc::channel();
    // The engine announces the session of a first message before it sends a
    // line for what that message saved (a_working_memory_view); the page drops
    // a line whose session it has not been told yet.
    sender
        .send(
            turn_progress_event(workspace_engine::TurnProgress::Session(
                "session_new".to_string(),
            ))
            .expect("a session event"),
        )
        .unwrap();
    sender.send(turn_event).unwrap();
    drop(sender);
    let mut out: Vec<u8> = Vec::new();
    relay_turn_events(
        &mut out,
        &CancelToken::new(),
        None,
        receiver,
        Duration::from_millis(25),
    )
    .expect("relay");
    let text = String::from_utf8_lossy(&out);
    let session_at = text.find("event: session").expect("the session event");
    let line_at = text
        .find("event: working_memory")
        .expect("the memory segment");
    assert!(session_at < line_at, "{text}");
    let payload = text
        .split("event: working_memory")
        .nth(1)
        .and_then(|rest| rest.lines().find_map(|line| line.strip_prefix("data: ")))
        .expect("a data line");
    let payload: serde_json::Value = serde_json::from_str(payload).unwrap();
    assert_eq!(payload["kind"], "saved");
    assert_eq!(payload["memoryId"], "w_00000001");
    assert_eq!(payload["title"], WORKING_TITLE);
    assert_eq!(payload["canMove"], true);
}
