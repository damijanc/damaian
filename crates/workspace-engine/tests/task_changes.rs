//! What a whole task changed, and **Undo**, per
//! `docs/specs/128_review_at_the_end/proposal.md` requirements 15 to 18.
//!
//! Every test turns **Review after each patch** off itself.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use workspace_engine::{
    CancelToken, ChangedLines, ChatTurnResult, CommitCandidateSource, Config, MockModelAdapter,
    ModelAdapter, ModelRequest, ModelRun, SecretScanner, TaskChanges, TaskFileStatus, TaskStatus,
    TaskUndo, ToolCall, TurnProgress, TurnSink, VerificationEvent, WorkspaceEngine,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

/// A project with a file in Git, `src/a.rs`, and one the user is still working
/// on, `src/draft.rs`.
struct Project {
    repo: PathBuf,
    engine: WorkspaceEngine,
}

impl Project {
    fn new(name: &str) -> Self {
        Self::with(name, |_| {})
    }

    fn with(name: &str, adjust: impl FnOnce(&mut Config)) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let repo = std::env::temp_dir().join(format!(
            "damaian-task-changes-{name}-{now}-{}",
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(repo.join("src/a.rs"), "fn a() {}\n").unwrap();
        fs::write(repo.join(".gitignore"), ".damaian\n").unwrap();
        for args in [
            &["init", "--quiet"][..],
            &["config", "user.email", "test@damaian.invalid"],
            &["config", "user.name", "Damaian Test"],
            &["config", "commit.gpgsign", "false"],
            &["add", "."],
            &["commit", "--quiet", "-m", "start"],
        ] {
            let output = Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "git {args:?}: {output:?}");
        }
        fs::write(repo.join("src/draft.rs"), "// not committed\n").unwrap();
        let mut config = Config {
            data_dir: repo.join(".damaian"),
            enable_index_watcher: false,
            require_approval_for_file_edits: false,
            ..Config::default()
        };
        adjust(&mut config);
        let engine = engine_of(config);
        Self { repo, engine }
    }

    /// The app is closed and opened again.
    fn restart(&mut self) {
        self.engine = engine_of(self.engine.config.clone());
    }

    /// What **Continue** records before it sends the request again.
    fn crash(&self, result: &ChatTurnResult) {
        self.engine
            .session_store
            .mark_task_superseded(&result.session.id, &result.task.id, "continued")
            .unwrap();
    }

    fn read(&self, path: &str) -> Option<String> {
        fs::read_to_string(self.repo.join(path)).ok()
    }

    fn write(&self, path: &str, content: &str) {
        fs::write(self.repo.join(path), content).unwrap();
    }

    fn send(
        &self,
        session: Option<&str>,
        prompt: &str,
        adapter: &mut dyn ModelAdapter,
        cancel: &CancelToken,
    ) -> ChatTurnResult {
        with_sink(cancel, |sink| {
            self.engine.chat_orchestrator.ask_with_session(
                &self.repo,
                prompt,
                &[],
                session,
                adapter,
                sink,
            )
        })
        .expect("the turn should run")
    }

    /// One task that makes the changes one after the other.
    fn change(&self, changes: &[&[(&str, Option<&str>)]]) -> ChatTurnResult {
        self.change_in(None, "Change it", changes)
    }

    fn change_in(
        &self,
        session: Option<&str>,
        prompt: &str,
        changes: &[&[(&str, Option<&str>)]],
    ) -> ChatTurnResult {
        let mut adapter = scripted(changes.iter().map(|files| vec![patch(files)]).collect());
        let result = self.send(session, prompt, &mut adapter, &CancelToken::new());
        assert!(result.patch_proposal.is_none(), "{}", result.response);
        result
    }

    fn approve_command(
        &self,
        paused: &ChatTurnResult,
        adapter: &mut dyn ModelAdapter,
    ) -> ChatTurnResult {
        let command = paused.command_proposal.as_ref().expect("the command asks");
        with_sink(&CancelToken::new(), |sink| {
            self.engine.chat_orchestrator.resume_after_command_decision(
                &command.id,
                true,
                "tester",
                adapter,
                sink,
            )
        })
        .expect("the resumed turn should run")
    }

