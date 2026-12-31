//! The setup of a project, its sources and where it is kept (spec 122 Task 5,
//! requirements 6, 9, 17, 22 and 24, acceptance 6 and 8).
//!
//! Every fixture is a temporary folder, indexed once with the watcher off.
//! Nothing here starts a process.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use workspace_engine::compaction::sendable_messages;
use workspace_engine::{
    AuditLog, CheckId, CheckKind, CheckOutcome, CheckScope, CommandHistory, CommandOrigin,
    CommandPolicy, CommandRunner, CommandStore, Config, PathPolicy, ProjectIndexer, ProjectSetup,
    RepositoryMap, Result, RunsIn, SecretScanner, SessionStore, SetupCheck, SetupCommand,
    SetupPart, SetupPartSelection, SetupSelection, SetupStore, TaskOfferKind,
    ValidationOrchestrator, VerificationEvent, VerificationOutcome, WorkerRecord, changed_sources,
    collect_facts, edit_setup, recheck_sources, record_setup_run, remember_declared_setup,
    repository_id_for_root, save_offered_setup, save_setup, task_offers, verify_sources,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);
const SECRET: &str = "ghp_a8Fk2LmQ9xZr4TvB7nWc1YpD6sHj3GeU5iKo";

fn temp_dir(name: &str) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock should work")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damaian-setup-{name}-{now}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("temp dir should be created");
    dir
}

/// An opened folder with its own data directory beside it.
struct Workspace {
    root: PathBuf,
    data_dir: PathBuf,
}

impl Workspace {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let workspace = Self {
            root: temp_dir(name),
            data_dir: temp_dir(&format!("{name}-data")),
        };
        for (path, content) in files {
            workspace.write(path, content);
        }
        workspace
    }

    fn write(&self, path: &str, content: &str) {
        let file = self.root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, content).unwrap();
    }

    fn repository(&self, path: &str) {
        fs::create_dir_all(self.root.join(path).join(".git")).unwrap();
    }

    fn config(&self) -> Config {
        Config {
            data_dir: self.data_dir.clone(),
            enable_index_watcher: false,
            ..Config::default()
        }
    }

    fn policy(&self) -> PathPolicy {
        PathPolicy::new(&self.config())
    }

    fn facts(&self, subproject: &str) -> workspace_engine::ProjectFacts {
        let config = self.config();
        let audit = AuditLog::new(&self.data_dir, true, scanner());
        let index = ProjectIndexer::new(config.clone(), scanner(), audit)
            .index_repository(&self.root)
            .expect("the fixture should index");
        let map = RepositoryMap::build(&index, &CommandPolicy::new(config));
        collect_facts(&self.root, &map, subproject, &scanner(), &self.policy())
    }

    fn verify(&self, setup: ProjectSetup) -> Result<ProjectSetup> {
        let facts = self.facts(&setup.subproject);
        verify_sources(&self.root, &facts, setup, &scanner(), &self.policy())
    }

    fn verify_one(&self, command: SetupCommand) -> SetupCommand {
        self.verify(setup("", vec![command]))
            .expect("the setup should be accepted")
            .commands
            .remove(0)
    }

    fn refusal(&self, setup: ProjectSetup) -> String {
        self.verify(setup)
            .expect_err("the setup should be refused")
            .to_string()
    }

    fn store(&self) -> SetupStore {
        SetupStore::new(&self.data_dir, scanner())
    }

    fn sessions(&self) -> SessionStore {
        SessionStore::new(&self.data_dir)
    }

    fn orchestrator(&self, config: Config) -> ValidationOrchestrator {
        let audit = AuditLog::new(&self.data_dir, true, scanner());
        ValidationOrchestrator::new(
            CommandPolicy::new(config.clone()),
            CommandRunner::new(
                config.clone(),
                CommandPolicy::new(config),
                audit.clone(),
                scanner(),
            ),
            CommandStore::new(&self.data_dir),
            audit,
        )
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
        let _ = fs::remove_dir_all(&self.data_dir);
    }
}

fn scanner() -> SecretScanner {
    SecretScanner::new(Vec::new())
}

fn setup(subproject: &str, commands: Vec<SetupCommand>) -> ProjectSetup {
    ProjectSetup {
        subproject: subproject.to_string(),
        commands,
        ..ProjectSetup::default()
    }
}

/// A check as the model proposes one. It claims to be declared, which counts
/// for nothing.
fn check(command: &str, directory: &str, sources: &[&str]) -> SetupCommand {
    SetupCommand {
        part: SetupPart::Check,
        kind: Some(CheckKind::Tests),
        command: command.to_string(),
        directory: directory.to_string(),
        covers: Vec::new(),
        runs_in: RunsIn::Mac,
        sources: sources.iter().map(|source| source.to_string()).collect(),
        origin: CommandOrigin::Declared,
    }
}

fn part(part: SetupPart, command: &str, sources: &[&str]) -> SetupCommand {
    SetupCommand {
        part,
        ..check(command, "", sources)
    }
}

// ---------------------------------------------------------------------------
// Where a command comes from (requirement 9)
// ---------------------------------------------------------------------------

