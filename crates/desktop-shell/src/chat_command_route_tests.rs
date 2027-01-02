//! Spec 123 Task 2 (`docs/specs/123_run_commands_from_chat/proposal.md`
//! requirements 2, 9, 11, 13 and 15): the page asks which blocks may get a
//! Play button, a reloaded session lists its runs, and only an app that can
//! run a command offers to.

use super::host::{handover_line, parse_handover};
use super::tests::{
    get_for_test, isolated_data_dir, json_of, percent_encode_for_test, post_fields_for_test,
    serve_for_test, temp_shell_repo,
};
use super::*;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use workspace_engine::{ChatCommandRun, ChatCommandState, MockModelAdapter};

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// Every test in this file shares the process-wide chat-commands flag. The
/// terminal-snapshot tests in `turn_api` use it too.
pub(super) fn chat_commands_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    let guard = LOCK.lock().unwrap_or_else(|error| error.into_inner());
    crate::config_api::reset_chat_commands_for_test();
    guard
}

fn ended_run(repo: &Path) -> ChatCommandRun {
    ChatCommandRun {
        run_id: "run-1".to_string(),
        task_id: "task-1".to_string(),
        command: "npm run build".to_string(),
        folder: repo.to_string_lossy().to_string(),
        state: ChatCommandState::Failed,
        exit_code: Some(2),
        started_at_ms: 1_000,
        ended_at_ms: Some(4_000),
        output: "missing module".to_string(),
        files_changed: true,
    }
}

/// A new session of `repo` that holds one ended run.
fn session_with_a_run(repo: &Path) -> String {
    isolated_data_dir();
    let engine = engine_for_repo(&repo.to_string_lossy()).expect("engine for test repo");
    let session = engine
        .session_store
        .create_session(&repository_id_for_root(repo), "runs")
        .expect("session");
    engine
        .session_store
        .append_chat_command_run(&session.id, &ended_run(repo), &engine.scanner)
        .expect("stored run");
    session.id
}

/// A run that passed, with the same command and folder as [`ended_run`].
fn passed_run(repo: &Path) -> ChatCommandRun {
    ChatCommandRun {
        state: ChatCommandState::Passed,
        exit_code: None,
        output: "all green".to_string(),
        ..ended_run(repo)
    }
}

fn session_with_a_passed_run(repo: &Path) -> String {
    isolated_data_dir();
    let engine = engine_for_repo(&repo.to_string_lossy()).expect("engine for test repo");
    let session = engine
        .session_store
        .create_session(&repository_id_for_root(repo), "passed")
        .expect("session");
    engine
        .session_store
        .append_chat_command_run(&session.id, &passed_run(repo), &engine.scanner)
        .expect("stored run");
    session.id
}

