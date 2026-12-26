//! Spec 115 Task 2 (`docs/specs/115_rework_a_stale_patch/proposal.md`
//! requirements 4, 7, 9; acceptance 4–5): `/api/apply-patch` answers a stale
//! patch with a typed 409, and `/api/patch-rework` builds the rework in the
//! patch's own session lane without approving or applying anything.
//!
//! Spec 120 Task 4 (requirements 17-18, §5.6; acceptance 16-18): the same
//! route with `changes`, after the user rejected the patch.

use super::tests::{
    get_for_test, isolated_data_dir, percent_encode_for_test, post_fields_for_test, serve_for_test,
};
use super::*;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use workspace_engine::{CancelToken, MockModelAdapter, ModelAdapter, ModelRequest, ModelRun};

static COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_repo(name: &str) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let repo = std::env::temp_dir().join(format!(
        "damaian-shell-stale-{name}-{now}-{}",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(repo.join(".damaian")).unwrap();
    repo
}

/// A chat session in `repo` and a patch proposed from it, the way a card's
/// patch is: `origin_session_id` is the chat session.
fn propose(repo: &Path, files: &[(&str, &str)]) -> (String, String) {
    isolated_data_dir();
    let repo_arg = repo.to_string_lossy().to_string();
    let engine = engine_for_repo(&repo_arg).expect("engine for test repo");
    let repository_id = engine.indexer.repository_id_for_path(&repo_arg).unwrap();
    let session = engine
        .session_store
        .create_session(&repository_id, "Add a pause key")
        .unwrap();
    let mut response = "DAMAIAN_EDIT_V1\nSUMMARY: Add a pause key\n".to_string();
    for (path, content) in files {
        response.push_str(&format!(
            "FILE: {path}\nSTATUS: modified\nCONTENT:\n{content}END_FILE\n"
        ));
    }
    response.push_str("END_PATCH\n");
    let mut adapter = MockModelAdapter::new(&response);
    let proposal = engine
        .edit_orchestrator
        .propose_edit(
            repo,
            "Add a pause key",
            &[],
            Some(&session.id),
            &mut adapter,
        )
        .expect("the edit should be proposed");
    // Attribution counts changes strictly after the patch's millisecond.
    std::thread::sleep(Duration::from_millis(3));
    (session.id, proposal.patch.id)
}

/// Status and JSON body of a raw HTTP response.
fn parse(response: &str) -> (u16, serde_json::Value) {
    let status = response
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    let body = response.split_once("\r\n\r\n").map_or("", |(_, body)| body);
    (
        status,
        serde_json::from_str(body).unwrap_or(serde_json::Value::Null),
    )
}

fn apply(port: u16, token: &str, repo: &str, patch_id: &str) -> (u16, serde_json::Value) {
    parse(&post_fields_for_test(
        port,
        token,
        "/api/apply-patch",
        &[("repo", repo), ("patch_id", patch_id)],
    ))
}

fn rework(port: u16, token: &str, repo: &str, patch_id: &str) -> (u16, serde_json::Value) {
    parse(&post_fields_for_test(
        port,
        token,
        "/api/patch-rework",
        &[("repo", repo), ("patch_id", patch_id)],
    ))
}

/// Acceptance 4 and 5: the stale apply is a 409 naming the changed file, and
/// the rework carries the stale patch's diff and that file's change.
#[test]
fn a_stale_apply_is_a_typed_409_and_the_rework_carries_both_changes() {
    let repo = temp_repo("typed");
    fs::write(repo.join("main.js"), "run();\n").unwrap();
    fs::write(repo.join("game.js"), "tick();\n").unwrap();
    let repo_arg = repo.to_string_lossy().to_string();
    let (session_id, patch_id) = propose(
        &repo,
        &[("main.js", "pause();\n"), ("game.js", "tick(2);\n")],
    );
    fs::write(repo.join("main.js"), "walk();\n").unwrap();

    let (port, token) = serve_for_test();
    let (status, body) = apply(port, &token, &repo_arg, &patch_id);
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["code"], "patch_stale");
    assert_eq!(body["patchId"], patch_id.as_str());
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("Target file changed after patch generation"),
        "{body}"
    );
    let stale = body["staleFiles"].as_array().unwrap();
    assert_eq!(stale.len(), 1, "only the changed file: {body}");
    assert_eq!(stale[0]["path"], "main.js");
    let change = stale[0]["changeDiff"].as_str().unwrap();
    assert!(
        change.contains("-run();") && change.contains("+walk();"),
        "{change}"
    );
    assert!(stale[0]["changedBy"]["kind"].is_string(), "{body}");
    assert_eq!(
        fs::read_to_string(repo.join("main.js")).unwrap(),
        "walk();\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("game.js")).unwrap(),
        "tick();\n",
        "nothing in a stale apply is written"
    );

    let (status, body) = rework(port, &token, &repo_arg, &patch_id);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["sessionId"], session_id.as_str());
    assert_eq!(body["patchId"], patch_id.as_str());
    assert!(body["reason"].is_null(), "{body}");
    assert_eq!(
        body["notice"],
        "`main.js` changed after this patch was made. Reworking it against the current file."
    );
    let prompt = body["prompt"].as_str().unwrap();
    assert!(prompt.contains("\"Add a pause key\""), "{prompt}");
    assert!(
        prompt.contains("+pause();"),
        "the stale patch's diff: {prompt}"
    );
    assert!(
        prompt.contains("+tick(2);"),
        "the stale patch's diff: {prompt}"
    );
    assert!(prompt.contains("+walk();"), "the change since: {prompt}");
    assert!(prompt.contains("keeps the other change"), "{prompt}");
    assert_eq!(body["staleFiles"][0]["path"], "main.js");
    assert_eq!(
        fs::read_to_string(repo.join("main.js")).unwrap(),
        "walk();\n",
        "the rework applies nothing"
    );

    // The patch is a record now: applying it again reports it again.
    let (status, body) = apply(port, &token, &repo_arg, &patch_id);
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["code"], "patch_stale");
    fs::remove_dir_all(&repo).ok();
}

