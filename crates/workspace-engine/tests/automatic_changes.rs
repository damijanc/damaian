//! Changes are written at once and the turn goes on, per
//! `docs/specs/128_review_at_the_end/proposal.md` requirements 3, 4, 6–10
//! and 12–14.
//!
//! Every test turns **Review after each patch** off itself: it is still on by
//! default. What a turn does with it on is in the tests that were there before.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use workspace_engine::hooks::{HookConfig, HookEvent, HookMode, HookSource};
use workspace_engine::plan::{Evidence, StepStatus};
use workspace_engine::recovery::classify_session;
use workspace_engine::verification::{VerificationEvent, VerificationOutcome};
use workspace_engine::{
    CancelToken, ChatTurnResult, CheckpointRestoreOptions, Config, MockModelAdapter, ModelAdapter,
    ModelRequest, ModelRun, SessionMode, Task, TaskStatus, ToolCall, TurnProgress, TurnSink,
    WorkspaceEngine,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_repo(name: &str) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock should work")
        .as_nanos();
    let repo = std::env::temp_dir().join(format!(
        "damaian-automatic-{name}-{now}-{}",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(repo.join("src")).expect("repository should be created");
    fs::write(repo.join("src/a.rs"), "fn a() {}\n").expect("a file to change");
    repo
}

fn config_for(repo: &Path) -> Config {
    Config {
        data_dir: repo.join(".damaian"),
        enable_index_watcher: false,
        require_approval_for_file_edits: false,
        ..Config::default()
    }
}

fn engine_with(config: Config) -> WorkspaceEngine {
    let mut engine = WorkspaceEngine::new(config);
    engine.chat_orchestrator.disable_setup_step_for_tests();
    engine
}

fn engine_for(repo: &Path) -> WorkspaceEngine {
    engine_with(config_for(repo))
}

fn call(name: &str, arguments: serde_json::Value) -> ToolCall {
    ToolCall {
        id: format!("call_{}", COUNTER.fetch_add(1, Ordering::Relaxed)),
        name: name.to_string(),
        arguments_json: arguments.to_string(),
    }
}

fn patch(files: &[(&str, &str)]) -> ToolCall {
    let files: Vec<_> = files
        .iter()
        .map(|(path, content)| serde_json::json!({"path": path, "content": content}))
        .collect();
    call(
        "propose_patch",
        serde_json::json!({"summary": "Add text", "files": files}),
    )
}

/// One answer per round, then `Done.`
fn scripted(rounds: Vec<Vec<ToolCall>>) -> MockModelAdapter {
    let mut responses: Vec<String> = rounds.iter().map(|_| String::new()).collect();
    let mut calls = rounds;
    responses.push("Done.".to_string());
    calls.push(Vec::new());
    MockModelAdapter::new_sequence_with_tool_calls(responses, calls)
}

/// Does something in the world just before the model's `n`th answer.
struct Meanwhile<'a> {
    model: MockModelAdapter,
    before: u32,
    action: Box<dyn FnMut(&ModelRequest) + 'a>,
    seen: u32,
}

impl ModelAdapter for Meanwhile<'_> {
    fn stream_response(
        &mut self,
        request: &ModelRequest,
        cancel: &CancelToken,
        on_token: &mut dyn FnMut(&str),
        on_wait: &mut dyn FnMut(u64),
    ) -> workspace_engine::Result<ModelRun> {
        self.seen += 1;
        if self.seen == self.before {
            (self.action)(request);
        }
        self.model
            .stream_response(request, cancel, on_token, on_wait)
    }
}

fn meanwhile<'a>(
    before: u32,
    rounds: Vec<Vec<ToolCall>>,
    action: impl FnMut(&ModelRequest) + 'a,
) -> Meanwhile<'a> {
    Meanwhile {
        model: scripted(rounds),
        before,
        action: Box::new(action),
        seen: 0,
    }
}

fn with_sink<T>(cancel: &CancelToken, run: impl FnOnce(&mut TurnSink<'_>) -> T) -> T {
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
    run(&mut TurnSink {
        on_token: &mut on_token,
        on_progress: &mut on_progress,
        cancel,
        steering: None,
    })
}

fn ask_until(
    engine: &WorkspaceEngine,
    repo: &Path,
    adapter: &mut dyn ModelAdapter,
    cancel: &CancelToken,
) -> ChatTurnResult {
    with_sink(cancel, |sink| {
        engine
            .chat_orchestrator
            .ask_with_session(repo, "Add the text", &[], None, adapter, sink)
    })
    .expect("the turn should run")
}

fn ask(engine: &WorkspaceEngine, repo: &Path, adapter: &mut dyn ModelAdapter) -> ChatTurnResult {
    ask_until(engine, repo, adapter, &CancelToken::new())
}

fn read(repo: &Path, path: &str) -> String {
    fs::read_to_string(repo.join(path)).unwrap_or_default()
}

fn session_log(repo: &Path, result: &ChatTurnResult) -> String {
    read(
        repo,
        &format!(".damaian/sessions/{}.jsonl", result.session.id),
    )
}

fn audit_events(repo: &Path, event: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut folders = vec![repo.join(".damaian/audit")];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            if entry.path().is_dir() {
                folders.push(entry.path());
            } else {
                found.extend(
                    fs::read_to_string(entry.path())
                        .unwrap_or_default()
                        .lines()
                        .filter(|line| line.contains(&format!("\"{event}\"")))
                        .map(str::to_string),
                );
            }
        }
    }
    found
}

fn tasks(engine: &WorkspaceEngine, result: &ChatTurnResult) -> Vec<Task> {
    engine.session_store.read_tasks(&result.session.id).unwrap()
}

/// The patch waits, no file of it was written, and the user reads why.
fn assert_asks(repo: &Path, result: &ChatTurnResult, reason: &str, says: &str) {
    assert!(
        result.patch_proposal.is_some(),
        "{reason}: a review card, not `{}`",
        result.response
    );
    assert_eq!(result.task.status, TaskStatus::WaitingForApproval);
    assert!(
        result.response.contains(says),
        "{reason}: the reason is missing in `{}`",
        result.response
    );
    let asked = audit_events(repo, "patch_waits_for_review");
    assert_eq!(asked.len(), 1, "{reason}");
    assert!(asked[0].contains(reason), "{reason}: {}", asked[0]);
}

