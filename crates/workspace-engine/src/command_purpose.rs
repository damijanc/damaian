//! What an agent command was for (spec 63 proposal §5.1).
//!
//! A purpose describes a command for the findings and plan evidence its run
//! produces. It is never a policy input: it is computed from a proposal only
//! after the command policy has classified it, and nothing in
//! `command_policy.rs` reads it (requirement 6). That is what lets the
//! exploration list be generous — a wrong answer here costs a finding, never
//! an approval.

use crate::command_policy::is_project_check;
use crate::finding::default_parsers;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandPurpose {
    /// A validation: a detected project check, a command the policy knows as
    /// a validation (by any package manager or build wrapper), one a finding
    /// parser can read, or one whose tool, script or task name says it checks.
    /// Its failure is a finding, and it blocks the plan step that ran it.
    Check,
    /// The agent looking around. Its failure says nothing about the user's
    /// code.
    Exploration,
    /// Anything else, including every command this module does not
    /// recognise, and the default for records written before purposes
    /// existed. Its failure is a finding, but blocks no plan step (spec 21
    /// §5.3).
    #[default]
    Other,
}

impl CommandPurpose {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Check => "check",
            Self::Exploration => "exploration",
            Self::Other => "other",
        }
    }

    /// The inverse of [`Self::as_str`]. An unknown value reads as `Other`,
    /// which keeps today's treatment rather than failing a stored record.
    pub fn from_stored(value: &str) -> Self {
        match value {
            "check" => Self::Check,
            "exploration" => Self::Exploration,
            _ => Self::Other,
        }
    }
}

/// The purpose of `command`. `detected` is true for a proposal built by
/// `propose_detected_validations`, which is a check whatever its text.
pub fn command_purpose(command: &str, detected: bool) -> CommandPurpose {
    let command = command.trim();
    if detected
        || is_project_check(command)
        || default_parsers()
            .iter()
            .any(|parser| parser.matches(command))
        || runs_a_check(command)
    {
        return CommandPurpose::Check;
    }
    if is_exploration(command) {
        CommandPurpose::Exploration
    } else {
        CommandPurpose::Other
    }
}

/// Programs whose job is to check, matched on the file name.
const CHECK_TOOLS: &[&str] = &[
    "actionlint",
    "biome",
    "ctest",
    "cypress",
    "detekt",
    "eslint",
    "flake8",
    "golangci-lint",
    "jest",
    "ktlint",
    "mocha",
    "mypy",
    "nox",
    "pest",
    "phpcs",
    "phpstan",
    "phpunit",
    "playwright",
    "psalm",
    "pylint",
    "pyright",
    "pytest",
    "rspec",
    "rubocop",
    "ruff",
    "shellcheck",
    "stylelint",
    "swiftlint",
    "tox",
    "tsc",
    "typos",
    "unittest",
    "vitest",
    "vue-tsc",
];

/// Words that say a script or a task checks something.
const CHECK_WORDS: &[&str] = &[
    "check",
    "checks",
    "gate",
    "lint",
    "test",
    "tests",
    "typecheck",
    "validate",
    "verify",
    "vet",
];

/// Programs that run one named task: the first argument that is not an option,
/// or the one after `run`.
const TASK_RUNNERS: &[&str] = &[
    "bun", "composer", "deno", "dotnet", "go", "mix", "npm", "pnpm", "swift", "yarn",
];

/// Programs whose arguments are all task names.
const TARGET_RUNNERS: &[&str] = &[
    "gradle", "gradlew", "just", "make", "mvn", "mvnw", "rake", "task",
];

/// Options of the task runners that take the next word as their value.
const RUNNER_OPTIONS_WITH_VALUE: &[&str] = &[
    "-C",
    "-F",
    "-w",
    "--cwd",
    "--dir",
    "--filter",
    "--prefix",
    "--project",
    "--workspace",
];

/// Programs that run the script named by their first argument.
const INTERPRETERS: &[&str] = &[
    "bash", "node", "perl", "php", "python", "python3", "ruby", "sh", "tsx", "zsh",
];

/// Programs that run the command that follows somewhere in their arguments.
const WRAPPERS: &[&str] = &[
    "bundle",
    "bunx",
    "docker",
    "docker-compose",
    "env",
    "nice",
    "nohup",
    "npx",
    "pipenv",
    "podman",
    "poetry",
    "time",
    "timeout",
    "uv",
    "uvx",
];

