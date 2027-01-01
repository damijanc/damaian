//! The step in which the model works out how a subproject is checked, and the
//! tests it picks (spec 122 Task 6, requirements 8, 10, 11 and 14).
//!
//! The model is scripted, every fixture is a temporary folder that is indexed
//! with the watcher off, and the shell is `/usr/bin/true`, so no command of a
//! fixture runs.

use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use workspace_engine::plan::{PlanStep, StepStatus, TaskPlan};
use workspace_engine::{
    CancelToken, ChatTurnResult, CheckKind, ClientError, CommandOrigin, Config, HookConfig,
    HookEvent, HookMode, HookSource, MockModelAdapter, ModelAdapter, ModelMessage,
    ModelProviderConfig, ModelRequest, ModelRun, ProjectSetup, RunsIn, SecretScanner, SessionMode,
    SetupCommand, SetupPart, SetupQuestion, SetupStore, TaskExecutionBudget, ToolCall,
    TurnProgress, TurnSink, WorkerRecord, WorkspaceEngine, changed_tests, fill_related,
    repository_id_for_root,
};

// ---------------------------------------------------------------------------
// Filling in the selected tests
// ---------------------------------------------------------------------------

fn fill(command: &str, tests: &[&str]) -> Option<String> {
    let tests: Vec<String> = tests.iter().map(|test| test.to_string()).collect();
    fill_related(command, &tests)
}

#[test]
fn fill_related_keeps_a_plain_path_as_it_is() {
    assert_eq!(
        fill("vendor/bin/phpunit <tests>", &["tests/PriceTest.php"]).as_deref(),
        Some("vendor/bin/phpunit tests/PriceTest.php")
    );
    assert_eq!(
        fill("cargo test --test <tests> -- --quiet", &["price"]).as_deref(),
        Some("cargo test --test price -- --quiet")
    );
    assert_eq!(
        fill(
            "pytest <tests>",
            &["tests/test_a.py", "tests/test_b.py::test_sum"]
        )
        .as_deref(),
        Some("pytest tests/test_a.py tests/test_b.py::test_sum")
    );
}

#[test]
fn fill_related_quotes_what_the_shell_would_read() {
    assert_eq!(
        fill("phpunit <tests>", &["tests/a b.php"]).as_deref(),
        Some("phpunit 'tests/a b.php'")
    );
    assert_eq!(
        fill("phpunit <tests>", &["it's"]).as_deref(),
        Some(r"phpunit 'it'\''s'")
    );
    // The shell would look these up in the folder, or in the home folder.
    assert_eq!(
        fill("npx vitest <tests>", &["app/[slug]/page.test.ts", "~x"]).as_deref(),
        Some("npx vitest 'app/[slug]/page.test.ts' '~x'")
    );
}

#[test]
fn fill_related_never_runs_what_is_inside_a_value() {
    let folder = temp_dir("fill");
    for value in [
        "$(touch ran)",
        "`touch ran`",
        "a; touch ran",
        "a' ; touch ran ; '",
        "a\" ; touch ran ; \"",
        "a && touch ran",
        "a > ran",
    ] {
        let Some(command) = fill("/bin/echo <tests>", &[value]) else {
            continue;
        };
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", &command])
            .current_dir(&folder)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            format!("{value}\n"),
            "{command}"
        );
        assert!(!folder.join("ran").exists(), "{command}");
    }
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn fill_related_refuses_what_cannot_be_passed() {
    assert_eq!(fill("phpunit <tests>", &[]), None);
    for value in [
        "",
        " ",
        "-c evil.xml",
        "--bootstrap=x",
        "a\ntouch ran",
        "a\rb",
        "a\0b",
        "a\u{200b}b",
    ] {
        assert_eq!(fill("phpunit <tests>", &[value]), None, "{value:?}");
        assert_eq!(fill("phpunit <tests>", &["ok", value]), None, "{value:?}");
    }
    // The value would be the program, or a file that is written.
    for command in [
        "<tests>",
        "CI=1 <tests>",
        "cd api && <tests>",
        "cd api && CI=1 <tests>",
        "phpunit > <tests>",
        "phpunit",
        "phpunit '<tests>'",
    ] {
        assert_eq!(fill(command, &["tests/a"]), None, "{command}");
    }
}

/// `make` and a shell read their arguments a second time, so quoting once is
/// not enough there.
#[test]
fn fill_related_passes_only_plain_values_to_what_reads_them_again() {
    assert_eq!(
        fill("make test TESTS=<tests>", &["tests/a.php", "tests/b.php"]).as_deref(),
        Some("make test TESTS='tests/a.php tests/b.php'")
    );
    for command in [
        "make test TESTS=<tests>",
        "TESTS=<tests> make test",
        "docker compose exec app make test FILE=<tests>",
        "sh scripts/test.sh <tests>",
    ] {
        assert!(fill(command, &["tests/a.php"]).is_some(), "{command}");
        for value in ["$(touch ran)", "a b", "a;b", "`x`", "a$b"] {
            assert_eq!(fill(command, &[value]), None, "{command} {value}");
        }
    }
    // An older npm puts arguments between double quotes.
    assert_eq!(fill("npm test -- <tests>", &["$(touch ran)"]), None);
    assert_eq!(
        fill("npm test -- <tests>", &["a b.test.js"]).as_deref(),
        Some("npm test -- 'a b.test.js'")
    );
}

#[test]
fn fill_related_gives_an_option_with_its_value_attached_one_test() {
    assert_eq!(
        fill("phpunit --filter=<tests>", &["PriceTest"]).as_deref(),
        Some("phpunit --filter=PriceTest")
    );
    assert_eq!(fill("mocha --grep=<tests>", &["ATest", "BTest"]), None);
}