#[test]
fn six_changes_are_written_in_one_turn_without_a_review() {
    let repo = temp_repo("six");
    let engine = engine_for(&repo);
    let paths: Vec<String> = (1..=6).map(|n| format!("src/new_{n}.rs")).collect();
    let mut adapter = scripted(
        paths
            .iter()
            .map(|path| vec![patch(&[(path, "fn new() {}\n")])])
            .collect(),
    );

    let result = ask(&engine, &repo, &mut adapter);

    assert!(result.patch_proposal.is_none());
    for path in &paths {
        assert_eq!(read(&repo, path), "fn new() {}\n", "{path}");
    }
    // The model learns which file was written, and goes on.
    let last = adapter.requests.last().expect("a last request");
    for path in &paths {
        assert!(
            last.messages.iter().any(|message| message
                .content
                .starts_with(&format!("Written to the project: `{path}`"))),
            "{path} is missing in the tool results"
        );
    }
    // Recorded as Damaian's own change, never as a decision of the user.
    let log = session_log(&repo, &result);
    let decided: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("patch_file_decided"))
        .collect();
    assert_eq!(decided.len(), 6);
    assert!(
        decided
            .iter()
            .all(|line| line.contains("\"automatic\":true"))
    );
    let applied = audit_events(&repo, "stored_patch_applied");
    assert_eq!(applied.len(), 6);
    assert!(applied.iter().all(|line| line.contains("auto_apply")));
    assert!(audit_events(&repo, "patch_waits_for_review").is_empty());
}

#[test]
fn one_file_changed_three_times_goes_back_to_its_first_bytes() {
    let repo = temp_repo("three");
    let engine = engine_for(&repo);
    let edit = |old: &str, new: &str| {
        vec![call(
            "edit_file",
            serde_json::json!({"summary": "Rename", "edits": [
                {"path": "src/a.rs", "old_text": old, "new_text": new}
            ]}),
        )]
    };
    let mut adapter = scripted(vec![
        edit("fn a()", "fn b()"),
        edit("fn b()", "fn c()"),
        edit("fn c()", "fn d()"),
    ]);

    let result = ask(&engine, &repo, &mut adapter);

    assert!(result.patch_proposal.is_none());
    assert_eq!(read(&repo, "src/a.rs"), "fn d() {}\n");
    let checkpoint = engine
        .checkpoint_store
        .read_checkpoint_for_task(
            &result.session.repository_id,
            &tasks(&engine, &result)[0].id,
        )
        .unwrap()
        .expect("the turn's checkpoint");
    engine
        .checkpoint_store
        .restore(
            &repo,
            &checkpoint,
            CheckpointRestoreOptions {
                files: true,
                conversation: false,
                only_path: None,
            },
            "tester",
        )
        .expect("nothing changed since the last write");
    assert_eq!(read(&repo, "src/a.rs"), "fn a() {}\n");
}

#[test]
fn a_step_has_the_evidence_of_a_written_change_once() {
    let repo = temp_repo("plan");
    let engine = engine_for(&repo);
    let plan = call(
        "propose_plan",
        serde_json::json!({"steps": [{"title": "Write it"}, {"title": "Write more"}]}),
    );
    let first = || patch(&[("src/new.rs", "fn new() {}\n")]);
    let mut adapter = scripted(vec![vec![plan], vec![first()]]);

    // Requirement 10: the plan is still approved before the first change.
    let paused = ask(&engine, &repo, &mut adapter);
    let proposal = paused.plan_proposal.expect("the plan waits for approval");
    assert!(!repo.join("src/new.rs").exists());

    let complete = call(
        "complete_step",
        serde_json::json!({"step_id": proposal.plan.steps[0].id, "summary": "Written"}),
    );
    let mut adapter = scripted(vec![
        vec![first()],
        vec![complete],
        vec![patch(&[("src/more.rs", "fn more() {}\n")])],
    ]);
    let result = with_sink(&CancelToken::new(), |sink| {
        engine.chat_orchestrator.resume_after_plan_decision(
            &proposal.id,
            true,
            None,
            "tester",
            &mut adapter,
            sink,
        )
    })
    .expect("the resumed turn should run");

    assert!(result.patch_proposal.is_none());
    let plan = engine
        .session_store
        .read_task_plan(&result.session.id, &result.task.id)
        .unwrap()
        .expect("the plan");
    let written: Vec<Vec<&str>> = plan
        .steps
        .iter()
        .map(|step| {
            step.evidence
                .iter()
                .filter_map(|evidence| match evidence {
                    Evidence::PatchApplied { files, .. } => Some(files[0].path.as_str()),
                    _ => None,
                })
                .collect()
        })
        .collect();
    assert_eq!(written, [vec!["src/new.rs"], vec!["src/more.rs"]]);
}

#[test]
fn a_patch_with_one_sensitive_file_waits_as_a_whole() {
    let repo = temp_repo("sensitive");
    let engine = engine_for(&repo);
    let mut files: Vec<(&str, &str)> = ["b", "c", "d", "e", "f"]
        .iter()
        .map(|name| match *name {
            "b" => "src/b.rs",
            "c" => "src/c.rs",
            "d" => "src/d.rs",
            "e" => "src/e.rs",
            _ => "src/f.rs",
        })
        .map(|path| (path, "text\n"))
        .collect();
    files.push((".github/workflows/ci.yml", "on: push\n"));
    let mut adapter = scripted(vec![vec![patch(&files)]]);

    let result = ask(&engine, &repo, &mut adapter);

    assert_asks(
        &repo,
        &result,
        "sensitive_file",
        "`.github/workflows/ci.yml` is a CI workflow",
    );
    for (path, _) in files {
        assert!(!repo.join(path).exists(), "{path} was written");
    }
    // The panel says it too, now and after a reload.
    let proposal = result.patch_proposal.unwrap();
    let events = engine
        .session_store
        .read_patch_events(&result.session.id)
        .unwrap();
    let kept = events.review_reason(&proposal.patch_id);
    assert!(kept.is_some_and(|reason| reason.contains("is a CI workflow")));
    assert_eq!(proposal.review_reason.as_deref(), kept);
}

