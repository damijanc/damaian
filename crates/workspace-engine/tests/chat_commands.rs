//! Spec 123 requirement 9: what a command the user ran with **Play** puts into
//! their next message, and what every other request keeps.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use workspace_engine::{
    CancelToken, ChatCommandRun, ChatCommandState, ChatTurnOptions, ChatTurnResult, Config,
    ContextDecision, MockModelAdapter, SecretScanner, TurnProgress, TurnSink, WorkspaceEngine,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);
const KEY: &str = "sk-abcdefghijklmnopqrstuvwx1234";

fn temp_repo(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "damaian-chat-commands-{name}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("README.md"), "# Fixture\n").unwrap();
    dir
}

fn config(repo: &Path) -> Config {
    Config {
        data_dir: repo.join(".damaian"),
        enable_index_watcher: false,
        ..Config::default()
    }
}

/// An engine in a host that can run a chat command, as the desktop app is.
fn app_engine(repo: &Path) -> WorkspaceEngine {
    let mut engine = WorkspaceEngine::new(config(repo));
    engine.chat_orchestrator.enable_chat_commands();
    engine
}

/// One turn, with the turn's result and the whole user message the model got.
fn ask(
    engine: &WorkspaceEngine,
    repo: &Path,
    session: Option<&str>,
    prompt: &str,
    notice: Option<&str>,
) -> (ChatTurnResult, String) {
    let mut adapter = MockModelAdapter::new("Done.");
    let mut on_token = |_: &str| {};
    let mut on_progress = |_: TurnProgress| {};
    let cancel = CancelToken::new();
    let mut sink = TurnSink {
        on_token: &mut on_token,
        on_progress: &mut on_progress,
        cancel: &cancel,
        steering: None,
    };
    let options = ChatTurnOptions::interactive();
    let chat = &engine.chat_orchestrator;
    let result = match notice {
        Some(notice) => chat.ask_with_session_with_notice(
            repo,
            prompt,
            &[],
            session,
            notice,
            &mut adapter,
            &mut sink,
            options,
        ),
        None => chat.ask_with_session_with_options(
            repo,
            prompt,
            &[],
            session,
            &mut adapter,
            &mut sink,
            options,
        ),
    }
    .unwrap();
    let request = adapter
        .requests
        .first()
        .map(|request| request.messages[1].content.clone())
        .unwrap_or_default();
    (result, request)
}

fn record(engine: &WorkspaceEngine, session: &str, run: &ChatCommandRun) {
    engine
        .session_store
        .append_chat_command_run(session, run, &SecretScanner::default())
        .unwrap();
}

fn run(run_id: &str, state: ChatCommandState, output: &str) -> ChatCommandRun {
    ChatCommandRun {
        run_id: run_id.to_string(),
        task_id: "task_1".to_string(),
        command: "make full-suite".to_string(),
        folder: "/work/project".to_string(),
        state,
        exit_code: (state == ChatCommandState::Failed).then_some(1),
        started_at_ms: 1_000,
        ended_at_ms: (state != ChatCommandState::Running).then_some(48_000),
        output: output.to_string(),
        files_changed: false,
    }
}

