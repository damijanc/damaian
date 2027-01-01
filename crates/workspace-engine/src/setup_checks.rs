//! Which checks of a project's setup run after a change, and which are only
//! offered (spec 122 requirements 12 to 14 and 26).
//!
//! Nothing here runs or proposes a command. The verification proposes what
//! this selects, through the command policy, and the completion gate requires
//! it. Both read it from stored state through [`SetupReader`], so they cannot
//! disagree, also after a restart.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::cargo_targets::names_a_target;
use crate::error::Result;
use crate::ignore::glob_match_with_alternatives;
use crate::project_setup::{
    CheckKind, CommandHistory, ProjectSetup, RunsIn, SetupCommand, SetupPart, SetupStore,
    changed_tests, fill_related,
};
use crate::repository_map::RepositoryMap;
use crate::secret_scanner::SecretScanner;
use crate::session::SessionStore;
use crate::verification::{CheckId, CheckTermination, VerificationState, is_documentation};

/// Tests one command is given.
pub(crate) const MAX_SELECTED_TESTS: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CheckScope {
    /// Some of the tests: the ones chosen for the change.
    Related,
    /// All the command checks.
    Full,
}

/// A check of a setup that runs for a change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupCheck {
    /// What runs. For related tests with the tests filled in.
    pub check: CheckId,
    pub kind: CheckKind,
    pub scope: CheckScope,
    pub covers: Vec<String>,
    /// It asks for approval on every run, so it waits for the end of the task
    /// or for a repair (requirement 12).
    pub asks_every_time: bool,
    /// The setup's own command, for the card and for its history.
    pub command: SetupCommand,
}

impl SetupCheck {
    pub(crate) fn runs_in_docker(&self) -> bool {
        runs_in_docker(&self.command)
    }

    /// The name its history is kept under: the setup's own text, since related
    /// tests are another command each time.
    pub(crate) fn known_as(&self) -> CheckId {
        id_of(&self.command)
    }
}

/// A check of a setup that does not run by itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfferedCheck {
    pub check: CheckId,
    /// [`CheckKind::Tests`] is the full test suite.
    pub kind: CheckKind,
    /// How long its last full run took, when that is known.
    pub last_ms: Option<u64>,
}

/// What the setup of one touched part of the project comes to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupPartSelection {
    pub subproject: String,
    /// The changed files the setup decides about, in place of the checks
    /// Damaian detects.
    pub files: Vec<String>,
    /// The tests chosen for the change.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tests: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<SetupCheck>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offered: Vec<OfferedCheck>,
    /// A worker's checks that run in Docker (requirement 26).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<CheckId>,
    /// The setup has no tests for these files (requirement 20).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub without_tests: bool,
}

/// How long a command took when the selection was made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnownDuration {
    pub check: CheckId,
    pub last_full_ms: Option<u64>,
}

/// What the setups in force come to for one verification. It is kept in the
/// session log with the durations it was made from: a run's own duration must
/// not change what that run was required to do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupSelection {
    #[serde(default)]
    pub parts: Vec<SetupPartSelection>,
    #[serde(default)]
    pub limit_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub known: Vec<KnownDuration>,
    /// Checks this verification left for the end of the task, because they ask
    /// every time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting: Vec<CheckId>,
    /// Earlier checks of the conversation that this selection takes the place
    /// of. They no longer say anything about the change.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dropped: Vec<CheckId>,
}

impl SetupSelection {
    pub fn checks(&self) -> impl Iterator<Item = &SetupCheck> {
        self.parts.iter().flat_map(|part| &part.checks)
    }

    pub fn offered(&self) -> impl Iterator<Item = &OfferedCheck> {
        self.parts.iter().flat_map(|part| &part.offered)
    }

    pub fn left_out(&self) -> impl Iterator<Item = &CheckId> {
        self.parts.iter().flat_map(|part| &part.left_out)
    }

    pub fn check(&self, id: &CheckId) -> Option<&SetupCheck> {
        self.checks().find(|check| check.check == *id)
    }

    /// The changed files `check` covers.
    pub(crate) fn files_of(&self, check: &SetupCheck) -> Vec<String> {
        self.parts
            .iter()
            .filter(|part| part.checks.contains(check))
            .flat_map(|part| {
                part.files
                    .iter()
                    .filter(|file| covers(&check.command, &part.subproject, file))
            })
            .cloned()
            .collect()
    }

