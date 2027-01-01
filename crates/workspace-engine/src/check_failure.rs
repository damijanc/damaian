//! What follows when a check of a project's setup fails or cannot run (spec 122
//! requirements 14 to 16 and 19).
//!
//! Nothing here runs or proposes a command. [`next_step`] decides, and the
//! verification carries it out. What the output names is read here, from the
//! output, and never taken from the model.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::project_setup::{CommandHistory, RunsIn, SetupCommand, SetupPart};
use crate::repository_map::VENDOR_DIRECTORIES;
use crate::verification::{CheckId, CheckTermination};
use crate::visible_text::visible_line;

/// What comes after a run of a setup's check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FailureStep {
    /// Offer the setup's Install and Start commands, then run the check again.
    Prepare { commands: Vec<SetupCommand> },
    /// Run what failed a second time.
    RunAgain,
    /// It passed the second time.
    Unreliable,
    /// It failed twice, and the output names a file the task changed.
    Repair { files: Vec<String> },
    /// It failed twice, and nothing points to the change: Try to fix, or Leave
    /// them.
    AskUser,
}

/// A run of a setup's check, as [`next_step`] reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedRun {
    pub termination: CheckTermination,
    /// Why the check could not run, when that is known.
    pub trouble: Option<CheckTrouble>,
    /// The comparison with the code before the task (spec 102) has an answer.
    pub is_compared: bool,
    /// The changed files the output names.
    pub files: Vec<String>,
    /// The setup's Install and Start commands this session has not run or
    /// offered yet.
    pub preparations: Vec<SetupCommand>,
}

/// Why a check could not run. Such a check has not failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum CheckTrouble {
    MissingTool(MissingTool),
    /// Docker itself does not answer.
    DockerNotRunning,
    /// The container the check runs in is stopped.
    ServiceNotRunning {
        service: Option<String>,
    },
    /// The setup's Install command ran for it and failed. What it left behind
    /// can still end well without checking anything.
    InstallFailed {
        command: String,
    },
    /// The tests it was given matched none, so it checked nothing.
    NoTests,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingTool {
    pub program: String,
    /// How it is usually installed on a Mac.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl CheckTrouble {
    /// What the user reads: what is missing, and how it is usually installed.
    pub fn text(&self, in_docker: bool) -> String {
        match self {
            Self::MissingTool(tool) => match &tool.hint {
                Some(hint) => format!(
                    "`{}` is not installed. On a Mac it is usually installed with `{hint}`",
                    tool.program
                ),
                None if in_docker => format!("`{}` was not found in the container", tool.program),
                None => format!("`{}` is not installed", tool.program),
            },
            Self::DockerNotRunning => "Docker is not running".to_string(),
            Self::ServiceNotRunning { service } => match service {
                Some(service) => format!("the service `{service}` is not running"),
                None => "its container is not running".to_string(),
            },
            Self::InstallFailed { command } => format!(
                "`{}`, which installs what it needs, failed",
                visible_line(command)
            ),
            Self::NoTests => "it found no test to run".to_string(),
        }
    }

    /// The termination of a check that ended this way.
    pub(crate) fn termination(&self) -> CheckTermination {
        match self {
            Self::MissingTool(_) => CheckTermination::MissingExecutable,
            Self::DockerNotRunning
            | Self::ServiceNotRunning { .. }
            | Self::InstallFailed { .. }
            | Self::NoTests => CheckTermination::UnavailableInfrastructure,
        }
    }
}

/// What is known of a setup check's latest run, beside its outcome. Kept in the
/// session log, so the next step does not depend on a run's output being there
/// after a restart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupRun {
    pub check: CheckId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trouble: Option<CheckTrouble>,
    /// The changed files its output names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// It ran after Install and Start commands were offered for it.
    #[serde(default)]
    pub prepared: bool,
    /// It is the second run, or the user declined one.
    #[serde(default)]
    pub ran_again: bool,
}

