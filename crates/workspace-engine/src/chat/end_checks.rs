//! Checking the changes that were written without a review: a build check
//! after each one, the other checks once at the end
//! (`docs/specs/128_review_at_the_end/proposal.md` requirements 12–14).

use super::setup_step::SetupStepPlace;
use super::*;
use crate::repository_map::RepositoryMap;
use crate::verification::VerificationState;

impl ChatOrchestrator {
    /// Runs the build check of what `patch` changed and returns what the model
    /// reads about it. A check that would need a card does not run here: the
    /// checks at the end cover the change. Nothing here can end the turn.
    pub(super) fn build_after_change(
        &self,
        repository_root: &Path,
        session: &Session,
        task: &Task,
        plan: Option<&TaskPlan>,
        patch: &ProposedPatch,
        sink: &mut TurnSink<'_>,
    ) -> Option<String> {
        match self.run_build_after_change(repository_root, session, task, plan, patch, sink) {
            Ok(text) => text,
            Err(error) => {
                let _ = self.audit_log.record(
                    "build_after_change_failed",
                    &[
                        ("actor", "system".to_string()),
                        ("sessionId", session.id.clone()),
                        ("taskId", task.id.clone()),
                        ("patchId", patch.id.clone()),
                        ("error", error.to_string()),
                    ],
                );
                None
            }
        }
    }

    fn run_build_after_change(
        &self,
        repository_root: &Path,
        session: &Session,
        task: &Task,
        plan: Option<&TaskPlan>,
        patch: &ProposedPatch,
        sink: &mut TurnSink<'_>,
    ) -> Result<Option<String>> {
        let map = self.current_map(repository_root)?;
        let state = self.chain_verification(&session.id, &task.id)?;
        let approved_plan = match plan {
            Some(plan)
                if self
                    .session_store
                    .read_plan_approved(&session.id, &task.id)? =>
            {
                Some(plan)
            }
            _ => None,
        };
        let written: Vec<String> = patch.files.iter().map(|file| file.path.clone()).collect();
        let changed = self
            .session_store
            .task_touched_paths(&session.id, &task.id)?;
        let setup = self.setup_reader(repository_root).selection(
            &session.id,
            &task.id,
            &map,
            &changed,
            &state,
            false,
        )?;
        let checks = self.build_checks_of(
            repository_root,
            &map,
            &written,
            approved_plan,
            &DeclaredFloor::default().with_setup(setup.as_ref()),
        );
        if checks.is_empty() {
            return Ok(None);
        }
        let file_hashes = hash_existing_files(repository_root, &changed);
        let generation = plan.map_or(0, TaskPlan::mutation_generation);
        let mut builds = Vec::new();
        for check in checks {
            if sink.cancel.is_cancelled() {
                break;
            }
            if let Some(known) =
                crate::verification::reusable_build(&state, &check, &file_hashes, generation)
            {
                let mut record = known.clone();
                record.reused = true;
                builds.push(record);
                continue;
            }
            let directory = repository_root.join(&check.working_directory);
            // Asked first, so that no proposal is stored that nobody decides.
            let policy = self.validation_orchestrator.classify_command_at(
                repository_root,
                &directory,
                &check.command,
            );
            if policy.blocked || policy.requires_approval {
                continue;
            }
            let proposal = self.validation_orchestrator.propose_build_check(
                repository_root,
                &directory,
                &check.command,
            )?;
            if proposal.blocked || proposal.requires_approval {
                continue;
            }
            let record = self.run_build_check(
                repository_root,
                task,
                &check,
                &proposal,
                false,
                "policy",
                &changed,
                &file_hashes,
                generation,
                sink,
            )?;
            // A build that the user stopped says nothing about the change.
            if sink.cancel.is_cancelled() {
                break;
            }
            builds.push(record);
        }
        self.record_builds(session, task, &builds)?;
        let lines: Vec<String> = builds
            .iter()
            .filter_map(|build| {
                if build.outcome.is_passed() {
                    return Some(format!("The build check {} passed.", build.check.label()));
                }
                build.failed().then(|| {
                    format!(
                        "The change does not build yet. When a change you still have to make \
                         completes it, go on with that one. Otherwise fix these errors next.\n\n{}",
                        crate::verification::build_errors_text(&build.check, build.errors.as_ref())
                    )
                })
            })
            .collect();
        Ok((!lines.is_empty()).then(|| lines.join("\n\n")))
    }

    /// The build checks for a change to `files` (spec 109 D10). A setup's
    /// checks replace the build check Damaian detects too, for the files they
    /// cover. The plan's own build check stays.
    pub(super) fn build_checks_of(
        &self,
        repository_root: &Path,
        map: &RepositoryMap,
        files: &[String],
        approved_plan: Option<&TaskPlan>,
        declared: &DeclaredFloor,
    ) -> Vec<CheckId> {
        let step_build = approved_plan
            .and_then(|plan| super::verify::plan_current_step_build(repository_root, plan));
        let detected = build_checks_for_change(
            map,
            &declared.files_for_detection(files),
            step_build.as_ref(),
        );
        build_checks_for_change(map, files, step_build.as_ref())
            .into_iter()
            .filter(|check| step_build.as_ref() == Some(check) || detected.contains(check))
            .collect()
    }