/// Whether any simple command in `command` runs a check, judged by the name
/// of the tool, script or task.
///
/// Only a check can block a plan step, so this errs towards calling a command
/// a check: one wrongly called so has to be run again, while a missed one
/// would let a failed test pass unnoticed.
fn runs_a_check(command: &str) -> bool {
    simple_commands(command).iter().any(|segment| {
        let words: Vec<&str> = segment
            .split_whitespace()
            .map(|word| word.trim_matches(['"', '\'', '(', ')']))
            .skip_while(|word| {
                matches!(
                    *word,
                    "" | "do" | "while" | "until" | "if" | "then" | "else" | "!" | "{"
                ) || is_assignment(word)
            })
            .collect();
        let Some(program) = words.first() else {
            return false;
        };
        let program = file_name(program);
        // `sh -c "npm test"` runs what its argument says.
        let runs_text = matches!(program, "sh" | "bash" | "zsh")
            && words
                .get(1)
                .is_some_and(|flag| flag.starts_with('-') && flag.ends_with('c'));
        is_check_run(&words)
            || ((runs_text || WRAPPERS.contains(&program))
                && (1..words.len()).any(|start| is_check_run(&words[start..])))
    })
}

fn is_check_run(words: &[&str]) -> bool {
    let (program, arguments) = (words[0], &words[1..]);
    if is_project_check(&words.join(" ")) {
        return true;
    }
    let name = file_name(program);
    // `test` alone is the shell's own comparison, so a script needs a path.
    if CHECK_TOOLS.contains(&name) || (program.contains('/') && names_a_check(name)) {
        return true;
    }
    if INTERPRETERS.contains(&name) {
        return match arguments {
            ["-m", module, ..] => CHECK_TOOLS.contains(module),
            ["artisan", "test", ..] => true,
            [script, ..] if !script.starts_with('-') => {
                let script = file_name(script);
                CHECK_TOOLS.contains(&script) || names_a_check(script)
            }
            _ => false,
        };
    }
    if name == "cargo" {
        return arguments
            .iter()
            .find(|word| !word.starts_with(['-', '+']))
            .is_some_and(|word| matches!(*word, "audit" | "deny" | "fmt"));
    }
    let is_task = |task: &str| {
        names_a_check(task) || CHECK_TOOLS.contains(&task) || matches!(task, "build" | "compile")
    };
    if TARGET_RUNNERS.contains(&name) {
        return arguments
            .iter()
            .any(|word| !word.starts_with('-') && !is_assignment(word) && is_task(word));
    }
    TASK_RUNNERS.contains(&name) && task_of(arguments).is_some_and(is_task)
}

fn task_of<'a>(arguments: &[&'a str]) -> Option<&'a str> {
    let after_run = arguments
        .iter()
        .position(|word| matches!(*word, "run" | "run-script" | "exec"))
        .map_or(0, |index| index + 1);
    let mut is_value = false;
    arguments[after_run..]
        .iter()
        .find(|word| {
            let skip = is_value || word.starts_with('-');
            is_value = !is_value && RUNNER_OPTIONS_WITH_VALUE.contains(*word);
            !skip
        })
        .copied()
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && name
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '_')
    })
}

fn file_name(program: &str) -> &str {
    program.rsplit('/').next().unwrap_or(program)
}

/// Whether one of the words in `name` (`run-tests.sh`, `specs:check`,
/// `testDebugUnitTest`) says it checks something.
fn names_a_check(name: &str) -> bool {
    let mut word = String::new();
    let mut previous_is_lower = false;
    for character in name.chars().chain(std::iter::once(' ')) {
        let starts_word = character.is_ascii_uppercase() && previous_is_lower;
        if (starts_word || !character.is_ascii_alphanumeric()) && !word.is_empty() {
            if CHECK_WORDS.contains(&word.as_str()) {
                return true;
            }
            word.clear();
        }
        if character.is_ascii_alphanumeric() {
            word.push(character.to_ascii_lowercase());
        }
        previous_is_lower = character.is_ascii_lowercase() || character.is_ascii_digit();
    }
    false
}

/// Programs that only look, matched on the first word of a simple command.
/// `read` is here for `… | while read f; do …; done`: it only fills a shell
/// variable.
/// `which`, `type` and `whence` only say where a program is; finding none is
/// an answer, as for `ls`.
const EXPLORATION_PROGRAMS: &[&str] = &[
    "ls", "pwd", "cat", "head", "tail", "wc", "grep", "rg", "find", "awk", "sort", "uniq", "cut",
    "du", "stat", "file", "echo", "true", "read", "which", "type", "whence",
];