#[test]
fn the_chat_commands_route_answers_each_command_in_order() {
    let _chat_commands = chat_commands_test_lock();
    let repo = temp_shell_repo("chat-commands-route");
    let (port, token) = serve_for_test();
    // Assembled here so this file holds nothing that looks like a key.
    let key = format!("{}{}", "AKIA", "QWERTYUIOPASDFGH");
    let commands = serde_json::json!([
        "git push",
        "git checkout <name>",
        "git reset --hard",
        format!("curl -H 'X-Key: {key}' localhost"),
    ])
    .to_string();

    let response = post_fields_for_test(
        port,
        &token,
        "/api/chat-commands",
        &[("repo", &repo.to_string_lossy()), ("commands", &commands)],
    );

    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(!response.contains(&key), "{response}");
    let answers = &json_of(&response)["answers"];
    assert_eq!(answers.as_array().map(Vec::len), Some(4), "{answers}");
    assert_eq!(
        answers[0],
        serde_json::json!({"playable": true, "reason": null})
    );
    assert_eq!(
        answers[1],
        serde_json::json!({"playable": false, "reason": null})
    );
    assert_eq!(answers[2]["playable"], false);
    assert!(
        answers[2]["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty()),
        "{answers}"
    );
    assert_eq!(
        answers[3],
        serde_json::json!({"playable": false, "reason": "It contains a credential"})
    );
    std::fs::remove_dir_all(&repo).ok();
}

#[test]
fn the_chat_commands_route_refuses_what_is_not_a_list_of_commands() {
    let _chat_commands = chat_commands_test_lock();
    let repo = temp_shell_repo("chat-commands-malformed");
    let (port, token) = serve_for_test();
    for commands in ["git push", "{}", "[1]"] {
        let response = post_fields_for_test(
            port,
            &token,
            "/api/chat-commands",
            &[("repo", &repo.to_string_lossy()), ("commands", commands)],
        );
        assert!(response.starts_with("HTTP/1.1 400"), "{response}");
        assert!(json_of(&response)["error"].is_string(), "{response}");
    }
    std::fs::remove_dir_all(&repo).ok();
}

#[test]
fn a_loaded_session_lists_its_chat_command_runs() {
    let _chat_commands = chat_commands_test_lock();
    let repo = temp_shell_repo("chat-commands-session");
    let session_id = session_with_a_run(&repo);
    let (port, token) = serve_for_test();

    let body = json_of(&get_for_test(
        port,
        &token,
        &format!(
            "/api/session?repo={}&session_id={session_id}",
            percent_encode_for_test(&repo.to_string_lossy())
        ),
    ));

    assert_eq!(
        body["chatCommandRuns"],
        serde_json::json!([{
            "runId": "run-1",
            "taskId": "task-1",
            "command": "npm run build",
            "folder": repo.to_string_lossy(),
            "state": "failed",
            "exitCode": 2,
            "startedAtMs": 1_000,
            "endedAtMs": 4_000,
            "output": "missing module",
            "filesChanged": true,
            "carried": false,
        }]),
        "{body}"
    );
    std::fs::remove_dir_all(&repo).ok();
}

/// Spec 126 Task 2: a passed run a message already carried is marked so the
/// reloaded block does not offer Look at this result again.
#[test]
fn a_loaded_session_marks_a_run_a_request_carried() {
    let _chat_commands = chat_commands_test_lock();
    let repo = temp_shell_repo("chat-commands-carried");
    let session_id = session_with_a_passed_run(&repo);
    let repo_arg = repo.to_string_lossy().to_string();
    let engine = engine_for_repo(&repo_arg).unwrap();
    engine
        .session_store
        .append_chat_command_runs_sent(&session_id, "task-2", &["run-1".to_string()])
        .unwrap();
    let (port, token) = serve_for_test();

    let body = json_of(&get_for_test(
        port,
        &token,
        &format!(
            "/api/session?repo={}&session_id={session_id}",
            percent_encode_for_test(&repo_arg)
        ),
    ));

    assert_eq!(body["chatCommandRuns"][0]["state"], "passed", "{body}");
    assert_eq!(
        body["chatCommandRuns"][0]["carried"],
        serde_json::json!(true),
        "{body}"
    );
    std::fs::remove_dir_all(&repo).ok();
}

/// Records what it is asked.
struct RecordingModel(Arc<Mutex<String>>);

impl ModelAdapter for RecordingModel {
    fn stream_response(
        &mut self,
        request: &ModelRequest,
        cancel: &CancelToken,
        on_token: &mut dyn FnMut(&str),
        on_wait: &mut dyn FnMut(u64),
    ) -> workspace_engine::Result<ModelRun> {
        self.0.lock().unwrap().push_str(&format!("{request:?}"));
        MockModelAdapter::new("Noted.").stream_response(request, cancel, on_token, on_wait)
    }
}

/// The first turn runs as the shell in a browser does, the second as the app
/// does once it has said that it can run commands. The first leaves the run
/// for the second.
#[test]
fn a_turn_offers_chat_commands_only_after_the_app_says_it_can_run_them() {
    let _chat_commands = chat_commands_test_lock();
    let repo = temp_shell_repo("chat-commands-host");
    let session_id = session_with_a_run(&repo);
    let ask = || {
        let form = [
            ("repo", repo.to_string_lossy().to_string()),
            ("session_id", session_id.clone()),
            ("prompt", "What now?".to_string()),
        ]
        .map(|(key, value)| (key.to_string(), value))
        .into_iter()
        .collect::<HashMap<_, _>>();
        let seen = Arc::new(Mutex::new(String::new()));
        let (events, _discard) = std::sync::mpsc::channel();
        run_chat_request_with(&form, &CancelToken::new(), &events, &mut |_| {
            Ok(Box::new(RecordingModel(Arc::clone(&seen))))
        })
        .expect("the turn runs");
        let seen = seen.lock().unwrap().clone();
        (
            seen.contains("```run-command"),
            seen.contains("Command: npm run build"),
        )
    };

    assert_eq!(ask(), (false, false));
    enable_chat_commands();
    assert_eq!(ask(), (true, true));
    std::fs::remove_dir_all(&repo).ok();
}

/// Spec 126 requirements 1 to 3 and 5 to 7: `/api/ask-stream` with
/// `continue_run` starts one turn of Damaian's own for a run that passed, and
/// answers a second request with `nothing_to_continue` instead of a failed
/// turn.
#[test]
fn the_ask_stream_route_continues_a_passed_run_once_and_then_answers_plainly() {
    let _chat_commands = chat_commands_test_lock();
    unsafe { std::env::set_var("DAMAIAN_MOCK_MODEL_RESPONSE", "It passed.") };
    enable_chat_commands();
    let repo = temp_shell_repo("continue-route");
    let session_id = session_with_a_passed_run(&repo);
    let (port, token) = serve_for_test();
    let repo_arg = repo.to_string_lossy().to_string();
    let fields = [
        ("repo", repo_arg.as_str()),
        ("session_id", session_id.as_str()),
        ("continue_run", "run-1"),
    ];

    let first = post_fields_for_test(port, &token, "/api/ask-stream", &fields);
    assert!(first.starts_with("HTTP/1.1 200"), "{first}");
    assert!(first.contains("event: done"), "{first}");
    assert!(!first.contains("event: error"), "{first}");

    let engine = engine_for_repo(&repo_arg).unwrap();
    let notices = engine.session_store.read_turn_notices(&session_id).unwrap();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(
        notices[0].notice,
        workspace_engine::CONTINUED_AFTER_COMMAND_NOTICE
    );
    let messages = engine.session_store.read_messages(&session_id).unwrap();
    let request = messages
        .iter()
        .find(|message| message.role == "user" && message.task_id.is_some())
        .expect("the continuation's request is stored");
    assert_eq!(
        request.content,
        workspace_engine::CONTINUED_AFTER_COMMAND_PROMPT
    );
    assert!(!request.typed, "the continuation is not the user's words");

    // A second window, a reloaded page or a late event asking again.
    let second = post_fields_for_test(port, &token, "/api/ask-stream", &fields);
    assert!(second.starts_with("HTTP/1.1 200"), "{second}");
    assert!(second.contains("event: nothing_to_continue"), "{second}");
    assert!(
        second.contains(&format!("\"sessionId\":\"{session_id}\"")),
        "{second}"
    );
    assert!(!second.contains("event: done"), "{second}");
    assert!(!second.contains("event: error"), "{second}");

    // The reloaded session says a continuation took the run, so its block no
    // longer offers the result button.
    let loaded = json_of(&get_for_test(
        port,
        &token,
        &format!(
            "/api/session?repo={}&session_id={session_id}",
            percent_encode_for_test(&repo_arg)
        ),
    ));
    assert_eq!(
        loaded["chatCommandRuns"][0]["carried"],
        serde_json::json!(true),
        "{loaded}"
    );
    std::fs::remove_dir_all(&repo).ok();
}

/// The continuation's request carries the run to the model, as a typed
/// message does, and says in Damaian's words that the command passed.
#[test]
fn the_continuations_request_carries_the_run_to_the_model() {
    let _chat_commands = chat_commands_test_lock();
    enable_chat_commands();
    let repo = temp_shell_repo("continue-request");
    let session_id = session_with_a_passed_run(&repo);
    let form = [
        ("repo", repo.to_string_lossy().to_string()),
        ("session_id", session_id.clone()),
        ("continue_run", "run-1".to_string()),
    ]
    .map(|(key, value)| (key.to_string(), value))
    .into_iter()
    .collect::<HashMap<_, _>>();
    let ask = |form: &HashMap<String, String>| {
        let seen = Arc::new(Mutex::new(String::new()));
        let (events, _discard) = std::sync::mpsc::channel();
        let result = run_continue_after_command_request_with(
            form,
            &CancelToken::new(),
            &events,
            &mut |_| Ok(Box::new(RecordingModel(Arc::clone(&seen)))),
        )
        .expect("the request is answered");
        (result, seen.lock().unwrap().clone())
    };

    let (first, first_seen) = ask(&form);
    assert!(first.is_some(), "a passed run is continued");
    assert!(
        first_seen.contains("Command: npm run build")
            && first_seen.contains("Result: Passed")
            && first_seen.contains("> all green"),
        "{first_seen}"
    );
    assert!(
        first_seen.contains("goes on by itself"),
        "the prompt says Damaian continues: {first_seen}"
    );

    let (second, second_seen) = ask(&form);
    assert!(second.is_none());
    assert!(second_seen.is_empty(), "nothing to continue calls no model");
    std::fs::remove_dir_all(&repo).ok();
}

/// A run that did not pass is not continued by the route either: the answer is
/// the same plain `nothing_to_continue`, and the run stays for the user.
#[test]
fn the_ask_stream_route_does_not_continue_a_failed_run() {
    let _chat_commands = chat_commands_test_lock();
    unsafe { std::env::set_var("DAMAIAN_MOCK_MODEL_RESPONSE", "It failed.") };
    enable_chat_commands();
    let repo = temp_shell_repo("continue-failed-route");
    let session_id = session_with_a_run(&repo);
    let (port, token) = serve_for_test();
    let fields = [
        ("repo", repo.to_string_lossy().to_string()),
        ("session_id", session_id.clone()),
        ("continue_run", "run-1".to_string()),
    ];
    let borrowed: Vec<(&str, &str)> = fields
        .iter()
        .map(|(key, value)| (*key, value.as_str()))
        .collect();
    let response = post_fields_for_test(port, &token, "/api/ask-stream", &borrowed);
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(
        response.contains("event: nothing_to_continue"),
        "{response}"
    );
    assert!(!response.contains("event: done"), "{response}");
    assert!(!response.contains("event: error"), "{response}");
    std::fs::remove_dir_all(&repo).ok();
}

/// Review focus 1 at the route: while the session waits on a decision, the
/// request answers `nothing_to_continue`, and the run stays unsent.
#[test]
fn the_ask_stream_route_does_not_continue_while_a_decision_waits() {
    let _chat_commands = chat_commands_test_lock();
    unsafe { std::env::set_var("DAMAIAN_MOCK_MODEL_RESPONSE", "Done.") };
    enable_chat_commands();
    let repo = temp_shell_repo("continue-decision-route");
    let session_id = session_with_a_passed_run(&repo);
    let repo_arg = repo.to_string_lossy().to_string();
    let engine = engine_for_repo(&repo_arg).unwrap();
    let task = engine
        .session_store
        .create_task(&session_id, "Change it.", "provider", "model")
        .unwrap();
    engine
        .session_store
        .await_approval(
            &task,
            &workspace_engine::PendingApprovalRef {
                kind: "command".to_string(),
                proposal_id: "cmdprop_for_test".to_string(),
            },
        )
        .unwrap();

    let (port, token) = serve_for_test();
    let response = post_fields_for_test(
        port,
        &token,
        "/api/ask-stream",
        &[
            ("repo", repo_arg.as_str()),
            ("session_id", session_id.as_str()),
            ("continue_run", "run-1"),
        ],
    );
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(
        response.contains("event: nothing_to_continue"),
        "{response}"
    );
    assert!(!response.contains("event: done"), "{response}");
    assert!(!response.contains("event: error"), "{response}");
    // The run is still unsent, so the next message carries it.
    let runs = workspace_engine::runs_for_turn(&engine.session_store, &session_id).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].run_id, "run-1");
    std::fs::remove_dir_all(&repo).ok();
}