/// The step that follows `run`, or `None` when there is none: the check passed,
/// it was stopped and so neither passed nor failed, it still cannot run, or the
/// comparison with the code before the task has already answered.
///
/// `prepared` says that the Install and Start commands were offered for this
/// check, and `ran_again` that `run` is its second run.
pub fn next_step(
    run: &FailedRun,
    history: &CommandHistory,
    prepared: bool,
    ran_again: bool,
) -> Option<FailureStep> {
    if run.termination == (CheckTermination::Exited { exit_code: 0 }) {
        return ran_again.then_some(FailureStep::Unreliable);
    }
    let could_not_run = run.termination.is_environment_failure();
    if run.is_compared
        || !(could_not_run || matches!(run.termination, CheckTermination::Exited { .. }))
    {
        return None;
    }
    if !prepared && !ran_again {
        let commands: Vec<SetupCommand> = run
            .preparations
            .iter()
            .filter(|command| may_help(command, run.trouble.as_ref(), history.passed_once))
            .cloned()
            .collect();
        if !commands.is_empty() {
            return Some(FailureStep::Prepare { commands });
        }
    }
    if could_not_run {
        return None;
    }
    if !ran_again {
        return Some(FailureStep::RunAgain);
    }
    Some(if run.files.is_empty() {
        FailureStep::AskUser
    } else {
        FailureStep::Repair {
            files: run.files.clone(),
        }
    })
}

/// Whether running `command` can let the check run. One that passed before had
/// all it needs, except that its containers can be stopped since.
fn may_help(command: &SetupCommand, trouble: Option<&CheckTrouble>, passed_once: bool) -> bool {
    match trouble {
        Some(CheckTrouble::DockerNotRunning | CheckTrouble::ServiceNotRunning { .. }) => {
            !passed_once || command.part == SetupPart::Start
        }
        Some(CheckTrouble::MissingTool(tool)) => {
            !passed_once
                && !is_docker(&tool.program)
                && command.command.split_whitespace().next() != Some(tool.program.as_str())
        }
        Some(CheckTrouble::NoTests) => false,
        Some(CheckTrouble::InstallFailed { .. }) | None => !passed_once,
    }
}

/// The files of `changed` that `output` names, also through a container's path:
/// `/app/src/Invoice.php` is `api/src/Invoice.php`. `files` are the project's
/// files a name could mean instead. A name that fits several names none.
pub fn named_changed_files(output: &str, changed: &[String], files: &[String]) -> Vec<String> {
    let output: Vec<String> = without_colors(output)
        .lines()
        .map(|line| jvm_frame_path(line).unwrap_or_else(|| line.to_string()))
        .collect();
    let output = output.join("\n");
    let mut named = BTreeSet::new();
    for word in output.split(|character: char| {
        character.is_whitespace() || "\"'`()[]{}<>,;=|".contains(character)
    }) {
        let word = word.strip_prefix("file://").unwrap_or(word);
        let path = word.split(':').next().unwrap_or_default();
        let parts = parts_of(path.trim_end_matches('.'));
        let Some(name) = parts.last() else {
            continue;
        };
        if !changed
            .iter()
            .any(|file| parts_of(file).last() == Some(name))
        {
            continue;
        }
        let shared = |file: &str| {
            parts_of(file)
                .iter()
                .rev()
                .zip(parts.iter().rev())
                .take_while(|(one, other)| one == other)
                .count()
        };
        let all: BTreeSet<&String> = changed.iter().chain(files).collect();
        let most = all.iter().map(|file| shared(file)).max().unwrap_or(0);
        let best: Vec<&&String> = all.iter().filter(|file| shared(file) == most).collect();
        let [file] = best.as_slice() else {
            continue;
        };
        let is_clear = most > 1 || parts.len() == 1 || parts_of(file).len() == 1;
        let of_a_package = parts[..parts.len() - most]
            .iter()
            .any(|part| VENDOR_DIRECTORIES.contains(part));
        if is_clear && !of_a_package && changed.contains(file) {
            named.insert((**file).clone());
        }
    }
    named.into_iter().collect()
}

