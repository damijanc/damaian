//! A setup's checks decide which checks run after a change (spec 122 Task 7,
//! requirements 12, 13, 14 and 26).
//!
//! The model is scripted. Fixtures are temporary folders, indexed with the
//! watcher off. No test starts a container: `docker` is a script in a folder of
//! its own.

use serde_json::json;
use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use workspace_engine::plan::{PlanStep, PlannedCheck, StepStatus, TaskPlan};
use workspace_engine::{
    CancelToken, ChatTurnResult, CheckId, CheckKind, CheckScope, CommandHistory, CommandOrigin,
    CompletionGateService, CompletionReasonCode, CompletionSettlement, Config, MockModelAdapter,
    OfferedCheck, ProjectCheck, ProjectSetup, RunsIn, SecretScanner, SetupCheck, SetupCommand,
    SetupPart, SetupStore, TaskStatus, ToolCall, TurnSink, VerdictKind, VerificationOutcome,
    VerificationReport, WorkerRecord, WorkspaceEngine, classify_session, plan_setup_checks,
    repository_id_for_root,
};

const TWO_MINUTES: u64 = 120_000;

fn command(part: SetupPart, kind: CheckKind, text: &str, covers: &[&str]) -> SetupCommand {
    SetupCommand {
        part,
        kind: Some(kind),
        command: text.to_string(),
        directory: String::new(),
        covers: covers.iter().map(|glob| glob.to_string()).collect(),
        runs_in: RunsIn::Mac,
        sources: Vec::new(),
        origin: CommandOrigin::Suggested,
    }
}

fn full(text: &str, covers: &[&str]) -> SetupCommand {
    command(SetupPart::Check, CheckKind::Tests, text, covers)
}

fn lint(text: &str, covers: &[&str]) -> SetupCommand {
    command(SetupPart::Check, CheckKind::Lint, text, covers)
}

fn related(text: &str, covers: &[&str]) -> SetupCommand {
    command(SetupPart::RelatedTests, CheckKind::Tests, text, covers)
}

