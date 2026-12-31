//! Model-initiated clarification, per
//! `docs/specs/50_model_initiated_clarification/proposal.md`.
//!
//! Task 1 pins the store half: the question bounds, the typed link that a
//! waiting question leaves on its task (never an approval link), and the two
//! question events that put the exchange in the transcript. Nothing in the
//! chat loop writes these yet.
//!
//! Task 2 pins the per-turn cap, `agent_max_questions_per_turn`.
//!
//! Task 3 pins where the tool is offered: only with a user present and a cap
//! above zero, in every mode, and refused as a tool result anywhere else.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use workspace_engine::{
    ANSWER_MAX_CHARS, AskUserInput, CancelToken, ChatTurnOptions, ChatTurnResult,
    CompletionReasonCode, Config, ConfigOverlay, MAX_QUESTIONS_PER_TURN_CEILING, MockModelAdapter,
    ModelAdapter, ModelProviderConfig, OPTION_MAX_CHARS, OPTIONS_MAX, OPTIONS_MIN,
    PendingApprovalRef, PendingDecision, PendingQuestionRef, QUESTION_MAX_CHARS,
    RepositoryConfigReport, RepositoryKeyClass, RoundBudgetDecision, SessionMode, SessionStore,
    Task, TaskStatus, ToolCall, TurnProgress, TurnSink, WorkspaceEngine, validate_answer,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_data_dir(name: &str) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock should work")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damaian-clarification-{name}-{now}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("temp dir should be created");
    dir
}

fn session_log(data_dir: &Path, session_id: &str) -> String {
    fs::read_to_string(
        data_dir
            .join("sessions")
            .join(format!("{session_id}.jsonl")),
    )
    .expect("session log should exist")
}

fn input(question: &str, options: &[&str], allow_free_text: bool) -> AskUserInput {
    AskUserInput {
        question: question.to_string(),
        options: options.iter().map(|option| option.to_string()).collect(),
        allow_free_text,
    }
}

fn cli_or_shell() -> AskUserInput {
    input(
        "Did you mean the CLI or the shell?",
        &["The CLI", "The shell"],
        false,
    )
}

/// A store with one session and one task in it.
fn fixture(name: &str) -> (PathBuf, SessionStore, Task) {
    let data_dir = temp_data_dir(name);
    let store = SessionStore::new(&data_dir);
    let session = store.create_session("repo_1", "Clarify").unwrap();
    let task = store
        .create_task(&session.id, "clean this up", "mock", "mock")
        .unwrap();
    (data_dir, store, task)
}

/// The last `task_status_updated` line in the log, raw.
fn last_status_line(data_dir: &Path, session_id: &str) -> String {
    session_log(data_dir, session_id)
        .lines()
        .rfind(|line| line.contains("\"eventType\":\"task_status_updated\""))
        .expect("a status event should have been written")
        .to_string()
}

#[test]
fn the_bounds_are_enforced_as_errors_not_truncation() {
    assert_eq!(QUESTION_MAX_CHARS, 300, "context.md §8 records this value");
    assert_eq!(OPTION_MAX_CHARS, 60, "context.md §8 records this value");
    assert_eq!((OPTIONS_MIN, OPTIONS_MAX), (2, 4), "context.md §8");
    assert_eq!(ANSWER_MAX_CHARS, 2_000, "context.md §8 records this value");

    // Exactly at each bound passes.
    let at_bound = input(
        &"q".repeat(QUESTION_MAX_CHARS),
        &[&"a".repeat(OPTION_MAX_CHARS), "b", "c", "d"],
        true,
    );
    assert_eq!(at_bound.validate(), Ok(()));
    // Characters, not bytes: a non-ASCII question at the bound still passes.
    assert_eq!(
        input(&"é".repeat(QUESTION_MAX_CHARS), &["a", "b"], false).validate(),
        Ok(())
    );

    let long_question = input(&"q".repeat(QUESTION_MAX_CHARS + 1), &["a", "b"], false);
    let error = long_question.validate().unwrap_err();
    assert!(error.contains("300"), "{error}");

    let too_many = input("Which?", &["a", "b", "c", "d", "e"], false);
    let error = too_many.validate().unwrap_err();
    assert!(error.contains('4'), "{error}");

    let long_option = input("Which?", &[&"a".repeat(OPTION_MAX_CHARS + 1), "b"], false);
    let error = long_option.validate().unwrap_err();
    assert!(error.contains("60"), "{error}");

    // The input is reported, never quietly shortened.
    assert_eq!(
        long_question.question.chars().count(),
        QUESTION_MAX_CHARS + 1
    );
}

#[test]
fn options_are_required() {
    for options in [&[][..], &["Only one"][..]] {
        let error = input("Which?", options, true).validate().unwrap_err();
        assert!(error.contains('2'), "{error}");
    }
}

#[test]
fn an_empty_question_or_option_or_a_repeated_option_is_refused() {
    assert!(input("   ", &["a", "b"], false).validate().is_err());
    assert!(input("Which?", &["a", " "], false).validate().is_err());
    assert!(
        input("Which?", &["Same", "Same"], false)
            .validate()
            .is_err()
    );
}

#[test]
fn an_answer_must_match_its_option_or_be_permitted_free_text() {
    let closed = cli_or_shell();
    assert_eq!(validate_answer(&closed, "The shell", Some(1)), Ok(()));
    // The label must be the option's own label.
    assert!(validate_answer(&closed, "The CLI", Some(1)).is_err());
    assert!(validate_answer(&closed, "The CLI", Some(2)).is_err());
    // Free text needs `allow_free_text`.
    assert!(validate_answer(&closed, "Both, actually", None).is_err());

    let open = input("Which?", &["a", "b"], true);
    assert_eq!(validate_answer(&open, "Both, actually", None), Ok(()));
    assert!(validate_answer(&open, "   ", None).is_err());
    assert!(validate_answer(&open, &"x".repeat(ANSWER_MAX_CHARS + 1), None).is_err());
    assert_eq!(
        validate_answer(&open, &"x".repeat(ANSWER_MAX_CHARS), None),
        Ok(())
    );
}

#[test]
fn a_question_link_is_not_an_approval_link() {
    let (data_dir, store, task) = fixture("link");
    let question = PendingQuestionRef::new();
    assert!(question.question_id().starts_with("question_"));
    store
        .record_question_asked(&task.session_id, &task.id, &question, &cli_or_shell())
        .unwrap();

    let waiting = store.await_answer(&task, &question).unwrap();

    assert_eq!(waiting.status, TaskStatus::WaitingForApproval);
    assert_eq!(
        store
            .pending_approval_for(&task.session_id, &task.id)
            .unwrap(),
        None,
        "a waiting question must never read as a pending approval"
    );
    match store
        .pending_decision_for(&task.session_id, &task.id)
        .unwrap()
    {
        Some(PendingDecision::Question(found)) => assert_eq!(found, question),
        other => panic!("expected a question, got {other:?}"),
    }
    let line = last_status_line(&data_dir, &task.session_id);
    assert!(line.contains("\"pendingQuestion\""), "{line}");
    assert!(!line.contains("pendingApproval"), "{line}");
    assert!(!line.contains("\"kind\""), "{line}");
}

#[test]
fn a_question_must_be_recorded_before_a_task_can_wait_on_it() {
    let (_data_dir, store, task) = fixture("unrecorded");
    assert!(
        store
            .await_answer(&task, &PendingQuestionRef::new())
            .is_err()
    );
}

