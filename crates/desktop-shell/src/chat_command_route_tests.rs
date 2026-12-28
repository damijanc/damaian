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

#[test]
fn the_chat_commands_route_answers_each_command_in_order() {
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
        }]),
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

/// Turns run in hosts and workers, so they learn it from the app that starts
/// them. A handover that does not say so is the one from before.
#[test]
fn the_handover_says_whether_the_app_can_run_chat_commands() {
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
