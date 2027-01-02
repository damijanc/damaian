//! Spec 123 requirement 9: what a command the user ran with **Play** puts into
//! their next message, and what every other request keeps.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use workspace_engine::{
    CONTINUED_AFTER_COMMAND_NOTICE, CONTINUED_AFTER_COMMAND_PROMPT, CancelToken, ChatCommandRun,
    ChatCommandState, ChatTurnOptions, ChatTurnResult, Config, ContextDecision, MockModelAdapter,
    ModelRequest, SecretScanner, TurnProgress, TurnSink, WorkspaceEngine,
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

/// One request to continue `run_id`, with what the model was sent.
struct Continued {
    result: Option<ChatTurnResult>,
    requests: Vec<ModelRequest>,
}

fn continue_after(engine: &WorkspaceEngine, repo: &Path, session: &str, run_id: &str) -> Continued {
    let mut adapter = MockModelAdapter::new("It passed.");
    let mut on_token = |_: &str| {};
    let mut on_progress = |_: TurnProgress| {};
    let cancel = CancelToken::new();
    let mut sink = TurnSink {
        on_token: &mut on_token,
        on_progress: &mut on_progress,
        cancel: &cancel,
        steering: None,
    };
    let result = engine
        .chat_orchestrator
        .continue_after_played_command(
            repo,
            session,
            run_id,
            &mut adapter,
            &mut sink,
            ChatTurnOptions::interactive(),
        )
        .unwrap();
    Continued {
        result,
        requests: adapter.requests,
    }
}

fn system_prompt_of(requests: &[ModelRequest]) -> String {
    requests
        .first()
        .map(|request| request.messages[0].content.clone())
        .unwrap_or_default()
}

fn user_request_of(requests: &[ModelRequest]) -> String {
    requests
        .first()
        .map(|request| request.messages[1].content.clone())
        .unwrap_or_default()
}

/// One typed turn, with the system prompt the model was sent.
fn ask_with_system(engine: &WorkspaceEngine, repo: &Path, session: &str, prompt: &str) -> String {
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
        .ask_with_session_with_options(
            repo,
            prompt,
            &[],
            Some(session),
            &mut adapter,
            &mut sink,
            ChatTurnOptions::interactive(),
        )
        .unwrap();
    system_prompt_of(&adapter.requests)
}

/// Review focus 1: a continuation starts no turn while the session waits on a
/// decision, whatever kind it is, and the run stays for the next message.
#[test]
fn a_continuation_waits_while_a_decision_waits() {
    let repo = temp_repo("continue-decision");
    let engine = app_engine(&repo);
    let first = ask(&engine, &repo, None, "Change it.", None).0;
    let session = first.session.id.clone();
    record(
        &engine,
        &session,
        &run("run_1", ChatCommandState::Passed, "ok zebra\n"),
    );

    for kind in ["command", "patch", "plan", "check_batch", "context_review"] {
        engine
            .session_store
            .await_approval(
                &first.task,
                &workspace_engine::PendingApprovalRef {
                    kind: kind.to_string(),
                    proposal_id: format!("{kind}prop_for_test"),
                },
            )
            .unwrap();
        assert!(
            engine.session_store.decision_waits(&session).unwrap(),
            "{kind}"
        );
        let refused = continue_after(&engine, &repo, &session, "run_1");
        assert!(
            refused.result.is_none(),
            "{kind} must hold the continuation"
        );
        assert!(refused.requests.is_empty(), "{kind} calls no model");
    }

    // A question waits under its own link, and holds it the same way.
    let question = workspace_engine::PendingQuestionRef::new();
    engine
        .session_store
        .record_question_asked(
            &session,
            &first.task.id,
            &question,
            &workspace_engine::AskUserInput {
                question: "Which one?".to_string(),
                options: vec!["This".to_string(), "That".to_string()],
                allow_free_text: true,
            },
        )
        .unwrap();
    engine
        .session_store
        .await_answer(&first.task, &question)
        .unwrap();
    assert!(engine.session_store.decision_waits(&session).unwrap());
    let refused = continue_after(&engine, &repo, &session, "run_1");
    assert!(refused.result.is_none());
    assert!(refused.requests.is_empty());

    // Nothing was used up: the next message carries the run.
    let next = ask(&engine, &repo, Some(&session), "Go on.", None).1;
    assert!(next.contains("zebra"), "{next}");

    // With no decision waiting, a run of that session is continued again.
    record(
        &engine,
        &session,
        &run("run_2", ChatCommandState::Passed, "ok\n"),
    );
    assert!(
        continue_after(&engine, &repo, &session, "run_2")
            .result
            .is_some()
    );
    fs::remove_dir_all(repo).unwrap();
}