/// The offer of a worker belongs to the first change of a task. Later it would
/// hide the change that waits, and split the task over two copies.
#[test]
fn a_change_that_waits_after_written_ones_offers_no_worker() {
    for written_first in [false, true] {
        let repo = temp_repo("offer");
        for args in [
            &["init", "-q"][..],
            &["add", "src"],
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "commit",
                "-qm",
                "start",
            ],
        ] {
            let done = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .status()
                .unwrap();
            assert!(done.success());
        }
        let engine = engine_with(Config {
            enable_worker_sessions: true,
            ..config_for(&repo)
        });
        let waits = vec![patch(&[(".github/workflows/ci.yml", "on: push\n")])];
        let mut rounds = vec![waits];
        if written_first {
            rounds.insert(0, vec![patch(&[("src/one.rs", "pub fn one() {}\n")])]);
        }

        let result = ask(&engine, &repo, &mut scripted(rounds));

        assert!(result.patch_proposal.is_some(), "the workflow waits");
        assert_eq!(repo.join("src/one.rs").exists(), written_first);
        assert_eq!(
            result.turn_presentation.worker_suggestion.is_some(),
            !written_first
        );
    }
}

#[test]
fn a_link_to_a_workflow_folder_waits_too() {
    let repo = temp_repo("link");
    fs::create_dir_all(repo.join(".github/workflows")).unwrap();
    symlink(".github/workflows", repo.join("flows")).unwrap();
    let engine = engine_for(&repo);
    let mut adapter = scripted(vec![vec![patch(&[("flows/ci.yml", "on: push\n")])]]);

    let result = ask(&engine, &repo, &mut adapter);

    assert_asks(&repo, &result, "sensitive_file", "is a CI workflow");
    assert!(!repo.join(".github/workflows/ci.yml").exists());
}

#[test]
fn a_change_with_a_credential_waits() {
    let repo = temp_repo("credential");
    let engine = engine_for(&repo);
    let key = format!("AKIA{}", "ABCDEFGHIJKLMNOP");
    let mut adapter = scripted(vec![vec![patch(&[(
        "src/key.rs",
        &format!("const KEY: &str = \"{key}\";\n"),
    )])]]);

    let result = ask(&engine, &repo, &mut adapter);

    assert_asks(
        &repo,
        &result,
        "credential",
        "seems to contain a credential",
    );
    assert!(!repo.join("src/key.rs").exists());
}

#[test]
fn turning_the_setting_on_holds_the_next_change_of_a_running_turn() {
    let repo = temp_repo("setting");
    let base = Config {
        // On, as today: only the user's file turns it off.
        require_approval_for_file_edits: true,
        ..config_for(&repo)
    };
    let user = base.user_config_path();
    fs::create_dir_all(user.parent().unwrap()).unwrap();
    fs::write(&user, "require_approval_for_file_edits=false\n").unwrap();
    let (config, report) =
        Config::load_scoped(base, Some(&user), None, None, Some(&repo)).expect("the settings");
    assert!(!config.require_approval_for_file_edits);
    let mut engine = WorkspaceEngine::new_with_report(config, &report);
    engine.chat_orchestrator.disable_setup_step_for_tests();
    let rounds = || {
        vec![
            vec![patch(&[("src/one.rs", "text\n")])],
            vec![patch(&[("src/two.rs", "text\n")])],
        ]
    };

    let mut adapter = meanwhile(2, rounds(), |_| {
        fs::write(&user, "require_approval_for_file_edits=true\n").unwrap();
    });
    let result = ask(&engine, &repo, &mut adapter);

    assert_eq!(read(&repo, "src/one.rs"), "text\n");
    assert!(result.patch_proposal.is_some());
    assert!(!repo.join("src/two.rs").exists());
    // As the user chose it, so there is nothing to explain or to record.
    assert!(!result.response.contains("needs your review"));
    assert!(audit_events(&repo, "patch_waits_for_review").is_empty());
}

#[test]
fn settings_that_cannot_be_read_make_the_change_wait() {
    let repo = temp_repo("unreadable");
    let base = config_for(&repo);
    let user = base.user_config_path();
    fs::create_dir_all(user.parent().unwrap()).unwrap();
    fs::write(&user, "require_approval_for_file_edits=false\n").unwrap();
    let (config, report) =
        Config::load_scoped(base, Some(&user), None, None, Some(&repo)).expect("the settings");
    let mut engine = WorkspaceEngine::new_with_report(config, &report);
    engine.chat_orchestrator.disable_setup_step_for_tests();

    let mut adapter = meanwhile(1, vec![vec![patch(&[("src/one.rs", "text\n")])]], |_| {
        fs::write(&user, "require_approval_for_file_edits=perhaps\n").unwrap();
    });
    let result = ask(&engine, &repo, &mut adapter);

    assert_asks(&repo, &result, "setting_unreadable", "could not be read");
    assert!(!repo.join("src/one.rs").exists());
}

#[test]
fn leaving_code_mode_during_the_turn_makes_the_change_wait() {
    let repo = temp_repo("mode");
    let engine = engine_for(&repo);
    let session = engine
        .session_store
        .create_session(
            &workspace_engine::hash::repository_id_for_root(&repo),
            "mode",
        )
        .unwrap();
    let mut adapter = meanwhile(1, vec![vec![patch(&[("src/one.rs", "text\n")])]], |_| {
        engine
            .session_store
            .set_session_mode(&session.id, SessionMode::Ask, "user")
            .unwrap();
    });

    let result = with_sink(&CancelToken::new(), |sink| {
        engine.chat_orchestrator.ask_with_session(
            &repo,
            "Add the text",
            &[],
            Some(&session.id),
            &mut adapter,
            sink,
        )
    })
    .expect("the turn should run");

    assert_asks(&repo, &result, "not_in_code_mode", "not in Code mode");
    assert!(!repo.join("src/one.rs").exists());
}