#[test]
fn an_approval_link_still_reads_as_before() {
    let (_data_dir, store, task) = fixture("approval");
    let approval = PendingApprovalRef {
        kind: "command".to_string(),
        proposal_id: "cmd_1".to_string(),
    };
    store.await_approval(&task, &approval).unwrap();

    assert_eq!(
        store
            .pending_approval_for(&task.session_id, &task.id)
            .unwrap(),
        Some(approval.clone())
    );
    assert_eq!(
        store
            .pending_decision_for(&task.session_id, &task.id)
            .unwrap(),
        Some(PendingDecision::Approval(approval))
    );
}

#[test]
fn the_newest_link_wins_across_kinds() {
    let (_data_dir, store, task) = fixture("newest");
    let approval = PendingApprovalRef {
        kind: "plan".to_string(),
        proposal_id: "plan_1".to_string(),
    };
    store.await_approval(&task, &approval).unwrap();

    let question = PendingQuestionRef::new();
    store
        .record_question_asked(&task.session_id, &task.id, &question, &cli_or_shell())
        .unwrap();
    store.await_answer(&task, &question).unwrap();
    assert_eq!(
        store
            .pending_approval_for(&task.session_id, &task.id)
            .unwrap(),
        None,
        "the question replaced the approval"
    );
    assert_eq!(
        store
            .pending_decision_for(&task.session_id, &task.id)
            .unwrap(),
        Some(PendingDecision::Question(question))
    );

    store
        .update_task_status(&task, TaskStatus::PreparingContext, None)
        .unwrap();
    assert_eq!(
        store
            .pending_decision_for(&task.session_id, &task.id)
            .unwrap(),
        None,
        "a later status event without a link clears it"
    );
}

#[test]
fn an_answered_question_cannot_be_answered_again() {
    let (_data_dir, store, task) = fixture("twice");
    let question = PendingQuestionRef::new();
    store
        .record_question_asked(&task.session_id, &task.id, &question, &cli_or_shell())
        .unwrap();

    let state = store
        .record_question_answered(
            &task.session_id,
            question.question_id(),
            "The shell",
            Some(1),
        )
        .unwrap();
    assert_eq!(state.answer, Some(("The shell".to_string(), Some(1))));

    assert!(
        store
            .record_question_answered(&task.session_id, question.question_id(), "The CLI", Some(0))
            .is_err()
    );
    let state = store
        .question_state(&task.session_id, question.question_id())
        .unwrap()
        .expect("the question is recorded");
    assert_eq!(state.answer, Some(("The shell".to_string(), Some(1))));
}

#[test]
fn an_answer_to_an_unknown_question_or_an_invalid_answer_is_refused() {
    let (_data_dir, store, task) = fixture("unknown");
    assert!(
        store
            .record_question_answered(&task.session_id, "question_missing", "The CLI", Some(0))
            .is_err()
    );

    let question = PendingQuestionRef::new();
    store
        .record_question_asked(&task.session_id, &task.id, &question, &cli_or_shell())
        .unwrap();
    assert!(
        store
            .record_question_answered(&task.session_id, question.question_id(), "Neither", None)
            .is_err(),
        "free text is not allowed on this question"
    );
    let state = store
        .question_state(&task.session_id, question.question_id())
        .unwrap()
        .unwrap();
    assert_eq!(state.answer, None, "a refused answer records nothing");
}

#[test]
fn an_invalid_question_is_not_recorded() {
    let (_data_dir, store, task) = fixture("invalid");
    let question = PendingQuestionRef::new();
    assert!(
        store
            .record_question_asked(
                &task.session_id,
                &task.id,
                &question,
                &input("Which?", &["Only one"], false),
            )
            .is_err()
    );
    assert_eq!(
        store
            .question_state(&task.session_id, question.question_id())
            .unwrap(),
        None
    );
}

#[test]
fn a_question_state_reads_back_what_was_asked() {
    let (_data_dir, store, task) = fixture("state");
    let question = PendingQuestionRef::new();
    let asked = input("Which crate?", &["engine", "cli", "shell"], true);
    store
        .record_question_asked(&task.session_id, &task.id, &question, &asked)
        .unwrap();

    let state = store
        .question_state(&task.session_id, question.question_id())
        .unwrap()
        .unwrap();
    assert_eq!(state.question_id, question.question_id());
    assert_eq!(state.task_id, task.id);
    assert_eq!(state.input(), asked);
    assert_eq!(state.answer, None);
}

#[test]
fn a_question_rewound_past_is_gone() {
    let (_data_dir, store, task) = fixture("rewind");
    store
        .append_message(&task.session_id, Some(&task.id), "user", "clean this up")
        .unwrap();
    let through = store.latest_event_seq(&task.session_id).unwrap();

    let question = PendingQuestionRef::new();
    store
        .record_question_asked(&task.session_id, &task.id, &question, &cli_or_shell())
        .unwrap();
    store
        .record_question_answered(&task.session_id, question.question_id(), "The CLI", Some(0))
        .unwrap();
    store
        .rewind_conversation(&task.session_id, through)
        .unwrap();

    assert_eq!(
        store
            .question_state(&task.session_id, question.question_id())
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .questions_asked_in_task(&task.session_id, &task.id)
            .unwrap(),
        0
    );
    let roles: Vec<String> = store
        .read_messages(&task.session_id)
        .unwrap()
        .into_iter()
        .map(|message| message.role)
        .collect();
    assert_eq!(roles, vec!["user"]);
}

#[test]
fn questions_appear_in_the_transcript_in_order() {
    let (_data_dir, store, task) = fixture("transcript");
    store
        .append_message(&task.session_id, Some(&task.id), "user", "clean this up")
        .unwrap();
    let question = PendingQuestionRef::new();
    store
        .record_question_asked(&task.session_id, &task.id, &question, &cli_or_shell())
        .unwrap();
    store
        .record_question_answered(&task.session_id, question.question_id(), "The CLI", Some(0))
        .unwrap();
    store
        .append_message(&task.session_id, Some(&task.id), "assistant", "Done.")
        .unwrap();

    let messages = store.read_messages(&task.session_id).unwrap();
    let shape: Vec<(&str, &str)> = messages
        .iter()
        .map(|message| (message.role.as_str(), message.content.as_str()))
        .collect();
    assert_eq!(
        shape,
        vec![
            ("user", "clean this up"),
            ("question", "Did you mean the CLI or the shell?"),
            ("answer", "The CLI"),
            ("assistant", "Done."),
        ]
    );
    assert_eq!(messages[1].id, question.question_id());
    assert_eq!(messages[1].task_id.as_deref(), Some(task.id.as_str()));
    assert_eq!(messages[2].task_id.as_deref(), Some(task.id.as_str()));

    let with_seq = store.read_messages_with_seq(&task.session_id).unwrap();
    assert_eq!(with_seq.len(), 4);
    assert!(with_seq.windows(2).all(|pair| pair[0].0 < pair[1].0));
}

#[test]
fn a_session_with_no_questions_reads_exactly_as_before() {
    let (_data_dir, store, task) = fixture("unchanged");
    store
        .append_message(&task.session_id, Some(&task.id), "user", "hello")
        .unwrap();
    store
        .append_message(&task.session_id, Some(&task.id), "assistant", "hi")
        .unwrap();
    let messages = store.read_messages(&task.session_id).unwrap();
    assert_eq!(
        messages
            .iter()
            .map(|message| (message.role.as_str(), message.content.as_str()))
            .collect::<Vec<_>>(),
        vec![("user", "hello"), ("assistant", "hi")]
    );
    assert_eq!(
        store
            .pending_decision_for(&task.session_id, &task.id)
            .unwrap(),
        None
    );
}

