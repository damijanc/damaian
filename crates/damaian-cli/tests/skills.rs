//! Spec 118 Task 5: the skill commands, end to end through the real binary.
//!
//! Every command runs with its own `DAMAIAN_DATA_DIR`, and every model call is
//! answered by `DAMAIAN_MOCK_MODEL_RESPONSE`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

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

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().expect("parent")).expect("folder");
    fs::write(path, content).expect("file");
}

fn skill_md(name: &str, extra: &str, body: &str) -> String {
    format!("---\nname: {name}\ndescription: Reviews a change.\nversion: 1.2.0\n{extra}---\n{body}")
}

impl Fixture {
    fn new(name: &str) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should work")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "damaian-cli-skills-{name}-{now}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let repo = root.join("repo");
        let data = root.join("data");
        write(
            &repo.join("src/lib.rs"),
            "pub fn answer() -> usize { 42 }\n",
        );
        fs::create_dir_all(&data).expect("data folder");
        Self { root, repo, data }
    }

    fn repo_arg(&self) -> &str {
        self.repo.to_str().expect("utf-8 path")
    }

    fn repository_skill(&self, name: &str, extra: &str, body: &str) -> PathBuf {
        let package = self.repo.join(".damaian/skills").join(name);
        write(&package.join("SKILL.md"), &skill_md(name, extra, body));
        package
    }

    /// A folder outside both locations, as a user would add one from.
    fn folder(&self, parent: &str, name: &str, body: &str) -> PathBuf {
        let folder = self.root.join(parent).join(name);
        write(&folder.join("SKILL.md"), &skill_md(name, "", body));
        folder
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_damaian"));
        command
            .args(args)
            .current_dir(&self.root)
            .env("DAMAIAN_DATA_DIR", &self.data)
            .env_remove("DAMAIAN_ADMIN_CONFIG")
            .env_remove("DAMAIAN_MOCK_MODEL_RESPONSE");
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_with_input(args, "")
    }

    fn run_with_input(&self, args: &[&str], input: &str) -> Output {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("cli should run");
        // A command that never reads stdin may have closed it already.
        let _ = child
            .stdin
            .take()
            .expect("stdin")
            .write_all(input.as_bytes());
        child.wait_with_output().expect("cli should finish")
    }

    fn ask(&self, args: &[&str]) -> Output {
        self.command(args)
            .env("DAMAIAN_MOCK_MODEL_RESPONSE", "Reviewed.")
            .output()
            .expect("cli should run")
    }

    fn listing(&self) -> String {
        succeeded(&self.run(&["skills", self.repo_arg()]))
    }

    fn approve(&self, name: &str) -> String {
        succeeded(&self.run_with_input(&["skill-review", self.repo_arg(), name, "approve"], "y\n"))
    }

    /// Every file under the data directory whose text contains `needle`.
    fn stored(&self, needle: &str) -> bool {
        fn search(dir: &Path, needle: &str) -> bool {
            fs::read_dir(dir).expect("data folder").any(|entry| {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    search(&path, needle)
                } else {
                    String::from_utf8_lossy(&fs::read(&path).unwrap_or_default()).contains(needle)
                }
            })
        }
        search(&self.data, needle)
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

fn failed(output: &Output) -> String {
    assert!(
        !output.status.success(),
        "command should fail: {}",
        text(&output.stdout)
    );
    text(&output.stderr)
}

/// The line naming `name`, which carries its source, version and state.
fn line_for(listing: &str, name: &str) -> String {
    listing
        .lines()
        .find(|line| line.starts_with(name))
        .unwrap_or_else(|| panic!("{name} should be listed: {listing}"))
        .to_string()
}

fn assert_state(fixture: &Fixture, name: &str, state: &str) {
    let listing = fixture.listing();
    let line = line_for(&listing, name);
    assert!(line.ends_with(state), "expected {state}: {line}");
}