    fn changes(&self, result: &ChatTurnResult) -> TaskChanges {
        self.engine
            .checkpoint_store
            .task_changes(&self.repo, &result.session.id, &result.task.id)
            .unwrap()
    }

    fn undo(&self, result: &ChatTurnResult, path: Option<&str>) -> TaskUndo {
        self.try_undo(result, path).unwrap()
    }

    fn try_undo(
        &self,
        result: &ChatTurnResult,
        path: Option<&str>,
    ) -> workspace_engine::Result<TaskUndo> {
        self.engine.checkpoint_store.undo_task_changes(
            &self.repo,
            &result.session.id,
            &result.task.id,
            path,
            "tester",
        )
    }

    /// Which source the commit draft names for a file, and whether it is
    /// selected.
    fn commit_source(&self, result: &ChatTurnResult, path: &str) -> (CommitCandidateSource, bool) {
        self.engine
            .commit
            .prepare(&self.repo, &result.session.id)
            .unwrap()
            .candidates
            .into_iter()
            .find(|candidate| candidate.path == path)
            .map(|candidate| (candidate.source, candidate.selected_by_default))
            .unwrap_or_else(|| panic!("{path} is not in the draft"))
    }

    fn assert_as_before(&self) {
        assert_eq!(self.read("src/a.rs").as_deref(), Some("fn a() {}\n"));
        assert_eq!(
            self.read("src/draft.rs").as_deref(),
            Some("// not committed\n")
        );
    }
}

fn engine_of(config: Config) -> WorkspaceEngine {
    let mut engine = WorkspaceEngine::new(config);
    engine.chat_orchestrator.disable_setup_step_for_tests();
    engine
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

fn call(name: &str, arguments: serde_json::Value) -> ToolCall {
    ToolCall {
        id: format!("call_{}", COUNTER.fetch_add(1, Ordering::Relaxed)),
        name: name.to_string(),
        arguments_json: arguments.to_string(),
    }
}

/// `None` deletes the file.
fn patch(files: &[(&str, Option<&str>)]) -> ToolCall {
    let files: Vec<_> = files
        .iter()
        .map(|(path, content)| match content {
            Some(content) => serde_json::json!({"path": path, "content": content}),
            None => serde_json::json!({"path": path, "status": "deleted", "content": ""}),
        })
        .collect();
    call(
        "propose_patch",
        serde_json::json!({"summary": "Change it", "files": files}),
    )
}

fn command(line: &str) -> ToolCall {
    call(
        "run_command",
        serde_json::json!({"command": line, "reason": "Needed"}),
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
    action: Box<dyn FnMut() + 'a>,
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
            (self.action)();
        }
        self.model
            .stream_response(request, cancel, on_token, on_wait)
    }
}

fn meanwhile<'a>(
    before: u32,
    rounds: Vec<Vec<ToolCall>>,
    action: impl FnMut() + 'a,
) -> Meanwhile<'a> {
    Meanwhile {
        model: scripted(rounds),
        before,
        action: Box::new(action),
        seen: 0,
    }
}

fn paths(changes: &TaskChanges) -> Vec<&str> {
    changes
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect()
}