fn setup(subproject: &str, commands: Vec<SetupCommand>) -> ProjectSetup {
    ProjectSetup {
        subproject: subproject.to_string(),
        commands,
        ..ProjectSetup::default()
    }
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

/// Plans with what is known of some commands, by their text.
fn plan(
    setup: &ProjectSetup,
    changed: &[&str],
    tests: &[&str],
    known: &[(&str, u64)],
    limit_ms: u64,
) -> (Vec<SetupCheck>, Vec<OfferedCheck>) {
    plan_setup_checks(
        setup,
        &strings(changed),
        &strings(tests),
        &|_, _| None,
        &|check| CommandHistory {
            passed_once: true,
            last_full_ms: known
                .iter()
                .find(|(text, _)| *text == check.command)
                .map(|(_, ms)| *ms),
        },
        limit_ms,
    )
}

fn texts(checks: &[SetupCheck]) -> Vec<&str> {
    checks
        .iter()
        .map(|check| check.check.command.as_str())
        .collect()
}

fn offers(offered: &[OfferedCheck]) -> Vec<(&str, Option<u64>)> {
    offered
        .iter()
        .map(|offer| (offer.check.command.as_str(), offer.last_ms))
        .collect()
}

// ---------------------------------------------------------------------------
// What runs by itself and what is offered (requirement 14)
// ---------------------------------------------------------------------------

#[test]
fn related_tests_run_and_the_full_suite_runs_only_when_it_is_known_to_be_quick() {
    let setup = setup(
        "",
        vec![full("npm test", &[]), related("npm test -- <tests>", &[])],
    );
    let related_run = "npm test -- price.test.js";
    for (last, limit, runs, offered) in [
        // Never run: nobody knows how long it takes.
        (None, TWO_MINUTES, related_run, Some(None)),
        (Some(120_000), TWO_MINUTES, "npm test", None),
        (Some(121_000), TWO_MINUTES, related_run, Some(Some(121_000))),
        // The setting is 0: never by itself, however quick.
        (Some(0), 0, related_run, Some(Some(0))),
    ] {
        let known: Vec<_> = last.map(|ms| ("npm test", ms)).into_iter().collect();
        let (checks, offers_made) =
            plan(&setup, &["src/price.js"], &["price.test.js"], &known, limit);
        assert_eq!(texts(&checks), [runs], "{last:?} within {limit}");
        assert_eq!(
            offers(&offers_made),
            offered
                .map(|last| ("npm test", last))
                .into_iter()
                .collect::<Vec<_>>(),
            "{last:?} within {limit}"
        );
        let scope = if runs == related_run {
            CheckScope::Related
        } else {
            CheckScope::Full
        };
        assert_eq!(checks[0].scope, scope);
        assert_eq!(checks[0].kind, CheckKind::Tests);
    }
}

#[test]
fn a_lint_runs_by_itself_until_it_is_known_to_take_long() {
    let setup = setup("", vec![lint("npm run lint", &[])]);
    let decide = |known: &[(&str, u64)]| {
        let (checks, offered) = plan(&setup, &["src/price.js"], &[], known, TWO_MINUTES);
        (checks.len(), offered.len())
    };
    assert_eq!(decide(&[]), (1, 0), "never run");
    assert_eq!(decide(&[("npm run lint", 120_000)]), (1, 0));
    assert_eq!(decide(&[("npm run lint", 121_000)]), (0, 1));
}

#[test]
fn without_a_way_to_run_some_tests_the_full_suite_follows_the_same_rule() {
    let only_full = setup("", vec![full("npm test", &[])]);
    // The command takes one test, and there are two.
    let one_only = setup(
        "",
        vec![
            full("npm test", &[]),
            related("npm test --filter=<tests>", &[]),
        ],
    );
    for (setup, tests) in [(&only_full, vec![]), (&one_only, vec!["a", "b"])] {
        let (checks, offered) = plan(setup, &["a.js"], &tests, &[], TWO_MINUTES);
        assert!(checks.is_empty());
        assert_eq!(offers(&offered), [("npm test", None)]);
        let (checks, offered) = plan(
            setup,
            &["a.js"],
            &tests,
            &[("npm test", 5_000)],
            TWO_MINUTES,
        );
        assert_eq!(texts(&checks), ["npm test"]);
        assert!(offered.is_empty());
    }
}

#[test]
fn install_and_start_are_no_checks() {
    let setup = setup(
        "",
        vec![
            command(SetupPart::Install, CheckKind::Build, "npm ci", &[]),
            command(SetupPart::Start, CheckKind::Build, "npm start", &[]),
        ],
    );
    assert_eq!(
        plan(&setup, &["a.js"], &[], &[], TWO_MINUTES),
        (vec![], vec![])
    );
}

// ---------------------------------------------------------------------------
// Which files a check covers (requirement 12, acceptance 11)
// ---------------------------------------------------------------------------

/// PHP and TypeScript in one directory.
fn two_languages() -> ProjectSetup {
    let (php, web) = (["**/*.php"], ["**/*.{ts,tsx}"]);
    setup(
        "",
        vec![
            lint("vendor/bin/phpstan", &php),
            related("vendor/bin/phpunit <tests>", &php),
            lint("npx eslint .", &web),
            related("npx vitest run <tests>", &web),
        ],
    )
}

#[test]
fn a_change_runs_only_the_checks_of_its_language() {
    let tests = ["tests/PriceTest.php", "web/price.test.ts"];
    let run = |changed: &[&str]| {
        let (checks, offered) = plan(&two_languages(), changed, &tests, &[], TWO_MINUTES);
        assert!(offered.is_empty());
        texts(&checks)
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    let php = [
        "vendor/bin/phpstan",
        "vendor/bin/phpunit tests/PriceTest.php",
    ];
    let web = ["npx eslint .", "npx vitest run web/price.test.ts"];
    assert_eq!(run(&["src/Price.php"]), php);
    assert_eq!(run(&["web/price.tsx"]), web);
    assert_eq!(run(&["src/Price.php", "web/price.ts"]), [php, web].concat());
    assert!(run(&["infra/main.tf"]).is_empty());
    assert!(run(&["README.md"]).is_empty(), "documentation needs none");
}

/// One list of tests for several commands, which cover the same files as far as
/// their globs say.
#[test]
fn a_test_goes_to_the_command_for_its_kind_of_file() {
    let setup = setup(
        "",
        vec![
            related("vendor/bin/phpunit <tests>", &["src/**", "**/*.php"]),
            related("npx vitest run <tests>", &[]),
        ],
    );
    let (checks, _) = plan(
        &setup,
        &["src/Price.php", "web/price.ts"],
        &["tests/PriceTest.php", "web/price.test.ts"],
        &[],
        TWO_MINUTES,
    );
    assert_eq!(
        texts(&checks),
        [
            "vendor/bin/phpunit tests/PriceTest.php",
            "npx vitest run web/price.test.ts"
        ]
    );
}

#[test]
fn a_command_in_a_sibling_covers_its_own_subproject() {
    let mut test = full("make backend-test", &[]);
    test.directory = "infrastructure".to_string();
    test.runs_in = RunsIn::Docker { service: None };
    let setup = setup("backend", vec![test]);
    let (checks, _) = plan(
        &setup,
        &["backend/src/Price.php"],
        &[],
        &[("make backend-test", 1_000)],
        TWO_MINUTES,
    );
    assert_eq!(
        checks[0].check,
        CheckId::new("infrastructure", "make backend-test")
    );
    assert!(checks[0].asks_every_time, "Docker asks every time");
}

#[test]
fn a_command_in_a_directory_does_not_cover_what_lies_beside_it() {
    let mut test = lint("npm run lint", &["src/**"]);
    test.directory = "web".to_string();
    let setup = setup("", vec![test]);
    let run = |path| plan(&setup, &[path], &[], &[], TWO_MINUTES).0.len();
    assert_eq!(run("web/src/a.js"), 1);
    assert_eq!(run("web/tools/a.js"), 0);
    assert_eq!(run("website/src/a.js"), 0);
    assert_eq!(run("src/a.js"), 0);
}

// ---------------------------------------------------------------------------
// A project whose commands go to a script
// ---------------------------------------------------------------------------

static COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_dir(name: &str) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damaian-setup-checks-{name}-{now}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).unwrap();
    fs::canonicalize(dir).unwrap()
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

/// A folder with a data directory of its own. The configured shell is a script
/// that writes down each command and runs none, so no container can start.
struct Project {
    root: PathBuf,
    data_dir: PathBuf,
    engine: WorkspaceEngine,
    /// The commands of each approval card, in order.
    cards: RefCell<Vec<Vec<String>>>,
}

impl Project {
    /// One Git repository.
    fn repository(name: &str, files: &[(&str, &str)]) -> Self {
        let project = Self::folder(name, files, |_| {});
        make_repository(&project.root);
        project
    }

    /// A folder that is not in Git.
    fn folder(name: &str, files: &[(&str, &str)], change: impl FnOnce(&mut Config)) -> Self {
        let root = temp_dir(name);
        let data_dir = temp_dir(&format!("{name}-data"));
        for (path, content) in files {
            let file = root.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
        }
        let shell = data_dir.join("shell.sh");
        // `failing` holds a part of each command that fails on a file with the
        // word BROKEN, `slow` of each that outlasts the time limit.
        fs::write(
            &shell,
            format!(
                "#!/bin/sh\n\
                 for command; do :; done\n\
                 echo \"$(basename \"$PWD\"): $command\" >> '{data}/commands.log'\n\
                 while read -r part; do case \"$command\" in *\"$part\"*) exec sleep 20;; esac\n\
                 done < '{data}/slow'\n\
                 while read -r part; do case \"$command\" in\n\
                 *\"$part\"*) grep -rqs BROKEN src && {{ echo \"src/price.ts:1: broken\"; exit 1; }};; esac\n\
                 done < '{data}/failing'\n\
                 exit 0\n",
                data = data_dir.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&shell, fs::Permissions::from_mode(0o755)).unwrap();
        for list in ["slow", "failing"] {
            fs::write(data_dir.join(list), "").unwrap();
        }
        let mut config = Config {
            data_dir: data_dir.clone(),
            enable_index_watcher: false,
            shell: shell.to_string_lossy().to_string(),
            command_path_from_interactive_shell: false,
            command_allowlist: strings(&["npm", "npx", "phpunit"]),
            // These tests are about which checks run, not about repairs.
            agent_tool_retry_limit: 0,
            require_approval_for_file_edits: true,
            ..Config::default()
        };
        change(&mut config);
        Self {
            engine: WorkspaceEngine::new(config),
            cards: RefCell::default(),
            root,
            data_dir,
        }
    }

    fn fails(&self, parts: &str) {
        fs::write(self.data_dir.join("failing"), parts).unwrap();
    }

    fn outlasts(&self, parts: &str) {
        fs::write(self.data_dir.join("slow"), parts).unwrap();
    }

    fn store(&self) -> SetupStore {
        SetupStore::new(&self.data_dir, SecretScanner::new(Vec::new()))
    }

    fn save(&self, setup: &ProjectSetup) {
        self.store()
            .save(&repository_id_for_root(&self.root), setup)
            .unwrap();
    }

    fn took(&self, directory: &str, command: &str, ms: u64) {
        self.store()
            .record_run(
                &repository_id_for_root(&self.root),
                &CheckId::new(directory, command),
                true,
                Some(ms),
            )
            .unwrap();
    }

    fn known(&self, directory: &str, command: &str) -> CommandHistory {
        self.store()
            .history(
                &repository_id_for_root(&self.root),
                &CheckId::new(directory, command),
            )
            .unwrap()
    }

    /// The commands that ran since the last call, with the folder's name.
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

    /// A one-shot edit: its verification is the end of its task.
    fn edit(&self, files: &[(&str, &str)]) -> String {
        let mut response = String::from("DAMAIAN_EDIT_V1\nSUMMARY: change\n");
        for (path, content) in files {
            let status = if self.root.join(path).exists() {
                "modified"
            } else {
                "added"
            };
            response.push_str(&format!(
                "FILE: {path}\nSTATUS: {status}\nCONTENT:\n{content}\nEND_FILE\n"
            ));
        }
        response.push_str("END_PATCH\n");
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
        self.apply(&proposal.patch.id);
        proposal.session.id
    }

    fn apply(&self, patch: &str) {
        self.engine
            .edit_orchestrator
            .apply_stored_patch(&self.root, patch, None, None, "tester", false)
            .unwrap();
    }

    fn turn(
        &self,
        run: impl FnOnce(&mut TurnSink<'_>) -> workspace_engine::Result<ChatTurnResult>,
    ) -> ChatTurnResult {
        run(&mut TurnSink {
            on_token: &mut |_: &str| {},
            on_progress: &mut |_| {},
            cancel: &CancelToken::new(),
            steering: None,
        })
        .unwrap()
    }

    /// Verifies what is due and approves each card. The model says it is done
    /// when it is asked to carry on.
    fn verify(&self, session: &str) -> ChatTurnResult {
        let mut adapter = MockModelAdapter::new("Done.");
        let result = self.turn(|sink| {
            self.engine
                .chat_orchestrator
                .verify_due(&self.root, session, &mut adapter, sink)
        });
        self.approve_all(result)
    }

    fn approve_all(&self, mut result: ChatTurnResult) -> ChatTurnResult {
        let mut adapter = MockModelAdapter::new("Done.");
        while let Some(batch) = result.check_batch.clone() {
            self.cards.borrow_mut().push(
                batch
                    .checks
                    .iter()
                    .map(|check| check.command.clone())
                    .collect(),
            );
            let decisions: Vec<(String, bool)> = batch
                .checks
                .iter()
                .map(|check| (check.id.clone(), true))
                .collect();
            result = self.turn(|sink| {
                self.engine.chat_orchestrator.resume_after_check_decision(
                    &batch.id,
                    &decisions,
                    "tester",
                    &mut adapter,
                    sink,
                )
            });
        }
        result
    }

    /// A patch the model proposes in a turn that goes on after it.
    fn change_in_a_turn(&self, session: Option<&str>, path: &str, content: &str) -> String {
        let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
            vec![String::new()],
            vec![vec![ToolCall {
                id: "call_1".to_string(),
                name: "propose_patch".to_string(),
                arguments_json: json!({
                    "summary": "change",
                    "files": [{ "path": path, "content": content }],
                })
                .to_string(),
            }]],
        );
        let result = self.turn(|sink| {
            self.engine.chat_orchestrator.ask_with_session(
                &self.root,
                "Change the price.",
                &[],
                session,
                &mut adapter,
                sink,
            )
        });
        let patch = result.patch_proposal.expect("a patch is proposed");
        self.apply(&patch.patch_id);
        result.session.id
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

const PACKAGE: &str =
    r#"{ "name": "shop", "scripts": { "test": "vitest run", "lint": "eslint src" } }"#;

fn shop(name: &str) -> Project {
    Project::repository(
        name,
        &[
            ("package.json", PACKAGE),
            ("src/price.ts", "let price = 1;\n"),
            ("src/price.test.ts", "test();\n"),
            ("README.md", "# Shop\n"),
        ],
    )
}

fn vitest() -> ProjectSetup {
    setup(
        "",
        vec![
            related("npx vitest run <tests>", &[]),
            full("npm test", &[]),
        ],
    )
}

fn docker(mut command: SetupCommand) -> SetupCommand {
    command.runs_in = RunsIn::Docker {
        service: Some("app".to_string()),
    };
    command
}

fn in_directory(directory: &str, mut command: SetupCommand) -> SetupCommand {
    command.directory = directory.to_string();
    command
}

#[test]
fn related_tests_verify_a_change_and_the_full_suite_is_offered() {
    let project = Project::repository(
        "related",
        &[
            ("composer.json", r#"{ "scripts": { "test": "phpunit" } }"#),
            ("src/Price.php", "<?php\n"),
            ("tests/PriceTest.php", "<?php\n"),
        ],
    );
    project.save(&setup(
        "",
        vec![
            related("phpunit <tests>", &[]),
            full("phpunit --testsuite all", &[]),
        ],
    ));
    let session = project.edit(&[
        ("src/Price.php", "<?php 2;"),
        ("tests/PriceTest.php", "<?php 2;"),
    ]);
    let result = project.verify(&session);

    let ran = project.ran();
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert!(ran[0].ends_with("phpunit tests/PriceTest.php"));
    assert_eq!(result.task.status, TaskStatus::Complete);
    let report = report(&result);
    assert_eq!(offers(&report.offered), [("phpunit --testsuite all", None)]);
    let text = &result.response;
    assert!(
        text.contains("The full test suite was not run: phpunit --testsuite all"),
        "{text}"
    );
    assert!(!text.contains("all ran"), "{text}");
    let verdict = report.verdict.as_ref().unwrap();
    assert_eq!(verdict.kind, VerdictKind::Passed, "{verdict:?} {text}");
    assert_eq!(verdict.headline, "Related tests passed");

    // A related run says nothing about how long the full suite takes.
    let related = project.known("", "phpunit <tests>");
    assert!(related.passed_once);
    assert_eq!(related.last_full_ms, None);
    assert_eq!(
        project.known("", "phpunit --testsuite all"),
        CommandHistory::default()
    );
}

#[test]
fn a_quick_full_suite_runs_and_its_duration_is_kept() {
    let project = shop("quick");
    project.save(&vitest());
    project.took("", "npm test", 119_999);
    let session = project.edit(&[
        ("src/price.ts", "let price = 2;"),
        ("src/price.test.ts", "test(2);"),
    ]);
    let result = project.verify(&session);
    let ran = project.ran();
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert!(ran[0].ends_with("npm test"));
    assert_eq!(result.task.status, TaskStatus::Complete);
    assert!(report(&result).offered.is_empty());
    let known = project.known("", "npm test").last_full_ms.unwrap();
    assert!(known < 119_999, "{known}");
}

/// Leaving out the detected check must not make the change count as verified.
#[test]
fn a_change_nothing_checked_is_not_verified() {
    let project = shop("nothing");
    project.save(&setup("", vec![full("npm test", &[])]));
    let session = project.edit(&[("src/price.ts", "let price = 2;")]);
    let result = project.verify(&session);
    assert!(project.ran().is_empty());
    let report = report(&result);
    assert_eq!(
        report.outcome,
        Some(VerificationOutcome::NothingVerified),
        "{}",
        report.render()
    );
    assert_eq!(
        report.verdict.as_ref().unwrap().kind,
        VerdictKind::NotVerified
    );
    assert_eq!(offers(&report.offered), [("npm test", None)]);
}

/// Acceptance 11.
#[test]
fn two_languages_in_one_directory_each_run_their_own_checks() {
    let files = [
        ("composer.json", r#"{ "scripts": { "test": "phpunit" } }"#),
        ("package.json", PACKAGE),
        ("src/Price.php", "<?php\n"),
        ("src/price.ts", "let price = 1;\n"),
        ("Main.java", "class Main {}\n"),
    ];
    let languages = || {
        setup(
            "",
            vec![
                lint("phpunit --check", &["**/*.php"]),
                lint("npx eslint .", &["**/*.{ts,tsx}"]),
            ],
        )
    };
    for (changes, expected) in [
        (vec![("src/Price.php", "<?php 2;")], vec!["phpunit --check"]),
        (
            vec![("src/price.ts", "let price = 2;")],
            vec!["npx eslint ."],
        ),
        (
            vec![
                ("src/Price.php", "<?php 2;"),
                ("src/price.ts", "let price = 2;"),
            ],
            vec!["phpunit --check", "npx eslint ."],
        ),
    ] {
        let project = Project::repository("languages", &files);
        project.save(&languages());
        let session = project.edit(&changes);
        let result = project.verify(&session);
        let ran = project.ran();
        assert_eq!(ran.len(), expected.len(), "{changes:?}: {ran:?}");
        for (ran, expected) in ran.iter().zip(&expected) {
            assert!(ran.ends_with(expected), "{ran}");
        }
        assert_eq!(report(&result).passed.len(), expected.len());
        assert_eq!(result.task.status, TaskStatus::Complete);
    }
}

/// A file no command of the setup covers keeps the checks Damaian detects.
#[test]
fn a_file_the_setup_does_not_cover_keeps_its_detected_checks() {
    let detected = {
        let project = shop("uncovered-without");
        let session = project.edit(&[("src/price.ts", "let price = 2;")]);
        project.verify(&session);
        project.ran().len()
    };
    assert!(detected > 0);
    let project = shop("uncovered");
    project.save(&setup("", vec![lint("phpunit --check", &["**/*.php"])]));
    let session = project.edit(&[("src/price.ts", "let price = 2;")]);
    let result = project.verify(&session);
    let ran = project.ran();
    assert_eq!(ran.len(), detected, "{ran:?}");
    assert!(!ran.iter().any(|command| command.contains("phpunit")));
    // The setup decided nothing, so nothing of it shows.
    let report = report(&result);
    assert!(report.offered.is_empty());
    assert!(!report.render().contains("full test suite"));
}

/// The user's Project checks still apply beside a setup.
#[test]
fn project_checks_apply_beside_a_setup() {
    let mut project = shop("project-checks");
    let mut config = project.engine.config.clone();
    config.project_checks_by_repository.insert(
        repository_id_for_root(&project.root),
        vec![ProjectCheck {
            command: "npx prettier --check .".to_string(),
            working_directory: String::new(),
        }],
    );
    project.engine = WorkspaceEngine::new(config);
    project.save(&setup("", vec![lint("npm run lint", &[])]));
    let session = project.edit(&[("src/price.ts", "let price = 2;")]);
    project.verify(&session);
    let ran = project.ran();
    assert_eq!(ran.len(), 2, "{ran:?}");
    assert!(ran[0].ends_with("npm run lint"), "{ran:?}");
    assert!(ran[1].ends_with("npx prettier --check ."), "{ran:?}");
}

/// Requirement 12: such a check waits for the end of the task.
#[test]
fn a_check_that_asks_every_time_runs_at_the_end_and_not_after_each_patch() {
    let project = shop("docker");
    project.save(&setup(
        "",
        vec![
            docker(lint("docker compose exec -T app phpstan", &[])),
            lint("npm run lint", &[]),
        ],
    ));
    let session = project.change_in_a_turn(None, "src/price.ts", "let price = 2;\n");
    let result = project.verify(&session);
    // The patch asked for the lint. The model then said it was done, and only
    // then came the check in Docker.
    assert_eq!(
        *project.cards.borrow(),
        [
            vec!["npm run lint"],
            vec!["docker compose exec -T app phpstan"]
        ]
    );
    assert_eq!(project.ran().len(), 2);
    assert_eq!(result.task.status, TaskStatus::Complete);
}

/// Outside Git every command asks every time.
#[test]
fn outside_git_every_check_waits_for_the_end() {
    let project = Project::folder(
        "no-git",
        &[
            ("package.json", PACKAGE),
            ("src/price.ts", "let price = 1;\n"),
        ],
        |_| {},
    );
    project.save(&setup("", vec![lint("npm run lint", &[])]));
    let session = project.change_in_a_turn(None, "src/price.ts", "let price = 2;\n");
    let mut adapter = MockModelAdapter::new("Done.");
    let result = project.turn(|sink| {
        project
            .engine
            .chat_orchestrator
            .verify_due(&project.root, &session, &mut adapter, sink)
    });
    assert_eq!(
        adapter.requests.len(),
        1,
        "the model went on before the card"
    );
    assert!(project.ran().is_empty());
    let result = project.approve_all(result);
    assert_eq!(project.ran().len(), 1);
    assert_eq!(result.task.status, TaskStatus::Complete);
}

/// The lint starts the repair here: a failure in Docker has no baseline yet.
#[test]
fn a_check_that_asks_every_time_runs_after_a_repair() {
    let project = shop("after-failure");
    project.save(&setup(
        "",
        vec![
            docker(lint("docker compose exec -T app phpstan", &[])),
            lint("npm run lint", &[]),
        ],
    ));
    project.fails("lint\n");
    let session = project.change_in_a_turn(None, "src/price.ts", "BROKEN\n");
    let failed = project.verify(&session);
    assert_eq!(failed.task.status, TaskStatus::Failed);
    let ran = project.ran();
    assert!(!ran.iter().any(|ran| ran.contains("docker")), "{ran:?}");

    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new()],
        vec![vec![ToolCall {
            id: "call_1".to_string(),
            name: "propose_patch".to_string(),
            arguments_json: json!({
                "summary": "repair",
                "files": [{ "path": "src/price.ts", "content": "let price = 3;\n" }],
            })
            .to_string(),
        }]],
    );
    let repair = project.turn(|sink| {
        project.engine.chat_orchestrator.continue_repair(
            &project.root,
            &session,
            "tester",
            &mut adapter,
            sink,
        )
    });
    project.apply(&repair.patch_proposal.expect("a repair").patch_id);
    project.verify(&session);
    let ran = project.ran();
    assert_eq!(ran.len(), 2, "{ran:?}");
    assert!(ran[0].contains("docker"), "{ran:?}");
    assert!(ran[1].ends_with("npm run lint"), "{ran:?}");
}

/// A stopped run neither passed nor failed, and nothing is remembered of it.
#[test]
fn a_run_that_was_stopped_is_not_finished_and_leaves_no_history() {
    let mut project = shop("stopped");
    let mut config = project.engine.config.clone();
    config.command_timeout_secs = 1;
    // Every duration is over this limit, so one that was kept would show.
    config.quick_check_secs = 0;
    project.engine = WorkspaceEngine::new(config);
    project.save(&setup("", vec![lint("npm run lint", &[])]));
    project.outlasts("run lint\n");
    let session = project.edit(&[("src/price.ts", "let price = 2;")]);
    let result = project.verify(&session);
    assert_eq!(project.ran().len(), 1);
    let report = report(&result);
    let text = &result.response;
    assert!(text.contains("not finished: timed out"), "{text}");
    assert_eq!(report.outcome, Some(VerificationOutcome::NothingVerified));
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
    assert_eq!(project.known("", "npm run lint"), CommandHistory::default());
}

#[test]
fn a_failed_full_run_is_kept_only_when_it_took_long() {
    let project = shop("failed-full");
    project.save(&vitest());
    project.took("", "npm test", 5_000);
    project.fails("npm test\n");
    let session = project.edit(&[("src/price.ts", "BROKEN")]);
    let result = project.verify(&session);
    assert_eq!(result.task.status, TaskStatus::Failed);
    // It failed at once, which does not show that the suite is quick.
    assert_eq!(project.known("", "npm test").last_full_ms, Some(5_000));
}

/// The gate reads stored state only, so a new engine requires the same.
#[test]
fn a_restart_requires_the_same_checks() {
    let project = shop("restart");
    project.save(&vitest());
    let session = project.edit(&[
        ("src/price.ts", "let price = 2;"),
        ("src/price.test.ts", "test(2);"),
    ]);
    let task = project
        .engine
        .session_store
        .read_tasks(&session)
        .unwrap()
        .pop()
        .unwrap();
    let needed = |engine: &WorkspaceEngine| {
        CompletionGateService::new(&engine.session_store, &project.root)
            .floor_checks_needing_verification(&session, &task.id)
            .unwrap()
    };
    let before = needed(&project.engine);
    assert_eq!(
        before,
        [CheckId::new("", "npx vitest run src/price.test.ts")]
    );
    let restarted = WorkspaceEngine::new(project.engine.config.clone());
    assert_eq!(needed(&restarted), before);

    // After the run, a changed duration does not change what it had to do.
    let result = project.verify(&session);
    project.took("", "npm test", 1_000);
    let restarted = WorkspaceEngine::new(project.engine.config.clone());
    let needed = CompletionGateService::new(&restarted.session_store, &project.root)
        .floor_checks_needing_verification(&session, &result.task.id)
        .unwrap();
    assert!(needed.is_empty(), "{needed:?}");
}

/// A crash between the answer and its status: recovery requires what the turn
/// required, by the setup, the tests and the user's limit of that moment.
#[test]
fn recovery_after_a_crash_requires_the_same_checks() {
    let project = shop("recovery");
    project.save(&vitest());
    project.took("", "npm test", 500_000);
    let session = project.edit(&[
        ("src/price.ts", "let price = 2;"),
        ("src/price.test.ts", "test(2);"),
    ]);
    let sessions = &project.engine.session_store;
    let task = sessions.read_tasks(&session).unwrap().pop().unwrap();
    let task = sessions
        .update_task_status(&task, TaskStatus::RunningTool, None)
        .unwrap();
    let settled = CompletionGateService::new(sessions, &project.root)
        .with_quick_check_secs(1000)
        .settle(&task, CompletionSettlement::Gate)
        .unwrap();
    let reasons = settled.report.reasons.clone();
    assert!(
        reasons
            .iter()
            .any(|reason| reason.explanation.contains("npm test")),
        "{reasons:?}"
    );

    let log = project
        .data_dir
        .join("sessions")
        .join(format!("{session}.jsonl"));
    let kept = fs::read_to_string(&log).unwrap();
    let lines: Vec<&str> = kept.lines().collect();
    let marker = lines
        .iter()
        .rposition(|line| line.contains("\"action_started\""))
        .unwrap();
    fs::write(&log, format!("{}\n", lines[..=marker].join("\n"))).unwrap();

    let restarted = WorkspaceEngine::new(project.engine.config.clone());
    classify_session(&restarted.session_store, &restarted.audit_log, &session).unwrap();
    let recovered = restarted
        .session_store
        .read_completion_report(&session, &task.id)
        .unwrap()
        .expect("recovery settles the task");
    assert_eq!(recovered.reasons, reasons);
}

/// Requirement 26.
#[test]
fn a_worker_uses_its_projects_setup_without_the_checks_in_docker() {
    let main = shop("main");
    let project = Project::repository(
        "worker",
        &[
            ("package.json", PACKAGE),
            ("src/price.ts", "let price = 1;\n"),
        ],
    );
    // The setup is saved for the project the worker was started from.
    project
        .store()
        .save(
            &repository_id_for_root(&main.root),
            &setup(
                "",
                vec![
                    docker(lint("docker compose exec -T app phpstan", &[])),
                    lint("npm run lint", &[]),
                ],
            ),
        )
        .unwrap();
    let session = project.edit(&[("src/price.ts", "let price = 2;")]);
    project
        .engine
        .session_store
        .record_worker_spawned(
            &session,
            &WorkerRecord {
                parent_session_id: None,
                parent_task_id: None,
                inherited_protected_paths: Vec::new(),
                source_repository: main.root.clone(),
                worktree_path: project.root.clone(),
                branch: "main".to_string(),
                base_commit: "0000000".to_string(),
                included_uncommitted: false,
                git_commands: Vec::new(),
            },
        )
        .unwrap();
    let result = project.verify(&session);
    let ran = project.ran();
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert!(ran[0].ends_with("npm run lint"));
    let text = report(&result).render();
    assert!(
        text.contains("runs in Docker, which uses the main checkout: docker compose exec"),
        "{text}"
    );
}

// ---------------------------------------------------------------------------
// Several repositories in one folder (acceptance 3)
// ---------------------------------------------------------------------------

/// The eval fixture, with one command for each part.
fn several(name: &str) -> Project {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../eval-harness/fixtures/several-repositories");
    let mut files = Vec::new();
    let mut folders = vec![fixture.clone()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let name = path.strip_prefix(&fixture).unwrap();
                files.push((
                    name.to_string_lossy().to_string(),
                    fs::read_to_string(&path).unwrap(),
                ));
            }
        }
    }
    let files: Vec<(&str, &str)> = files
        .iter()
        .filter(|(path, _)| path != "fixture.toml")
        .map(|(path, content)| (path.as_str(), content.as_str()))
        .collect();
    let project = Project::folder(name, &files, |_| {});
    for part in ["api-contract", "backend", "web-client"] {
        make_repository(&project.root.join(part));
    }
    for (part, command) in [
        ("api-contract", lint("npx redocly lint openapi.yaml", &[])),
        (
            "backend",
            docker(related(
                "docker compose exec -T backend vendor/bin/phpunit <tests>",
                &["**/*.php"],
            )),
        ),
        ("web-client", lint("npx tsc --noEmit", &[])),
    ] {
        project.save(&setup(part, vec![in_directory(part, command)]));
    }
    project
}

const CONTRACT: (&str, &str) = ("api-contract/openapi.yaml", "openapi: 3.1.0");
const BACKEND: [(&str, &str); 2] = [
    ("backend/src/InvoiceTotal.php", "<?php // 2"),
    ("backend/tests/InvoiceTotalTest.php", "<?php // 2"),
];
const CLIENT: (&str, &str) = ("web-client/src/invoice.ts", "export const total_cents = 2;");

#[test]
fn a_change_in_one_of_several_repositories_runs_only_its_checks() {
    let project = several("one-part");
    let session = project.edit(&[CLIENT]);
    let result = project.verify(&session);
    assert_eq!(project.ran(), ["web-client: npx tsc --noEmit"]);
    assert_eq!(result.task.status, TaskStatus::Complete);
}

#[test]
fn a_change_across_several_repositories_reports_each_in_order() {
    let project = several("all-parts");
    let session = project.edit(&[CONTRACT, BACKEND[0], BACKEND[1], CLIENT]);
    let result = project.verify(&session);
    assert_eq!(
        project.ran(),
        [
            "api-contract: npx redocly lint openapi.yaml",
            "backend: docker compose exec -T backend vendor/bin/phpunit tests/InvoiceTotalTest.php",
            "web-client: npx tsc --noEmit",
        ]
    );
    let parts: Vec<&str> = report(&result)
        .subprojects
        .iter()
        .map(|part| part.name.as_str())
        .collect();
    assert_eq!(parts, ["api-contract", "backend", "web-client"]);
    assert_eq!(result.task.status, TaskStatus::Complete);
}

#[test]
fn a_failing_part_leaves_the_task_not_done() {
    let project = several("failing-part");
    project.fails("phpunit\n");
    let session = project.edit(&[
        CONTRACT,
        ("backend/src/InvoiceTotal.php", "<?php // BROKEN"),
        BACKEND[1],
        CLIENT,
    ]);
    let result = project.verify(&session);
    // Nothing outside Git can be compared with, so what failed runs again.
    assert_eq!(project.ran().len(), 4, "the others still run");
    assert_ne!(result.task.status, TaskStatus::Complete);
    assert_eq!(report(&result).failed.len(), 1);
}

// ---------------------------------------------------------------------------
// Without a setup
// ---------------------------------------------------------------------------

/// Nothing is written or said about setups for a project that has none.
#[test]
fn without_a_setup_in_force_nothing_changes() {
    let project = shop("without");
    let session = project.edit(&[("src/price.ts", "let price = 2;")]);
    let result = project.verify(&session);
    assert!(!project.ran().is_empty());
    let log = fs::read_to_string(
        project
            .data_dir
            .join("sessions")
            .join(format!("{session}.jsonl")),
    )
    .unwrap();
    assert!(!log.contains("verification_setup"));
    assert!(!log.contains("project_setup"));
    let report = serde_json::to_value(report(&result)).unwrap();
    for key in ["offered", "related", "waiting", "leftOut", "notFinished"] {
        assert!(report.get(key).is_none(), "{key}");
    }
}

// ---------------------------------------------------------------------------
// Steady within a task
// ---------------------------------------------------------------------------

/// The setup's checks do not stand in for one the approved plan requires.
#[test]
fn an_approved_plans_check_applies_beside_a_setup() {
    let project = shop("plan");
    project.save(&setup("", vec![lint("npm run lint", &[])]));
    let session = project.edit(&[("src/price.ts", "let price = 2;")]);
    let sessions = &project.engine.session_store;
    let task = sessions.read_tasks(&session).unwrap().pop().unwrap();
    let mut plan = TaskPlan::new(task.id.clone(), 1);
    plan.steps.push(PlanStep {
        id: "step_1".to_string(),
        title: "Change the price".to_string(),
        detail: None,
        status: StepStatus::Completed,
        depends_on: Vec::new(),
        started_at_ms: Some(1),
        completed_at_ms: Some(2),
        evidence: Vec::new(),
        check: Some(PlannedCheck {
            command: "npx prettier --check .".to_string(),
            working_directory: String::new(),
            purpose: "the style is right".to_string(),
            required: true,
            version: 1,
        }),
        build: None,
    });
    sessions.create_plan(&task, &plan).unwrap();
    sessions.approve_plan(&task, "tester").unwrap();
    let result = project.verify(&session);
    let ran = project.ran();
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert!(ran[0].ends_with("npm run lint"));
    let settled = CompletionGateService::new(&project.engine.session_store, &project.root)
        .settle(&result.task, CompletionSettlement::Gate)
        .unwrap();
    assert_eq!(settled.task.status, TaskStatus::Incomplete);
    assert!(
        settled
            .report
            .reasons
            .iter()
            .any(|reason| reason.explanation.contains("npx prettier --check .")),
        "{:?}",
        settled.report
    );
}

/// Picking other tests does not hide one that failed.
#[test]
fn a_test_that_failed_stays_when_others_are_picked() {
    let project = shop("failed-test");
    project.save(&vitest());
    fs::write(project.root.join("src/other.test.ts"), "test();\n").unwrap();
    project.fails("vitest\n");
    let session = project.edit(&[("src/price.ts", "BROKEN")]);
    let pick = |test: &str| {
        let sessions = &project.engine.session_store;
        let task = sessions.read_tasks(&session).unwrap().pop().unwrap();
        sessions
            .append_tests_selected(&session, &task.id, "", &strings(&[test]))
            .unwrap();
    };
    pick("src/price.test.ts");
    let failed = project.verify(&session);
    assert_ne!(failed.task.status, TaskStatus::Complete);
    pick("src/other.test.ts");
    let needed = CompletionGateService::new(&project.engine.session_store, &project.root)
        .floor_checks_needing_verification(&session, &failed.task.id)
        .unwrap();
    assert_eq!(
        needed,
        [CheckId::new(
            "",
            "npx vitest run src/price.test.ts src/other.test.ts"
        )]
    );
}

/// A saved command the policy blocks stays blocked (requirement 17).
#[test]
fn a_setup_does_not_unblock_a_command() {
    let project = shop("blocked");
    project.save(&setup("", vec![lint("sudo rm -rf /", &[])]));
    let session = project.edit(&[("src/price.ts", "let price = 2;")]);
    let result = project.verify(&session);
    assert!(project.ran().is_empty());
    assert_ne!(result.task.status, TaskStatus::Complete);
}

/// Spec 122 Task 9, acceptance 12: the full suite left to the user is a #123
/// command block with its last run. The task was complete before it ran, and
/// no full run started by itself.
#[test]
fn the_offered_full_suite_is_a_command_block_with_its_last_run() {
    let project = Project::repository(
        "full-block",
        &[
            ("composer.json", r#"{ "scripts": { "test": "phpunit" } }"#),
            ("src/Price.php", "<?php\n"),
            ("tests/PriceTest.php", "<?php\n"),
        ],
    );
    project.save(&setup(
        "",
        vec![
            related("phpunit <tests>", &[]),
            full("phpunit --testsuite all", &[]),
        ],
    ));
    project.took("", "phpunit --testsuite all", 47 * 60 * 1_000);
    let session = project.edit(&[
        ("src/Price.php", "<?php 2;"),
        ("tests/PriceTest.php", "<?php 2;"),
    ]);
    let result = project.verify(&session);
    let ran = project.ran();
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert!(ran[0].ends_with("phpunit tests/PriceTest.php"));
    assert_eq!(result.task.status, TaskStatus::Complete);
    let report = report(&result);
    assert_eq!(
        offers(&report.offered),
        [("phpunit --testsuite all", Some(47 * 60 * 1_000))]
    );
    let text = report.render();
    assert!(text.contains("Last run: 47 min"), "{text}");
    assert!(
        text.contains("```run-command\nphpunit --testsuite all\n```"),
        "{text}"
    );
}

/// Found on Damaian's own repository (2027-01-01): a finished task ended as
/// failed, because names of two packages went to the first command, and behind
/// one `--test`.
#[test]
fn each_cargo_command_gets_the_tests_it_can_run() {
    let project = Project::repository(
        "cargo-targets",
        &[
            ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
            ("crates/engine/Cargo.toml", "[package]\nname = \"engine\"\n"),
            ("crates/engine/src/lib.rs", "// 1\n"),
            ("crates/engine/tests/page.rs", "// 1\n"),
            ("crates/engine/tests/view/main.rs", "// 1\n"),
            (
                "crates/shell/Cargo.toml",
                "[package]\nname = \"shell\"\n\n[[test]]\nname = \"odd\"\npath = \"odd.rs\"\n",
            ),
            ("crates/shell/src/lib.rs", "// 1\n"),
        ],
    );
    project.save(&setup(
        "",
        vec![
            related("cargo nextest run -p engine --test <tests>", &[]),
            related("cargo nextest run -p shell --test <tests>", &[]),
            related("cargo nextest run -p shell <tests>", &[]),
        ],
    ));
    let session = project.edit(&[("crates/engine/src/lib.rs", "// 2")]);
    let task = project
        .engine
        .session_store
        .read_tasks(&session)
        .unwrap()
        .pop()
        .unwrap();
    project
        .engine
        .session_store
        .append_tests_selected(
            &session,
            &task.id,
            "",
            &strings(&["page", "view", "route_tests", "odd"]),
        )
        .unwrap();
    project.verify(&session);

    let ran: Vec<String> = project
        .ran()
        .into_iter()
        .filter(|command| command.contains("nextest"))
        .map(|command| command.split_once(": ").unwrap().1.to_string())
        .collect();
    assert_eq!(
        ran,
        [
            "cargo nextest run -p engine --test page --test view",
            "cargo nextest run -p shell --test odd",
            "cargo nextest run -p shell route_tests",
        ]
    );
}