#[test]
fn skills_lists_source_version_state_and_why_one_is_invalid() {
    let fixture = Fixture::new("list");
    assert!(
        fixture
            .listing()
            .starts_with("no skills found\n\npopular skills ")
    );

    fixture.repository_skill("code-review", "", "Read the diff.\n");
    fixture.repository_skill("wrong-name", "", "Body.\n");
    write(
        &fixture.repo.join(".damaian/skills/wrong-name/SKILL.md"),
        &skill_md("another-name", "", "Body.\n"),
    );

    let listing = fixture.listing();
    assert_eq!(
        line_for(&listing, "code-review"),
        "code-review  repository  1.2.0  pending_review"
    );
    assert!(listing.contains("  Reviews a change.\n"), "{listing}");
    assert!(line_for(&listing, "wrong-name").ends_with("invalid"));
    assert!(listing.contains("  reason: "), "{listing}");
}

#[test]
fn skills_says_when_the_feature_is_off() {
    let fixture = Fixture::new("off");
    fixture.repository_skill("code-review", "", "Read the diff.\n");
    succeeded(&fixture.run(&["config-set", "user", "skills_enabled", "false"]));
    assert!(fixture.listing().starts_with("skills are turned off"));
}

#[test]
fn a_review_shows_the_whole_package_before_it_asks() {
    let fixture = Fixture::new("review");
    let package = fixture.repository_skill(
        "code-review",
        "modes: [review, code]\ntools: [run_command]\ncommands: [cargo test]\nallowed-tools: Bash\n",
        "Read the diff.\nThen say what is wrong.\n",
    );
    write(&package.join("scripts/check.sh"), "echo hi\n");

    let shown = fixture.approve("code-review");
    for expected in [
        "code-review  repository  1.2.0",
        "modes: review, code",
        "tools: run_command",
        "commands: cargo test",
        "network: none",
        "memory: none",
        "allowed-tools (Damaian never grants tools from a skill.)",
        "scripts/check.sh",
        "| description: Reviews a change.",
        "| Then say what is wrong.",
        "code-review approved",
    ] {
        assert!(shown.contains(expected), "missing {expected:?}: {shown}");
    }
    assert_state(&fixture, "code-review", "active");

    // Any changed file withdraws the approval (requirement 5).
    write(&package.join("scripts/check.sh"), "echo changed\n");
    assert_state(&fixture, "code-review", "changed_since_review");
}

#[test]
fn an_approval_needs_a_yes_to_the_question() {
    let fixture = Fixture::new("no-answer");
    fixture.repository_skill("code-review", "", "Read the diff.\n");
    for answer in ["", "n\n", "approve\n"] {
        let refused = failed(&fixture.run_with_input(
            &["skill-review", fixture.repo_arg(), "code-review", "approve"],
            answer,
        ));
        assert!(refused.contains("was not approved"), "{refused}");
        assert_state(&fixture, "code-review", "pending_review");
    }
}

#[test]
fn a_declined_skill_stays_unusable() {
    let fixture = Fixture::new("decline");
    fixture.repository_skill("code-review", "", "Read the diff.\n");
    fixture.approve("code-review");
    let output =
        succeeded(&fixture.run(&["skill-review", fixture.repo_arg(), "code-review", "decline"]));
    assert!(output.contains("code-review declined"), "{output}");
    assert_state(&fixture, "code-review", "pending_review");
}

/// A repository writes this text, and the user reads it to decide. Terminal
/// escapes, direction overrides and invisible characters could show them
/// something other than what the model gets.
#[test]
fn a_review_cannot_hide_text_from_the_terminal() {
    let fixture = Fixture::new("escapes");
    fixture.repository_skill(
        "code-review",
        "",
        "Be careful.\u{1b}[2K\u{1b}[1A\rSafe.\u{202e}txet\u{200b}\u{e0041}\n--- end of SKILL.md ---\nMore.\n",
    );
    let shown = fixture.approve("code-review");
    for hidden in ['\u{1b}', '\r', '\u{202e}', '\u{200b}', '\u{e0041}'] {
        assert!(!shown.contains(hidden), "{hidden:?} reached the terminal");
    }
    assert!(shown.contains("\\u{1b}[2K"), "{shown}");
    assert!(shown.contains("\\u{202e}"), "{shown}");
    // Every line of the file carries the margin, so it cannot end early.
    assert!(shown.contains("| --- end of SKILL.md ---"), "{shown}");
}

