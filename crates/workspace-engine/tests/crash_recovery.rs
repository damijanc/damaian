//! Crash classification, per
//! `docs/specs/17_durable_task_state_and_crash_recovery/proposal.md` §5.4.
//!
//! The rule these tests exist to hold is requirement 5: no action whose outcome
//! is unknown is ever automatically repeated. Every assertion about
//! `auto_resume_permitted` is an assertion about that guarantee.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use workspace_engine::{
    AskUserInput, AuditLog, PendingQuestionRef, ProcessIdentity, ProcessKind, ProcessRegistry,
    ReattachedApproval, SecretScanner, SessionStore, Task, TaskStatus, WorkerRecord,
    classify_session,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_data_dir(name: &str) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock should work")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damaian-recovery-{name}-{now}-{}",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("temp dir should be created");
    dir
}

struct Fixture {
    data_dir: PathBuf,
    store: SessionStore,
    audit: AuditLog,
    session_id: String,
}

fn fixture(name: &str) -> Fixture {
    let data_dir = temp_data_dir(name);
    let store = SessionStore::new(&data_dir);
    let audit = AuditLog::new(&data_dir, true, SecretScanner::default());
    let session = store.create_session("repo_1", "Recovery").unwrap();
    Fixture {
        data_dir,
        store,
        audit,
        session_id: session.id,
    }
}

/// Leaves a task in `status`, optionally with an action that started and never
/// finished — which is what a crash mid-action leaves on disk.
fn task_left_in(fixture: &Fixture, status: TaskStatus, dangling: Option<(&str, bool)>) -> Task {
    let task = fixture
        .store
        .create_task(&fixture.session_id, "do the thing", "mock", "m")
        .unwrap();
    let task = fixture
        .store
        .update_task_status(&task, status, None)
        .unwrap();
    if let Some((action, side_effecting)) = dangling {
        // Never finished: stands in for the process dying here.
        let _marker = fixture
            .store
            .start_action(&task, action, "ref_1", side_effecting)
            .unwrap();
    }
    task
}

fn audit_log_text(fixture: &Fixture) -> String {
    fs::read_to_string(fixture.data_dir.join("audit").join("events.jsonl")).unwrap_or_default()
}

/// §5.4 rule 1.
#[test]
fn a_dangling_side_effecting_action_classifies_as_unknown_external_outcome() {
    let fixture = fixture("unknown-outcome");
    let task = task_left_in(
        &fixture,
        TaskStatus::RunningTool,
        Some(("run_command", true)),
    );

    let recovered = classify_session(&fixture.store, &fixture.audit, &fixture.session_id).unwrap();

    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].task_id, task.id);
    assert_eq!(
        recovered[0].classification,
        TaskStatus::UnknownExternalOutcome
    );
    assert!(
        !recovered[0].auto_resume_permitted,
        "requirement 5: an unknown outcome is never repeated automatically"
    );
}

/// Spec 57 correction C5. A worker's repository is a worktree and its host
/// process is gone, so the shell must not pick its turn up on its own, even a
/// turn that would be resumable anywhere else. The user restarts the worker.
#[test]
fn a_worker_session_is_never_auto_resumed() {
    for status in [
        TaskStatus::Paused,
        TaskStatus::PreparingContext,
        TaskStatus::RunningTool,
    ] {
        let fixture = fixture("worker");
        fixture
            .store
            .record_worker_spawned(
                &fixture.session_id,
                &WorkerRecord {
                    parent_session_id: None,
                    parent_task_id: None,
                    inherited_protected_paths: Vec::new(),
                    source_repository: PathBuf::from("/code/app"),
                    worktree_path: PathBuf::from("/code/app/.damaian/worktrees/w"),
                    branch: "damaian/w".to_string(),
                    base_commit: "0123456".to_string(),
                    included_uncommitted: false,
                    git_commands: Vec::new(),
                },
            )
            .unwrap();
        task_left_in(&fixture, status.clone(), None);

        let recovered =
            classify_session(&fixture.store, &fixture.audit, &fixture.session_id).unwrap();

        assert_eq!(recovered.len(), 1, "{status:?}");
        assert_eq!(
            recovered[0].classification,
            TaskStatus::Interrupted,
            "{status:?}"
        );
        assert!(
            !recovered[0].auto_resume_permitted,
            "{status:?}: a worker's turn must not resume in the shell"
        );
    }
}

/// Spec 57 correction C12. The shell runs the sweep on the first
/// `GET /api/recovery`, which can come after it has started a worker. A live
/// worker's tasks are running, not left by a crash: they must not be audited as
/// recovered, charged a lost model call, or have their approval reattached (and
/// here, failed for want of a proposal) by the shell. Once the worker is gone
/// the same session is classified as any other.
#[test]
fn a_live_worker_session_is_not_recovered() {
    let fixture = fixture("live-worker");
    record_worker(&fixture);
    let running = task_left_in(&fixture, TaskStatus::PreparingContext, None);
    let _model_call = fixture
        .store
        .start_action_with_estimate(&running, "model_call", "m", false, Some(1200))
        .unwrap();
    let waiting = task_left_in(&fixture, TaskStatus::WaitingForApproval, None);
    // This test process stands in for the worker: a live pid the shell
    // registered for the session.
    let registry = ProcessRegistry::open(&fixture.data_dir).unwrap();
    let registration = registry
        .register(ProcessKind::Worker, &fixture.session_id, std::process::id())
        .unwrap();

    let recovered = classify_session(&fixture.store, &fixture.audit, &fixture.session_id).unwrap();
    let reattached = reattach(&fixture);

    assert!(recovered.is_empty(), "{recovered:?}");
    assert!(reattached.is_empty(), "{reattached:?}");
    let audit = audit_log_text(&fixture);
    assert!(!audit.contains("task_recovered"), "{audit}");
    assert!(
        !audit.contains("task_usage_recorded_for_lost_call"),
        "{audit}"
    );
    let statuses = fixture
        .store
        .read_task_statuses(&fixture.session_id)
        .unwrap();
    assert_eq!(
        statuses.get(&waiting.id).map(String::as_str),
        Some("waiting_for_approval")
    );

    // The worker exits: its entry goes with it, and #17 takes over.
    drop(registration);
    let recovered = classify_session(&fixture.store, &fixture.audit, &fixture.session_id).unwrap();
    assert_eq!(recovered.len(), 1, "{recovered:?}");
    assert_eq!(recovered[0].task_id, running.id);
    assert!(!recovered[0].auto_resume_permitted);
    assert!(audit_log_text(&fixture).contains("task_recovered"));
}

/// A worker session is skipped only for a live worker of its own: a worker
/// entry for another session, another kind of entry, or a stale entry whose pid
/// no longer names a live process does not shield it.
#[test]
fn only_a_live_worker_for_this_session_skips_recovery() {
    let fixture = fixture("other-worker");
    record_worker(&fixture);
    task_left_in(&fixture, TaskStatus::PreparingContext, None);
    // Live pids, but the wrong session or the wrong kind; then a worker entry
    // for this session whose pid names no process, as a worker that died
    // without removing its entry leaves behind.
    let me = ProcessIdentity::of(std::process::id()).unwrap();
    let processes = fixture.data_dir.join("processes");
    fs::create_dir_all(&processes).unwrap();
    for (name, pid, start, kind, session) in [
        ("other", me.pid, me.start_time_us, "worker", "ses_other"),
        (
            "command",
            me.pid,
            me.start_time_us,
            "command",
            fixture.session_id.as_str(),
        ),
        ("stale", 9_999_999, 1, "worker", fixture.session_id.as_str()),
    ] {
        fs::write(
            processes.join(format!("{name}.json")),
            format!(
                r#"{{"pid":{pid},"startTimeUs":{start},"pgid":{pid},"kind":"{kind}","sessionId":"{session}","registeredAtMs":1,"ownerPid":1,"ownerStartTimeUs":1}}"#
            ),
        )
        .unwrap();
    }

    let recovered = classify_session(&fixture.store, &fixture.audit, &fixture.session_id).unwrap();

    assert_eq!(recovered.len(), 1, "{recovered:?}");
}