    /// The subproject a check of a setup belongs to, which its directory does
    /// not always say: a sibling can hold the command.
    pub(crate) fn subproject_of(&self, id: &CheckId) -> Option<&str> {
        self.parts
            .iter()
            .find(|part| {
                part.checks.iter().any(|check| check.check == *id)
                    || part.offered.iter().any(|offer| offer.check == *id)
            })
            .map(|part| part.subproject.as_str())
    }
}

fn id_of(command: &SetupCommand) -> CheckId {
    CheckId::new(command.directory.as_str(), command.command.as_str())
}

/// `path` as it is written inside `directory`.
fn inside<'a>(directory: &str, path: &'a str) -> Option<&'a str> {
    if directory.is_empty() {
        return Some(path);
    }
    path.strip_prefix(directory)?.strip_prefix('/')
}

/// Whether a command of `subproject`'s setup checks `path`, a changed file of
/// that subproject. Documentation has no check.
///
/// A command in a sibling or in the parent folder, such as a `make` target
/// beside the repository it tests, covers the whole subproject unless it says
/// otherwise.
fn covers(command: &SetupCommand, subproject: &str, path: &str) -> bool {
    if is_documentation(path) {
        return false;
    }
    let matches = |path: &str| {
        command.covers.is_empty()
            || command
                .covers
                .iter()
                .any(|glob| glob_match_with_alternatives(glob, path))
    };
    let own = command.directory == subproject || inside(subproject, &command.directory).is_some();
    let from_the_command = inside(&command.directory, path);
    if own {
        return from_the_command.is_some_and(matches);
    }
    matches(path)
        || from_the_command.is_some_and(matches)
        || inside(subproject, path).is_some_and(matches)
}

/// What the engine runs by itself for `changed`, the changed files of the
/// setup's subproject, and what it only offers.
///
/// * The full suite runs when its last full run took `quick_limit_ms` or less,
///   and then it stands for the related tests. Otherwise it is offered.
/// * Any other check runs until it is known to take longer.
/// * Related tests run when `tests` can be passed to the command.
///   `names_a_test` says whether a command knows a test, where that is known.
pub fn plan_setup_checks(
    setup: &ProjectSetup,
    changed: &[String],
    tests: &[String],
    names_a_test: &dyn Fn(&SetupCommand, &str) -> Option<bool>,
    history: &dyn Fn(&CheckId) -> CommandHistory,
    quick_limit_ms: u64,
) -> (Vec<SetupCheck>, Vec<OfferedCheck>) {
    let covered = |command: &SetupCommand| -> BTreeSet<&str> {
        changed
            .iter()
            .map(String::as_str)
            .filter(|path| covers(command, &setup.subproject, path))
            .collect()
    };
    let runs_all = |command: &SetupCommand, kind: CheckKind, last_ms: Option<u64>| match kind {
        CheckKind::Tests => quick_limit_ms > 0 && last_ms.is_some_and(|ms| ms <= quick_limit_ms),
        _ => command.part == SetupPart::Check && last_ms.is_none_or(|ms| ms <= quick_limit_ms),
    };
    let mut tested_in_full: BTreeSet<&str> = BTreeSet::new();
    for command in &setup.commands {
        let kind = command.kind.unwrap_or(CheckKind::Tests);
        if command.part == SetupPart::Check
            && kind == CheckKind::Tests
            && runs_all(command, kind, history(&id_of(command)).last_full_ms)
        {
            tested_in_full.extend(covered(command));
        }
    }
    let mut checks: Vec<SetupCheck> = Vec::new();
    let mut offered: Vec<OfferedCheck> = Vec::new();
    for (index, command) in setup.commands.iter().enumerate() {
        let files = covered(command);
        if files.is_empty() {
            continue;
        }
        let kind = command.kind.unwrap_or(CheckKind::Tests);
        let (text, scope) = match command.part {
            SetupPart::Install | SetupPart::Start => continue,
            SetupPart::Check => {
                let last_ms = history(&id_of(command)).last_full_ms;
                if !runs_all(command, kind, last_ms) {
                    let check = id_of(command);
                    if !offered.iter().any(|offer| offer.check == check) {
                        offered.push(OfferedCheck {
                            check,
                            kind,
                            last_ms,
                        });
                    }
                    continue;
                }
                (command.command.clone(), CheckScope::Full)
            }
            SetupPart::RelatedTests => {
                if files.is_subset(&tested_in_full) {
                    continue;
                }
                let own: Vec<String> = tests
                    .iter()
                    .filter(|test| {
                        command_for_test(setup, changed, test, names_a_test) == Some(index)
                    })
                    .cloned()
                    .collect();
                let Some(text) = fill_related(&command.command, &own) else {
                    continue;
                };
                (text, CheckScope::Related)
            }
        };
        let check = CheckId::new(command.directory.as_str(), text);
        if checks.iter().any(|existing| existing.check == check) {
            continue;
        }
        checks.push(SetupCheck {
            check,
            kind,
            scope,
            covers: command.covers.clone(),
            asks_every_time: runs_in_docker(command),
            command: command.clone(),
        });
    }
    (checks, offered)
}