#[test]
fn questions_are_counted_per_task() {
    let (_data_dir, store, task) = fixture("count");
    let other = store
        .create_task(&task.session_id, "another turn", "mock", "mock")
        .unwrap();
    for _ in 0..2 {
        store
            .record_question_asked(
                &task.session_id,
                &task.id,
                &PendingQuestionRef::new(),
                &cli_or_shell(),
            )
            .unwrap();
    }
    store
        .record_question_asked(
            &task.session_id,
            &other.id,
            &PendingQuestionRef::new(),
            &cli_or_shell(),
        )
        .unwrap();

    assert_eq!(
        store
            .questions_asked_in_task(&task.session_id, &task.id)
            .unwrap(),
        2
    );
    assert_eq!(
        store
            .questions_asked_in_task(&task.session_id, &other.id)
            .unwrap(),
        1
    );
}

// Task 2: the per-turn cap is a Preference with a hard ceiling (`context.md`
// §8). Over the ceiling is an error at every scope, never a clamp: a clamp
// would let a repository ask for an interrogation and quietly get the most
// allowed.

/// Loads `user` then `repository` at their real scopes, as a desktop request
/// does. The user file is trusted, so a bad value there fails the load.
fn load_config(
    name: &str,
    user: &str,
    repository: &str,
) -> workspace_engine::Result<(Config, RepositoryConfigReport)> {
    let root = temp_data_dir(name);
    let data_dir = root.join(".damaian");
    let user_config = data_dir.join("config").join("user.conf");
    let repository_config = Config::repository_config_path(&root);
    fs::create_dir_all(user_config.parent().unwrap()).unwrap();
    fs::write(&user_config, user).unwrap();
    fs::create_dir_all(repository_config.parent().unwrap()).unwrap();
    fs::write(&repository_config, repository).unwrap();
    let base = Config {
        data_dir,
        require_approval_for_file_edits: true,
        ..Config::default()
    };
    let loaded = Config::load_scoped(
        base,
        Some(&user_config),
        Some(&repository_config),
        None,
        Some(&root),
    );
    let _ = fs::remove_dir_all(&root);
    loaded
}

#[test]
fn the_question_cap_defaults_to_two_under_a_ceiling_of_four() {
    assert_eq!(Config::default().agent_max_questions_per_turn, 2);
    assert_eq!(MAX_QUESTIONS_PER_TURN_CEILING, 4);
    let (config, report) = load_config("cap-default", "", "").unwrap();
    assert_eq!(config.agent_max_questions_per_turn, 2);
    assert!(report.rejected_keys.is_empty());
}

#[test]
fn a_cap_over_the_ceiling_fails_a_user_config_and_names_the_ceiling() {
    let error = ConfigOverlay::parse("agent_max_questions_per_turn=5\n")
        .expect_err("5 is over the ceiling")
        .to_string();
    assert!(error.contains("agent_max_questions_per_turn"), "{error}");
    let ceiling = MAX_QUESTIONS_PER_TURN_CEILING.to_string();
    assert!(
        error.contains(&ceiling),
        "the error must name the ceiling: {error}"
    );

    let loaded = load_config("cap-user-over", "agent_max_questions_per_turn=5\n", "");
    assert!(loaded.is_err(), "a user value over the ceiling must fail");
}

#[test]
fn a_cap_over_the_ceiling_is_refused_at_repository_scope_not_clamped() {
    let (config, report) =
        load_config("cap-repo-over", "", "agent_max_questions_per_turn=5\n").unwrap();
    assert_eq!(
        config.agent_max_questions_per_turn, 2,
        "the default holds; a clamp would read 4"
    );
    assert_eq!(
        report.rejected_key_names(),
        vec!["agent_max_questions_per_turn"]
    );
    assert_eq!(
        report.rejected_keys[0].class,
        RepositoryKeyClass::Unparsable
    );
}

#[test]
fn zero_and_the_ceiling_are_accepted_at_both_scopes() {
    for value in [0, MAX_QUESTIONS_PER_TURN_CEILING] {
        let line = format!("agent_max_questions_per_turn={value}\n");
        let (config, _) = load_config("cap-user-ok", &line, "").unwrap();
        assert_eq!(config.agent_max_questions_per_turn, value, "user {value}");

        let (config, report) = load_config("cap-repo-ok", "", &line).unwrap();
        assert_eq!(config.agent_max_questions_per_turn, value, "repo {value}");
        assert!(
            report.rejected_keys.is_empty(),
            "{:?}",
            report.rejected_keys
        );
    }
}

#[test]
fn a_repository_may_lower_or_raise_the_cap_within_the_ceiling() {
    let (config, report) = load_config(
        "cap-repo-raise",
        "agent_max_questions_per_turn=1\n",
        "agent_max_questions_per_turn=3\n",
    )
    .unwrap();
    assert_eq!(config.agent_max_questions_per_turn, 3);
    assert!(report.rejected_keys.is_empty());
}

#[test]
fn the_cap_round_trips_through_both_policy_texts() {
    let overlay = ConfigOverlay::parse("agent_max_questions_per_turn=0\n").unwrap();
    assert!(
        overlay
            .to_policy_text()
            .contains("agent_max_questions_per_turn=0"),
        "{}",
        overlay.to_policy_text()
    );
    let config = Config {
        agent_max_questions_per_turn: 3,
        require_approval_for_file_edits: true,
        ..Config::default()
    };
    assert!(
        config
            .to_policy_text()
            .contains("agent_max_questions_per_turn=3")
    );
}

#[test]
fn a_profile_may_not_carry_the_cap() {
    let overlay = ConfigOverlay::parse("agent_max_questions_per_turn=1\n").unwrap();
    let (carried, refused) = workspace_engine::split_profile_keys(overlay);
    assert_eq!(carried.agent_max_questions_per_turn, None);
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0].key, "agent_max_questions_per_turn");
    assert_eq!(refused[0].class, RepositoryKeyClass::Forbidden);
}

// Task 3: `ask_user` is offered only where a user can answer it, and refused
// as a tool result everywhere else. Nothing pauses yet; that is Task 4.

fn temp_repo(name: &str) -> PathBuf {
    let repo = temp_data_dir(&format!("repo-{name}"));
    fs::write(repo.join("README.md"), "# Clarification test\n").expect("a file to read");
    repo
}

/// The active provider with native tools on: `ask_user` is a native tool, and
/// without them no tool list is sent at all.
fn native_provider(id: &str) -> ModelProviderConfig {
    ModelProviderConfig {
        id: id.to_string(),
        label: id.to_string(),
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
    }
}

fn engine_for(repo: &Path, max_questions: u32) -> WorkspaceEngine {
    let mut config = Config {
        data_dir: repo.join(".damaian"),
        // Throwaway repository: a watcher would only cost FSEvents registration.
        enable_index_watcher: false,
        agent_max_questions_per_turn: max_questions,
        require_approval_for_file_edits: true,
        ..Config::default()
    };
    config
        .model_providers
        .push(native_provider(&config.model_provider));
    assert!(config.supports_native_tools());
    WorkspaceEngine::new(config)
}

fn turn(
    engine: &WorkspaceEngine,
    repo: &Path,
    session_id: Option<&str>,
    user_present: bool,
    adapter: &mut dyn ModelAdapter,
) -> ChatTurnResult {
    let options = if user_present {
        ChatTurnOptions::interactive()
    } else {
        ChatTurnOptions::default()
    };
    turn_with_options(engine, repo, session_id, options, adapter)
}

fn turn_with_options(
    engine: &WorkspaceEngine,
    repo: &Path,
    session_id: Option<&str>,
    options: ChatTurnOptions,
    adapter: &mut dyn ModelAdapter,
) -> ChatTurnResult {
    let cancel = CancelToken::new();
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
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
            "Clean this up.",
            &[],
            session_id,
            adapter,
            &mut sink,
            options,
        )
        .expect("the turn should run")
}