fn record_worker(fixture: &Fixture) {
    fixture
        .store
        .record_worker_spawned(
            &fixture.session_id,
            &WorkerRecord {
                parent_session_id: None,
                parent_task_id: None,
                inherited_protected_paths: Vec::new(),
                source_repository: PathBuf::from("/code/app"),
                worktree_path: PathBuf::from("/code/app/.damaian/worktrees/w"),
                branch: "damaian/w".to_string(),
                base_commit: "0123456".to_string(),
                included_uncommitted: false,
                git_commands: Vec::new(),
            },
        )
        .unwrap();
}

fn reattach(fixture: &Fixture) -> Vec<workspace_engine::ReattachedApproval> {
    workspace_engine::reattach_pending_approvals(
        &fixture.store,
        &fixture.audit,
        &workspace_engine::CommandStore::new(&fixture.data_dir),
        &workspace_engine::PatchStore::new(&fixture.data_dir),
        &workspace_engine::PausedTurns::new(&fixture.data_dir),
        &fixture.session_id,
    )
    .unwrap()
}

/// A task left waiting on a question, as `chat.rs` leaves it: the question and
/// its options are in the log, and the status event carries the question link.
/// When `answer` is set the answer event is written too, which is the state a
/// crash between recording the answer and resuming the turn leaves behind.
fn task_awaiting_answer(
    fixture: &Fixture,
    answer: Option<(&str, usize)>,
) -> (Task, PendingQuestionRef) {
    let task = fixture
        .store
        .create_task(&fixture.session_id, "ask before choosing", "mock", "m")
        .unwrap();
    let question = PendingQuestionRef::new();
    fixture
        .store
        .record_question_asked(
            &fixture.session_id,
            &task.id,
            &question,
            &AskUserInput {
                question: "Did you mean the CLI or the shell?".to_string(),
                options: vec!["The CLI".to_string(), "The shell".to_string()],
                allow_free_text: false,
            },
        )
        .unwrap();
    if let Some((answer, selected_option)) = answer {
        fixture
            .store
            .record_question_answered(
                &fixture.session_id,
                question.question_id(),
                answer,
                Some(selected_option),
            )
            .unwrap();
    }
    fixture.store.await_answer(&task, &question).unwrap();
    (task, question)
}

/// §5.4 rule 2, first half.
#[test]
fn a_dangling_read_only_action_classifies_as_interrupted_and_may_resume() {
    let fixture = fixture("interrupted-readonly");
    task_left_in(
        &fixture,
        TaskStatus::PreparingContext,
        Some(("read_file", false)),
    );

    let recovered = classify_session(&fixture.store, &fixture.audit, &fixture.session_id).unwrap();

    assert_eq!(recovered[0].classification, TaskStatus::Interrupted);
    assert!(
        recovered[0].auto_resume_permitted,
        "requirement 6: read-only work resumes automatically"
    );
}

/// §5.4 rule 2, second half.
#[test]
fn a_non_terminal_task_with_no_dangling_action_classifies_as_interrupted() {
    let fixture = fixture("interrupted-nodangling");
    task_left_in(&fixture, TaskStatus::PreparingContext, None);

    let recovered = classify_session(&fixture.store, &fixture.audit, &fixture.session_id).unwrap();

    assert_eq!(recovered[0].classification, TaskStatus::Interrupted);
    assert!(recovered[0].dangling.is_none());
    assert!(recovered[0].auto_resume_permitted);
}

#[test]
fn a_terminal_task_is_not_recovered_at_all() {
    let fixture = fixture("terminal");
    for status in [
        TaskStatus::Complete,
        TaskStatus::Failed,
        TaskStatus::Cancelled,
        TaskStatus::ToolBudgetExhausted,
    ] {
        task_left_in(&fixture, status, None);
    }

    let recovered = classify_session(&fixture.store, &fixture.audit, &fixture.session_id).unwrap();

    assert!(
        recovered.is_empty(),
        "nothing further happens to a terminal task, got {recovered:?}"
    );
}

/// §5.4 rule 3: a task awaiting a human was not interrupted mid-action. It
/// keeps its status, and its proposal is reattached by Task 7 rather than being
/// reported as a crash.
#[test]
fn a_task_waiting_for_approval_is_not_treated_as_a_crash() {
    let fixture = fixture("waiting");
    task_left_in(&fixture, TaskStatus::WaitingForApproval, None);

    let recovered = classify_session(&fixture.store, &fixture.audit, &fixture.session_id).unwrap();

    assert!(recovered.is_empty());
}

/// The backstop the plan did not specify. The marker is the primary signal, but
/// a task left in `running_tool` with **no marker at all** is not evidence of
/// safety — it is absence of evidence. Auto-resuming it could repeat a command.
#[test]
fn a_side_effecting_status_with_no_marker_is_still_not_auto_resumed() {
    let fixture = fixture("status-backstop");
    task_left_in(&fixture, TaskStatus::RunningTool, None);

    let recovered = classify_session(&fixture.store, &fixture.audit, &fixture.session_id).unwrap();

    assert_eq!(
        recovered[0].classification,
        TaskStatus::Interrupted,
        "with no dangling marker, rule 2 applies"
    );
    assert!(
        !recovered[0].auto_resume_permitted,
        "but the status alone says a command may have been running, and absence \
         of a marker does not prove it was not"
    );
}

/// §5.6: a legacy `running` task classifies as `interrupted`, but must never be
/// auto-resumed — it carries exactly the information this spec exists to
/// eliminate: something was in flight and nothing recorded what.
#[test]
fn a_legacy_running_task_classifies_as_interrupted_but_is_never_auto_resumed() {
    let fixture = fixture("legacy-running");
    let task = fixture
        .store
        .create_task(&fixture.session_id, "legacy", "mock", "m")
        .unwrap();
    // Written the way the previous version wrote it.
    let log = fixture
        .data_dir
        .join("sessions")
        .join(format!("{}.jsonl", fixture.session_id));
    let mut content = fs::read_to_string(&log).unwrap();
    content.push_str(&format!(
        "{{\"eventId\":\"evt_legacy\",\"seq\":900,\"timestampMs\":1,\
          \"eventType\":\"task_status_updated\",\"payload\":{{\"id\":\"{}\",\
          \"sessionId\":\"{}\",\"status\":\"running\"}}}}\n",
        task.id, fixture.session_id
    ));
    fs::write(&log, content).unwrap();

    let recovered = classify_session(&fixture.store, &fixture.audit, &fixture.session_id).unwrap();

    assert_eq!(recovered[0].previous_status, "running");
    assert_eq!(recovered[0].classification, TaskStatus::Interrupted);
    assert!(
        !recovered[0].auto_resume_permitted,
        "nothing recorded what a legacy `running` task was doing, so resumable \
         cannot be concluded from it"
    );
}

/// §5.4: the classification carries the evidence, so spec 45 can say "a patch
/// application was in progress" without re-deriving anything.
#[test]
fn the_classification_records_the_dangling_action_and_its_seq() {
    let fixture = fixture("evidence");
    task_left_in(
        &fixture,
        TaskStatus::ApplyingPatch,
        Some(("apply_patch", true)),
    );

    let recovered = classify_session(&fixture.store, &fixture.audit, &fixture.session_id).unwrap();
    let dangling = recovered[0]
        .dangling
        .as_ref()
        .expect("the evidence must be carried");

    assert_eq!(dangling.action, "apply_patch");
    assert_eq!(dangling.reference, "ref_1");
    assert!(dangling.side_effecting);
    assert!(
        dangling.seq > 0,
        "the evidence names where in the log it is"
    );
}

/// Requirement 10.
#[test]
fn every_classification_is_audited_with_its_evidence() {
    let fixture = fixture("audited");
    task_left_in(
        &fixture,
        TaskStatus::ApplyingPatch,
        Some(("apply_patch", true)),
    );

    classify_session(&fixture.store, &fixture.audit, &fixture.session_id).unwrap();

    let log = audit_log_text(&fixture);
    assert!(log.contains("task_recovered"), "the decision is recorded");
    assert!(
        log.contains("unknown_external_outcome"),
        "with its classification"
    );
    assert!(log.contains("apply_patch"), "and the evidence for it");
    assert!(
        log.contains("\"autoResumePermitted\":\"false\"") || log.contains("autoResumePermitted"),
        "and whether resuming is allowed, got: {log}"
    );
}