/// The command that runs `test`, by its place in the setup. All commands for
/// related tests share one list of tests: a command that is known to have the
/// test comes first, and one that is known not to have it never counts. Then
/// comes a command that names the test's kind of file, then the only command there is, then the one whose
/// changed files are of the same kind, then one that covers everything.
fn command_for_test(
    setup: &ProjectSetup,
    changed: &[String],
    test: &str,
    names_a_test: &dyn Fn(&SetupCommand, &str) -> Option<bool>,
) -> Option<usize> {
    let mut commands: Vec<(usize, &SetupCommand)> = Vec::new();
    for (index, command) in setup.commands.iter().enumerate() {
        if command.part != SetupPart::RelatedTests {
            continue;
        }
        match names_a_test(command, test) {
            Some(true) => return Some(index),
            Some(false) => {}
            None => commands.push((index, command)),
        }
    }
    let path = test_file(test);
    let named = commands.iter().find(|(_, command)| {
        command
            .covers
            .iter()
            .any(|glob| glob_match_with_alternatives(glob, path))
    });
    if let Some((index, _)) = named {
        return Some(*index);
    }
    if let [(index, _)] = commands.as_slice() {
        return Some(*index);
    }
    let extension = |path: &str| {
        Path::new(path)
            .extension()
            .map(|extension| extension.to_os_string())
    };
    let same_kind = extension(path).and_then(|wanted| {
        commands.iter().find(|(_, command)| {
            changed.iter().any(|file| {
                extension(file).as_ref() == Some(&wanted)
                    && covers(command, &setup.subproject, file)
            })
        })
    });
    same_kind
        .or_else(|| {
            commands
                .iter()
                .find(|(_, command)| command.covers.is_empty())
        })
        .map(|(index, _)| *index)
}

/// The file of `tests/test_b.py::test_sum`.
fn test_file(test: &str) -> &str {
    test.split_once("::").map_or(test, |(file, _)| file)
}

fn runs_in_docker(command: &SetupCommand) -> bool {
    matches!(command.runs_in, RunsIn::Docker { .. })
}

fn is_check(command: &SetupCommand) -> bool {
    matches!(command.part, SetupPart::Check | SetupPart::RelatedTests)
}

/// `path`'s subproject, `""` for the parent folder or a single repository.
fn subproject_of(map: &RepositoryMap, path: &str) -> String {
    map.subproject_for(path)
        .map_or(String::new(), |root| root.path.clone())
}

/// The files among `paths` that some check of a setup covers.
pub(crate) fn files_with_setup_checks(
    setups: &[ProjectSetup],
    map: &RepositoryMap,
    paths: &[String],
) -> BTreeSet<String> {
    paths
        .iter()
        .filter(|path| {
            let subproject = subproject_of(map, path);
            setups
                .iter()
                .filter(|setup| setup.subproject == subproject)
                .flat_map(|setup| &setup.commands)
                .any(|command| is_check(command) && covers(command, &subproject, path))
        })
        .cloned()
        .collect()
}

/// Reads what is stored about the setups of a session's project. It asks no
/// model, runs nothing and proposes nothing.
pub(crate) struct SetupReader<'a> {
    pub(crate) repository_root: &'a Path,
    pub(crate) sessions: &'a SessionStore,
    pub(crate) store: SetupStore,
    pub(crate) quick_limit_ms: u64,
}