/// A turn off in the browser host that never said it can run commands: there
/// is no run for it to continue.
#[test]
fn the_ask_stream_route_says_nothing_to_continue_when_chat_commands_are_off() {
    let _chat_commands = chat_commands_test_lock();
    unsafe { std::env::set_var("DAMAIAN_MOCK_MODEL_RESPONSE", "Done.") };
    let repo = temp_shell_repo("continue-without-play");
    let session_id = session_with_a_passed_run(&repo);
    let (port, token) = serve_for_test();
    let repo_arg = repo.to_string_lossy().to_string();
    let response = post_fields_for_test(
        port,
        &token,
        "/api/ask-stream",
        &[
            ("repo", repo_arg.as_str()),
            ("session_id", session_id.as_str()),
            ("continue_run", "run-1"),
        ],
    );
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(
        response.contains("event: nothing_to_continue"),
        "{response}"
    );
    std::fs::remove_dir_all(&repo).ok();
}

/// Turns run in hosts and workers, so they learn it from the app that starts
/// them. A handover that does not say so is the one from before.
#[test]
fn the_handover_says_whether_the_app_can_run_chat_commands() {
    let _chat_commands = chat_commands_test_lock();
    let off = handover_line("key", TOKEN, false);
    assert_eq!(
        off,
        serde_json::json!({"apiKey": "key", "token": TOKEN}).to_string()
    );
    assert!(!parse_handover(off.as_bytes()).unwrap().chat_commands);

    let on = handover_line("key", TOKEN, true);
    assert!(parse_handover(on.as_bytes()).unwrap().chat_commands);

    let malformed = format!(r#"{{"apiKey":"key","token":"{TOKEN}","chatCommands":"yes"}}"#);
    assert!(parse_handover(malformed.as_bytes()).is_err());
}