/// Spec 115 Task 3, as spec 120 serves it: a reloaded session lists each
/// superseded patch, and its review has every stale file's change and who made
/// it, so the window can show the notice the live one showed.
#[test]
fn a_reloaded_session_carries_its_superseded_patches() {
    let repo = temp_repo("reload");
    fs::write(repo.join("main.js"), "run();\n").unwrap();
    let repo_arg = repo.to_string_lossy().to_string();
    let (chat_session_id, patch_id) = propose(&repo, &[("main.js", "pause();\n")]);
    fs::write(repo.join("main.js"), "walk();\n").unwrap();

    let (port, token) = serve_for_test();
    let (status, body) = apply(port, &token, &repo_arg, &patch_id);
    assert_eq!(status, 409, "{body}");

    // This one-shot proposal has an edit session of its own beside the chat it
    // was asked from (an agentic turn's patch belongs to the chat itself). The
    // record must come back with the chat the user reloads, and stays in the
    // edit session's log, where the rework reads it.
    let edit_session_id = engine_for_repo(&repo_arg)
        .unwrap()
        .patch_store
        .load(&patch_id)
        .unwrap()
        .session_id;
    assert_ne!(edit_session_id, chat_session_id);
    for session_id in [&edit_session_id, &chat_session_id] {
        let (status, body) = parse(&get_for_test(
            port,
            &token,
            &format!(
                "/api/session?repo={}&session_id={session_id}",
                percent_encode_for_test(&repo_arg)
            ),
        ));
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["patches"].as_array().map(Vec::len), Some(1), "{body}");
    }

    let (status, body) = parse(&get_for_test(
        port,
        &token,
        &format!(
            "/api/session?repo={}&session_id={chat_session_id}",
            percent_encode_for_test(&repo_arg)
        ),
    ));
    assert_eq!(status, 200, "{body}");
    assert!(body.get("supersededPatches").is_none(), "{body}");
    let listed = &body["patches"][0];
    assert_eq!(listed["patchId"], patch_id.as_str());
    assert!(listed["taskId"].is_string(), "{body}");
    assert_eq!(listed["files"][0]["state"], "superseded", "{body}");

    let (status, body) = parse(&get_for_test(
        port,
        &token,
        &format!(
            "/api/patch-review?repo={}&patch_id={patch_id}",
            percent_encode_for_test(&repo_arg)
        ),
    ));
    assert_eq!(status, 200, "{body}");
    let file = &body["staleFiles"][0];
    assert_eq!(file["path"], "main.js");
    assert!(
        file["changeDiff"].as_str().unwrap().contains("+walk();"),
        "{file}"
    );
    assert!(file["changedBy"]["kind"].is_string(), "{file}");
    fs::remove_dir_all(&repo).ok();
}