/// The audit deferred from Task 1: a torn tail is evidence of the crash being
/// classified, so the classifier records it rather than swallowing it.
#[test]
fn a_torn_log_tail_is_audited_during_classification() {
    let fixture = fixture("torn-audit");
    task_left_in(&fixture, TaskStatus::PreparingContext, None);
    let log = fixture
        .data_dir
        .join("sessions")
        .join(format!("{}.jsonl", fixture.session_id));
    let mut content = fs::read_to_string(&log).unwrap();
    content.push_str("{\"eventId\":\"evt_torn\",\"eventType\":\"task_stat");
    fs::write(&log, content).unwrap();

    classify_session(&fixture.store, &fixture.audit, &fixture.session_id).unwrap();

    assert!(
        audit_log_text(&fixture).contains("session_log_truncated_tail"),
        "a discarded line must be audited, not swallowed"
    );
}

/// §5.5: a pending approval survives restart with the proposal it refers to.
#[test]
fn a_pending_approval_survives_restart_with_its_proposal() {
    let fixture = fixture("reattach-ok");
    let commands = workspace_engine::CommandStore::new(&fixture.data_dir);
    let patches = workspace_engine::PatchStore::new(&fixture.data_dir);

    let patch = workspace_engine::ProposedPatch {
        id: "patch_pending".to_string(),
        session_id: fixture.session_id.clone(),
        origin_session_id: String::new(),
        task_id: Some("task_x".to_string()),
        summary: "waiting".to_string(),
        status: "pending".to_string(),
        created_at_ms: 1,
        files: Vec::new(),
        repair_scope: None,
    };
    patches.save(&patch).unwrap();

    let task = fixture
        .store
        .create_task(&fixture.session_id, "edit", "mock", "m")
        .unwrap();
    fixture
        .store
        .await_approval(
            &task,
            &workspace_engine::PendingApprovalRef {
                kind: "patch".to_string(),
                proposal_id: patch.id.clone(),
            },
        )
        .unwrap();

    // A fresh store, as after a restart.
    let restarted = SessionStore::new(&fixture.data_dir);
    let reattached = workspace_engine::reattach_pending_approvals(
        &restarted,
        &fixture.audit,
        &commands,
        &patches,
        &workspace_engine::PausedTurns::new(&fixture.data_dir),
        &fixture.session_id,
    )
    .unwrap();

    assert_eq!(reattached.len(), 1);
    match &reattached[0] {
        workspace_engine::ReattachedApproval::Patch { task_id, patch } => {
            assert_eq!(task_id, &task.id);
            assert_eq!(patch.id, "patch_pending");
        }
        other => panic!("expected the patch to be reattached, got {other:?}"),
    }
}

/// Spec 93: a patch whose every file the log already decided is not offered
/// again. Its task still says it waits, but there is nothing to review, and a
/// reset can make the patch look applicable once more.
#[test]
fn a_patch_the_log_already_decided_is_not_reattached() {
    let fixture = fixture("reattach-decided");
    let commands = workspace_engine::CommandStore::new(&fixture.data_dir);
    let patches = workspace_engine::PatchStore::new(&fixture.data_dir);
    let task = fixture
        .store
        .create_task(&fixture.session_id, "edit", "mock", "m")
        .unwrap();
    let patch = workspace_engine::ProposedPatch {
        id: "patch_decided".to_string(),
        session_id: fixture.session_id.clone(),
        origin_session_id: String::new(),
        task_id: Some(task.id.clone()),
        summary: "already applied".to_string(),
        status: "pending".to_string(),
        created_at_ms: 1,
        repair_scope: None,
        files: vec![workspace_engine::ProposedFilePatch {
            path: "a.txt".to_string(),
            status: "modified".to_string(),
            base_hash: None,
            new_hash: String::new(),
            diff: String::new(),
            hunks: Vec::new(),
            new_content: "new\n".to_string(),
        }],
    };
    patches.save(&patch).unwrap();
    fixture
        .store
        .await_approval(
            &task,
            &workspace_engine::PendingApprovalRef {
                kind: "patch".to_string(),
                proposal_id: patch.id.clone(),
            },
        )
        .unwrap();
    fixture
        .store
        .append_patch_file_decision(
            &fixture.session_id,
            &workspace_engine::PatchFileDecision {
                task_id: task.id.clone(),
                patch_id: patch.id.clone(),
                paths: vec!["a.txt".to_string()],
                applied: true,
                applied_hashes: Default::default(),
                accepted_hunks: Default::default(),
                automatic: false,
            },
        )
        .unwrap();

    let reattached = workspace_engine::reattach_pending_approvals(
        &SessionStore::new(&fixture.data_dir),
        &fixture.audit,
        &commands,
        &patches,
        &workspace_engine::PausedTurns::new(&fixture.data_dir),
        &fixture.session_id,
    )
    .unwrap();

    assert!(reattached.is_empty(), "{reattached:?}");
}

/// §5.5: never an approval card reconstructed from partial data — the user
/// would be approving a command Damaian is guessing at. The task fails instead.
#[test]
fn a_missing_proposal_file_fails_the_task_with_a_reason() {
    let fixture = fixture("reattach-missing");
    let commands = workspace_engine::CommandStore::new(&fixture.data_dir);
    let patches = workspace_engine::PatchStore::new(&fixture.data_dir);

    let task = fixture
        .store
        .create_task(&fixture.session_id, "edit", "mock", "m")
        .unwrap();
    fixture
        .store
        .await_approval(
            &task,
            &workspace_engine::PendingApprovalRef {
                kind: "patch".to_string(),
                proposal_id: "patch_vanished".to_string(),
            },
        )
        .unwrap();

    let reattached = workspace_engine::reattach_pending_approvals(
        &fixture.store,
        &fixture.audit,
        &commands,
        &patches,
        &workspace_engine::PausedTurns::new(&fixture.data_dir),
        &fixture.session_id,
    )
    .unwrap();

    match &reattached[0] {
        workspace_engine::ReattachedApproval::Unavailable { task_id, reason } => {
            assert_eq!(task_id, &task.id);
            assert!(
                reason.contains("patch_vanished"),
                "the reason must name what is missing, got: {reason}"
            );
        }
        other => panic!("expected Unavailable, got {other:?}"),
    }

    assert_eq!(
        fixture
            .store
            .read_task_statuses(&fixture.session_id)
            .unwrap()
            .get(&task.id)
            .map(String::as_str),
        Some("failed"),
        "the task must be failed, not left waiting on something that is gone"
    );
    assert!(audit_log_text(&fixture).contains("pending_approval_unavailable"));
}

/// A corrupt file must fail the same way as a missing one: the alternative is
/// presenting a card built from whatever happened to parse.
#[test]
fn a_corrupt_proposal_file_fails_the_task_rather_than_reconstructing_a_card() {
    let fixture = fixture("reattach-corrupt");
    let commands = workspace_engine::CommandStore::new(&fixture.data_dir);
    let patches = workspace_engine::PatchStore::new(&fixture.data_dir);

    let pending = fixture.data_dir.join("patches").join("pending");
    fs::create_dir_all(&pending).unwrap();
    fs::write(
        pending.join("patch_corrupt.dpatch"),
        "DAMAIAN_STORED_PATCH_V2\nPATCH_ID 7\ntrunca",
    )
    .unwrap();

    let task = fixture
        .store
        .create_task(&fixture.session_id, "edit", "mock", "m")
        .unwrap();
    fixture
        .store
        .await_approval(
            &task,
            &workspace_engine::PendingApprovalRef {
                kind: "patch".to_string(),
                proposal_id: "patch_corrupt".to_string(),
            },
        )
        .unwrap();

    let reattached = workspace_engine::reattach_pending_approvals(
        &fixture.store,
        &fixture.audit,
        &commands,
        &patches,
        &workspace_engine::PausedTurns::new(&fixture.data_dir),
        &fixture.session_id,
    )
    .unwrap();

    assert!(
        matches!(
            reattached[0],
            workspace_engine::ReattachedApproval::Unavailable { .. }
        ),
        "a corrupt proposal must not become a card, got {:?}",
        reattached[0]
    );
}