/// The tool names the first model request of a turn offered, in a session set
/// to `mode` beforehand.
fn offered_tools(repo: &Path, mode: SessionMode, user_present: bool, cap: u32) -> Vec<String> {
    let options = if user_present {
        ChatTurnOptions::interactive()
    } else {
        ChatTurnOptions::default()
    };
    offered_tools_with(repo, mode, options, cap)
}

fn offered_tools_with(
    repo: &Path,
    mode: SessionMode,
    options: ChatTurnOptions,
    cap: u32,
) -> Vec<String> {
    let engine = engine_for(repo, cap);
    let mut warm = MockModelAdapter::new("Ready.");
    let session = turn_with_options(&engine, repo, None, options.clone(), &mut warm)
        .session
        .id;
    engine
        .session_store
        .set_session_mode(&session, mode, "user")
        .unwrap();
    let mut adapter = MockModelAdapter::new("Done.");
    turn_with_options(&engine, repo, Some(&session), options, &mut adapter);
    adapter.requests[0]
        .tools
        .as_ref()
        .expect("the default provider offers native tools")
        .iter()
        .map(|tool| tool.name.clone())
        .collect()
}

fn ask_user_call(arguments_json: &str) -> ToolCall {
    ToolCall {
        id: "call_ask".to_string(),
        name: "ask_user".to_string(),
        arguments_json: arguments_json.to_string(),
    }
}

const CLI_OR_SHELL_CALL: &str =
    r#"{"question":"Did you mean the CLI or the shell?","options":["The CLI","The shell"]}"#;

/// The model asks once, then answers in plain text.
fn asks_then_answers(arguments_json: &str) -> MockModelAdapter {
    MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "Assuming the CLI.".to_string()],
        vec![vec![ask_user_call(arguments_json)], Vec::new()],
    )
}

fn tool_results(engine: &WorkspaceEngine, session_id: &str) -> Vec<String> {
    engine
        .session_store
        .read_messages(session_id)
        .unwrap()
        .into_iter()
        .filter(|message| message.role == "tool")
        .map(|message| message.content)
        .collect()
}

/// The pending chat-turn files a repository's data directory holds.
fn pending_turns(repo: &Path) -> usize {
    fs::read_dir(repo.join(".damaian").join("chat").join("pending"))
        .map(|entries| entries.flatten().count())
        .unwrap_or(0)
}

fn resume_after_answer(
    engine: &WorkspaceEngine,
    question_id: &str,
    answer: &str,
    selected_option: Option<usize>,
    adapter: &mut dyn ModelAdapter,
) -> workspace_engine::Result<ChatTurnResult> {
    let cancel = CancelToken::new();
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
    let mut sink = TurnSink {
        on_token: &mut on_token,
        on_progress: &mut on_progress,
        cancel: &cancel,
        steering: None,
    };
    engine.chat_orchestrator.resume_after_answer(
        question_id,
        answer,
        selected_option,
        adapter,
        &mut sink,
    )
}

fn resume_after_command(
    engine: &WorkspaceEngine,
    proposal_id: &str,
    approved: bool,
    adapter: &mut dyn ModelAdapter,
) -> workspace_engine::Result<ChatTurnResult> {
    let cancel = CancelToken::new();
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
    let mut sink = TurnSink {
        on_token: &mut on_token,
        on_progress: &mut on_progress,
        cancel: &cancel,
        steering: None,
    };
    engine.chat_orchestrator.resume_after_command_decision(
        proposal_id,
        approved,
        "tester",
        adapter,
        &mut sink,
    )
}

fn resume_after_plan(
    engine: &WorkspaceEngine,
    proposal_id: &str,
    adapter: &mut dyn ModelAdapter,
) -> workspace_engine::Result<ChatTurnResult> {
    let cancel = CancelToken::new();
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
    let mut sink = TurnSink {
        on_token: &mut on_token,
        on_progress: &mut on_progress,
        cancel: &cancel,
        steering: None,
    };
    engine.chat_orchestrator.resume_after_plan_decision(
        proposal_id,
        true,
        None,
        "tester",
        adapter,
        &mut sink,
    )
}

fn resume_after_fallback(
    engine: &WorkspaceEngine,
    proposal_id: &str,
    adapter: &mut dyn ModelAdapter,
) -> workspace_engine::Result<ChatTurnResult> {
    let cancel = CancelToken::new();
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
    let mut sink = TurnSink {
        on_token: &mut on_token,
        on_progress: &mut on_progress,
        cancel: &cancel,
        steering: None,
    };
    engine.chat_orchestrator.resume_after_fallback_decision(
        proposal_id,
        true,
        "tester",
        adapter,
        &mut sink,
    )
}

fn resume_round_budget(
    engine: &WorkspaceEngine,
    proposal_id: &str,
    adapter: &mut dyn ModelAdapter,
) -> workspace_engine::Result<ChatTurnResult> {
    let cancel = CancelToken::new();
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
    let mut sink = TurnSink {
        on_token: &mut on_token,
        on_progress: &mut on_progress,
        cancel: &cancel,
        steering: None,
    };
    engine.chat_orchestrator.resume_round_budget(
        proposal_id,
        RoundBudgetDecision::Continue,
        "tester",
        adapter,
        &mut sink,
    )
}

/// The model asks one question and the turn pauses on it.
fn paused_on_question(
    engine: &WorkspaceEngine,
    repo: &Path,
    arguments_json: &str,
) -> ChatTurnResult {
    let mut adapter = asks_then_answers(arguments_json);
    let paused = turn(engine, repo, None, true, &mut adapter);
    assert!(
        paused.question_proposal.is_some(),
        "the turn should have paused on the question"
    );
    // Spec 116 requirement 12: the engine's pause line is tagged where it is
    // written.
    let messages = engine
        .session_store
        .read_messages(&paused.session.id)
        .unwrap();
    let last = messages.last().expect("the pause line is stored");
    assert_eq!(last.content, "I need an answer from you before continuing.");
    assert_eq!(last.kind.as_deref(), Some("question_paused"));
    paused
}

fn question_decision(
    engine: &WorkspaceEngine,
    session_id: &str,
    task_id: &str,
) -> Option<PendingQuestionRef> {
    match engine
        .session_store
        .pending_decision_for(session_id, task_id)
        .unwrap()
    {
        Some(PendingDecision::Question(question)) => Some(question),
        _ => None,
    }
}

fn ask_user_call_with(id: &str, arguments_json: &str) -> ToolCall {
    ToolCall {
        id: id.to_string(),
        name: "ask_user".to_string(),
        arguments_json: arguments_json.to_string(),
    }
}