/// Found closing out spec 115: a reloaded rework turn showed its whole request
/// as the user's message, where the live turn showed Damaian's one-line notice
/// (requirement 7). The notice sent with the turn is recorded beside its task
/// and comes back with the session; the request is still the turn's user
/// message, for the model's history and the audit.
#[test]
fn a_reloaded_rework_turn_carries_its_notice_and_keeps_its_request() {
    let repo = temp_repo("notice");
    fs::write(repo.join("main.js"), "run();\n").unwrap();
    let repo_arg = repo.to_string_lossy().to_string();
    let (session_id, patch_id) = propose(&repo, &[("main.js", "pause();\n")]);
    fs::write(repo.join("main.js"), "walk();\n").unwrap();

    let (port, token) = serve_for_test();
    let (status, _) = apply(port, &token, &repo_arg, &patch_id);
    assert_eq!(status, 409);
    let (status, body) = rework(port, &token, &repo_arg, &patch_id);
    assert_eq!(status, 200, "{body}");
    let prompt = body["prompt"].as_str().unwrap().to_string();
    let notice = body["notice"].as_str().unwrap().to_string();

    let ask = |fields: &[(&str, &str)]| {
        let form = fields
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect::<HashMap<_, _>>();
        let (events, _discard) = std::sync::mpsc::channel();
        run_chat_request_with(&form, &CancelToken::new(), &events, &mut |_| {
            Ok(Box::new(MockModelAdapter::new("Reworked.")))
        })
        .expect("the turn runs")
    };
    let reworked = ask(&[
        ("repo", &repo_arg),
        ("session_id", &session_id),
        ("prompt", &prompt),
        ("notice", &notice),
    ]);
    // An ordinary turn records no notice.
    let ordinary = ask(&[
        ("repo", &repo_arg),
        ("session_id", &session_id),
        ("prompt", "And now?"),
    ]);

    let (status, body) = parse(&get_for_test(
        port,
        &token,
        &format!(
            "/api/session?repo={}&session_id={session_id}",
            percent_encode_for_test(&repo_arg)
        ),
    ));
    assert_eq!(status, 200, "{body}");
    let notices = body["turnNotices"].as_array().expect("{body}");
    assert_eq!(notices.len(), 1, "{body}");
    assert_eq!(notices[0]["taskId"], reworked.task.id.as_str());
    assert_eq!(notices[0]["notice"], notice.as_str());
    let request = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "user" && message["taskId"] == reworked.task.id.as_str())
        .expect("the rework's request is still its user message");
    assert_eq!(request["content"], prompt.as_str());
    assert_eq!(reworked.task.user_prompt, prompt);
    assert!(
        notices
            .iter()
            .all(|entry| entry["taskId"] != ordinary.task.id.as_str()),
        "{body}"
    );
    fs::remove_dir_all(&repo).ok();
}

/// Acceptance 4: a current patch's apply answers as it always did, and a
/// patch that is not superseded is not reworked.
#[test]
fn a_current_patch_applies_unchanged_and_is_not_reworked() {
    let repo = temp_repo("current");
    fs::write(repo.join("notes.txt"), "one\n").unwrap();
    let repo_arg = repo.to_string_lossy().to_string();
    let (_, patch_id) = propose(&repo, &[("notes.txt", "two\n")]);

    let (port, token) = serve_for_test();
    let (status, body) = rework(port, &token, &repo_arg, &patch_id);
    assert_eq!(status, 500, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("is not superseded"),
        "{body}"
    );

    let (status, body) = apply(port, &token, &repo_arg, &patch_id);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["patchId"], patch_id.as_str());
    assert_eq!(body["appliedFiles"], serde_json::json!(["notes.txt"]));
    assert!(body.get("code").is_none(), "{body}");
    assert_eq!(fs::read_to_string(repo.join("notes.txt")).unwrap(), "two\n");
    fs::remove_dir_all(&repo).ok();
}

/// Requirement 9: in Ask mode the patch is still superseded, and the rework
/// answers no prompt and says why.
#[test]
fn a_rework_in_ask_mode_answers_a_reason_instead_of_a_prompt() {
    let repo = temp_repo("ask");
    fs::write(repo.join("main.js"), "run();\n").unwrap();
    let repo_arg = repo.to_string_lossy().to_string();
    let (session_id, patch_id) = propose(&repo, &[("main.js", "pause();\n")]);
    fs::write(repo.join("main.js"), "walk();\n").unwrap();
    let engine = engine_for_repo(&repo_arg).unwrap();
    engine
        .session_store
        .set_session_mode(&session_id, workspace_engine::SessionMode::Ask, "user")
        .unwrap();

    let (port, token) = serve_for_test();
    let (status, body) = apply(port, &token, &repo_arg, &patch_id);
    assert_eq!(status, 409, "superseded even in Ask mode: {body}");
    assert_eq!(body["code"], "patch_stale");

    let (status, body) = rework(port, &token, &repo_arg, &patch_id);
    assert_eq!(status, 200, "{body}");
    assert!(body["prompt"].is_null(), "{body}");
    assert!(
        body["reason"].as_str().unwrap().contains("Ask mode"),
        "{body}"
    );
    assert_eq!(body["sessionId"], session_id.as_str());
    fs::remove_dir_all(&repo).ok();
}

