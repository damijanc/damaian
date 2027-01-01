//! Engine-owned task outcomes, actions and explicit continuation, per
//! `docs/specs/101_closed_task_completion.md` Task 3.
//!
//! The continuation is authorized here, not by a shell or a browser: these
//! tests drive the engine directly and prove the target is re-read under the
//! session log's lock, the plan and reasons travel, and a stale or
//! wrong-repository target creates nothing.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use workspace_engine::plan::StepStatus;
use workspace_engine::{
    CancelToken, ChatTurnOptions, ChatTurnResult, ClientError, CompletionGateReport,
    CompletionGateService, CompletionReason, CompletionReasonCode, Config, MockModelAdapter,
    ModelAdapter, ModelProviderConfig, PLANNED_CHECK_VERSION, PatchFileDecision,
    PendingApprovalRef, PendingDecisionKind, PlanStep, PlannedCheck, TaskActionInput, TaskCommand,
    TaskControl, TaskControlService, TaskPlan, TaskStatus, ToolCall, TurnPendingDecision,
    TurnProgress, TurnSink, WorkerBoardGroup, WorkerProcessState, WorkerRecord, WorkerTaskFacts,
    WorkspaceEngine, hash::repository_id_for_root,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_repo(name: &str) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock should work")
        .as_nanos();
    let repo = std::env::temp_dir().join(format!(
        "damaian-task-control-{name}-{now}-{}",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(repo.join("src")).expect("repository should be created");
    fs::write(repo.join("src/a.rs"), "fn main() {}\n").expect("a file to read");
    repo
}

fn engine_for(repo: &Path) -> WorkspaceEngine {
    WorkspaceEngine::new(Config {
        data_dir: repo.join(".damaian"),
        enable_index_watcher: false,
        require_approval_for_file_edits: true,
        ..Config::default()
    })
}

fn step(id: &str, status: StepStatus) -> PlanStep {
    PlanStep {
        id: id.to_string(),
        title: format!("step {id}"),
        detail: None,
        status,
        depends_on: Vec::new(),
        started_at_ms: None,
        completed_at_ms: None,
        evidence: Vec::new(),
        check: None,
        build: None,
    }
}

fn checked_step(id: &str, command: &str, status: StepStatus) -> PlanStep {
    let mut step = step(id, status);
    step.check = Some(PlannedCheck {
        version: PLANNED_CHECK_VERSION,
        command: command.to_string(),
        working_directory: String::new(),
        purpose: "validates the final tree".to_string(),
        required: true,
    });
    step
}

fn report(task_id: &str) -> CompletionGateReport {
    CompletionGateReport {
        task_id: task_id.to_string(),
        eligible: false,
        reasons: vec![CompletionReason {
            code: CompletionReasonCode::OpenPlanSteps,
            explanation: "1 planned step is still open: \"Finish the parser\".".to_string(),
        }],
        waivers: Vec::new(),
        accepted_failures: Vec::new(),
    }
}

fn call(name: &str, arguments_json: &str) -> ToolCall {
    ToolCall {
        id: format!("call_{name}"),
        name: name.to_string(),
        arguments_json: arguments_json.to_string(),
    }
}

/// A repository, a session, and one incomplete task carrying an open plan and
/// its gate report.
fn seed_incomplete(engine: &WorkspaceEngine, repo: &Path, name: &str) -> (String, String) {
    let store = &engine.session_store;
    let session = store
        .create_session(&repository_id_for_root(repo), name)
        .unwrap();
    let task = store
        .create_task(&session.id, "Write the parser", "mock", "mock")
        .unwrap();
    let mut plan = TaskPlan::new(&task.id, 0);
    plan.steps = vec![
        step("read", StepStatus::Completed),
        step("write", StepStatus::InProgress),
    ];
    store.create_plan(&task, &plan).unwrap();
    store
        .update_task_status_with_completion(&task, TaskStatus::Incomplete, &report(&task.id))
        .unwrap();
    (session.id, task.id)
}

fn sink<'a>(
    cancel: &'a CancelToken,
    on_token: &'a mut dyn FnMut(&str),
    on_progress: &'a mut dyn FnMut(TurnProgress),
) -> TurnSink<'a> {
    TurnSink {
        on_token,
        on_progress,
        cancel,
        steering: None,
    }
}

fn continue_task(
    engine: &WorkspaceEngine,
    repo: &Path,
    session_id: &str,
    task_id: &str,
    note: Option<&str>,
    adapter: &mut dyn ModelAdapter,
) -> workspace_engine::Result<ChatTurnResult> {
    let cancel = CancelToken::new();
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
    let mut sink = sink(&cancel, &mut on_token, &mut on_progress);
    engine
        .chat_orchestrator
        .continue_incomplete_task(repo, session_id, task_id, note, adapter, &mut sink)
}