    /// Prepares the checks at the end of a task: true when the task wrote
    /// changes by itself that no verification has covered yet, and no plan step
    /// is left to do.
    ///
    /// The completion gate only reads the stored map and the setups in force.
    /// The verification after each reviewed patch used to bring both up to
    /// date, so without one that has to happen here, before the gate is asked.
    pub(super) fn prepare_checks_at_the_end(
        &self,
        repository_root: &Path,
        session: &Session,
        task: &Task,
        model_adapter: &mut dyn ModelAdapter,
        sink: &mut TurnSink<'_>,
    ) -> Result<bool> {
        if self.session_store.session_mode(&session.id) != SessionMode::Code
            || !self
                .session_store
                .has_unchecked_automatic_changes(&session.id, &task.id)?
        {
            return Ok(false);
        }
        let plan = self.session_store.read_task_plan(&session.id, &task.id)?;
        let is_open = plan.is_some_and(|plan| {
            plan.steps.iter().any(|step| {
                !step.id.starts_with("verify_")
                    && (!step.status.is_terminal() || step.status == StepStatus::Blocked)
            })
        });
        if is_open {
            return Ok(false);
        }
        let map = self.current_map(repository_root)?;
        self.run_setup_step(
            &SetupStepPlace {
                repository_root,
                session,
                task,
                change_task: &task.id,
                map: &map,
            },
            &self
                .session_store
                .task_touched_paths(&session.id, &task.id)?,
            model_adapter,
            sink,
        )?;
        Ok(true)
    }

    /// The failed checks that block a plan step and have no result of the
    /// verification loop on the current files yet.
    ///
    /// The model can only run such a check again. Whether it failed before the
    /// task too, which no change of the model can clear, shows when the loop
    /// runs it: it compares a failure with the files before the task. A task
    /// that changed no file has nothing to compare, and the same check would
    /// only fail again.
    pub(super) fn checks_that_block_a_step(
        &self,
        repository_root: &Path,
        session_id: &str,
        task_id: &str,
    ) -> Result<Vec<CheckId>> {
        let Some(plan) = self.session_store.read_task_plan(session_id, task_id)? else {
            return Ok(Vec::new());
        };
        if self.session_store.session_mode(session_id) != SessionMode::Code {
            return Ok(Vec::new());
        }
        let changed = self.session_store.task_touched_paths(session_id, task_id)?;
        if changed.is_empty() {
            return Ok(Vec::new());
        }
        let commands = self.session_store.commands_by_hash(session_id)?;
        let state = self.chain_verification(session_id, task_id)?;
        let file_hashes = hash_existing_files(repository_root, &changed);
        let generation = plan.mutation_generation();
        let mut checks = Vec::new();
        for (_, blocking) in blocked_steps(&plan, &commands) {
            for (check, _) in blocking {
                let is_known = state
                    .checks
                    .get(&check)
                    .is_some_and(|run| !run.is_stale(&file_hashes, generation));
                if !is_known && !checks.contains(&check) {
                    checks.push(check);
                }
            }
        }
        Ok(checks)
    }

    /// Closes the blocked steps whose failed checks the verification answered:
    /// they pass now, or they failed the same way before the task. Then the next
    /// step begins, as after any finished step.
    pub(super) fn settle_blocked_steps(
        &self,
        session: &Session,
        task: &Task,
        file_hashes: &BTreeMap<String, String>,
    ) -> Result<()> {
        let Some(mut plan) = self.session_store.read_task_plan(&session.id, &task.id)? else {
            return Ok(());
        };
        let commands = self.session_store.commands_by_hash(&session.id)?;
        let state = self.chain_verification(&session.id, &task.id)?;
        let generation = plan.mutation_generation();
        let answer = |check: &CheckId, hash: &str| {
            let run = state
                .checks
                .get(check)
                .filter(|run| !run.is_stale(file_hashes, generation))?;
            if let CheckOutcome::Ran { marker_id, .. } = &run.outcome
                && run.outcome.is_passed()
            {
                return Some(Evidence::CommandExit {
                    marker_id: marker_id.clone(),
                    exit_code: Some(0),
                    purpose: CommandPurpose::Check,
                    command_hash: Some(hash.to_string()),
                    working_directory: check.working_directory.clone(),
                });
            }
            crate::completion::accepted_pre_existing_failure(check, &state).map(|_| {
                Evidence::FailedBeforeTask {
                    command_hash: hash.to_string(),
                }
            })
        };
        let settled: Vec<(usize, Vec<Evidence>)> = blocked_steps(&plan, &commands)
            .into_iter()
            .filter_map(|(index, blocking)| {
                let evidence: Option<Vec<Evidence>> = blocking
                    .iter()
                    .map(|(check, hash)| answer(check, hash))
                    .collect();
                Some((index, evidence?))
            })
            .collect();
        if settled.is_empty() {
            return Ok(());
        }
        let now = now_millis();
        for (index, evidence) in settled {
            let step = &mut plan.steps[index];
            step.evidence.extend(evidence);
            step.status = status_from_evidence(&step.evidence, step.check.as_ref());
            step.completed_at_ms = Some(now);
            self.session_store.update_plan_step(task, step)?;
        }
        let is_held = plan
            .steps
            .iter()
            .filter(|step| !step.id.starts_with("verify_"))
            .any(|step| matches!(step.status, StepStatus::InProgress | StepStatus::Blocked));
        if !is_held
            && let Some(next) = plan
                .steps
                .iter_mut()
                .find(|step| step.status == StepStatus::Pending)
        {
            next.status = StepStatus::InProgress;
            next.started_at_ms = Some(now);
            self.session_store.update_plan_step(task, next)?;
        }
        Ok(())
    }