/// The file of a line of a Java or Kotlin stack trace, with the folders of its
/// package: `at org.acme.UtilTest.trims(UtilTest.java:46)` is
/// `org/acme/UtilTest.java`. Two packages often have a file of one name.
fn jvm_frame_path(line: &str) -> Option<String> {
    let (called, place) = line.trim().strip_prefix("at ")?.rsplit_once('(')?;
    let file = place.strip_suffix(')')?.split(':').next()?;
    if !(file.ends_with(".java") || file.ends_with(".kt")) {
        return None;
    }
    // `java.base/java.util.ArrayList.forEach` starts with a module.
    let called = called.rsplit('/').next().unwrap_or(called);
    // The package ends where the class begins.
    let package: Vec<&str> = called
        .split('.')
        .take_while(|part| !part.starts_with(char::is_uppercase))
        .collect();
    (!package.is_empty()).then(|| format!("{}/{file}", package.join("/")))
}

fn parts_of(path: &str) -> Vec<&str> {
    path.split('/')
        .filter(|part| !matches!(*part, "" | "." | ".."))
        .collect()
}

/// `text` without a terminal's colour codes, which stick to the paths.
fn without_colors(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        if character != '\u{1b}' {
            plain.push(character);
            continue;
        }
        for character in characters.by_ref() {
            if character.is_ascii_alphabetic() {
                break;
            }
        }
    }
    plain
}

/// Docker's or Compose's own message that it, or a container, is not running.
/// Only a whole line counts, so that a test that writes about Docker does not.
pub(crate) fn docker_trouble(output: &str) -> Option<CheckTrouble> {
    output.lines().find_map(|line| {
        let line = line.trim();
        let lower = line.to_ascii_lowercase();
        let message = ["error: ", "docker: "]
            .iter()
            .fold(lower.as_str(), |rest, prefix| {
                rest.strip_prefix(prefix).unwrap_or(rest)
            });
        if [
            "cannot connect to the docker daemon",
            "failed to connect to the docker api",
            "error during connect",
        ]
        .iter()
        .any(|start| message.starts_with(start))
        {
            return Some(CheckTrouble::DockerNotRunning);
        }
        if message.starts_with("service \"")
            && let Some((service, rest)) = line
                .split_once('"')
                .and_then(|(_, rest)| rest.split_once('"'))
            && rest.trim_start().starts_with("is not running")
        {
            return Some(CheckTrouble::ServiceNotRunning {
                service: Some(service.to_string()),
            });
        }
        let from_daemon = message
            .strip_prefix("error response from daemon: ")
            .unwrap_or(message);
        let is_stopped = from_daemon.starts_with("no such container")
            || from_daemon.starts_with("no container found for")
            || (from_daemon.starts_with("container ") && from_daemon.ends_with(" is not running"));
        is_stopped.then_some(CheckTrouble::ServiceNotRunning { service: None })
    })
}

/// The program that Composer's `vendor/bin/<program>` could not load. PHP only
/// warns about it and ends with 0, so the run looks like one that passed.
fn unloaded_php_program(output: &str) -> Option<&str> {
    output.lines().find_map(|line| {
        let line = line.trim();
        let warning = line.strip_prefix("PHP ").unwrap_or(line);
        let (target, rest) = warning
            .strip_prefix("Warning:")?
            .trim_start()
            .strip_prefix("include(")?
            .split_once(')')?;
        let place = rest
            .trim_start_matches(": ")
            .strip_prefix("Failed to open stream: No such file or directory in ")?;
        let (_, program) = place
            .split_once(" on line ")?
            .0
            .rsplit_once("vendor/bin/")?;
        (target.contains("vendor/bin/../") && !program.is_empty()).then_some(program)
    })
}

/// Why a run of `command` could not check anything, from what it printed.
pub(crate) fn trouble_of(
    command: &SetupCommand,
    exit_code: Option<i32>,
    output: &str,
) -> Option<CheckTrouble> {
    trouble_in(&command.runs_in, exit_code, output)
}