impl<'a> SetupReader<'a> {
    pub(crate) fn new(
        repository_root: &'a Path,
        sessions: &'a SessionStore,
        quick_limit_ms: u64,
    ) -> Self {
        Self {
            repository_root,
            sessions,
            store: SetupStore::new(sessions.data_dir(), SecretScanner::default()),
            quick_limit_ms,
        }
    }

    /// The tests to run for a change: what the model picked, and the tests the
    /// task wrote or changed itself (requirement 14).
    pub(crate) fn related_tests(
        &self,
        session_id: &str,
        task_id: &str,
        setup: &ProjectSetup,
    ) -> Result<Vec<String>> {
        if !setup.runs_related_tests() {
            return Ok(Vec::new());
        }
        let mut tests = self
            .sessions
            .selected_tests(session_id, task_id, &setup.subproject)?;
        let touched: Vec<String> = self
            .sessions
            .task_touched_paths(session_id, task_id)?
            .into_iter()
            // A test that was deleted cannot run.
            .filter(|path| self.repository_root.join(path).is_file())
            .collect();
        for test in changed_tests(setup, &touched) {
            if !tests.contains(&test) {
                tests.push(test);
            }
        }
        tests.truncate(MAX_SELECTED_TESTS);
        Ok(tests)
    }

    /// What the setups in force come to for the files a task `touched`. `None`
    /// when none is in force, and then everything stays as without this spec.
    ///
    /// `state` is the task chain's verification state. `is_new_change` starts
    /// from what is known now. Without it, the durations the last selection was
    /// made from still count, so that what a verification had to run does not
    /// change by running it.
    pub(crate) fn selection(
        &self,
        session_id: &str,
        task_id: &str,
        map: &RepositoryMap,
        touched: &[String],
        state: &VerificationState,
        is_new_change: bool,
    ) -> Result<Option<SetupSelection>> {
        let setups = self.sessions.setups_in_force(session_id, &self.store)?;
        if setups.is_empty() {
            return Ok(None);
        }
        let is_worker = self.sessions.worker_record(session_id)?.is_some();
        let basis = state.setup.as_ref().filter(|_| !is_new_change);
        let mut selection = SetupSelection {
            limit_ms: basis.map_or(self.quick_limit_ms, |basis| basis.limit_ms),
            ..SetupSelection::default()
        };
        let mut changed: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for path in touched {
            changed
                .entry(subproject_of(map, path))
                .or_default()
                .push(path.clone());
        }
        for (subproject, files) in changed {
            let Some(setup) = setups.iter().find(|setup| setup.subproject == subproject) else {
                continue;
            };
            let mut known: BTreeMap<CheckId, Option<u64>> = BTreeMap::new();
            for command in setup.commands.iter().filter(|command| is_check(command)) {
                let check = id_of(command);
                let before = basis
                    .and_then(|basis| basis.known.iter().find(|known| known.check == check))
                    .map(|known| known.last_full_ms);
                let last_full_ms = match before {
                    Some(last) => last,
                    None => {
                        self.sessions
                            .setup_history(session_id, &self.store, &check)?
                            .last_full_ms
                    }
                };
                known.insert(check, last_full_ms);
            }
            let part = self.part(
                setup,
                files,
                self.tests(session_id, task_id, setup, touched, state)?,
                // A check that failed runs again however long it took. As an
                // offer it would let the task end with the failure forgotten.
                &|check| CommandHistory {
                    passed_once: false,
                    last_full_ms: if failed(state, check) {
                        Some(0)
                    } else {
                        known.get(check).copied().flatten()
                    },
                },
                selection.limit_ms,
                is_worker,
            );
            selection.known.extend(
                known
                    .into_iter()
                    .map(|(check, last_full_ms)| KnownDuration {
                        check,
                        last_full_ms,
                    }),
            );
            if !part.files.is_empty() {
                selection.parts.push(part);
            }
        }
        Ok(Some(selection))
    }