/// The continuation's record is its own, not "sent": when its request never
/// left because the user declined the context review, the run waits for the
/// next message, and the continuation still happens only once.
#[test]
fn a_declined_context_review_after_a_continuation_keeps_the_run_for_the_next_message() {
    let repo = temp_repo("continue-review");
    let plain = app_engine(&repo);
    let session = ask(&plain, &repo, None, "Change it.", None).0.session.id;
    let mut paused = config(&repo);
    paused.pause_for_context_review = true;
    let mut engine = WorkspaceEngine::new(paused);
    engine.chat_orchestrator.enable_chat_commands();
    record(
        &engine,
        &session,
        &run("run_1", ChatCommandState::Passed, "ok zebra\n"),
    );

    let review = continue_after(&engine, &repo, &session, "run_1")
        .result
        .expect("a passed run is continued")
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
            ContextDecision::Decline,
            "desktop_user",
            &mut adapter,
            &mut sink,
        )
        .unwrap();
    assert!(
        adapter.requests.is_empty(),
        "a declined review sends nothing"
    );

    // The continuation still happens only once.
    let again = continue_after(&engine, &repo, &session, "run_1");
    assert!(again.result.is_none(), "a continuation took this run");
    assert!(again.requests.is_empty());

    // The run was not sent, so the next message carries it.
    let next = ask(&plain, &repo, Some(&session), "What did it print?", None).1;
    assert!(next.contains("zebra"), "{next}");
    fs::remove_dir_all(repo).unwrap();
}

/// Spec 126 requirements 1 to 3, D6 and D7: a passed command starts one turn
/// of Damaian's own, carried as its notice and not as typed, with the run in
/// the request; the same run asked for again does nothing.
#[test]
fn a_passed_command_is_continued_once_by_a_turn_of_damaians_own() {
    let repo = temp_repo("continued-once");
    let engine = app_engine(&repo);
    let session = ask(&engine, &repo, None, "Change it.", None).0.session.id;
    record(
        &engine,
        &session,
        &run("run_1", ChatCommandState::Passed, "ok zebra\n"),
    );

    let first = continue_after(&engine, &repo, &session, "run_1");
    let result = first.result.expect("a passed run is continued");
    assert_eq!(first.requests.len(), 1);
    let system = system_prompt_of(&first.requests);
    assert!(system.contains("goes on by itself"), "{system}");
    assert!(
        system.contains("Do not hand over the same command again"),
        "{system}"
    );
    let user = user_request_of(&first.requests);
    assert!(user.contains(CONTINUED_AFTER_COMMAND_PROMPT), "{user}");
    assert!(user.contains("--- command_run ---"), "{user}");
    assert!(user.contains("make full-suite"), "{user}");
    assert!(user.contains("Passed after 47 s"), "{user}");
    assert!(user.contains("> ok zebra"), "{user}");

    // Stored with its line, not as the user's words, and not as typed.
    let messages = engine.session_store.read_messages(&session).unwrap();
    let stored = messages
        .iter()
        .find(|message| message.task_id.as_deref() == Some(result.task.id.as_str()))
        .expect("the continuation's request is stored as its user message");
    assert_eq!(stored.role, "user");
    assert_eq!(stored.content, CONTINUED_AFTER_COMMAND_PROMPT);
    assert!(!stored.typed);
    let notices = engine.session_store.read_turn_notices(&session).unwrap();
    assert!(
        notices.iter().any(|notice| notice.task_id == result.task.id
            && notice.notice == CONTINUED_AFTER_COMMAND_NOTICE),
        "{notices:?}"
    );

    // A second window, a late event or a reloaded page asking again.
    let second = continue_after(&engine, &repo, &session, "run_1");
    assert!(second.result.is_none());
    assert!(
        second.requests.is_empty(),
        "nothing to continue calls no model"
    );
    fs::remove_dir_all(repo).unwrap();
}