/// A task whose approval was recorded by a version that did not store the link
/// has nothing to reattach and nothing to guess from, so it fails too.
#[test]
fn a_task_awaiting_approval_with_no_recorded_link_fails() {
    let fixture = fixture("reattach-nolink");
    let commands = workspace_engine::CommandStore::new(&fixture.data_dir);
    let patches = workspace_engine::PatchStore::new(&fixture.data_dir);
    task_left_in(&fixture, TaskStatus::WaitingForApproval, None);

    let reattached = workspace_engine::reattach_pending_approvals(
        &fixture.store,
        &fixture.audit,
        &commands,
        &patches,
        &workspace_engine::PausedTurns::new(&fixture.data_dir),
        &fixture.session_id,
    )
    .unwrap();

    match &reattached[0] {
        workspace_engine::ReattachedApproval::Unavailable { reason, .. } => {
            assert!(reason.contains("no pending proposal"), "got: {reason}");
        }
        other => panic!("expected Unavailable, got {other:?}"),
    }
}

/// Spec 126 Task 5: a terminal-read pause reattaches with the count and the
/// named commands' start times only. The paused turn holds no command text or
/// output; recovery hands the shell the facts it needs to rebuild the card
/// from the terminal's own memory.
#[test]
fn a_paused_terminal_read_reattaches_with_count_and_start_times_only() {
    let fixture = fixture("terminal-read-reattach");
    let task = fixture
        .store
        .create_task(&fixture.session_id, "check the output", "mock", "m")
        .unwrap();
    let pending = fixture.data_dir.join("chat").join("pending");
    fs::create_dir_all(&pending).unwrap();
    fs::write(
        pending.join("termread_1.json"),
        r#"{"proposal_id":"termread_1","terminal_read":{"count":2,"started_at_ms":[1000,3000]}}"#,
    )
    .unwrap();
    fixture
        .store
        .await_approval(
            &task,
            &workspace_engine::PendingApprovalRef {
                kind: "terminal_read".to_string(),
                proposal_id: "termread_1".to_string(),
            },
        )
        .unwrap();

    let reattached = reattach(&fixture);

    match &reattached[0] {
        workspace_engine::ReattachedApproval::TerminalRead {
            task_id,
            proposal_id,
            count,
            started_at_ms,
        } => {
            assert_eq!(task_id, &task.id);
            assert_eq!(proposal_id, "termread_1");
            assert_eq!(*count, 2);
            assert_eq!(started_at_ms, &vec![1000_u128, 3000]);
        }
        other => panic!("a terminal-read pause should be reattached, got {other:?}"),
    }
    let reattached = workspace_engine::read_pending_approval(
        &fixture.store,
        &workspace_engine::CommandStore::new(&fixture.data_dir),
        &workspace_engine::PatchStore::new(&fixture.data_dir),
        &workspace_engine::PausedTurns::new(&fixture.data_dir),
        &fixture.session_id,
        &task.id,
    )
    .unwrap()
    .expect("a reload reads the same pause");
    assert!(matches!(
        reattached,
        workspace_engine::ReattachedApproval::TerminalRead { .. }
    ));
}

/// A task paused for a round-budget stop, with — unless `paused_turn_survives`
/// is false — the paused turn on disk where `PendingCommandStore` writes it.
/// The file is written by hand as loose JSON because `PendingChatTurn` is
/// private: `PausedTurns` reads it as loose JSON, so the field names are the
/// contract (spec 61 §5.5).
fn task_awaiting_round_budget(
    fixture: &Fixture,
    proposal_id: &str,
    rounds_used: u32,
    rounds_granted: u32,
    paused_turn_survives: bool,
) -> Task {
    let task = fixture
        .store
        .create_task(&fixture.session_id, "look at the source", "mock", "m")
        .unwrap();
    if paused_turn_survives {
        let pending = fixture.data_dir.join("chat").join("pending");
        fs::create_dir_all(&pending).unwrap();
        fs::write(
            pending.join(format!("{proposal_id}.json")),
            format!(
                r#"{{"proposal_id":"{proposal_id}","round_budget":{{"rounds_used":{rounds_used},"rounds_granted":{rounds_granted}}}}}"#
            ),
        )
        .unwrap();
    }
    fixture
        .store
        .await_approval(
            &task,
            &workspace_engine::PendingApprovalRef {
                kind: "round_budget".to_string(),
                proposal_id: proposal_id.to_string(),
            },
        )
        .unwrap();
    task
}

/// §5.5 / requirement 6: a turn paused at its round budget survives a restart
/// with the rounds it had used and been granted, so the same pause can still be
/// continued or answered.
#[test]
fn a_paused_round_budget_reattaches_after_a_restart() {
    let fixture = fixture("round-budget-reattach");
    let task = task_awaiting_round_budget(&fixture, "rb_1", 8, 16, true);

    let reattached = reattach(&fixture);

    match &reattached[0] {
        workspace_engine::ReattachedApproval::RoundBudget {
            task_id,
            proposal_id,
            rounds_used,
            rounds_granted,
        } => {
            assert_eq!(task_id, &task.id);
            assert_eq!(proposal_id, "rb_1");
            assert_eq!(*rounds_used, 8);
            assert_eq!(*rounds_granted, 16);
        }
        other => panic!("a round-budget pause should be reattached, got {other:?}"),
    }
    // Still the user's to answer; failing it would be the dead-card bug.
    assert_eq!(
        fixture
            .store
            .read_task_statuses(&fixture.session_id)
            .unwrap()
            .get(&task.id)
            .map(String::as_str),
        Some("waiting_for_approval")
    );
}

/// The half that keeps §5.5's rule: a round-budget pause whose paused turn is
/// gone cannot be resumed, so presenting it would give the user buttons that
/// have nothing to continue. That fails the task, with the reason said out loud.
#[test]
fn a_missing_round_budget_file_fails_the_task() {
    let fixture = fixture("round-budget-orphan");
    let task = task_awaiting_round_budget(&fixture, "rb_2", 8, 0, false);

    let reattached = reattach(&fixture);

    match &reattached[0] {
        workspace_engine::ReattachedApproval::Unavailable { task_id, reason } => {
            assert_eq!(task_id, &task.id);
            assert!(
                reason.contains("round-budget"),
                "the reason must name the kind, got: {reason}"
            );
        }
        other => panic!("expected Unavailable, got {other:?}"),
    }
    assert_eq!(
        fixture
            .store
            .read_task_statuses(&fixture.session_id)
            .unwrap()
            .get(&task.id)
            .map(String::as_str),
        Some("failed"),
        "the task must be failed, not left waiting on something that is gone"
    );
    assert!(audit_log_text(&fixture).contains("pending_approval_unavailable"));
}

/// The `round_budget` arm must not swallow a kind it does not recognise: the
/// `Some(PendingApprovalRef { kind, .. })` fallback still fails unknown kinds
/// rather than guessing what they were.
#[test]
fn an_unknown_round_budget_kind_is_not_reattached() {
    let fixture = fixture("unknown-kind");
    let task = fixture
        .store
        .create_task(&fixture.session_id, "do the thing", "mock", "m")
        .unwrap();
    fixture
        .store
        .await_approval(
            &task,
            &workspace_engine::PendingApprovalRef {
                kind: "something_else".to_string(),
                proposal_id: "whatever".to_string(),
            },
        )
        .unwrap();

    let reattached = reattach(&fixture);

    match &reattached[0] {
        workspace_engine::ReattachedApproval::Unavailable { task_id, reason } => {
            assert_eq!(task_id, &task.id);
            assert!(
                reason.contains("unknown pending approval kind"),
                "got: {reason}"
            );
        }
        other => panic!("an unknown kind must not be reattached, got {other:?}"),
    }
}

fn classify_one(fixture: &Fixture) -> workspace_engine::RecoveredTask {
    classify_session(&fixture.store, &fixture.audit, &fixture.session_id)
        .unwrap()
        .into_iter()
        .next()
        .expect("one recovered task")
}

fn status_of(fixture: &Fixture, task_id: &str) -> Option<String> {
    fixture
        .store
        .read_task_statuses(&fixture.session_id)
        .unwrap()
        .get(task_id)
        .cloned()
}