/// Acceptance 5: the rework takes the patch's own session lane, whatever
/// session the window names, so a busy lane refuses it at once.
#[test]
fn a_rework_runs_in_its_patch_session_lane_and_a_busy_lane_refuses_it() {
    let repo = temp_repo("lane");
    fs::write(repo.join("main.js"), "run();\n").unwrap();
    let repo_arg = repo.to_string_lossy().to_string();
    let (session_id, patch_id) = propose(&repo, &[("main.js", "pause();\n")]);
    fs::write(repo.join("main.js"), "walk();\n").unwrap();

    let request = Request {
        method: "POST".to_string(),
        path: "/api/patch-rework".to_string(),
        query: HashMap::new(),
        headers: HashMap::new(),
        body: format!("repo=x&patch_id={patch_id}&session_id=session_on_screen"),
        upload: Vec::new(),
    };
    assert_eq!(
        route_class(routes::Route::PatchRework, &request),
        routes::RouteClass::SessionWork(Some(session_id.clone())),
        "the patch's session wins over the one the window names"
    );

    let (port, token) = serve_for_test();
    let (status, _) = apply(port, &token, &repo_arg, &patch_id);
    assert_eq!(status, 409);
    let busy = lanes::claim(&session_id, "Answering a message").unwrap();
    let (status, body) = rework(port, &token, &repo_arg, &patch_id);
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["code"], "session_working");
    assert_eq!(body["sessionId"], session_id.as_str());
    drop(busy);
    let (status, body) = rework(port, &token, &repo_arg, &patch_id);
    assert_eq!(status, 200, "{body}");
    assert!(body["prompt"].is_string(), "{body}");
    fs::remove_dir_all(&repo).ok();
}

fn reject(port: u16, token: &str, repo: &str, patch_id: &str, paths: &str) {
    let (status, body) = parse(&post_fields_for_test(
        port,
        token,
        "/api/reject-patch-files",
        &[("repo", repo), ("patch_id", patch_id), ("paths", paths)],
    ));
    assert_eq!(status, 200, "{body}");
}

fn rework_with_changes(
    port: u16,
    token: &str,
    repo: &str,
    patch_id: &str,
    changes: &str,
) -> (u16, serde_json::Value) {
    parse(&post_fields_for_test(
        port,
        token,
        "/api/patch-rework",
        &[("repo", repo), ("patch_id", patch_id), ("changes", changes)],
    ))
}

/// Answers every request and keeps what it was sent.
struct RecordingModel(std::sync::Arc<std::sync::Mutex<String>>);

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

/// Spec 120 acceptance 16 (the request) and 17: it names each rejected file
/// with its diff and the user's text, and a key typed in that text is in
/// neither the answer nor what the model is sent.
#[test]
fn a_rejection_with_changes_builds_one_redacted_request() {
    let repo = temp_repo("changes");
    fs::write(repo.join("main.js"), "run();\n").unwrap();
    fs::write(repo.join("game.js"), "tick();\n").unwrap();
    let repo_arg = repo.to_string_lossy().to_string();
    let (session_id, patch_id) = propose(
        &repo,
        &[("main.js", "pause();\n"), ("game.js", "tick(2);\n")],
    );
    let (port, token) = serve_for_test();
    reject(port, &token, &repo_arg, &patch_id, "main.js\ngame.js");

    // Assembled here so this file holds nothing that looks like a key.
    let key = format!("{}{}", "AKIA", "QWERTYUIOPASDFGH");
    let changes = format!("use a fixed delay with {key}");
    let (status, body) = rework_with_changes(port, &token, &repo_arg, &patch_id, &changes);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["sessionId"], session_id.as_str());
    assert!(body["reason"].is_null(), "{body}");
    assert_eq!(body["staleFiles"], serde_json::json!([]));
    let prompt = body["prompt"].as_str().unwrap();
    for part in [
        "\"Add a pause key\"",
        "- main.js",
        "- game.js",
        "+pause();",
        "+tick(2);",
        "use a fixed delay with",
        "needs its own approval",
    ] {
        assert!(prompt.contains(part), "{part} in {prompt}");
    }
    let notice = body["notice"].as_str().unwrap();
    assert!(
        notice.starts_with("You rejected 2 files and asked for: use a fixed delay with"),
        "{notice}"
    );
    assert!(!body.to_string().contains(&key), "{body}");

    let sent = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let form = [
        ("repo", repo_arg.as_str()),
        ("session_id", &session_id),
        ("prompt", prompt),
        ("notice", notice),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_string(), value.to_string()))
    .collect::<HashMap<_, _>>();
    let (events, _discard) = std::sync::mpsc::channel();
    run_chat_request_with(&form, &CancelToken::new(), &events, &mut |_| {
        Ok(Box::new(RecordingModel(sent.clone())))
    })
    .expect("the turn runs");
    let sent = sent.lock().unwrap();
    assert!(sent.contains("use a fixed delay with"), "{sent}");
    assert!(!sent.contains(&key), "{sent}");

    assert_eq!(
        fs::read_to_string(repo.join("main.js")).unwrap(),
        "run();\n",
        "the request applies nothing"
    );
    fs::remove_dir_all(&repo).ok();
}