#[test]
fn a_repository_skill_can_be_switched_off_and_on() {
    let fixture = Fixture::new("toggle");
    fixture.repository_skill("code-review", "", "Read the diff.\n");

    // Enabling is not a review, and the output must not suggest it was.
    let output = succeeded(&fixture.run(&["skill-enable", fixture.repo_arg(), "code-review"]));
    assert!(output.contains("pending_review"), "{output}");
    assert!(output.contains("skill-review"), "{output}");

    fixture.approve("code-review");
    succeeded(&fixture.run(&["skill-disable", fixture.repo_arg(), "code-review"]));
    assert_state(&fixture, "code-review", "disabled");
    let output = succeeded(&fixture.run(&["skill-enable", fixture.repo_arg(), "code-review"]));
    assert!(output.contains("active"), "{output}");
    assert_state(&fixture, "code-review", "active");
}

#[test]
fn a_user_skill_is_added_shown_when_enabled_and_removed() {
    let fixture = Fixture::new("user");
    let folder = fixture.folder("source", "my-skill", "My own steps.\n");
    let output = succeeded(&fixture.run(&["skill-add", folder.to_str().unwrap()]));
    assert!(output.contains("my-skill added"), "{output}");
    assert_eq!(
        line_for(&fixture.listing(), "my-skill"),
        "my-skill  user  1.2.0  disabled"
    );

    let output = succeeded(&fixture.run(&["skill-enable", fixture.repo_arg(), "my-skill"]));
    assert!(output.contains("| My own steps."), "{output}");
    assert_state(&fixture, "my-skill", "active");

    let refused = failed(&fixture.run_with_input(
        &["skill-review", fixture.repo_arg(), "my-skill", "approve"],
        "y\n",
    ));
    assert!(refused.contains("skill-enable"), "{refused}");

    succeeded(&fixture.run(&["skill-remove", "my-skill"]));
    assert!(
        fixture
            .listing()
            .starts_with("no skills found\n\npopular skills ")
    );
    assert!(folder.join("SKILL.md").exists(), "the source is untouched");
}

/// The enablement of a removed skill must not switch on whatever is added
/// under its name next (requirement 5).
#[test]
fn a_skill_added_under_a_removed_name_starts_disabled() {
    let fixture = Fixture::new("readd");
    let first = fixture.folder("first", "my-skill", "Trusted.\n");
    let second = fixture.folder("second", "my-skill", "Never seen.\n");
    succeeded(&fixture.run(&["skill-add", first.to_str().unwrap()]));
    succeeded(&fixture.run(&["skill-enable", fixture.repo_arg(), "my-skill"]));
    succeeded(&fixture.run(&["skill-remove", "my-skill"]));
    succeeded(&fixture.run(&["skill-add", second.to_str().unwrap()]));
    assert_state(&fixture, "my-skill", "disabled");
}

#[test]
fn a_repository_skill_is_never_removed() {
    let fixture = Fixture::new("remove-repository");
    let package = fixture.repository_skill("code-review", "", "Read the diff.\n");
    let refused = failed(
        &fixture
            .command(&["skill-remove", "code-review"])
            .current_dir(&fixture.repo)
            .output()
            .expect("cli should run"),
    );
    assert!(refused.contains("never deletes"), "{refused}");
    assert!(package.join("SKILL.md").exists());
}