/// The same for a command that is of no setup, such as a plan's build check.
pub(crate) fn trouble_of_plain(
    command: &str,
    exit_code: Option<i32>,
    output: &str,
) -> Option<CheckTrouble> {
    let is_in_docker = command.split_whitespace().next().is_some_and(is_docker);
    let runs_in = if is_in_docker {
        RunsIn::Docker { service: None }
    } else {
        RunsIn::Mac
    };
    trouble_in(&runs_in, exit_code, output)
}

fn trouble_in(runs_in: &RunsIn, exit_code: Option<i32>, output: &str) -> Option<CheckTrouble> {
    let exit_code = exit_code?;
    let output = without_colors(output);
    if let Some(program) = unloaded_php_program(&output) {
        return Some(CheckTrouble::MissingTool(MissingTool {
            program: format!("vendor/bin/{program}"),
            hint: None,
        }));
    }
    if exit_code == 0 {
        return None;
    }
    if let RunsIn::Docker { service: known } = runs_in
        && let Some(trouble) = docker_trouble(&output)
    {
        return Some(match trouble {
            CheckTrouble::ServiceNotRunning { service } => CheckTrouble::ServiceNotRunning {
                service: service.or_else(|| known.clone()),
            },
            other => other,
        });
    }
    if output.lines().any(says_no_tests) {
        return Some(CheckTrouble::NoTests);
    }
    let through_make = output
        .lines()
        .any(|line| line.contains("make") && line.trim_end().ends_with("Error 127"));
    if exit_code != 127 && !through_make {
        return None;
    }
    let program = output.lines().find_map(missing_program)?;
    let in_container =
        matches!(runs_in, RunsIn::Docker { .. }) && !is_docker(program) && program != "make";
    Some(CheckTrouble::MissingTool(MissingTool {
        program: program.to_string(),
        hint: usual_install(program)
            .filter(|_| !in_container)
            .map(str::to_string),
    }))
}

/// The line a test runner ends with when nothing matched: nextest, Cargo's
/// `--test`, pytest, Jest, Vitest and PHPUnit.
fn says_no_tests(line: &str) -> bool {
    let line = line.trim().trim_matches('=').trim();
    line == "error: no tests to run"
        || line.starts_with("error: no test target named `")
        || line.starts_with("no tests ran in ")
        || line.starts_with("No tests found, exiting with code ")
        || line.starts_with("No test files found, exiting with code ")
        || line == "No tests executed!"
}

fn is_docker(program: &str) -> bool {
    matches!(program, "docker" | "docker-compose")
}

/// The program a shell, `env` or Docker says it did not find.
fn missing_program(line: &str) -> Option<&str> {
    let line = line.trim();
    let program = if let Some((_, program)) = line.split_once("command not found: ") {
        program
    } else if let Some((_, rest)) = line.split_once("exec: \"") {
        rest.split('"').next()?
    } else {
        let before = line
            .strip_suffix(": command not found")
            .or_else(|| line.strip_suffix(": not found"))
            .or_else(|| {
                let shell = line.split(':').next()?.rsplit('/').next()?;
                matches!(shell, "env" | "sh" | "bash" | "zsh" | "dash")
                    .then(|| line.strip_suffix(": No such file or directory"))?
            })?;
        before.rsplit(": ").next()?
    };
    let program = program.trim_matches(|character| "'`‘’".contains(character));
    (!program.is_empty() && !program.contains(char::is_whitespace)).then_some(program)
}