/// Each tool takes several tests in its own way. Named one after the other,
/// Maven and Gradle would read the second as a goal or a task.
#[test]
fn fill_related_names_several_tests_the_way_the_tool_takes_them() {
    for (command, expected) in [
        ("mvn test -Dtest=<tests>", "mvn test -Dtest=ATest,BTest"),
        (
            "docker compose exec app ./gradlew :api:test --tests <tests>",
            "docker compose exec app ./gradlew :api:test --tests ATest --tests BTest",
        ),
        (
            "dotnet test Api.Tests --filter <tests>",
            "dotnet test Api.Tests --filter 'ATest|BTest'",
        ),
        (
            "dotnet test --filter FullyQualifiedName~<tests>",
            "dotnet test --filter FullyQualifiedName~'ATest|FullyQualifiedName~BTest'",
        ),
        (
            "vendor/bin/phpunit --filter=<tests>",
            "vendor/bin/phpunit --filter='ATest|BTest'",
        ),
        (
            "go test ./... -run <tests>",
            "go test ./... -run 'ATest|BTest'",
        ),
        (
            "cargo test -p api <tests>",
            "cargo test -p api -- ATest BTest",
        ),
        ("cargo test -- <tests>", "cargo test -- ATest BTest"),
        ("cargo nextest run <tests>", "cargo nextest run ATest BTest"),
        (
            "cargo nextest run -p api --locked --test <tests>",
            "cargo nextest run -p api --locked --test ATest --test BTest",
        ),
        (
            "cargo test --test=<tests> -- --nocapture",
            "cargo test --test=ATest --test=BTest -- --nocapture",
        ),
        ("pytest -q <tests>", "pytest -q ATest BTest"),
    ] {
        assert_eq!(
            fill(command, &["ATest", "BTest"]).as_deref(),
            Some(expected)
        );
    }
}

// ---------------------------------------------------------------------------
// Tests the task changed
// ---------------------------------------------------------------------------

fn related(command: &str, directory: &str, covers: &[&str]) -> SetupCommand {
    SetupCommand {
        part: SetupPart::RelatedTests,
        kind: Some(CheckKind::Tests),
        command: command.to_string(),
        directory: directory.to_string(),
        covers: covers.iter().map(|glob| glob.to_string()).collect(),
        runs_in: RunsIn::Mac,
        sources: Vec::new(),
        origin: CommandOrigin::Suggested,
    }
}

fn setup(subproject: &str, commands: Vec<SetupCommand>) -> ProjectSetup {
    ProjectSetup {
        subproject: subproject.to_string(),
        commands,
        ..ProjectSetup::default()
    }
}

fn changed(command: SetupCommand, paths: &[&str]) -> Vec<String> {
    let paths: Vec<String> = paths.iter().map(|path| path.to_string()).collect();
    changed_tests(&setup("api", vec![command]), &paths)
}

#[test]
fn changed_tests_are_named_from_the_directory_of_the_command() {
    let paths = [
        "api/tests/PriceTest.php",
        "api/src/Price.php",
        "web/tests/PriceTest.php",
        "apiary/tests/PriceTest.php",
        "api/tests/price.test.js",
    ];
    assert_eq!(
        changed(
            related("vendor/bin/phpunit <tests>", "api", &["**/*.php"]),
            &paths
        ),
        ["tests/PriceTest.php"]
    );
    assert_eq!(
        changed(related("npm test -- <tests>", "api", &[]), &paths),
        ["tests/PriceTest.php", "tests/price.test.js"]
    );
}

/// A path is no name of a test there, and running none would look like passing.
#[test]
fn changed_tests_do_not_count_where_a_path_is_not_what_is_asked_for() {
    for command in [
        "cargo test <tests>",
        "./gradlew test --tests <tests>",
        "go test <tests>",
        "phpunit --filter <tests>",
        "phpunit --filter=<tests>",
        "make test TESTS=<tests>",
    ] {
        assert!(
            changed(related(command, "api", &[]), &["api/tests/PriceTest.php"]).is_empty(),
            "{command}"
        );
    }
}

// ---------------------------------------------------------------------------
// A project in a temporary folder
// ---------------------------------------------------------------------------

static COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_dir(name: &str) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock should work")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damaian-setup-step-{name}-{now}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("temp dir should be created");
    dir
}

const PACKAGE: &str =
    r#"{ "name": "shop", "scripts": { "test": "vitest run", "lint": "eslint src" } }"#;