/// `git` subcommands that only look. `branch` and `worktree` count only in
/// their listing forms.
const EXPLORATION_GIT_SUBCOMMANDS: &[&str] = &[
    "status",
    "diff",
    "log",
    "show",
    "rev-list",
    "rev-parse",
    "ls-files",
    "grep",
];

/// Every simple command is on the exploration list, ignoring a `cd <dir>`,
/// a `set` of shell options, and loop syntax. A loop is judged by the
/// commands it runs: `for`'s word list runs nothing, `while` and `until`
/// run their condition, and `do` and `done` are keywords. A command that
/// runs nothing on the list (only `cd`, only `set`) is not exploration.
///
/// Command substitution runs a command the split cannot see, so any `$(…)`
/// or backtick outside single quotes makes the whole command `Other`.
fn is_exploration(command: &str) -> bool {
    if has_command_substitution(command) {
        return false;
    }
    let mut looked = false;
    for segment in simple_commands(command) {
        let mut words: Vec<&str> = segment.split_whitespace().collect();
        match words.first() {
            None | Some(&"done") => continue,
            Some(&"for") => continue,
            Some(&"do" | &"while" | &"until") => {
                words.remove(0);
                if words.is_empty() {
                    continue;
                }
            }
            _ => {}
        }
        if words[0] == "cd" && words.len() <= 2 {
            continue;
        }
        if words[0] == "set" && is_option_set(&words[1..]) {
            continue;
        }
        if !is_exploration_command(&words) {
            return false;
        }
        looked = true;
    }
    looked
}

/// `set -e`, `set +e`, `set -euo pipefail`: options only, no positional
/// parameters. `--` starts positional parameters, so it does not count.
fn is_option_set(arguments: &[&str]) -> bool {
    let mut expects_name = false;
    for argument in arguments {
        if expects_name {
            expects_name = false;
            continue;
        }
        let is_flag = (argument.starts_with('-') || argument.starts_with('+'))
            && argument.len() > 1
            && *argument != "--";
        if !is_flag {
            return false;
        }
        expects_name = argument.ends_with('o');
    }
    !arguments.is_empty() && !expects_name
}

/// `$(` or a backtick outside single quotes, where the shell would run it.
fn has_command_substitution(command: &str) -> bool {
    let mut in_single = false;
    let mut escaped = false;
    let mut previous = None;
    for character in command.chars() {
        if escaped {
            escaped = false;
        } else if in_single {
            in_single = character != '\'';
        } else if character == '\\' {
            escaped = true;
        } else if character == '\'' {
            in_single = true;
        } else if character == '`' || (character == '(' && previous == Some('$')) {
            return true;
        }
        previous = Some(character);
    }
    false
}

fn is_exploration_command(words: &[&str]) -> bool {
    match words[0] {
        // Any form that prints rather than editing in place. A script word is
        // quoted or starts with something other than `-`, so only option words
        // are checked for `i`.
        "sed" => !words[1..].iter().any(|word| {
            *word == "--in-place"
                || word.starts_with("--in-place=")
                || (word.starts_with('-') && !word.starts_with("--") && word.contains('i'))
        }),
        "git" => {
            // `git -C <dir> log` is how the agent reads another worktree.
            let rest = match words.get(1) {
                Some(&"-C") => words.get(3..).unwrap_or_default(),
                _ => &words[1..],
            };
            match rest {
                [subcommand, ..] if EXPLORATION_GIT_SUBCOMMANDS.contains(subcommand) => true,
                ["branch", "--list", ..] | ["worktree", "list", ..] => true,
                _ => false,
            }
        }
        // Only the lookup forms: plain `command npm install` runs `npm`.
        "command" => matches!(words.get(1), Some(&"-v" | &"-V")),
        program => EXPLORATION_PROGRAMS.contains(&program),
    }
}

/// Splits on `;`, `|`, `&` and newlines outside quotes, so `&&`, `||` and
/// pipes all separate. `2>&1` is a redirection, not a separator.
///
/// A lexical split for description only. It does not understand expansion
/// or subshells and must not be reused for a security decision; spec 64 has
/// its own tokenizer for that.
fn simple_commands(command: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut previous = None;
    for character in command.chars() {
        if escaped {
            escaped = false;
            current.push(character);
        } else if character == '\\' && quote != Some('\'') {
            escaped = true;
            current.push(character);
        } else if let Some(open) = quote {
            if character == open {
                quote = None;
            }
            current.push(character);
        } else if character == '\'' || character == '"' {
            quote = Some(character);
            current.push(character);
        } else if matches!(character, ';' | '|' | '\n')
            || (character == '&' && !matches!(previous, Some('>' | '<')))
        {
            segments.push(std::mem::take(&mut current));
        } else {
            current.push(character);
        }
        previous = Some(character);
    }
    segments.push(current);
    segments
}

