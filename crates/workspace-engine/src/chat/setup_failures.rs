//! What a verification does when a setup's check fails or cannot run (spec 122
//! Task 8): offer what the check may need, run it a second time, and what the
//! user decides about a failure nothing explains.
//!
//! [`next_step`] decides. A command that is offered here is one of the project's
//! setup and goes through the command policy; only the user's approval of its
//! card runs it.

use super::*;
use crate::check_failure::{
    CheckTrouble, FailedRun, FailureStep, SetupRun, named_changed_files, next_step, trouble_of,
};
use crate::project_setup::{RunsIn, SetupCommand, SetupPart, runs_inside_a_container};
use crate::setup_checks::SetupCheck;
use crate::verification::{CheckBaseline, VerificationDue, VerificationState};

const PREPARE_PAUSED_RESPONSE: &str = "The checks could not do their work yet. Approve what they may need first, or decline to go on without them.";
const PREPARE_CARD_TITLE: &str = "The checks may need something first";
const PREPARE_CARD_NOTE: &str = "A check did not get through, and that need not be the change: its dependencies may be missing or its containers stopped. Damaian runs what you approve here and then the check again. Declining goes on without that: a check that could not run is left out, and one that failed counts as failed.";
const RUN_AGAIN_PAUSED_RESPONSE: &str =
    "A check failed. Running it again shows whether it fails every time.";
const RUN_AGAIN_CARD_TITLE: &str = "Run the failed checks again?";
const RUN_AGAIN_CARD_NOTE: &str =
    "They failed once. If they pass now, they are unreliable and nothing needs a repair.";

/// Which of the two steps a verification is at.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum FailureStage {
    /// The setup's Install and Start commands are offered.
    Prepare,
    /// What failed runs a second time.
    RunAgain,
}

impl FailureStage {
    pub(super) fn heading(self) -> CheckBatchHeading {
        let (title, note) = match self {
            Self::Prepare => (PREPARE_CARD_TITLE, PREPARE_CARD_NOTE),
            Self::RunAgain => (RUN_AGAIN_CARD_TITLE, RUN_AGAIN_CARD_NOTE),
        };
        CheckBatchHeading {
            title: Some(title.to_string()),
            note: Some(note.to_string()),
            baseline: false,
        }
    }

    pub(super) fn paused_response(self) -> &'static str {
        match self {
            Self::Prepare => PREPARE_PAUSED_RESPONSE,
            Self::RunAgain => RUN_AGAIN_PAUSED_RESPONSE,
        }
    }
}

/// The persisted half of a card one of the stages paused on. The card's own
/// list holds the commands to run first, then the checks that need approval.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct PendingFailureStage {
    pub(super) stage: FailureStage,
    pub(super) again: Vec<CheckAgain>,
}

/// A check that runs again after the card.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct CheckAgain {
    check: CheckId,
    proposal_id: String,
    /// The offered commands it waits for, by their proposals.
    needs: Vec<String>,
}

/// How a run of a check came about.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct RunKind {
    pub(super) prepared: bool,
    pub(super) ran_again: bool,
}

/// What a stage came to.
pub(super) enum FailureStageResult {
    /// There was nothing to do.
    Nothing,
    /// Checks ran, so the log has news.
    Ran,
    Paused(Box<ChatTurnResult>),
}

impl ChatOrchestrator {
    /// What a run of a setup's check shows beside its outcome, or `None` for a
    /// check of no setup and for a first run that passed.
    pub(super) fn setup_run_of(
        &self,
        repository_root: &Path,
        session: &Session,
        check: &CheckId,
        execution: &CommandExecution,
        kind: RunKind,
    ) -> Result<Option<SetupRun>> {
        let has_ended = execution.termination == CommandTermination::Exited;
        let ended_well = has_ended && execution.exit_code == Some(0);
        let state = self.session_verification(&session.id)?;
        let Some(setup) = &state.setup else {
            return Ok(None);
        };
        let Some(known) = setup.check(check) else {
            return Ok(None);
        };
        let mut run = SetupRun {
            check: check.clone(),
            trouble: None,
            files: Vec::new(),
            prepared: kind.prepared,
            ran_again: kind.ran_again,
        };
        let output = format!("{}\n{}", execution.stderr, execution.stdout);
        if has_ended {
            run.trouble = trouble_of(&known.command, execution.exit_code, &output);
        }
        let has_passed = ended_well && run.trouble.is_none();
        if has_passed && !kind.ran_again {
            return Ok(None);
        }
        if has_ended && !has_passed {
            let inside = setup
                .subproject_of(check)
                .filter(|subproject| !subproject.is_empty())
                .map(|subproject| format!("{subproject}/"))
                .unwrap_or_default();
            let index =
                crate::index_cache::IndexCache::get_or_build(&self.indexer, repository_root)?;
            let files: Vec<String> = index
                .files
                .iter()
                .map(|file| file.path.clone())
                // A path of another repository, as the output has it, is that
                // file and not the changed one of the same name.
                .filter(|path| path.starts_with(&inside) || output.contains(path.as_str()))
                .collect();
            run.files = named_changed_files(&output, &setup.files_of(known), &files);
        }
        Ok(Some(run))
    }