/// The run reaches the model once: a message after the continuation does not
/// carry it again, and asking to continue it once more does nothing.
#[test]
fn a_message_after_the_continuation_does_not_carry_the_run_again() {
    let repo = temp_repo("continue-then-message");
    let engine = app_engine(&repo);
    let session = ask(&engine, &repo, None, "Change it.", None).0.session.id;
    record(
        &engine,
        &session,
        &run("run_1", ChatCommandState::Passed, "ok zebra\n"),
    );

    assert!(
        continue_after(&engine, &repo, &session, "run_1")
            .result
            .is_some()
    );
    let next = ask(&engine, &repo, Some(&session), "And now?", None).1;
    assert!(!next.contains("zebra"), "{next}");
    assert!(!next.contains("command_run"), "{next}");
    let again = continue_after(&engine, &repo, &session, "run_1");
    assert!(again.result.is_none());
    assert!(again.requests.is_empty());
    fs::remove_dir_all(repo).unwrap();
}

/// Only a run that passed is continued: a failed, stopped, running or unknown
/// run keeps its button and the user's next message, and starts nothing.
#[test]
fn only_a_passed_run_is_continued() {
    let repo = temp_repo("continue-states");
    let engine = app_engine(&repo);
    let session = ask(&engine, &repo, None, "Change it.", None).0.session.id;
    for (run_id, state) in [
        ("run_running", ChatCommandState::Running),
        ("run_failed", ChatCommandState::Failed),
        ("run_stopped", ChatCommandState::Stopped),
        ("run_unknown", ChatCommandState::Unknown),
    ] {
        record(&engine, &session, &run(run_id, state, "zebra\n"));
        let attempt = continue_after(&engine, &repo, &session, run_id);
        assert!(attempt.result.is_none(), "{state:?} must not continue");
        assert!(attempt.requests.is_empty(), "{state:?} calls no model");
        // Nothing was used up: the user's own message still carries it.
        let next = ask(&engine, &repo, Some(&session), "What happened?", None).1;
        assert!(next.contains("command_run"), "{state:?}: {next}");
    }
    // A run that this session never saw is not continued either.
    let unknown = continue_after(&engine, &repo, &session, "run_never_recorded");
    assert!(unknown.result.is_none());
    assert!(unknown.requests.is_empty());

    record(
        &engine,
        &session,
        &run("run_passed", ChatCommandState::Passed, "ok\n"),
    );
    assert!(
        continue_after(&engine, &repo, &session, "run_passed")
            .result
            .is_some()
    );
    fs::remove_dir_all(repo).unwrap();
}

/// A run belongs to its own session: asking for it in another session starts
/// nothing there and leaves it for its own.
#[test]
fn another_sessions_run_is_not_continued() {
    let repo = temp_repo("continue-other-session");
    let engine = app_engine(&repo);
    let mine = ask(&engine, &repo, None, "Change it.", None).0.session.id;
    let theirs = ask(&engine, &repo, None, "Something else.", None)
        .0
        .session
        .id;
    record(
        &engine,
        &theirs,
        &run("run_theirs", ChatCommandState::Passed, "ok zebra\n"),
    );

    let elsewhere = continue_after(&engine, &repo, &mine, "run_theirs");
    assert!(elsewhere.result.is_none());
    assert!(elsewhere.requests.is_empty());

    let home = continue_after(&engine, &repo, &theirs, "run_theirs");
    assert!(home.result.is_some());
    assert!(user_request_of(&home.requests).contains("zebra"));
    fs::remove_dir_all(repo).unwrap();
}