    /// Whether a task whose required checks are all up to date still has
    /// something to verify: no check is required at all, which the report has
    /// to say, or a changed page wants a look in the browser.
    pub(super) fn verifies_without_a_required_check(
        &self,
        repository_root: &Path,
        session: &Session,
        task: &Task,
    ) -> Result<bool> {
        if self
            .completion_gate(repository_root)
            .requires_no_check(&session.id, &task.id)?
        {
            return Ok(true);
        }
        let changed = self
            .session_store
            .task_touched_paths(&session.id, &task.id)?;
        Ok(self
            .browser_check(&session.id, session, task, &changed)?
            .is_some())
    }

    /// The verification that covers everything the task changed.
    pub(super) fn record_checks_at_the_end_due(
        &self,
        session_id: &str,
        task_id: &str,
        checks: Vec<CheckId>,
    ) -> Result<()> {
        // Without checks, paths would read as the effect of a command.
        let paths = if checks.is_empty() {
            Vec::new()
        } else {
            self.session_store.task_touched_paths(session_id, task_id)?
        };
        self.session_store.append_verification_event(
            session_id,
            &VerificationEvent::Due {
                task_id: task_id.to_string(),
                patch_id: String::new(),
                paths,
                checks,
            },
        )
    }

    /// A checkpoint for a task that Damaian started to check, repair or go on,
    /// so that its changes can be written at once too (requirement 14). With
    /// **Review after each patch** on it is not needed, and nothing changes.
    pub(super) fn take_checkpoint_for_own_task(
        &self,
        repository_root: &Path,
        session: &Session,
        task: &Task,
    ) -> Result<()> {
        if matches!(self.review_after_each_patch(), Ok(false)) {
            let position = self.session_store.latest_event_seq(&session.id)?;
            self.take_turn_checkpoint(
                repository_root,
                session,
                task,
                &task.user_prompt,
                position,
                None,
            );
        }
        Ok(())
    }

    fn current_map(&self, repository_root: &Path) -> Result<RepositoryMap> {
        let index = crate::index_cache::IndexCache::get_or_build(&self.indexer, repository_root)?;
        let (map, _) = RepositoryMapStore::new(&self.config.data_dir, self.audit_log.clone())
            .load_or_build(&index, self.validation_orchestrator.command_policy())?;
        Ok(map)
    }

    fn chain_verification(&self, session_id: &str, task_id: &str) -> Result<VerificationState> {
        let chain = self
            .session_store
            .task_continuation_chain(session_id, task_id)?;
        let ids: Vec<&str> = chain.iter().map(String::as_str).collect();
        Ok(fold_verification(
            self.session_store
                .read_verification_events(session_id, &ids)?
                .iter(),
        ))
    }
}

/// The blocked steps of the task's own that only failed checks block, by their
/// place in the plan, each check with the hash its evidence has. A step is left
/// out when something else blocks it too: a check that did not finish, or a
/// command whose text the log no longer has.
fn blocked_steps(
    plan: &TaskPlan,
    commands: &HashMap<String, String>,
) -> Vec<(usize, Vec<(CheckId, String)>)> {
    plan.steps
        .iter()
        .enumerate()
        .filter(|(_, step)| step.status == StepStatus::Blocked && !step.id.starts_with("verify_"))
        .filter_map(|(index, step)| {
            let blocking = crate::plan::blocking_evidence(&step.evidence, step.check.as_ref());
            let checks: Option<Vec<(CheckId, String)>> = blocking
                .into_iter()
                .map(|evidence| match evidence {
                    Evidence::CommandExit {
                        command_hash: Some(hash),
                        exit_code: Some(_),
                        working_directory,
                        ..
                    } => {
                        let command = commands.get(hash)?;
                        Some((
                            CheckId::new(working_directory.as_str(), command.as_str()),
                            hash.clone(),
                        ))
                    }
                    _ => None,
                })
                .collect();
            checks
                .filter(|checks| !checks.is_empty())
                .map(|checks| (index, checks))
        })
        .collect()
}