    fn part(
        &self,
        setup: &ProjectSetup,
        files: Vec<String>,
        tests: Vec<String>,
        history: &dyn Fn(&CheckId) -> CommandHistory,
        limit_ms: u64,
        is_worker: bool,
    ) -> SetupPartSelection {
        let covered_by = |command: &SetupCommand| -> Vec<&String> {
            files
                .iter()
                .filter(|path| covers(command, &setup.subproject, path))
                .collect()
        };
        let mut usable = setup.clone();
        let mut left_out: Vec<CheckId> = Vec::new();
        let mut decided: BTreeSet<&String> = BTreeSet::new();
        if is_worker {
            // The containers have the main checkout mounted, not the worker's
            // (requirement 26).
            usable.commands.retain(|command| !runs_in_docker(command));
            for command in setup
                .commands
                .iter()
                .filter(|command| is_check(command) && runs_in_docker(command))
            {
                let covered = covered_by(command);
                if !covered.is_empty() {
                    left_out.push(id_of(command));
                    decided.extend(covered);
                }
            }
        }
        let (checks, offered) = plan_setup_checks(
            &usable,
            &files,
            &tests,
            &|command, test| names_a_target(self.repository_root, command, test),
            history,
            limit_ms,
        );
        for command in &usable.commands {
            let counts = checks.iter().any(|check| check.command == *command)
                || (command.part == SetupPart::Check
                    && offered.iter().any(|offer| offer.check == id_of(command)));
            if counts {
                decided.extend(covered_by(command));
            }
        }
        let without_tests = !decided.is_empty()
            && !setup.commands.iter().any(|command| {
                is_check(command)
                    && command.kind.unwrap_or(CheckKind::Tests) == CheckKind::Tests
                    && !covered_by(command).is_empty()
            });
        SetupPartSelection {
            subproject: setup.subproject.clone(),
            files: decided.into_iter().cloned().collect(),
            tests,
            checks,
            offered,
            left_out,
            without_tests,
        }
    }

    /// [`Self::related_tests`], held steady within a task.
    ///
    /// The list is part of the command, so a shorter one would be a check that
    /// never ran: the list that passed stays while it holds every test asked
    /// for. And a test that failed stays while its file is there, so that
    /// choosing others does not hide it.
    fn tests(
        &self,
        session_id: &str,
        task_id: &str,
        setup: &ProjectSetup,
        touched: &[String],
        state: &VerificationState,
    ) -> Result<Vec<String>> {
        let mut tests = self.related_tests(session_id, task_id, setup)?;
        let places: Vec<String> = setup
            .commands
            .iter()
            .filter(|command| command.part == SetupPart::RelatedTests)
            .map(|command| command.directory.clone())
            .collect();
        let paths = |test: &str| -> Vec<String> {
            places
                .iter()
                .map(|place| {
                    if place.is_empty() {
                        test_file(test).to_string()
                    } else {
                        format!("{place}/{}", test_file(test))
                    }
                })
                .collect()
        };
        let is_there = |test: &str| {
            paths(test)
                .iter()
                .any(|path| self.repository_root.join(path).is_file())
        };
        let is_deleted =
            |test: &str| !is_there(test) && paths(test).iter().any(|path| touched.contains(path));
        tests.retain(|test| !is_deleted(test));
        let before = state.setup.as_ref().and_then(|selection| {
            selection
                .parts
                .iter()
                .find(|part| part.subproject == setup.subproject)
        });
        let Some(before) = before else {
            return Ok(tests);
        };
        let mut runs = before
            .checks
            .iter()
            .filter(|check| check.scope == CheckScope::Related)
            .filter_map(|check| state.checks.get(&check.check))
            .peekable();
        if runs.peek().is_none() {
            return Ok(tests);
        }
        let did_not_pass = runs.any(|run| !run.outcome.is_passed());
        let mut steady: Vec<String> = before
            .tests
            .iter()
            .filter(|test| !is_deleted(test))
            .filter(|test| !did_not_pass || tests.contains(test) || is_there(test))
            .cloned()
            .collect();
        if !did_not_pass && !tests.iter().all(|test| steady.contains(test)) {
            return Ok(tests);
        }
        for test in tests {
            if !steady.contains(&test) {
                steady.push(test);
            }
        }
        Ok(steady)
    }
}

/// Whether a check's latest run ended by itself and did not pass.
fn failed(state: &VerificationState, check: &CheckId) -> bool {
    state.checks.get(check).is_some_and(|run| {
        !run.outcome.is_passed()
            && matches!(
                run.outcome.termination(),
                Some(CheckTermination::Exited { .. })
            )
    })
}