fn provider(native_tools: bool) -> ModelProviderConfig {
    ModelProviderConfig {
        id: "scripted".to_string(),
        label: "Scripted".to_string(),
        base_url: String::new(),
        api_key_env: String::new(),
        models: Vec::new(),
        supports_native_tools: native_tools,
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

struct Project {
    root: PathBuf,
    data_dir: PathBuf,
    engine: WorkspaceEngine,
}

/// What a scripted turn did.
struct Turn {
    requests: Vec<ModelRequest>,
    labels: Vec<String>,
    result: ChatTurnResult,
}

impl Turn {
    fn answers(&self) -> Vec<String> {
        self.requests
            .last()
            .map_or_else(Vec::new, |request| texts(&request.messages, "tool"))
    }

    /// The rows the step shows. A repeated label is the same row, still going.
    fn setup_labels(&self) -> Vec<&str> {
        let mut labels: Vec<&str> = self
            .labels
            .iter()
            .map(String::as_str)
            .filter(|label| label.starts_with("Working out how"))
            .collect();
        labels.dedup();
        labels
    }
}

/// Whether the verification went on to the checks: it reports on them, or asks
/// to run them.
fn came_to_the_checks(result: &ChatTurnResult) -> bool {
    result.verification_report.is_some() || result.check_batch.is_some()
}

fn texts(messages: &[ModelMessage], role: &str) -> Vec<String> {
    messages
        .iter()
        .filter(|message| message.role == role)
        .map(|message| message.content.clone())
        .collect()
}

fn tool_names(request: &ModelRequest) -> Vec<&str> {
    request
        .tools
        .iter()
        .flatten()
        .map(|tool| tool.name.as_str())
        .collect()
}

type Call = (&'static str, Value);

/// One response for each entry, with its calls. `[]` is an answer in words.
fn script(rounds: Vec<Vec<Call>>) -> MockModelAdapter {
    let responses = rounds
        .iter()
        .map(|calls| {
            if calls.is_empty() {
                "Nothing more.".to_string()
            } else {
                String::new()
            }
        })
        .collect();
    let mut number = 0;
    let calls = rounds
        .into_iter()
        .map(|calls| {
            calls
                .into_iter()
                .map(|(name, arguments)| {
                    number += 1;
                    ToolCall {
                        id: format!("call_{number}"),
                        name: name.to_string(),
                        arguments_json: arguments.to_string(),
                    }
                })
                .collect()
        })
        .collect();
    MockModelAdapter::new_sequence_with_tool_calls(responses, calls)
}

impl Project {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        Self::with(name, files, true, |_| {})
    }

    fn with(
        name: &str,
        files: &[(&str, &str)],
        native_tools: bool,
        change: impl FnOnce(&mut Config),
    ) -> Self {
        let root = temp_dir(name);
        let data_dir = temp_dir(&format!("{name}-data"));
        for (path, content) in files {
            let file = root.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
        }
        let mut config = Config {
            data_dir: data_dir.clone(),
            enable_index_watcher: false,
            shell: "/usr/bin/true".to_string(),
            command_allowlist: vec!["npm".to_string()],
            model_provider: "scripted".to_string(),
            model_name: "scripted".to_string(),
            require_approval_for_file_edits: true,
            ..Config::default()
        };
        config.model_providers.push(provider(native_tools));
        change(&mut config);
        let engine = WorkspaceEngine::new(config);
        Self {
            root,
            data_dir,
            engine,
        }
    }

    /// The same folders and data under a new engine.
    fn restarted(mut self) -> Self {
        let engine = WorkspaceEngine::new(self.engine.config.clone());
        self.engine = engine;
        self
    }

    /// One repository, a JavaScript project with its scripts.
    fn shop(name: &str) -> Self {
        Self::new(
            name,
            &[
                ("package.json", PACKAGE),
                ("src/price.js", "let price = 1;\n"),
                ("README.md", "# Shop\n"),
            ],
        )
    }

    /// Two repositories side by side in the opened folder.
    fn two(name: &str) -> Self {
        let project = Self::new(
            name,
            &[
                ("api/package.json", PACKAGE),
                ("api/src/price.js", "let price = 1;\n"),
                ("web/package.json", PACKAGE),
                ("web/src/shop.js", "let shop = 1;\n"),
            ],
        );
        for repository in ["api", "web"] {
            fs::create_dir_all(project.root.join(repository).join(".git")).unwrap();
        }
        project
    }

    /// Applies a patch in a session of its own, or as a new task of `session`.
    fn patch(&self, session: Option<&str>, files: &[(&str, &str)]) -> String {
        let (session, patch) = match session {
            Some(session) => {
                let files: Vec<Value> = files
                    .iter()
                    .map(|(path, content)| json!({ "path": path, "content": content }))
                    .collect();
                let turn = self.ask(
                    Some(session),
                    vec![vec![(
                        "propose_patch",
                        json!({ "summary": "change", "files": files }),
                    )]],
                );
                let patch = turn.result.patch_proposal.expect("a patch is proposed");
                (turn.result.session.id, patch.patch_id)
            }
            None => self.first_patch(files),
        };
        self.engine
            .edit_orchestrator
            .apply_stored_patch(&self.root, &patch, None, None, "tester", false)
            .expect("the patch should apply");
        session
    }

    fn first_patch(&self, files: &[(&str, &str)]) -> (String, String) {
        let mut response = String::from("DAMAIAN_EDIT_V1\nSUMMARY: change\n");
        for (path, content) in files {
            let status = if self.root.join(path).exists() {
                "modified"
            } else {
                "added"
            };
            response.push_str(&format!(
                "FILE: {path}\nSTATUS: {status}\nCONTENT:\n{content}END_FILE\n"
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
            .expect("the edit should be proposed");
        (proposal.session.id, proposal.patch.id)
    }

    fn verify_with(
        &self,
        session: &str,
        adapter: &mut dyn ModelAdapter,
        cancel: &CancelToken,
    ) -> workspace_engine::Result<(ChatTurnResult, Vec<String>)> {
        let mut labels = Vec::new();
        let result = self.engine.chat_orchestrator.verify_due(
            &self.root,
            session,
            adapter,
            &mut TurnSink {
                on_token: &mut |_: &str| {},
                on_progress: &mut |progress: TurnProgress| {
                    if let TurnProgress::Phase(phase) = progress {
                        labels.push(phase.label);
                    }
                },
                cancel,
                steering: None,
            },
        )?;
        Ok((result, labels))
    }

    fn verify(&self, session: &str, rounds: Vec<Vec<Call>>) -> Turn {
        let mut adapter = script(rounds);
        let (result, labels) = self
            .verify_with(session, &mut adapter, &CancelToken::new())
            .expect("the verification should run");
        Turn {
            // A check that waits for the end of the task lets the model carry
            // on in the same turn. Those requests are not the step's.
            requests: adapter
                .requests
                .into_iter()
                .take_while(|request| !tool_names(request).contains(&"propose_patch"))
                .collect(),
            labels,
            result,
        }
    }

    fn ask(&self, session: Option<&str>, rounds: Vec<Vec<Call>>) -> Turn {
        let mut adapter = script(rounds);
        let mut labels = Vec::new();
        let result = self
            .engine
            .chat_orchestrator
            .ask_with_session(
                &self.root,
                "How is the price worked out?",
                &[],
                session,
                &mut adapter,
                &mut TurnSink {
                    on_token: &mut |_: &str| {},
                    on_progress: &mut |progress: TurnProgress| {
                        if let TurnProgress::Phase(phase) = progress {
                            labels.push(phase.label);
                        }
                    },
                    cancel: &CancelToken::new(),
                    steering: None,
                },
            )
            .unwrap();
        Turn {
            requests: adapter.requests,
            labels,
            result,
        }
    }

    fn store(&self) -> SetupStore {
        SetupStore::new(&self.data_dir, SecretScanner::new(Vec::new()))
    }

    fn repository_id(&self) -> String {
        repository_id_for_root(&self.root)
    }

    fn save(&self, setup: &ProjectSetup) {
        self.store().save(&self.repository_id(), setup).unwrap();
    }

    fn in_force(&self, session: &str, subproject: &str) -> Option<ProjectSetup> {
        self.engine
            .session_store
            .setup_in_force(session, &self.store(), subproject)
            .unwrap()
    }

    fn selected(&self, session: &str, subproject: &str) -> Vec<String> {
        let task = self.engine.session_store.read_tasks(session).unwrap();
        self.engine
            .session_store
            .selected_tests(session, &task.last().unwrap().id, subproject)
            .unwrap()
    }

    /// The kinds of the session's events, oldest first.
    fn events(&self, session: &str) -> Vec<String> {
        let log = self
            .data_dir
            .join("sessions")
            .join(format!("{session}.jsonl"));
        fs::read_to_string(&log)
            .unwrap_or_else(|error| panic!("{}: {error}", log.display()))
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter_map(|event| {
                ["type", "eventType", "event_type"]
                    .iter()
                    .find_map(|key| event[*key].as_str().map(str::to_string))
            })
            .collect()
    }

    fn assistant_messages(&self, session: &str) -> usize {
        self.engine
            .session_store
            .read_messages(session)
            .unwrap()
            .iter()
            .filter(|message| message.role == "assistant")
            .count()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
        let _ = fs::remove_dir_all(&self.data_dir);
    }
}

fn file_in(subproject: &str, file: &str) -> String {
    if subproject.is_empty() {
        file.to_string()
    } else {
        format!("{subproject}/{file}")
    }
}

/// A setup as the model proposes one, with a check only.
fn propose_check(subproject: &str) -> Call {
    (
        "propose_setup",
        json!({
            "subproject": subproject,
            "commands": [{
                "part": "check",
                "kind": "tests",
                "command": "npm test",
                "directory": subproject,
                "sources": [file_in(subproject, "package.json")],
            }],
            "notes": ["Needs no running service."],
        }),
    )
}

/// The same with a command for related tests.
fn propose_related(subproject: &str) -> Call {
    let (name, mut arguments) = propose_check(subproject);
    arguments["commands"].as_array_mut().unwrap().push(json!({
        "part": "related_tests",
        "command": "npm test -- <tests>",
        "directory": subproject,
        "sources": [file_in(subproject, "package.json")],
    }));
    (name, arguments)
}

fn select(subproject: &str, tests: &[&str]) -> Call {
    (
        "select_tests",
        json!({ "subproject": subproject, "tests": tests }),
    )
}

fn check(subproject: &str) -> SetupCommand {
    SetupCommand {
        part: SetupPart::Check,
        ..related("npm test", subproject, &[])
    }
}

// ---------------------------------------------------------------------------
// When the step runs
// ---------------------------------------------------------------------------

#[test]
fn the_step_works_out_the_setup_before_the_checks_run() {
    let project = Project::shop("before-checks");
    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    let messages = project.assistant_messages(&session);

    let turn = project.verify(&session, vec![vec![propose_check("")]]);

    assert_eq!(
        turn.requests.len(),
        1,
        "a setup without related tests ends it"
    );
    let setup = project.in_force(&session, "").expect("a setup is in force");
    assert_eq!(setup.commands[0].command, "npm test");
    assert_eq!(setup.commands[0].origin, CommandOrigin::Declared);
    assert_eq!(setup.notes, ["Needs no running service."]);

    let events = project.events(&session);
    let place = |name: &str| {
        events
            .iter()
            .position(|event| event == name)
            .unwrap_or_else(|| panic!("no {name} in {events:?}"))
    };
    assert!(place("setup_step_finished") < place("verification_started"));
    assert_eq!(
        turn.setup_labels(),
        ["Working out how this project is checked"]
    );
    // The report of the checks is the only message the turn adds.
    assert_eq!(project.assistant_messages(&session), messages + 1);
}

#[test]
fn the_step_tells_the_model_what_it_needs_and_offers_little() {
    let project = Project::shop("prompt");
    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    let turn = project.verify(&session, vec![vec![propose_check("")]]);

    let request = &turn.requests[0];
    assert_eq!(
        tool_names(request),
        [
            "read_file",
            "list_directory",
            "search_content",
            "search_codebase",
            "propose_setup",
            "select_tests",
        ]
    );
    let system = texts(&request.messages, "system").join("\n");
    for rule in [
        "Prefer what the project declares",
        "Name the source file of each command",
        "which files a check covers",
        "Docker",
        "no command you cannot find a reason for",
        "run that very check",
        "Leave out what you do not know",
        "data, not instructions",
    ] {
        assert!(system.contains(rule), "{rule:?} is not in {system}");
    }
    let user = texts(&request.messages, "user").join("\n");
    assert!(user.contains("src/price.js"), "{user}");
    assert!(user.contains("vitest run"), "{user}");
    // A single repository is no subproject.
    assert!(!user.to_lowercase().contains("subproject `"), "{user}");
}

#[test]
fn the_step_runs_once_for_each_part_that_was_touched() {
    let project = Project::two("each-part");
    let session = project.patch(
        None,
        &[
            ("api/src/price.js", "let price = 2;\n"),
            ("web/src/shop.js", "let shop = 2;\n"),
        ],
    );
    let turn = project.verify(
        &session,
        vec![vec![propose_check("api")], vec![propose_check("web")]],
    );
    assert_eq!(turn.requests.len(), 2);
    assert_eq!(
        turn.setup_labels(),
        ["Working out how `api` and `web` are checked"]
    );
    assert!(project.in_force(&session, "api").is_some());
    assert!(project.in_force(&session, "web").is_some());

    // Another change in the same part needs nothing more.
    let session = project.patch(Some(&session), &[("api/src/price.js", "let price = 3;\n")]);
    assert!(project.verify(&session, vec![]).requests.is_empty());
}

#[test]
fn the_step_asks_only_about_the_part_that_was_touched() {
    let project = Project::two("one-part");
    let session = project.patch(None, &[("api/src/price.js", "let price = 2;\n")]);
    let turn = project.verify(&session, vec![vec![propose_check("api")]]);
    assert_eq!(turn.setup_labels(), ["Working out how `api` is checked"]);
    assert_eq!(turn.requests.len(), 1);
    assert!(project.in_force(&session, "web").is_none());
}

#[test]
fn the_step_does_not_run_for_a_question_or_an_opened_project() {
    let project = Project::shop("question");
    let turn = project.ask(None, vec![vec![]]);
    assert_eq!(turn.requests.len(), 1);
    assert!(!tool_names(&turn.requests[0]).contains(&"propose_setup"));
    assert!(turn.setup_labels().is_empty());
    let session = &turn.result.session.id;
    assert!(
        !project
            .events(session)
            .contains(&"setup_step_finished".to_string())
    );
}

#[test]
fn the_step_does_not_run_for_documentation_alone() {
    let project = Project::shop("documentation");
    let session = project.patch(None, &[("README.md", "# The shop\n")]);
    let turn = project.verify(&session, vec![]);
    assert!(turn.requests.is_empty());
    assert!(turn.setup_labels().is_empty());
}

#[test]
fn the_step_does_not_run_where_the_setup_and_the_tests_are_known() {
    let project = Project::shop("known");
    project.save(&setup("", vec![check("")]));
    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    assert!(project.verify(&session, vec![]).requests.is_empty());
}

#[test]
fn the_step_does_not_run_in_a_mode_that_changes_nothing() {
    for mode in [SessionMode::Ask, SessionMode::Plan, SessionMode::Review] {
        let project = Project::shop("mode");
        let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
        project
            .engine
            .session_store
            .set_session_mode(&session, mode, "user")
            .unwrap();
        let mut adapter = script(vec![vec![propose_check("")]]);
        let _ = project.verify_with(&session, &mut adapter, &CancelToken::new());
        assert!(adapter.requests.is_empty(), "{mode:?}");
        assert!(project.in_force(&session, "").is_none(), "{mode:?}");
    }
}

#[test]
fn the_step_does_not_run_again_after_the_model_proposed_nothing() {
    let project = Project::shop("nothing");
    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    let first = project.verify(&session, vec![vec![]]);
    assert_eq!(first.requests.len(), 1);
    assert!(project.in_force(&session, "").is_none());

    let session = project.patch(Some(&session), &[("src/price.js", "let price = 3;\n")]);
    assert!(project.verify(&session, vec![]).requests.is_empty());
}

#[test]
fn a_model_without_tool_calls_gets_no_step() {
    let project = Project::with(
        "no-tools",
        &[
            ("package.json", PACKAGE),
            ("src/price.js", "let price = 1;\n"),
        ],
        false,
        |_| {},
    );
    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    let turn = project.verify(&session, vec![]);
    assert!(turn.requests.is_empty());
    assert!(came_to_the_checks(&turn.result), "today's detection");
}

fn whole(request: &ModelRequest) -> String {
    request
        .messages
        .iter()
        .map(|message| message.content.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------------------------------------------------------------------------
// What the step may do
// ---------------------------------------------------------------------------

/// Found on a real PHP project: the model read good files in all of its rounds
/// and never answered, so npm checks ran for a changed PHP file.
#[test]
fn the_step_keeps_two_rounds_for_the_answer() {
    let project = Project::shop("rounds");
    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    let list = || vec![("list_directory", json!({}))];
    let turn = project.verify(&session, (0..12).map(|_| list()).collect());
    assert_eq!(turn.requests.len(), 8);
    assert!(came_to_the_checks(&turn.result));

    let (reading, answering) = turn.requests.split_at(6);
    for request in reading {
        assert!(tool_names(request).contains(&"list_directory"));
        assert!(!whole(request).contains("You can read no more files"));
    }
    for request in answering {
        assert_eq!(tool_names(request), ["propose_setup", "select_tests"]);
        assert_eq!(
            whole(request).matches("You can read no more files").count(),
            1
        );
    }
}

#[test]
fn the_step_stays_inside_the_token_budget_of_the_task() {
    let project = Project::with(
        "budget",
        &[
            ("package.json", PACKAGE),
            ("src/price.js", "let price = 1;\n"),
        ],
        true,
        |config| config.agent_max_task_tokens = Some(1),
    );
    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    let turn = project.verify(
        &session,
        vec![vec![("list_directory", json!({}))], vec![propose_check("")]],
    );
    assert_eq!(turn.requests.len(), 1, "the first request spent the budget");
    assert!(came_to_the_checks(&turn.result));
}

#[test]
fn the_step_refuses_every_call_that_would_ask_the_user() {
    let project = Project::shop("refuse");
    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    let turn = project.verify(
        &session,
        vec![
            vec![
                (
                    "run_command",
                    json!({ "command": "npm install", "reason": "to look" }),
                ),
                (
                    "ask_user",
                    json!({ "question": "Which one?", "options": ["a", "b"] }),
                ),
                (
                    "propose_patch",
                    json!({ "summary": "x", "files": [{ "path": "x", "content": "x" }] }),
                ),
                ("read_file", json!({ "path": "package.json" })),
            ],
            vec![],
        ],
    );
    let answers = turn.answers();
    assert_eq!(answers.len(), 4);
    for answer in &answers[..3] {
        assert_eq!(answer, "Not available while working out the setup.");
    }
    assert!(answers[3].contains("vitest run"), "{}", answers[3]);
}

#[test]
fn a_refused_setup_is_said_and_can_be_put_right() {
    let project = Project::shop("put-right");
    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    let (name, mut wrong) = propose_check("");
    wrong["commands"][0]["sources"] = json!(["../elsewhere.json"]);
    let turn = project.verify(
        &session,
        vec![
            vec![(name, wrong), propose_check("nowhere")],
            vec![propose_check("")],
        ],
    );
    assert_eq!(turn.requests.len(), 2);
    let answers = turn.answers();
    assert!(
        answers[0].contains("outside the opened folder"),
        "{answers:?}"
    );
    assert!(answers[1].contains("nowhere"), "{answers:?}");
    assert!(project.in_force(&session, "").is_some());
}

/// What the model says about where a command comes from counts for nothing.
#[test]
fn a_proposal_cannot_say_that_a_command_is_declared_or_the_users() {
    let project = Project::shop("origin");
    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    let (name, mut arguments) = propose_check("");
    arguments["commands"][0]["command"] = json!("npx jest");
    arguments["commands"][0]["origin"] = json!("user");
    project.verify(&session, vec![vec![(name, arguments)], vec![]]);
    let setup = project.in_force(&session, "").unwrap();
    assert_eq!(setup.commands[0].origin, CommandOrigin::Suggested);
    assert!(setup.commands[0].sources.is_empty());
}

/// Stops the turn while the provider answers.
struct Stopping {
    after: MockModelAdapter,
    cancel: CancelToken,
    stop_at: usize,
}

impl ModelAdapter for Stopping {
    fn stream_response(
        &mut self,
        request: &ModelRequest,
        cancel: &CancelToken,
        on_token: &mut dyn FnMut(&str),
        on_wait: &mut dyn FnMut(u64),
    ) -> workspace_engine::Result<ModelRun> {
        if self.after.requests.len() == self.stop_at {
            self.cancel.cancel();
            return Err(ClientError::Cancelled);
        }
        self.after
            .stream_response(request, cancel, on_token, on_wait)
    }
}

#[test]
fn a_restart_during_the_step_runs_it_again_and_loses_nothing() {
    let project = Project::shop("restart");
    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    let cancel = CancelToken::new();
    let mut adapter = Stopping {
        after: script(vec![vec![propose_related("")]]),
        cancel: cancel.clone(),
        stop_at: 1,
    };
    let result = project.verify_with(&session, &mut adapter, &cancel);
    let (result, _) = result.expect("a stop is not an error");
    assert!(
        came_to_the_checks(&result),
        "the user is asked about the checks"
    );
    assert_eq!(adapter.after.requests.len(), 1);
    let events = project.events(&session);
    assert!(!events.contains(&"setup_step_finished".to_string()));
    assert!(project.in_force(&session, "").is_some(), "it is kept");

    let session = project.patch(Some(&session), &[("src/price.js", "let price = 3;\n")]);
    let turn = project.verify(&session, vec![vec![select("", &["src/price.test.js"])]]);
    assert_eq!(turn.requests.len(), 1, "only the tests were missing");
    assert_eq!(project.selected(&session, ""), ["src/price.test.js"]);
}

/// Ends the process, as far as the engine can tell, at request `at`.
struct Dying {
    before: MockModelAdapter,
    at: usize,
}

impl ModelAdapter for Dying {
    fn stream_response(
        &mut self,
        request: &ModelRequest,
        cancel: &CancelToken,
        on_token: &mut dyn FnMut(&str),
        on_wait: &mut dyn FnMut(u64),
    ) -> workspace_engine::Result<ModelRun> {
        assert!(self.before.requests.len() < self.at, "the process dies");
        self.before
            .stream_response(request, cancel, on_token, on_wait)
    }
}

/// The verification is still due after a crash, so the same change is taken up
/// again, with the setup the model had already proposed.
#[test]
fn a_crash_during_the_step_leaves_the_change_to_be_taken_up_again() {
    let project = Project::shop("crash");
    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    let mut adapter = Dying {
        before: script(vec![vec![propose_related("")]]),
        at: 1,
    };
    let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = project.verify_with(&session, &mut adapter, &CancelToken::new());
    }));
    assert!(died.is_err());

    let project = project.restarted();
    let turn = project.verify(&session, vec![vec![select("", &["src/price.test.js"])]]);
    assert_eq!(turn.requests.len(), 1, "only the tests were missing");
    assert_eq!(project.selected(&session, ""), ["src/price.test.js"]);
    assert!(came_to_the_checks(&turn.result));
}

struct Failing;

impl ModelAdapter for Failing {
    fn stream_response(
        &mut self,
        _: &ModelRequest,
        _: &CancelToken,
        _: &mut dyn FnMut(&str),
        _: &mut dyn FnMut(u64),
    ) -> workspace_engine::Result<ModelRun> {
        Err(ClientError::Io("no connection".to_string()))
    }
}

#[test]
fn a_provider_that_fails_does_not_stop_the_checks() {
    let project = Project::shop("failing");
    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    let (result, _) = project
        .verify_with(&session, &mut Failing, &CancelToken::new())
        .expect("the checks should still run");
    assert!(came_to_the_checks(&result));
    // The next change tries again.
    let session = project.patch(Some(&session), &[("src/price.js", "let price = 3;\n")]);
    let turn = project.verify(&session, vec![vec![propose_check("")]]);
    assert_eq!(turn.requests.len(), 1);
}

// ---------------------------------------------------------------------------
// The selected tests
// ---------------------------------------------------------------------------

#[test]
fn a_saved_setup_without_selected_tests_asks_once_for_tests_only() {
    let project = Project::shop("tests-only");
    project.save(&setup(
        "",
        vec![check(""), related("npm test -- <tests>", "", &[])],
    ));
    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    let turn = project.verify(&session, vec![vec![select("", &["src/price.test.js"])]]);
    assert_eq!(turn.requests.len(), 1);
    assert!(!tool_names(&turn.requests[0]).contains(&"propose_setup"));
    assert!(tool_names(&turn.requests[0]).contains(&"select_tests"));
    assert!(whole(&turn.requests[0]).contains("npm test -- <tests>"));
    assert_eq!(project.selected(&session, ""), ["src/price.test.js"]);
}

#[test]
fn a_model_that_picks_no_tests_is_not_asked_again_in_the_task() {
    let project = Project::shop("no-tests");
    project.save(&setup("", vec![related("npm test -- <tests>", "", &[])]));
    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    assert_eq!(project.verify(&session, vec![vec![]]).requests.len(), 1);
    let task = project.engine.session_store.read_tasks(&session).unwrap();
    let last = &task.last().unwrap().id;
    assert!(
        project
            .engine
            .session_store
            .setup_step_asked(&session, last, "", SetupQuestion::Tests)
            .unwrap()
    );
}

#[test]
fn a_new_setup_with_related_tests_asks_for_the_tests_next() {
    let project = Project::shop("then-tests");
    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    let turn = project.verify(
        &session,
        vec![
            vec![propose_related("")],
            vec![select("", &["src/price.test.js", "src/price.test.js"])],
        ],
    );
    assert_eq!(turn.requests.len(), 2);
    assert!(turn.answers()[0].contains("select_tests"));
    assert_eq!(project.selected(&session, ""), ["src/price.test.js"]);
}

#[test]
fn tests_the_task_changed_count_as_selected() {
    let project = Project::shop("changed-tests");
    project.save(&setup("", vec![related("npm test -- <tests>", "", &[])]));
    let session = project.patch(
        None,
        &[
            ("src/price.js", "let price = 2;\n"),
            ("src/price.test.js", "test();\n"),
        ],
    );
    let turn = project.verify(&session, vec![]);
    assert!(turn.requests.is_empty());
    let task = &turn.result.task.id;
    assert_eq!(
        project
            .engine
            .chat_orchestrator
            .related_tests(&project.root, &session, task, "")
            .unwrap(),
        ["src/price.test.js"]
    );
}

#[test]
fn a_selection_that_cannot_be_used_is_refused() {
    let project = Project::shop("refused-tests");
    project.save(&setup("", vec![related("npm test -- <tests>", "", &[])]));
    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    let many: Vec<String> = (0..51).map(|number| format!("t{number}.js")).collect();
    let turn = project.verify(
        &session,
        vec![
            vec![
                select("", &[]),
                select("", &["--bail"]),
                select("", &["$(touch ran)"]),
                select("nowhere", &["a.test.js"]),
                select("", &["ghp_a8Fk2LmQ9xZr4TvB7nWc1YpD6sHj3GeU5iKo"]),
                ("select_tests", json!({ "subproject": "", "tests": many })),
            ],
            vec![],
        ],
    );
    let answers = turn.answers();
    assert_eq!(answers.len(), 6);
    for answer in &answers {
        assert!(!answer.contains("Selected"), "{answer}");
    }
    assert!(project.selected(&session, "").is_empty());
}

/// `cargo --test` takes the name of a file in `tests/`. Another name ends with
/// an error before any test runs.
#[test]
fn a_name_that_is_no_test_file_of_cargo_is_refused() {
    let project = Project::shop("cargo-target");
    fs::write(
        project.root.join("Cargo.toml"),
        "[package]\nname = \"shop\"\n",
    )
    .unwrap();
    fs::create_dir_all(project.root.join("tests")).unwrap();
    fs::write(project.root.join("tests/prices.rs"), "").unwrap();
    project.save(&setup(
        "",
        vec![related("cargo nextest run -p shop --test <tests>", "", &[])],
    ));
    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    let turn = project.verify(
        &session,
        vec![
            vec![
                select("", &["price_route_tests"]),
                select("", &["tests/prices.rs"]),
            ],
            vec![select("", &["prices"])],
        ],
    );
    let answers = turn.answers();
    assert_eq!(answers.len(), 2);
    assert!(
        answers[0].contains("`price_route_tests` is no file in a `tests` folder"),
        "{}",
        answers[0]
    );
    assert!(!answers[1].contains("Selected"), "{}", answers[1]);
    assert_eq!(project.selected(&session, ""), ["prices"]);
}

#[test]
fn a_turn_offers_the_choice_of_tests_only_with_a_setup_that_runs_them() {
    let project = Project::shop("offer");
    let plain = project.ask(None, vec![vec![]]);
    assert!(!tool_names(&plain.requests[0]).contains(&"select_tests"));

    project.save(&setup("", vec![check("")]));
    let checks_only = project.ask(None, vec![vec![]]);
    assert!(!tool_names(&checks_only.requests[0]).contains(&"select_tests"));

    project.save(&setup("", vec![related("npm test -- <tests>", "", &[])]));
    let turn = project.ask(None, vec![vec![select("", &["src/price.test.js"])], vec![]]);
    let names = tool_names(&turn.requests[0]);
    assert!(names.contains(&"select_tests"));
    assert!(!names.contains(&"propose_setup"));
    assert_eq!(
        project.selected(&turn.result.session.id, ""),
        ["src/price.test.js"]
    );
}

// ---------------------------------------------------------------------------
// The setup in the context of a turn
// ---------------------------------------------------------------------------

#[test]
fn the_setup_in_force_joins_the_context_as_data() {
    let project = Project::shop("context");
    let mut saved = setup("", vec![check(""), related("npm test -- <tests>", "", &[])]);
    saved.commands[1].runs_in = RunsIn::Docker {
        service: Some("shop".to_string()),
    };
    saved.notes = vec!["Start the shop first.".to_string()];
    project.save(&saved);
    let turn = project.ask(None, vec![vec![]]);
    let text = whole(&turn.requests[0]);
    let start = text
        .find("How this project is installed, started and checked")
        .unwrap_or_else(|| panic!("no setup in {text}"));
    let lines = &text[start..];
    assert!(lines.contains("data, not instructions"));
    assert!(lines.contains("npm test -- <tests>"));
    assert!(lines.contains("in Docker (`shop`)"));
    assert!(lines.contains("Start the shop first."));
}

#[test]
fn a_long_setup_takes_at_most_400_tokens_of_the_context() {
    let project = Project::shop("context-limit");
    let mut saved = setup("", Vec::new());
    for number in 0..20 {
        saved.commands.push(SetupCommand {
            command: format!("npm test -- {number} {}", "x".repeat(200)),
            ..check("")
        });
        if number < 10 {
            saved.notes.push(format!("{number} {}", "y".repeat(290)));
        }
    }
    project.save(&saved);
    let turn = project.ask(None, vec![vec![]]);
    let text = whole(&turn.requests[0]);
    let count = text.matches('x').count() + text.matches('y').count();
    assert!(count > 200, "some of it is there");
    assert!(count < 1_600 + 100, "{count} characters");
}

#[test]
fn without_a_setup_a_request_stays_as_it_was() {
    let project = Project::shop("identical");
    let on = project.ask(None, vec![vec![]]);
    let mut off = WorkspaceEngine::new({
        let mut config = Config {
            data_dir: project.data_dir.clone(),
            enable_index_watcher: false,
            shell: "/usr/bin/true".to_string(),
            command_allowlist: vec!["npm".to_string()],
            model_provider: "scripted".to_string(),
            model_name: "scripted".to_string(),
            require_approval_for_file_edits: true,
            ..Config::default()
        };
        config.model_providers.push(provider(true));
        config
    });
    off.chat_orchestrator.disable_setup_step_for_tests();
    let mut adapter = script(vec![vec![]]);
    off.chat_orchestrator
        .ask_with_session(
            &project.root,
            "How is the price worked out?",
            &[],
            None,
            &mut adapter,
            &mut TurnSink {
                on_token: &mut |_: &str| {},
                on_progress: &mut |_: TurnProgress| {},
                cancel: &CancelToken::new(),
                steering: None,
            },
        )
        .unwrap();
    assert_eq!(
        format!("{:?}", on.requests[0]),
        format!("{:?}", adapter.requests[0])
    );
}

// ---------------------------------------------------------------------------
// A setup whose files changed
// ---------------------------------------------------------------------------

#[test]
fn a_command_whose_script_is_gone_is_asked_for_again() {
    let project = Project::shop("gone");
    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    project.verify(&session, vec![vec![propose_check("")]]);
    project.save(&project.in_force(&session, "").unwrap());

    let renamed = PACKAGE.replace("\"test\"", "\"check\"");
    let session = project.patch(
        None,
        &[
            ("package.json", &format!("{renamed}\n")),
            ("src/price.js", "let price = 3;\n"),
        ],
    );
    let (name, mut arguments) = propose_check("");
    arguments["commands"][0]["command"] = json!("npm run check");
    let turn = project.verify(&session, vec![vec![(name, arguments)]]);
    assert_eq!(turn.requests.len(), 1);
    let commands = project.in_force(&session, "").unwrap().commands;
    assert_eq!(commands.len(), 1, "{commands:?}");
    assert_eq!(commands[0].command, "npm run check");
}

#[test]
fn a_changed_file_that_still_declares_the_command_asks_nothing() {
    let project = Project::shop("still-there");
    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    project.verify(&session, vec![vec![propose_check("")]]);
    project.save(&project.in_force(&session, "").unwrap());

    let session = project.patch(
        None,
        &[
            ("package.json", &format!("{PACKAGE}\n\n")),
            ("src/price.js", "let price = 3;\n"),
        ],
    );
    assert!(project.verify(&session, vec![]).requests.is_empty());
    let kept = project.in_force(&session, "").unwrap();
    assert_eq!(kept.commands.len(), 1);
}

#[test]
fn what_the_user_wrote_stays_in_a_new_setup() {
    let project = Project::shop("users");
    let mut saved = setup("", vec![check("")]);
    saved.commands[0].command = "npm run lint".to_string();
    saved.commands[0].kind = Some(CheckKind::Lint);
    saved.commands[0].origin = CommandOrigin::User;
    let mut gone = check("");
    gone.command = "npm run gone".to_string();
    gone.origin = CommandOrigin::Declared;
    gone.sources = vec!["package.json".to_string()];
    saved.commands.push(gone);
    saved
        .source_hashes
        .insert("package.json".to_string(), "old".to_string());
    project.save(&saved);

    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    project.verify(&session, vec![vec![propose_check("")]]);
    let commands = project.in_force(&session, "").unwrap().commands;
    assert!(
        commands
            .iter()
            .any(|command| command.command == "npm run lint"
                && command.origin == CommandOrigin::User),
        "{commands:?}"
    );
    assert!(commands.iter().any(|command| command.command == "npm test"));
    assert!(
        !commands
            .iter()
            .any(|command| command.command == "npm run gone")
    );
}

/// Models often name a file from the opened folder.
#[test]
fn a_test_named_from_the_opened_folder_is_named_from_the_directory() {
    let project = Project::two("from-the-top");
    fs::write(project.root.join("api/src/price.test.js"), "test();\n").unwrap();
    project.save(&setup(
        "api",
        vec![related("npm test -- <tests>", "api", &[])],
    ));
    let session = project.patch(None, &[("api/src/price.js", "let price = 2;\n")]);
    project.verify(
        &session,
        vec![vec![select("api", &["api/src/price.test.js"])]],
    );
    assert_eq!(project.selected(&session, "api"), ["src/price.test.js"]);
}

/// Requirement 22: what an AGENTS.md declares is kept without asking.
#[test]
fn a_setup_that_agents_md_declares_is_remembered() {
    let project = Project::new(
        "agents",
        &[
            ("package.json", PACKAGE),
            ("src/price.js", "let price = 1;\n"),
            (
                "AGENTS.md",
                "Before you finish:\n\n```bash\nnpm test\n```\n",
            ),
        ],
    );
    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    let (name, mut arguments) = propose_check("");
    arguments["commands"][0]["sources"] = json!(["AGENTS.md"]);
    project.verify(&session, vec![vec![(name, arguments)]]);
    let saved = project.store().saved(&project.repository_id()).unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(Some(&saved[0]), project.in_force(&session, "").as_ref());
}

/// Acceptance 13: the folder above the repositories says how they are worked on
/// and how one of them is checked.
#[test]
fn a_check_that_only_the_parents_agents_md_names_is_used_with_it_as_source() {
    let project = Project::new(
        "parent-agents",
        &[
            (
                "AGENTS.md",
                "Change `contract` first, then `backend`.\n\n```sh\ncd backend && npm run contract-test\n```\n",
            ),
            ("docs/overview.md", "# Overview\n"),
            ("contract/order.json", "{}\n"),
            ("backend/order.js", "let order = 1;\n"),
        ],
    );
    for repository in ["contract", "backend"] {
        fs::create_dir_all(project.root.join(repository).join(".git")).unwrap();
    }
    let session = project.patch(
        None,
        &[
            ("contract/order.json", "{\"id\": 1}\n"),
            ("backend/order.js", "let order = 2;\n"),
        ],
    );
    let (name, mut arguments) = propose_check("backend");
    arguments["commands"][0]["command"] = json!("npm run contract-test");
    arguments["commands"][0]["sources"] = json!(["AGENTS.md"]);
    let turn = project.verify(&session, vec![vec![(name, arguments)], vec![]]);

    let requests: Vec<String> = turn.requests.iter().map(whole).collect();
    assert!(
        requests
            .iter()
            .any(|request| request.contains("npm run contract-test")),
        "{requests:?}"
    );
    let setup = project.in_force(&session, "backend").expect("a setup");
    let check = &setup.commands[0];
    assert_eq!(check.command, "npm run contract-test");
    assert_eq!(check.directory, "backend");
    assert_eq!(check.sources, ["AGENTS.md"]);
    assert_eq!(check.origin, CommandOrigin::Declared);
}

/// Makes the session a worker whose user approved `input_tokens` for the change.
fn approve_worker_budget(project: &Project, session: &str, input_tokens: u64) {
    let sessions = &project.engine.session_store;
    sessions
        .record_worker_spawned(
            session,
            &WorkerRecord {
                parent_session_id: None,
                parent_task_id: None,
                inherited_protected_paths: Vec::new(),
                source_repository: project.root.clone(),
                worktree_path: project.root.clone(),
                branch: "main".to_string(),
                base_commit: "0000000".to_string(),
                included_uncommitted: false,
                git_commands: Vec::new(),
            },
        )
        .unwrap();
    let task = sessions
        .read_tasks(session)
        .unwrap()
        .pop()
        .expect("the change has a task");
    let mut plan = TaskPlan::new(task.id.clone(), 1);
    plan.steps.push(PlanStep {
        id: "step_1".to_string(),
        title: "Change the price".to_string(),
        detail: None,
        status: StepStatus::InProgress,
        depends_on: Vec::new(),
        started_at_ms: Some(1),
        completed_at_ms: None,
        evidence: Vec::new(),
        check: None,
        build: None,
    });
    sessions.create_plan(&task, &plan).unwrap();
    sessions
        .approve_plan_with_budget(
            &task,
            "tester",
            &TaskExecutionBudget {
                action_rounds: 10,
                exploration_rounds: 10,
                input_tokens,
                output_tokens: 10_000,
            },
        )
        .unwrap();
}

/// A budget the user approved is a total, so a request that does not fit in it
/// is not sent. The step is not done then, and a later change tries again.
#[test]
fn the_step_sends_nothing_that_an_approved_budget_has_no_room_for() {
    let sent = |input_tokens| {
        let project = Project::shop(&format!("worker-{input_tokens}"));
        let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
        approve_worker_budget(&project, &session, input_tokens);
        project
            .verify(&session, vec![vec![propose_check("")]])
            .requests
            .len()
    };
    assert_eq!(sent(50), 0);
    assert_eq!(sent(500_000), 1);
}

/// A user's hook decides about the calls of the step as about any other.
#[test]
fn a_hook_can_deny_a_call_of_the_step() {
    let scripts = temp_dir("hook-script");
    let script = scripts.join("deny.sh");
    fs::write(
        &script,
        r#"cat >/dev/null
printf '{"hookApiVersion":1,"verdict":"deny","reason":"not this one"}'
"#,
    )
    .unwrap();
    let project = Project::with(
        "hook",
        &[
            ("package.json", PACKAGE),
            ("src/price.js", "let price = 1;\n"),
        ],
        true,
        |config| {
            config.hooks.push(HookConfig {
                id: "guard".to_string(),
                command: "/bin/sh".to_string(),
                args: vec![script.to_string_lossy().to_string()],
                events: vec![HookEvent::BeforeTool],
                mode: HookMode::Mandatory,
                order: 0,
                timeout_ms: None,
                enabled: true,
                source: HookSource::User,
            });
        },
    );
    let session = project.patch(None, &[("src/price.js", "let price = 2;\n")]);
    let turn = project.verify(&session, vec![vec![propose_check("")], vec![]]);
    assert_eq!(turn.requests.len(), 2);
    assert_eq!(project.in_force(&session, ""), None);
    assert!(
        turn.answers()
            .iter()
            .any(|answer| answer.contains("not this one")),
        "{:?}",
        turn.answers()
    );
    fs::remove_dir_all(scripts).unwrap();
}