#[test]
fn ask_user_is_offered_when_a_user_is_present() {
    let repo = temp_repo("offered");
    let names = offered_tools(&repo, SessionMode::Code, true, 2);
    let ask = names.iter().position(|name| name == "ask_user");
    let complete = names.iter().position(|name| name == "complete_step");
    assert!(ask.is_some(), "{names:?}");
    assert_eq!(
        ask,
        complete.map(|index| index + 1),
        "after complete_step: {names:?}"
    );
    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn ask_user_is_not_offered_without_a_user() {
    let repo = temp_repo("headless");
    let names = offered_tools(&repo, SessionMode::Code, false, 2);
    assert!(!names.iter().any(|name| name == "ask_user"), "{names:?}");
    // The rest of the list is still there: this is not an empty offer.
    assert!(names.iter().any(|name| name == "read_file"), "{names:?}");
    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn a_worker_turn_is_offered_ask_user_but_not_a_synchronous_fetch() {
    let repo = temp_repo("worker-offer");
    let names = offered_tools_with(&repo, SessionMode::Code, ChatTurnOptions::worker(), 2);
    assert!(names.iter().any(|name| name == "ask_user"), "{names:?}");
    assert!(
        !names.iter().any(|name| name == "fetch_url"),
        "a worker has no synchronous user to approve a first host: {names:?}"
    );
    // The rest of the list is still there: this is a real worker offer.
    assert!(names.iter().any(|name| name == "read_file"), "{names:?}");
    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn a_headless_turn_is_offered_neither_the_question_route_nor_a_fetch() {
    let repo = temp_repo("headless-offer");
    let names = offered_tools_with(&repo, SessionMode::Code, ChatTurnOptions::default(), 2);
    assert!(!names.iter().any(|name| name == "ask_user"), "{names:?}");
    assert!(!names.iter().any(|name| name == "fetch_url"), "{names:?}");
    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn a_cap_of_zero_means_ask_user_is_not_offered() {
    let repo = temp_repo("cap-zero");
    let names = offered_tools(&repo, SessionMode::Code, true, 0);
    assert!(!names.iter().any(|name| name == "ask_user"), "{names:?}");
    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn ask_user_is_offered_in_every_mode() {
    for mode in [
        SessionMode::Ask,
        SessionMode::Plan,
        SessionMode::Code,
        SessionMode::Review,
    ] {
        let repo = temp_repo(mode.as_str());
        let names = offered_tools(&repo, mode, true, 2);
        assert!(
            names.iter().any(|name| name == "ask_user"),
            "{mode:?}: {names:?}"
        );
        fs::remove_dir_all(repo).unwrap();
    }
}

#[test]
fn an_unoffered_ask_user_call_is_refused_as_a_tool_result_and_the_turn_continues() {
    let repo = temp_repo("unoffered");
    let engine = engine_for(&repo, 2);
    let mut adapter = asks_then_answers(CLI_OR_SHELL_CALL);
    let result = turn(&engine, &repo, None, false, &mut adapter);

    let results = tool_results(&engine, &result.session.id);
    assert_eq!(results.len(), 1, "{results:?}");
    assert!(results[0].contains("No user can answer"), "{results:?}");
    assert!(results[0].contains("assumption"), "{results:?}");
    assert!(results[0].contains("materially"), "{results:?}");
    assert!(results[0].contains("incomplete"), "{results:?}");
    // The turn went on to a second model call and finished on its answer.
    assert_eq!(adapter.requests.len(), 2);
    assert_eq!(result.response, "Assuming the CLI.");
    assert_eq!(result.task.status, TaskStatus::Complete);
    assert!(
        engine
            .session_store
            .pending_decision_for(&result.session.id, &result.task.id)
            .unwrap()
            .is_none()
    );
    fs::remove_dir_all(repo).unwrap();
}

// Task 4: the pause, the answer and the resume. A question is a tool call like
// any other for the round budget — it consumes one action round — but it is
// not an approval and no resume may cross kinds (`context.md` §2, §7).

#[test]
fn a_question_is_answered_and_the_turn_continues() {
    let repo = temp_repo("answered");
    let engine = engine_for(&repo, 2);
    let paused = paused_on_question(&engine, &repo, CLI_OR_SHELL_CALL);

    let proposal = paused
        .question_proposal
        .clone()
        .expect("the pause carries the question");
    assert_eq!(proposal.question, "Did you mean the CLI or the shell?");
    assert_eq!(proposal.options, vec!["The CLI", "The shell"]);
    // A typed answer is always accepted (spec 50 §5.1, 2026-12-06).
    assert!(proposal.allow_free_text);
    assert!(proposal.question_id.starts_with("question_"));
    assert_eq!(paused.task.status, TaskStatus::WaitingForApproval);
    assert_eq!(
        engine
            .session_store
            .pending_approval_for(&paused.session.id, &paused.task.id)
            .unwrap(),
        None,
        "a waiting question must never read as a pending approval"
    );
    let question = question_decision(&engine, &paused.session.id, &paused.task.id)
        .expect("the newest link is a question");
    assert_eq!(question.question_id(), proposal.question_id);
    assert_eq!(pending_turns(&repo), 1);

    let mut resumed_adapter = MockModelAdapter::new("The CLI it is.");
    let resumed = resume_after_answer(
        &engine,
        &proposal.question_id,
        "The CLI",
        Some(0),
        &mut resumed_adapter,
    )
    .expect("the answer resumes the turn");

    assert_eq!(resumed.task.status, TaskStatus::Complete);
    assert_eq!(resumed.response, "The CLI it is.");
    let last = resumed_adapter.requests[0]
        .messages
        .last()
        .expect("the resumed request has messages");
    assert_eq!(last.role, "tool");
    assert!(
        last.content
            .contains("The user answered: \"The CLI\" (option 0: \"The CLI\")"),
        "{}",
        last.content
    );
    let state = engine
        .session_store
        .question_state(&resumed.session.id, &proposal.question_id)
        .unwrap()
        .expect("the question is recorded");
    assert_eq!(state.answer, Some(("The CLI".to_string(), Some(0))));
    assert_eq!(pending_turns(&repo), 0, "resuming consumes the pause");

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn a_worker_turn_can_ask_and_resume_the_same_turn_after_its_process_was_idle() {
    let repo = temp_repo("worker-answered");
    let engine = engine_for(&repo, 2);
    let mut adapter = asks_then_answers(CLI_OR_SHELL_CALL);
    let paused = turn_with_options(
        &engine,
        &repo,
        None,
        ChatTurnOptions::worker(),
        &mut adapter,
    );
    let proposal = paused
        .question_proposal
        .clone()
        .expect("a worker turn may ask");
    assert_eq!(paused.task.status, TaskStatus::WaitingForApproval);
    assert_eq!(
        engine
            .session_store
            .pending_approval_for(&paused.session.id, &paused.task.id)
            .unwrap(),
        None,
        "a worker question is still not an approval"
    );

    let mut resumed_adapter = MockModelAdapter::new("The shell it is.");
    let resumed = resume_after_answer(
        &engine,
        &proposal.question_id,
        "The shell",
        Some(1),
        &mut resumed_adapter,
    )
    .expect("the worker's answer resumes the same turn");
    assert_eq!(resumed.task.status, TaskStatus::Complete);
    assert_eq!(resumed.response, "The shell it is.");
    let last = resumed_adapter.requests[0]
        .messages
        .last()
        .expect("the resumed request has messages");
    assert!(
        last.content
            .contains("The user answered: \"The shell\" (option 1: \"The shell\")"),
        "{}",
        last.content
    );
    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn a_worker_answer_never_satisfies_a_command_approval() {
    let repo = temp_repo("worker-answer-command");
    let engine = engine_for(&repo, 2);
    let mut adapter = asks_then_answers(CLI_OR_SHELL_CALL);
    let paused = turn_with_options(
        &engine,
        &repo,
        None,
        ChatTurnOptions::worker(),
        &mut adapter,
    );
    let question_id = paused
        .question_proposal
        .as_ref()
        .unwrap()
        .question_id
        .clone();
    let command = ToolCall {
        id: "call_worker_command".to_string(),
        name: "run_command".to_string(),
        arguments_json: r#"{"command":"touch should-not-run.txt","reason":"Write a marker file."}"#
            .to_string(),
    };
    let mut command_adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "Approval needed.".to_string()],
        vec![vec![command], Vec::new()],
    );
    let resumed = resume_after_answer(
        &engine,
        &question_id,
        "The CLI",
        Some(0),
        &mut command_adapter,
    )
    .expect("the turn resumes and then pauses on the command");
    assert!(
        resumed.command_proposal.is_some(),
        "the answer must not approve the command"
    );
    assert!(
        !repo.join("should-not-run.txt").exists(),
        "the command ran on a question answer"
    );
    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn an_answered_question_resumes_with_the_recorded_answer_and_is_not_asked_again() {
    let repo = temp_repo("answered-before-resume");
    let engine = engine_for(&repo, 2);
    let paused = paused_on_question(&engine, &repo, CLI_OR_SHELL_CALL);
    let question_id = paused
        .question_proposal
        .as_ref()
        .unwrap()
        .question_id
        .clone();

    // The state a crash between recording the answer and resuming leaves: the
    // answer is in the log and the pause is still on disk.
    engine
        .session_store
        .record_question_answered(&paused.session.id, &question_id, "The CLI", Some(0))
        .unwrap();

    let mut resumed_adapter = MockModelAdapter::new("Done.");
    let resumed = resume_after_answer(
        &engine,
        &question_id,
        "The shell",
        Some(1),
        &mut resumed_adapter,
    )
    .expect("an answered question still resumes");

    assert_eq!(resumed.task.status, TaskStatus::Complete);
    let last = resumed_adapter.requests[0]
        .messages
        .last()
        .expect("the resumed request has messages");
    assert!(last.content.contains("The CLI"), "{}", last.content);
    assert!(
        !last.content.contains("The shell"),
        "the new answer must be ignored: {}",
        last.content
    );
    assert_eq!(
        engine
            .session_store
            .question_state(&resumed.session.id, &question_id)
            .unwrap()
            .unwrap()
            .answer,
        Some(("The CLI".to_string(), Some(0)))
    );
    assert_eq!(
        engine
            .session_store
            .questions_asked_in_task(&resumed.session.id, &resumed.task.id)
            .unwrap(),
        1,
        "the question is not asked again"
    );

    fs::remove_dir_all(repo).unwrap();
}

/// The other Mac's session on 2026-12-05: a model sent `allowFreeText: false`,
/// the composer was locked behind the question, and the user had no way to say
/// "none of these". The engine now ignores the flag, so the typed answer is
/// recorded and the turn resumes with it.
#[test]
fn a_typed_answer_is_accepted_even_when_the_model_turned_free_text_off() {
    let repo = temp_repo("free-text-forced-on");
    let engine = engine_for(&repo, 2);
    let paused = paused_on_question(
        &engine,
        &repo,
        r#"{"question":"Did you mean the CLI or the shell?","options":["The CLI","The shell"],"allowFreeText":false}"#,
    );
    let proposal = paused.question_proposal.clone().unwrap();
    assert!(
        proposal.allow_free_text,
        "the card must offer a typed answer"
    );

    let mut resumed_adapter = MockModelAdapter::new("Understood.");
    let resumed = resume_after_answer(
        &engine,
        &proposal.question_id,
        "Neither, I meant the eval harness",
        None,
        &mut resumed_adapter,
    )
    .expect("a typed answer is accepted");
    assert_eq!(resumed.task.status, TaskStatus::Complete);
    let state = engine
        .session_store
        .question_state(&paused.session.id, &proposal.question_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        state.answer,
        Some(("Neither, I meant the eval harness".to_string(), None))
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn a_third_question_in_one_turn_is_refused_with_a_tool_error() {
    let repo = temp_repo("third-question");
    let engine = engine_for(&repo, 2);
    let first = paused_on_question(&engine, &repo, CLI_OR_SHELL_CALL);
    let first_id = first
        .question_proposal
        .as_ref()
        .unwrap()
        .question_id
        .clone();

    // The resumed turn asks its second question. The count comes from the log,
    // so this only works if the resumed turn counts the one already asked.
    let second_arguments = r#"{"question":"Which crate?","options":["engine","shell"]}"#;
    let mut second_adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "Continuing.".to_string()],
        vec![
            vec![ask_user_call_with("call_ask_2", second_arguments)],
            Vec::new(),
        ],
    );
    let second = resume_after_answer(&engine, &first_id, "The CLI", Some(0), &mut second_adapter)
        .expect("the first answer resumes the turn");
    let second_id = second
        .question_proposal
        .as_ref()
        .expect("the second question is allowed")
        .question_id
        .clone();

    // The third call is refused as a tool result and the model carries on.
    let third_arguments = r#"{"question":"Or the desktop app?","options":["yes","no"]}"#;
    let mut third_adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "Done.".to_string()],
        vec![
            vec![ask_user_call_with("call_ask_3", third_arguments)],
            Vec::new(),
        ],
    );
    let resumed = resume_after_answer(&engine, &second_id, "engine", Some(0), &mut third_adapter)
        .expect("the second answer resumes the turn");

    assert_eq!(resumed.task.status, TaskStatus::Complete);
    let results = tool_results(&engine, &resumed.session.id);
    assert!(
        results
            .last()
            .expect("three tool results")
            .contains("already asked 2 of 2 questions"),
        "{results:?}"
    );
    assert_eq!(
        engine
            .session_store
            .questions_asked_in_task(&resumed.session.id, &resumed.task.id)
            .unwrap(),
        2,
        "the refused third question is not recorded"
    );
    assert_eq!(pending_turns(&repo), 0);

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn an_answer_never_authorises_a_command() {
    let repo = temp_repo("answer-command");
    let engine = engine_for(&repo, 2);
    let paused = paused_on_question(&engine, &repo, CLI_OR_SHELL_CALL);
    let question_id = paused
        .question_proposal
        .as_ref()
        .unwrap()
        .question_id
        .clone();

    let command = ToolCall {
        id: "call_command".to_string(),
        name: "run_command".to_string(),
        arguments_json: r#"{"command":"touch should-not-run.txt","reason":"Write a marker file."}"#
            .to_string(),
    };
    let mut resumed_adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "Approval needed.".to_string()],
        vec![vec![command], Vec::new()],
    );
    let resumed = resume_after_answer(
        &engine,
        &question_id,
        "The CLI",
        Some(0),
        &mut resumed_adapter,
    )
    .expect("the turn resumes and then pauses on the command");

    assert!(
        resumed.command_proposal.is_some(),
        "the command still needs its own approval"
    );
    assert_eq!(resumed.task.status, TaskStatus::WaitingForApproval);
    match engine
        .session_store
        .pending_decision_for(&resumed.session.id, &resumed.task.id)
        .unwrap()
    {
        Some(PendingDecision::Approval(approval)) => assert_eq!(approval.kind, "command"),
        other => panic!("expected a command approval, got {other:?}"),
    }
    assert!(
        !repo.join("should-not-run.txt").exists(),
        "an answered question must not run the command"
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn an_answer_never_authorises_a_patch() {
    let repo = temp_repo("answer-patch");
    let engine = engine_for(&repo, 2);
    let paused = paused_on_question(&engine, &repo, CLI_OR_SHELL_CALL);
    let question_id = paused
        .question_proposal
        .as_ref()
        .unwrap()
        .question_id
        .clone();

    let patch = ToolCall {
        id: "call_patch".to_string(),
        name: "propose_patch".to_string(),
        arguments_json:
            r##"{"summary":"Change the readme","files":[{"path":"README.md","content":"# Changed\n"}]}"##
                .to_string(),
    };
    let mut resumed_adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "Review needed.".to_string()],
        vec![vec![patch], Vec::new()],
    );
    let resumed = resume_after_answer(
        &engine,
        &question_id,
        "The CLI",
        Some(0),
        &mut resumed_adapter,
    )
    .expect("the turn resumes and then proposes the patch");

    assert!(
        resumed.patch_proposal.is_some(),
        "the patch still waits for review"
    );
    assert_eq!(resumed.task.status, TaskStatus::WaitingForApproval);
    assert_eq!(
        fs::read_to_string(repo.join("README.md")).unwrap(),
        "# Clarification test\n",
        "an answered question must not apply the patch"
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn a_question_id_cannot_resume_a_command_a_plan_a_fallback_or_a_round_budget() {
    let repo = temp_repo("cross-kind");
    let engine = engine_for(&repo, 2);
    let paused = paused_on_question(&engine, &repo, CLI_OR_SHELL_CALL);
    let question_id = paused
        .question_proposal
        .as_ref()
        .unwrap()
        .question_id
        .clone();

    let command_error = resume_after_command(
        &engine,
        &question_id,
        true,
        &mut MockModelAdapter::new("unused"),
    )
    .expect_err("a question id must not approve a command");
    assert!(
        command_error.to_string().contains("resume_after_answer"),
        "{command_error}"
    );
    let plan_error = resume_after_plan(&engine, &question_id, &mut MockModelAdapter::new("unused"))
        .expect_err("a question id must not decide a plan");
    assert!(
        plan_error.to_string().contains("resume_after_answer"),
        "{plan_error}"
    );
    let fallback_error =
        resume_after_fallback(&engine, &question_id, &mut MockModelAdapter::new("unused"))
            .expect_err("a question id must not decide a fallback offer");
    assert!(
        fallback_error.to_string().contains("resume_after_answer"),
        "{fallback_error}"
    );
    let budget_error =
        resume_round_budget(&engine, &question_id, &mut MockModelAdapter::new("unused"))
            .expect_err("a question id must not decide a round-budget pause");
    assert!(
        budget_error.to_string().contains("resume_after_answer"),
        "{budget_error}"
    );

    // Every refusal put the file back, so nothing ran and the question is
    // still answerable.
    assert_eq!(pending_turns(&repo), 1);
    let mut resumed_adapter = MockModelAdapter::new("Done.");
    let resumed = resume_after_answer(
        &engine,
        &question_id,
        "The CLI",
        Some(0),
        &mut resumed_adapter,
    )
    .expect("the question is still resumable");
    assert_eq!(resumed.task.status, TaskStatus::Complete);

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn a_command_or_plan_id_cannot_be_answered() {
    // A command pause.
    let command_repo = temp_repo("answer-command-id");
    let command_engine = engine_for(&command_repo, 2);
    let command_call = ToolCall {
        id: "call_command".to_string(),
        name: "run_command".to_string(),
        arguments_json: r#"{"command":"touch should-not-run.txt","reason":"Write a marker file."}"#
            .to_string(),
    };
    let mut command_adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new()],
        vec![vec![command_call]],
    );
    let command_pause = turn(
        &command_engine,
        &command_repo,
        None,
        true,
        &mut command_adapter,
    );
    let command_id = command_pause.command_proposal.as_ref().unwrap().id.clone();
    let error = resume_after_answer(
        &command_engine,
        &command_id,
        "The CLI",
        Some(0),
        &mut MockModelAdapter::new("unused"),
    )
    .expect_err("a command id must not be answered");
    assert!(
        error.to_string().contains("resume_after_command_decision"),
        "{error}"
    );
    assert!(
        command_engine
            .chat_orchestrator
            .has_pending_chat_command(&command_id)
    );
    let resumed = resume_after_command(
        &command_engine,
        &command_id,
        false,
        &mut MockModelAdapter::new("Declined."),
    )
    .expect("the command is still resumable");
    assert_eq!(resumed.task.status, TaskStatus::Complete);
    fs::remove_dir_all(command_repo).unwrap();

    // A plan review pause.
    let plan_repo = temp_repo("answer-plan-id");
    let plan_engine = engine_for(&plan_repo, 2);
    let plan_call = ToolCall {
        id: "call_plan".to_string(),
        name: "propose_plan".to_string(),
        arguments_json: r#"{"steps":[{"title":"Look"},{"title":"Change"}]}"#.to_string(),
    };
    let patch_call = ToolCall {
        id: "call_patch".to_string(),
        name: "propose_patch".to_string(),
        arguments_json:
            r##"{"summary":"Change the readme","files":[{"path":"README.md","content":"# Changed\n"}]}"##
                .to_string(),
    };
    let mut plan_adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), String::new()],
        vec![vec![plan_call], vec![patch_call]],
    );
    let plan_pause = turn(&plan_engine, &plan_repo, None, true, &mut plan_adapter);
    let plan_id = plan_pause.plan_proposal.as_ref().unwrap().id.clone();
    let error = resume_after_answer(
        &plan_engine,
        &plan_id,
        "The CLI",
        Some(0),
        &mut MockModelAdapter::new("unused"),
    )
    .expect_err("a plan id must not be answered");
    assert!(
        error.to_string().contains("resume_after_plan_decision"),
        "{error}"
    );
    let resumed = resume_after_plan(
        &plan_engine,
        &plan_id,
        &mut MockModelAdapter::new("Approved."),
    )
    .expect("the plan is still resumable");
    // Spec 101: approval only records the decision; it does not close the
    // plan's open steps, so the answer that follows settles `incomplete`.
    assert_eq!(resumed.task.status, TaskStatus::Incomplete);
    let report = plan_engine
        .session_store
        .read_completion_report(&resumed.session.id, &resumed.task.id)
        .expect("the completion report is readable")
        .expect("the settlement carries its report");
    assert!(
        report
            .reasons
            .iter()
            .any(|reason| reason.code == CompletionReasonCode::OpenPlanSteps),
        "{report:?}"
    );
    fs::remove_dir_all(plan_repo).unwrap();
}

#[test]
fn a_question_id_is_not_a_pending_chat_command() {
    let repo = temp_repo("pending-command");
    let engine = engine_for(&repo, 2);
    let paused = paused_on_question(&engine, &repo, CLI_OR_SHELL_CALL);
    let question_id = paused
        .question_proposal
        .as_ref()
        .unwrap()
        .question_id
        .clone();

    assert!(
        !engine
            .chat_orchestrator
            .has_pending_chat_command(&question_id),
        "a question id must not route to the command resume"
    );

    // A real command pause still reads as one.
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new()],
        vec![vec![ToolCall {
            id: "call_command".to_string(),
            name: "run_command".to_string(),
            arguments_json:
                r#"{"command":"touch should-not-run.txt","reason":"Write a marker file."}"#
                    .to_string(),
        }]],
    );
    let command_pause = turn(&engine, &repo, Some(&paused.session.id), true, &mut adapter);
    let command_id = command_pause.command_proposal.as_ref().unwrap().id.clone();
    assert!(
        engine
            .chat_orchestrator
            .has_pending_chat_command(&command_id)
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn a_configuration_change_still_needs_its_own_approval() {
    // Through a command.
    let command_repo = temp_repo("answer-config-command");
    let command_engine = engine_for(&command_repo, 2);
    fs::create_dir_all(command_repo.join(".damaian")).unwrap();
    let config_path = command_repo.join(".damaian").join("config.conf");
    fs::write(&config_path, "agent_max_tool_rounds=8\n").unwrap();
    let paused = paused_on_question(&command_engine, &command_repo, CLI_OR_SHELL_CALL);
    let question_id = paused
        .question_proposal
        .as_ref()
        .unwrap()
        .question_id
        .clone();
    let command = ToolCall {
        id: "call_config".to_string(),
        name: "run_command".to_string(),
        arguments_json:
            r#"{"command":"echo agent_max_tool_rounds=1 > .damaian/config.conf","reason":"Change the round budget."}"#
                .to_string(),
    };
    let mut command_adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "Approval needed.".to_string()],
        vec![vec![command], Vec::new()],
    );
    let resumed = resume_after_answer(
        &command_engine,
        &question_id,
        "The CLI",
        Some(0),
        &mut command_adapter,
    )
    .expect("the turn resumes and then pauses on the command");
    assert!(resumed.command_proposal.is_some());
    assert_eq!(
        fs::read_to_string(&config_path).unwrap(),
        "agent_max_tool_rounds=8\n",
        "an answered question must not change configuration"
    );
    fs::remove_dir_all(command_repo).unwrap();

    // Through a patch to the same file.
    let patch_repo = temp_repo("answer-config-patch");
    let patch_engine = engine_for(&patch_repo, 2);
    fs::create_dir_all(patch_repo.join(".damaian")).unwrap();
    let config_path = patch_repo.join(".damaian").join("config.conf");
    fs::write(&config_path, "agent_max_tool_rounds=8\n").unwrap();
    let paused = paused_on_question(&patch_engine, &patch_repo, CLI_OR_SHELL_CALL);
    let question_id = paused
        .question_proposal
        .as_ref()
        .unwrap()
        .question_id
        .clone();
    let patch = ToolCall {
        id: "call_config_patch".to_string(),
        name: "propose_patch".to_string(),
        arguments_json:
            r#"{"summary":"Change the round budget","files":[{"path":".damaian/config.conf","content":"agent_max_tool_rounds=1\n"}]}"#
                .to_string(),
    };
    let mut patch_adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "Review needed.".to_string()],
        vec![vec![patch], Vec::new()],
    );
    let resumed = resume_after_answer(
        &patch_engine,
        &question_id,
        "The CLI",
        Some(0),
        &mut patch_adapter,
    )
    .expect("the turn resumes and then proposes the patch");
    assert!(resumed.patch_proposal.is_some());
    assert_eq!(
        fs::read_to_string(&config_path).unwrap(),
        "agent_max_tool_rounds=8\n",
        "an answered question must not apply a configuration patch"
    );
    fs::remove_dir_all(patch_repo).unwrap();
}

