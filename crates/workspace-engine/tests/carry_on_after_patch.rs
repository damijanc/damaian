//! The turn after an applied patch goes on from the request of the turn that
//! proposed it, per `docs/specs/77_continue_the_task_after_verification.md`
//! §4.1.
//!
//! It used to start with a new request, whose conversation block keeps the
//! first 2,000 characters of a message. Everything the task had read was gone
//! after each patch, and the model read it again.

#[path = "support/engines.rs"]
mod engines;

use engines::without_setup_step;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use workspace_engine::{
    CancelToken, ChatTurnResult, Config, MockModelAdapter, ModelMessage, ModelRequest, ToolCall,
    TurnProgress, TurnSink, WorkspaceEngine,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

/// The last line of the file every test reads, far past the 2,000 characters
/// the conversation block keeps of a message.
const LAST_LINE: &str = "the last line of the notes";

fn temp_repo(name: &str) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock should work")
        .as_nanos();
    let repo = std::env::temp_dir().join(format!(
        "damaian-carry-on-{name}-{now}-{}",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&repo).expect("repository should be created");
    let mut notes = "a line of the notes\n".repeat(200);
    notes.push_str(LAST_LINE);
    notes.push('\n');
    fs::write(repo.join("notes.txt"), notes).expect("a file to read");
    repo
}

fn engine_with(repo: &Path, change: impl FnOnce(&mut Config)) -> WorkspaceEngine {
    let mut config = Config {
        data_dir: repo.join(".damaian"),
        enable_index_watcher: false,
        model_provider: "deepseek".to_string(),
        model_name: "deepseek-v4-flash".to_string(),
        require_approval_for_file_edits: true,
        ..Config::default()
    };
    change(&mut config);
    without_setup_step(config)
}

fn call(id: &str, name: &str, arguments: serde_json::Value) -> ToolCall {
    ToolCall {
        id: id.to_string(),
        name: name.to_string(),
        arguments_json: arguments.to_string(),
    }
}

fn read_notes(id: &str) -> ToolCall {
    call(id, "read_file", serde_json::json!({"path": "notes.txt"}))
}

fn patch(id: &str, paths: &[&str]) -> ToolCall {
    let files: Vec<_> = paths
        .iter()
        .map(|path| serde_json::json!({"path": path, "content": format!("text of {path}\n")}))
        .collect();
    call(
        id,
        "propose_patch",
        serde_json::json!({"summary": "Add text", "files": files}),
    )
}

fn scripted(rounds: Vec<Vec<ToolCall>>) -> MockModelAdapter {
    let mut responses: Vec<String> = rounds.iter().map(|_| String::new()).collect();
    let mut calls = rounds;
    responses.push("Done.".to_string());
    calls.push(Vec::new());
    MockModelAdapter::new_sequence_with_tool_calls(responses, calls)
}

fn with_sink<T>(run: impl FnOnce(&mut TurnSink<'_>) -> T) -> T {
    let cancel = CancelToken::new();
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
    run(&mut TurnSink {
        on_token: &mut on_token,
        on_progress: &mut on_progress,
        cancel: &cancel,
        steering: None,
    })
}

/// A turn that reads the notes and stops on a patch of `paths`.
fn read_and_propose(
    engine: &WorkspaceEngine,
    repo: &Path,
    paths: &[&str],
) -> (ChatTurnResult, MockModelAdapter) {
    ask_read_and_propose(engine, repo, "Add the files.", paths)
}

fn ask_read_and_propose(
    engine: &WorkspaceEngine,
    repo: &Path,
    prompt: &str,
    paths: &[&str],
) -> (ChatTurnResult, MockModelAdapter) {
    let mut adapter = scripted(vec![vec![read_notes("read_1")], vec![patch("p_1", paths)]]);
    let result = with_sink(|sink| {
        engine
            .chat_orchestrator
            .ask_with_session(repo, prompt, &[], None, &mut adapter, sink)
    })
    .expect("the turn should run");
    (result, adapter)
}

fn apply(engine: &WorkspaceEngine, repo: &Path, turn: &ChatTurnResult, only: Option<&[String]>) {
    let patch = turn.patch_proposal.as_ref().expect("a patch to apply");
    engine
        .edit_orchestrator
        .apply_stored_patch(repo, &patch.patch_id, only, None, "tester", false)
        .expect("the patch should apply");
}

fn verify(
    engine: &WorkspaceEngine,
    repo: &Path,
    session: &str,
    adapter: &mut MockModelAdapter,
) -> ChatTurnResult {
    with_sink(|sink| {
        engine
            .chat_orchestrator
            .verify_due(repo, session, adapter, sink)
    })
    .expect("the verification should run")
}

fn holds_the_whole_file(messages: &[ModelMessage]) -> bool {
    messages
        .iter()
        .any(|message| message.content.contains(LAST_LINE))
}

fn starts_with(request: &ModelRequest, earlier: &ModelRequest) -> bool {
    request.messages.starts_with(&earlier.messages)
}

#[test]
fn the_turn_after_a_patch_keeps_what_the_task_read() {
    let repo = temp_repo("keeps");
    let engine = engine_with(&repo, |_| {});
    let (turn, first) = read_and_propose(&engine, &repo, &["one.txt"]);
    apply(&engine, &repo, &turn, None);

    let mut next = scripted(vec![vec![patch("p_2", &["two.txt"])]]);
    let second = verify(&engine, &repo, &turn.session.id, &mut next);

    let request = &next.requests[0];
    assert!(holds_the_whole_file(&request.messages));
    // The request that proposed the patch is the start of this one, byte for
    // byte, so the provider's cache still holds it.
    assert!(starts_with(request, first.requests.last().unwrap()));
    // The patch call has its answer, and the instruction comes last.
    let answer = request
        .messages
        .iter()
        .find(|message| message.tool_call_id.as_deref() == Some("p_1"))
        .expect("the patch call is answered");
    assert!(answer.content.contains("one.txt"), "{}", answer.content);
    let last = request.messages.last().unwrap();
    assert_eq!(last.role, "user");
    assert!(last.content.contains("The patch was applied"));

    // And so does the one after the next patch.
    apply(&engine, &repo, &second, None);
    let mut third = MockModelAdapter::new("Done.");
    verify(&engine, &repo, &turn.session.id, &mut third);
    assert!(starts_with(&third.requests[0], request));
    assert!(holds_the_whole_file(&third.requests[0].messages));

    let _ = fs::remove_dir_all(&repo);
}

#[test]
fn a_file_that_was_not_applied_as_proposed_is_named() {
    let repo = temp_repo("partly");
    let engine = engine_with(&repo, |_| {});
    let (turn, _) = read_and_propose(&engine, &repo, &["one.txt", "two.txt", "three.txt"]);
    apply(
        &engine,
        &repo,
        &turn,
        Some(&["one.txt".to_string(), "three.txt".to_string()]),
    );
    engine
        .edit_orchestrator
        .reject_stored_patch_files(
            &turn.patch_proposal.as_ref().unwrap().patch_id,
            &["two.txt".to_string()],
            "tester",
        )
        .expect("the file should be rejected");
    // The user edits an applied file before the task goes on.
    fs::write(repo.join("three.txt"), "changed by hand\n").unwrap();

    let mut next = MockModelAdapter::new("Done.");
    verify(&engine, &repo, &turn.session.id, &mut next);

    let answer = next.requests[0]
        .messages
        .iter()
        .find(|message| message.tool_call_id.as_deref() == Some("p_1"))
        .expect("the patch call is answered");
    assert_eq!(
        answer.content,
        "The user reviewed this patch.\nOn disk as proposed: one.txt\nNot on disk as proposed, read again before editing: two.txt, three.txt"
    );

    let _ = fs::remove_dir_all(&repo);
}

#[test]
fn another_model_starts_with_a_new_request() {
    let repo = temp_repo("model");
    let engine = engine_with(&repo, |_| {});
    let (turn, _) = read_and_propose(&engine, &repo, &["one.txt"]);
    apply(&engine, &repo, &turn, None);

    let other = engine_with(&repo, |config| {
        config.model_name = "deepseek-v4-pro".to_string();
    });
    let mut next = MockModelAdapter::new("Done.");
    verify(&other, &repo, &turn.session.id, &mut next);

    assert_eq!(next.requests[0].messages.len(), 2);

    let _ = fs::remove_dir_all(&repo);
}

/// Past the limit every request is shortened at another place, which costs
/// more than reading again, so a long history is let go before it gets there.
#[test]
fn a_history_near_the_limit_starts_with_a_new_request() {
    let repo = temp_repo("limit");
    let engine = engine_with(&repo, |_| {});
    // Long enough that the tool list is a small part of the limit.
    let prompt = "Add the files. ".repeat(13_000);
    let (turn, first) = ask_read_and_propose(&engine, &repo, &prompt, &["one.txt"]);
    apply(&engine, &repo, &turn, None);

    let mut history = first.requests.last().unwrap().clone();
    history.tools = None;
    let size = workspace_engine::estimate_request_tokens(&history);
    // 1,000,000 tokens of window: a share whose limit the history fits, with
    // less than a quarter of it to spare.
    let share = u16::try_from(size * 5 / 4 / 100 + 1).unwrap();
    let small = engine_with(&repo, |config| config.conversation_window_share = share);
    let mut next = MockModelAdapter::new("Done.");
    verify(&small, &repo, &turn.session.id, &mut next);

    assert_eq!(next.requests[0].messages.len(), 2);

    let _ = fs::remove_dir_all(&repo);
}

#[test]
fn deleting_a_session_deletes_its_saved_request() {
    let repo = temp_repo("delete");
    let engine = engine_with(&repo, |_| {});
    let (turn, _) = read_and_propose(&engine, &repo, &["one.txt"]);
    let saved = repo
        .join(".damaian/chat/after-patch")
        .join(format!("{}.json", turn.session.id));
    assert!(saved.exists());

    engine.delete_session(&turn.session.id, &repo).unwrap();
    assert!(!saved.exists());

    let _ = fs::remove_dir_all(&repo);
}

#[test]
fn a_changed_choice_of_files_starts_with_a_new_request() {
    let repo = temp_repo("restricted");
    let engine = engine_with(&repo, |_| {});
    let (turn, _) = read_and_propose(&engine, &repo, &["one.txt"]);
    apply(&engine, &repo, &turn, None);
    engine
        .session_store
        .set_context_restriction(&turn.session.id, &["one.txt".to_string()])
        .unwrap();

    let mut next = MockModelAdapter::new("Done.");
    verify(&engine, &repo, &turn.session.id, &mut next);

    assert_eq!(next.requests[0].messages.len(), 2);
    assert!(!holds_the_whole_file(&next.requests[0].messages));

    let _ = fs::remove_dir_all(&repo);
}