/// With `continue_after_played_command` off, the engine refuses the
/// continuation and the prompt is the text of before; a host that cannot run
/// a command has nothing to continue either.
#[test]
fn with_the_switch_off_a_passed_run_is_not_continued() {
    let repo = temp_repo("continue-switch-off");
    let mut off = config(&repo);
    off.continue_after_played_command = false;
    let mut engine = WorkspaceEngine::new(off);
    engine.chat_orchestrator.enable_chat_commands();
    let session = ask(&engine, &repo, None, "Change it.", None).0.session.id;
    record(
        &engine,
        &session,
        &run("run_1", ChatCommandState::Passed, "ok zebra\n"),
    );

    let refused = continue_after(&engine, &repo, &session, "run_1");
    assert!(refused.result.is_none());
    assert!(refused.requests.is_empty());
    // The run was not used up, and the paragraph is the text of before.
    let next = ask(&engine, &repo, Some(&session), "And now?", None);
    assert!(next.1.contains("command_run"), "{}", next.1);
    let system = ask_with_system(&engine, &repo, &session, "And now?");
    assert!(!system.contains("goes on by itself"), "{system}");
    assert!(system.contains("one click"), "{system}");

    // The switch on, in one more session, adds the sentence to the paragraph.
    let on = app_engine(&repo);
    let with_switch = ask(&on, &repo, None, "Change it.", None).0.session.id;
    record(
        &on,
        &with_switch,
        &run("run_2", ChatCommandState::Passed, "ok\n"),
    );
    let continued = continue_after(&on, &repo, &with_switch, "run_2");
    assert!(continued.result.is_some());
    assert!(
        system_prompt_of(&continued.requests).contains("goes on by itself"),
        "the switch on tells the model"
    );
    fs::remove_dir_all(repo).unwrap();
}

/// A host that cannot show a `run-command` block runs no Play command, so its
/// engine refuses a continuation even with the switch on.
#[test]
fn a_host_without_play_has_nothing_to_continue() {
    let repo = temp_repo("continue-cli");
    let cli = WorkspaceEngine::new(config(&repo));
    let session = ask(&cli, &repo, None, "Change it.", None).0.session.id;
    record(
        &cli,
        &session,
        &run("run_1", ChatCommandState::Passed, "ok zebra\n"),
    );

    let attempt = continue_after(&cli, &repo, &session, "run_1");
    assert!(attempt.result.is_none());
    assert!(attempt.requests.is_empty());
    // The next message still carries it, for the host that can run commands.
    let app = app_engine(&repo);
    assert!(
        ask(&app, &repo, Some(&session), "And now?", None)
            .1
            .contains("zebra")
    );
    fs::remove_dir_all(repo).unwrap();
}

/// After a reload the continuation is remembered: a fresh engine over the same
/// data directory finds nothing to continue.
#[test]
fn a_continuation_after_a_reload_does_not_run_twice() {
    let repo = temp_repo("continue-reload");
    let before = app_engine(&repo);
    let session = ask(&before, &repo, None, "Change it.", None).0.session.id;
    record(
        &before,
        &session,
        &run("run_1", ChatCommandState::Passed, "ok zebra\n"),
    );
    assert!(
        continue_after(&before, &repo, &session, "run_1")
            .result
            .is_some()
    );
    drop(before);

    let reloaded = app_engine(&repo);
    let again = continue_after(&reloaded, &repo, &session, "run_1");
    assert!(again.result.is_none());
    assert!(again.requests.is_empty());
    fs::remove_dir_all(repo).unwrap();
}