    fn session_verification(&self, session_id: &str) -> Result<VerificationState> {
        Ok(fold_verification(
            self.session_store
                .read_verification_events(session_id, &[])?
                .iter(),
        ))
    }

    /// One step of what follows failed checks of a setup: `stage` says which.
    /// [`FailureStage::Prepare`] comes before a baseline is taken, because a
    /// check that lacks something fails there too, and
    /// [`FailureStage::RunAgain`] after it, because its answer comes first.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_failure_stage(
        &self,
        stage: FailureStage,
        repository_root: &Path,
        session: &Session,
        task: &Task,
        attempt: u32,
        changed: &[String],
        file_hashes: &BTreeMap<String, String>,
        sink: &mut TurnSink<'_>,
    ) -> Result<FailureStageResult> {
        let state = self.session_verification(&session.id)?;
        let Some(setup) = &state.setup else {
            return Ok(FailureStageResult::Nothing);
        };
        let mut plan = self
            .session_store
            .read_task_plan(&session.id, &task.id)?
            .unwrap_or_else(|| TaskPlan::new(&task.id, now_millis()));
        let generation = plan.mutation_generation();
        let mut offered: Vec<(CheckId, PendingCheckDecision)> = Vec::new();
        let mut again = Vec::new();
        let mut asked = Vec::new();
        let mut free = Vec::new();
        for known in setup.checks() {
            let check = &known.check;
            let (Some(run), Some(shown)) = (state.checks.get(check), state.setup_runs.get(check))
            else {
                continue;
            };
            if run.is_stale(file_hashes, generation) {
                continue;
            }
            let step = self.step_after(repository_root, session, &state, known, shown)?;
            let needs = match (stage, step) {
                (FailureStage::Prepare, Some(FailureStep::Prepare { commands })) => {
                    let mut needs = Vec::new();
                    let mut refused = Vec::new();
                    for command in &commands {
                        let id = CheckId::new(command.directory.as_str(), command.command.as_str());
                        if let Some((_, decision)) = offered.iter().find(|(known, _)| *known == id)
                        {
                            needs.push(decision.proposal_id.clone());
                            continue;
                        }
                        let proposal = self.validation_orchestrator.propose_setup_command(
                            repository_root,
                            repository_root.join(&command.directory),
                            &command.command,
                            command,
                        )?;
                        if proposal.blocked {
                            refused.push(id);
                            continue;
                        }
                        needs.push(proposal.id.clone());
                        offered.push((
                            id,
                            PendingCheckDecision {
                                proposal_id: proposal.id,
                                // It is no check, so it has no plan step.
                                step_id: String::new(),
                                working_directory: command.directory.clone(),
                                command: command.command.clone(),
                            },
                        ));
                    }
                    self.record_setup_offer(session, task, refused)?;
                    if needs.is_empty() {
                        continue;
                    }
                    needs
                }
                (FailureStage::RunAgain, Some(FailureStep::RunAgain)) => Vec::new(),
                _ => continue,
            };
            // The whole check, not only the tests that failed: a runner that
            // stops at its first failure has not run the others.
            let proposal = self.validation_orchestrator.propose_setup_command(
                repository_root,
                repository_root.join(&check.working_directory),
                &check.command,
                &known.command,
            )?;
            if proposal.blocked {
                continue;
            }
            let one = CheckAgain {
                check: check.clone(),
                proposal_id: proposal.id.clone(),
                needs,
            };
            if proposal.requires_approval {
                asked.push(PendingCheckDecision {
                    proposal_id: proposal.id.clone(),
                    step_id: verify_step_of(&plan, check),
                    working_directory: check.working_directory.clone(),
                    command: check.command.clone(),
                });
                again.push(one);
            } else if stage == FailureStage::Prepare {
                again.push(one);
            } else {
                free.push(one);
            }
        }
        for one in &free {
            let kind = RunKind {
                prepared: state
                    .setup_runs
                    .get(&one.check)
                    .is_some_and(|run| run.prepared),
                ran_again: true,
            };
            self.run_check_again(
                repository_root,
                session,
                task,
                one,
                false,
                "policy",
                kind,
                &mut plan,
                file_hashes,
                sink,
            )?;
        }
        if again.is_empty() {
            return Ok(if free.is_empty() {
                FailureStageResult::Nothing
            } else {
                FailureStageResult::Ran
            });
        }
        self.record_setup_offer(
            session,
            task,
            offered.iter().map(|(id, _)| id.clone()).collect(),
        )?;
        let awaiting = offered
            .into_iter()
            .map(|(_, decision)| decision)
            .chain(asked)
            .collect();
        let due = state.due.clone().unwrap_or(VerificationDue {
            task_id: task.id.clone(),
            patch_id: String::new(),
            paths: Vec::new(),
            checks: Vec::new(),
        });
        let result = self.pause_for_check_batch(
            repository_root,
            session.clone(),
            task.clone(),
            due,
            attempt,
            awaiting,
            changed.to_vec(),
            file_hashes.clone(),
            None,
            Some(PendingFailureStage { stage, again }),
        )?;
        Ok(FailureStageResult::Paused(Box::new(result)))
    }

    fn step_after(
        &self,
        repository_root: &Path,
        session: &Session,
        state: &VerificationState,
        known: &SetupCheck,
        shown: &SetupRun,
    ) -> Result<Option<FailureStep>> {
        let Some(termination) = state
            .checks
            .get(&known.check)
            .and_then(|run| run.outcome.termination())
        else {
            return Ok(None);
        };
        let history = self.session_store.setup_history(
            &session.id,
            &self.setup_store(),
            &known.known_as(),
        )?;
        let run = FailedRun {
            termination,
            trouble: shown.trouble.clone(),
            // A baseline that could not run compared nothing.
            is_compared: state
                .baselines
                .get(&known.check)
                .is_some_and(|baseline| !matches!(baseline, CheckBaseline::Unavailable { .. })),
            files: shown.files.clone(),
            preparations: self.preparations(repository_root, session, state, &known.check)?,
        };
        Ok(next_step(&run, &history, shown.prepared, shown.ran_again))
    }

    /// The Install and Start commands of the setup `check` belongs to that this
    /// session has neither offered nor run.
    fn preparations(
        &self,
        repository_root: &Path,
        session: &Session,
        state: &VerificationState,
        check: &CheckId,
    ) -> Result<Vec<SetupCommand>> {
        let Some(subproject) = state
            .setup
            .as_ref()
            .and_then(|setup| setup.subproject_of(check))
        else {
            return Ok(Vec::new());
        };
        let Some(setup) =
            self.session_store
                .setup_in_force(&session.id, &self.setup_store(), subproject)?
        else {
            return Ok(Vec::new());
        };
        let is_worker = self.session_store.worker_record(&session.id)?.is_some();
        let in_docker = |command: &SetupCommand| matches!(command.runs_in, RunsIn::Docker { .. });
        let mut commands: Vec<SetupCommand> = setup
            .commands
            .into_iter()
            .filter(|command| matches!(command.part, SetupPart::Install | SetupPart::Start))
            // The containers belong to the main checkout (requirement 26).
            .filter(|command| !(is_worker && in_docker(command)))
            .filter(|command| {
                !state.setup_offered.contains(&CheckId::new(
                    command.directory.as_str(),
                    command.command.as_str(),
                ))
            })
            .collect();
        if commands.is_empty() {
            return Ok(commands);
        }
        let ran = self.commands_run_in_session(repository_root, &session.id)?;
        commands.retain(|command| {
            !ran.contains(&(
                command.directory.clone(),
                command_hash(&command.command).to_string(),
            ))
        });
        // An install inside a container needs the container, and a command that
        // prepares something inside one, such as a database, needs the install.
        commands.sort_by_key(|command| match command.part {
            SetupPart::Install if in_docker(command) => 2,
            SetupPart::Start if runs_inside_a_container(&command.command) => 3,
            SetupPart::Start => 1,
            _ => 0,
        });
        Ok(commands)
    }

    /// The directory and the hash of each command that ended well in this
    /// session, run by the model or by the user from the conversation.
    fn commands_run_in_session(
        &self,
        repository_root: &Path,
        session_id: &str,
    ) -> Result<BTreeSet<(String, String)>> {
        let mut ran = BTreeSet::new();
        for task in self.session_store.read_tasks(session_id)? {
            let Some(plan) = self.session_store.read_task_plan(session_id, &task.id)? else {
                continue;
            };
            for evidence in plan.steps.iter().flat_map(|step| &step.evidence) {
                if let Evidence::CommandExit {
                    exit_code: Some(0),
                    command_hash: Some(hash),
                    working_directory,
                    ..
                } = evidence
                {
                    ran.insert((working_directory.clone(), hash.clone()));
                }
            }
        }
        for run in self.session_store.read_chat_command_runs(session_id)? {
            if run.exit_code == Some(0) {
                let folder = Path::new(&run.folder);
                let directory = relative_location(repository_root, folder).unwrap_or(run.folder);
                ran.insert((directory, command_hash(&run.command).to_string()));
            }
        }
        Ok(ran)
    }

    fn record_setup_offer(
        &self,
        session: &Session,
        task: &Task,
        commands: Vec<CheckId>,
    ) -> Result<()> {
        if commands.is_empty() {
            return Ok(());
        }
        self.session_store.append_verification_event(
            &session.id,
            &VerificationEvent::SetupOffered {
                task_id: task.id.clone(),
                commands,
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn run_check_again(
        &self,
        repository_root: &Path,
        session: &Session,
        task: &Task,
        one: &CheckAgain,
        approved: bool,
        approved_by: &str,
        kind: RunKind,
        plan: &mut TaskPlan,
        file_hashes: &BTreeMap<String, String>,
        sink: &mut TurnSink<'_>,
    ) -> Result<()> {
        let proposal = self.command_store.load_proposal(&one.proposal_id)?;
        let step_id = verify_step_of(plan, &one.check);
        super::verify::reset_verify_step(plan, &step_id);
        self.run_and_record_check(
            repository_root,
            session,
            task,
            &one.check,
            &proposal,
            &step_id,
            plan,
            approved,
            approved_by,
            kind,
            file_hashes,
            sink,
        )
    }

    /// Answers the card of a stage: runs what was approved, then the checks that
    /// waited for it. The caller finishes the verification.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn answer_failure_stage(
        &self,
        pending: &PendingChatTurn,
        batch: &PendingCheckBatch,
        stage: &PendingFailureStage,
        decisions: &[(String, bool)],
        approved_by: &str,
        task: &Task,
        plan: &mut TaskPlan,
        sink: &mut TurnSink<'_>,
    ) -> Result<()> {
        let answer = |proposal_id: &str| {
            decisions
                .iter()
                .find(|(id, _)| id == proposal_id)
                .map(|(_, approved)| *approved)
        };
        // Every command needs an answer before any of them runs.
        if let Some(open) = batch
            .checks
            .iter()
            .find(|item| answer(&item.proposal_id).is_none())
        {
            self.pending_commands.save(pending)?;
            return Err(ClientError::InvalidInput(format!(
                "No decision was given for {}",
                open.proposal_id
            )));
        }
        let session = &pending.session;
        let repository_root = PathBuf::from(&pending.repository_root);
        let state = self.session_verification(&session.id)?;
        let is_check = |proposal_id: &str| {
            stage
                .again
                .iter()
                .any(|again| again.proposal_id == proposal_id)
        };
        let mut failed_installs: Vec<&PendingCheckDecision> = Vec::new();
        for item in &batch.checks {
            if answer(&item.proposal_id) != Some(true) {
                self.validation_orchestrator
                    .reject_proposal(&item.proposal_id, approved_by)?;
            } else if !is_check(&item.proposal_id) {
                let ended_well =
                    self.run_preparation(&item.proposal_id, task, approved_by, sink)?;
                if !ended_well && self.is_install(session, &state, stage, item)? {
                    failed_installs.push(item);
                }
            }
        }
        for one in &stage.again {
            let shown = state.setup_runs.get(&one.check);
            let has_what_it_needs =
                one.needs.is_empty() || one.needs.iter().any(|id| answer(id) == Some(true));
            let decided = answer(&one.proposal_id);
            if let Some(install) = failed_installs
                .iter()
                .find(|item| one.needs.contains(&item.proposal_id))
                && decided != Some(false)
            {
                if decided == Some(true) {
                    self.validation_orchestrator
                        .reject_proposal(&one.proposal_id, "policy")?;
                }
                let trouble = CheckTrouble::InstallFailed {
                    command: install.command.clone(),
                };
                let step_id = verify_step_of(plan, &one.check);
                let generation = plan.mutation_generation();
                let outcome = self.close_check_that_could_not_run(
                    session,
                    task,
                    &one.check,
                    &step_id,
                    plan,
                    trouble.termination(),
                    sink,
                )?;
                for event in [
                    VerificationEvent::Check {
                        task_id: task.id.clone(),
                        check: one.check.clone(),
                        outcome,
                        file_hashes: batch.file_hashes.clone(),
                        generation,
                    },
                    VerificationEvent::SetupRun {
                        task_id: task.id.clone(),
                        run: SetupRun {
                            check: one.check.clone(),
                            trouble: Some(trouble),
                            files: Vec::new(),
                            prepared: true,
                            ran_again: false,
                        },
                    },
                ] {
                    self.session_store
                        .append_verification_event(&session.id, &event)?;
                }
                continue;
            }
            if has_what_it_needs && decided != Some(false) {
                let kind = RunKind {
                    prepared: stage.stage == FailureStage::Prepare
                        || shown.is_some_and(|run| run.prepared),
                    ran_again: stage.stage == FailureStage::RunAgain,
                };
                self.run_check_again(
                    &repository_root,
                    session,
                    task,
                    one,
                    decided == Some(true),
                    if decided == Some(true) {
                        approved_by
                    } else {
                        "policy"
                    },
                    kind,
                    plan,
                    &batch.file_hashes,
                    sink,
                )?;
                continue;
            }
            let event = match (stage.stage, shown) {
                // The first run stands, and shows too little for a repair.
                (FailureStage::RunAgain, Some(shown)) => VerificationEvent::SetupRun {
                    task_id: task.id.clone(),
                    run: SetupRun {
                        files: Vec::new(),
                        ran_again: true,
                        ..shown.clone()
                    },
                },
                // A check that ran and failed has an answer already. Only what
                // might have helped was declined, so its run stands and is
                // handled as a failure (requirement 15). Nothing asks for a
                // second run that the user declined here.
                (FailureStage::Prepare, Some(shown)) if has_run(&state, &one.check, shown) => {
                    let is_declined = decided == Some(false);
                    VerificationEvent::SetupRun {
                        task_id: task.id.clone(),
                        run: SetupRun {
                            files: if is_declined {
                                Vec::new()
                            } else {
                                shown.files.clone()
                            },
                            prepared: true,
                            ran_again: shown.ran_again || is_declined,
                            ..shown.clone()
                        },
                    }
                }
                // One that could not run goes on without an answer.
                _ => {
                    let step_id = verify_step_of(plan, &one.check);
                    self.close_verification_step(task, plan, &step_id, StepStatus::Skipped)?;
                    sink.progress(TurnProgress::Plan(plan.clone()));
                    VerificationEvent::Check {
                        task_id: task.id.clone(),
                        check: one.check.clone(),
                        outcome: CheckOutcome::Skipped(SkipReason::DeclinedByUser),
                        file_hashes: batch.file_hashes.clone(),
                        generation: plan.mutation_generation(),
                    }
                }
            };
            self.session_store
                .append_verification_event(&session.id, &event)?;
        }
        Ok(())
    }

    /// Whether `item` is the Install command of a setup one of the checks that
    /// wait belongs to.
    fn is_install(
        &self,
        session: &Session,
        state: &VerificationState,
        stage: &PendingFailureStage,
        item: &PendingCheckDecision,
    ) -> Result<bool> {
        let Some(setup) = &state.setup else {
            return Ok(false);
        };
        for one in &stage.again {
            let Some(subproject) = setup
                .subproject_of(&one.check)
                .filter(|_| one.needs.contains(&item.proposal_id))
            else {
                continue;
            };
            let known =
                self.session_store
                    .setup_in_force(&session.id, &self.setup_store(), subproject)?;
            if known.is_some_and(|setup| {
                setup.commands.iter().any(|command| {
                    command.part == SetupPart::Install
                        && command.command == item.command
                        && command.directory == item.working_directory
                })
            }) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Runs an approved Install or Start command and says whether it ended
    /// well. After a failed Start the check itself shows whether it can run. A
    /// failed Install can leave half a tool behind, which proves nothing.
    fn run_preparation(
        &self,
        proposal_id: &str,
        task: &Task,
        approved_by: &str,
        sink: &mut TurnSink<'_>,
    ) -> Result<bool> {
        let proposal = self.command_store.load_proposal(proposal_id)?;
        let label = running_command_label(&proposal.command);
        sink.phase(PhaseKind::Tool, label, 0, 0, 0, 0, 0);
        let cancel = sink.cancel;
        let on_progress = &mut *sink.on_progress;
        let mut on_output = |line: &str| {
            let phase = TurnPhase::new(PhaseKind::Output, line, 0, 0, 0, 0, 0);
            on_progress(TurnProgress::Phase(phase));
        };
        match self.validation_orchestrator.run_proposal(
            proposal_id,
            true,
            approved_by,
            Some(&task.id),
            cancel,
            &mut on_output,
        ) {
            Err(error) if crate::verification::environment_termination(&error).is_none() => {
                Err(error)
            }
            Err(_) => Ok(false),
            Ok(record) => Ok(record.execution.termination == CommandTermination::Exited
                && record.execution.exit_code == Some(0)),
        }
    }

    /// The failures **Try to fix** and **Leave them** are about now, or why there
    /// are none. The page asks before it offers the two, and the routes before
    /// they resolve a model key, so neither can differ from what a click does.
    pub fn undecided_checks(
        &self,
        repository_root: impl AsRef<Path>,
        session_id: &str,
    ) -> Result<Vec<CheckId>> {
        self.undecided_verification(repository_root.as_ref(), session_id)
            .map(|left| left.report.undecided)
    }

    /// **Try to fix** (spec 122 requirement 14): one repair of the failures the
    /// last verification left to the user. Like [`Self::continue_repair`] it is
    /// refused once another task has begun, so one click starts one repair.
    pub fn try_to_fix(
        &self,
        repository_root: impl AsRef<Path>,
        session_id: &str,
        approved_by: &str,
        model_adapter: &mut dyn ModelAdapter,
        sink: &mut TurnSink<'_>,
    ) -> Result<ChatTurnResult> {
        let repository_root = repository_root.as_ref();
        in_session_scope(session_id, || {
            let left = self.undecided_verification(repository_root, session_id)?;
            let mut report = left.report;
            report.repair_targets = super::repair::undecided_repair_targets(&report);
            let task = self.session_store.create_task(
                session_id,
                VERIFICATION_TURN_PROMPT,
                &self.config.model_provider,
                &self.config.model_name,
            )?;
            let task =
                self.session_store
                    .update_task_status(&task, TaskStatus::PreparingContext, None)?;
            self.session_store.resume_plan(&task, &left.task.id)?;
            self.take_checkpoint_for_own_task(repository_root, &left.session, &task)?;
            let task =
                self.session_store
                    .update_task_status(&task, TaskStatus::Validating, None)?;
            let plan = self
                .session_store
                .read_task_plan(session_id, &task.id)?
                .unwrap_or(left.plan);
            self.audit_log.record(
                "setup_failure_repair_requested",
                &[
                    ("actor", approved_by.to_string()),
                    ("sessionId", session_id.to_string()),
                    ("fromTaskId", left.task.id.clone()),
                    ("taskId", task.id.clone()),
                ],
            )?;
            self.run_repair_turn(
                repository_root,
                left.session,
                task,
                &report,
                &plan,
                left.changed,
                left.file_hashes,
                model_adapter,
                sink,
            )
        })
    }

    /// **Leave them** (spec 122 requirement 14): records that the user accepts
    /// those failures, settles the task again and goes on with its plan.
    pub fn leave_failing(
        &self,
        repository_root: impl AsRef<Path>,
        session_id: &str,
        approved_by: &str,
        model_adapter: &mut dyn ModelAdapter,
        sink: &mut TurnSink<'_>,
    ) -> Result<ChatTurnResult> {
        let repository_root = repository_root.as_ref();
        in_session_scope(session_id, || {
            let left = self.undecided_verification(repository_root, session_id)?;
            let checks = left.report.undecided.clone();
            self.audit_log.record(
                "setup_failure_left",
                &[
                    ("actor", approved_by.to_string()),
                    ("sessionId", session_id.to_string()),
                    ("taskId", left.task.id.clone()),
                    ("checks", checks.len().to_string()),
                ],
            )?;
            self.session_store.append_verification_event(
                session_id,
                &VerificationEvent::LeftFailing {
                    task_id: left.task.id.clone(),
                    checks,
                },
            )?;
            let state = self.session_verification(session_id)?;
            let is_accepted = left.report.failed.iter().all(|failed| {
                crate::completion::accepted_pre_existing_failure(&failed.check, &state).is_some()
            });
            let result = self.finish_verification_with_outcome(
                repository_root,
                left.session,
                left.task,
                if is_accepted {
                    VerificationOutcome::OnlyPreExistingFailures
                } else {
                    VerificationOutcome::Failed
                },
                left.changed,
                left.file_hashes,
            )?;
            self.continue_task_after_verification(repository_root, result, model_adapter, sink)
        })
    }

    /// The verification that ended with a failure nobody decided about, while
    /// its task is still the latest and its files are as they were.
    fn undecided_verification(
        &self,
        repository_root: &Path,
        session_id: &str,
    ) -> Result<UndecidedVerification> {
        let refused = |message: &str| Err(ClientError::InvalidInput(message.to_string()));
        let Some(session) = self.session_store.read_session(session_id)? else {
            return refused(&format!("Unknown session: {session_id}"));
        };
        if self.session_store.session_mode(session_id) != SessionMode::Code {
            return Err(ClientError::AccessDenied(
                "A failure is decided only in Code mode".to_string(),
            ));
        }
        let latest = self
            .session_store
            .read_tasks(session_id)?
            .into_iter()
            .last()
            .filter(|task| task.status == TaskStatus::Failed);
        let Some(task) = latest else {
            return refused("The task went on, so there is no failure left to decide about");
        };
        let plan = self
            .session_store
            .read_task_plan(session_id, &task.id)?
            .unwrap_or_else(|| TaskPlan::new(&task.id, now_millis()));
        let changed = self.verification_changed_files(session_id, &task.id, None)?;
        let file_hashes = hash_existing_files(repository_root, &changed);
        let state = self.session_verification(session_id)?;
        let report = VerificationReport::build(&state, &plan, &changed, &file_hashes);
        if report.undecided.is_empty() || state.due.is_some() || state.in_progress {
            return refused("The last verification left no failure to decide about");
        }
        Ok(UndecidedVerification {
            session,
            task,
            plan,
            report,
            changed,
            file_hashes,
        })
    }
}

struct UndecidedVerification {
    session: Session,
    task: Task,
    plan: TaskPlan,
    report: VerificationReport,
    changed: Vec<String>,
    file_hashes: BTreeMap<String, String>,
}

/// Whether the latest run of `check` really checked something, unlike one that
/// found its tool or its container missing.
fn has_run(state: &VerificationState, check: &CheckId, shown: &SetupRun) -> bool {
    shown.trouble.is_none()
        && state
            .checks
            .get(check)
            .and_then(|run| run.outcome.termination())
            .is_some_and(|ending| matches!(ending, CheckTermination::Exited { .. }))
}

/// The plan step the verification added for `check`, or no id.
fn verify_step_of(plan: &TaskPlan, check: &CheckId) -> String {
    let detail = format!("Verification check: {}", check.label());
    plan.steps
        .iter()
        .find(|step| {
            step.id.starts_with("verify_") && step.detail.as_deref() == Some(detail.as_str())
        })
        .map(|step| step.id.clone())
        .unwrap_or_default()
}
