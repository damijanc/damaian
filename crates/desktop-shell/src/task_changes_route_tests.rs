use super::memory_route_tests::{body_json, get, isolated_data_dir, post, repo_fixture, serve};
use super::*;
use workspace_engine::{CancelToken, MockModelAdapter, ToolCall, TurnProgress, TurnSink};

/// One finished task that wrote both files without a review.
fn changed_task(repo: &Path, prompt: &str, files: &[(&str, &str)]) -> (String, String) {
    let files: Vec<_> = files
        .iter()
        .map(|(path, content)| serde_json::json!({"path": path, "content": content}))
        .collect();
    let call = ToolCall {
        id: "call_1".to_string(),
        name: "propose_patch".to_string(),
        arguments_json: serde_json::json!({"summary": "Change it", "files": files}).to_string(),
    };
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "Done.".to_string()],
        vec![vec![call], Vec::new()],
    );
    let mut engine = engine_for_repo(&repo.to_string_lossy()).unwrap();
    engine.chat_orchestrator.disable_setup_step_for_tests();
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
    let result = engine
        .chat_orchestrator
        .ask_with_session(
            repo,
            prompt,
            &[],
            None,
            &mut adapter,
            &mut TurnSink {
                on_token: &mut on_token,
                on_progress: &mut on_progress,
                cancel: &CancelToken::new(),
                steering: None,
            },
        )
        .unwrap();
    assert!(result.patch_proposal.is_none(), "{}", result.response);
    (result.session.id, result.task.id)
}

#[test]
fn a_task_is_listed_reviewed_and_undone() {
    isolated_data_dir();
    let repo = repo_fixture("task-undo");
    let before = fs::read_to_string(repo.join("README.md")).unwrap();
    let secret = format!("sk-proj-{}", "a1B2c3D4e5F6g7H8i9J0k1L2");
    let (session, task) = changed_task(
        &repo,
        "Change it",
        &[("README.md", "# New\n"), ("notes/new.md", "one\ntwo\n")],
    );
    // The user's own words, which the review must not show as they are.
    fs::write(
        repo.join("notes/new.md"),
        format!("one\ntwo\nkey = \"{secret}\"\n"),
    )
    .unwrap();

    let (port, token) = serve();
    let path = repo.to_string_lossy();
    let list = || {
        let response = get(
            port,
            &token,
            &format!("/api/task-changes?repo={path}&session_id={session}"),
        );
        body_json(&response)["tasks"].clone()
    };
    let tasks = list();
    assert_eq!(tasks.as_array().unwrap().len(), 1, "{tasks}");
    assert_eq!(tasks[0]["files"][0]["path"], "README.md");
    assert_eq!(tasks[0]["files"][0]["lines"]["added"], 1);
    assert_eq!(tasks[0]["files"][1]["changedByOthers"], true);
    assert_eq!(tasks[0]["latest"], true);

    let response = get(
        port,
        &token,
        &format!("/api/task-review?repo={path}&session_id={session}&task_id={task}"),
    );
    assert!(!response.contains(&secret), "{response}");
    let review = body_json(&response);
    assert!(
        review["files"][0]["diff"]
            .as_str()
            .unwrap()
            .contains("+# New")
    );
    assert!(!review["files"][0]["hunks"].as_array().unwrap().is_empty());

    let fields = [
        ("repo", &*path),
        ("session_id", session.as_str()),
        ("task_id", task.as_str()),
    ];
    let response = post(port, &token, "/api/task-reviewed", &fields);
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");

    // The user's words stop the undo of all, and not that of the other file.
    let undone = body_json(&post(port, &token, "/api/task-undo", &fields));
    assert_eq!(undone["conflictedFiles"][0], "notes/new.md");
    assert_eq!(
        fs::read_to_string(repo.join("README.md")).unwrap(),
        "# New\n"
    );
    let one = [&fields[..], &[("path", "README.md")]].concat();
    let undone = body_json(&post(port, &token, "/api/task-undo", &one));
    assert_eq!(undone["restoredFiles"][0], "README.md");
    assert_eq!(fs::read_to_string(repo.join("README.md")).unwrap(), before);
}

#[test]
fn a_session_of_another_project_is_refused() {
    isolated_data_dir();
    let repo = repo_fixture("task-own");
    let other = repo_fixture("task-other");
    let (session, task) = changed_task(&repo, "Change it", &[("README.md", "# New\n")]);
    let (port, token) = serve();
    let path = other.to_string_lossy();
    let query = format!("repo={path}&session_id={session}&task_id={task}");
    let fields = [
        ("repo", &*path),
        ("session_id", session.as_str()),
        ("task_id", task.as_str()),
    ];
    for response in [
        get(port, &token, &format!("/api/task-changes?{query}")),
        get(port, &token, &format!("/api/task-review?{query}")),
        post(port, &token, "/api/task-reviewed", &fields),
        post(port, &token, "/api/task-undo", &fields),
    ] {
        assert!(!response.starts_with("HTTP/1.1 200"), "{response}");
    }
    assert_eq!(
        fs::read_to_string(repo.join("README.md")).unwrap(),
        "# New\n"
    );
}