/// Acceptance criterion 1, in the engine.
#[test]
fn six_files_are_one_task_and_go_back_byte_for_byte() {
    let project = Project::new("six");
    // Windows line ends, no line end at the end, and a script that runs.
    project.write("src/crlf.txt", "one\r\ntwo");
    project.write("src/run.sh", "#!/bin/sh\n");
    fs::set_permissions(
        project.repo.join("src/run.sh"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();

    let result = project.change(&[
        &[
            ("src/a.rs", Some("fn a() {}\nfn b() {}\n")),
            ("src/draft.rs", Some("// done\n")),
        ],
        &[
            ("src/crlf.txt", Some("three")),
            ("src/run.sh", Some("#!/bin/sh\necho\n")),
        ],
        &[
            ("src/new.rs", Some("fn new() {}\n")),
            ("src/deep/new.rs", Some("1\n2\n")),
        ],
    ]);

    let changes = project.changes(&result);
    assert_eq!(
        paths(&changes),
        [
            "src/a.rs",
            "src/crlf.txt",
            "src/deep/new.rs",
            "src/draft.rs",
            "src/new.rs",
            "src/run.sh"
        ]
    );
    assert_eq!(changes.files[0].status, TaskFileStatus::Modified);
    assert_eq!(
        changes.files[0].lines,
        Some(ChangedLines {
            added: 1,
            removed: 0
        })
    );
    assert_eq!(changes.files[2].status, TaskFileStatus::Added);
    assert_eq!(
        changes.files[3].lines,
        Some(ChangedLines {
            added: 1,
            removed: 1
        })
    );
    assert!(
        changes
            .files
            .iter()
            .all(|file| !file.by_command && !file.changed_by_others)
    );
    assert!(!changes.undone && !changes.expired && changes.commands_covered);

    let undo = project.undo(&result, None);

    assert_eq!(undo.restored_files.len(), 4);
    assert_eq!(undo.deleted_files, ["src/deep/new.rs", "src/new.rs"]);
    project.assert_as_before();
    assert_eq!(project.read("src/crlf.txt").as_deref(), Some("one\r\ntwo"));
    let mode = fs::metadata(project.repo.join("src/run.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o755);
    let changes = project.changes(&result);
    assert!(changes.undone && changes.files.is_empty());
}

const PLAN: &str = r#"{"steps": [{"title": "One"}, {"title": "Two"}, {"title": "Three"}]}"#;

/// Acceptance criterion 2 and review focus 1: three turns, a stop and a
/// restart in between, uncommitted work, and a command.
#[test]
fn three_turns_with_a_stop_and_a_restart_are_one_task() {
    let mut project = Project::new("turns");
    let plan = call("propose_plan", serde_json::from_str(PLAN).unwrap());
    let first = || vec![patch(&[("src/draft.rs", Some("// one\n"))])];
    let paused = project.send(
        None,
        "Change it",
        &mut scripted(vec![vec![plan], first()]),
        &CancelToken::new(),
    );
    let proposal = paused.plan_proposal.expect("the plan waits for approval");
    let cancel = CancelToken::new();
    let stopped = with_sink(&cancel, |sink| {
        project.engine.chat_orchestrator.resume_after_plan_decision(
            &proposal.id,
            true,
            None,
            "tester",
            &mut meanwhile(2, vec![first()], || cancel.cancel()),
            sink,
        )
    })
    .unwrap();
    assert!(stopped.cancelled);
    assert_eq!(paths(&project.changes(&stopped)), ["src/draft.rs"]);

    project.restart();
    let session = stopped.session.id.clone();
    let paused = project.send(
        Some(&session),
        "continue",
        &mut scripted(vec![
            vec![patch(&[("src/draft.rs", Some("// two\n"))])],
            vec![command("echo three > src/draft.rs")],
        ]),
        &CancelToken::new(),
    );
    // The command changed a file, so its check runs, and Damaian goes on with
    // the plan in a third turn.
    let last = patch(&[
        ("src/draft.rs", Some("// four\n")),
        ("src/a.rs", Some("fn z() {}\n")),
    ]);
    let third = project.approve_command(
        &paused,
        &mut meanwhile(3, vec![vec![], vec![last]], || {
            assert_eq!(project.read("src/draft.rs").as_deref(), Some("// four\n"));
        }),
    );
    let tasks = project.changes(&third).task_ids;
    assert!(tasks.len() >= 3, "{tasks:?}");
    assert!(tasks.contains(&stopped.task.id) && tasks.contains(&paused.task.id));

    // The same from every turn.
    let changes = project.changes(&third);
    assert_eq!(project.changes(&stopped), changes);
    assert_eq!(paths(&changes), ["src/a.rs", "src/draft.rs"]);
    assert!(changes.files[1].by_command && !changes.files[0].by_command);
    assert!(changes.files.iter().all(|file| !file.changed_by_others));

    let undo = project.undo(&third, None);

    assert_eq!(undo.restored_files, ["src/a.rs", "src/draft.rs"]);
    project.assert_as_before();
}

/// P1: a new request is a new task, with a way back of its own.
#[test]
fn a_new_request_is_another_task() {
    let project = Project::new("another");
    let first = project.change(&[&[("src/a.rs", Some("fn b() {}\n"))]]);
    let second = project.change_in(
        Some(&first.session.id),
        "And now something else",
        &[&[("src/a.rs", Some("fn c() {}\n"))]],
    );

    // Each request, and the checks at its end.
    let tasks = project.changes(&second).task_ids;
    assert_eq!(tasks.len(), 2);
    assert!(!tasks.contains(&first.task.id));
    // The older one cannot go back over the newer one.
    assert_eq!(project.undo(&first, None).conflicted_files, ["src/a.rs"]);
    assert_eq!(project.read("src/a.rs").as_deref(), Some("fn c() {}\n"));

    project.undo(&second, None);
    assert_eq!(project.read("src/a.rs").as_deref(), Some("fn b() {}\n"));
    project.undo(&first, None);
    project.assert_as_before();
}

/// What comes after an undo is not the undone task's, whoever wrote it.
#[test]
fn an_undone_task_stays_undone_when_its_files_change_again() {
    let project = Project::new("stays-undone");
    let first = project.change(&[&[("src/a.rs", Some("fn b() {}\n"))]]);
    project.undo(&first, None);
    let second = project.change_in(
        Some(&first.session.id),
        "And now something else",
        &[&[("src/a.rs", Some("fn c() {}\n"))]],
    );

    let changes = project.changes(&first);
    assert!(changes.undone && changes.files.is_empty(), "{changes:?}");
    assert_eq!(project.undo(&first, None), Default::default());
    assert_eq!(project.read("src/a.rs").as_deref(), Some("fn c() {}\n"));
    assert_eq!(paths(&project.changes(&second)), ["src/a.rs"]);
}

/// **Continue** after a crash sends the request again. With no plan there is
/// nothing else that says it is the same work.
#[test]
fn a_request_sent_again_after_a_crash_is_the_same_task() {
    let mut project = Project::new("crash");
    let first = project.change(&[&[("src/a.rs", Some("fn b() {}\n"))]]);
    project.crash(&first);
    project.restart();
    let second = project.change_in(
        Some(&first.session.id),
        &first.task.user_prompt,
        &[&[("src/a.rs", Some("fn c() {}\n"))]],
    );

    let tasks = project.changes(&second).task_ids;
    assert!(tasks.contains(&first.task.id) && tasks.contains(&second.task.id));
    assert_eq!(project.changes(&first).task_ids, tasks);
    project.undo(&first, None);
    project.assert_as_before();
}

/// Acceptance criterion 6 and review focus 4.
#[test]
fn a_file_the_user_changed_since_stops_the_undo() {
    let project = Project::new("since");
    let result = project.change(&[&[
        ("src/a.rs", Some("fn b() {}\n")),
        ("src/new.rs", Some("fn new() {}\n")),
    ]]);
    project.write("src/new.rs", "fn mine() {}\n");

    let changes = project.changes(&result);
    assert!(!changes.files[0].changed_by_others && changes.files[1].changed_by_others);
    let undo = project.undo(&result, None);

    assert_eq!(undo.conflicted_files, ["src/new.rs"]);
    assert!(undo.restored_files.is_empty() && undo.deleted_files.is_empty());
    assert_eq!(project.read("src/a.rs").as_deref(), Some("fn b() {}\n"));
    assert_eq!(
        project.read("src/new.rs").as_deref(),
        Some("fn mine() {}\n")
    );
    assert!(!project.changes(&result).undone);
    // The other file can still go back alone.
    project.undo(&result, Some("src/a.rs"));
    project.assert_as_before();
}

/// The user's work between two changes of the task is in no checkpoint that an
/// undo of the whole task would use, so it must not run.
#[test]
fn work_of_the_user_between_two_changes_is_not_lost() {
    // In one turn: Damaian, the user, Damaian.
    let project = Project::new("between");
    let mut adapter = meanwhile(
        2,
        vec![
            vec![patch(&[("src/a.rs", Some("fn b() {}\n"))])],
            vec![patch(&[("src/a.rs", Some("fn mine() {}\nfn b() {}\n"))])],
        ],
        || project.write("src/a.rs", "fn mine() {}\n"),
    );
    let result = project.send(None, "Change it", &mut adapter, &CancelToken::new());

    assert!(project.changes(&result).files[0].changed_by_others);
    assert_eq!(project.undo(&result, None).conflicted_files, ["src/a.rs"]);
    assert!(project.read("src/a.rs").unwrap().contains("mine"));

    // After Damaian's last change of this file, but before the turn ends.
    let project = Project::new("before-the-end");
    let mut adapter = meanwhile(
        2,
        vec![
            vec![patch(&[("src/a.rs", Some("fn b() {}\n"))])],
            vec![patch(&[("src/other.rs", Some("text\n"))])],
        ],
        || project.write("src/a.rs", "fn mine() {}\n"),
    );
    let result = project.send(None, "Change it", &mut adapter, &CancelToken::new());

    assert_eq!(project.undo(&result, None).conflicted_files, ["src/a.rs"]);
    assert_eq!(project.read("src/a.rs").as_deref(), Some("fn mine() {}\n"));
}

/// The same between two turns, where each has a checkpoint of its own.
#[test]
fn work_of_the_user_between_two_turns_is_not_lost() {
    let project = Project::new("between-turns");
    let first = project.change(&[&[("src/a.rs", Some("fn b() {}\n"))]]);
    project.crash(&first);
    project.write("src/a.rs", "fn mine() {}\n");
    let second = project.change_in(
        Some(&first.session.id),
        &first.task.user_prompt,
        &[&[("src/a.rs", Some("fn mine() {}\nfn c() {}\n"))]],
    );

    assert!(project.changes(&second).task_ids.contains(&first.task.id));
    assert_eq!(project.undo(&second, None).conflicted_files, ["src/a.rs"]);
    assert!(project.read("src/a.rs").unwrap().contains("mine"));
}

#[test]
fn a_file_back_at_its_start_is_no_change() {
    let project = Project::new("back");
    let result = project.change(&[
        &[
            ("src/new.rs", Some("fn new() {}\n")),
            ("src/a.rs", Some("fn b() {}\n")),
        ],
        &[("src/new.rs", None), ("src/a.rs", Some("fn a() {}\n"))],
    ]);

    let changes = project.changes(&result);
    assert!(changes.files.is_empty() && !changes.undone);
    // What the user writes there now is theirs.
    project.write("src/a.rs", "fn mine() {}\n");
    assert!(project.changes(&result).files.is_empty());
    assert_eq!(project.undo(&result, None), Default::default());
    assert_eq!(project.read("src/a.rs").as_deref(), Some("fn mine() {}\n"));
}

#[test]
fn one_file_and_then_all_and_then_new_work() {
    let project = Project::new("one");
    let result = project.change(&[&[
        ("src/a.rs", Some("fn b() {}\n")),
        ("src/draft.rs", None),
        ("src/new.rs", Some("fn new() {}\n")),
    ]]);

    let undo = project.undo(&result, Some("src/draft.rs"));
    assert_eq!(undo.restored_files, ["src/draft.rs"]);
    let changes = project.changes(&result);
    assert_eq!(paths(&changes), ["src/a.rs", "src/new.rs"]);
    assert!(!changes.undone);
    project.undo(&result, None);
    project.assert_as_before();
    assert_eq!(project.read("src/new.rs"), None);
    assert!(project.changes(&result).undone);
    assert!(project.try_undo(&result, Some("src/other.rs")).is_err());

    // The task goes on after its undo: the line stands for the new work only.
    project.crash(&result);
    project.write("src/a.rs", "fn mine() {}\n");
    let again = project.change_in(
        Some(&result.session.id),
        &result.task.user_prompt,
        &[&[("src/a.rs", Some("fn mine() {}\nfn c() {}\n"))]],
    );
    let changes = project.changes(&again);
    assert_eq!(paths(&changes), ["src/a.rs"]);
    assert!(!changes.undone && !changes.files[0].changed_by_others);
    project.undo(&again, None);
    assert_eq!(project.read("src/a.rs").as_deref(), Some("fn mine() {}\n"));
}

/// Requirement 18, also for a command that the user let run before.
#[test]
fn files_that_a_command_changed_are_named_and_go_back() {
    let project = Project::new("command");
    fs::write(project.repo.join("src/image.bin"), [0, 159, 146]).unwrap();
    let lines = "echo generated > src/generated.rs; rm src/a.rs; echo 1 > src/image.bin";
    let paused = project.send(
        None,
        "Generate it",
        &mut scripted(vec![vec![command(lines)]]),
        &CancelToken::new(),
    );
    let result = project.approve_command(&paused, &mut scripted(vec![]));

    let changes = project.changes(&result);
    assert_eq!(
        paths(&changes),
        ["src/a.rs", "src/generated.rs", "src/image.bin"]
    );
    assert_eq!(changes.files[2].lines, None);
    assert_eq!(changes.files[0].status, TaskFileStatus::Deleted);
    assert!(
        changes
            .files
            .iter()
            .all(|file| file.by_command && !file.changed_by_others)
    );
    project.undo(&result, None);
    project.assert_as_before();
    assert_eq!(project.read("src/generated.rs"), None);
    assert_eq!(
        fs::read(project.repo.join("src/image.bin")).unwrap(),
        [0, 159, 146]
    );

    let project = Project::with("allowed", |config| {
        config.command_allowlist = vec!["./format".to_string()];
    });
    project.write("format", "#!/bin/sh\necho formatted > src/a.rs\n");
    fs::set_permissions(
        project.repo.join("format"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let mut adapter = scripted(vec![
        vec![patch(&[("src/a.rs", Some("fn b() {}\n"))])],
        vec![command("./format")],
    ]);
    let result = project.send(None, "Format it", &mut adapter, &CancelToken::new());

    assert!(result.command_proposal.is_none(), "{}", result.response);
    assert_eq!(project.read("src/a.rs").as_deref(), Some("formatted\n"));
    let changes = project.changes(&result);
    assert_eq!(paths(&changes), ["src/a.rs"]);
    assert!(changes.files[0].by_command && !changes.files[0].changed_by_others);
    project.undo(&result, None);
    project.assert_as_before();
}

#[test]
fn a_task_whose_copies_are_gone_can_no_longer_be_undone() {
    let project = Project::new("gone");
    let result = project.change(&[&[("src/a.rs", Some("fn b() {}\n"))]]);
    let store = &project.engine.checkpoint_store;
    for mut manifest in store
        .list_checkpoints(&result.session.repository_id)
        .unwrap()
    {
        manifest.created_at_ms = 0;
        let file = project.repo.join(format!(
            ".damaian/checkpoints/{}/manifests/{}.json",
            manifest.repository_id, manifest.checkpoint_id
        ));
        fs::write(file, serde_json::to_string(&manifest).unwrap()).unwrap();
    }
    project
        .engine
        .checkpoint_store
        .cleanup(&result.session.repository_id, None)
        .unwrap();

    assert!(project.changes(&result).expired);
    let error = project.try_undo(&result, None).unwrap_err().to_string();
    assert!(error.contains("can no longer be undone"), "{error}");
    assert_eq!(project.read("src/a.rs").as_deref(), Some("fn b() {}\n"));
}

/// Requirement 17: the model learns it with the next message, once.
#[test]
fn the_model_learns_of_an_undo_with_the_next_message_only() {
    let project = Project::new("told");
    let result = project.change(&[&[("src/a.rs", Some("fn b() {}\n"))]]);
    project.undo(&result, None);

    let told = |prompt: &str| {
        let mut adapter = scripted(vec![]);
        project.send(
            Some(&result.session.id),
            prompt,
            &mut adapter,
            &CancelToken::new(),
        );
        adapter.requests[0]
            .messages
            .iter()
            .any(|message| message.content.contains("took back changes"))
    };
    assert!(told("What now?"));
    assert!(!told("And now?"));
    // The conversation itself stays.
    let messages = project
        .engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    assert_eq!(messages[0].content, "Change it");
}

#[test]
fn a_file_is_shown_against_its_state_before_the_task_without_credentials() {
    let project = Project::new("diff");
    let secret = ["ghp", "_", "1234567890abcdefghijklmnopqrstuvwxyzAB"].concat();
    project.write("src/draft.rs", &format!("let key = \"{secret}\";\nold\n"));
    let result = project.change(&[
        &[("src/draft.rs", Some("middle\n"))],
        &[("src/draft.rs", Some("new\n"))],
    ]);
    let diff = |path: &str| {
        project
            .engine
            .checkpoint_store
            .task_file_diff(
                &project.repo,
                &result.session.id,
                &result.task.id,
                path,
                &SecretScanner::new(Vec::new()),
            )
            .unwrap()
    };

    let text = diff("src/draft.rs").expect("a text file").text;
    assert!(text.contains("-old") && text.contains("+new"), "{text}");
    assert!(
        !text.contains("middle") && !text.contains(&secret),
        "{text}"
    );
}

#[test]
fn an_unknown_task_is_an_error() {
    let project = Project::new("unknown");
    let result = project.change(&[]);
    let store = &project.engine.checkpoint_store;
    assert!(
        store
            .task_changes(&project.repo, &result.session.id, "task_x")
            .is_err()
    );
    assert!(project.changes(&result).files.is_empty());
}

/// Requirement 15: one entry per task, whatever its number of patches, and
/// nothing for a session in which the user reviews each patch.
#[test]
fn a_session_lists_its_tasks_with_the_newest_first() {
    let project = Project::new("list");
    let first = project.change(&[
        &[("src/a.rs", Some("fn b() {}\n"))],
        &[("src/one.rs", Some("fn one() {}\n"))],
    ]);
    let session = first.session.id.clone();
    let second = project.change_in(
        Some(&session),
        "And now something else",
        &[&[("src/two.rs", Some("fn two() {}\n"))]],
    );

    let store = &project.engine.checkpoint_store;
    let tasks = store.session_task_changes(&project.repo, &session).unwrap();
    assert_eq!(tasks.len(), 2, "{tasks:?}");
    assert!(tasks[0].latest && !tasks[1].latest);
    assert!(tasks[0].changes.task_ids.contains(&second.task.id));
    assert_eq!(paths(&tasks[0].changes), ["src/two.rs"]);
    assert_eq!(paths(&tasks[1].changes), ["src/a.rs", "src/one.rs"]);
    // The patches have no lines of their own after a reload.
    let shown = project
        .engine
        .edit_orchestrator
        .session_patches(&session)
        .unwrap();
    assert!(shown.is_empty(), "{shown:?}");
}

#[test]
fn a_task_that_waits_for_the_user_is_unfinished() {
    let project = Project::new("unfinished");
    let mut adapter = scripted(vec![
        vec![patch(&[("src/a.rs", Some("fn b() {}\n"))])],
        vec![command("printf 'made' > made.txt")],
    ]);
    let paused = project.send(None, "Change it", &mut adapter, &CancelToken::new());
    assert!(paused.command_proposal.is_some());
    let tasks = project
        .engine
        .checkpoint_store
        .session_task_changes(&project.repo, &paused.session.id)
        .unwrap();
    assert!(tasks[0].unfinished && tasks[0].latest, "{tasks:?}");
}

/// The build check may ask before the verification has started. Its turn is
/// part of the task all the same.
#[test]
fn checks_that_wait_for_the_user_belong_to_the_task() {
    let project = Project::new("waiting-checks");
    let result = project.change(&[&[("src/a.rs", Some("fn b() {}\n"))]]);
    let store = &project.engine.session_store;
    let session = &result.session.id;
    store
        .append_verification_event(
            session,
            &VerificationEvent::Due {
                task_id: result.task.id.clone(),
                patch_id: String::new(),
                paths: vec!["src/a.rs".to_string()],
                checks: Vec::new(),
            },
        )
        .unwrap();
    let checks = store.create_task(session, "Check", "mock", "mock").unwrap();
    store
        .update_task_status(&checks, TaskStatus::Validating, None)
        .unwrap();
    store
        .update_task_status(&checks, TaskStatus::WaitingForApproval, None)
        .unwrap();

    let tasks = project
        .engine
        .checkpoint_store
        .session_task_changes(&project.repo, session)
        .unwrap();
    assert_eq!(tasks.len(), 1);
    assert!(tasks[0].latest && tasks[0].unfinished, "{tasks:?}");
}

/// Requirement 19.
#[test]
fn the_commit_draft_says_what_nobody_has_looked_at() {
    let project = Project::new("commit");
    let mut adapter = scripted(vec![
        vec![patch(&[
            ("src/a.rs", Some("fn b() {}\n")),
            ("src/new.rs", Some("fn new() {}\n")),
        ])],
        vec![command("printf 'made' > made.txt")],
    ]);
    let paused = project.send(None, "Change it", &mut adapter, &CancelToken::new());
    let result = project.approve_command(&paused, &mut adapter);

    let unseen = (CommitCandidateSource::ChangedByDamaian, true);
    for path in ["src/a.rs", "src/new.rs", "made.txt"] {
        assert_eq!(project.commit_source(&result, path), unseen, "{path}");
    }
    let draft = project.commit_source(&result, "src/draft.rs");
    assert!(!draft.1, "the user's own work is not selected: {draft:?}");

    project
        .engine
        .checkpoint_store
        .mark_task_changes_reviewed(&project.repo, &result.session.id, &result.task.id)
        .unwrap();
    let seen = (CommitCandidateSource::AcceptedPatch, true);
    for path in ["src/a.rs", "src/new.rs", "made.txt"] {
        assert_eq!(project.commit_source(&result, path), seen, "{path}");
    }

    // What came after the review has not been looked at.
    let later = project.change_in(
        Some(&result.session.id),
        "And now something else",
        &[&[("src/a.rs", Some("fn c() {}\n"))]],
    );
    assert_eq!(project.commit_source(&later, "src/a.rs"), unseen);
    assert_eq!(project.commit_source(&later, "src/new.rs"), seen);
    // The user's own edit on top of it is not Damaian's.
    project.write("src/a.rs", "fn mine() {}\n");
    assert!(!project.commit_source(&later, "src/a.rs").1);
}

/// An undo leaves the user's own uncommitted work behind, and the draft must
/// not offer it as a change of Damaian.
#[test]
fn an_undone_file_is_the_users_in_the_commit_draft() {
    let project = Project::new("undone-commit");
    let result = project.change(&[&[("src/draft.rs", Some("// changed\n"))]]);
    assert!(project.commit_source(&result, "src/draft.rs").1);
    project.undo(&result, None);
    project.assert_as_before();
    let source = project.commit_source(&result, "src/draft.rs");
    assert_eq!(source, (CommitCandidateSource::Untracked, false));
}

/// A model once sent `old_text` and `new_text`, the form of `edit_file`, to
/// `propose_patch`. The missing `content` was taken as an empty text, so the
/// whole file was lost and the call was reported as done.
#[test]
fn a_proposal_without_content_never_empties_a_file() {
    let original = (0..12)
        .map(|line| format!("fn f{line}() {{}}\n"))
        .collect::<String>();
    let refused = [
        serde_json::json!({"path": "src/a.rs", "old_text": "fn f0() {}\n", "new_text": "fn g() {}\n"}),
        serde_json::json!({"path": "src/a.rs", "content": null}),
        serde_json::json!({"path": "src/a.rs", "content": ["fn g() {}"]}),
        serde_json::json!({"path": "src/a.rs", "content": ""}),
        serde_json::json!({"path": "src/a.rs", "content": " \n\n", "status": "modified"}),
    ];
    for file in refused {
        let project = Project::new("no-content");
        project.write("src/a.rs", &original);
        // A good file in the same call is not written either.
        let call = call(
            "propose_patch",
            serde_json::json!({
                "summary": "Change it",
                "files": [{"path": "src/new.rs", "content": "fn n() {}\n"}, file]
            }),
        );
        let result = project.send(
            None,
            "Change it",
            &mut scripted(vec![vec![call]]),
            &CancelToken::new(),
        );

        assert!(result.patch_proposal.is_none(), "{file}");
        assert_eq!(project.read("src/a.rs"), Some(original.clone()), "{file}");
        assert_eq!(project.read("src/new.rs"), None, "{file}");
        let log = project
            .repo
            .join(".damaian/sessions")
            .join(format!("{}.jsonl", result.session.id));
        let told = fs::read_to_string(log).unwrap().lines().any(|line| {
            ["Nothing was changed", "src/a.rs", "edit_file", "deleted"]
                .iter()
                .all(|part| line.contains(part))
        });
        assert!(told, "the model is not told what to do instead: {file}");
    }
}

#[test]
fn files_can_still_be_deleted_and_created_empty() {
    let project = Project::new("empty-on-purpose");
    let call = call(
        "propose_patch",
        serde_json::json!({
            "summary": "Change it",
            "files": [
                {"path": "src/a.rs", "status": "deleted"},
                {"path": "src/mod.rs", "content": ""}
            ]
        }),
    );
    project.send(
        None,
        "Change it",
        &mut scripted(vec![vec![call]]),
        &CancelToken::new(),
    );

    assert_eq!(project.read("src/a.rs"), None);
    assert_eq!(project.read("src/mod.rs").as_deref(), Some(""));
}