/// How a program is usually installed on a Mac.
fn usual_install(program: &str) -> Option<&'static str> {
    Some(match program {
        "php" => "brew install php",
        "composer" => "brew install composer",
        "node" | "npm" | "npx" => "brew install node",
        "pnpm" => "brew install pnpm",
        "yarn" => "brew install yarn",
        "bun" => "brew install oven-sh/bun/bun",
        "python3" => "brew install python",
        "java" => "brew install openjdk",
        "gradle" => "brew install gradle",
        "mvn" => "brew install maven",
        "dotnet" => "brew install --cask dotnet-sdk",
        "go" => "brew install go",
        "docker" | "docker-compose" => "brew install --cask docker",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_setup::{CheckKind, CommandOrigin};

    fn command(part: SetupPart, text: &str) -> SetupCommand {
        SetupCommand {
            part,
            kind: None,
            command: text.to_string(),
            directory: String::new(),
            covers: Vec::new(),
            runs_in: RunsIn::Mac,
            sources: Vec::new(),
            origin: CommandOrigin::Suggested,
        }
    }

    fn in_docker(mut command: SetupCommand) -> SetupCommand {
        command.runs_in = RunsIn::Docker {
            service: Some("app".to_string()),
        };
        command
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    fn failed(exit_code: i32) -> FailedRun {
        FailedRun {
            termination: CheckTermination::Exited { exit_code },
            trouble: None,
            is_compared: false,
            files: Vec::new(),
            preparations: Vec::new(),
        }
    }

    #[test]
    fn each_failure_leads_to_one_step() {
        let install = command(SetupPart::Install, "npm ci");
        let start = in_docker(command(SetupPart::Start, "make up"));
        let both = vec![install.clone(), start.clone()];
        let prepare = |commands: &[SetupCommand]| {
            Some(FailureStep::Prepare {
                commands: commands.to_vec(),
            })
        };
        let could_prepare = FailedRun {
            preparations: both.clone(),
            ..failed(1)
        };
        let names = |run: FailedRun| FailedRun {
            files: strings(&["src/a.js"]),
            ..run
        };
        let stopped = |termination| FailedRun {
            termination,
            ..could_prepare.clone()
        };
        let troubled = |trouble| FailedRun {
            termination: CheckTermination::UnavailableInfrastructure,
            trouble: Some(trouble),
            ..could_prepare.clone()
        };
        let missing = |program: &str| FailedRun {
            termination: CheckTermination::MissingExecutable,
            trouble: Some(CheckTrouble::MissingTool(MissingTool {
                program: program.to_string(),
                hint: None,
            })),
            ..could_prepare.clone()
        };
        let service = CheckTrouble::ServiceNotRunning { service: None };
        // (what happened, the run, passed before, prepared, ran again, step)
        let rows = [
            ("the first run passed", failed(0), false, false, false, None),
            (
                "requirement 14: they pass",
                failed(0),
                true,
                false,
                true,
                Some(FailureStep::Unreliable),
            ),
            (
                "requirement 14: a changed file is named",
                names(failed(1)),
                true,
                false,
                true,
                Some(FailureStep::Repair {
                    files: strings(&["src/a.js"]),
                }),
            ),
            (
                "requirement 14: nothing points to a change",
                failed(1),
                true,
                false,
                true,
                Some(FailureStep::AskUser),
            ),
            (
                "passed before",
                names(could_prepare.clone()),
                true,
                false,
                false,
                Some(FailureStep::RunAgain),
            ),
            (
                "never passed, not prepared",
                names(could_prepare.clone()),
                false,
                false,
                false,
                prepare(&both),
            ),
            (
                "never passed, nothing to offer",
                failed(1),
                false,
                false,
                false,
                Some(FailureStep::RunAgain),
            ),
            (
                "prepared and still failing",
                could_prepare.clone(),
                false,
                true,
                false,
                Some(FailureStep::RunAgain),
            ),
            ("prepared and passing", failed(0), true, true, false, None),
            (
                "timed out",
                stopped(CheckTermination::TimedOut),
                false,
                false,
                false,
                None,
            ),
            (
                "stopped by the user",
                stopped(CheckTermination::Cancelled),
                false,
                false,
                true,
                None,
            ),
            (
                "killed",
                stopped(CheckTermination::Signalled),
                true,
                false,
                true,
                None,
            ),
            (
                "compared with the code before",
                FailedRun {
                    is_compared: true,
                    ..names(could_prepare.clone())
                },
                false,
                false,
                false,
                None,
            ),
            (
                "a stopped container, passed before",
                troubled(service.clone()),
                true,
                false,
                false,
                prepare(std::slice::from_ref(&start)),
            ),
            (
                "a stopped container, never passed",
                troubled(service.clone()),
                false,
                false,
                false,
                prepare(&both),
            ),
            (
                "a container that does not start",
                troubled(service),
                false,
                true,
                false,
                None,
            ),
            (
                "a missing program of the project",
                missing("vendor/bin/phpunit"),
                false,
                false,
                false,
                prepare(&both),
            ),
            (
                "an install that needs the missing tool",
                missing("npm"),
                false,
                false,
                false,
                prepare(std::slice::from_ref(&start)),
            ),
            (
                "Docker is not installed",
                missing("docker"),
                false,
                false,
                false,
                None,
            ),
            (
                "a missing tool, passed before",
                missing("php"),
                true,
                false,
                false,
                None,
            ),
        ];
        for (what, run, passed_once, prepared, ran_again, expected) in rows {
            let history = CommandHistory {
                passed_once,
                last_full_ms: None,
            };
            assert_eq!(
                next_step(&run, &history, prepared, ran_again),
                expected,
                "{what}"
            );
        }
    }

    fn names(output: &str) -> Vec<String> {
        named_changed_files(
            output,
            &strings(&["api/src/Invoice.php"]),
            &strings(&[
                "api/src/Invoice.php",
                "api/src/OtherInvoice.php",
                "api/src/Billing/Total.php",
            ]),
        )
    }

    #[test]
    fn output_names_a_changed_file_also_through_a_container_path() {
        for output in [
            "FAILED at src/Invoice.php:42",
            "/app/src/Invoice.php",
            "./src/Invoice.php: broken",
            "api/src/Invoice.php:42:5",
            "in (/var/www/html/src/Invoice.php:42)",
            "\u{1b}[31msrc/Invoice.php\u{1b}[0m:42",
            "File \"/app/src/Invoice.php\", line 3",
            "file:///app/src/Invoice.php:3:1",
            "Invoice.php:42",
        ] {
            assert_eq!(names(output), ["api/src/Invoice.php"], "{output:?}");
        }
        for output in [
            "",
            "OtherInvoice.php",
            "src/OtherInvoice.php:3",
            "/app/vendor/acme/src/Invoice.php:9",
            "/app/tests/Invoice.php:9",
            "src/Invoice.phpt",
            "Invoice",
        ] {
            assert!(names(output).is_empty(), "{output:?}");
        }
    }

    #[test]
    fn a_name_that_fits_another_file_as_well_names_none() {
        let changed = strings(&["api/a/src/Invoice.php"]);
        let files = strings(&["api/a/src/Invoice.php", "api/b/src/Invoice.php"]);
        for output in ["Invoice.php", "src/Invoice.php", "/app/b/src/Invoice.php"] {
            assert!(named_changed_files(output, &changed, &files).is_empty());
        }
        assert_eq!(
            named_changed_files("/app/a/src/Invoice.php", &changed, &files),
            changed
        );
        // A file of the folder itself has no directory to tell it by.
        let changed = strings(&["index.js"]);
        assert_eq!(
            named_changed_files("/app/index.js:1", &changed, &changed),
            changed
        );
        let output = "/app/node_modules/x/index.js:1";
        assert!(named_changed_files(output, &changed, &changed).is_empty());
    }

    #[test]
    fn a_java_stack_line_tells_files_of_one_name_apart_by_their_package() {
        let changed = strings(&["src/test/java/org/acme/UtilTest.java"]);
        let mut files = changed.clone();
        files.push("src/test/java/org/acme/help/UtilTest.java".to_string());
        for output in [
            "\tat org.acme.UtilTest.trims(UtilTest.java:46)",
            "    at org.acme.UtilTest$Inner.lambda$trims$0(UtilTest.java:46)",
        ] {
            assert_eq!(named_changed_files(output, &changed, &files), changed);
        }
        for output in [
            "\tat org.acme.help.UtilTest.trims(UtilTest.java:46)",
            "\tat com.other.UtilTest.trims(UtilTest.java:46)",
            "\tat java.base/java.util.ArrayList.forEach(ArrayList.java:1596)",
            "[ERROR] UtilTest.java:46",
        ] {
            assert!(
                named_changed_files(output, &changed, &files).is_empty(),
                "{output}"
            );
        }
        let changed = strings(&["app/src/test/kotlin/app/cash/LocaleTest.kt"]);
        let output = "    at app.cash.LocaleTest.Same language is preferred(LocaleTest.kt:30)";
        assert_eq!(named_changed_files(output, &changed, &changed), changed);
    }

    #[test]
    fn a_missing_tool_is_named_with_how_it_is_installed() {
        let check = command(SetupPart::Check, "composer test");
        for (output, program, hint) in [
            (
                "sh: composer: command not found",
                "composer",
                Some("brew install composer"),
            ),
            (
                "zsh:1: command not found: pnpm",
                "pnpm",
                Some("brew install pnpm"),
            ),
            ("sh: 1: php: not found", "php", Some("brew install php")),
            (
                "env: node: No such file or directory",
                "node",
                Some("brew install node"),
            ),
            (
                "/bin/sh: line 1: mvn: command not found",
                "mvn",
                Some("brew install maven"),
            ),
            (
                "bash: docker: command not found",
                "docker",
                Some("brew install --cask docker"),
            ),
            ("sh: phpstan: command not found", "phpstan", None),
            (
                "sh: vendor/bin/phpunit: No such file or directory",
                "vendor/bin/phpunit",
                None,
            ),
        ] {
            let expected = CheckTrouble::MissingTool(MissingTool {
                program: program.to_string(),
                hint: hint.map(str::to_string),
            });
            assert_eq!(
                trouble_of(&check, Some(127), output),
                Some(expected.clone()),
                "{output}"
            );
            // `make` ends with a code of its own.
            let through_make = format!("{output}\nmake: *** [test] Error 127");
            assert_eq!(trouble_of(&check, Some(2), &through_make), Some(expected));
            assert_eq!(
                trouble_of(&check, Some(1), output),
                None,
                "it ran: {output}"
            );
        }
        // Nothing says what is missing.
        assert_eq!(trouble_of(&check, Some(127), ""), None);
        // The Mac's way to install it does not help inside a container.
        assert_eq!(
            trouble_of(&in_docker(check), Some(127), "sh: composer: not found"),
            Some(CheckTrouble::MissingTool(MissingTool {
                program: "composer".to_string(),
                hint: None,
            }))
        );
    }

    #[test]
    fn only_a_check_in_docker_can_have_stopped_containers() {
        let stopped = |service: Option<&str>| CheckTrouble::ServiceNotRunning {
            service: service.map(str::to_string),
        };
        for (output, expected) in [
            ("service \"app\" is not running", stopped(Some("app"))),
            (
                "service \"app\" is not running container #1",
                stopped(Some("app")),
            ),
            (
                "Error response from daemon: container 4f2a is not running",
                stopped(Some("app")),
            ),
            (
                "Error response from daemon: No such container: shop-app",
                stopped(Some("app")),
            ),
            ("ERROR: No container found for app_1", stopped(Some("app"))),
            (
                "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?",
                CheckTrouble::DockerNotRunning,
            ),
            (
                "error during connect: this error may indicate that the docker daemon is not running",
                CheckTrouble::DockerNotRunning,
            ),
        ] {
            let mut check = in_docker(command(SetupPart::Check, "make test"));
            check.kind = Some(CheckKind::Tests);
            let output = format!("make: entering\n{output}\nmake: *** [test] Error 1");
            assert_eq!(
                trouble_of(&check, Some(2), &output),
                Some(expected),
                "{output}"
            );
            check.runs_in = RunsIn::Mac;
            assert_eq!(trouble_of(&check, Some(2), &output), None, "{output}");
        }
        let check = in_docker(command(SetupPart::Check, "make test"));
        for output in [
            "FAILED: expected service \"mailer\" is not running to be shown",
            "the docker daemon is mentioned in a test",
        ] {
            assert_eq!(trouble_of(&check, Some(1), output), None, "{output}");
        }
    }
}