#[cfg(test)]
mod tests {
    use super::*;

    fn purpose(command: &str) -> CommandPurpose {
        command_purpose(command, false)
    }

    #[test]
    fn the_two_commands_from_the_motivating_session_are_exploration() {
        assert_eq!(
            purpose(
                "cd .claude/worktrees/spec25-task8 && grep -rn 'ContextManager::new' --include=*.rs ."
            ),
            CommandPurpose::Exploration
        );
        assert_eq!(
            purpose("ls -d target; du -sh target; ls -d ../../target && du -sh ../../target"),
            CommandPurpose::Exploration
        );
    }

    #[test]
    fn searches_listings_and_git_reads_are_exploration() {
        for command in [
            "grep -rn nothing-matches .",
            "rg -n 'a|b' src",
            "find . -name '*.rs' | head -20",
            "cat Cargo.toml | wc -l",
            "sed -n '1,40p' src/lib.rs",
            "ls -la 2>&1",
            "git status --short",
            "git log --oneline -5",
            "git -C .claude/worktrees/x diff --stat",
            "git branch --list",
            "git worktree list",
            "git ls-files | sort | uniq -c",
            "pwd",
            "echo done || true",
        ] {
            assert_eq!(purpose(command), CommandPurpose::Exploration, "{command}");
        }
    }

    #[test]
    fn looking_up_where_a_program_is_is_exploration() {
        // From a session on 2026-10-29: `npm` was not on the shell's PATH, and
        // the probe that looked for it exited 1 and blocked the step.
        for command in [
            "command -v node; command -v npm; ls /opt/homebrew/bin/node 2>/dev/null",
            "command -V npm",
            "which node",
            "type -a npm",
            "whence -p node",
        ] {
            assert_eq!(purpose(command), CommandPurpose::Exploration, "{command}");
        }
        // `command` without a lookup flag runs its argument.
        for command in ["command npm install", "command -p rm -rf build", "command"] {
            assert_eq!(purpose(command), CommandPurpose::Other, "{command}");
        }
    }

    #[test]
    fn checks_are_validations_and_parser_commands() {
        for command in [
            "cargo test",
            "cargo test -p workspace-engine",
            "cargo clippy --all-targets",
            "cargo build",
            "npm test",
            "npm run lint",
            "pytest -q",
            "npx biome check .",
        ] {
            assert_eq!(purpose(command), CommandPurpose::Check, "{command}");
        }
    }

    #[test]
    fn a_detected_validation_is_a_check_whatever_its_text() {
        assert_eq!(command_purpose("ls", true), CommandPurpose::Check);
        assert_eq!(
            command_purpose("python3 script.py", true),
            CommandPurpose::Check
        );
    }

    #[test]
    fn unknown_or_mixed_commands_are_other() {
        for command in [
            "python3 script.py",
            "",
            "cd src",
            "sed -i '' s/a/b/ file",
            "git branch -D old",
            "git worktree add ../x",
            "git commit -m wip",
            "ls && rm -rf build",
            "grep -rn x . | xargs rm",
            "FOO=1 grep x .",
            "./grep x",
        ] {
            assert_eq!(purpose(command), CommandPurpose::Other, "{command}");
        }
    }

    #[test]
    fn the_loops_from_the_findings_panel_are_exploration() {
        assert_eq!(
            purpose(
                r#"for w in spec25-task9 spec50-task4; do echo "=== $w"; sed -n '1,6p' ".claude/worktrees/$w/docs/specs/$w"*/proposal.md 2>/dev/null; done"#
            ),
            CommandPurpose::Exploration
        );
        assert_eq!(
            purpose(
                "set +e; for f in docs/specs/25_x/proposal.md docs/specs/32_hooks/proposal.md; do echo \"== $f\"; sed -n '3,8p' \"$f\"; done"
            ),
            CommandPurpose::Exploration
        );
    }