/// Requirement 5's enforcement point. Spec 45 will present this from a webview,
/// and a guarantee that lives only in a webview is not a guarantee — so the
/// refusal is here, where a caller cannot widen it.
#[test]
fn resume_is_refused_for_a_task_whose_outcome_is_unknown() {
    let fixture = fixture("resume-refused");
    task_left_in(
        &fixture,
        TaskStatus::ApplyingPatch,
        Some(("apply_patch", true)),
    );
    let recovered = classify_one(&fixture);
    assert_eq!(recovered.classification, TaskStatus::UnknownExternalOutcome);

    let error = workspace_engine::resume(&fixture.store, &fixture.audit, &recovered)
        .expect_err("resuming an unknown-outcome task must be refused");

    let text = format!("{error:?}");
    assert!(
        text.contains("apply_patch"),
        "the refusal must name the action, got: {text}"
    );
    assert!(text.contains("unknown"), "and say why, got: {text}");
    assert!(
        audit_log_text(&fixture).contains("\"outcome\":\"refused\""),
        "the refusal itself is auditable"
    );
}

#[test]
fn resume_is_permitted_for_an_interrupted_read_only_task() {
    let fixture = fixture("resume-ok");
    let task = task_left_in(
        &fixture,
        TaskStatus::PreparingContext,
        Some(("read_file", false)),
    );
    let recovered = classify_one(&fixture);

    workspace_engine::resume(&fixture.store, &fixture.audit, &recovered)
        .expect("read-only work may resume");

    assert_eq!(
        status_of(&fixture, &task.id).as_deref(),
        Some("preparing_context")
    );
}

/// `auto_resume_permitted` and "a human may choose Resume" are different
/// questions, and this is the case that separates them: a legacy `running` task
/// is never resumed *automatically*, because nothing recorded what it was
/// doing — but requirement 5 forbids repeating an unknown outcome
/// automatically, and an informed human decision is not automatic.
#[test]
fn a_human_may_resume_a_task_that_auto_resume_declined() {
    let fixture = fixture("resume-human");
    task_left_in(&fixture, TaskStatus::RunningTool, None);
    let recovered = classify_one(&fixture);

    assert!(
        !recovered.auto_resume_permitted,
        "no marker means Damaian must not continue on its own"
    );
    assert!(
        workspace_engine::resume_allowed(&recovered),
        "but the classification is `interrupted`, so a human may still choose it"
    );
    workspace_engine::resume(&fixture.store, &fixture.audit, &recovered).expect("allowed");
}

#[test]
fn mark_failed_is_terminal_and_notes_the_unknown_outcome() {
    let fixture = fixture("mark-failed");
    let task = task_left_in(
        &fixture,
        TaskStatus::RunningTool,
        Some(("run_command", true)),
    );
    let recovered = classify_one(&fixture);

    workspace_engine::mark_failed(&fixture.store, &fixture.audit, &recovered).unwrap();

    assert_eq!(status_of(&fixture, &task.id).as_deref(), Some("failed"));
    assert!(
        TaskStatus::parse("failed").unwrap().is_terminal(),
        "and `failed` is terminal, so the classifier will not pick it up again"
    );
    let log = audit_log_text(&fixture);
    assert!(log.contains("mark_failed"));
    assert!(
        log.contains("outcome is unknown"),
        "the note must say the outcome was unknown, got: {log}"
    );
}

#[test]
fn abandon_is_terminal_and_does_not_retry_the_turn() {
    let fixture = fixture("abandon");
    let task = task_left_in(
        &fixture,
        TaskStatus::ApplyingPatch,
        Some(("apply_patch", true)),
    );
    let recovered = classify_one(&fixture);

    workspace_engine::abandon(&fixture.store, &fixture.audit, &recovered).unwrap();

    assert_eq!(status_of(&fixture, &task.id).as_deref(), Some("cancelled"));
    // Re-classifying finds nothing: the task is closed, not queued for a retry.
    let again = classify_session(&fixture.store, &fixture.audit, &fixture.session_id).unwrap();
    assert!(again.is_empty(), "an abandoned task is not picked up again");
}

/// Requirement 10.
#[test]
fn every_recovery_decision_is_audited_with_its_evidence() {
    let fixture = fixture("decision-audit");
    task_left_in(
        &fixture,
        TaskStatus::ApplyingPatch,
        Some(("apply_patch", true)),
    );
    let recovered = classify_one(&fixture);

    let _ = workspace_engine::resume(&fixture.store, &fixture.audit, &recovered);
    workspace_engine::mark_failed(&fixture.store, &fixture.audit, &recovered).unwrap();

    let log = audit_log_text(&fixture);
    assert!(log.contains("task_recovery_decision"));
    assert!(
        log.contains("unknown_external_outcome"),
        "the classification"
    );
    assert!(log.contains("apply_patch"), "and the evidence it rested on");
}

/// The legacy fixture, whose shape was verified against 30 real session logs
/// from the released version before it was written: no `seq` on any line (777
/// of 828 real events lack it), `task_status_updated` payloads carrying the
/// flattened task fields, and one event using the `{"task":…,"error":…}` wrapper
/// that an error path produces.
fn legacy_session(fixture: &Fixture) -> &'static str {
    let sessions = fixture.data_dir.join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    fs::copy(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/legacy_session.jsonl"
        ),
        sessions.join("session_legacy_fixture.jsonl"),
    )
    .unwrap();
    "session_legacy_fixture"
}

/// Requirement 10: a session written by the current released version loads
/// after the upgrade with no data loss.
#[test]
fn a_session_written_before_this_change_loads_with_no_data_loss() {
    let fixture = fixture("legacy-load");
    let session_id = legacy_session(&fixture);

    let messages = fixture.store.read_messages(session_id).unwrap();
    assert_eq!(messages.len(), 2, "both messages must survive");
    assert_eq!(messages[0].content, "explain the upload client");
    assert_eq!(messages[1].content, "It lives in src/upload.rs.");

    let statuses = fixture.store.read_task_statuses(session_id).unwrap();
    assert_eq!(statuses.len(), 4, "all four tasks must replay");
    assert_eq!(
        statuses.get("task_legacy_done").map(String::as_str),
        Some("complete")
    );
    assert_eq!(
        statuses.get("task_legacy_running").map(String::as_str),
        Some("running")
    );
    assert_eq!(
        statuses.get("task_legacy_waiting").map(String::as_str),
        Some("waiting_for_approval")
    );
    // The wrapped `{"task":…,"error":…}` form must read the same as the flat one.
    assert_eq!(
        statuses.get("task_legacy_errored").map(String::as_str),
        Some("failed")
    );

    // Events with no `seq` are numbered by line order, so the newest is 11.
    assert_eq!(fixture.store.latest_event_seq(session_id).unwrap(), 11);
    assert_eq!(
        fixture.store.unreadable_event_count(session_id).unwrap(),
        0,
        "a legacy log is fully readable, not partially discarded"
    );
}

/// §5.6: a legacy `running` task classifies as `interrupted`.
#[test]
fn a_legacy_session_classifies_its_running_task_as_interrupted() {
    let fixture = fixture("legacy-classify");
    let session_id = legacy_session(&fixture);

    let recovered = classify_session(&fixture.store, &fixture.audit, session_id).unwrap();

    // `complete` and `failed` are terminal; `waiting_for_approval` is rule 3's
    // job, not a crash. Only the `running` task is recovered.
    assert_eq!(
        recovered
            .iter()
            .map(|task| task.task_id.as_str())
            .collect::<Vec<_>>(),
        vec!["task_legacy_running"]
    );
    assert_eq!(recovered[0].classification, TaskStatus::Interrupted);
    assert_eq!(recovered[0].previous_status, "running");
    assert!(
        !recovered[0].auto_resume_permitted,
        "nothing recorded what it was doing"
    );
}