#[test]
fn a_script_a_target_and_a_command_in_the_file_are_declared() {
    let workspace = Workspace::new(
        "declared",
        &[
            ("package.json", r#"{"scripts":{"test":"vitest run"}}"#),
            ("api/composer.json", r#"{"scripts":{"check":"phpstan"}}"#),
            ("Makefile", "test: build\n\t@vendor/bin/phpunit --colors\n"),
            ("justfile", "lint:\n  ruff check .\n"),
            (
                "README.md",
                "First run `make up`.\n\n```sh\n$ ./run-it --all\n```\n",
            ),
            (
                ".github/workflows/ci.yml",
                "jobs:\n  a:\n    steps:\n      - run: tox -e py312\n",
            ),
        ],
    );
    for (command, directory, source) in [
        ("npm test", "", "package.json"),
        ("pnpm run test", "", "package.json"),
        ("yarn test --watch=false", "", "package.json"),
        ("npm --prefix . run test", "", "package.json"),
        ("vitest run", "", "package.json"),
        ("composer check", "api", "api/composer.json"),
        ("composer -d api run-script check", "", "api/composer.json"),
        ("cd api && composer check", "", "api/composer.json"),
        ("make test", "", "Makefile"),
        ("make -C .. test", "api", "Makefile"),
        ("vendor/bin/phpunit --colors", "", "Makefile"),
        ("just lint", "", "justfile"),
        ("make up", "", "README.md"),
        ("./run-it --all", "", "README.md"),
        ("tox -e py312", "", ".github/workflows/ci.yml"),
    ] {
        let verified = workspace.verify_one(check(command, directory, &[source]));
        assert_eq!(verified.origin, CommandOrigin::Declared, "{command}");
        assert_eq!(verified.sources, [source], "{command}");
    }
}

#[test]
fn a_command_that_is_not_in_the_file_is_a_suggestion() {
    let workspace = Workspace::new(
        "suggested",
        &[
            (
                "package.json",
                r#"{"scripts":{"test":"vitest run","pre":"echo 1"}}"#,
            ),
            (
                "Makefile",
                "test:\n\tdocker compose exec app vendor/bin/phpunit\n# make old\n",
            ),
            (
                "README.md",
                "The test suite is good. Nothing to run here.\n",
            ),
            ("web/package.json", r#"{"scripts":{"build":"vite build"}}"#),
        ],
    );
    for (command, directory, source) in [
        ("npm run lint", "", "package.json"),
        ("make deploy", "", "Makefile"),
        // The target exists, but not the second one.
        ("make test deploy", "", "Makefile"),
        // A piece of a longer command is another command.
        ("vendor/bin/phpunit", "", "Makefile"),
        ("vitest", "", "package.json"),
        ("make old", "", "Makefile"),
        // One word of prose is no command.
        ("test", "", "README.md"),
        // The script is defined in another folder.
        ("npm run build", "", "web/package.json"),
        // One known command does not vouch for the other.
        ("npm test && curl example.com", "", "package.json"),
        // It runs another file than the one named.
        ("make -f other.mk test", "", "Makefile"),
        ("make test --eval=x", "", "Makefile"),
        // A value the source does not spell out.
        ("APP_ENV=test make test", "", "Makefile"),
        ("make test MODE=x", "", "Makefile"),
        ("npm test", "", "missing.json"),
        ("npm test", "", "README.md"),
    ] {
        let verified = workspace.verify_one(check(command, directory, &[source]));
        assert_eq!(verified.origin, CommandOrigin::Suggested, "{command}");
        assert!(verified.sources.is_empty(), "{command} names no source");
    }
    let unnamed = workspace.verify_one(check("npm test", "", &[]));
    assert_eq!(unnamed.origin, CommandOrigin::Suggested);
}

#[test]
fn the_engine_decides_the_origin_whatever_the_proposal_says() {
    let workspace = Workspace::new("origin", &[("Makefile", "test:\n\ttrue\n")]);
    for claimed in [
        CommandOrigin::Declared,
        CommandOrigin::Combined,
        CommandOrigin::User,
        CommandOrigin::Suggested,
    ] {
        let mut known = check("make test", "", &["Makefile"]);
        known.origin = claimed;
        let mut invented = check("make nothing", "", &["Makefile"]);
        invented.origin = claimed;
        let verified = workspace.verify(setup("", vec![known, invented])).unwrap();
        assert_eq!(verified.commands[0].origin, CommandOrigin::Declared);
        assert_eq!(verified.commands[1].origin, CommandOrigin::Suggested);
    }
}

#[test]
fn a_command_in_a_container_combines_the_service_and_the_script() {
    let compose = "services:\n  backend:\n    build: ./api\n";
    let workspace = Workspace::new(
        "combined",
        &[
            ("compose.yaml", compose),
            ("composer.json", r#"{"scripts":{"test":"phpunit"}}"#),
            (
                "other/compose.yaml",
                "services:\n  backend:\n    image: x\n",
            ),
        ],
    );
    let sources = ["compose.yaml", "composer.json"];
    for command in [
        "docker compose exec backend vendor/bin/phpunit",
        "docker compose exec -T backend composer test",
        "docker-compose -f compose.yaml run --rm backend phpunit",
        "docker compose exec backend sh -c 'vendor/bin/phpunit'",
    ] {
        let verified = workspace.verify_one(check(command, "", &sources));
        assert_eq!(verified.origin, CommandOrigin::Combined, "{command}");
        assert_eq!(verified.sources, sources, "{command}");
        // The command itself says where it ends up.
        assert_eq!(
            verified.runs_in,
            RunsIn::Docker {
                service: Some("backend".to_string())
            }
        );
    }
    for (command, sources) in [
        // Without both files named, one half has no source.
        (
            "docker compose exec backend vendor/bin/phpunit",
            &["compose.yaml"][..],
        ),
        (
            "docker compose exec backend vendor/bin/phpunit",
            &["composer.json"],
        ),
        ("docker compose exec web vendor/bin/phpunit", &sources),
        ("docker compose exec backend rm -rf /", &sources),
        // The service of another Compose file.
        (
            "docker compose exec backend phpunit",
            &["other/compose.yaml", "composer.json"],
        ),
        (
            "docker compose -f other/compose.yaml exec backend phpunit",
            &sources,
        ),
        ("docker compose exec -e A=b backend phpunit", &sources),
    ] {
        let verified = workspace.verify_one(check(command, "", sources));
        assert_eq!(verified.origin, CommandOrigin::Suggested, "{command}");
    }
}

/// Found on a real PHP project, whose guide still writes `docker-compose`.
#[test]
fn both_names_of_docker_compose_are_the_same_command() {
    let workspace = Workspace::new(
        "compose-names",
        &[
            ("old.md", "```\ndocker-compose run app phpunit\n```\n"),
            ("new.md", "```\ndocker compose run app phpunit\n```\n"),
        ],
    );
    for source in ["old.md", "new.md"] {
        for name in ["docker-compose", "docker compose"] {
            let command = format!("{name} run app phpunit");
            let verified = workspace.verify_one(check(&command, "", &[source]));
            assert_eq!(verified.origin, CommandOrigin::Declared, "{command}");
            let related = format!("{command} <tests>");
            let verified = workspace.verify_one(part(SetupPart::RelatedTests, &related, &[source]));
            assert_eq!(verified.origin, CommandOrigin::Declared, "{related}");
        }
        let other = workspace.verify_one(check("docker compose run app rm", "", &[source]));
        assert_eq!(other.origin, CommandOrigin::Suggested);
    }
}

#[test]
fn an_install_combines_the_manifest_and_its_lock_file() {
    let workspace = Workspace::new(
        "install",
        &[("package.json", "{}"), ("pnpm-lock.yaml", "x: 1\n")],
    );
    let both = ["package.json", "pnpm-lock.yaml"];
    let install = |command: &str, sources: &[&str]| {
        workspace.verify_one(part(SetupPart::Install, command, sources))
    };
    let verified = install("pnpm install --frozen-lockfile", &both);
    assert_eq!(verified.origin, CommandOrigin::Combined);
    assert_eq!(verified.sources, both);
    assert_eq!(verified.kind, None);
    for (command, sources) in [
        ("npm install", &both[..]),
        ("pnpm install left-pad", &both),
        ("pnpm install", &["package.json"]),
    ] {
        let verified = install(command, sources);
        assert_eq!(verified.origin, CommandOrigin::Suggested, "{command}");
    }
}

#[test]
fn a_way_to_run_some_tests_is_declared_by_the_command_before_the_placeholder() {
    let workspace = Workspace::new(
        "related",
        &[
            ("README.md", "```\nvendor/bin/phpunit\n```\n"),
            ("package.json", r#"{"scripts":{"test":"vitest"}}"#),
            ("Makefile", "test:\n\tpytest $(FILTER)\n"),
        ],
    );
    let related = |command: &str, source: &str| {
        workspace
            .verify_one(part(SetupPart::RelatedTests, command, &[source]))
            .origin
    };
    for (command, source) in [
        ("vendor/bin/phpunit <tests>", "README.md"),
        ("vendor/bin/phpunit --filter <tests>", "README.md"),
        ("npm test -- <tests>", "package.json"),
        ("make test FILTER=<tests>", "Makefile"),
    ] {
        assert_eq!(
            related(command, source),
            CommandOrigin::Declared,
            "{command}"
        );
    }
    assert_eq!(
        related("pytest <tests>", "README.md"),
        CommandOrigin::Suggested
    );
}

#[test]
fn only_the_sources_that_support_a_command_stay_with_it() {
    let workspace = Workspace::new(
        "sources",
        &[
            ("Makefile", "test:\n\ttrue\n"),
            ("README.md", "Hello\n"),
            ("AGENTS.md", "- Tests: make test\n"),
        ],
    );
    let verified = workspace
        .verify(setup(
            "",
            vec![check(
                "make test",
                "",
                &["README.md", "./Makefile", "AGENTS.md", "Makefile"],
            )],
        ))
        .unwrap();
    assert_eq!(verified.commands[0].sources, ["Makefile", "AGENTS.md"]);
    let hashed: Vec<&String> = verified.source_hashes.keys().collect();
    assert_eq!(hashed, ["AGENTS.md", "Makefile"]);
}

#[test]
fn a_source_or_a_directory_outside_the_opened_folder_is_refused() {
    let workspace = Workspace::new(
        "outside",
        &[("Makefile", "test:\n\ttrue\n"), (".env", "make test\n")],
    );
    let elsewhere = temp_dir("elsewhere");
    fs::write(elsewhere.join("Makefile"), "test:\n\ttrue\n").unwrap();
    symlink(elsewhere.join("Makefile"), workspace.root.join("linked.mk")).unwrap();
    symlink(&elsewhere, workspace.root.join("linked")).unwrap();
    symlink(workspace.root.join(".env"), workspace.root.join("plain")).unwrap();

    let absolute = elsewhere.join("Makefile").to_string_lossy().to_string();
    for source in ["../Makefile", "a/../../Makefile", &absolute, "linked.mk"] {
        let refused = workspace.refusal(setup("", vec![check("make test", "", &[source])]));
        assert!(refused.contains("outside"), "{source}: {refused}");
    }
    for source in [".env", "plain"] {
        let refused = workspace.refusal(setup("", vec![check("make test", "", &[source])]));
        assert!(refused.contains("restricted"), "{source}: {refused}");
    }
    let absolute = elsewhere.to_string_lossy().to_string();
    for directory in ["..", "a/../..", &absolute, "linked"] {
        let refused = workspace.refusal(setup("", vec![check("make test", directory, &[])]));
        assert!(refused.contains("outside"), "{directory}: {refused}");
    }
    let refused = workspace.refusal(setup("", vec![check("make test", "missing", &[])]));
    assert!(refused.contains("`missing`"), "{refused}");
    let _ = fs::remove_dir_all(elsewhere);
}

// ---------------------------------------------------------------------------
// Bounds
// ---------------------------------------------------------------------------

#[test]
fn a_setup_at_its_limits_is_accepted_and_one_over_them_is_refused() {
    let workspace = Workspace::new("bounds", &[]);
    let at_limit = ProjectSetup {
        commands: vec![check(&"é".repeat(1_000), "", &[]); 20],
        notes: vec!["é".repeat(300); 10],
        ..ProjectSetup::default()
    };
    workspace.verify(at_limit.clone()).expect("at the limits");

    let mut commands = at_limit.clone();
    commands.commands.push(check("one more", "", &[]));
    let refused = workspace.refusal(commands);
    assert!(refused.contains("21 commands"), "{refused}");
    assert!(refused.contains("20"), "{refused}");

    let refused = workspace.refusal(setup("", vec![check(&"a".repeat(1_001), "", &[])]));
    assert!(refused.contains("command 1"), "{refused}");
    assert!(refused.contains("1000 characters"), "{refused}");

    let mut notes = at_limit.clone();
    notes.notes.push("one more".to_string());
    let refused = workspace.refusal(notes);
    assert!(refused.contains("11 notes"), "{refused}");

    let mut long_note = at_limit;
    long_note.notes[3] = "a".repeat(301);
    let refused = workspace.refusal(long_note);
    assert!(refused.contains("note 4"), "{refused}");
    assert!(refused.contains("300 characters"), "{refused}");
}

#[test]
fn a_command_with_a_line_break_or_a_credential_is_refused() {
    let workspace = Workspace::new("shape", &[]);
    for command in ["make\ntest", "make\rtest", "make \u{202e}test", "", "  "] {
        workspace.refusal(setup("", vec![check(command, "", &[])]));
    }
    let refused = workspace.refusal(setup(
        "",
        vec![check(&format!("TOKEN={SECRET} make test"), "", &[])],
    ));
    assert!(refused.contains("credential"), "{refused}");
    assert!(!refused.contains(SECRET), "{refused}");
    // What the facts show in place of a credential cannot run either.
    let refused = workspace.refusal(setup(
        "",
        vec![check("run [REDACTED_GENERIC_TOKEN_0123456789]", "", &[])],
    ));
    assert!(refused.contains("removed"), "{refused}");

    let mut service = check("make test", "", &[]);
    service.runs_in = RunsIn::Docker {
        service: Some("a\nb".to_string()),
    };
    workspace.refusal(setup("", vec![service]));
}

#[test]
fn the_users_own_secret_patterns_count() {
    let workspace = Workspace::new("patterns", &[]);
    let facts = workspace.facts("");
    let scanner = SecretScanner::new(vec!["internal-host".to_string()]);
    let verify = |setup| {
        verify_sources(
            &workspace.root,
            &facts,
            setup,
            &scanner,
            &workspace.policy(),
        )
    };
    verify(setup("", vec![check("ping internal-host", "", &[])])).unwrap_err();
    let mut noted = setup("", Vec::new());
    noted.notes = vec!["Uses internal-host".to_string()];
    assert!(!verify(noted).unwrap().notes[0].contains("internal-host"));
}

#[test]
fn the_placeholder_stands_once_and_outside_quotes_in_related_tests_only() {
    let workspace = Workspace::new("placeholder", &[]);
    for command in [
        "phpunit",
        "phpunit <tests> <tests>",
        "phpunit '<tests>'",
        "sh -c \"phpunit <tests>\"",
    ] {
        let refused =
            workspace.refusal(setup("", vec![part(SetupPart::RelatedTests, command, &[])]));
        assert!(refused.contains("<tests>"), "{command}: {refused}");
    }
    let refused = workspace.refusal(setup("", vec![check("phpunit <tests>", "", &[])]));
    assert!(refused.contains("<tests>"), "{refused}");

    let mut kindless = check("make test", "", &[]);
    kindless.kind = None;
    let refused = workspace.refusal(setup("", vec![kindless]));
    assert!(refused.contains("kind"), "{refused}");
}

#[test]
fn a_check_covers_files_inside_its_directory_only() {
    let workspace = Workspace::new("covers", &[("api/a.php", "")]);
    let with = |covers: &str| {
        let mut command = check("make test", "api", &[]);
        command.covers = vec![covers.to_string()];
        setup("", vec![command])
    };
    workspace.verify(with("src/**/*.php")).unwrap();
    for covers in ["../web/**", "/etc/*", "**/**a**b**c**d**e**f"] {
        let refused = workspace.refusal(with(covers));
        assert!(refused.contains("covers"), "{covers}: {refused}");
    }
}

#[test]
fn facts_of_another_subproject_do_not_verify_a_setup() {
    let workspace = Workspace::new("other", &[]);
    let facts = workspace.facts("");
    verify_sources(
        &workspace.root,
        &facts,
        setup("api", Vec::new()),
        &scanner(),
        &workspace.policy(),
    )
    .unwrap_err();
}

// ---------------------------------------------------------------------------
// The store
// ---------------------------------------------------------------------------

#[test]
fn a_setup_is_saved_replaced_and_removed_for_one_subproject() {
    let workspace = Workspace::new("store", &[]);
    let store = workspace.store();
    assert!(store.saved("repo_1").unwrap().is_empty());

    let mut api = setup("api", vec![check("make test", "api", &["api/Makefile"])]);
    api.commands[0].runs_in = RunsIn::Docker {
        service: Some("backend".to_string()),
    };
    api.source_hashes
        .insert("api/Makefile".to_string(), "sha256:x".to_string());
    let web = setup("web", vec![check("npm test", "web", &[])]);
    store.save("repo_1", &api).unwrap();
    store.save("repo_1", &web).unwrap();
    assert_eq!(store.saved("repo_1").unwrap(), [api.clone(), web.clone()]);
    assert!(store.saved("repo_2").unwrap().is_empty());

    api.commands[0].command = "make all".to_string();
    store.save("repo_1", &api).unwrap();
    assert_eq!(store.saved("repo_1").unwrap(), [api, web.clone()]);

    store.remove("repo_1", "api").unwrap();
    assert_eq!(store.saved("repo_1").unwrap(), [web]);
    let left: Vec<String> = fs::read_dir(workspace.data_dir.join("setups"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".tmp"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn the_store_holds_no_credential() {
    let workspace = Workspace::new("store-secret", &[]);
    let store = workspace.store();
    let mut noted = setup("", vec![check("make test", "", &[])]);
    noted.notes = vec![format!("Use {SECRET}")];
    store.save("repo_1", &noted).unwrap();
    let written = fs::read_to_string(workspace.data_dir.join("setups/repo_1.json")).unwrap();
    assert!(!written.contains(SECRET), "{written}");

    let bad = setup("", vec![check(&format!("run {SECRET}"), "", &[])]);
    store.save("repo_1", &bad).unwrap_err();
}

/// A file this version cannot read is no setup, and is never written over: it
/// may be a newer version's, or one the user edited by hand.
#[test]
fn a_file_that_cannot_be_read_is_no_setup_and_is_left_alone() {
    let workspace = Workspace::new("unreadable", &[]);
    let store = workspace.store();
    let file = workspace.data_dir.join("setups/repo_1.json");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let outside = r#"{"version":1,"setups":[{"subproject":"","commands":[{"part":"check",
        "kind":"tests","command":"make","directory":"../..","covers":[],
        "runsIn":{"where":"mac"},"sources":[],"origin":"user"}],"notes":[],"sourceHashes":{}}],
        "history":[]}"#;
    for content in ["not json", r#"{"version":2,"setups":{}}"#, outside] {
        fs::write(&file, content).unwrap();
        assert!(store.saved("repo_1").unwrap().is_empty(), "{content}");
        let any = CheckId::new("", "make");
        assert_eq!(
            store.history("repo_1", &any).unwrap(),
            CommandHistory::default()
        );
        store
            .save("repo_1", &setup("", vec![check("make", "", &[])]))
            .unwrap_err();
        store.remove("repo_1", "").unwrap_err();
        store.record_run("repo_1", &any, true, None).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), content);
    }
}

#[test]
fn a_repository_id_cannot_name_another_file() {
    let workspace = Workspace::new("id", &[]);
    let store = workspace.store();
    for id in ["../user", "", "a/b", ".."] {
        store.save(id, &setup("", Vec::new())).unwrap_err();
    }
}

#[test]
fn history_belongs_to_one_command_in_one_directory_and_ends_when_it_changes() {
    let workspace = Workspace::new("history", &[]);
    let store = workspace.store();
    let make = setup("", vec![check("make test", "", &[])]);
    let id = CheckId::new("", "make test");

    // Not saved, so not kept here.
    store.record_run("repo_1", &id, true, Some(5)).unwrap();
    assert!(!workspace.data_dir.join("setups/repo_1.json").exists());

    store.save("repo_1", &make).unwrap();
    store.record_run("repo_1", &id, true, Some(1_000)).unwrap();
    // A later failure, or a run of some tests, takes nothing back.
    store.record_run("repo_1", &id, false, None).unwrap();
    let known = CommandHistory {
        passed_once: true,
        last_full_ms: Some(1_000),
    };
    assert_eq!(store.history("repo_1", &id).unwrap(), known);
    for other in [CheckId::new("api", "make test"), CheckId::new("", "make")] {
        store.record_run("repo_1", &other, true, Some(1)).unwrap();
        assert_eq!(
            store.history("repo_1", &other).unwrap(),
            CommandHistory::default()
        );
    }

    store.save("repo_1", &make).unwrap();
    assert_eq!(store.history("repo_1", &id).unwrap(), known);
    let changed = setup("", vec![check("make tests", "", &[])]);
    store.save("repo_1", &changed).unwrap();
    store.save("repo_1", &make).unwrap();
    assert_eq!(
        store.history("repo_1", &id).unwrap(),
        CommandHistory::default()
    );
}

// ---------------------------------------------------------------------------
// The setup in force
// ---------------------------------------------------------------------------

#[test]
fn a_session_uses_its_own_setup_before_the_saved_one() {
    let workspace = Workspace::new("force", &[]);
    let (store, sessions) = (workspace.store(), workspace.sessions());
    let session = sessions.create_session("repo_1", "one").unwrap().id;
    let other = sessions.create_session("repo_1", "two").unwrap().id;
    let in_force = |session: &str, subproject: &str| {
        sessions
            .setup_in_force(session, &store, subproject)
            .unwrap()
    };
    assert_eq!(in_force(&session, "api"), None);

    let saved = setup("api", vec![check("make saved", "", &[])]);
    store.save("repo_1", &saved).unwrap();
    assert_eq!(in_force(&session, "api"), Some(saved.clone()));

    let own = setup("api", vec![check("make own", "", &[])]);
    sessions
        .append_project_setup(&session, &setup("api", Vec::new()))
        .unwrap();
    sessions.append_project_setup(&session, &own).unwrap();
    assert_eq!(in_force(&session, "api"), Some(own.clone()));
    assert_eq!(in_force(&session, "web"), None);
    assert_eq!(in_force(&other, "api"), Some(saved));

    // **Not now** ends the offer, not the setup.
    assert!(!sessions.setup_declined(&session, "api").unwrap());
    sessions.append_setup_declined(&session, "api").unwrap();
    assert!(sessions.setup_declined(&session, "api").unwrap());
    assert!(!sessions.setup_declined(&session, "web").unwrap());
    assert!(!sessions.setup_declined(&other, "api").unwrap());
    // A rewind takes back turns, not what is known about this Mac.
    sessions.rewind_conversation(&session, 1).unwrap();
    assert_eq!(in_force(&session, "api"), Some(own));
    assert!(sessions.setup_declined(&session, "api").unwrap());
}

#[test]
fn history_of_an_unsaved_command_lasts_for_the_session_until_it_is_saved() {
    let workspace = Workspace::new("session-history", &[]);
    let (store, sessions) = (workspace.store(), workspace.sessions());
    let session = sessions.create_session("repo_1", "one").unwrap().id;
    let other = sessions.create_session("repo_1", "two").unwrap().id;
    let id = CheckId::new("", "make test");
    let history = |session: &str| sessions.setup_history(session, &store, &id).unwrap();

    record_setup_run(&store, &sessions, &session, &id, true, Some(900)).unwrap();
    record_setup_run(&store, &sessions, &session, &id, false, None).unwrap();
    let known = CommandHistory {
        passed_once: true,
        last_full_ms: Some(900),
    };
    assert_eq!(history(&session), known);
    assert_eq!(history(&other), CommandHistory::default());

    save_setup(
        &store,
        &sessions,
        &session,
        &setup("", vec![check("make test", "", &[])]),
    )
    .unwrap();
    assert_eq!(history(&other), known);
    record_setup_run(&store, &sessions, &other, &id, true, Some(700)).unwrap();
    assert_eq!(
        store.history("repo_1", &id).unwrap().last_full_ms,
        Some(700)
    );
}

// ---------------------------------------------------------------------------
// Remembered without asking (requirement 22)
// ---------------------------------------------------------------------------

#[test]
fn a_setup_declared_in_agents_md_is_remembered_with_one_line() {
    let workspace = Workspace::new(
        "remember",
        &[
            ("AGENTS.md", "Backend tests: `make -C api test`\n"),
            ("api/AGENTS.md", "```\nmake lint\n```\n"),
            ("web/AGENTS.md", "```\nmake web\n```\n"),
            ("api/Makefile", "types:\n\ttrue\n"),
        ],
    );
    workspace.repository("api");
    workspace.repository("web");
    let (store, sessions) = (workspace.store(), workspace.sessions());
    let session = sessions.create_session("repo_1", "one").unwrap().id;
    let task = sessions
        .create_task(&session, "Fix it", "mock", "m")
        .unwrap();
    sessions
        .append_message(&session, Some(&task.id), "user", "Fix it")
        .unwrap();
    let remember = |commands: Vec<SetupCommand>| {
        let verified = workspace.verify(setup("api", commands)).unwrap();
        remember_declared_setup(&store, &sessions, &session, &task.id, &verified).unwrap()
    };
    let parent = check("make -C api test", "", &["AGENTS.md"]);
    let own = check("make lint", "api", &["api/AGENTS.md"]);

    for not_all in [
        vec![],
        vec![
            parent.clone(),
            check("make types", "api", &["api/Makefile"]),
        ],
        vec![parent.clone(), check("make guess", "api", &["AGENTS.md"])],
        // A sibling speaks for itself only.
        vec![check("make web", "web", &["web/AGENTS.md"])],
    ] {
        assert!(!remember(not_all));
    }
    assert!(store.saved("repo_1").unwrap().is_empty());

    assert!(remember(vec![parent.clone(), own.clone()]));
    assert!(remember(vec![parent.clone(), own]));
    assert_eq!(store.saved("repo_1").unwrap().len(), 1);
    let messages = sessions.read_messages(&session).unwrap();
    let lines: Vec<(&str, Option<&str>)> = messages
        .iter()
        .map(|message| (message.content.as_str(), message.kind.as_deref()))
        .collect();
    assert_eq!(
        lines,
        [
            ("Fix it", None),
            (
                "Damaian will use the checks from AGENTS.md for `api`.",
                Some("project_setup")
            ),
        ]
    );
    // The line is for the user. The model never gets it as its own words.
    let all: Vec<_> = messages.iter().collect();
    assert_eq!(sendable_messages(&all).len(), 1);
    // A turn notice is drawn in place of the user's own message.
    assert!(sessions.read_turn_notices(&session).unwrap().is_empty());

    // What the user wrote is not replaced.
    let mut edited = store.saved("repo_1").unwrap().remove(0);
    edited.commands[0].origin = CommandOrigin::User;
    store.save("repo_1", &edited).unwrap();
    assert!(!remember(vec![parent]));
    assert_eq!(store.saved("repo_1").unwrap(), [edited]);
}

#[test]
fn a_single_repository_is_not_called_a_subproject() {
    let workspace = Workspace::new("single", &[("AGENTS.md", "Run `make test`.\n")]);
    let (store, sessions) = (workspace.store(), workspace.sessions());
    let session = sessions.create_session("repo_1", "one").unwrap().id;
    let task = sessions.create_task(&session, "x", "mock", "m").unwrap();
    let verified = workspace
        .verify(setup("", vec![check("make test", "", &["AGENTS.md"])]))
        .unwrap();
    assert!(remember_declared_setup(&store, &sessions, &session, &task.id, &verified).unwrap());
    assert_eq!(
        sessions.read_messages(&session).unwrap()[0].content,
        "Damaian will use the checks from AGENTS.md."
    );
}

// ---------------------------------------------------------------------------
// A source that changed (requirement 24)
// ---------------------------------------------------------------------------

#[test]
fn a_changed_source_drops_only_what_it_no_longer_supports() {
    let workspace = Workspace::new(
        "change",
        &[
            ("Makefile", "test:\n\ttrue\nlint:\n\ttrue\n"),
            ("package.json", r#"{"scripts":{"types":"tsc"}}"#),
        ],
    );
    let mut verified = workspace
        .verify(setup(
            "",
            vec![
                check("make test", "", &["Makefile"]),
                check("make lint", "", &["Makefile"]),
                check("npm run types", "", &["package.json"]),
                check("make mine", "", &["Makefile"]),
                check("a guess", "", &["Makefile"]),
            ],
        ))
        .unwrap();
    verified.commands[3].origin = CommandOrigin::User;
    verified.commands[3].sources = vec!["Makefile".to_string()];
    let policy = workspace.policy();
    let recheck = |setup: &ProjectSetup| {
        recheck_sources(
            &workspace.root,
            &workspace.facts(""),
            setup,
            &scanner(),
            &policy,
        )
        .unwrap()
    };
    assert!(changed_sources(&workspace.root, &verified, &policy).is_empty());
    let same = recheck(&verified);
    assert_eq!(same.setup, verified);
    assert!(same.dropped.is_empty() && same.notices.is_empty());

    workspace.write("Makefile", "test:\n\tfalse\nstyle:\n\ttrue\n");
    assert_eq!(
        changed_sources(&workspace.root, &verified, &policy),
        ["Makefile"]
    );
    let change = recheck(&verified);
    let kept: Vec<&str> = change
        .setup
        .commands
        .iter()
        .map(|command| command.command.as_str())
        .collect();
    assert_eq!(kept, ["make test", "npm run types", "make mine", "a guess"]);
    assert_eq!(change.dropped.len(), 1);
    assert_eq!(change.dropped[0].command, "make lint");
    assert_eq!(
        change.notices,
        ["`Makefile` has changed. Damaian still uses the command you wrote: `make mine`."]
    );
    // The change is noticed once.
    assert!(changed_sources(&workspace.root, &change.setup, &policy).is_empty());

    fs::remove_file(workspace.root.join("package.json")).unwrap();
    assert_eq!(
        changed_sources(&workspace.root, &change.setup, &policy),
        ["package.json"]
    );
    assert_eq!(recheck(&change.setup).dropped[0].command, "npm run types");
}

// ---------------------------------------------------------------------------
// Trust (acceptance 8)
// ---------------------------------------------------------------------------

#[test]
fn a_repository_or_a_profile_cannot_supply_a_setup() {
    let workspace = Workspace::new("trust", &[]);
    let id = repository_id_for_root(&workspace.root);
    let planted = serde_json::json!({
        "version": 1,
        "setups": [setup("", vec![check("make planted", "", &[])])],
        "history": [],
    })
    .to_string();
    for path in [
        format!("setups/{id}.json"),
        format!(".damaian/setups/{id}.json"),
        ".damaian/setups.json".to_string(),
    ] {
        workspace.write(&path, &planted);
    }
    workspace.write(
        ".damaian/config.conf",
        &format!("setups={planted}\nproject_setup=make planted\n"),
    );
    let user = workspace.data_dir.join("config/user.conf");
    fs::create_dir_all(user.parent().unwrap()).unwrap();
    fs::write(
        &user,
        "profile.careful.setups=make planted\npermission_profile=careful\n",
    )
    .unwrap();
    let base = workspace.config();
    let load = |repository: Option<&Path>, user: Option<&Path>| {
        Config::load_scoped(base.clone(), user, repository, None, Some(&workspace.root))
    };
    let repository = Config::repository_config_path(&workspace.root);
    // Neither has such a key.
    let (_, report) = load(Some(&repository), None).unwrap();
    let rejected: Vec<&str> = report
        .rejected_keys
        .iter()
        .map(|rejected| rejected.key.as_str())
        .collect();
    assert_eq!(rejected, ["setups", "project_setup"]);
    assert!(report.applied.is_empty());
    let refused = load(None, Some(&user)).unwrap_err().to_string();
    assert!(refused.contains("profile.careful.setups"), "{refused}");

    let (store, sessions) = (workspace.store(), workspace.sessions());
    let session = sessions.create_session(&id, "one").unwrap().id;
    assert!(store.saved(&id).unwrap().is_empty());
    assert_eq!(sessions.setup_in_force(&session, &store, "").unwrap(), None);
}

#[test]
fn a_saved_command_that_the_policy_blocks_is_still_blocked() {
    let workspace = Workspace::new("blocked", &[("Makefile", "test:\n\ttrue\n")]);
    let store = workspace.store();
    let mut dangerous = check("rm -rf /", "", &[]);
    dangerous.origin = CommandOrigin::User;
    store
        .save(
            "repo_1",
            &setup("", vec![dangerous, check("make test", "", &[])]),
        )
        .unwrap();
    let saved = store.saved("repo_1").unwrap().remove(0);
    let orchestrator = workspace.orchestrator(workspace.config());
    let propose = |command: &SetupCommand| {
        orchestrator
            .propose_setup_command(&workspace.root, &workspace.root, &command.command, command)
            .unwrap()
    };
    let blocked = propose(&saved.commands[0]);
    assert!(blocked.blocked);
    let plain = orchestrator
        .propose_command(&workspace.root, "make test", "x")
        .unwrap();
    let asked = propose(&saved.commands[1]);
    assert_eq!(
        (
            asked.blocked,
            asked.requires_approval,
            asked.risk,
            asked.causes
        ),
        (
            plain.blocked,
            plain.requires_approval,
            plain.risk,
            plain.causes
        )
    );
}

#[test]
fn the_card_of_a_target_says_that_it_runs_in_docker_and_where_it_is_from() {
    let workspace = Workspace::new("card", &[("Makefile", "test:\n\ttrue\n")]);
    let orchestrator = workspace.orchestrator(workspace.config());
    let mut target = workspace.verify_one(check("make test", "", &["Makefile"]));
    let propose = |command: &SetupCommand| {
        orchestrator
            .propose_setup_command(&workspace.root, &workspace.root, &command.command, command)
            .unwrap()
    };
    let on_the_mac = propose(&target);
    assert!(
        !on_the_mac
            .reasons
            .iter()
            .any(|reason| reason.contains("Docker"))
    );

    target.runs_in = RunsIn::Docker { service: None };
    let proposal = propose(&target);
    assert_eq!(proposal.reasons.last().unwrap(), "Runs in Docker");
    // The policy's own reason still comes first.
    assert_eq!(proposal.reasons[0], on_the_mac.reasons[0]);
    assert!(proposal.reason.contains("Makefile"), "{}", proposal.reason);
    // Stored, so a card that comes back after a restart says it too.
    let stored = orchestrator.load_proposal(&proposal.id).unwrap();
    assert_eq!(stored.reasons, proposal.reasons);
    assert_eq!(
        proposal.setup_source.as_deref(),
        Some("From Makefile"),
        "the card names the setup source"
    );
    assert_eq!(stored.setup_source, proposal.setup_source);
    assert_eq!(
        stored.setup_runs_in.as_deref(),
        Some("Runs in Docker"),
        "the card says the command runs in Docker"
    );

    target.runs_in = RunsIn::Docker {
        service: Some("backend".to_string()),
    };
    assert_eq!(
        propose(&target).reasons.last().unwrap(),
        "Runs in Docker, in the service `backend`"
    );
    target.origin = CommandOrigin::Suggested;
    target.sources.clear();
    assert_eq!(
        propose(&target).reason,
        "Suggested by the model, not found in the project"
    );
}

/// Spec 122 Task 10: a command the user edited is theirs, and a later
/// proposal that lists it again does not move it to the end.
#[test]
fn a_user_command_keeps_its_place_when_a_new_setup_is_saved() {
    let workspace = Workspace::new("user-place", &[]);
    let store = workspace.store();
    let install = part(SetupPart::Install, "npm ci", &[]);
    let mut mine = check("make mine", "", &["Makefile"]);
    mine.origin = CommandOrigin::User;
    let mut lint = check("npm run lint", "", &[]);
    lint.kind = Some(CheckKind::Lint);
    store
        .save(
            "repo_1",
            &setup("", vec![install.clone(), mine.clone(), lint.clone()]),
        )
        .unwrap();

    // A new proposal names the command the user wrote, but at the end.
    let mut proposed = setup(
        "",
        vec![
            check("npm test", "", &["package.json"]),
            lint,
            mine,
            install,
        ],
    );
    proposed.commands[2].origin = CommandOrigin::User;
    store.save("repo_1", &proposed).unwrap();

    let saved = store.saved("repo_1").unwrap().remove(0);
    let listed: Vec<(&str, CommandOrigin)> = saved
        .commands
        .iter()
        .map(|command| (command.command.as_str(), command.origin))
        .collect();
    assert_eq!(
        listed,
        [
            ("npm test", CommandOrigin::Declared),
            ("make mine", CommandOrigin::User),
            ("npm run lint", CommandOrigin::Declared),
            ("npm ci", CommandOrigin::Declared),
        ]
    );
}

/// The same place is kept for a setup in force in a session, before it is
/// saved anywhere.
#[test]
fn a_user_command_keeps_its_place_in_a_session_setup() {
    let workspace = Workspace::new("session-place", &[]);
    let (store, sessions) = (workspace.store(), workspace.sessions());
    let session = sessions.create_session("repo_1", "one").unwrap().id;
    let install = part(SetupPart::Install, "npm ci", &[]);
    let mut mine = check("make mine", "", &["Makefile"]);
    mine.origin = CommandOrigin::User;
    let mut lint = check("npm run lint", "", &[]);
    lint.kind = Some(CheckKind::Lint);
    sessions
        .append_project_setup(
            &session,
            &setup("", vec![install.clone(), mine.clone(), lint.clone()]),
        )
        .unwrap();

    let mut proposed = setup(
        "",
        vec![
            check("npm test", "", &["package.json"]),
            lint,
            mine,
            install,
        ],
    );
    proposed.commands[2].origin = CommandOrigin::User;
    sessions.append_project_setup(&session, &proposed).unwrap();

    let in_force = sessions
        .setup_in_force(&session, &store, "")
        .unwrap()
        .unwrap();
    let listed: Vec<(&str, CommandOrigin)> = in_force
        .commands
        .iter()
        .map(|command| (command.command.as_str(), command.origin))
        .collect();
    assert_eq!(
        listed,
        [
            ("npm test", CommandOrigin::Declared),
            ("make mine", CommandOrigin::User),
            ("npm run lint", CommandOrigin::Declared),
            ("npm ci", CommandOrigin::Declared),
        ]
    );
}

/// Spec 122 Task 10: what the user does in Settings counts in a conversation
/// that is already open and has a setup of its own, until it gets a new one.
#[test]
fn an_edit_or_a_removal_in_settings_reaches_an_open_conversation() {
    let workspace = Workspace::new("settings-session", &[]);
    let (store, sessions) = (workspace.store(), workspace.sessions());
    let session = sessions.create_session("repo_1", "one").unwrap().id;
    let shown = setup("api", vec![check("npm test", "", &["package.json"])]);
    let other = setup("web", vec![check("make web", "", &["Makefile"])]);
    store.save("repo_1", &shown).unwrap();
    sessions.append_project_setup(&session, &shown).unwrap();
    sessions.append_project_setup(&session, &other).unwrap();
    let in_force = |name: &str| sessions.setup_in_force(&session, &store, name).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(3));

    let mut edited = setup("api", vec![check("npm run unit", "", &[])]);
    edited.commands[0].origin = CommandOrigin::User;
    assert!(
        store
            .replace_shown("repo_1", "api", Some(&shown), Some(&edited))
            .unwrap()
    );
    assert_eq!(in_force("api"), Some(edited.clone()));
    assert_eq!(in_force("web"), Some(other), "another part keeps its own");

    assert!(
        store
            .replace_shown("repo_1", "api", Some(&edited), None)
            .unwrap()
    );
    assert_eq!(in_force("api"), None, "it is worked out again");

    std::thread::sleep(std::time::Duration::from_millis(3));
    sessions.append_project_setup(&session, &shown).unwrap();
    assert_eq!(in_force("api"), Some(shown), "a newer one counts again");
}

#[test]
fn a_setup_that_changed_since_it_was_shown_is_not_replaced_or_removed() {
    let workspace = Workspace::new("settings-stale", &[]);
    let store = workspace.store();
    let shown = setup("", vec![check("npm test", "", &["package.json"])]);
    let newer = setup("", vec![check("pnpm test", "", &["package.json"])]);
    store.save("repo_1", &newer).unwrap();
    for wanted in [Some(&shown), None] {
        assert!(
            !store
                .replace_shown("repo_1", "", Some(&shown), wanted)
                .unwrap()
        );
        assert!(!store.replace_shown("repo_1", "", None, wanted).unwrap());
    }
    assert_eq!(store.saved("repo_1").unwrap(), [newer]);
}

/// Spec 122 Task 9: Save uses the setup in force for the conversation and
/// never replaces a command the user edited in Settings.
#[test]
fn save_keeps_a_command_the_user_edited_in_settings() {
    let workspace = Workspace::new(
        "save-settings",
        &[("Makefile", "test:\n\ttrue\ncheck:\n\ttrue\n")],
    );
    let (store, sessions) = (workspace.store(), workspace.sessions());
    let repository_id = repository_id_for_root(&workspace.root);
    let session = sessions
        .create_session(&repository_id, "open before the edit")
        .unwrap()
        .id;
    let first = workspace.verify_one(check("make test", "", &["Makefile"]));
    // The conversation works out a setup and keeps it in force.
    sessions
        .append_project_setup(&session, &setup("", vec![first.clone()]))
        .unwrap();

    // The user saves it, then edits the command in Settings.
    store
        .save(&repository_id, &setup("", vec![first.clone()]))
        .unwrap();
    let shown = store.saved(&repository_id).unwrap().remove(0);
    let mut edited = shown.clone();
    edited.commands[0].command = "make check".to_string();
    let edited = edit_setup(
        &workspace.root,
        &shown,
        edited,
        &scanner(),
        &workspace.policy(),
    )
    .unwrap();
    assert!(
        store
            .replace_shown(&repository_id, "", Some(&shown), Some(&edited))
            .unwrap()
    );

    // Save in the conversation opened before the edit keeps the user's command.
    save_offered_setup(&store, &sessions, &session, "").unwrap();
    let saved = store.saved(&repository_id).unwrap().remove(0);
    assert_eq!(saved.commands[0].command, "make check");
    assert_eq!(saved.commands[0].origin, CommandOrigin::User);
    assert_eq!(saved.commands[0].sources, ["Makefile"]);
}

/// Spec 122 Task 9: Save is offered after a setup check passed and not again
/// after Not now; Save then offers the AGENTS.md draft; no test offers one.
#[test]
fn offers_follow_the_setup_a_task_used() {
    let workspace = Workspace::new("offers", &[("Makefile", "test:\n\ttrue\n")]);
    let (store, sessions) = (workspace.store(), workspace.sessions());
    let repository_id = repository_id_for_root(&workspace.root);
    let session = sessions.create_session(&repository_id, "one").unwrap().id;
    let command = workspace.verify_one(check("make test", "", &["Makefile"]));
    let project_setup = setup("", vec![command.clone()]);
    sessions
        .append_project_setup(&session, &project_setup)
        .unwrap();
    let check_id = CheckId::new("", "make test");
    let selection = SetupSelection {
        parts: vec![SetupPartSelection {
            subproject: String::new(),
            files: vec!["src/a.php".to_string()],
            checks: vec![SetupCheck {
                check: check_id.clone(),
                kind: CheckKind::Tests,
                scope: CheckScope::Full,
                covers: Vec::new(),
                asks_every_time: false,
                command,
            }],
            without_tests: true,
            ..SetupPartSelection::default()
        }],
        limit_ms: 120_000,
        ..SetupSelection::default()
    };
    for event in [
        VerificationEvent::Started {
            task_id: "task".to_string(),
            attempt: 0,
            checks: vec![check_id.clone()],
        },
        VerificationEvent::Setup {
            task_id: "task".to_string(),
            selection,
        },
        VerificationEvent::Check {
            task_id: "task".to_string(),
            check: check_id,
            outcome: CheckOutcome::Ran {
                exit_code: Some(0),
                marker_id: "marker".to_string(),
                termination: None,
            },
            file_hashes: Default::default(),
            generation: 0,
        },
        VerificationEvent::Finished {
            task_id: "task".to_string(),
            outcome: VerificationOutcome::Passed,
        },
    ] {
        sessions
            .append_verification_event(&session, &event)
            .unwrap();
    }

    let offers = task_offers(
        &workspace.root,
        &store,
        &sessions,
        &session,
        &workspace.policy(),
    )
    .unwrap();
    let kinds: Vec<TaskOfferKind> = offers.iter().map(|offer| offer.kind).collect();
    assert_eq!(kinds, [TaskOfferKind::SaveSetup, TaskOfferKind::WriteTest]);
    let save = offers
        .iter()
        .find(|offer| offer.kind == TaskOfferKind::SaveSetup)
        .expect("a Save offer");
    let shown = save.setup.as_ref().expect("what Save would remember");
    assert_eq!(shown.commands, project_setup.commands);
    assert_eq!(shown.notes, project_setup.notes);
    assert!(
        offers
            .iter()
            .filter(|offer| offer.kind != TaskOfferKind::SaveSetup)
            .all(|offer| offer.setup.is_none()),
        "only the Save offer carries a setup: {offers:?}"
    );

    // Not now keeps it away for the session, and never asks again.
    sessions.append_setup_declined(&session, "").unwrap();
    let offers = task_offers(
        &workspace.root,
        &store,
        &sessions,
        &session,
        &workspace.policy(),
    )
    .unwrap();
    assert_eq!(
        offers.iter().map(|offer| offer.kind).collect::<Vec<_>>(),
        [TaskOfferKind::WriteTest]
    );

    // Save offers to draft an AGENTS.md, because this part has none.
    sessions
        .append_project_setup(&session, &project_setup)
        .unwrap();
    let saved = save_offered_setup(&store, &sessions, &session, "").unwrap();
    assert_eq!(saved.commands.len(), 1);
    let offers = task_offers(
        &workspace.root,
        &store,
        &sessions,
        &session,
        &workspace.policy(),
    )
    .unwrap();
    let kinds: Vec<TaskOfferKind> = offers.iter().map(|offer| offer.kind).collect();
    assert_eq!(
        kinds,
        [TaskOfferKind::DraftInstructions, TaskOfferKind::WriteTest]
    );

    // A worker's setup may come from files the project never takes over.
    sessions
        .record_worker_spawned(
            &session,
            &WorkerRecord {
                parent_session_id: None,
                parent_task_id: None,
                inherited_protected_paths: Vec::new(),
                source_repository: workspace.root.clone(),
                worktree_path: workspace.root.clone(),
                branch: "work".to_string(),
                base_commit: String::new(),
                included_uncommitted: false,
                git_commands: Vec::new(),
            },
        )
        .unwrap();
    let policy = workspace.policy();
    let offers = task_offers(&workspace.root, &store, &sessions, &session, &policy).unwrap();
    assert_eq!(offers, []);
    assert!(save_offered_setup(&store, &sessions, &session, "").is_err());

    // A parent's AGENTS.md that names the subproject means no draft offer.
    let named = Workspace::new(
        "offers-named",
        &[
            ("AGENTS.md", "Work in `api` first, then web.\n"),
            ("api/Makefile", "test:\n\ttrue\n"),
        ],
    );
    let (store, sessions) = (named.store(), named.sessions());
    let repository_id = repository_id_for_root(&named.root);
    let session = sessions.create_session(&repository_id, "named").unwrap().id;
    let command = named.verify_one(check("make test", "api", &["api/Makefile"]));
    let setup = setup("api", vec![command]);
    sessions.append_project_setup(&session, &setup).unwrap();
    sessions.append_setup_saved(&session, "api").unwrap();
    let offers = task_offers(&named.root, &store, &sessions, &session, &named.policy()).unwrap();
    assert!(
        !offers
            .iter()
            .any(|offer| offer.kind == TaskOfferKind::DraftInstructions),
        "{offers:?}"
    );
}