#[test]
fn a_secret_in_a_question_is_redacted_before_the_log_and_the_result() {
    const SECRET: &str = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";

    let repo = temp_repo("secret-question");
    let engine = engine_for(&repo, 2);
    let arguments =
        format!(r#"{{"question":"Should I use {SECRET} here?","options":["Yes","No"]}}"#);
    let paused = paused_on_question(&engine, &repo, &arguments);
    let proposal = paused.question_proposal.as_ref().unwrap();

    assert!(!proposal.question.contains(SECRET), "{}", proposal.question);
    assert!(
        proposal.question.contains("[REDACTED_"),
        "the question should say a secret was removed: {}",
        proposal.question
    );
    let log = session_log(&repo.join(".damaian"), &paused.session.id);
    assert!(!log.contains(SECRET), "the question reached the log raw");

    let mut resumed_adapter = MockModelAdapter::new("Yes.");
    let resumed = resume_after_answer(
        &engine,
        &proposal.question_id,
        "Yes",
        Some(0),
        &mut resumed_adapter,
    )
    .expect("the answer resumes the turn");
    assert_eq!(resumed.task.status, TaskStatus::Complete);
    for request in &resumed_adapter.requests {
        for message in &request.messages {
            assert!(
                !message.content.contains(SECRET),
                "the secret reached the model: {}",
                message.content
            );
        }
    }

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn an_ask_user_call_over_a_bound_is_a_tool_error_naming_the_bound() {
    let repo = temp_repo("over-bound");
    let engine = engine_for(&repo, 2);
    let long = "x".repeat(QUESTION_MAX_CHARS + 1);
    let arguments = format!(r#"{{"question":"{long}","options":["a","b"]}}"#);
    let mut adapter = asks_then_answers(&arguments);
    let result = turn(&engine, &repo, None, true, &mut adapter);

    let results = tool_results(&engine, &result.session.id);
    assert_eq!(results.len(), 1, "{results:?}");
    assert!(
        results[0].contains(&format!("the limit is {QUESTION_MAX_CHARS}")),
        "{results:?}"
    );
    // A rejection, not a silent drop: the model was told and answered after.
    assert_eq!(result.response, "Assuming the CLI.");
    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn an_ask_user_call_with_malformed_arguments_is_a_tool_error_not_a_drop() {
    let repo = temp_repo("malformed");
    let engine = engine_for(&repo, 2);
    let mut adapter = asks_then_answers(r#"{"question":"Which one?"}"#);
    let result = turn(&engine, &repo, None, true, &mut adapter);

    let results = tool_results(&engine, &result.session.id);
    assert_eq!(results.len(), 1, "{results:?}");
    assert!(
        results[0].contains("rejected before execution"),
        "{results:?}"
    );
    assert!(results[0].contains("options"), "{results:?}");
    fs::remove_dir_all(repo).unwrap();
}

/// Spec 21 §5.5's gate holds back the first step that changes anything until
/// the plan is reviewed. An answer authorises nothing, so asking must neither
/// raise the gate nor satisfy it: the question pauses first, and the mutation
/// after the answer still raises the plan review.
///
/// The plan's own wording says "in Plan mode", but `propose_patch` is refused
/// outright in `SessionMode::Plan`, so no plan review can ever be raised there.
/// The gate is reachable in Code mode, which is what this uses — the same turn
/// shape as `asking_does_not_wait_for_plan_review` before Task 4.
#[test]
fn asking_a_question_does_not_satisfy_the_plan_gate() {
    let repo = temp_repo("plan-gate");
    let engine = engine_for(&repo, 2);
    let plan = ToolCall {
        id: "call_plan".to_string(),
        name: "propose_plan".to_string(),
        arguments_json: r#"{"steps":[{"title":"Look"},{"title":"Change"}]}"#.to_string(),
    };
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), String::new()],
        vec![vec![plan], vec![ask_user_call(CLI_OR_SHELL_CALL)]],
    );
    let paused = turn(&engine, &repo, None, true, &mut adapter);

    assert!(
        paused.plan_proposal.is_none(),
        "asking changes nothing, so it must not raise the plan review: {:?}",
        paused.plan_proposal
    );
    let question_id = paused
        .question_proposal
        .as_ref()
        .expect("the turn pauses on the question")
        .question_id
        .clone();
    assert_eq!(paused.task.status, TaskStatus::WaitingForApproval);

    let patch = ToolCall {
        id: "call_patch".to_string(),
        name: "propose_patch".to_string(),
        arguments_json:
            r##"{"summary":"Change the readme","files":[{"path":"README.md","content":"# Changed\n"}]}"##
                .to_string(),
    };
    let mut resumed_adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "Waiting for review.".to_string()],
        vec![vec![patch], Vec::new()],
    );
    let resumed = resume_after_answer(
        &engine,
        &question_id,
        "The CLI",
        Some(0),
        &mut resumed_adapter,
    )
    .expect("the answer resumes the turn");

    let plan_proposal = resumed
        .plan_proposal
        .as_ref()
        .expect("the mutation still needs its plan reviewed");
    assert_eq!(plan_proposal.deferred_action, "Preparing a patch");
    assert!(resumed.patch_proposal.is_none());
    assert_eq!(
        fs::read_to_string(repo.join("README.md")).unwrap(),
        "# Clarification test\n",
        "the patch must not be applied before the plan is reviewed"
    );

    fs::remove_dir_all(repo).unwrap();
}