    #[test]
    fn a_loop_is_judged_by_the_commands_it_runs() {
        for command in [
            "for f in a b; do head -5 \"$f\"; done",
            "for f in a b\ndo\n  wc -l \"$f\"\ndone | sort",
            "while true; do ls; done",
            "until git diff --quiet; do git status; done",
            "find . -name '*.md' | while read f; do head -1 \"$f\"; done",
            "set -e; ls",
            "set -euo pipefail; git log --oneline -3",
            "set +e\ngrep -rn x .",
        ] {
            assert_eq!(purpose(command), CommandPurpose::Exploration, "{command}");
        }
        for command in [
            "for f in *.rs; do rustfmt \"$f\"; done",
            "for f in a b; do rm \"$f\"; done",
            "while read l; do rm \"$l\"; done",
            "for f in a; do head \"$f\"; done; touch x",
            "set -e; rm -rf build",
            "set +e echo '== 59'; grep -rn x .",
            "set -- a b; ls",
            "for f in a; do done",
            "set -e",
        ] {
            assert_eq!(purpose(command), CommandPurpose::Other, "{command}");
        }
    }

    #[test]
    fn a_loop_that_runs_a_check_is_a_check() {
        assert_eq!(
            purpose("for t in a b; do cargo test \"$t\"; done"),
            CommandPurpose::Check
        );
    }

    /// Only a check can block a plan step, so a check has to be recognised in
    /// the ways it is really typed.
    #[test]
    fn a_check_is_recognised_behind_cd_variables_and_wrappers() {
        for command in [
            "cd web && npm test",
            "npm run -s specs:check 2>&1 | tail -5",
            "npm --prefix web run test",
            "CI=1 pnpm test",
            "timeout 60 pytest -q",
            "npx eslint .",
            "./check",
            "scripts/quality-gate.sh fmt typos",
            "scripts/run-tests.sh",
            "bash scripts/test.sh",
            "node scripts/check.mjs",
            "python3 -m unittest",
            "make test",
            "composer test",
            "vendor/bin/phpunit --filter Login",
            "docker compose exec php vendor/bin/phpstan analyse",
            "dotnet test",
            "go vet ./...",
            "./gradlew check",
        ] {
            assert_eq!(purpose(command), CommandPurpose::Check, "{command}");
        }
    }

    #[test]
    fn a_helper_that_only_mentions_a_check_is_not_one() {
        for command in [
            "test -f target/marker",
            "[ -d target/tests ]",
            "python3 -c 'print(\"npm test\")'",
            "python3 tools/count_tokens.py tests/data",
            "mkdir -p target/check && cp a target/check",
            "npm install",
            "npm run dev",
            "make install",
            "composer install",
            "docker compose up -d",
            "sleep 3; curl -s localhost:4899/check",
        ] {
            assert_eq!(purpose(command), CommandPurpose::Other, "{command}");
        }
    }

    #[test]
    fn command_substitution_is_other_wherever_it_appears() {
        for command in [
            "for f in $(git ls-files); do head -1 \"$f\"; done",
            "for f in `ls`; do head -1 \"$f\"; done",
            "echo $(rm x)",
            "echo \"$(touch y)\"",
        ] {
            assert_eq!(purpose(command), CommandPurpose::Other, "{command}");
        }
        // Single quotes make it literal text, so a search for it is still a search.
        assert_eq!(purpose("grep -rn '$(foo)' ."), CommandPurpose::Exploration);
    }

    #[test]
    fn sed_is_exploration_unless_it_edits_in_place() {
        for command in [
            "sed -e 's/a/b/' src/lib.rs | head",
            "sed -E -n '/x/p' f",
            "sed 's/a/b/' f",
        ] {
            assert_eq!(purpose(command), CommandPurpose::Exploration, "{command}");
        }
        for command in [
            "sed -i 's/a/b/' f",
            "sed -e 's/a/b/' -i f",
            "sed -ni '/x/p' f",
            "sed --in-place 's/a/b/' f",
        ] {
            assert_eq!(purpose(command), CommandPurpose::Other, "{command}");
        }
    }

    #[test]
    fn quoted_separators_do_not_split() {
        assert_eq!(
            simple_commands("grep -rn 'a|b; c && d' . | head"),
            vec!["grep -rn 'a|b; c && d' . ", " head"]
        );
        assert_eq!(
            simple_commands(r#"echo "x\"|y" ; pwd"#),
            vec![r#"echo "x\"|y" "#, " pwd"]
        );
    }

    #[test]
    fn stored_values_round_trip_and_unknown_reads_as_other() {
        for purpose in [
            CommandPurpose::Check,
            CommandPurpose::Exploration,
            CommandPurpose::Other,
        ] {
            assert_eq!(CommandPurpose::from_stored(purpose.as_str()), purpose);
        }
        assert_eq!(CommandPurpose::from_stored("later"), CommandPurpose::Other);
        assert_eq!(CommandPurpose::default(), CommandPurpose::Other);
    }
}