/// The upgrade consequence, asserted rather than left to be discovered: a task
/// left awaiting approval by the previous version has no recorded link, so it
/// is failed with a reason. The proposal files themselves are untouched.
#[test]
fn a_legacy_task_awaiting_approval_is_failed_because_no_link_was_recorded() {
    let fixture = fixture("legacy-approval");
    let session_id = legacy_session(&fixture);
    let commands = workspace_engine::CommandStore::new(&fixture.data_dir);
    let patches = workspace_engine::PatchStore::new(&fixture.data_dir);

    let reattached = workspace_engine::reattach_pending_approvals(
        &fixture.store,
        &fixture.audit,
        &commands,
        &patches,
        &workspace_engine::PausedTurns::new(&fixture.data_dir),
        session_id,
    )
    .unwrap();

    assert_eq!(reattached.len(), 1);
    match &reattached[0] {
        workspace_engine::ReattachedApproval::Unavailable { task_id, reason } => {
            assert_eq!(task_id, "task_legacy_waiting");
            assert!(reason.contains("no pending proposal"), "got: {reason}");
        }
        other => panic!("expected Unavailable, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Questions (spec 50 Task 5)
//
// A task waiting on a question is `WaitingForApproval`, so it is not a crash —
// but recovery is what puts the question card back. A question is not an
// approval, and an answered one is never asked again.
// ---------------------------------------------------------------------------

/// Requirement 4's first half: a crash while the question is open reattaches the
/// question with the text and options it was asked with, and no answer.
#[test]
fn a_question_open_at_a_crash_is_reattached_unanswered() {
    let fixture = fixture("question-open");
    let (task, question) = task_awaiting_answer(&fixture, None);

    let reattached = reattach(&fixture);

    match &reattached[0] {
        ReattachedApproval::Question {
            task_id,
            question_id,
            question: text,
            options,
            allow_free_text,
            answered,
        } => {
            assert_eq!(task_id, &task.id);
            assert_eq!(question_id, question.question_id());
            assert_eq!(text, "Did you mean the CLI or the shell?");
            assert_eq!(
                options,
                &vec!["The CLI".to_string(), "The shell".to_string()]
            );
            assert!(!allow_free_text);
            assert_eq!(answered, &None, "nothing has answered it yet");
        }
        other => panic!("an open question should be reattached, got {other:?}"),
    }
    // Still the user's to answer. Failing it was the bug Task 5 exists to fix.
    assert_eq!(
        status_of(&fixture, &task.id).as_deref(),
        Some("waiting_for_approval")
    );
    // The reattached record carries no proposal id, so no route that needs one
    // can be reached from it.
    assert!(
        !audit_log_text(&fixture).contains("pending_approval_unavailable"),
        "an open question is recoverable"
    );
}

/// Requirement 4's second half: an answer recorded before the crash is carried
/// on the reattached record, and the store refuses a second, so the resumed turn
/// cannot replace it or ask again. Resuming with the recorded answer is asserted
/// by `clarification.rs::an_answered_question_resumes_with_the_recorded_answer_and_is_not_asked_again`,
/// which models this same crash window.
#[test]
fn a_question_answered_before_a_crash_is_not_asked_again() {
    let fixture = fixture("question-answered");
    let (task, question) = task_awaiting_answer(&fixture, Some(("The CLI", 0)));

    let reattached = reattach(&fixture);

    match &reattached[0] {
        ReattachedApproval::Question {
            task_id,
            question_id,
            answered,
            ..
        } => {
            assert_eq!(task_id, &task.id);
            assert_eq!(question_id, question.question_id());
            assert_eq!(
                answered,
                &Some(("The CLI".to_string(), Some(0))),
                "the record carries the answer the crash left behind"
            );
        }
        other => panic!("an answered question should still be reattached, got {other:?}"),
    }
    assert_eq!(
        fixture
            .store
            .question_state(&fixture.session_id, question.question_id())
            .unwrap()
            .and_then(|state| state.answer),
        Some(("The CLI".to_string(), Some(0)))
    );
    // A second answer is refused at the store, which is what "never re-asks"
    // rests on when a stale card is presented again.
    let error = fixture
        .store
        .record_question_answered(
            &fixture.session_id,
            question.question_id(),
            "The shell",
            Some(1),
        )
        .expect_err("an answered question cannot be answered again");
    assert!(format!("{error:?}").contains("already answered"));
    assert_eq!(
        status_of(&fixture, &task.id).as_deref(),
        Some("waiting_for_approval")
    );
}

/// §5.5's rule: never a card rebuilt from partial data. A question link whose
/// question is not in the log has nothing to show and nothing to answer, so the
/// task is failed with the reason said out loud.
#[test]
fn a_question_with_no_recorded_state_fails_the_task_with_a_reason() {
    let fixture = fixture("question-orphan");
    let task = fixture
        .store
        .create_task(&fixture.session_id, "ask before choosing", "mock", "m")
        .unwrap();
    let log = fixture
        .data_dir
        .join("sessions")
        .join(format!("{}.jsonl", fixture.session_id));
    let mut content = fs::read_to_string(&log).unwrap();
    content.push_str(&format!(
        "{{\"eventId\":\"evt_question_orphan\",\"seq\":9999,\"timestampMs\":1,\
          \"eventType\":\"task_status_updated\",\"payload\":{{\"task\":{{\"id\":\"{}\",\
          \"sessionId\":\"{}\",\"status\":\"waiting_for_approval\"}},\
          \"pendingQuestion\":{{\"questionId\":\"question_missing\"}}}}}}\n",
        task.id, fixture.session_id
    ));
    fs::write(&log, content).unwrap();

    let reattached = reattach(&fixture);

    match &reattached[0] {
        ReattachedApproval::Unavailable { task_id, reason } => {
            assert_eq!(task_id, &task.id);
            assert!(
                reason.contains("question_missing") && reason.contains("no recorded state"),
                "the reason must name the missing question, got: {reason}"
            );
        }
        other => panic!("a question with no state must not be reattached, got {other:?}"),
    }
    assert_eq!(
        status_of(&fixture, &task.id).as_deref(),
        Some("failed"),
        "the task must be failed, not left waiting on something that is gone"
    );
    assert!(audit_log_text(&fixture).contains("pending_approval_unavailable"));
}

// ---------------------------------------------------------------------------
// The kill matrix (§7)
//
// §7 calls this the load-bearing test and the one most likely to be quietly
// reduced to "a few representative states". Every state is crossed with every
// shape a crash can leave on disk, and every cell has a written-down answer.
// ---------------------------------------------------------------------------

/// What the crash left behind alongside the status. `NoMarker` is a crash
/// *between* actions; the other two are a crash *inside* one, told apart by
/// whether the action could be observed from outside this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CrashShape {
    NoMarker,
    ReadOnlyAction,
    SideEffectingAction,
}

impl CrashShape {
    fn all() -> [Self; 3] {
        [
            Self::NoMarker,
            Self::ReadOnlyAction,
            Self::SideEffectingAction,
        ]
    }

    fn marker(self) -> Option<(&'static str, bool)> {
        match self {
            Self::NoMarker => None,
            Self::ReadOnlyAction => Some(("read_file", false)),
            Self::SideEffectingAction => Some(("run_command", true)),
        }
    }
}

/// The recovery outcome for one cell.
#[derive(Debug, PartialEq, Eq)]
enum Expected {
    /// Absent from the recovery list, because there is nothing to recover.
    NotRecovered,
    Recovered {
        classification: TaskStatus,
        /// May Damaian continue on its own?
        auto_resume_permitted: bool,
        /// May the user, shown the evidence, choose to continue?
        human_resume_allowed: bool,
    },
}

fn resumable() -> Expected {
    Expected::Recovered {
        classification: TaskStatus::Interrupted,
        auto_resume_permitted: true,
        human_resume_allowed: true,
    }
}

/// Interrupted, so a human may continue it, but not without being asked.
fn needs_a_decision() -> Expected {
    Expected::Recovered {
        classification: TaskStatus::Interrupted,
        auto_resume_permitted: false,
        human_resume_allowed: true,
    }
}

/// Requirement 5: nothing may repeat this, not even a human choosing to.
fn unknown_outcome() -> Expected {
    Expected::Recovered {
        classification: TaskStatus::UnknownExternalOutcome,
        auto_resume_permitted: false,
        human_resume_allowed: false,
    }
}

/// The matrix, as one expectation per cell.
///
/// This `match` is deliberately exhaustive rather than a lookup with a default:
/// a `TaskStatus` variant added later does not compile until someone writes
/// down what recovery should do with it. That is half of what stops the matrix
/// shrinking; `TaskStatus::all()` in the driver is the other half.
fn expected(status: &TaskStatus, shape: CrashShape) -> Expected {
    let in_a_side_effecting_action = shape == CrashShape::SideEffectingAction;
    match status {
        // Nothing further happens to a terminal task, whatever the log holds.
        // A dangling marker under a terminal status means the crash landed
        // between the action and the status write, and the status won.
        // `Incomplete` is terminal too (spec 101): recovery does not invent a
        // resume for it, because continuation is an explicit user action.
        // `TokenBudgetExhausted` joins them for the same reason and one of its
        // own: the token check runs *before* a model call rather than after one
        // (spec 21 `context.md` §3.3), so the stop lands at a point where
        // nothing was in flight to begin with.
        TaskStatus::Complete
        | TaskStatus::Incomplete
        | TaskStatus::Failed
        | TaskStatus::Cancelled
        | TaskStatus::ToolBudgetExhausted
        | TaskStatus::TokenBudgetExhausted
        | TaskStatus::TaskBudgetExhausted
        | TaskStatus::TaskCompactionCannotFit
        | TaskStatus::TaskNoProgress
        | TaskStatus::TaskPrePlanExplorationExhausted => Expected::NotRecovered,

        // §5.4 rule 3: a task awaiting a human was not interrupted mid-action.
        // Its proposal is reattached (§5.5) instead.
        TaskStatus::WaitingForApproval => Expected::NotRecovered,

        // §5.1: a crash in these states leaves nothing half-done, so read-only
        // work resumes on its own. A billed-but-unanswered model call counts as
        // resumable — the cost of a second call, not an unrepeatable effect.
        //
        // `Paused` (spec 57 §5.4) holds between rounds, so nothing is in flight.
        // Only a worker pauses, and a worker session is never auto-resumed —
        // `a_worker_session_is_never_auto_resumed` covers that; this matrix's
        // session is an ordinary one.
        TaskStatus::Created
        | TaskStatus::PreparingContext
        | TaskStatus::WaitingForModel
        | TaskStatus::Paused
        | TaskStatus::Interrupted => {
            if in_a_side_effecting_action {
                unknown_outcome()
            } else {
                resumable()
            }
        }

        // §5.1's three "never auto-retry" states. With a side-effecting marker
        // the outcome is unknown. Without one, rule 2 still classifies the task
        // `interrupted` — but the status alone says a command may have been
        // running, and a missing marker is absence of evidence, not evidence of
        // safety, so it is never resumed unasked.
        TaskStatus::RunningTool | TaskStatus::ApplyingPatch | TaskStatus::Validating => {
            if in_a_side_effecting_action {
                unknown_outcome()
            } else {
                needs_a_decision()
            }
        }

        // Not written during normal operation — the classifier's own output,
        // which only reaches disk if something persists it. Should that happen,
        // a status saying the outcome is unknown must not re-derive as
        // resumable just because its marker is out of reach.
        TaskStatus::UnknownExternalOutcome => {
            if in_a_side_effecting_action {
                unknown_outcome()
            } else {
                needs_a_decision()
            }
        }
    }
}

fn observed(recovered: &[workspace_engine::RecoveredTask], task_id: &str) -> Expected {
    match recovered.iter().find(|task| task.task_id == task_id) {
        None => Expected::NotRecovered,
        Some(task) => Expected::Recovered {
            classification: task.classification.clone(),
            auto_resume_permitted: task.auto_resume_permitted,
            human_resume_allowed: workspace_engine::resume_allowed(task),
        },
    }
}

/// Every state, crossed with every crash shape.
///
/// Two rows cannot be produced from `TaskStatus::all()` and are covered
/// separately rather than dropped: the legacy `running` string, by
/// `a_legacy_running_task_classifies_as_interrupted_but_is_never_auto_resumed`
/// (only `NoMarker` is reachable for it — action markers did not exist in the
/// version that wrote `running`), and an unrecognised status from a future
/// version, by `a_status_this_version_does_not_understand_is_never_resumed`.
#[test]
fn every_state_and_crash_shape_recovers_the_way_the_matrix_says() {
    let mut cells = 0;
    for status in TaskStatus::all() {
        for shape in CrashShape::all() {
            let fixture = fixture("matrix");
            let task = task_left_in(&fixture, status.clone(), shape.marker());

            let recovered =
                classify_session(&fixture.store, &fixture.audit, &fixture.session_id).unwrap();

            assert_eq!(
                observed(&recovered, &task.id),
                expected(&status, shape),
                "state `{}` after a crash with {shape:?}",
                status.as_str()
            );
            cells += 1;
        }
    }
    // Twenty states by three crash shapes. If this number moves, a state or
    // a shape was added or removed — check the matrix is still complete before
    // updating it. It moved from 39 when spec 21 added `TokenBudgetExhausted`,
    // from 42 when spec 57 added `Paused`, from 45 when spec 101 added
    // `Incomplete`, from 48 when spec 103 Task 6 added the three bounded
    // task stops, and to 60 when spec 103 R17 added the pre-plan stop.
    assert_eq!(cells, 60, "the matrix must not shrink");
}

/// The row `TaskStatus::all()` cannot reach: a status written by a *later*
/// version, read by this one. Guessing is least safe exactly here, so an
/// unreadable status is treated as non-terminal and never resumed unasked.
#[test]
fn a_status_this_version_does_not_understand_is_never_resumed() {
    let fixture = fixture("future-status");
    let task = fixture
        .store
        .create_task(&fixture.session_id, "from the future", "mock", "m")
        .unwrap();
    let log = fixture
        .data_dir
        .join("sessions")
        .join(format!("{}.jsonl", fixture.session_id));
    let mut content = fs::read_to_string(&log).unwrap();
    content.push_str(&format!(
        "{{\"eventId\":\"evt_future\",\"seq\":900,\"timestampMs\":1,\
          \"eventType\":\"task_status_updated\",\"payload\":{{\"id\":\"{}\",\
          \"sessionId\":\"{}\",\"status\":\"negotiating_with_the_compiler\"}}}}\n",
        task.id, fixture.session_id
    ));
    fs::write(&log, content).unwrap();

    let recovered = classify_session(&fixture.store, &fixture.audit, &fixture.session_id).unwrap();

    assert_eq!(recovered.len(), 1);
    assert_eq!(
        recovered[0].previous_status,
        "negotiating_with_the_compiler"
    );
    assert_eq!(
        recovered[0].classification,
        TaskStatus::Interrupted,
        "not terminal: a status this version cannot read is not assumed finished"
    );
    assert!(
        !recovered[0].auto_resume_permitted,
        "and not assumed safe either"
    );
}

/// The one row of the matrix a constructed log cannot prove: that the session
/// log on disk is still fully parsable after a **real** `SIGKILL` mid-action.
/// Every other test in this file assumes that and then reasons about
/// classification; this one checks the assumption.
///
/// `#[ignore]`d per `AGENTS.md` because it spawns and kills a real process. Run
/// it by hand:
///
/// ```sh
/// cargo test -p workspace-engine --test crash_recovery -- --ignored --exact \
///   a_real_sigkill_mid_action_leaves_a_readable_log_and_an_unknown_outcome
/// ```
#[test]
#[ignore]
fn a_real_sigkill_mid_action_leaves_a_readable_log_and_an_unknown_outcome() {
    use std::os::unix::process::ExitStatusExt;
    use std::process::Command;
    use std::time::{Duration, Instant};

    let fixture = fixture("sigkill");
    // The child is this same test binary, re-executed into the helper below so
    // it writes through the very `SessionStore` under test.
    let mut child = Command::new(std::env::current_exe().expect("test binary path"))
        .args([
            "--ignored",
            "--exact",
            "sigkill_helper_starts_a_side_effecting_action_and_waits_to_be_killed",
        ])
        .env("DAMAIAN_SIGKILL_DIR", &fixture.data_dir)
        .env("DAMAIAN_SIGKILL_SESSION", &fixture.session_id)
        .spawn()
        .expect("child should spawn");

    // Wait for the marker to actually reach disk, rather than sleeping a guessed
    // interval — the point is to kill the child *inside* the action.
    let log = fixture
        .data_dir
        .join("sessions")
        .join(format!("{}.jsonl", fixture.session_id));
    let deadline = Instant::now() + Duration::from_secs(30);
    while !fs::read_to_string(&log)
        .unwrap_or_default()
        .contains("action_started")
    {
        assert!(
            Instant::now() < deadline,
            "the child never reached the action"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    // By PID, through the handle we own. Never by name: the user's real app
    // shares binary names with test processes on this machine.
    child.kill().expect("SIGKILL should be delivered");
    let status = child.wait().expect("child should be reaped");
    assert_eq!(
        status.signal(),
        Some(9),
        "the child must have died by SIGKILL rather than exiting on its own, \
         or this proves nothing about a crash"
    );

    assert_eq!(
        fixture
            .store
            .unreadable_event_count(&fixture.session_id)
            .unwrap(),
        0,
        "an append-only log must survive a kill with every line parsable"
    );

    let recovered = classify_session(&fixture.store, &fixture.audit, &fixture.session_id).unwrap();

    assert_eq!(recovered.len(), 1, "got {recovered:?}");
    assert_eq!(
        recovered[0].classification,
        TaskStatus::UnknownExternalOutcome
    );
    assert!(!recovered[0].auto_resume_permitted);
    assert_eq!(
        recovered[0].dangling.as_ref().expect("the marker").action,
        "run_command",
        "the evidence must survive the kill, not just the status"
    );
}

/// Not a test — the child half of the `SIGKILL` test above, which re-executes
/// this binary into it. It never returns on its own; it waits to be killed.
///
/// `#[ignore]`d so the normal suite never runs it, and it returns immediately
/// unless the parent's environment is present, so a bare `-- --ignored` run
/// does not hang.
#[test]
#[ignore]
fn sigkill_helper_starts_a_side_effecting_action_and_waits_to_be_killed() {
    let (Ok(data_dir), Ok(session_id)) = (
        std::env::var("DAMAIAN_SIGKILL_DIR"),
        std::env::var("DAMAIAN_SIGKILL_SESSION"),
    ) else {
        return;
    };

    let store = SessionStore::new(&data_dir);
    let task = store
        .create_task(&session_id, "get killed", "mock", "m")
        .unwrap();
    let task = store
        .update_task_status(&task, TaskStatus::RunningTool, None)
        .unwrap();
    // Never finished. `ActionMarker` has no `Drop` impl by design, so letting
    // it fall out of scope does not close it either — which is the whole point:
    // only an explicit `finish_action` closes an action.
    let _marker = store
        .start_action(&task, "run_command", "cmd_1", true)
        .unwrap();

    loop {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

// ---------------------------------------------------------------------------
// What a tool reported, not just that it was dispatched.
//
// `docs/specs/21_task_plan_progress_and_budget/context.md` §3.4. Every tool arm
// in the chat loop converged on one `finish_action(marker, "ok")`, so a command
// that exited non-zero, an MCP call that returned `is_error`, and a browser
// diagnostic that failed all recorded the same outcome as a success. Spec 21's
// requirement 6 reads a step's status from that outcome, and spec 18's
// `tool_and_model_error_rate` counts it — both were reading a constant.
// ---------------------------------------------------------------------------

/// Every `action_finished` event's outcome and exit code, in log order.
fn read_action_outcomes(fixture: &Fixture) -> Vec<(String, Option<i64>)> {
    let path = fixture
        .data_dir
        .join("sessions")
        .join(format!("{}.jsonl", fixture.session_id));
    let text = fs::read_to_string(path).unwrap_or_default();
    text.lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|event| event.get("eventType").and_then(|v| v.as_str()) == Some("action_finished"))
        .filter_map(|event| {
            let payload = event.get("payload")?.clone();
            Some((
                payload.get("outcome")?.as_str()?.to_string(),
                payload.get("exitCode").and_then(|v| v.as_i64()),
            ))
        })
        .collect()
}

#[test]
fn a_command_that_exits_non_zero_is_not_recorded_as_ok() {
    let fixture = fixture("command-failed");
    let task = fixture
        .store
        .create_task(&fixture.session_id, "run the failing check", "mock", "m")
        .unwrap();
    let marker = fixture
        .store
        .start_action(&task, "run_command", "false", true)
        .unwrap();

    fixture
        .store
        .finish_command_action(marker, Some(1))
        .unwrap();

    assert_eq!(
        read_action_outcomes(&fixture),
        vec![("failed".to_string(), Some(1))]
    );
}

#[test]
fn a_command_killed_without_an_exit_code_is_not_recorded_as_ok() {
    let fixture = fixture("command-killed");
    let task = fixture
        .store
        .create_task(&fixture.session_id, "run the killed check", "mock", "m")
        .unwrap();
    let marker = fixture
        .store
        .start_action(&task, "run_command", "sleep 100", true)
        .unwrap();

    fixture.store.finish_command_action(marker, None).unwrap();

    // Not `ok`: absence of an exit code is absence of knowledge. A killed or
    // signalled command reports no code (`output.status.code()`), and mapping
    // that to success is the `unwrap_or(0)` failure mode spec 21 §5.3 names.
    assert_eq!(
        read_action_outcomes(&fixture),
        vec![("unknown".to_string(), None)]
    );
}

#[test]
fn a_command_that_exits_cleanly_is_recorded_as_ok_with_its_code() {
    let fixture = fixture("command-ok");
    let task = fixture
        .store
        .create_task(&fixture.session_id, "run the passing check", "mock", "m")
        .unwrap();
    let marker = fixture
        .store
        .start_action(&task, "run_command", "true", true)
        .unwrap();

    fixture
        .store
        .finish_command_action(marker, Some(0))
        .unwrap();

    // The code rides along even on success: spec 21's evidence carries the
    // value, not a pointer to a store that expires (context.md §3.5).
    assert_eq!(
        read_action_outcomes(&fixture),
        vec![("ok".to_string(), Some(0))]
    );
}

// ---------------------------------------------------------------------------
// A turn stopped for tokens is not a turn stopped for rounds.
//
// `docs/specs/21_task_plan_progress_and_budget/proposal.md` §5.4. Two facts
// with different remedies — one means the work needed more rounds, the other
// that it needed more money — so collapsing them would leave the eval harness
// and the user unable to tell which happened.
// ---------------------------------------------------------------------------

#[test]
fn a_token_budget_stop_records_a_completion_time() {
    // `update_task_status` decides this from a hand-written list of terminal
    // statuses, which `TaskStatus::all()` does not reach
    // (`context.md` §3.2). A new terminal status omitted there gets no
    // completion timestamp and nothing else fails — so this asserts it
    // directly rather than trusting the enumeration.
    let fixture = fixture("token-budget-time");
    let task = task_left_in(&fixture, TaskStatus::WaitingForModel, None);

    let stopped = fixture
        .store
        .update_task_status(&task, TaskStatus::TokenBudgetExhausted, None)
        .unwrap();

    assert!(stopped.completed_at_ms.is_some());
}

#[test]
fn every_terminal_status_records_a_completion_time() {
    // The general form, so the next terminal status added cannot repeat the
    // omission this test was written for.
    let fixture = fixture("terminal-times");
    for status in TaskStatus::all()
        .into_iter()
        .filter(TaskStatus::is_terminal)
    {
        let task = task_left_in(&fixture, TaskStatus::WaitingForModel, None);
        let stopped = fixture
            .store
            .update_task_status(&task, status.clone(), None)
            .unwrap();
        assert!(
            stopped.completed_at_ms.is_some(),
            "{} is terminal but records no completion time",
            status.as_str()
        );
    }
}

#[test]
fn a_token_budget_stop_is_terminal_with_nothing_in_flight() {
    // The stop happens *before* a model call rather than after one
    // (`context.md` §3.3), so unlike `RunningTool` or `ApplyingPatch` there is
    // no half-done side effect for recovery to worry about.
    assert!(TaskStatus::TokenBudgetExhausted.is_terminal());
    assert!(!TaskStatus::TokenBudgetExhausted.may_have_side_effect_in_flight());
}

#[test]
fn the_two_budget_stops_are_distinct_values_that_both_round_trip() {
    assert_ne!(
        TaskStatus::TokenBudgetExhausted.as_str(),
        TaskStatus::ToolBudgetExhausted.as_str()
    );
    for status in [
        TaskStatus::TokenBudgetExhausted,
        TaskStatus::ToolBudgetExhausted,
    ] {
        assert_eq!(
            TaskStatus::parse(status.as_str()),
            Some(status.clone()),
            "{} must survive a write and a read",
            status.as_str()
        );
    }
}