#[test]
fn a_change_without_a_checkpoint_waits() {
    let repo = temp_repo("checkpoint");
    let engine = engine_for(&repo);
    let checkpoints = repo.join(".damaian/checkpoints");
    let mut adapter = meanwhile(1, vec![vec![patch(&[("src/one.rs", "text\n")])]], |_| {
        fs::remove_dir_all(&checkpoints).expect("the turn took a checkpoint");
    });

    let result = ask(&engine, &repo, &mut adapter);

    assert_asks(&repo, &result, "no_checkpoint", "no checkpoint");
    assert!(!repo.join("src/one.rs").exists());
}

/// The manifest is there, but the content before the change cannot be kept.
/// Only the apply step finds that out, and nothing may be left half open.
#[test]
fn a_checkpoint_that_cannot_keep_the_file_makes_the_change_wait() {
    let repo = temp_repo("snapshot");
    let engine = engine_for(&repo);
    let checkpoints = repo.join(".damaian/checkpoints");
    let mut adapter = meanwhile(1, vec![vec![patch(&[("src/a.rs", "fn b() {}\n")])]], |_| {
        for entry in fs::read_dir(&checkpoints).unwrap().flatten() {
            for inner in fs::read_dir(entry.path()).unwrap().flatten() {
                if inner.file_name() != "manifests" {
                    if inner.path().is_dir() {
                        fs::remove_dir_all(inner.path()).unwrap();
                    } else {
                        fs::remove_file(inner.path()).unwrap();
                    }
                    fs::write(inner.path(), "not a store").unwrap();
                }
            }
        }
    });

    let result = ask(&engine, &repo, &mut adapter);

    assert_asks(&repo, &result, "no_checkpoint", "no checkpoint");
    assert_eq!(read(&repo, "src/a.rs"), "fn a() {}\n");
    assert!(
        engine
            .session_store
            .dangling_actions(&result.session.id)
            .unwrap()
            .is_empty()
    );
}