#[test]
fn a_chat_command_run_reaches_the_next_request_once_and_no_other_session() {
    let repo = temp_repo("once");
    let engine = app_engine(&repo);
    let session = ask(&engine, &repo, None, "Change it.", None).0.session.id;
    let other = ask(&engine, &repo, None, "Something else.", None)
        .0
        .session
        .id;
    record(
        &engine,
        &session,
        &run(
            "run_1",
            ChatCommandState::Failed,
            &format!("key {KEY}\nassertion zebra failed\n"),
        ),
    );

    let elsewhere = ask(&engine, &repo, Some(&other), "Go on.", None).1;
    assert!(!elsewhere.contains("zebra"), "{elsewhere}");

    let next = ask(&engine, &repo, Some(&session), "Why did it fail?", None).1;
    assert!(next.contains("--- command_run ---"), "{next}");
    assert!(next.contains("make full-suite"), "{next}");
    assert!(next.contains("> assertion zebra failed"), "{next}");
    assert!(!next.contains(KEY), "{next}");

    let after = ask(&engine, &repo, Some(&session), "Thanks.", None).1;
    assert!(!after.contains("zebra"), "{after}");
    assert!(!after.contains("command_run"), "{after}");
    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn a_running_chat_command_is_sent_as_running_and_again_when_it_has_ended() {
    let repo = temp_repo("running");
    let engine = app_engine(&repo);
    let session = ask(&engine, &repo, None, "Change it.", None).0.session.id;
    record(
        &engine,
        &session,
        &run("run_1", ChatCommandState::Running, ""),
    );
    let while_running = ask(&engine, &repo, Some(&session), "How far?", None).1;
    assert!(while_running.contains("Still running"), "{while_running}");

    record(
        &engine,
        &session,
        &run("run_1", ChatCommandState::Passed, "ok\n"),
    );
    let ended = ask(&engine, &repo, Some(&session), "And now?", None).1;
    assert!(ended.contains("Passed after 47 s"), "{ended}");
    let after = ask(&engine, &repo, Some(&session), "Thanks.", None).1;
    assert!(!after.contains("command_run"), "{after}");
    fs::remove_dir_all(repo).unwrap();
}

/// A turn Damaian starts itself is not the user's next message, so it neither
/// carries a run nor uses it up.
#[test]
fn a_turn_damaian_starts_leaves_a_chat_command_run_for_the_users_message() {
    let repo = temp_repo("notice");
    let engine = app_engine(&repo);
    let session = ask(&engine, &repo, None, "Change it.", None).0.session.id;
    record(
        &engine,
        &session,
        &run("run_1", ChatCommandState::Failed, "zebra\n"),
    );
    let rework = ask(
        &engine,
        &repo,
        Some(&session),
        "Rework the patch.",
        Some("Reworking the patch"),
    )
    .1;
    assert!(!rework.contains("zebra"), "{rework}");
    let next = ask(&engine, &repo, Some(&session), "Why did it fail?", None).1;
    assert!(next.contains("zebra"), "{next}");
    fs::remove_dir_all(repo).unwrap();
}

/// The pre-send review holds the turn: a declined one sent nothing, so the run
/// waits for the next message; a sent one used it up.
#[test]
fn a_declined_context_review_keeps_the_chat_command_run() {
    let repo = temp_repo("review");
    let mut paused = config(&repo);
    paused.pause_for_context_review = true;
    let mut engine = WorkspaceEngine::new(paused);
    engine.chat_orchestrator.enable_chat_commands();
    let plain = app_engine(&repo);
    let session = ask(&plain, &repo, None, "Change it.", None).0.session.id;
    record(
        &engine,
        &session,
        &run("run_1", ChatCommandState::Failed, "zebra\n"),
    );

    let decide = |decision: ContextDecision| -> String {
        let review = ask(&engine, &repo, Some(&session), "Why?", None)
            .0
            .context_review
            .expect("the turn pauses for review");
        let mut adapter = MockModelAdapter::new("Done.");
        let mut on_token = |_: &str| {};
        let mut on_progress = |_: TurnProgress| {};
        let cancel = CancelToken::new();
        let mut sink = TurnSink {
            on_token: &mut on_token,
            on_progress: &mut on_progress,
            cancel: &cancel,
            steering: None,
        };
        engine
            .chat_orchestrator
            .resume_after_context_decision(
                &review.id,
                decision,
                "desktop_user",
                &mut adapter,
                &mut sink,
            )
            .unwrap();
        adapter
            .requests
            .first()
            .map(|request| request.messages[1].content.clone())
            .unwrap_or_default()
    };
    assert_eq!(decide(ContextDecision::Decline), "");
    assert!(decide(ContextDecision::Send).contains("zebra"));
    assert!(!decide(ContextDecision::Send).contains("zebra"));
    fs::remove_dir_all(repo).unwrap();
}

/// The command line tool runs no such block, so its requests stay what they
/// were even in a session where the app recorded a run, and use nothing up.
#[test]
fn a_host_without_play_sends_the_same_request_with_or_without_chat_command_runs() {
    let repo = temp_repo("cli");
    let app = app_engine(&repo);
    let cli = WorkspaceEngine::new(config(&repo));
    let with_run = ask(&cli, &repo, None, "Change it.", None).0.session.id;
    let without = ask(&cli, &repo, None, "Change it.", None).0.session.id;
    record(
        &cli,
        &with_run,
        &run("run_1", ChatCommandState::Failed, "zebra\n"),
    );
    assert_eq!(
        ask(&cli, &repo, Some(&with_run), "Go on.", None).1,
        ask(&cli, &repo, Some(&without), "Go on.", None).1
    );
    let next = ask(&app, &repo, Some(&with_run), "Why?", None).1;
    assert!(next.contains("zebra"), "{next}");
    fs::remove_dir_all(repo).unwrap();
}

/// Without a run, a host that can run commands assembles the same user message
/// as one that cannot: only the system prompt differs between the two.
#[test]
fn a_request_without_chat_command_runs_is_unchanged() {
    let repo = temp_repo("none");
    let app = app_engine(&repo);
    let cli = WorkspaceEngine::new(config(&repo));
    assert_eq!(
        ask(&app, &repo, None, "Change it.", None).1,
        ask(&cli, &repo, None, "Change it.", None).1
    );
    fs::remove_dir_all(repo).unwrap();
}
