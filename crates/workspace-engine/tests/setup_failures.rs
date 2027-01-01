//! What follows when a check of a setup fails or cannot run (spec 122 Task 8,
//! requirements 14 to 16, 19 and 20).
//!
//! The model is scripted, and so are `docker`, `pnpm` and the other programs:
//! they are small scripts in a folder of their own. No container starts.

use serde_json::json;
use std::cell::{Cell, RefCell};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use workspace_engine::check_failure::SetupRun;
use workspace_engine::{
    CancelToken, ChatTurnResult, CheckId, CheckKind, CheckOutcome, CommandOrigin,
    CompletionReasonCode, Config, MockModelAdapter, PausedTurns, ProjectSetup, RunsIn,
    SecretScanner, SetupCommand, SetupPart, SetupStore, TaskStatus, ToolCall, TurnSink,
    VerdictKind, VerificationActionKind, VerificationEvent, VerificationOutcome,
    VerificationReport, WorkspaceEngine, fold_verification, repository_id_for_root,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

const PREPARE_TITLE: &str = "The checks may need something first";

fn temp_dir(name: &str) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damaian-setup-failures-{name}-{now}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).unwrap();
    fs::canonicalize(dir).unwrap()
}

fn script(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn git(repository: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(repository)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
}

fn make_repository(root: &Path) {
    git(root, &["init", "--quiet"]);
    git(root, &["config", "user.email", "test@damaian.invalid"]);
    git(root, &["config", "user.name", "Damaian Test"]);
    git(root, &["config", "commit.gpgsign", "false"]);
    git(root, &["add", "."]);
    git(root, &["commit", "--quiet", "-m", "fixture"]);
}

/// A folder with a data directory of its own. `bin` comes first on the `PATH`
/// of its commands and holds the scripted programs; `state` is where these keep
/// what they did, as `$STATE`.
struct Project {
    root: PathBuf,
    data_dir: PathBuf,
    engine: WorkspaceEngine,
    /// The title and the commands of each card, in order.
    cards: RefCell<Vec<(Option<String>, Vec<String>)>>,
    /// What the model was asked, as the number of requests.
    asked: RefCell<usize>,
    /// The model only answers, instead of proposing a change.
    only_answers: Cell<bool>,
}

impl Project {
    fn repository(name: &str, files: &[(&str, &str)]) -> Self {
        let project = Self::folder(name, files);
        make_repository(&project.root);
        project
    }

    fn folder(name: &str, files: &[(&str, &str)]) -> Self {
        let root = temp_dir(name);
        let data_dir = temp_dir(&format!("{name}-data"));
        for (path, content) in files {
            let file = root.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
        }
        let data = data_dir.display();
        fs::create_dir_all(data_dir.join("state")).unwrap();
        script(
            &data_dir.join("shell.sh"),
            &format!(
                "for command; do :; done\n\
                 echo \"$command\" >> '{data}/commands.log'\n\
                 export STATE='{data}/state' PATH='{data}/bin:/usr/bin:/bin'\n\
                 exec /bin/sh -c \"$command\""
            ),
        );
        let config = Config {
            data_dir: data_dir.clone(),
            enable_index_watcher: false,
            shell: data_dir.join("shell.sh").to_string_lossy().to_string(),
            command_path_from_interactive_shell: false,
            command_allowlist: ["pnpm test src/price.test.ts", "composer lint"]
                .map(str::to_string)
                .to_vec(),
            require_approval_for_file_edits: true,
            ..Config::default()
        };
        Self {
            engine: WorkspaceEngine::new(config),
            cards: RefCell::default(),
            asked: RefCell::default(),
            only_answers: Cell::default(),
            root,
            data_dir,
        }
    }

    fn program(&self, name: &str, body: &str) {
        script(&self.data_dir.join("bin").join(name), body);
    }

    fn save(&self, subproject: &str, commands: Vec<SetupCommand>) {
        self.store()
            .save(
                &repository_id_for_root(&self.root),
                &ProjectSetup {
                    subproject: subproject.to_string(),
                    commands,
                    ..ProjectSetup::default()
                },
            )
            .unwrap();
    }

    fn store(&self) -> SetupStore {
        SetupStore::new(&self.data_dir, SecretScanner::new(Vec::new()))
    }

    fn passed_before(&self, directory: &str, command: &str) {
        self.store()
            .record_run(
                &repository_id_for_root(&self.root),
                &CheckId::new(directory, command),
                true,
                Some(10),
            )
            .unwrap();
    }

    fn restart(&mut self) {
        self.engine = WorkspaceEngine::new(self.engine.config.clone());
    }

    /// The commands that ran since the last call.
    fn ran(&self) -> Vec<String> {
        let log = self.data_dir.join("commands.log");
        let commands = fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect();
        let _ = fs::remove_file(log);
        commands
    }

    fn edit(&self, path: &str, content: &str) -> String {
        let status = if self.root.join(path).exists() {
            "modified"
        } else {
            "added"
        };
        let response = format!(
            "DAMAIAN_EDIT_V1\nSUMMARY: change\nFILE: {path}\nSTATUS: {status}\nCONTENT:\n{content}\nEND_FILE\nEND_PATCH\n"
        );
        let proposal = self
            .engine
            .edit_orchestrator
            .propose_edit(
                &self.root,
                "change it",
                &[],
                None,
                &mut MockModelAdapter::new(response),
            )
            .unwrap();
        self.engine
            .edit_orchestrator
            .apply_stored_patch(&self.root, &proposal.patch.id, None, None, "tester", false)
            .unwrap();
        proposal.session.id
    }

    /// Runs a turn with a model that answers a request for a repair with one.
    fn turn(
        &self,
        run: impl FnOnce(
            &mut MockModelAdapter,
            &mut TurnSink<'_>,
        ) -> workspace_engine::Result<ChatTurnResult>,
    ) -> ChatTurnResult {
        let change = ToolCall {
            id: "call_1".to_string(),
            name: "propose_patch".to_string(),
            arguments_json: json!({
                "summary": "repair",
                "files": [{ "path": "tests/InvoiceTest.php", "content": "<?php 3;\n" }],
            })
            .to_string(),
        };
        let mut adapter = if self.only_answers.get() {
            MockModelAdapter::new("Done.")
        } else {
            MockModelAdapter::new_sequence_with_tool_calls(vec![String::new()], vec![vec![change]])
        };
        let result = run(
            &mut adapter,
            &mut TurnSink {
                on_token: &mut |_: &str| {},
                on_progress: &mut |_| {},
                cancel: &CancelToken::new(),
                steering: None,
            },
        )
        .unwrap();
        *self.asked.borrow_mut() += adapter.requests.len();
        result
    }

    fn verify(&self, session: &str) -> ChatTurnResult {
        self.turn(|adapter, sink| {
            self.engine
                .chat_orchestrator
                .verify_due(&self.root, session, adapter, sink)
        })
    }

    /// Answers the card of `result`: what `approved` accepts runs.
    fn answer(&self, result: ChatTurnResult, approved: impl Fn(&str) -> bool) -> ChatTurnResult {
        let batch = result.check_batch.clone().expect("a card");
        self.cards.borrow_mut().push((
            batch.title.clone(),
            batch
                .checks
                .iter()
                .map(|check| check.command.clone())
                .collect(),
        ));
        let decisions: Vec<(String, bool)> = batch
            .checks
            .iter()
            .map(|check| (check.id.clone(), approved(&check.command)))
            .collect();
        self.turn(|adapter, sink| {
            self.engine
                .chat_orchestrator
                .resume_after_check_decision(&batch.id, &decisions, "tester", adapter, sink)
        })
    }

    fn approve_all(&self, mut result: ChatTurnResult) -> ChatTurnResult {
        while result.check_batch.is_some() {
            result = self.answer(result, |_| true);
        }
        result
    }

    /// The commands of each card that offered something first.
    fn prepared(&self) -> Vec<Vec<String>> {
        self.cards
            .borrow()
            .iter()
            .filter(|(title, _)| title.as_deref() == Some(PREPARE_TITLE))
            .map(|(_, commands)| commands.clone())
            .collect()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
        let _ = fs::remove_dir_all(&self.data_dir);
    }
}

fn report(result: &ChatTurnResult) -> &VerificationReport {
    result
        .verification_report
        .as_ref()
        .expect("the verification reports")
}

/// Nothing the user reads says that the change failed.
fn says_no_failure(result: &ChatTurnResult) {
    let text = &result.response;
    for word in ["Verification failed", "still fail", "Checks fail;", "break"] {
        assert!(!text.contains(word), "{word:?} in {text}");
    }
    assert!(text.contains("Checks failed        none"), "{text}");
}

fn action_kinds(result: &ChatTurnResult) -> Vec<VerificationActionKind> {
    report(result)
        .actions
        .iter()
        .map(|action| action.kind)
        .collect()
}

fn command(part: SetupPart, kind: Option<CheckKind>, text: &str) -> SetupCommand {
    SetupCommand {
        part,
        kind,
        command: text.to_string(),
        directory: String::new(),
        covers: Vec::new(),
        runs_in: RunsIn::Mac,
        sources: vec!["compose.yaml".to_string()],
        origin: CommandOrigin::Declared,
    }
}

fn install(text: &str) -> SetupCommand {
    command(SetupPart::Install, None, text)
}

fn start(text: &str) -> SetupCommand {
    command(SetupPart::Start, None, text)
}

/// A check that runs without being asked for, however the test is set up.
fn lint(text: &str) -> SetupCommand {
    command(SetupPart::Check, Some(CheckKind::Lint), text)
}

fn related(text: &str) -> SetupCommand {
    command(SetupPart::RelatedTests, Some(CheckKind::Tests), text)
}

fn docker(mut command: SetupCommand) -> SetupCommand {
    command.runs_in = RunsIn::Docker {
        service: Some("app".to_string()),
    };
    command
}

const PHP: [(&str, &str); 3] = [
    ("composer.json", "{}"),
    ("compose.yaml", "services:\n  app:\n    build: .\n"),
    ("src/Invoice.php", "<?php\n"),
];

const UP: &str = "docker compose up -d";
const RELATED: &str = "docker compose exec -T app vendor/bin/phpunit <tests>";
const RUN: &str = "docker compose exec -T app vendor/bin/phpunit tests/InvoiceTest.php";

/// `docker` whose service `app` starts with `up`. `run` is what a command in
/// the container does.
fn compose(run: &str) -> String {
    format!(
        "case \"$*\" in\n\
         *' up '*) touch \"$STATE/up\"; exit 0;;\n\
         esac\n\
         [ -f \"$STATE/up\" ] || {{ echo 'service \"app\" is not running' >&2; exit 1; }}\n\
         {run}"
    )
}

/// Acceptance 1 and 7.
#[test]
fn stopped_containers_are_started_and_the_tests_run_again() {
    let mut project = Project::repository("stopped", &PHP);
    project.program("docker", &compose("echo OK"));
    project.save("", vec![docker(start(UP)), docker(related(RELATED))]);
    let session = project.edit("tests/InvoiceTest.php", "<?php 2;");
    let card = project.answer(project.verify(&session), |_| true);

    let batch = card.check_batch.clone().expect("something is offered");
    assert_eq!(batch.title.as_deref(), Some(PREPARE_TITLE));
    assert_eq!(batch.checks[0].reason, "From compose.yaml");
    assert_eq!(project.ran(), [RUN]);

    // The card is the same after a restart.
    project.restart();
    let heading = PausedTurns::new(&project.data_dir)
        .check_batch_heading(&batch.id)
        .expect("a card");
    assert_eq!(heading.title, batch.title);
    assert_eq!(heading.note, batch.note);

    let result = project.approve_all(card);
    assert_eq!(project.prepared(), [[UP, RUN]]);
    assert_eq!(project.ran(), [UP, RUN]);
    assert_eq!(result.task.status, TaskStatus::Complete);
    assert_eq!(report(&result).passed, [CheckId::new("", RUN)]);
    assert!(report(&result).unreliable.is_empty());
    says_no_failure(&result);
    assert_eq!(*project.asked.borrow(), 0, "nothing was repaired");
}

/// Requirement 16: also when the check has passed before, and through `make`.
#[test]
fn a_check_that_passed_before_is_offered_the_start_command_only() {
    let project = Project::repository("again", &PHP);
    project.program("docker", &compose("echo OK"));
    project.program(
        "make",
        "[ \"$1\" = up ] && exec docker compose up -d\n\
         docker compose exec app lint || { echo \"make: *** [lint] Error 1\" >&2; exit 2; }",
    );
    project.save(
        "",
        vec![
            install("composer install"),
            start("make up"),
            docker(lint("make lint")),
        ],
    );
    project.passed_before("", "make lint");
    let session = project.edit("src/Invoice.php", "<?php 2;");
    let result = project.approve_all(project.verify(&session));
    assert_eq!(project.prepared(), [["make up", "make lint"]]);
    assert_eq!(result.task.status, TaskStatus::Complete);
}

/// Acceptance 2 and 7: no code is repaired, and no baseline is asked for.
#[test]
fn missing_dependencies_are_offered_before_the_failure_counts() {
    const TESTS: &str = "pnpm test src/price.test.ts";
    let project = Project::repository(
        "pnpm",
        &[("package.json", "{}"), ("src/price.ts", "let price = 1;\n")],
    );
    project.program(
        "pnpm",
        "[ \"$1\" = install ] && { touch \"$STATE/installed\"; exit 0; }\n\
         [ -f \"$STATE/installed\" ] || { echo 'src/price.test.ts: cannot find module vitest'; exit 1; }",
    );
    project.save(
        "",
        vec![install("pnpm install"), related("pnpm test <tests>")],
    );
    let session = project.edit("src/price.test.ts", "let price = 2;");
    let card = project.verify(&session);
    let result = project.approve_all(card);
    assert_eq!(
        *project.cards.borrow(),
        [(
            Some(PREPARE_TITLE.to_string()),
            vec!["pnpm install".to_string()]
        )]
    );
    assert_eq!(project.ran(), [TESTS, "pnpm install", TESTS]);
    assert_eq!(result.task.status, TaskStatus::Complete);
    says_no_failure(&result);
    assert_eq!(*project.asked.borrow(), 0);
}

/// Found on a real PHP project: the install broke off half-way, PHPUnit could
/// not load, PHP ended with 0 and the report said that the tests passed.
#[test]
fn after_a_failed_install_nothing_counts_as_checked() {
    const INSTALL: &str = "docker compose run --rm app composer install";
    let project = Project::repository("broken-install", &PHP);
    project.program(
        "docker",
        "case \"$*\" in *'composer install') touch \"$STATE/half\"; exit 1;; esac\n\
         [ -f \"$STATE/half\" ] || { echo 'sh: 1: phpunit: not found' >&2; exit 127; }",
    );
    project.save("", vec![docker(install(INSTALL)), docker(related(RELATED))]);
    let session = project.edit("tests/InvoiceTest.php", "<?php 2;");
    let result = project.approve_all(project.verify(&session));

    assert_eq!(project.ran(), [RUN, INSTALL], "the tests do not run again");
    let report = report(&result);
    assert!(report.passed.is_empty(), "{report:?}");
    assert_eq!(report.could_not_run, [CheckId::new("", RUN)]);
    assert!(
        result.response.contains(&format!(
            "`{INSTALL}`, which installs what it needs, failed"
        )),
        "{}",
        result.response
    );
    assert_ne!(result.task.status, TaskStatus::Complete);
    assert_eq!(*project.asked.borrow(), 0, "nothing was repaired");
}

/// The same with an install the user ran: Composer's program loads nothing.
#[test]
fn a_php_tool_that_did_not_load_has_not_passed() {
    let project = Project::repository("not-loaded", &PHP);
    project.program(
        "docker",
        "echo 'PHP Warning:  include(/app/vendor/bin/../phpunit/phpunit/phpunit): Failed to open stream: No such file or directory in /app/vendor/bin/phpunit on line 122' >&2",
    );
    project.save("", vec![docker(related(RELATED))]);
    let session = project.edit("tests/InvoiceTest.php", "<?php 2;");
    let result = project.approve_all(project.verify(&session));
    assert!(report(&result).passed.is_empty());
    assert_eq!(report(&result).could_not_run, [CheckId::new("", RUN)]);
    assert!(
        result
            .response
            .contains("`vendor/bin/phpunit` was not found in the container"),
        "{}",
        result.response
    );
}

/// Containers first, then the install in them, then what needs both.
#[test]
fn the_commands_that_prepare_come_in_the_order_they_need() {
    const INSTALL: &str = "docker compose exec -T app composer install";
    const SEED: &str = "docker compose exec -T app php artisan migrate";
    let project = Project::repository("order", &PHP);
    project.program("docker", &compose("echo OK"));
    project.save(
        "",
        vec![
            docker(start(SEED)),
            docker(install(INSTALL)),
            docker(start(UP)),
            docker(related(RELATED)),
        ],
    );
    let session = project.edit("tests/InvoiceTest.php", "<?php 2;");
    project.approve_all(project.verify(&session));
    assert_eq!(project.prepared(), [[UP, INSTALL, SEED, RUN]]);
}

#[test]
fn declining_what_is_offered_goes_on_without_the_check_and_is_not_asked_twice() {
    let project = Project::repository("declined", &PHP);
    project.program("docker", &compose("echo OK"));
    project.save("", vec![docker(start(UP)), docker(related(RELATED))]);
    let session = project.edit("tests/InvoiceTest.php", "<?php 2;");
    let card = project.answer(project.verify(&session), |_| true);
    let result = project.answer(card, |_| false);
    assert_eq!(project.ran(), [RUN]);
    assert_eq!(result.task.status, TaskStatus::Complete);
    assert_eq!(report(&result).skipped.len(), 1);
    says_no_failure(&result);

    // The next task of the session asks for the check only.
    let task = project.turn(|adapter, sink| {
        project.engine.chat_orchestrator.ask_with_session(
            &project.root,
            "Change it again.",
            &[],
            Some(&session),
            adapter,
            sink,
        )
    });
    project
        .engine
        .edit_orchestrator
        .apply_stored_patch(
            &project.root,
            &task.patch_proposal.expect("a patch").patch_id,
            None,
            None,
            "tester",
            false,
        )
        .unwrap();
    project.only_answers.set(true);
    let result = project.approve_all(project.verify(&session));
    assert_eq!(
        project.ran(),
        [RUN],
        "it runs, and fails for the same reason"
    );
    assert_eq!(project.prepared().len(), 1, "{:?}", project.cards.borrow());
    assert_eq!(report(&result).could_not_run, [CheckId::new("", RUN)]);
    let text = &result.response;
    assert!(text.contains("the service `app` is not running"), "{text}");
    says_no_failure(&result);
}

/// The check ran and failed. Declining the install that might have helped is no
/// answer to that, but it replaced the run: "No check ran", and the task ended
/// complete (found in trials on 2027-01-01).
#[test]
fn declining_an_install_keeps_the_failure_of_a_check_that_ran() {
    const INSTALL: &str = "echo installed";
    for (name, declines_the_check_too) in [("install", false), ("both", true)] {
        let project = Project::repository(
            name,
            &[("composer.json", "{}"), ("src/Invoice.php", "<?php 1;")],
        );
        project.save(
            "",
            vec![install(INSTALL), lint("! grep -n BROKEN src/Invoice.php")],
        );
        let session = project.edit("src/Invoice.php", "<?php BROKEN;");
        let mut result = project.verify(&session);
        while let Some(batch) = &result.check_batch {
            let offers_install = batch.checks.iter().any(|check| check.command == INSTALL);
            result = project.answer(result, |command| {
                command != INSTALL && !(offers_install && declines_the_check_too)
            });
        }

        assert_eq!(project.prepared().len(), 1, "{:?}", project.cards.borrow());
        // The failure is the change's own, so it is repaired like any other.
        assert!(
            result.patch_proposal.is_some(),
            "{name}: {}",
            result.response
        );
        assert_eq!(*project.asked.borrow(), 1, "{name}");
    }
}

/// Fails on its first run and passes after that.
const ONCE: &str = "[ -f \"$STATE/ran\" ] || { touch \"$STATE/ran\"; echo 'timing'; exit 1; }";

#[test]
fn tests_that_pass_the_second_time_are_unreliable_and_nothing_is_repaired() {
    let project = Project::repository("unreliable", &PHP);
    project.program("docker", &compose(ONCE));
    project.save("", vec![docker(related(RELATED))]);
    fs::write(project.data_dir.join("state/up"), "").unwrap();
    let session = project.edit("tests/InvoiceTest.php", "<?php 2;");
    let result = project.approve_all(project.verify(&session));
    assert_eq!(project.ran(), [RUN, RUN]);
    assert_eq!(result.task.status, TaskStatus::Complete);
    assert_eq!(report(&result).unreliable, [CheckId::new("", RUN)]);
    assert!(
        result.response.contains("unreliable"),
        "{}",
        result.response
    );
    assert_eq!(*project.asked.borrow(), 0);
}

/// Two repositories in a folder that is none, with the backend in Docker.
fn two_repositories(name: &str, run: &str) -> Project {
    let project = Project::folder(
        name,
        &[
            ("api/composer.json", "{}"),
            ("api/src/Invoice.php", "<?php\n"),
            ("web/package.json", "{}"),
            ("web/src/Invoice.php", "<?php\n"),
        ],
    );
    make_repository(&project.root.join("api"));
    make_repository(&project.root.join("web"));
    fs::write(project.data_dir.join("state/up"), "").unwrap();
    project.program("docker", &compose(run));
    let mut check = docker(lint("docker compose exec -T app phpstan"));
    check.directory = "api".to_string();
    project.save("api", vec![check]);
    project
}

/// Acceptance 7, in Docker and in a folder of several repositories.
#[test]
fn a_failure_that_names_a_changed_file_is_repaired_after_the_second_run() {
    let project = two_repositories("named", "echo '/app/src/Invoice.php:3 broken'; exit 1");
    let session = project.edit("api/src/Invoice.php", "<?php 2;");
    let result = project.approve_all(project.verify(&session));
    assert_eq!(project.ran().len(), 2);
    assert!(result.patch_proposal.is_some(), "{}", result.response);
    assert_eq!(*project.asked.borrow(), 1);
}

#[test]
fn a_failure_that_names_no_changed_file_is_left_to_the_user() {
    let run = "echo 'web/src/Invoice.php:3 broken'; exit 1";
    let mut project = two_repositories("unnamed", run);
    let session = project.edit("api/src/Invoice.php", "<?php 2;");
    let result = project.approve_all(project.verify(&session));
    assert_eq!(project.ran().len(), 2);
    assert_eq!(*project.asked.borrow(), 0);
    assert_eq!(result.task.status, TaskStatus::Failed);
    assert_eq!(
        action_kinds(&result),
        [
            VerificationActionKind::TryToFix,
            VerificationActionKind::LeaveFailing
        ]
    );
    let text = &result.response;
    assert!(text.contains("may have failed before"), "{text}");

    // The page offers the two for as long as a click would be accepted.
    let undecided = |project: &Project| {
        let chat = &project.engine.chat_orchestrator;
        chat.undecided_checks(&project.root, &session)
    };
    assert_eq!(undecided(&project).unwrap().len(), 1);
    let file = project.root.join("api/src/Invoice.php");
    let changed = fs::read(&file).unwrap();
    fs::write(&file, "<?php 3;").unwrap();
    assert!(undecided(&project).is_err(), "the check ran on other code");
    fs::write(&file, changed).unwrap();

    // Leaving it is recorded, and the gate accepts it as a failure of before.
    project.restart();
    let left = project.turn(|adapter, sink| {
        project.engine.chat_orchestrator.leave_failing(
            &project.root,
            &session,
            "tester",
            adapter,
            sink,
        )
    });
    assert_eq!(left.task.status, TaskStatus::Complete, "{}", left.response);
    assert!(action_kinds(&left).is_empty());
    let settled = project
        .engine
        .session_store
        .read_completion_report(&session, &left.task.id)
        .unwrap()
        .unwrap();
    assert_eq!(settled.accepted_failures.len(), 1);
    assert!(undecided(&project).is_err());
    // It was decided once.
    let mut adapter = MockModelAdapter::new("");
    let again = project.engine.chat_orchestrator.leave_failing(
        &project.root,
        &session,
        "tester",
        &mut adapter,
        &mut TurnSink {
            on_token: &mut |_: &str| {},
            on_progress: &mut |_| {},
            cancel: &CancelToken::new(),
            steering: None,
        },
    );
    assert!(again.is_err());
}

#[test]
fn try_to_fix_starts_one_repair() {
    let mut project = two_repositories("try", "echo broken; exit 1");
    let session = project.edit("api/src/Invoice.php", "<?php 2;");
    project.approve_all(project.verify(&session));
    project.restart();
    let repair = project.turn(|adapter, sink| {
        let result = project.engine.chat_orchestrator.try_to_fix(
            &project.root,
            &session,
            "tester",
            adapter,
            sink,
        );
        let request = format!("{:?}", adapter.requests[0].messages);
        assert!(request.contains("phpstan"), "the failure is in the request");
        assert!(!request.contains("introduced failure"), "nobody knows that");
        result
    });
    assert!(repair.patch_proposal.is_some());
    assert_eq!(*project.asked.borrow(), 1);
}

/// Without a second run nothing shows that the change is the cause.
#[test]
fn a_declined_second_run_leaves_the_failure_to_the_user() {
    let project = two_repositories("one-run", "echo '/app/src/Invoice.php:3 broken'; exit 1");
    let session = project.edit("api/src/Invoice.php", "<?php 2;");
    let card = project.answer(project.verify(&session), |_| true);
    let result = project.answer(card, |_| false);
    assert_eq!(project.ran().len(), 1);
    assert_eq!(result.task.status, TaskStatus::Failed);
    assert!(action_kinds(&result).contains(&VerificationActionKind::TryToFix));
}

/// Requirement 19.
#[test]
fn a_missing_tool_is_named_and_the_check_could_not_run() {
    let project = Project::repository("composer", &PHP);
    project.save("", vec![install("composer install"), lint("composer lint")]);
    let session = project.edit("src/Invoice.php", "<?php 2;");
    let result = project.verify(&session);
    assert!(
        result.check_batch.is_none(),
        "installing needs composer too"
    );
    assert_eq!(project.ran(), ["composer lint"]);
    let text = &result.response;
    assert!(
        text.contains("`composer` is not installed. On a Mac it is usually installed with `brew install composer`"),
        "{text}"
    );
    says_no_failure(&result);
    let verdict = report(&result).verdict.as_ref().unwrap();
    assert_eq!(verdict.kind, VerdictKind::NotVerified);
    assert_eq!(result.task.status, TaskStatus::Incomplete);
    let settled = project
        .engine
        .session_store
        .read_completion_report(&session, &result.task.id)
        .unwrap()
        .unwrap();
    assert_eq!(
        settled.reason_codes(),
        [CompletionReasonCode::RequiredCheckCouldNotRun]
    );
}

/// A test run that found no test has checked nothing, and installing the
/// dependencies again finds none either.
#[test]
fn a_run_that_found_no_test_has_not_failed_and_offers_no_install() {
    for body in [
        "echo 'No tests executed!'; exit 1",
        "echo 'error: no tests to run' >&2; exit 4",
        "echo 'no tests ran in 0.01s'; exit 5",
    ] {
        let project = Project::repository("no-test", &PHP);
        project.program("phpunit", body);
        project.save(
            "",
            vec![install("composer install"), related("phpunit <tests>")],
        );
        let session = project.edit("tests/InvoiceTest.php", "<?php 2;");
        let result = project.approve_all(project.verify(&session));

        let ran = project.ran();
        assert_eq!(ran, ["phpunit tests/InvoiceTest.php"], "{body}");
        says_no_failure(&result);
        assert!(
            result.response.contains("it found no test to run"),
            "{}",
            result.response
        );
        assert_eq!(result.task.status, TaskStatus::Incomplete);
    }
}

#[test]
fn a_docker_check_that_is_stopped_says_that_its_tests_may_go_on() {
    let mut project = Project::repository("timeout", &PHP);
    project.program("docker", &compose("exec sleep 20"));
    fs::write(project.data_dir.join("state/up"), "").unwrap();
    project.save("", vec![docker(related(RELATED))]);
    // Long enough for the program to start while the whole suite runs.
    project.engine.config.command_timeout_secs = 5;
    project.restart();
    let session = project.edit("tests/InvoiceTest.php", "<?php 2;");
    let result = project.approve_all(project.verify(&session));
    assert_eq!(project.ran().len(), 1);
    let text = &result.response;
    assert!(
        text.contains("Tests may still be running in the container `app`"),
        "{text}"
    );
    assert_eq!(
        report(&result).outcome,
        Some(VerificationOutcome::NothingVerified)
    );
    says_no_failure(&result);
}

/// A search ends with exit code 1 when it finds nothing. Run on the old state,
/// where nothing marked it as a check, it left no finding, so the same result
/// after the change looked worse and the finished task failed.
#[test]
fn a_search_that_finds_nothing_before_and_after_is_no_failure_of_the_task() {
    let search = "grep -nEv '^(#|new_)' limits.conf";
    let project = Project::repository(
        "search-check",
        &[("compose.yaml", ""), ("limits.conf", "# limits\nnew_a=1\n")],
    );
    project.save("", vec![lint(search)]);
    let session = project.edit("limits.conf", "# limits\nnew_a=2");

    let result = project.approve_all(project.verify(&session));

    assert_eq!(*project.asked.borrow(), 0, "no repair: {}", result.response);
    assert!(!result.response.contains("break"), "{}", result.response);
    assert!(
        result.response.contains("before this task"),
        "{}",
        result.response
    );
}

/// Requirement 20.
#[test]
fn a_change_that_no_test_covers_says_so() {
    let project = Project::repository("no-tests", &PHP);
    project.program("composer", "exit 0");
    project.save("", vec![lint("composer lint")]);
    let session = project.edit("src/Invoice.php", "<?php 2;");
    let result = project.verify(&session);
    assert_eq!(project.ran(), ["composer lint"]);
    assert_eq!(result.task.status, TaskStatus::Complete);
    let text = &result.response;
    assert!(text.contains("No test covers this change"), "{text}");
    assert!(report(&result).without_tests.is_some());
}

/// What one run showed, and what the user decided about it, ends with the next.
#[test]
fn a_new_run_forgets_what_the_last_one_showed() {
    let check = CheckId::new("", RUN);
    let task_id = "task".to_string();
    let shown = VerificationEvent::SetupRun {
        task_id: task_id.clone(),
        run: SetupRun {
            check: check.clone(),
            trouble: None,
            files: Vec::new(),
            prepared: false,
            ran_again: true,
        },
    };
    let left = VerificationEvent::LeftFailing {
        task_id: task_id.clone(),
        checks: vec![check.clone()],
    };
    let ran = VerificationEvent::Check {
        task_id,
        check,
        outcome: CheckOutcome::Ran {
            exit_code: Some(0),
            marker_id: "cmd".to_string(),
            termination: None,
        },
        file_hashes: Default::default(),
        generation: 0,
    };
    let state = fold_verification([&shown, &left]);
    assert_eq!((state.setup_runs.len(), state.left_failing.len()), (1, 1));
    let state = fold_verification([&shown, &left, &ran]);
    assert!(state.setup_runs.is_empty() && state.left_failing.is_empty());
}

/// Spec 122 Task 9: a command the model runs itself that its setup says runs
/// in Docker says so on the card too. The policy still decides approval.
#[test]
fn a_command_the_model_runs_itself_shows_when_its_setup_says_docker() {
    let project = Project::repository("model-docker", &PHP);
    let check = docker(command(
        SetupPart::Check,
        Some(CheckKind::Tests),
        "make test",
    ));
    project.save("", vec![check]);
    let session = project
        .engine
        .session_store
        .create_session(&repository_id_for_root(&project.root), "run")
        .unwrap()
        .id;
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "Done.".to_string()],
        vec![
            vec![ToolCall {
                id: "call_run".to_string(),
                name: "run_command".to_string(),
                arguments_json: json!({"command": "make test", "reason": "Check it"}).to_string(),
            }],
            Vec::new(),
        ],
    );
    let result = project
        .engine
        .chat_orchestrator
        .ask_with_session(
            &project.root,
            "Run it.",
            &[],
            Some(&session),
            &mut adapter,
            &mut TurnSink {
                on_token: &mut |_: &str| {},
                on_progress: &mut |_| {},
                cancel: &CancelToken::new(),
                steering: None,
            },
        )
        .unwrap();
    let proposal = result.command_proposal.expect("the command asks first");
    assert_eq!(
        proposal.setup_runs_in,
        "Runs in Docker, in the service `app`"
    );
    assert!(
        proposal.setup_source.contains("compose.yaml"),
        "{:?}",
        proposal.setup_source
    );
}