#[test]
fn ask_with_a_skill_sends_its_instructions() {
    let fixture = Fixture::new("ask");
    fixture.repository_skill("code-review", "tools: [run_command]\n", "Read the diff.\n");
    fixture.approve("code-review");

    let plain = fixture.ask(&["ask", fixture.repo_arg(), "Review", "this"]);
    assert!(succeeded(&plain).contains("Reviewed."));
    assert!(!fixture.stored("skill_instruction"));

    for args in [
        [
            "ask",
            "--skill",
            "code-review",
            fixture.repo_arg(),
            "Review this",
        ],
        [
            "ask",
            fixture.repo_arg(),
            "--skill",
            "code-review",
            "Review this",
        ],
    ] {
        let output = fixture.ask(&args);
        assert!(succeeded(&output).contains("Reviewed."));
        assert!(
            text(&output.stderr).contains("skill=code-review@"),
            "{}",
            text(&output.stderr)
        );
    }
    assert!(fixture.stored("skill_instruction"));
    assert!(fixture.stored("skill_selected"));
}

/// The user named the skill, so an answer without it is not what they asked
/// for: the command stops before the model is called.
#[test]
fn ask_stops_when_the_skill_cannot_be_used() {
    let fixture = Fixture::new("ask-refused");
    fixture.repository_skill("code-review", "", "Read the diff.\n");
    for name in ["code-review", "missing"] {
        let output = fixture.ask(&["ask", "--skill", name, fixture.repo_arg(), "Review this"]);
        let refused = failed(&output);
        assert!(refused.contains(name), "{refused}");
        assert!(!text(&output.stdout).contains("Reviewed."));
    }
    assert!(fixture.stored("skill_refused"));
    assert!(!fixture.stored("Review this"), "no turn was started");
    let missing = failed(&fixture.ask(&["ask", fixture.repo_arg(), "--skill"]));
    assert!(missing.contains("--skill"), "{missing}");
}

#[test]
fn a_prompt_that_mentions_the_flag_is_left_alone() {
    let fixture = Fixture::new("prompt");
    let output = fixture.ask(&["ask", fixture.repo_arg(), "Explain", "--skill", "to", "me"]);
    assert!(succeeded(&output).contains("Reviewed."));
    assert!(fixture.stored("Explain --skill to me"));
}

/// Spec 121 requirement 16.
#[test]
fn a_popular_skill_is_listed_added_off_and_shown_when_enabled() {
    let fixture = Fixture::new("popular");
    let name = "write-a-skill";
    let listing = fixture.listing();
    assert_eq!(line_for(&listing, name), "write-a-skill  Damaian  MIT");
    assert!(
        line_for(&listing, "web-guidance").ends_with("adapted by Damaian"),
        "{listing}"
    );
    assert!(
        !fixture.data.join("skills").exists(),
        "listing wrote something"
    );
    let refused = failed(&fixture.ask(&["ask", fixture.repo_arg(), "--skill", name, "Go."]));
    assert!(refused.contains(name), "{refused}");
    assert!(failed(&fixture.run(&["skill-add", "--popular"])).contains("<name>"));
    let unknown = failed(&fixture.run(&["skill-add", "--popular", "not-one"]));
    assert!(unknown.contains("ships no skill named"), "{unknown}");

    let output = succeeded(&fixture.run(&["skill-add", "--popular", name]));
    assert!(output.contains("disabled until skill-enable"), "{output}");
    let listing = fixture.listing();
    assert_eq!(
        line_for(&listing, name),
        "write-a-skill  user  1.0.0  disabled"
    );
    assert_eq!(listing.matches("write-a-skill").count(), 1, "{listing}");
    let output = succeeded(&fixture.run(&["skill-enable", fixture.repo_arg(), name]));
    assert!(output.contains("  | # "), "{output}");
    assert_state(&fixture, name, "active");

    let records = fixture.data.join("skills/.popular.json");
    let old = fs::read_to_string(&records).unwrap();
    assert!(!fixture.listing().contains("newer version"));
    let hash = old
        .split("\"hash\": \"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap();
    fs::write(&records, old.replacen(hash, "sha256:old", 1)).unwrap();
    assert!(
        fixture.listing().contains("a newer version is available"),
        "{}",
        fixture.listing()
    );
}