fn hook(repo: &Path, event: HookEvent, answer: &str) -> HookConfig {
    let script = repo.join("hook.sh");
    fs::write(
        &script,
        format!("cat > /dev/null\nprintf '%s' '{{\"hookApiVersion\":1,{answer}}}'\n"),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    HookConfig {
        id: "guard".to_string(),
        command: "/bin/sh".to_string(),
        args: vec![script.to_string_lossy().to_string()],
        events: vec![event],
        mode: HookMode::Mandatory,
        order: 0,
        timeout_ms: None,
        enabled: true,
        source: HookSource::User,
    }
}

#[test]
fn a_hook_that_asks_makes_the_change_wait() {
    for event in [HookEvent::BeforeTool, HookEvent::BeforePatchApply] {
        let repo = temp_repo("hook-asks");
        let engine = engine_with(Config {
            hooks: vec![hook(
                &repo,
                event,
                r#""verdict":"request_approval","reason":"look first""#,
            )],
            ..config_for(&repo)
        });
        let mut adapter = scripted(vec![vec![patch(&[("src/one.rs", "text\n")])]]);

        let result = ask(&engine, &repo, &mut adapter);

        assert_asks(&repo, &result, "hook", "the hook `guard` asks for it");
        assert!(!repo.join("src/one.rs").exists());
    }
}

#[test]
fn a_hook_that_refuses_is_told_to_the_model() {
    let repo = temp_repo("hook-denies");
    let engine = engine_with(Config {
        hooks: vec![hook(
            &repo,
            HookEvent::BeforePatchApply,
            r#""verdict":"deny","reason":"not this folder""#,
        )],
        ..config_for(&repo)
    });
    let mut adapter = scripted(vec![vec![patch(&[("src/one.rs", "text\n")])]]);

    let result = ask(&engine, &repo, &mut adapter);

    assert!(result.patch_proposal.is_none());
    assert!(!repo.join("src/one.rs").exists());
    let answer = &adapter.requests[1].messages.last().unwrap().content;
    assert!(answer.starts_with("Cannot write that change:"), "{answer}");
    assert!(answer.contains("not this folder"), "{answer}");
    assert!(!answer.contains("may have been changed"), "{answer}");
}

/// The file changes between the last look at it and the write, here by the
/// hand of a hook. Nobody's work is overwritten, and the model is told.
#[test]
fn a_file_that_changed_meanwhile_is_not_overwritten() {
    let repo = temp_repo("stale");
    let mut touch = hook(&repo, HookEvent::BeforePatchApply, r#""verdict":"allow""#);
    let script = repo.join("hook.sh");
    let answer = fs::read_to_string(&script).unwrap();
    fs::write(
        &script,
        format!("printf 'mine' > '{}/src/a.rs'\n{answer}", repo.display()),
    )
    .unwrap();
    touch.mode = HookMode::Mandatory;
    let engine = engine_with(Config {
        hooks: vec![touch],
        ..config_for(&repo)
    });
    let mut adapter = scripted(vec![vec![patch(&[("src/a.rs", "fn b() {}\n")])]]);

    let result = ask(&engine, &repo, &mut adapter);

    assert!(result.patch_proposal.is_none());
    assert_eq!(read(&repo, "src/a.rs"), "mine");
    let answer = &adapter.requests[1].messages.last().unwrap().content;
    assert!(answer.starts_with("Cannot write that change:"), "{answer}");
    assert!(answer.contains("src/a.rs"), "{answer}");
    assert!(
        engine
            .session_store
            .dangling_actions(&result.session.id)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn stop_keeps_what_was_written_and_writes_nothing_more() {
    let repo = temp_repo("stop");
    let engine = engine_for(&repo);
    let cancel = CancelToken::new();
    let mut adapter = meanwhile(
        2,
        vec![
            vec![patch(&[("src/one.rs", "text\n")])],
            vec![patch(&[("src/two.rs", "text\n")])],
        ],
        |_| cancel.cancel(),
    );

    let result = ask_until(&engine, &repo, &mut adapter, &cancel);

    assert!(result.cancelled);
    assert_eq!(read(&repo, "src/one.rs"), "text\n");
    assert!(!repo.join("src/two.rs").exists());
}

/// The log as a crash leaves it: the write has started and nothing says how it
/// ended.
#[test]
fn a_crash_during_a_write_is_the_recovery_of_a_patch() {
    let repo = temp_repo("crash");
    let engine = engine_for(&repo);
    let mut adapter = scripted(vec![vec![patch(&[("src/one.rs", "text\n")])]]);
    let result = ask(&engine, &repo, &mut adapter);

    let log = session_log(&repo, &result);
    let started = log
        .lines()
        .position(|line| line.contains("action_started") && line.contains("apply_patch"))
        .expect("the write is marked");
    let before: String = log
        .lines()
        .take(started + 1)
        .flat_map(|line| [line, "\n"])
        .collect();
    fs::write(
        repo.join(format!(".damaian/sessions/{}.jsonl", result.session.id)),
        before,
    )
    .unwrap();

    let engine = engine_for(&repo);
    let recovered =
        classify_session(&engine.session_store, &engine.audit_log, &result.session.id).unwrap();

    assert_eq!(recovered.len(), 1);
    assert_eq!(
        recovered[0].classification,
        TaskStatus::UnknownExternalOutcome
    );
    assert!(!recovered[0].auto_resume_permitted);
    let action = recovered[0].dangling.as_ref().expect("the open action");
    assert_eq!(action.action, "apply_patch");
    assert!(engine.patch_store.load(&action.reference).is_ok());
}

/// A Cargo project in Git whose commands are played by a script. A file with
/// `UNFINISHED` does not build, and one with `BROKEN` fails the tests.
struct Checked {
    repo: PathBuf,
    log: PathBuf,
    engine: WorkspaceEngine,
}

impl Checked {
    fn new(name: &str, allowed: &[&str]) -> Self {
        Self::with_files(name, allowed, &[])
    }

    /// The same, with `files` in the first commit.
    fn with_files(name: &str, allowed: &[&str], files: &[(&str, &str)]) -> Self {
        let repo = temp_repo(name);
        for (path, content) in files {
            let path = repo.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        fs::write(
            repo.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::write(repo.join(".gitignore"), ".damaian\n").unwrap();
        for args in [
            &["init", "--quiet"][..],
            &["config", "user.email", "test@damaian.invalid"],
            &["config", "user.name", "Damaian Test"],
            &["config", "commit.gpgsign", "false"],
            &["add", "."],
            &["commit", "--quiet", "-m", "start"],
        ] {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .expect("git runs");
            assert!(output.status.success(), "git {args:?}: {output:?}");
        }
        let data = repo.join(".damaian");
        fs::create_dir_all(&data).unwrap();
        let log = data.join("commands.txt");
        let shell = data.join("shell.sh");
        fs::write(
            &shell,
            format!(
                r#"#!/bin/sh
for command; do :; done
echo "$command" >> '{}'
fail() {{
  file=$(grep -rl "$1" src | head -1)
  [ -z "$file" ] && exit 0
  echo "error[E0425]: cannot find value $1 in this scope" >&2
  echo " --> $file:1:1" >&2
  exit 101
}}
case "$command" in
  *"cargo check"*) fail UNFINISHED ;;
  *"cargo test"*) fail BROKEN ;;
  *"cargo fmt"*) echo "fn formatted() {{}}" > src/formatted.rs ;;
esac
"#,
                log.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&shell, fs::Permissions::from_mode(0o755)).unwrap();
        let engine = engine_with(Config {
            shell: shell.to_string_lossy().into_owned(),
            command_allowlist: allowed.iter().map(|entry| entry.to_string()).collect(),
            ..config_for(&repo)
        });
        Self { repo, log, engine }
    }

    /// The Cargo commands that ran, in order, without the comparison with the
    /// files before the task.
    fn commands(&self) -> Vec<String> {
        fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter(|line| line.contains("cargo"))
            .map(str::to_string)
            .collect()
    }

    fn events(&self, result: &ChatTurnResult) -> Vec<VerificationEvent> {
        self.engine
            .session_store
            .read_verification_events(&result.session.id, &[])
            .unwrap()
    }

    fn attempts(&self, result: &ChatTurnResult) -> Vec<u32> {
        self.events(result)
            .iter()
            .filter_map(|event| match event {
                VerificationEvent::Started { attempt, .. } => Some(*attempt),
                _ => None,
            })
            .collect()
    }
}

const BUILD: &str = "cargo check --tests";

fn outcome(result: &ChatTurnResult) -> Option<VerificationOutcome> {
    result
        .verification_report
        .as_ref()
        .and_then(|report| report.outcome)
}

/// Acceptance criterion 4, for a task without a plan.
#[test]
fn a_change_that_needs_the_next_one_builds_later_and_the_tests_run_once() {
    let project = Checked::new("later", &[BUILD, "cargo test"]);
    let mut adapter = scripted(vec![
        vec![patch(&[("src/one.rs", "fn one() { UNFINISHED }\n")])],
        vec![patch(&[("src/one.rs", "fn one() {}\n")])],
    ]);

    let result = ask(&project.engine, &project.repo, &mut adapter);

    assert_eq!(project.commands(), [BUILD, BUILD, "cargo test"]);
    assert_eq!(result.task.status, TaskStatus::Complete);
    assert_eq!(outcome(&result), Some(VerificationOutcome::Passed));
    assert_eq!(project.attempts(&result), [0]);
    // The errors are part of the change's result, not the end of the turn.
    assert_eq!(adapter.requests.len(), 3);
    let read_by_model = |request: usize, text: &str| {
        adapter.requests[request]
            .messages
            .last()
            .is_some_and(|message| message.content.contains(text))
    };
    assert!(read_by_model(1, "does not build yet"));
    assert!(read_by_model(1, "src/one.rs:1: "));
    assert!(read_by_model(1, "cannot find value UNFINISHED"));
    assert!(read_by_model(2, "The build check"));
}

#[test]
fn build_errors_reach_the_model_without_credentials_and_with_a_limit() {
    let project = Checked::new("redacted", &[BUILD, "cargo test"]);
    let shell = project.repo.join(".damaian/shell.sh");
    let secret = ["ghp", "_", "1234567890abcdefghijklmnopqrstuvwxyzAB"].concat();
    fs::write(
        &shell,
        format!(
            "#!/bin/sh\nfor command; do :; done\ncase \"$command\" in *'cargo check'*)\n\
             for n in 1 2 3 4 5 6 7; do\n  echo \"error[E0425]: no value {secret} number $n\" >&2\n  \
             echo \" --> src/one.rs:$n:1\" >&2\ndone\nexit 101 ;; esac\n"
        ),
    )
    .unwrap();
    let mut adapter = scripted(vec![vec![patch(&[("src/one.rs", "fn one() {}\n")])]]);

    ask(&project.engine, &project.repo, &mut adapter);

    let told = &adapter.requests[1].messages.last().unwrap().content;
    assert!(told.contains("7 errors"), "{told}");
    assert!(told.contains("and 2 more errors not shown"), "{told}");
    assert!(!told.contains(&secret), "{told}");
}

/// Review focus 5: no card in the middle, and nothing left undecided.
#[test]
fn a_build_check_that_would_ask_does_not_run_after_a_change() {
    let project = Checked::new("asks", &["cargo test"]);
    let mut adapter = scripted(vec![
        vec![patch(&[("src/one.rs", "fn one() {}\n")])],
        vec![patch(&[("src/two.rs", "fn two() {}\n")])],
    ]);

    let result = ask(&project.engine, &project.repo, &mut adapter);

    assert!(result.command_proposal.is_none() && result.check_batch.is_none());
    assert_eq!(project.commands(), ["cargo test"]);
    assert_eq!(result.task.status, TaskStatus::Complete);
    assert!(
        audit_events(&project.repo, "command_proposal_stored")
            .iter()
            .all(|line| !line.contains(BUILD))
    );
}

#[test]
fn a_check_that_asks_asks_once_after_the_last_change() {
    let project = Checked::new("card", &[BUILD]);
    let mut adapter = scripted(vec![
        vec![patch(&[("src/one.rs", "fn one() {}\n")])],
        vec![patch(&[("src/two.rs", "fn two() {}\n")])],
    ]);

    let result = ask(&project.engine, &project.repo, &mut adapter);

    let batch = result.check_batch.expect("the card for the checks");
    assert_eq!(batch.checks.len(), 1);
    assert!(project.repo.join("src/two.rs").exists());
    assert_eq!(project.commands(), [BUILD, BUILD]);
}

#[test]
fn a_failure_at_the_end_is_repaired_without_a_review() {
    let project = Checked::new("repair", &[BUILD, "cargo test"]);
    let mut adapter = scripted(vec![
        vec![patch(&[("src/one.rs", "fn one() { BROKEN }\n")])],
        vec![],
        vec![patch(&[("src/one.rs", "fn one() {}\n")])],
    ]);

    let result = ask(&project.engine, &project.repo, &mut adapter);

    assert!(result.patch_proposal.is_none(), "{}", result.response);
    assert_eq!(read(&project.repo, "src/one.rs"), "fn one() {}\n");
    assert_eq!(result.task.status, TaskStatus::Complete);
    assert_eq!(outcome(&result), Some(VerificationOutcome::Passed));
    assert_eq!(project.attempts(&result), [0, 1]);
    assert!(audit_events(&project.repo, "patch_waits_for_review").is_empty());
    // The repair has a way back of its own, which is no message of the user.
    let tasks = tasks(&project.engine, &result);
    let checkpoint = project
        .engine
        .checkpoint_store
        .read_checkpoint_for_task(&result.session.repository_id, &tasks[1].id)
        .unwrap()
        .expect("the repair's checkpoint");
    assert_eq!(checkpoint.user_message_id, None);
    assert_eq!(checkpoint.files.len(), 1);
}

#[test]
fn several_changes_are_one_repair() {
    let project = Checked::new("one-repair", &[BUILD, "cargo test"]);
    let mut adapter = scripted(vec![
        vec![patch(&[("src/one.rs", "fn one() { BROKEN }\n")])],
        vec![],
        vec![patch(&[("src/one.rs", "fn one() { 1; BROKEN }\n")])],
        vec![patch(&[("src/one.rs", "fn one() { 2; BROKEN }\n")])],
        vec![patch(&[("src/one.rs", "fn one() { 2 }\n")])],
    ]);

    let result = ask(&project.engine, &project.repo, &mut adapter);

    assert_eq!(read(&project.repo, "src/one.rs"), "fn one() { 2 }\n");
    assert_eq!(outcome(&result), Some(VerificationOutcome::Passed));
    assert_eq!(project.attempts(&result), [0, 1]);
}

/// A written repair obeys the same stop as a reviewed one (spec 102).
#[test]
fn a_repair_that_repeats_itself_is_not_written_again() {
    let project = Checked::new("stalled", &[BUILD, "cargo test"]);
    let broken = "fn one() { BROKEN }\n";
    let still_broken = "fn one() { 1; BROKEN }\n";
    let mut adapter = scripted(vec![
        vec![patch(&[("src/one.rs", broken)])],
        vec![],
        vec![patch(&[("src/one.rs", still_broken)])],
        vec![],
        vec![patch(&[("src/one.rs", broken)])],
    ]);

    let result = ask(&project.engine, &project.repo, &mut adapter);

    assert!(result.patch_proposal.is_none());
    assert_eq!(outcome(&result), Some(VerificationOutcome::RepairStalled));
    assert_eq!(result.task.status, TaskStatus::Failed);
    assert_eq!(read(&project.repo, "src/one.rs"), still_broken);
}

/// A plan step's check that ran after the last change is not run again.
#[test]
fn the_check_of_a_step_counts_at_the_end() {
    let project = Checked::new("step", &[BUILD, "cargo test"]);
    let write = || vec![patch(&[("src/one.rs", "fn one() {}\n")])];
    let mut adapter = scripted(vec![
        vec![call(
            "propose_plan",
            serde_json::json!({"steps": [
                {"title": "Write it"},
                {"title": "Test it", "check": {"command": "cargo test", "workingDirectory": "",
                    "purpose": "tests the change", "required": true}},
            ]}),
        )],
        write(),
    ]);
    let paused = ask(&project.engine, &project.repo, &mut adapter);
    let plan = paused.plan_proposal.expect("the plan waits for approval");
    let done = || vec![call("complete_step", serde_json::json!({}))];
    let mut adapter = scripted(vec![
        write(),
        done(),
        vec![call(
            "run_command",
            serde_json::json!({"command": "cargo test", "reason": "Run the step's check"}),
        )],
        done(),
    ]);

    let result = with_sink(&CancelToken::new(), |sink| {
        project.engine.chat_orchestrator.resume_after_plan_decision(
            &plan.id,
            true,
            None,
            "tester",
            &mut adapter,
            sink,
        )
    })
    .expect("the resumed turn should run");

    assert_eq!(project.commands(), [BUILD, "cargo test"]);
    assert_eq!(result.task.status, TaskStatus::Complete);
}

/// A plan whose second step has to run the tests, approved and carried out
/// until the model answers after the tests failed. `then` is what the model
/// does in the turns that follow.
fn tests_of_a_step_fail(
    project: &Checked,
    written: &str,
    then: Vec<Vec<ToolCall>>,
) -> (ChatTurnResult, MockModelAdapter) {
    let mut adapter = scripted(vec![
        vec![call(
            "propose_plan",
            serde_json::json!({"steps": [
                {"title": "Write it"},
                {"title": "Test it", "check": {"command": "cargo test", "workingDirectory": "",
                    "purpose": "tests the change", "required": true}},
                {"title": "Describe it"},
            ]}),
        )],
        vec![patch(&[("src/one.rs", written)])],
    ]);
    let paused = ask(&project.engine, &project.repo, &mut adapter);
    let plan = paused.plan_proposal.expect("the plan waits for approval");
    let done = || vec![call("complete_step", serde_json::json!({}))];
    let mut rounds = vec![
        vec![patch(&[("src/one.rs", written)])],
        done(),
        vec![call(
            "run_command",
            serde_json::json!({"command": "cargo test", "reason": "Run the step's check"}),
        )],
        done(),
        vec![],
        // The answer to the reminder that steps are open.
        vec![],
    ];
    rounds.extend(then);
    let mut adapter = scripted(rounds);
    let result = with_sink(&CancelToken::new(), |sink| {
        project.engine.chat_orchestrator.resume_after_plan_decision(
            &plan.id,
            true,
            None,
            "tester",
            &mut adapter,
            sink,
        )
    })
    .expect("the resumed turn should run");
    (result, adapter)
}

fn steps(project: &Checked, result: &ChatTurnResult) -> Vec<StepStatus> {
    let plan = project
        .engine
        .session_store
        .read_task_plan(&result.session.id, &result.task.id)
        .unwrap()
        .expect("the plan");
    plan.steps
        .iter()
        .filter(|step| !step.id.starts_with("verify_"))
        .map(|step| step.status)
        .collect()
}

/// The step's own check failed before the task too. Nothing the model does can
/// make it pass, and the user could not accept the step either, so the task
/// stopped there for good.
#[test]
fn a_check_that_failed_before_the_task_does_not_hold_its_step() {
    let project = Checked::with_files(
        "failed-before",
        &[BUILD, "cargo test"],
        &[("src/old.rs", "fn old() { BROKEN }\n")],
    );

    let (result, _) = tests_of_a_step_fail(
        &project,
        "fn one() {}\n",
        vec![vec![call("complete_step", serde_json::json!({}))]],
    );

    assert_eq!(
        steps(&project, &result),
        [StepStatus::Completed; 3],
        "{}",
        result.response
    );
    assert_eq!(result.task.status, TaskStatus::Complete);
    assert_eq!(read(&project.repo, "src/old.rs"), "fn old() { BROKEN }\n");
    let report = project
        .engine
        .session_store
        .read_completion_report(&result.session.id, &result.task.id)
        .unwrap()
        .expect("the settled report");
    assert_eq!(report.accepted_failures.len(), 1, "{report:?}");
}

/// The default: tests ask first. Approving the comparison lets the plan go on,
/// and a user who declines the check is not asked for it again.
#[test]
fn a_check_that_asks_is_compared_after_an_approval_and_never_asked_twice() {
    for approves in [true, false] {
        let project = Checked::with_files(
            "asks-to-compare",
            &[BUILD],
            &[("src/old.rs", "fn old() { BROKEN }\n")],
        );
        let (paused, mut adapter) = tests_of_a_step_fail(
            &project,
            "fn one() {}\n",
            vec![vec![call("complete_step", serde_json::json!({}))]],
        );
        let command = paused.command_proposal.expect("the model's own run asks");
        let mut result = with_sink(&CancelToken::new(), |sink| {
            project
                .engine
                .chat_orchestrator
                .resume_after_command_decision(&command.id, true, "tester", &mut adapter, sink)
        })
        .unwrap();
        let mut cards = 0;
        while let Some(batch) = &result.check_batch {
            cards += 1;
            assert!(cards < 6, "the same card again and again");
            let decisions: Vec<(String, bool)> = batch
                .checks
                .iter()
                .map(|check| (check.id.clone(), approves))
                .collect();
            let id = batch.id.clone();
            result = with_sink(&CancelToken::new(), |sink| {
                project
                    .engine
                    .chat_orchestrator
                    .resume_after_check_decision(&id, &decisions, "tester", &mut adapter, sink)
            })
            .unwrap();
        }

        if approves {
            assert_eq!(steps(&project, &result), [StepStatus::Completed; 3]);
            assert_eq!(result.task.status, TaskStatus::Complete);
        } else {
            assert_eq!(cards, 1);
            assert_eq!(steps(&project, &result)[1], StepStatus::Blocked);
            assert_eq!(result.task.status, TaskStatus::Incomplete);
        }
    }
}

/// The same place with a failure of the task's own: it is repaired.
#[test]
fn a_check_that_the_task_broke_is_repaired_and_its_step_closes() {
    let project = Checked::new("broke-it", &[BUILD, "cargo test"]);

    let (result, _) = tests_of_a_step_fail(
        &project,
        "fn one() { BROKEN }\n",
        vec![
            vec![patch(&[("src/one.rs", "fn one() {}\n")])],
            vec![],
            vec![],
            vec![call("complete_step", serde_json::json!({}))],
        ],
    );

    assert_eq!(read(&project.repo, "src/one.rs"), "fn one() {}\n");
    assert_eq!(
        steps(&project, &result),
        [StepStatus::Completed; 3],
        "{}",
        result.response
    );
    assert_eq!(result.task.status, TaskStatus::Complete);
    assert!(project.attempts(&result).contains(&1), "a repair");
}

#[test]
fn a_stopped_turn_makes_no_checks_due() {
    let project = Checked::new("stopped", &[BUILD, "cargo test"]);
    let cancel = CancelToken::new();
    let mut adapter = meanwhile(
        2,
        vec![vec![patch(&[("src/one.rs", "fn one() {}\n")])]],
        |_| cancel.cancel(),
    );

    let result = ask_until(&project.engine, &project.repo, &mut adapter, &cancel);

    assert!(result.cancelled);
    assert_eq!(project.commands(), [BUILD]);
    assert!(
        project
            .events(&result)
            .iter()
            .all(|event| !matches!(event, VerificationEvent::Due { .. }))
    );
}

/// The files of an approved command are checked together with the changes.
#[test]
fn a_command_that_changes_a_file_is_checked_with_the_rest_at_the_end() {
    let project = Checked::new("command", &[BUILD, "cargo test"]);
    let mut adapter = scripted(vec![
        vec![patch(&[("src/one.rs", "fn one() {}\n")])],
        vec![call(
            "run_command",
            serde_json::json!({"command": "cargo fmt", "reason": "Format it"}),
        )],
    ]);
    let paused = ask(&project.engine, &project.repo, &mut adapter);
    let command = paused.command_proposal.expect("the command asks");
    let mut adapter = scripted(vec![vec![patch(&[("src/two.rs", "fn two() {}\n")])]]);

    let result = with_sink(&CancelToken::new(), |sink| {
        project
            .engine
            .chat_orchestrator
            .resume_after_command_decision(&command.id, true, "tester", &mut adapter, sink)
    })
    .expect("the resumed turn should run");

    assert_eq!(
        project.commands(),
        [BUILD, "cargo fmt", BUILD, "cargo test"]
    );
    assert_eq!(result.task.status, TaskStatus::Complete);
    let report = result.verification_report.expect("the report");
    for path in ["src/formatted.rs", "src/one.rs", "src/two.rs"] {
        assert!(report.files_changed.iter().any(|file| file == path));
    }
}

/// A written and a reviewed change in one task: each is verified once, and
/// what the model says after that is the end.
#[test]
fn a_task_with_a_reviewed_change_too_is_not_checked_twice() {
    let repo = temp_repo("mixed");
    let engine = engine_for(&repo);
    let mut adapter = scripted(vec![
        vec![patch(&[("src/one.rs", "text\n")])],
        vec![patch(&[("AGENTS.md", "Be brief.\n")])],
    ]);
    let asked = ask(&engine, &repo, &mut adapter);
    let review = asked.patch_proposal.expect("the instructions wait");
    engine
        .edit_orchestrator
        .apply_stored_patch(&repo, &review.patch_id, None, None, "tester", false)
        .unwrap();
    let started = |result: &ChatTurnResult| {
        engine
            .session_store
            .read_verification_events(&result.session.id, &[])
            .unwrap()
            .iter()
            .filter(|event| matches!(event, VerificationEvent::Started { .. }))
            .count()
    };

    // The model goes on after the review and has nothing left to do.
    let run = |adapter: &mut MockModelAdapter, session: &str| {
        with_sink(&CancelToken::new(), |sink| {
            engine
                .chat_orchestrator
                .verify_due(&repo, session, adapter, sink)
        })
        .expect("the verification should run")
    };
    let mut adapter = scripted(vec![]);
    let result = run(&mut adapter, &asked.session.id);
    assert_eq!(adapter.requests.len(), 1);
    assert_eq!(started(&result), 1);
    assert_eq!(result.task.status, TaskStatus::Complete);
}

/// The same, with one more written change after the review: that one gets the
/// last run, and the model is not sent back to work after it.
#[test]
fn a_change_after_a_reviewed_one_gets_the_last_run() {
    let repo = temp_repo("mixed-last");
    let engine = engine_for(&repo);
    let mut adapter = scripted(vec![vec![patch(&[("AGENTS.md", "Be brief.\n")])]]);
    let asked = ask(&engine, &repo, &mut adapter);
    let review = asked.patch_proposal.expect("the instructions wait");
    engine
        .edit_orchestrator
        .apply_stored_patch(&repo, &review.patch_id, None, None, "tester", false)
        .unwrap();

    let mut adapter = scripted(vec![vec![patch(&[("src/one.rs", "text\n")])]]);
    let result = with_sink(&CancelToken::new(), |sink| {
        engine
            .chat_orchestrator
            .verify_due(&repo, &asked.session.id, &mut adapter, sink)
    })
    .expect("the verification should run");

    assert_eq!(adapter.requests.len(), 2);
    assert_eq!(read(&repo, "src/one.rs"), "text\n");
    assert_eq!(
        outcome(&result),
        Some(VerificationOutcome::NoChecksAvailable)
    );
    assert_eq!(result.task.status, TaskStatus::Complete);
}

/// With nothing to run, the report says so instead of staying silent.
#[test]
fn a_task_without_any_check_says_that_nothing_was_checked() {
    for (path, expected) in [
        ("src/new.rs", VerificationOutcome::NoChecksAvailable),
        ("NOTES.md", VerificationOutcome::OnlyDocumentationChanged),
    ] {
        let repo = temp_repo("nothing");
        let engine = engine_for(&repo);
        let mut adapter = scripted(vec![vec![patch(&[(path, "text\n")])]]);

        let result = ask(&engine, &repo, &mut adapter);

        assert_eq!(outcome(&result), Some(expected), "{path}");
        assert_eq!(result.task.status, TaskStatus::Complete, "{path}");
    }
}