/// Spec 120 §5.6: only a patch rejected as a whole is asked for again. A
/// pending, an applied and a superseded file each refuse it, and so does an
/// empty text, which must not fall back to the stale rework.
#[test]
fn a_patch_not_wholly_rejected_is_not_reworked_with_changes() {
    let repo = temp_repo("not-rejected");
    fs::write(repo.join("main.js"), "run();\n").unwrap();
    fs::write(repo.join("game.js"), "tick();\n").unwrap();
    let repo_arg = repo.to_string_lossy().to_string();
    let files = [("main.js", "pause();\n"), ("game.js", "tick(2);\n")];
    let (port, token) = serve_for_test();
    let refused = |patch_id: &str, changes: &str, why: &str| {
        let (status, body) = rework_with_changes(port, &token, &repo_arg, patch_id, changes);
        assert_eq!(status, 500, "{body}");
        assert!(body["error"].as_str().unwrap().contains(why), "{body}");
        assert!(body.get("prompt").is_none(), "{body}");
    };

    let (_, patch_id) = propose(&repo, &files);
    refused(
        &patch_id,
        "a fixed delay",
        "main.js, game.js was not rejected",
    );
    reject(port, &token, &repo_arg, &patch_id, "main.js");
    refused(&patch_id, "a fixed delay", ": game.js was not rejected");
    let (status, body) = parse(&post_fields_for_test(
        port,
        &token,
        "/api/apply-patch",
        &[
            ("repo", &repo_arg),
            ("patch_id", &patch_id),
            ("paths", "game.js"),
        ],
    ));
    assert_eq!(status, 200, "{body}");
    refused(&patch_id, "a fixed delay", ": game.js was not rejected");

    let (_, rejected) = propose(&repo, &[("main.js", "pause();\n")]);
    reject(port, &token, &repo_arg, &rejected, "main.js");
    refused(&rejected, "  ", "Say what should change");

    let (_, stale) = propose(&repo, &[("main.js", "pause();\n")]);
    fs::write(repo.join("main.js"), "walk();\n").unwrap();
    let (status, _) = apply(port, &token, &repo_arg, &stale);
    assert_eq!(status, 409);
    refused(&stale, "a fixed delay", "was superseded");
    fs::remove_dir_all(&repo).ok();
}

/// Spec 120 acceptance 18, the engine's half: in Ask mode the rejection
/// stands, and the answer says why there is no request.
#[test]
fn a_rejection_with_changes_in_ask_mode_stands_and_says_why() {
    let repo = temp_repo("changes-ask");
    fs::write(repo.join("main.js"), "run();\n").unwrap();
    let repo_arg = repo.to_string_lossy().to_string();
    let (session_id, patch_id) = propose(&repo, &[("main.js", "pause();\n")]);
    let engine = engine_for_repo(&repo_arg).unwrap();
    let set_mode = |mode| {
        engine
            .session_store
            .set_session_mode(&session_id, mode, "user")
            .unwrap();
    };
    set_mode(workspace_engine::SessionMode::Ask);

    let (port, token) = serve_for_test();
    reject(port, &token, &repo_arg, &patch_id, "main.js");
    let (status, body) = rework_with_changes(port, &token, &repo_arg, &patch_id, "a fixed delay");
    assert_eq!(status, 200, "{body}");
    assert!(body["prompt"].is_null(), "{body}");
    assert!(
        body["reason"].as_str().unwrap().contains("Ask mode"),
        "{body}"
    );
    // Send again, once the mode allows a patch.
    set_mode(workspace_engine::SessionMode::Code);
    let (status, body) = rework_with_changes(port, &token, &repo_arg, &patch_id, "a fixed delay");
    assert_eq!(status, 200, "{body}");
    assert!(body["prompt"].is_string(), "{body}");
    fs::remove_dir_all(&repo).ok();
}