fn audit_events(repo: &Path) -> Vec<serde_json::Value> {
    fs::read_to_string(repo.join(".damaian/audit/events.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .collect()
}

fn log_events(repo: &Path, session_id: &str) -> Vec<serde_json::Value> {
    fs::read_to_string(
        repo.join(".damaian/sessions")
            .join(format!("{session_id}.jsonl")),
    )
    .unwrap_or_default()
    .lines()
    .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
    .collect()
}

fn ask(
    engine: &WorkspaceEngine,
    repo: &Path,
    prompt: &str,
    adapter: &mut dyn ModelAdapter,
) -> ChatTurnResult {
    let cancel = CancelToken::new();
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
    let mut sink = sink(&cancel, &mut on_token, &mut on_progress);
    engine
        .chat_orchestrator
        .ask_with_session(repo, prompt, &[], None, adapter, &mut sink)
        .expect("the turn should run")
}

/// Drives a turn through tool-call rounds, ending with a plain answer so the
/// loop terminates rather than running to the round limit.
fn scripted(rounds: Vec<Vec<ToolCall>>) -> MockModelAdapter {
    let mut responses: Vec<String> = rounds.iter().map(|_| String::new()).collect();
    let mut calls = rounds;
    responses.push("Done.".to_string());
    calls.push(Vec::new());
    MockModelAdapter::new_sequence_with_tool_calls(responses, calls)
}

fn plan_call(titles: &[&str]) -> ToolCall {
    let steps = titles
        .iter()
        .map(|title| format!(r#"{{"title":"{title}"}}"#))
        .collect::<Vec<_>>()
        .join(",");
    call("propose_plan", &format!(r#"{{"steps":[{steps}]}}"#))
}

fn check_call() -> ToolCall {
    call(
        "run_command",
        r#"{"command":"./check","reason":"Run the repository check"}"#,
    )
}

fn complete_step_call() -> ToolCall {
    call("complete_step", "{}")
}

fn complete_step_call_with_id(id: &str) -> ToolCall {
    ToolCall {
        id: id.to_string(),
        name: "complete_step".to_string(),
        arguments_json: "{}".to_string(),
    }
}

fn approve_plan(
    engine: &WorkspaceEngine,
    proposal_id: &str,
    adapter: &mut dyn ModelAdapter,
) -> ChatTurnResult {
    let cancel = CancelToken::new();
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
    let mut sink = sink(&cancel, &mut on_token, &mut on_progress);
    engine
        .chat_orchestrator
        .resume_after_plan_decision(proposal_id, true, None, "tester", adapter, &mut sink)
        .expect("the plan decision should resume the turn")
}

fn approve_command(
    engine: &WorkspaceEngine,
    proposal_id: &str,
    adapter: &mut dyn ModelAdapter,
) -> ChatTurnResult {
    let cancel = CancelToken::new();
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
    let mut sink = sink(&cancel, &mut on_token, &mut on_progress);
    engine
        .chat_orchestrator
        .resume_after_command_decision(proposal_id, true, "tester", adapter, &mut sink)
        .expect("the command decision should resume the turn")
}

/// A repository whose `./check` fails once and then passes, by touching
/// `.fixed` on the failing run. Both runs need the normal command decision.
fn write_recovering_check(repo: &Path) {
    fs::write(
        repo.join("check"),
        "#!/bin/sh\nif [ -f .fixed ]; then exit 0; fi\ntouch .fixed\nexit 1\n",
    )
    .expect("the check script should be written");
    fs::set_permissions(repo.join("check"), fs::Permissions::from_mode(0o755))
        .expect("the check script should be executable");
}

#[test]
fn continuing_an_incomplete_task_carries_its_plan_and_reasons_without_a_typed_word() {
    let repo = temp_repo("carry");
    let engine = engine_for(&repo);
    let (session_id, source_task_id) = seed_incomplete(&engine, &repo, "Closed task");
    let mut adapter = MockModelAdapter::new("I will finish the parser.");

    let result = continue_task(
        &engine,
        &repo,
        &session_id,
        &source_task_id,
        Some("Use the existing tokenizer."),
        &mut adapter,
    )
    .expect("the engine authorizes the continuation");

    assert_ne!(result.task.id, source_task_id);
    assert_eq!(result.task.status, TaskStatus::Incomplete);
    assert!(
        result
            .task
            .user_prompt
            .contains("1 planned step is still open"),
        "the engine prompt carries the durable reason: {}",
        result.task.user_prompt
    );
    assert!(
        result
            .task
            .user_prompt
            .contains("Use the existing tokenizer."),
        "the optional note is data in the engine prompt"
    );
    assert!(
        result.task.user_prompt.contains("not an approval"),
        "continuing grants nothing"
    );
    // The live result carries the same report-derived reasons a reload shows.
    assert!(
        result
            .task_control
            .reason_sentences()
            .iter()
            .any(|reason| reason.contains("1 planned step is still open")),
        "{:?}",
        result.task_control.reason_sentences()
    );
    let action = result
        .task_control
        .primary_action
        .as_ref()
        .expect("the new run that is still incomplete offers its next continuation");
    assert_eq!(action.command, workspace_engine::TaskCommand::ContinueTask);
    assert_eq!(action.task_id.as_deref(), Some(result.task.id.as_str()));
    assert_eq!(
        result.turn_presentation.indicator_state,
        workspace_engine::TurnIndicatorState::Incomplete,
        "the live turn's indicator is engine presentation"
    );
    assert!(result.turn_presentation.show_task_control);

    // The plan edge is the same durable one `resume_plan` writes, and it points
    // at the source task so protected paths and the gate can follow it.
    let events = log_events(&repo, &session_id);
    let resumed = events
        .iter()
        .find(|event| {
            event["eventType"] == "plan_resumed"
                && event["payload"]["taskId"] == result.task.id.as_str()
        })
        .expect("the carried plan has a durable edge");
    assert_eq!(resumed["payload"]["resumedFrom"], source_task_id);
    let plan = engine
        .session_store
        .read_task_plan(&session_id, &result.task.id)
        .unwrap()
        .expect("the new task carries the plan");
    assert_eq!(plan.steps[1].status, StepStatus::InProgress);
    assert_eq!(
        engine
            .session_store
            .read_completion_report(&session_id, &result.task.id)
            .unwrap()
            .expect("the new run settles through the gate again")
            .reason_codes(),
        vec![CompletionReasonCode::OpenPlanSteps]
    );

    // The source task is untouched and one continuation was recorded.
    let source = engine
        .session_store
        .task(&session_id, &source_task_id)
        .unwrap();
    assert_eq!(source.status, TaskStatus::Incomplete);
    assert_eq!(
        audit_events(&repo)
            .iter()
            .filter(|event| event["eventType"] == "task_continued")
            .count(),
        1
    );
}

#[test]
fn completing_the_carried_plan_on_the_next_run_settles_complete() {
    let repo = temp_repo("carry-complete");
    let engine = engine_for(&repo);
    let (session_id, source_task_id) = seed_incomplete(&engine, &repo, "Closed task");
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "The parser is finished.".to_string()],
        vec![vec![call("complete_step", "{}")], Vec::new()],
    );

    let result = continue_task(
        &engine,
        &repo,
        &session_id,
        &source_task_id,
        None,
        &mut adapter,
    )
    .expect("the engine authorizes the continuation");

    assert_eq!(result.task.status, TaskStatus::Complete);
    let report = engine
        .session_store
        .read_completion_report(&session_id, &result.task.id)
        .unwrap()
        .expect("the completed run carries its gate report");
    assert!(report.eligible, "{report:?}");
    let plan = engine
        .session_store
        .read_task_plan(&session_id, &result.task.id)
        .unwrap()
        .expect("the carried plan stays attached");
    assert!(
        plan.steps.iter().all(|step| step.status.is_terminal()),
        "the next run closed the remaining step instead of re-planning: {plan:?}"
    );
}

#[test]
fn a_stale_continuation_cannot_continue_a_later_incomplete_task() {
    let repo = temp_repo("stale-later");
    let engine = engine_for(&repo);
    let (session_id, older_task_id) = seed_incomplete(&engine, &repo, "Closed task");
    let newer = engine
        .session_store
        .create_task(&session_id, "Write the next parser", "mock", "mock")
        .unwrap();
    engine
        .session_store
        .update_task_status_with_completion(&newer, TaskStatus::Incomplete, &report(&newer.id))
        .unwrap();
    let before = engine.session_store.read_tasks(&session_id).unwrap().len();
    let mut adapter = MockModelAdapter::new("Unused.");

    let refused = continue_task(
        &engine,
        &repo,
        &session_id,
        &older_task_id,
        None,
        &mut adapter,
    )
    .unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("no longer the newest incomplete task"),
        "{refused}"
    );
    assert_eq!(
        engine.session_store.read_tasks(&session_id).unwrap().len(),
        before,
        "the later incomplete task is not continued by a stale control"
    );

    let continued = continue_task(&engine, &repo, &session_id, &newer.id, None, &mut adapter)
        .expect("the id the control named is still the newest incomplete task");
    assert_ne!(continued.task.id, newer.id);
    assert_ne!(continued.task.id, older_task_id);
}

#[test]
fn the_continuation_transaction_requires_the_report_the_prompt_used() {
    let repo = temp_repo("report-mismatch");
    let engine = engine_for(&repo);
    let (session_id, source_task_id) = seed_incomplete(&engine, &repo, "Closed task");
    let mut stale = report(&source_task_id);
    stale.reasons[0].explanation = "An older reason the prompt did not carry.".to_string();

    let wrote = engine
        .session_store
        .continue_incomplete_task(
            &session_id,
            &source_task_id,
            &stale,
            "A prompt built from a different report.",
            "mock",
            "mock",
        )
        .unwrap();
    assert!(
        wrote.is_none(),
        "a report mismatch under the lock creates nothing"
    );
    assert_eq!(
        engine.session_store.read_tasks(&session_id).unwrap().len(),
        1
    );

    let current = report(&source_task_id);
    let wrote = engine
        .session_store
        .continue_incomplete_task(
            &session_id,
            &source_task_id,
            &current,
            "A prompt built from the current report.",
            "mock",
            "mock",
        )
        .unwrap()
        .expect("the matching report authorizes the transaction");
    assert_ne!(wrote.task.id, source_task_id);
}

#[test]
fn a_second_click_with_the_old_task_id_creates_nothing() {
    let repo = temp_repo("second");
    let engine = engine_for(&repo);
    let (session_id, source_task_id) = seed_incomplete(&engine, &repo, "Closed task");
    let mut adapter = MockModelAdapter::new_sequence(vec![
        "I will finish the parser.".to_string(),
        "Unused.".to_string(),
    ]);
    continue_task(
        &engine,
        &repo,
        &session_id,
        &source_task_id,
        None,
        &mut adapter,
    )
    .expect("the first click is authorized");
    let tasks_after_first = engine.session_store.read_tasks(&session_id).unwrap().len();

    let refused = continue_task(
        &engine,
        &repo,
        &session_id,
        &source_task_id,
        None,
        &mut adapter,
    )
    .unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("no longer the newest incomplete task"),
        "{refused}"
    );
    assert_eq!(
        engine.session_store.read_tasks(&session_id).unwrap().len(),
        tasks_after_first,
        "a stale control creates no second task"
    );
}

#[test]
fn a_non_incomplete_or_unknown_target_is_refused() {
    let repo = temp_repo("refuse");
    let engine = engine_for(&repo);
    let (session_id, source_task_id) = seed_incomplete(&engine, &repo, "Closed task");
    engine
        .session_store
        .update_task_status(
            &engine
                .session_store
                .task(&session_id, &source_task_id)
                .unwrap(),
            TaskStatus::Complete,
            None,
        )
        .unwrap();
    let mut adapter = MockModelAdapter::new("Unused.");

    let refused = continue_task(
        &engine,
        &repo,
        &session_id,
        &source_task_id,
        None,
        &mut adapter,
    )
    .unwrap_err();
    assert!(
        refused.to_string().contains("newest incomplete task"),
        "{refused}"
    );

    let refused = continue_task(
        &engine,
        &repo,
        &session_id,
        "task_unknown",
        None,
        &mut adapter,
    )
    .unwrap_err();
    assert!(
        refused.to_string().contains("newest incomplete task"),
        "{refused}"
    );
}

#[test]
fn a_wrong_repository_target_is_refused_before_anything_is_created() {
    let repo = temp_repo("right");
    let other = temp_repo("other");
    let engine = engine_for(&repo);
    let (session_id, source_task_id) = seed_incomplete(&engine, &repo, "Closed task");
    let before = engine.session_store.read_tasks(&session_id).unwrap().len();
    let mut adapter = MockModelAdapter::new("Unused.");

    let refused = continue_task(
        &engine,
        &other,
        &session_id,
        &source_task_id,
        None,
        &mut adapter,
    )
    .unwrap_err();
    assert!(
        refused.to_string().contains("different repository"),
        "{refused}"
    );
    assert_eq!(
        engine.session_store.read_tasks(&session_id).unwrap().len(),
        before
    );
}

/// R2 regression from the 2026-11-04 review of specs 101–105: a source task
/// can settle `incomplete` with only an unmet required check while every plan
/// step is already terminal. Continue used to write `plan_resumed` only when a
/// step was non-terminal, so that continuation carried no plan, no required
/// check and no verification chain; the model's next answer settled `complete`
/// without running anything.
#[test]
fn continuing_a_task_with_only_a_missing_required_check_keeps_the_check() {
    let repo = temp_repo("continue-required-check");
    let engine = engine_for(&repo);
    let store = &engine.session_store;
    let session = store
        .create_session(&repository_id_for_root(&repo), "Required check")
        .unwrap();
    let task = store
        .create_task(&session.id, "Run the check", "mock", "mock")
        .unwrap();
    let mut plan = TaskPlan::new(&task.id, 0);
    plan.steps = vec![checked_step("test", "cargo test", StepStatus::Completed)];
    store.create_plan(&task, &plan).unwrap();
    let report = CompletionGateService::new(store, &repo)
        .report(&session.id, &task.id)
        .unwrap();
    assert_eq!(
        report.reason_codes(),
        vec![CompletionReasonCode::RequiredCheckMissing],
        "the source task has one unmet required check and no open step: {report:?}"
    );
    store
        .update_task_status_with_completion(&task, TaskStatus::Incomplete, &report)
        .unwrap();
    let mut adapter = MockModelAdapter::new("The task is done.");

    let result = continue_task(&engine, &repo, &session.id, &task.id, None, &mut adapter)
        .expect("the engine authorizes the continuation");

    assert_eq!(
        result.task.status,
        TaskStatus::Incomplete,
        "answering without the check must not close the continued task"
    );
    let carried = store
        .read_task_plan(&session.id, &result.task.id)
        .unwrap()
        .expect("the source plan is carried even though every step is terminal");
    assert_eq!(carried.steps[0].status, StepStatus::Completed);
    assert!(
        carried.steps[0].check.is_some(),
        "the carried plan still declares its required check: {carried:?}"
    );
    let continued_report = store
        .read_completion_report(&session.id, &result.task.id)
        .unwrap()
        .expect("the continued task settles through the gate");
    assert_eq!(
        continued_report.reason_codes(),
        vec![CompletionReasonCode::RequiredCheckMissing],
        "{continued_report:?}"
    );
}

/// R2 regression: a source task stopped by blocked plan steps must carry the
/// blocked plan into the continuation. Before R2 the plan was only carried when
/// a step was non-terminal, so `Blocked` (terminal but unfinished) lost the
/// plan and the gate returned eligible.
#[test]
fn continuing_a_task_stopped_by_a_blocked_step_carries_the_blocked_plan() {
    let repo = temp_repo("continue-blocked");
    let engine = engine_for(&repo);
    let store = &engine.session_store;
    let session = store
        .create_session(&repository_id_for_root(&repo), "Blocked step")
        .unwrap();
    let task = store
        .create_task(&session.id, "Run the tests", "mock", "mock")
        .unwrap();
    let mut plan = TaskPlan::new(&task.id, 0);
    plan.steps = vec![step("test", StepStatus::Blocked)];
    store.create_plan(&task, &plan).unwrap();
    let report = CompletionGateService::new(store, &repo)
        .report(&session.id, &task.id)
        .unwrap();
    assert_eq!(
        report.reason_codes(),
        vec![CompletionReasonCode::BlockedPlanSteps],
        "{report:?}"
    );
    store
        .update_task_status_with_completion(&task, TaskStatus::Incomplete, &report)
        .unwrap();
    let mut adapter = MockModelAdapter::new("The task is done.");

    let result = continue_task(&engine, &repo, &session.id, &task.id, None, &mut adapter)
        .expect("the engine authorizes the continuation");

    assert!(
        !result.task.user_prompt.contains("No plan step is open"),
        "the continuation prompt must not deny the carried plan: {}",
        result.task.user_prompt
    );
    let carried = store
        .read_task_plan(&session.id, &result.task.id)
        .unwrap()
        .expect("the blocked plan is carried");
    assert_eq!(carried.steps[0].status, StepStatus::Blocked);
    let continued_report = store
        .read_completion_report(&session.id, &result.task.id)
        .unwrap()
        .expect("the continued task settles through the gate");
    assert_eq!(
        continued_report.reason_codes(),
        vec![CompletionReasonCode::BlockedPlanSteps],
        "the continued task's gate still sees the blocked step: {continued_report:?}"
    );
}

/// Drives the source turn end to end: propose a plan, approve it, run the
/// failing check, approve the command, and close the step so its evidence
/// leaves it blocked. The source task settles `incomplete` with
/// `blocked_plan_steps`.
fn seed_incomplete_with_a_blocked_command(
    engine: &WorkspaceEngine,
    repo: &Path,
) -> (String, String) {
    let mut first = scripted(vec![
        vec![plan_call(&["Run the check", "Report"])],
        vec![check_call()],
    ]);
    let paused = ask(engine, repo, "Check the folder", &mut first);
    let review = paused
        .plan_proposal
        .expect("the mutating check puts the plan up for review");

    // The plan decision asks the model again, and the command needs its own
    // normal one-shot approval.
    let mut command_round = scripted(vec![vec![check_call()]]);
    let paused = approve_plan(engine, &review.id, &mut command_round);
    let command = paused
        .command_proposal
        .expect("the check needs command approval");

    let mut finish = scripted(vec![vec![complete_step_call()]]);
    let result = approve_command(engine, &command.id, &mut finish);

    assert_eq!(
        result.task.status,
        TaskStatus::Incomplete,
        "the failing command must settle the source task incomplete: {result:?}"
    );
    let plan = engine
        .session_store
        .read_task_plan(&result.session.id, &result.task.id)
        .unwrap()
        .expect("the source plan reads");
    assert_eq!(plan.steps[0].status, StepStatus::Blocked);
    assert_eq!(plan.steps[1].status, StepStatus::Pending);
    let report = engine
        .session_store
        .read_completion_report(&result.session.id, &result.task.id)
        .unwrap()
        .expect("the source task carries its gate report");
    assert!(
        report
            .reason_codes()
            .contains(&CompletionReasonCode::BlockedPlanSteps),
        "{report:?}"
    );
    (result.session.id, result.task.id)
}

/// R2 follow-up: a continuation must not only carry a blocked step; the model
/// must be able to clear it by rerunning the same command after the cause is
/// fixed, close the plan, and settle `complete`. Both command runs go through
/// the ordinary approval decision.
#[test]
fn a_continued_blocked_step_recovers_when_the_same_command_passes() {
    let repo = temp_repo("continue-blocked-recovers");
    write_recovering_check(&repo);
    let engine = engine_for(&repo);
    let (session_id, source_task_id) = seed_incomplete_with_a_blocked_command(&engine, &repo);

    // The first run touched `.fixed`, so this run exits 0. It still asks for
    // its own command approval; the carried plan is already approved.
    let mut request = scripted(vec![vec![check_call()]]);
    let paused = continue_task(
        &engine,
        &repo,
        &session_id,
        &source_task_id,
        None,
        &mut request,
    )
    .expect("the engine authorizes the continuation");
    assert!(
        paused.plan_proposal.is_none(),
        "the carried plan is already approved"
    );
    let command = paused
        .command_proposal
        .expect("the rerun needs its own command approval");

    let mut finish = scripted(vec![vec![complete_step_call()], vec![complete_step_call()]]);
    let result = approve_command(&engine, &command.id, &mut finish);

    assert_eq!(
        result.task.status,
        TaskStatus::Complete,
        "rerunning the same command and closing both steps must complete the carried task"
    );
    let plan = engine
        .session_store
        .read_task_plan(&session_id, &result.task.id)
        .unwrap()
        .expect("the carried plan stays attached");
    assert_eq!(plan.steps[0].status, StepStatus::Completed);
    assert_eq!(plan.steps[1].status, StepStatus::Completed);
    let report = engine
        .session_store
        .read_completion_report(&session_id, &result.task.id)
        .unwrap()
        .expect("the completed task carries its gate report");
    assert!(report.eligible, "{report:?}");
    assert!(report.reasons.is_empty(), "{report:?}");
}

/// A patch proposed while a step is blocked is usually the fix for the command
/// that failed. Once it is applied the task goes on by itself and is told which
/// command to run again; stopping here asked the user for **Continue task**
/// after every such patch (found in a real task on 2026-12-31).
#[test]
fn a_patch_applied_while_a_step_is_blocked_continues_the_task() {
    let repo = temp_repo("patch-while-blocked");
    write_recovering_check(&repo);
    let mut engine = engine_for(&repo);
    engine.chat_orchestrator.disable_setup_step_for_tests();
    let (session_id, source_task_id) = seed_incomplete_with_a_blocked_command(&engine, &repo);

    let mut request = scripted(vec![vec![patch_call("src/fix.rs")]]);
    let proposed = continue_task(
        &engine,
        &repo,
        &session_id,
        &source_task_id,
        None,
        &mut request,
    )
    .expect("the engine authorizes the continuation");
    let patch = proposed.patch_proposal.expect("the patch is proposed");
    engine
        .edit_orchestrator
        .apply_stored_patch(&repo, &patch.patch_id, None, None, "tester", false)
        .expect("the patch should apply");

    let mut adapter = scripted(vec![vec![check_call()]]);
    let cancel = CancelToken::new();
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
    let mut turn_sink = sink(&cancel, &mut on_token, &mut on_progress);
    let paused = engine
        .chat_orchestrator
        .verify_due(&repo, &session_id, &mut adapter, &mut turn_sink)
        .expect("the applied patch is due for verification");

    let prompt = adapter
        .requests
        .first()
        .expect("the model is called again without the user")
        .messages
        .iter()
        .rev()
        .find(|message| message.role == "user")
        .map(|message| message.content.clone())
        .unwrap_or_default();
    assert!(
        prompt.contains("- Run the check (step_1): `./check`"),
        "{prompt}"
    );
    assert!(prompt.contains("- Report (step_2)"), "{prompt}");

    // The rerun still asks, and only its success clears the block.
    let command = paused
        .command_proposal
        .expect("the rerun needs its own command approval");
    let mut finish = scripted(vec![vec![complete_step_call()], vec![complete_step_call()]]);
    let result = approve_command(&engine, &command.id, &mut finish);
    let plan = engine
        .session_store
        .read_task_plan(&session_id, &result.task.id)
        .unwrap()
        .expect("the carried plan stays attached");
    assert_eq!(plan.steps[0].status, StepStatus::Completed);
    assert_eq!(plan.steps[1].status, StepStatus::Completed);
}

/// The other side: a continuation that calls `complete_step` without rerunning
/// the failed command cannot clear the block, and the task stays incomplete
/// with `blocked_plan_steps`.
#[test]
fn a_continued_blocked_step_stays_blocked_without_rerunning_the_command() {
    let repo = temp_repo("continue-blocked-stays");
    write_recovering_check(&repo);
    let engine = engine_for(&repo);
    let (session_id, source_task_id) = seed_incomplete_with_a_blocked_command(&engine, &repo);

    let mut adapter = scripted(vec![vec![complete_step_call()]]);
    let result = continue_task(
        &engine,
        &repo,
        &session_id,
        &source_task_id,
        None,
        &mut adapter,
    )
    .expect("the engine authorizes the continuation");

    assert_eq!(result.task.status, TaskStatus::Incomplete);
    let plan = engine
        .session_store
        .read_task_plan(&session_id, &result.task.id)
        .unwrap()
        .expect("the carried plan stays attached");
    assert_eq!(
        plan.steps[0].status,
        StepStatus::Blocked,
        "complete_step without the same command passing leaves the step blocked"
    );
    assert_eq!(plan.steps[1].status, StepStatus::Pending);
    let report = engine
        .session_store
        .read_completion_report(&session_id, &result.task.id)
        .unwrap()
        .expect("the continued task carries its gate report");
    assert!(
        report
            .reason_codes()
            .contains(&CompletionReasonCode::BlockedPlanSteps),
        "{report:?}"
    );
}

fn patch_call(path: &str) -> ToolCall {
    call(
        "propose_patch",
        &format!(
            r#"{{"summary":"Add {path}","files":[{{"path":"{path}","content":"pub fn added() {{}}\n"}}]}}"#
        ),
    )
}

fn mark_as_worker(engine: &WorkspaceEngine, repo: &Path, session_id: &str) {
    engine
        .session_store
        .record_worker_spawned(
            session_id,
            &WorkerRecord {
                parent_session_id: None,
                parent_task_id: None,
                inherited_protected_paths: Vec::new(),
                source_repository: repo.to_path_buf(),
                worktree_path: repo.to_path_buf(),
                branch: "main".to_string(),
                base_commit: "0000000".to_string(),
                included_uncommitted: false,
                git_commands: Vec::new(),
            },
        )
        .expect("the worker record should be written");
}

fn tool_results(engine: &WorkspaceEngine, session_id: &str) -> Vec<String> {
    engine
        .session_store
        .read_messages(session_id)
        .expect("the transcript reads")
        .into_iter()
        .filter(|message| message.role == "tool")
        .map(|message| message.content)
        .collect()
}

/// R9 regression: a continuation carries an incomplete task's open plan. A
/// model `propose_plan` in that run used to replace it because
/// `carried_plan_untouched` was true, silently dropping the work the user
/// asked to continue. The replacement is now refused; the model is told to
/// work through the carried plan, and the user owns any change to its steps.
#[test]
fn a_continued_task_cannot_replace_its_carried_open_plan() {
    let repo = temp_repo("continue-replace-open");
    let engine = engine_for(&repo);
    let (session_id, source_task_id) = seed_incomplete(&engine, &repo, "Carried plan");

    let mut adapter = scripted(vec![
        vec![plan_call(&["Summarize", "Report"])],
        vec![complete_step_call_with_id("call_complete_first")],
        vec![complete_step_call_with_id("call_complete_second")],
    ]);
    let result = continue_task(
        &engine,
        &repo,
        &session_id,
        &source_task_id,
        None,
        &mut adapter,
    )
    .expect("the engine authorizes the continuation");

    let plan = engine
        .session_store
        .read_task_plan(&session_id, &result.task.id)
        .unwrap()
        .expect("the carried plan stays attached");
    assert_eq!(
        plan.steps
            .iter()
            .map(|step| step.id.as_str())
            .collect::<Vec<_>>(),
        vec!["read", "write"],
        "the model's smaller plan must not replace the carried one"
    );
    assert!(
        tool_results(&engine, &session_id)
            .iter()
            .any(|content| content.contains("carried") && content.contains("complete_step")),
        "the model is told to work from the carried plan: {:?}",
        tool_results(&engine, &session_id)
    );
    assert!(
        !engine
            .session_store
            .read_plan_approved(&session_id, &result.task.id)
            .unwrap(),
        "Continue grants no approval"
    );
}

/// R9 regression for the blocked case: the replacement used to lose the
/// blocked step, so `complete_step` closed the new one and the task settled
/// `complete`. The refusal keeps the blocked step, and the gate keeps the task
/// incomplete.
#[test]
fn a_continued_task_cannot_replace_its_carried_blocked_plan() {
    let repo = temp_repo("continue-replace-blocked");
    write_recovering_check(&repo);
    let engine = engine_for(&repo);
    let (session_id, source_task_id) = seed_incomplete_with_a_blocked_command(&engine, &repo);

    let mut adapter = scripted(vec![
        vec![plan_call(&["Summarize", "Report"])],
        vec![complete_step_call_with_id("call_complete_first")],
        vec![complete_step_call_with_id("call_complete_second")],
    ]);
    let result = continue_task(
        &engine,
        &repo,
        &session_id,
        &source_task_id,
        None,
        &mut adapter,
    )
    .expect("the engine authorizes the continuation");

    assert_eq!(
        result.task.status,
        TaskStatus::Incomplete,
        "the blocked step is still outstanding"
    );
    let plan = engine
        .session_store
        .read_task_plan(&session_id, &result.task.id)
        .unwrap()
        .expect("the carried plan stays attached");
    assert_eq!(plan.steps.len(), 2, "the carried plan keeps both steps");
    assert_eq!(plan.steps[0].title, "Run the check");
    assert_eq!(plan.steps[0].status, StepStatus::Blocked);
    assert_eq!(plan.steps[1].status, StepStatus::Pending);
    let report = engine
        .session_store
        .read_completion_report(&session_id, &result.task.id)
        .unwrap()
        .expect("the continued task settles through the gate");
    assert!(
        report
            .reason_codes()
            .contains(&CompletionReasonCode::BlockedPlanSteps),
        "{report:?}"
    );
}

/// The same regression in the mode a worker uses. A worker continuation gets
/// `ChatTurnOptions::worker()`, not an interactive turn, and must be protected
/// identically.
#[test]
fn a_worker_continued_task_cannot_replace_its_carried_blocked_plan() {
    let repo = temp_repo("continue-replace-blocked-worker");
    write_recovering_check(&repo);
    let engine = engine_for(&repo);
    let (session_id, source_task_id) = seed_incomplete_with_a_blocked_command(&engine, &repo);
    mark_as_worker(&engine, &repo, &session_id);

    let mut adapter = scripted(vec![
        vec![plan_call(&["Summarize", "Report"])],
        vec![complete_step_call_with_id("call_complete_first")],
        vec![complete_step_call_with_id("call_complete_second")],
    ]);
    let result = continue_task(
        &engine,
        &repo,
        &session_id,
        &source_task_id,
        None,
        &mut adapter,
    )
    .expect("the engine authorizes the continuation");

    assert_eq!(result.task.status, TaskStatus::Incomplete);
    let plan = engine
        .session_store
        .read_task_plan(&session_id, &result.task.id)
        .unwrap()
        .expect("the carried plan stays attached");
    assert_eq!(plan.steps.len(), 2);
    assert_eq!(plan.steps[0].title, "Run the check");
    assert_eq!(plan.steps[0].status, StepStatus::Blocked);
    assert!(
        tool_results(&engine, &session_id)
            .iter()
            .any(|content| content.contains("carried") && content.contains("complete_step")),
        "the worker is told to work from the carried plan"
    );
}

/// Guard: the refusal is about dropping carried work or an unmet check, not
/// about forbidding new work. A continued task whose carried plan has nothing
/// outstanding may still propose the next plan, and that plan goes through the
/// ordinary review before its first mutating action.
#[test]
fn a_continued_task_without_open_work_can_propose_a_plan_that_is_reviewed() {
    let repo = temp_repo("continue-add-steps");
    fs::write(repo.join("Cargo.toml"), "[workspace]\nmembers = []\n")
        .expect("the repository manifest should be written");
    let engine = engine_for(&repo);
    let store = &engine.session_store;
    let session = store
        .create_session(&repository_id_for_root(&repo), "Add steps")
        .unwrap();
    let task = store
        .create_task(&session.id, "Run the check", "mock", "mock")
        .unwrap();
    let mut plan = TaskPlan::new(&task.id, 0);
    plan.steps = vec![step("done", StepStatus::Completed)];
    store.create_plan(&task, &plan).unwrap();
    // The task changed a file, so the completion floor requires the detected
    // check. Nothing about that obligation lives in the plan, and the floor
    // follows the continuation chain, so a replacement plan may not hide it.
    store
        .append_patch_file_decision(
            &session.id,
            &PatchFileDecision {
                task_id: task.id.clone(),
                patch_id: "patch_applied".to_string(),
                paths: vec!["src/a.rs".to_string()],
                applied: true,
                applied_hashes: Default::default(),
                accepted_hunks: Default::default(),
                automatic: false,
            },
        )
        .unwrap();
    // The gate reads only the persisted map; it never builds one. Build it here
    // the way indexing does, so the fixture has a real floor.
    let index = engine
        .indexer
        .index_repository(&repo)
        .expect("the fixture indexes");
    workspace_engine::RepositoryMapStore::new(&engine.config.data_dir, engine.audit_log.clone())
        .load_or_build(&index, &engine.command_policy)
        .expect("the repository map builds");
    let report = CompletionGateService::new(store, &repo)
        .report(&session.id, &task.id)
        .unwrap();
    assert_eq!(
        report.reason_codes(),
        vec![CompletionReasonCode::RequiredCheckMissing],
        "the source task is incomplete on the floor check alone: {report:?}"
    );
    store
        .update_task_status_with_completion(&task, TaskStatus::Incomplete, &report)
        .unwrap();

    let mut adapter = scripted(vec![
        vec![plan_call(&["Add docs", "Check docs"])],
        vec![patch_call("src/docs.rs")],
    ]);
    let result = continue_task(&engine, &repo, &session.id, &task.id, None, &mut adapter)
        .expect("the engine authorizes the continuation");

    let replaced = store
        .read_task_plan(&session.id, &result.task.id)
        .unwrap()
        .expect("the new plan is recorded");
    assert_eq!(
        replaced
            .steps
            .iter()
            .map(|step| step.title.as_str())
            .collect::<Vec<_>>(),
        vec!["Add docs", "Check docs"],
        "nothing outstanding was dropped, so the model may add the next steps"
    );
    assert!(
        result.plan_proposal.is_some(),
        "the new plan still needs the user's review before its first change"
    );
    assert!(
        result.patch_proposal.is_none(),
        "the patch waits behind the plan review"
    );
}

/// Guard: the restriction is specific to a continuation's carried plan. A
/// fresh task's first `propose_plan` is unchanged, and proposing it is not an
/// approval.
#[test]
fn a_fresh_tasks_first_propose_plan_is_unchanged() {
    let repo = temp_repo("fresh-first-plan");
    let engine = engine_for(&repo);
    let mut adapter = scripted(vec![vec![plan_call(&["Read", "Write"])]]);

    let result = ask(&engine, &repo, "Plan the work", &mut adapter);

    let plan = engine
        .session_store
        .read_task_plan(&result.session.id, &result.task.id)
        .unwrap()
        .expect("the fresh plan is recorded");
    assert_eq!(plan.steps.len(), 2);
    assert_eq!(plan.steps[0].status, StepStatus::InProgress);
    assert_eq!(plan.steps[1].status, StepStatus::Pending);
    assert!(
        !engine
            .session_store
            .read_plan_approved(&result.session.id, &result.task.id)
            .unwrap(),
        "proposing a plan never approves it"
    );
}

#[test]
fn an_incomplete_worker_progress_status_stays_literal() {
    // The worker host writes `taskStatus` from `TaskStatus::as_str()`. The
    // engine's control must preserve that literal, not translate it.
    let report = report("task_1");
    let control = workspace_engine::returned_task_control("incomplete", Some(&report));
    assert_eq!(control.status.as_deref(), Some("incomplete"));
    assert_eq!(
        control.outcome,
        workspace_engine::TaskOutcomeKind::Incomplete
    );
    assert_ne!(control.outcome, workspace_engine::TaskOutcomeKind::Complete);
    assert!(
        control.detail.contains("1 planned step is still open"),
        "the returned card names the gate's reason: {}",
        control.detail
    );
}

// Spec 107 Task 1: the pending-decision presentation state.

/// What `/api/session` reports for the result's task after a reload: the same
/// engine reader, fed the durable status rather than the live result.
fn reloaded_decision(
    engine: &WorkspaceEngine,
    result: &ChatTurnResult,
) -> Option<TurnPendingDecision> {
    let statuses = engine
        .session_store
        .read_task_statuses(&result.session.id)
        .unwrap();
    let status = TaskStatus::parse(&statuses[&result.task.id]).expect("a known status");
    TaskControlService::new(&engine.session_store, None)
        .pending_decision(&result.session.id, &result.task.id, &status)
        .unwrap()
}

/// The live decision, asserted equal to the reloaded one.
fn live_decision(engine: &WorkspaceEngine, result: &ChatTurnResult) -> TurnPendingDecision {
    let live = result
        .turn_presentation
        .pending_decision
        .clone()
        .unwrap_or_else(|| panic!("a waiting turn carries its decision: {result:?}"));
    assert_eq!(
        reloaded_decision(engine, result).as_ref(),
        Some(&live),
        "a reload must report what the live stream reported"
    );
    live
}

#[test]
fn a_plan_review_then_a_command_approval_each_name_their_decision_and_a_finished_turn_none() {
    let repo = temp_repo("pending-plan-command");
    let engine = engine_for(&repo);
    write_recovering_check(&repo);

    let mut first = scripted(vec![
        vec![plan_call(&["Run the check", "Report"])],
        vec![check_call()],
    ]);
    let paused = ask(&engine, &repo, "Check the folder", &mut first);
    let review = paused.plan_proposal.clone().expect("a plan review");
    let decision = live_decision(&engine, &paused);
    assert_eq!(decision.kind, PendingDecisionKind::Plan);
    assert_eq!(decision.card_id, review.id);
    assert_eq!(decision.status_label, "Waiting for your review");

    let mut command_round = scripted(vec![vec![check_call()]]);
    let paused = approve_plan(&engine, &review.id, &mut command_round);
    let command = paused.command_proposal.clone().expect("a command approval");
    let decision = live_decision(&engine, &paused);
    assert_eq!(decision.kind, PendingDecisionKind::Command);
    assert_eq!(decision.card_id, command.id);
    assert_eq!(decision.label, "Approve the command");

    // The turn moves on and settles: nothing is pending, live or reloaded,
    // even though older status events in the log recorded a link.
    let mut finish = scripted(vec![vec![complete_step_call()]]);
    let settled = approve_command(&engine, &command.id, &mut finish);
    assert_ne!(settled.task.status, TaskStatus::WaitingForApproval);
    assert!(settled.turn_presentation.pending_decision.is_none());
    assert!(reloaded_decision(&engine, &settled).is_none());
}

#[test]
fn a_question_names_its_decision_and_card() {
    let repo = temp_repo("pending-question");
    // `ask_user` is offered only on a native-tools provider, to a user who is
    // present (spec 50).
    let mut config = Config {
        data_dir: repo.join(".damaian"),
        enable_index_watcher: false,
        require_approval_for_file_edits: true,
        ..Config::default()
    };
    config.model_providers.push(ModelProviderConfig {
        id: config.model_provider.clone(),
        label: config.model_provider.clone(),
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
    let engine = WorkspaceEngine::new(config);
    let mut adapter = scripted(vec![vec![call(
        "ask_user",
        r#"{"question":"Did you mean the CLI or the shell?","options":["The CLI","The shell"]}"#,
    )]]);
    let cancel = CancelToken::new();
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
    let mut sink = sink(&cancel, &mut on_token, &mut on_progress);
    let paused = engine
        .chat_orchestrator
        .ask_with_session_with_options(
            &repo,
            "Fix the entry point",
            &[],
            None,
            &mut adapter,
            &mut sink,
            ChatTurnOptions::interactive(),
        )
        .expect("the turn should run");
    let question = paused.question_proposal.clone().expect("a question");
    let decision = live_decision(&engine, &paused);
    assert_eq!(decision.kind, PendingDecisionKind::Question);
    assert_eq!(decision.card_id, question.question_id);
    assert_eq!(decision.label, "Damaian needs your answer");
    assert_eq!(decision.status_label, "Waiting for your answer");
}

#[test]
fn a_patch_names_its_decision_and_card() {
    let repo = temp_repo("pending-patch");
    let engine = engine_for(&repo);
    let mut adapter = scripted(vec![vec![call(
        "propose_patch",
        r##"{"summary":"Change the readme","files":[{"path":"README.md","content":"# Changed\n"}]}"##,
    )]]);
    let paused = ask(&engine, &repo, "Change the readme", &mut adapter);
    let patch = paused.patch_proposal.clone().expect("a patch");
    let decision = live_decision(&engine, &paused);
    assert_eq!(decision.kind, PendingDecisionKind::Patch);
    assert_eq!(decision.card_id, patch.patch_id);
    assert_eq!(decision.label, "Review the patch");
}

#[test]
fn a_round_limit_pause_names_its_decision_and_card() {
    let repo = temp_repo("pending-round-budget");
    let engine = WorkspaceEngine::new(Config {
        data_dir: repo.join(".damaian"),
        agent_max_tool_rounds: 2,
        enable_index_watcher: false,
        require_approval_for_file_edits: true,
        ..Config::default()
    });
    let read_only = "DAMAIAN_COMMAND_V1\nCOMMAND: ls src\nREASON: Look again.\nEND_COMMAND\n";
    let mut adapter = MockModelAdapter::new_sequence(vec![read_only.to_string(); 2]);
    let paused = ask(&engine, &repo, "Look at the source", &mut adapter);
    let proposal = paused
        .round_budget_proposal
        .clone()
        .expect("a round-budget pause");
    let decision = live_decision(&engine, &paused);
    assert_eq!(decision.kind, PendingDecisionKind::RoundBudget);
    assert_eq!(decision.card_id, proposal.id);
    assert_eq!(decision.status_label, "Waiting for your decision");
}

#[test]
fn a_plain_answer_has_no_pending_decision() {
    let repo = temp_repo("pending-none");
    let engine = engine_for(&repo);
    let mut adapter = MockModelAdapter::new_sequence(vec!["Nothing to do.".to_string()]);
    let result = ask(&engine, &repo, "Say hello", &mut adapter);
    assert!(result.turn_presentation.pending_decision.is_none());
    assert!(reloaded_decision(&engine, &result).is_none());
}

/// The pauses whose live setup needs a provider refusal, a context-review
/// setting, a fetch tool or a verification run: their durable link is what
/// both the live result and the reload read, so the link alone decides.
#[test]
fn every_other_pause_link_reads_back_as_its_decision() {
    let repo = temp_repo("pending-links");
    let engine = engine_for(&repo);
    let store = &engine.session_store;
    let session = store
        .create_session(&repository_id_for_root(&repo), "Links")
        .unwrap();
    let reader = TaskControlService::new(store, None);
    for (link, kind) in [
        ("checks", PendingDecisionKind::Checks),
        ("provider_fallback", PendingDecisionKind::Fallback),
        ("context_review", PendingDecisionKind::ContextReview),
        ("fetch", PendingDecisionKind::Fetch),
    ] {
        let task = store
            .create_task(&session.id, "Wait", "mock", "mock")
            .unwrap();
        let waiting = store
            .await_approval(
                &task,
                &PendingApprovalRef {
                    kind: link.to_string(),
                    proposal_id: format!("{link}_proposal"),
                },
            )
            .unwrap();
        let decision = reader
            .pending_decision(&session.id, &task.id, &waiting.status)
            .unwrap()
            .unwrap_or_else(|| panic!("{link} is a pending decision"));
        assert_eq!(decision.kind, kind, "{link}");
        assert_eq!(decision.card_id, format!("{link}_proposal"));

        // The same task, moved on, waits on nothing.
        let moved = store
            .update_task_status(&waiting, TaskStatus::Incomplete, None)
            .unwrap();
        assert!(
            reader
                .pending_decision(&session.id, &task.id, &moved.status)
                .unwrap()
                .is_none(),
            "{link}"
        );
    }
}

// Spec 114 Task 3 (req 5, D2, D4): a failed task explains itself and can be
// continued, except at the repair limit.

/// A failed verification's gate report: one check fails, one did not run, and
/// one is accepted as failing before the task.
fn failed_report(task_id: &str) -> CompletionGateReport {
    CompletionGateReport {
        task_id: task_id.to_string(),
        eligible: false,
        reasons: vec![
            CompletionReason {
                code: CompletionReasonCode::RequiredCheckFailed,
                explanation: "Required check cargo test (repository root) failed: exit code 101."
                    .to_string(),
            },
            CompletionReason {
                code: CompletionReasonCode::RequiredCheckCouldNotRun,
                explanation:
                    "Required check cargo clippy (repository root) could not run: it timed out."
                        .to_string(),
            },
        ],
        waivers: Vec::new(),
        accepted_failures: vec![workspace_engine::CompletionAcceptance {
            check: workspace_engine::CheckId::new("crates/b", "cargo test"),
            provenance: workspace_engine::FailureProvenance::PreExisting,
            explanation: "cargo test (crates/b) still fails exactly as it did before this task."
                .to_string(),
        }],
    }
}

/// A session whose newest task settled `failed` with `report`, its plan open,
/// and (when given) its own verification finished with `outcome`.
fn seed_failed(
    engine: &WorkspaceEngine,
    repo: &Path,
    report_for: fn(&str) -> CompletionGateReport,
    outcome: Option<workspace_engine::VerificationOutcome>,
) -> (String, String) {
    let store = &engine.session_store;
    let session = store
        .create_session(&repository_id_for_root(repo), "Failed task")
        .unwrap();
    let task = store
        .create_task(&session.id, "Fix the parser", "mock", "mock")
        .unwrap();
    let mut plan = TaskPlan::new(&task.id, 0);
    plan.steps = vec![step("fix", StepStatus::Completed)];
    store.create_plan(&task, &plan).unwrap();
    if let Some(outcome) = outcome {
        store
            .append_verification_event(
                &session.id,
                &workspace_engine::VerificationEvent::Finished {
                    task_id: task.id.clone(),
                    outcome,
                },
            )
            .unwrap();
    }
    store
        .update_task_status_with_completion(&task, TaskStatus::Failed, &report_for(&task.id))
        .unwrap();
    (session.id, task.id)
}

#[test]
fn a_failed_task_names_its_cause_groups_its_reasons_and_offers_continue_task() {
    let repo = temp_repo("failed-card");
    let engine = engine_for(&repo);
    let (session_id, task_id) = seed_failed(
        &engine,
        &repo,
        failed_report,
        Some(workspace_engine::VerificationOutcome::Failed),
    );

    let control = TaskControlService::new(&engine.session_store, Some(&repo))
        .session_control(&session_id)
        .unwrap()
        .expect("a control for the newest task");
    assert_eq!(control.status.as_deref(), Some("failed"));
    assert_eq!(control.headline, "Task failed: a check fails");
    assert!(control.outcome_card, "a failed task draws its card");
    let groups: Vec<(&str, usize)> = control
        .reason_groups
        .iter()
        .map(|group| (group.label.as_str(), group.items.len()))
        .collect();
    assert_eq!(
        groups,
        vec![
            ("Fails", 1),
            ("Did not run or finish", 1),
            ("Not caused by this task", 1)
        ]
    );
    assert_eq!(control.accepted_failures.len(), 1);
    let action = control.primary_action.expect("Continue task");
    assert_eq!(action.command, workspace_engine::TaskCommand::ContinueTask);
    assert_eq!(action.label, "Continue task");
    assert_eq!(action.task_id.as_deref(), Some(task_id.as_str()));

    let json = serde_json::to_value(
        TaskControlService::new(&engine.session_store, None)
            .session_control(&session_id)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(json["outcomeCard"], true);
    assert_eq!(json["reasonGroups"][0]["kind"], "fails");
    assert_eq!(json["reasonGroups"][1]["kind"], "not_finished");
    assert_eq!(json["reasonGroups"][2]["kind"], "not_caused_by_task");
    assert_eq!(json["acceptedFailures"][0]["provenance"], "pre_existing");

    let presentation = workspace_engine::turn_presentation(&TaskStatus::Failed, false, false, None);
    assert!(presentation.show_task_control);
}

#[test]
fn a_failed_task_with_nothing_under_fails_is_not_verified() {
    fn unfinished(task_id: &str) -> CompletionGateReport {
        let mut report = failed_report(task_id);
        report.reasons.remove(0);
        report.accepted_failures.clear();
        report
    }
    let repo = temp_repo("failed-unfinished");
    let engine = engine_for(&repo);
    let (session_id, _) = seed_failed(&engine, &repo, unfinished, None);
    let control = TaskControlService::new(&engine.session_store, None)
        .session_control(&session_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        control.headline,
        "Task not verified: a check did not finish"
    );
    assert_eq!(control.reason_groups.len(), 1);
    assert_eq!(control.reason_groups[0].label, "Did not run or finish");
    assert!(control.primary_action.is_some());
}

#[test]
fn a_failed_task_at_the_repair_limit_points_to_continue_repair_and_is_not_continued() {
    let repo = temp_repo("failed-limit");
    let engine = engine_for(&repo);
    let (session_id, task_id) = seed_failed(
        &engine,
        &repo,
        failed_report,
        Some(workspace_engine::VerificationOutcome::RepairLimitExhausted),
    );
    let control = TaskControlService::new(&engine.session_store, None)
        .session_control(&session_id)
        .unwrap()
        .unwrap();
    assert_eq!(control.headline, "Task failed: a check fails");
    assert!(control.primary_action.is_none(), "one primary per surface");
    assert!(control.outcome_card, "the card is drawn without a button");
    assert!(
        control.detail.contains("Continue repair"),
        "{}",
        control.detail
    );

    let before = engine.session_store.read_tasks(&session_id).unwrap().len();
    let mut adapter = MockModelAdapter::new("Unused.");
    let refused =
        continue_task(&engine, &repo, &session_id, &task_id, None, &mut adapter).unwrap_err();
    assert!(refused.to_string().contains("repair limit"), "{refused}");
    assert_eq!(
        engine.session_store.read_tasks(&session_id).unwrap().len(),
        before,
        "nothing is created"
    );
}

#[test]
fn a_failed_task_continues_with_its_grouped_reasons_and_a_stale_report_is_refused() {
    let repo = temp_repo("failed-continue");
    let engine = engine_for(&repo);
    let (session_id, task_id) = seed_failed(
        &engine,
        &repo,
        failed_report,
        Some(workspace_engine::VerificationOutcome::Failed),
    );

    // The store compares the exact report under the lock: a control rendered
    // for an older report is refused and writes nothing.
    let mut stale = failed_report(&task_id);
    stale.reasons.pop();
    assert!(
        engine
            .session_store
            .continue_incomplete_task(&session_id, &task_id, &stale, "Continue.", "mock", "mock")
            .unwrap()
            .is_none()
    );
    assert_eq!(
        engine.session_store.read_tasks(&session_id).unwrap().len(),
        1
    );

    let mut adapter = MockModelAdapter::new("I will continue.");
    let result = continue_task(
        &engine,
        &repo,
        &session_id,
        &task_id,
        Some("Look at the parser first"),
        &mut adapter,
    )
    .unwrap();
    assert_ne!(result.task.id, task_id);
    let prompt = &result.task.user_prompt;
    assert!(
        prompt.starts_with("Continue the task that failed."),
        "{prompt}"
    );
    for expected in [
        "Fails:\n- Required check cargo test (repository root) failed",
        "Did not run or finish:\n- Required check cargo clippy",
        "Not caused by this task:\n- cargo test (crates/b) still fails",
        "Do not try to fix it as part of this task.",
        "This continuation is not an approval",
        "Look at the parser first",
    ] {
        assert!(
            prompt.contains(expected),
            "missing {expected:?} in {prompt}"
        );
    }
    let resumed = log_events(&repo, &session_id)
        .into_iter()
        .any(|event| event["eventType"] == "plan_resumed");
    assert!(resumed, "the failed task's plan is carried");

    // The continuation now is the newest task, so a second click is refused.
    let mut adapter = MockModelAdapter::new("Unused.");
    let refused =
        continue_task(&engine, &repo, &session_id, &task_id, None, &mut adapter).unwrap_err();
    assert!(
        refused.to_string().contains("newest incomplete task"),
        "{refused}"
    );
}

#[test]
fn an_incomplete_task_uses_the_same_grouping() {
    let repo = temp_repo("incomplete-groups");
    let engine = engine_for(&repo);
    let (session_id, _) = seed_incomplete(&engine, &repo, "Grouped");
    let control = TaskControlService::new(&engine.session_store, None)
        .session_control(&session_id)
        .unwrap()
        .unwrap();
    assert_eq!(control.headline, "Task incomplete");
    assert!(control.outcome_card);
    assert_eq!(control.reason_groups.len(), 1);
    assert_eq!(control.reason_groups[0].label, "Work still open");
    assert_eq!(
        control.reason_groups[0].kind,
        workspace_engine::TaskReasonGroupKind::OpenWork
    );
}

#[test]
fn a_failed_task_without_a_report_keeps_its_plain_outcome() {
    let repo = temp_repo("failed-no-report");
    let engine = engine_for(&repo);
    let store = &engine.session_store;
    let session = store
        .create_session(&repository_id_for_root(&repo), "Provider error")
        .unwrap();
    let task = store
        .create_task(&session.id, "Ask", "mock", "mock")
        .unwrap();
    store
        .update_task_status(&task, TaskStatus::Failed, None)
        .unwrap();
    let control = TaskControlService::new(store, None)
        .session_control(&session.id)
        .unwrap()
        .unwrap();
    assert_eq!(control.headline, "Task failed");
    assert!(!control.outcome_card);
    assert!(control.primary_action.is_none());
    assert!(control.reason_groups.is_empty());
}

// Spec 99 requirement 2: a worker whose patch has nothing left to decide takes
// a message again, and every pause that still needs the user keeps waiting.

fn ask_worker(
    engine: &WorkspaceEngine,
    repo: &Path,
    session_id: &str,
    prompt: &str,
    adapter: &mut dyn ModelAdapter,
) -> ChatTurnResult {
    let cancel = CancelToken::new();
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
    let mut sink = sink(&cancel, &mut on_token, &mut on_progress);
    engine
        .chat_orchestrator
        .ask_with_session_with_options(
            repo,
            prompt,
            &[],
            Some(session_id),
            adapter,
            &mut sink,
            ChatTurnOptions::worker(),
        )
        .expect("the worker's turn should run")
}

/// A worker session whose task waits on a patch of `src/a.rs` and `src/b.rs`.
fn worker_with_a_patch(engine: &WorkspaceEngine, repo: &Path) -> (String, String) {
    fs::write(repo.join("src/b.rs"), "fn b() {}\n").unwrap();
    let session_id = engine
        .session_store
        .create_session(&repository_id_for_root(repo), "Worker")
        .unwrap()
        .id;
    mark_as_worker(engine, repo, &session_id);
    let mut adapter = scripted(vec![vec![call(
        "propose_patch",
        r#"{"summary":"Change both","files":[{"path":"src/a.rs","content":"fn a2() {}\n"},{"path":"src/b.rs","content":"fn b2() {}\n"}]}"#,
    )]]);
    let paused = ask_worker(engine, repo, &session_id, "Change both files", &mut adapter);
    assert_eq!(paused.task.status, TaskStatus::WaitingForApproval);
    let patch_id = paused.patch_proposal.expect("a patch").patch_id;
    (session_id, patch_id)
}

/// The control the shell builds for a live worker, from the process state and
/// the task status its last progress line reported.
fn live_worker_control(
    engine: &WorkspaceEngine,
    session_id: &str,
    state: WorkerProcessState,
    reported: TaskStatus,
    pending_question: bool,
) -> TaskControl {
    TaskControlService::new(&engine.session_store, None)
        .worker_control(
            session_id,
            WorkerTaskFacts {
                task: None,
                reported_task_status: Some(reported),
                report: None,
                alive: true,
                state,
                pending_question,
                has_run: true,
                turn_error: None,
                last_progress_at_ms: None,
                now_ms: 0,
            },
        )
        .unwrap()
}

/// After a patch the worker's process is idle and its last line still reports
/// the task as waiting.
fn idle_worker_control(engine: &WorkspaceEngine, session_id: &str) -> TaskControl {
    live_worker_control(
        engine,
        session_id,
        WorkerProcessState::Idle,
        TaskStatus::WaitingForApproval,
        false,
    )
}

fn assert_takes_a_message(control: &TaskControl) {
    assert!(!control.needs_decision, "{control:?}");
    assert_ne!(control.group, WorkerBoardGroup::NeedsYou);
    let composer = control.composer.as_ref().expect("a prompt box");
    assert_eq!(composer.action.command, TaskCommand::SendMessage);
    assert_eq!(composer.action.input, TaskActionInput::Message);
}

fn assert_still_waits(control: &TaskControl) {
    assert!(control.needs_decision, "{control:?}");
    assert_eq!(control.group, WorkerBoardGroup::NeedsYou);
    assert!(control.composer.is_none());
}

fn reject(engine: &WorkspaceEngine, patch_id: &str, paths: &[&str]) {
    let paths: Vec<String> = paths.iter().map(|path| path.to_string()).collect();
    engine
        .edit_orchestrator
        .reject_stored_patch_files(patch_id, &paths, "tester")
        .unwrap();
}

fn apply(
    engine: &WorkspaceEngine,
    repo: &Path,
    patch_id: &str,
    paths: Option<&[String]>,
) -> workspace_engine::Result<()> {
    engine
        .edit_orchestrator
        .apply_stored_patch(repo, patch_id, paths, None, "tester", false)
        .map(|_| ())
}

#[test]
fn a_worker_takes_a_message_once_its_whole_patch_is_rejected() {
    let repo = temp_repo("worker-rejected");
    let engine = engine_for(&repo);
    let (session_id, patch_id) = worker_with_a_patch(&engine, &repo);
    assert_still_waits(&idle_worker_control(&engine, &session_id));

    reject(&engine, &patch_id, &["src/a.rs"]);
    assert_still_waits(&idle_worker_control(&engine, &session_id));

    reject(&engine, &patch_id, &["src/b.rs"]);
    assert_takes_a_message(&idle_worker_control(&engine, &session_id));

    // The message starts an ordinary turn, and that turn's patch waits again:
    // the settled patch does not answer for a new one.
    let mut adapter = scripted(vec![vec![patch_call("src/c.rs")]]);
    let next = ask_worker(&engine, &repo, &session_id, "Add c instead", &mut adapter);
    assert!(next.patch_proposal.is_some());
    assert_still_waits(&idle_worker_control(&engine, &session_id));
}

#[test]
fn a_worker_takes_the_rework_of_a_stale_patch() {
    let repo = temp_repo("worker-stale");
    let engine = engine_for(&repo);
    let (session_id, patch_id) = worker_with_a_patch(&engine, &repo);
    fs::write(repo.join("src/a.rs"), "fn changed_meanwhile() {}\n").unwrap();
    assert!(matches!(
        apply(&engine, &repo, &patch_id, None),
        Err(ClientError::PatchStale(_))
    ));
    assert_takes_a_message(&idle_worker_control(&engine, &session_id));

    let rework = engine
        .edit_orchestrator
        .patch_rework(&repo, &patch_id)
        .unwrap();
    let prompt = rework.prompt.expect("the worker's mode allows a patch");
    let mut adapter = scripted(vec![vec![patch_call("src/c.rs")]]);
    let next = ask_worker(&engine, &repo, &session_id, &prompt, &mut adapter);
    assert!(next.patch_proposal.is_some(), "the rework proposes a patch");
    assert_still_waits(&idle_worker_control(&engine, &session_id));
}

/// An applied patch still owes its verification: the worker runs that next, so
/// the prompt box does not open for a task that would skip it.
#[test]
fn a_worker_whose_verification_is_due_does_not_take_a_message_yet() {
    let repo = temp_repo("worker-due");
    let engine = engine_for(&repo);
    let (session_id, patch_id) = worker_with_a_patch(&engine, &repo);
    apply(&engine, &repo, &patch_id, Some(&["src/a.rs".to_string()])).unwrap();
    assert_still_waits(&idle_worker_control(&engine, &session_id));
    reject(&engine, &patch_id, &["src/b.rs"]);
    assert!(
        engine
            .edit_orchestrator
            .verification_due_for_patch(&patch_id)
            .unwrap()
    );
    assert_still_waits(&idle_worker_control(&engine, &session_id));
}

/// A process that itself holds an approval or a question refuses a message, and
/// so does its control, whatever became of the session's patch.
#[test]
fn a_waiting_worker_process_or_question_outranks_a_settled_patch() {
    let repo = temp_repo("worker-process");
    let engine = engine_for(&repo);
    let (session_id, patch_id) = worker_with_a_patch(&engine, &repo);
    reject(&engine, &patch_id, &["src/a.rs", "src/b.rs"]);
    let waiting = TaskStatus::WaitingForApproval;
    assert_still_waits(&live_worker_control(
        &engine,
        &session_id,
        WorkerProcessState::WaitingForApproval,
        waiting.clone(),
        false,
    ));
    assert_still_waits(&live_worker_control(
        &engine,
        &session_id,
        WorkerProcessState::Idle,
        waiting,
        true,
    ));
}

#[test]
fn a_worker_waiting_on_anything_but_a_settled_patch_keeps_waiting() {
    let repo = temp_repo("worker-links");
    let engine = engine_for(&repo);
    let store = &engine.session_store;
    let (session_id, settled) = worker_with_a_patch(&engine, &repo);
    reject(&engine, &settled, &["src/a.rs", "src/b.rs"]);
    // The settled patch's id under another kind proves the kind decides, and a
    // patch that cannot be read is not taken for a decided one.
    for (kind, proposal_id) in [
        ("command", settled.as_str()),
        ("plan", settled.as_str()),
        ("checks", settled.as_str()),
        ("round_budget", settled.as_str()),
        ("provider_fallback", settled.as_str()),
        ("something_new", settled.as_str()),
        ("patch", "patch_missing"),
    ] {
        let task = store
            .create_task(&session_id, "Wait", "mock", "mock")
            .unwrap();
        store
            .await_approval(
                &task,
                &PendingApprovalRef {
                    kind: kind.to_string(),
                    proposal_id: proposal_id.to_string(),
                },
            )
            .unwrap();
        let control = idle_worker_control(&engine, &session_id);
        assert!(control.needs_decision, "{kind}");
        assert!(control.composer.is_none(), "{kind}");
    }

    // A pause written without a link says nothing about what it waits for.
    let task = store
        .create_task(&session_id, "Wait", "mock", "mock")
        .unwrap();
    store
        .update_task_status(&task, TaskStatus::WaitingForApproval, None)
        .unwrap();
    assert_still_waits(&idle_worker_control(&engine, &session_id));
}

fn card(engine: &WorkspaceEngine, session_id: &str) -> TaskControl {
    let mut control = TaskControlService::new(&engine.session_store, None)
        .session_control(session_id)
        .unwrap()
        .expect("the session has a task");
    engine
        .chat_orchestrator
        .offer_step_acceptance(session_id, &mut control);
    control
}

fn accept(
    engine: &WorkspaceEngine,
    repo: &Path,
    session_id: &str,
    task_id: &str,
    step_id: &str,
) -> workspace_engine::Result<workspace_engine::Task> {
    engine
        .chat_orchestrator
        .accept_blocked_step(repo, session_id, task_id, step_id, "tester")
}

/// Owner report 2026-12-30: a command the model mistyped blocked its step for
/// good, because only that exact command could clear it. The card now names
/// the command and the user can accept the step.
#[test]
fn the_user_can_accept_a_blocked_step_and_the_plan_goes_on() {
    let repo = temp_repo("accept-step");
    write_recovering_check(&repo);
    let engine = engine_for(&repo);
    let (session_id, task_id) = seed_incomplete_with_a_blocked_command(&engine, &repo);

    let blocked = card(&engine, &session_id).blocked_steps;
    assert_eq!(blocked.len(), 1, "{blocked:?}");
    assert_eq!(blocked[0].title, "Run the check");
    assert_eq!(blocked[0].failed, ["./check failed with exit code 1."]);

    let task = accept(&engine, &repo, &session_id, &task_id, &blocked[0].step_id).unwrap();
    assert_eq!(
        task.status,
        TaskStatus::Incomplete,
        "a step is still open, so accepting one does not finish the task"
    );
    let plan = engine
        .session_store
        .read_task_plan(&session_id, &task_id)
        .unwrap()
        .unwrap();
    assert!(plan.steps[0].is_accepted_by_user());
    assert_eq!(plan.steps[1].status, StepStatus::InProgress);
    assert_eq!(plan.report().accepted, 1);
    assert_eq!(plan.report().verified, 0, "accepted is never confirmed");
    let control = card(&engine, &session_id);
    assert!(control.blocked_steps.is_empty(), "{control:?}");
    assert_eq!(
        control
            .reasons
            .iter()
            .map(|reason| reason.code)
            .collect::<Vec<_>>(),
        [CompletionReasonCode::OpenPlanSteps]
    );
    assert!(audit_events(&repo).iter().any(|event| {
        event.to_string().contains("plan_step_accepted") && event.to_string().contains("tester")
    }));

    let events = log_events(&repo, &session_id).len();
    let again = accept(&engine, &repo, &session_id, &task_id, &blocked[0].step_id);
    assert!(again.unwrap_err().to_string().contains("no longer waiting"));
    assert_eq!(log_events(&repo, &session_id).len(), events);

    let mut finish = scripted(vec![vec![complete_step_call()]]);
    let result = continue_task(&engine, &repo, &session_id, &task_id, None, &mut finish).unwrap();
    assert_eq!(result.task.status, TaskStatus::Complete, "{result:?}");
}

fn seed_blocked(
    engine: &WorkspaceEngine,
    repo: &Path,
    step: PlanStep,
    status: TaskStatus,
) -> (String, String) {
    let store = &engine.session_store;
    let session = store
        .create_session(&repository_id_for_root(repo), "Blocked")
        .unwrap();
    let task = store
        .create_task(&session.id, "Check it", "mock", "mock")
        .unwrap();
    let mut plan = TaskPlan::new(&task.id, 0);
    plan.steps = vec![step];
    store.create_plan(&task, &plan).unwrap();
    let report = CompletionGateService::new(store, repo)
        .report(&session.id, &task.id)
        .unwrap();
    store
        .update_task_status_with_completion(&task, status, &report)
        .unwrap();
    (session.id, task.id)
}

#[test]
fn accepting_the_last_blocked_step_completes_the_task_and_a_failed_one_stays_failed() {
    let repo = temp_repo("accept-last");
    let engine = engine_for(&repo);
    let blocked = || step("only", StepStatus::Blocked);
    let (session, task) = seed_blocked(&engine, &repo, blocked(), TaskStatus::Incomplete);
    let settled = accept(&engine, &repo, &session, &task, "only").unwrap();
    assert_eq!(settled.status, TaskStatus::Complete);

    let (session, task) = seed_blocked(&engine, &repo, blocked(), TaskStatus::Failed);
    let settled = accept(&engine, &repo, &session, &task, "only").unwrap();
    assert_eq!(settled.status, TaskStatus::Failed);
}

/// Accepting must not become a way around a check the plan requires, nor close
/// the only step that check can still be answered on.
#[test]
fn a_step_whose_required_check_has_not_passed_cannot_be_accepted() {
    let repo = temp_repo("accept-required");
    let engine = engine_for(&repo);
    let (session, task) = seed_blocked(
        &engine,
        &repo,
        checked_step("tests", "make test", StepStatus::Blocked),
        TaskStatus::Incomplete,
    );
    assert!(card(&engine, &session).blocked_steps.is_empty());
    assert!(accept(&engine, &repo, &session, &task, "tests").is_err());
}

#[test]
fn a_step_is_accepted_only_in_its_own_repository_and_not_for_a_worker() {
    let repo = temp_repo("accept-boundary");
    let other = temp_repo("accept-other");
    let engine = engine_for(&repo);
    let (session, task) = seed_blocked(
        &engine,
        &repo,
        step("only", StepStatus::Blocked),
        TaskStatus::Incomplete,
    );
    assert!(accept(&engine, &other, &session, &task, "only").is_err());
    assert!(accept(&engine, &repo, &session, "task_unknown", "only").is_err());
    assert!(accept(&engine, &repo, &session, &task, "unknown").is_err());
    mark_as_worker(&engine, &repo, &session);
    assert!(card(&engine, &session).blocked_steps.is_empty());
    assert!(accept(&engine, &repo, &session, &task, "only").is_err());
}

#[test]
fn the_card_never_shows_a_secret_of_the_failed_command() {
    let repo = temp_repo("accept-secret");
    let engine = engine_for(&repo);
    let secret = "sk-abcdefghijklmnopqrstuvwx1234";
    let command = format!("deploy --key {secret}");
    let mut blocked = step("only", StepStatus::Blocked);
    blocked.evidence = vec![workspace_engine::plan::Evidence::CommandExit {
        marker_id: "marker".to_string(),
        exit_code: None,
        purpose: workspace_engine::CommandPurpose::Check,
        command_hash: Some(workspace_engine::hash::sha256(&command)),
        working_directory: String::new(),
    }];
    let (session, task) = seed_blocked(&engine, &repo, blocked, TaskStatus::Incomplete);
    let store = &engine.session_store;
    let task = store.task(&session, &task).unwrap();
    store
        .start_action(&task, "run_command", &command, false)
        .unwrap();
    let failed = &card(&engine, &session).blocked_steps[0].failed;
    assert_eq!(failed.len(), 1);
    assert!(failed[0].contains("did not finish"), "{failed:?}");
    assert!(!failed[0].contains(secret), "{failed:?}");
}

/// Owner report 2026-12-30: after **Continue task** the model could not ask,
/// so the user got a question in prose and no card. A turn the engine starts
/// has a user when its host does; the command line tool still has none.
#[test]
fn a_continued_task_can_ask_the_user_only_when_the_host_has_one() {
    for (user_present, worker, asks, fetches) in [
        (true, false, true, true),
        (false, false, false, false),
        (true, true, true, false),
    ] {
        let repo = temp_repo("continue-asks");
        let mut engine = engine_for(&repo);
        if user_present {
            engine.chat_orchestrator.set_user_present();
        }
        let (session_id, task_id) = seed_incomplete(&engine, &repo, "asks");
        if worker {
            mark_as_worker(&engine, &repo, &session_id);
        }
        let mut adapter = MockModelAdapter::new("Done.");
        continue_task(&engine, &repo, &session_id, &task_id, None, &mut adapter).unwrap();
        let offered = |name: &str| {
            adapter.requests[0]
                .tools
                .iter()
                .flatten()
                .any(|tool| tool.name == name)
        };
        let case = format!("user {user_present}, worker {worker}");
        assert_eq!(offered("ask_user"), asks, "{case}");
        assert_eq!(offered("fetch_url"), fetches, "{case}");
    }
}
