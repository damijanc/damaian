//! Spec 122 Task 10: `damaian project-setup <repo>` prints the saved setups,
//! where each command comes from, and whether it has worked here.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use workspace_engine::{
    CheckId, CheckKind, CommandOrigin, ProjectSetup, RunsIn, SecretScanner, SetupCommand,
    SetupPart, SetupStore, repository_id_for_root,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

struct Fixture {
    root: PathBuf,
    repo: PathBuf,
    data: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Fixture {
    fn new(name: &str) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should work")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "damaian-cli-project-setup-{name}-{now}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let repo = root.join("repo");
        let data = root.join("data");
        fs::create_dir_all(repo.join("api")).expect("repo folder");
        fs::create_dir_all(&data).expect("data folder");
        Self { root, repo, data }
    }

    fn store(&self) -> SetupStore {
        SetupStore::new(&self.data, SecretScanner::new(Vec::new()))
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_damaian"))
            .args(args)
            .current_dir(&self.root)
            .env("DAMAIAN_DATA_DIR", &self.data)
            .env_remove("DAMAIAN_ADMIN_CONFIG")
            .output()
            .expect("cli should run")
    }

    fn repo_arg(&self) -> &str {
        self.repo.to_str().expect("utf-8 path")
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn succeeded(output: &Output) -> String {
    assert!(
        output.status.success(),
        "command should succeed: {}",
        text(&output.stderr)
    );
    text(&output.stdout)
}

fn command(
    part: SetupPart,
    kind: Option<CheckKind>,
    text: &str,
    directory: &str,
    runs_in: RunsIn,
    sources: &[&str],
    origin: CommandOrigin,
) -> SetupCommand {
    SetupCommand {
        part,
        kind,
        command: text.to_string(),
        directory: directory.to_string(),
        covers: Vec::new(),
        runs_in,
        sources: sources.iter().map(|source| source.to_string()).collect(),
        origin,
    }
}

fn write_setup(fixture: &Fixture, setup: &ProjectSetup) {
    fixture
        .store()
        .save(&repository_id_for_root(&fixture.repo), setup)
        .expect("setup should be saved");
}

fn sample_setup() -> ProjectSetup {
    ProjectSetup {
        subproject: "api".to_string(),
        commands: vec![
            command(
                SetupPart::Check,
                Some(CheckKind::Tests),
                "make test",
                "api",
                RunsIn::Docker {
                    service: Some("backend".to_string()),
                },
                &["api/Makefile"],
                CommandOrigin::Declared,
            ),
            command(
                SetupPart::Check,
                Some(CheckKind::Lint),
                "make lint",
                "api",
                RunsIn::Mac,
                &["api/Makefile"],
                CommandOrigin::User,
            ),
        ],
        notes: vec!["Runs the API suite.".to_string()],
        ..ProjectSetup::default()
    }
}

#[test]
fn project_setup_prints_setups_sources_and_whether_each_command_worked() {
    let fixture = Fixture::new("listing");
    let repo_id = repository_id_for_root(&fixture.repo);
    let setup = sample_setup();
    write_setup(&fixture, &setup);
    fixture
        .store()
        .record_run(
            &repo_id,
            &CheckId::new("api", "make test"),
            true,
            Some(42_000),
        )
        .expect("history");

    let listing = succeeded(&fixture.run(&["project-setup", fixture.repo_arg()]));
    assert!(listing.contains("api"), "{listing}");
    assert!(listing.contains("make test"), "{listing}");
    assert!(listing.contains("api/Makefile"), "{listing}");
    assert!(listing.contains("Worked here"), "{listing}");
    assert!(listing.contains("make lint"), "{listing}");
    assert!(listing.contains("Not run yet"), "{listing}");
    assert!(listing.contains("Runs in Docker"), "{listing}");
    assert!(listing.contains("You wrote it"), "{listing}");
    let test_line = listing
        .lines()
        .find(|line| line.contains("make test"))
        .expect("test command line");
    assert!(test_line.contains("Worked here"), "{test_line}");
    let lint_line = listing
        .lines()
        .find(|line| line.contains("make lint"))
        .expect("lint command line");
    assert!(lint_line.contains("Not run yet"), "{lint_line}");
}

#[test]
fn project_setup_says_when_there_is_no_setup() {
    let fixture = Fixture::new("empty");
    let listing = succeeded(&fixture.run(&["project-setup", fixture.repo_arg()]));
    assert_eq!(listing, "no project setup saved\n");
}

#[test]
fn the_help_text_names_project_setup() {
    let fixture = Fixture::new("help");
    let listing = succeeded(&fixture.run(&["--help"]));
    assert!(
        listing.contains("damaian project-setup <repo>"),
        "{listing}"
    );
}
