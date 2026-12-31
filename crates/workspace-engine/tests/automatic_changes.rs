//! Changes are written at once and the turn goes on, per
//! `docs/specs/128_review_at_the_end/proposal.md` requirements 3, 4 and 6–10.
//!
//! Every test turns **Review after each patch** off itself: it is still on by
//! default. What a turn does with it on is in the tests that were there before.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use workspace_engine::hooks::{HookConfig, HookEvent, HookMode, HookSource};
use workspace_engine::plan::Evidence;
use workspace_engine::recovery::classify_session;
use workspace_engine::{
    CancelToken, ChatTurnResult, CheckpointRestoreOptions, Config, MockModelAdapter, ModelAdapter,
    ModelRequest, ModelRun, SessionMode, TaskStatus, ToolCall, TurnProgress, TurnSink,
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
        .read_checkpoint_for_task(&result.session.repository_id, &result.task.id)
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
