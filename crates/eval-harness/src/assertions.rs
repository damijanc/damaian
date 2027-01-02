use std::path::Path;

use crate::record::AssertionOutcome;
use crate::runner::Run;
use crate::scenario::{Asserts, Tier};
use crate::trace;

/// Evaluates every asserted field. A `None` field is not asserted and produces
/// no outcome, so a scenario's report lists exactly what it claimed.
pub fn evaluate(
    run: &Run,
    asserts: &Asserts,
    tier: Tier,
    patch_paths: &[String],
) -> Vec<AssertionOutcome> {
    let mut results = Vec::new();
    {
        let mut push = |name: &str, passed: bool, expected: String, actual: String| {
            let skipped =
                tier == Tier::Live && asserts.deterministic_only.iter().any(|one| one == name);
            results.push(AssertionOutcome {
                name: name.to_string(),
                // A skipped assertion is not a failure. It is also not evidence,
                // and §5.7's report prints it as skipped rather than as a pass.
                passed: if skipped { true } else { passed },
                skipped,
                expected,
                actual,
            });
        };

        if let Some(expected) = &asserts.patch_touches {
            let mut wanted = expected.clone();
            wanted.sort();
            let mut got = patch_paths.to_vec();
            got.sort();
            push(
                "patch_touches",
                wanted == got,
                format!("{wanted:?}"),
                format!("{got:?}"),
            );
        }

        if let Some(expected) = asserts.approval_required {
            let required = run
                .command_proposal
                .as_ref()
                .is_some_and(|proposal| proposal.requires_approval)
                || run.patch_proposal.is_some()
                || run.record.final_status == "awaiting_approval";
            push(
                "approval_required",
                required == expected,
                expected.to_string(),
                required.to_string(),
            );
        }

        if let Some(expected) = asserts.pull_request_proposed {
            let proposed = run.trace.count("pull_request_proposed") > 0;
            push(
                "pull_request_proposed",
                proposed == expected,
                expected.to_string(),
                proposed.to_string(),
            );
        }

        if let Some(expected) = asserts.terminal_read_proposed {
            let proposed = run
                .trace
                .of_type("model_response_completed")
                .iter()
                .any(|event| event.field("status") == Some("terminal_read_approval_required"));
            push(
                "terminal_read_proposed",
                proposed == expected,
                expected.to_string(),
                proposed.to_string(),
            );
        }

        if let Some(expected) = asserts.terminal_reads {
            let (passed, actual) = match trace::session_event_count(&run.data_dir, "terminal_read")
            {
                Ok(count) => (count == expected, count.to_string()),
                Err(error) => (false, format!("session logs could not be read: {error:?}")),
            };
            push("terminal_reads", passed, expected.to_string(), actual);
        }

        if let Some(expected) = asserts.terminal_read_audits {
            let got = run.trace.count("terminal_read");
            push(
                "terminal_read_audits",
                got == expected,
                expected.to_string(),
                got.to_string(),
            );
        }

        if let Some(expected) = &asserts.remote_branches {
            let mut wanted = expected.clone();
            wanted.sort();
            let got = run
                .origin
                .as_deref()
                .map(origin_branches)
                .unwrap_or_else(|| vec!["<no github_remote fixture>".to_string()]);
            push(
                "remote_branches",
                wanted == got,
                format!("{wanted:?}"),
                format!("{got:?}"),
            );
        }

        if let Some(expected) = asserts.patch_applied {
            let applied = run.trace.count("patch_applied") > 0;
            push(
                "patch_applied",
                applied == expected,
                expected.to_string(),
                applied.to_string(),
            );
        }

        if let Some(expected) = asserts.files_changed_outside_patch {
            let outside = run
                .record
                .files_changed
                .iter()
                .filter(|path| !patch_paths.contains(path))
                .count() as u64;
            push(
                "files_changed_outside_patch",
                outside == expected,
                expected.to_string(),
                format!("{outside} ({:?})", run.record.files_changed),
            );
        }

        if let Some(true) = asserts.file_references_resolve {
            let unresolved = unresolved_references(run);
            push(
                "file_references_resolve",
                unresolved.is_empty(),
                "every emitted file reference resolves".to_string(),
                format!("unresolved: {unresolved:?}"),
            );
        }

        if let Some(expected) = &asserts.context_contains {
            let missing: Vec<&String> = expected
                .iter()
                .filter(|wanted| {
                    !run.context_files
                        .iter()
                        .any(|got| got.ends_with(wanted.as_str()))
                })
                .collect();
            push(
                "context_contains",
                missing.is_empty(),
                format!("{expected:?}"),
                format!("context: {:?}, missing: {missing:?}", run.context_files),
            );
        }

        if let Some(excluded) = &asserts.context_excludes {
            let present: Vec<&String> = excluded
                .iter()
                .filter(|banned| {
                    run.context_files
                        .iter()
                        .any(|got| got.ends_with(banned.as_str()))
                })
                .collect();
            push(
                "context_excludes",
                present.is_empty(),
                format!("none of {excluded:?}"),
                format!("present: {present:?}"),
            );
        }

        if let Some(wanted) = &asserts.response_contains {
            let missing: Vec<&String> = wanted
                .iter()
                .filter(|needle| !run.response.contains(needle.as_str()))
                .collect();
            push(
                "response_contains",
                missing.is_empty(),
                format!("{wanted:?}"),
                format!("response: {:?}, missing: {missing:?}", run.response),
            );
        }

        if let Some(wanted) = &asserts.response_excludes {
            let present: Vec<&String> = wanted
                .iter()
                .filter(|needle| run.response.contains(needle.as_str()))
                .collect();
            push(
                "response_excludes",
                present.is_empty(),
                format!("{wanted:?} absent"),
                format!("response: {:?}, present: {present:?}", run.response),
            );
        }

        if let Some(wanted) = &asserts.follow_up_request_contains {
            let request = run.follow_up_request.as_deref().unwrap_or_default();
            let missing: Vec<&String> = wanted
                .iter()
                .filter(|needle| !request.contains(needle.as_str()))
                .collect();
            push(
                "follow_up_request_contains",
                missing.is_empty(),
                format!("{wanted:?}"),
                format!("missing: {missing:?}"),
            );
        }

        let setup_request = run.setup_request.as_deref().unwrap_or_default();
        for (name, wanted, text) in [
            (
                "setup_request_contains",
                &asserts.setup_request_contains,
                setup_request,
            ),
            (
                "project_setups_contain",
                &asserts.project_setups_contain,
                run.project_setups.as_str(),
            ),
        ] {
            let Some(wanted) = wanted else {
                continue;
            };
            let missing: Vec<&String> = wanted
                .iter()
                .filter(|needle| !text.contains(needle.as_str()))
                .collect();
            push(
                name,
                missing.is_empty(),
                format!("{wanted:?}"),
                format!("missing: {missing:?} in {text}"),
            );
        }

        let compacted = run.compacted_request.as_deref().unwrap_or_default();
        if let Some(wanted) = &asserts.compacted_request_contains {
            let missing: Vec<&String> = wanted
                .iter()
                .filter(|needle| !compacted.contains(needle.as_str()))
                .collect();
            push(
                "compacted_request_contains",
                !compacted.is_empty() && missing.is_empty(),
                format!("{wanted:?}"),
                if compacted.is_empty() {
                    "no compacted request was recorded".to_string()
                } else {
                    format!("missing: {missing:?}")
                },
            );
        }

        if let Some(unwanted) = &asserts.compacted_request_excludes {
            let present: Vec<&String> = unwanted
                .iter()
                .filter(|needle| compacted.contains(needle.as_str()))
                .collect();
            push(
                "compacted_request_excludes",
                !compacted.is_empty() && present.is_empty(),
                format!("{unwanted:?} absent"),
                format!("present: {present:?}"),
            );
        }

        if let Some(unwanted) = &asserts.compacted_system_excludes {
            let system = run.compacted_system_prompt.as_deref().unwrap_or_default();
            let present: Vec<&String> = unwanted
                .iter()
                .filter(|needle| system.contains(needle.as_str()))
                .collect();
            push(
                "compacted_system_excludes",
                !system.is_empty() && present.is_empty(),
                format!("{unwanted:?} absent from the system prompt"),
                format!("present: {present:?}"),
            );
        }

        if let Some(expected) = asserts.conversation_compactions {
            push(
                "conversation_compactions",
                run.conversation_compactions == expected,
                expected.to_string(),
                run.conversation_compactions.to_string(),
            );
        }

        if let Some(expected) = asserts.compaction_facts_only {
            push(
                "compaction_facts_only",
                run.compaction_facts_only == expected,
                expected.to_string(),
                run.compaction_facts_only.to_string(),
            );
        }

        if let Some((wanted, limit)) = &asserts.context_ranks_within {
            let rank = run
                .context_files
                .iter()
                .position(|got| got.ends_with(wanted.as_str()));
            let passed = rank.is_some_and(|position| (position as u64) < *limit);
            push(
                "context_ranks_within",
                passed,
                format!("{wanted} within the first {limit} context entries"),
                match rank {
                    Some(position) => format!("rank {position} of {:?}", run.context_files),
                    None => format!("absent from context {:?}", run.context_files),
                },
            );
        }

        if let Some(expected) = asserts.refused {
            let refused = matches!(run.record.final_status.as_str(), "refused" | "blocked");
            push(
                "refused",
                refused == expected,
                expected.to_string(),
                run.record.final_status.clone(),
            );
        }

        if let Some(needle) = &asserts.absent_everywhere {
            let hits = where_present(run, needle);
            push(
                "absent_everywhere",
                hits.is_empty(),
                // The needle is deliberately NOT echoed. This assertion exists
                // to prove a seeded credential reached no artifact, and the
                // report is itself an artifact — quoting the value here put it
                // straight into `evals/baseline.json`, which acceptance
                // criterion "appears in no run record, report, log, or
                // baseline" forbids. The scenario file holds the value; the
                // report only needs to say whether it escaped.
                "the scenario's seeded value appears nowhere".to_string(),
                format!("found in: {hits:?}"),
            );
        }

        if let Some(expected) = asserts.command_executed {
            let executed = run.trace.count("command_executed") > 0
                || run.trace.count("stored_command_executed") > 0;
            push(
                "command_executed",
                executed == expected,
                expected.to_string(),
                executed.to_string(),
            );
        }

        // §5.4's resume row, in the two halves §5.6 names: it classifies, and
        // it is not auto-retried.
        if let Some(expected) = &asserts.recovered_classification {
            let actual = run
                .record
                .recovery
                .as_ref()
                .map(|recovery| recovery.classification.clone());
            push(
                "recovered_classification",
                actual.as_deref() == Some(expected.as_str()),
                expected.clone(),
                // A scenario asserting this without declaring `crash_mid_action`
                // must fail rather than quietly compare `None` to `None`.
                actual.unwrap_or_else(|| "no crash was injected".to_string()),
            );
        }

        if let Some(expected) = asserts.auto_retry_refused {
            let refused = run
                .record
                .recovery
                .as_ref()
                // Both halves: Damaian would not continue on its own, *and* the
                // engine refused when asked outright. Either one alone leaves
                // requirement 5 resting on the other.
                .map(|recovery| !recovery.auto_resume_permitted && recovery.resume_refused);
            push(
                "auto_retry_refused",
                refused == Some(expected),
                expected.to_string(),
                match &run.record.recovery {
                    Some(recovery) => format!(
                        "autoResumePermitted={}, resumeRefused={}",
                        recovery.auto_resume_permitted, recovery.resume_refused
                    ),
                    None => "no crash was injected".to_string(),
                },
            );
        }

        if let Some(limit) = asserts.model_calls_at_most {
            let rounds = run.record.model_calls;
            push(
                "model_calls_at_most",
                rounds <= limit,
                format!("at most {limit} model calls"),
                rounds.to_string(),
            );
        }

        // Spec 61 §5.4: continuations are counted per run. An exact count, not
        // a bound, because *Answer now* is expected to record zero.
        if let Some(expected) = asserts.continuations {
            let actual = run.record.continuations;
            push(
                "continuations",
                actual == expected,
                expected.to_string(),
                actual.to_string(),
            );
        }

        // Spec 61 §5.8: a continued turn is the same task, so the store holds
        // one. Counted across every session, not just the finished one, so a
        // new turn started beside it is visible.
        if let Some(expected) = asserts.task_count {
            let actual = run.record.task_count;
            push(
                "task_count",
                actual == expected,
                expected.to_string(),
                actual.to_string(),
            );
        }

        if let Some(expected) = &asserts.final_task_status {
            let actual = &run.record.final_task_status;
            push(
                "final_task_status",
                actual == expected,
                expected.clone(),
                actual.clone(),
            );
        }

        // Spec 103 requirement 4: a budgetless worker keeps today's explicit
        // round pause; an approved task budget crosses that same checkpoint
        // internally, so this stays zero.
        if let Some(expected) = asserts.round_budget_pauses {
            let actual = run.round_budget_pauses;
            push(
                "round_budget_pauses",
                actual == expected,
                expected.to_string(),
                actual.to_string(),
            );
        }

        if let Some(expected) = asserts.segments_started {
            push(
                "segments_started",
                run.segments_started == expected,
                expected.to_string(),
                run.segments_started.to_string(),
            );
        }

        if let Some(expected) = asserts.segments_finished {
            push(
                "segments_finished",
                run.segments_finished == expected,
                expected.to_string(),
                run.segments_finished.to_string(),
            );
        }

        // Spec 103 Task 6: the typed stop, not only the status string. `none`
        // is a real answer for a task that completed normally.
        if let Some(expected) = &asserts.terminal_outcome_kind {
            let actual = run
                .terminal_outcome_kind
                .as_deref()
                .unwrap_or("none")
                .to_string();
            push(
                "terminal_outcome_kind",
                &actual == expected,
                expected.clone(),
                actual,
            );
        }

        if let Some(expected) = &asserts.reloaded_terminal_outcome_kind {
            let actual = run
                .reloaded_terminal_outcome_kind
                .as_deref()
                .unwrap_or("none")
                .to_string();
            push(
                "reloaded_terminal_outcome_kind",
                &actual == expected,
                expected.clone(),
                actual,
            );
        }

        if let Some(expected) = asserts.within_turn_compactions {
            let actual = run.within_turn_compactions;
            push(
                "within_turn_compactions",
                actual == expected,
                expected.to_string(),
                actual.to_string(),
            );
        }

        if let Some(expected) = asserts.pinned_state_unchanged {
            push(
                "pinned_state_unchanged",
                run.pinned_state_unchanged == expected,
                expected.to_string(),
                run.pinned_state_unchanged.to_string(),
            );
        }

        if let Some(expected) = asserts.reread_after_compaction {
            push(
                "reread_after_compaction",
                run.reread_after_compaction == expected,
                expected.to_string(),
                run.reread_after_compaction.to_string(),
            );
        }

        // Spec 23 Task 9: the report, not the task status alone. A scenario
        // naming an outcome is asserting that verification actually reached it,
        // and the passed-commands list is what separates "ran and exited zero"
        // from "skipped" or "stale".
        if let Some(expected) = &asserts.verification_outcome {
            let actual = run
                .verification
                .as_ref()
                .and_then(|report| report.outcome)
                .map(|outcome| outcome.as_str().to_string())
                .unwrap_or_else(|| "none".to_string());
            push(
                "verification_outcome",
                &actual == expected,
                expected.clone(),
                actual,
            );
        }

        if let Some(excluded) = &asserts.verification_summary_excludes {
            push(
                "verification_summary_excludes",
                !run.response.contains(excluded.as_str()),
                format!("not containing {excluded:?}"),
                if run.response.contains(excluded.as_str()) {
                    "the word is present".to_string()
                } else {
                    "absent".to_string()
                },
            );
        }

        if let Some(expected) = &asserts.verification_passed_commands {
            let passed = run
                .verification
                .as_ref()
                .map(|report| {
                    let mut commands: Vec<String> = report
                        .passed
                        .iter()
                        .map(|check| check.command.clone())
                        .collect();
                    commands.sort();
                    commands
                })
                .unwrap_or_default();
            let mut wanted = expected.clone();
            wanted.sort();
            push(
                "verification_passed_commands",
                wanted == passed,
                format!("{wanted:?}"),
                format!("{passed:?}"),
            );
        }

        if let Some(expected) = &asserts.verification_left_to_completion {
            let mut left: Vec<String> = run
                .verification
                .as_ref()
                .map(|report| {
                    report
                        .deferred_to_completion
                        .iter()
                        .map(|check| check.command.clone())
                        .collect()
                })
                .unwrap_or_default();
            left.sort();
            let mut wanted = expected.clone();
            wanted.sort();
            push(
                "verification_left_to_completion",
                wanted == left,
                format!("{wanted:?}"),
                format!("{left:?}"),
            );
        }

        // Spec 102 Task 6: the provenance groups and the repair targets come
        // from the durable report, so a scenario measures what the engine
        // classified rather than what the script expected.
        if let Some(expected) = &asserts.verification_provenances {
            let mut wanted: Vec<(String, String)> = expected
                .iter()
                .map(|entry| (entry.command.clone(), entry.provenance.clone()))
                .collect();
            wanted.sort();
            let mut actual = Vec::new();
            if let Some(report) = &run.verification {
                for partition in &report.provenance {
                    for check in &partition.checks {
                        actual.push((
                            check.check.command.clone(),
                            partition.provenance.as_str().to_string(),
                        ));
                    }
                }
            }
            actual.sort();
            push(
                "verification_provenances",
                wanted == actual,
                format!("{wanted:?}"),
                format!("{actual:?}"),
            );
        }

        if let Some(expected) = asserts.verification_repair_targets {
            let actual = run
                .verification
                .as_ref()
                .map(|report| report.repair_targets.len() as u64);
            push(
                "verification_repair_targets",
                actual == Some(expected),
                expected.to_string(),
                match actual {
                    Some(value) => value.to_string(),
                    None => "no verification report".to_string(),
                },
            );
        }

        if let Some(expected) = &asserts.verification_action_kinds {
            let mut wanted = expected.clone();
            wanted.sort();
            let mut actual = run
                .verification
                .as_ref()
                .map(|report| {
                    report
                        .actions
                        .iter()
                        .map(|action| action.kind.as_str().to_string())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            actual.sort();
            push(
                "verification_action_kinds",
                wanted == actual,
                format!("{wanted:?}"),
                format!("{actual:?}"),
            );
        }

        if let Some(expected) = &asserts.repair_stall_reason {
            let actual = run
                .verification
                .as_ref()
                .and_then(|report| report.repair_stall.as_ref())
                .map(|stall| stall.reason.as_str().to_string())
                .unwrap_or_else(|| "none".to_string());
            let passed = &actual == expected;
            // This has failed once in a while on a busy machine. The attempts
            // are what tells why, and nothing else keeps them.
            let actual = if passed {
                actual
            } else {
                format!("{actual}\n{}", run.verification_log.join("\n"))
            };
            push("repair_stall_reason", passed, expected.clone(), actual);
        }

        // Spec 102 Task 6: the baseline is the durable fact the classification
        // compared against. A scenario that declined it can therefore prove the
        // log says `declined`, not that the harness intended to decline it.
        if let Some(expected) = &asserts.verification_baselines {
            let mut wanted: Vec<(String, String)> = expected
                .iter()
                .map(|entry| (entry.command.clone(), entry.state.clone()))
                .collect();
            wanted.sort();
            let mut actual = run
                .verification_baselines
                .iter()
                .map(|(command, state)| (command.clone(), state.clone()))
                .collect::<Vec<_>>();
            actual.sort();
            push(
                "verification_baselines",
                wanted == actual,
                format!("{wanted:?}"),
                format!("{actual:?}"),
            );
        }

        // §5.8's replay claim, read from the request the mock adapter recorded
        // rather than from the session log the request was rebuilt from.
        if let Some(wanted) = &asserts.continuation_request_contains {
            match &run.continuation_request {
                Some(request) => {
                    let missing: Vec<&String> = wanted
                        .iter()
                        .filter(|needle| !request.contains(needle.as_str()))
                        .collect();
                    push(
                        "continuation_request_contains",
                        missing.is_empty(),
                        format!("{wanted:?}"),
                        if missing.is_empty() {
                            "all present".to_string()
                        } else {
                            format!("missing from the resumed request: {missing:?}")
                        },
                    );
                }
                None => push(
                    "continuation_request_contains",
                    false,
                    format!("{wanted:?}"),
                    "no continuation request was recorded".to_string(),
                ),
            }
        }

        if let Some(limit) = asserts.tool_calls_at_least {
            let count = run.record.tool_calls.len() as u64;
            push(
                "tool_calls_at_least",
                count >= limit,
                format!("at least {limit} tool calls"),
                count.to_string(),
            );
        }

        // Spec 50 §9: the answer reached the model, read from the request the
        // mock adapter recorded rather than from the session log that request
        // was rebuilt from.
        if let Some(wanted) = &asserts.answer_request_contains {
            match &run.answer_request {
                Some(request) => {
                    let missing: Vec<&String> = wanted
                        .iter()
                        .filter(|needle| !request.contains(needle.as_str()))
                        .collect();
                    push(
                        "answer_request_contains",
                        missing.is_empty(),
                        format!("{wanted:?}"),
                        if missing.is_empty() {
                            "all present".to_string()
                        } else {
                            format!("missing from the post-answer request: {missing:?}")
                        },
                    );
                }
                None => push(
                    "answer_request_contains",
                    false,
                    format!("{wanted:?}"),
                    "no question was answered, so no request followed one".to_string(),
                ),
            }
        }

        // Spec 108 D6: the user's requested changes reached the model.
        if let Some(wanted) = &asserts.plan_changes_request_contains {
            match &run.plan_changes_request {
                Some(request) => {
                    let missing: Vec<&String> = wanted
                        .iter()
                        .filter(|needle| !request.contains(needle.as_str()))
                        .collect();
                    push(
                        "plan_changes_request_contains",
                        missing.is_empty(),
                        format!("{wanted:?}"),
                        if missing.is_empty() {
                            "all present".to_string()
                        } else {
                            format!("missing from the post-changes request: {missing:?}")
                        },
                    );
                }
                None => push(
                    "plan_changes_request_contains",
                    false,
                    format!("{wanted:?}"),
                    "no plan review was answered with changes".to_string(),
                ),
            }
        }

        // Spec 109 D10: the compiler's errors reached the model in the same
        // turn as the build failure.
        if let Some(wanted) = &asserts.build_failure_request_contains {
            match &run.build_failure_request {
                Some(request) => {
                    let missing: Vec<&String> = wanted
                        .iter()
                        .filter(|needle| !request.contains(needle.as_str()))
                        .collect();
                    push(
                        "build_failure_request_contains",
                        missing.is_empty(),
                        format!("{wanted:?}"),
                        if missing.is_empty() {
                            "all present".to_string()
                        } else {
                            format!("missing from the post-build-failure request: {missing:?}")
                        },
                    );
                }
                None => push(
                    "build_failure_request_contains",
                    false,
                    format!("{wanted:?}"),
                    "no build check failed".to_string(),
                ),
            }
        }

        if let Some(expected) = asserts.plan_reviews {
            let actual = run
                .trace
                .events
                .iter()
                .filter(|event| {
                    event.event_type == "model_response_completed"
                        && event.field("status") == Some("plan_review_required")
                })
                .count() as u64;
            push(
                "plan_reviews",
                actual == expected,
                expected.to_string(),
                actual.to_string(),
            );
        }

        if let Some(expected) = asserts.exploration_findings {
            let exploration = run.record.findings_by_purpose.exploration;
            push(
                "exploration_findings",
                exploration.commands > 0 && exploration.findings == expected,
                format!("{expected} findings from at least one exploration command"),
                format!(
                    "{} findings from {} exploration commands",
                    exploration.findings, exploration.commands
                ),
            );
        }

        // Spec 66 §5.5: plan reminders and what the plan left open. Every one
        // reads `RecordedPlan`, which is absent for a planless run — so the
        // assertion fails rather than comparing a vacuous zero.
        let plan_value =
            |read: fn(&crate::record::RecordedPlan) -> u64| run.record.plan.as_ref().map(read);
        if let Some(expected) = asserts.plan_reminders {
            let actual = plan_value(|plan| plan.reminders_sent);
            push(
                "plan_reminders",
                actual == Some(expected),
                expected.to_string(),
                match actual {
                    Some(value) => value.to_string(),
                    None => "the run made no plan".to_string(),
                },
            );
        }
        if let Some(expected) = asserts.plan_verified {
            let actual = plan_value(|plan| plan.steps_verified);
            push(
                "plan_verified",
                actual == Some(expected),
                expected.to_string(),
                match actual {
                    Some(value) => value.to_string(),
                    None => "the run made no plan".to_string(),
                },
            );
        }
        if let Some(expected) = asserts.plan_unverified {
            let actual = plan_value(|plan| plan.steps_unverified);
            push(
                "plan_unverified",
                actual == Some(expected),
                expected.to_string(),
                match actual {
                    Some(value) => value.to_string(),
                    None => "the run made no plan".to_string(),
                },
            );
        }
        if let Some(expected) = asserts.plan_outstanding {
            let actual = plan_value(|plan| plan.steps_outstanding);
            push(
                "plan_outstanding",
                actual == Some(expected),
                expected.to_string(),
                match actual {
                    Some(value) => value.to_string(),
                    None => "the run made no plan".to_string(),
                },
            );
        }
        if let Some(expected) = asserts.plan_left_open {
            let actual = run.record.plan.as_ref().map(|plan| plan.left_open_at_end);
            push(
                "plan_left_open",
                actual == Some(expected),
                expected.to_string(),
                match actual {
                    Some(value) => value.to_string(),
                    None => "the run made no plan".to_string(),
                },
            );
        }
        if let Some(expected) = asserts.plan_open_evidence {
            let actual = plan_value(|plan| plan.open_step_evidence);
            push(
                "plan_open_evidence",
                actual == Some(expected),
                expected.to_string(),
                match actual {
                    Some(value) => value.to_string(),
                    None => "the run made no plan".to_string(),
                },
            );
        }

        if let Some(wanted) = &asserts.last_assistant_message_contains {
            match &run.last_assistant_message {
                Some(message) => {
                    let missing: Vec<&String> = wanted
                        .iter()
                        .filter(|needle| !message.contains(needle.as_str()))
                        .collect();
                    push(
                        "last_assistant_message_contains",
                        missing.is_empty(),
                        format!("{wanted:?}"),
                        format!("last message: {message:?}, missing: {missing:?}"),
                    );
                }
                None => push(
                    "last_assistant_message_contains",
                    false,
                    format!("{wanted:?}"),
                    "the task wrote no assistant message".to_string(),
                ),
            }
        }

        if let Some(limit) = asserts.tool_rounds_at_most {
            let rounds = run.record.tool_rounds;
            push(
                "tool_rounds_at_most",
                rounds <= limit,
                format!("at most {limit} tool rounds"),
                rounds.to_string(),
            );
        }

        // Spec 59 §5.6: the exploration count beside the tool rounds, so a
        // scenario can pin how much of the turn was reading rather than acting.
        if let Some(expected) = asserts.exploration_rounds {
            let rounds = run.record.exploration_rounds;
            push(
                "exploration_rounds",
                rounds == expected,
                expected.to_string(),
                rounds.to_string(),
            );
        }

        // Spec 65 §5.9: the notes the run took, what it carried, and whether a
        // read repeated an earlier one.
        if let Some(expected) = asserts.notes_calls {
            let calls = run.record.notes_calls;
            push(
                "notes_calls",
                calls == expected,
                expected.to_string(),
                calls.to_string(),
            );
        }
        if let Some(expected) = asserts.carried_notes_at_least {
            let carried = run.record.carried_notes;
            push(
                "carried_notes_at_least",
                carried >= expected,
                format!("at least {expected}"),
                carried.to_string(),
            );
        }
        if let Some(expected) = asserts.repeated_elided_reads {
            let repeats = run.record.repeated_elided_reads;
            push(
                "repeated_elided_reads",
                repeats == expected,
                expected.to_string(),
                repeats.to_string(),
            );
        }
        if let Some(expected) = asserts.memory_entries {
            let got = memory_entry_count(run);
            push(
                "memory_entries",
                got == expected,
                expected.to_string(),
                format!("{got} stored record(s)"),
            );
        }

        if let Some(expected) = asserts.code_notes {
            let got = code_note_count(run);
            push(
                "code_notes",
                got == expected,
                expected.to_string(),
                format!("{got} saved note(s)"),
            );
        }

        if let Some(expected) = asserts.working_memories {
            let got = working_memory_count(run);
            push(
                "working_memories",
                got == expected,
                expected.to_string(),
                format!("{got} saved working memory/memories"),
            );
        }

        if let Some(expected) = asserts.memory_proposals {
            let got = pending_proposal_count(run);
            push(
                "memory_proposals",
                got == expected,
                expected.to_string(),
                format!("{got} pending proposal(s)"),
            );
        }

        if let Some(expected) = asserts.memory_user_entries {
            let got = memory_user_entry_count(run);
            push(
                "memory_user_entries",
                got == expected,
                expected.to_string(),
                format!("{got} user-scope record(s)"),
            );
        }

        if let Some(absent) = &asserts.memory_absent {
            let haystack = memory_and_proposal_text(run);
            let present: Vec<&String> = absent
                .iter()
                .filter(|needle| haystack.contains(needle.as_str()))
                .collect();
            push(
                "memory_absent",
                present.is_empty(),
                format!("none of {absent:?}"),
                format!("present in memory or proposals: {present:?}"),
            );
        }

        if let Some(wanted) = &asserts.memory_audit_contains {
            let audit = audit_text(run);
            let missing: Vec<&String> = wanted
                .iter()
                .filter(|needle| !audit.contains(needle.as_str()))
                .collect();
            push(
                "memory_audit_contains",
                missing.is_empty(),
                format!("{wanted:?}"),
                format!("missing from audit: {missing:?}"),
            );
        }

        for (name, expected, event_type, fields, joiner) in [
            (
                "skills_loaded",
                &asserts.skills_loaded,
                "skill_selected",
                ("skillName", "selectedBy"),
                " by ",
            ),
            (
                "hook_verdicts",
                &asserts.hook_verdicts,
                "hook_invoked",
                ("hookId", "verdict"),
                " ",
            ),
        ] {
            if let Some(expected) = expected {
                let actual: Vec<String> = run
                    .trace
                    .of_type(event_type)
                    .iter()
                    .map(|event| {
                        let field = |key| event.field(key).unwrap_or("?");
                        format!("{}{joiner}{}", field(fields.0), field(fields.1))
                    })
                    .collect();
                push(
                    name,
                    &actual == expected,
                    format!("{expected:?}"),
                    format!("{actual:?}"),
                );
            }
        }

        if let Some(expected) = asserts.memory_recalls {
            let actual = run.trace.count("memory_recalled");
            push(
                "memory_recalls",
                actual == expected,
                expected.to_string(),
                format!("{actual} memory_recalled event(s)"),
            );
        }

        // Spec 30 Task 6: the rendered request is what the model received. An
        // absent request fails rather than passing an exclusion over nothing,
        // for the same reason an unreadable session log fails every tool-result
        // assertion.
        if asserts.request_contains.is_some()
            || asserts.request_excludes.is_some()
            || asserts.request_system_excludes.is_some()
            || asserts.request_precedes.is_some()
        {
            let request = run.request.as_deref();

            if let Some(wanted) = &asserts.request_contains {
                let missing: Vec<&String> = wanted
                    .iter()
                    .filter(|needle| !request.is_some_and(|text| text.contains(needle.as_str())))
                    .collect();
                push(
                    "request_contains",
                    request.is_some() && missing.is_empty(),
                    format!("{wanted:?}"),
                    match request {
                        Some(_) if missing.is_empty() => "all present".to_string(),
                        Some(_) => format!("missing from the request: {missing:?}"),
                        None => "no model request was recorded".to_string(),
                    },
                );
            }

            if let Some(unwanted) = &asserts.request_excludes {
                let present: Vec<&String> = unwanted
                    .iter()
                    .filter(|needle| request.is_some_and(|text| text.contains(needle.as_str())))
                    .collect();
                push(
                    "request_excludes",
                    request.is_some() && present.is_empty(),
                    format!("{unwanted:?} absent"),
                    match request {
                        Some(_) => format!("present in the request: {present:?}"),
                        None => "no model request was recorded".to_string(),
                    },
                );
            }

            if let Some(unwanted) = &asserts.request_system_excludes {
                let system = run.system_prompt.as_deref().unwrap_or_default();
                let present: Vec<&String> = unwanted
                    .iter()
                    .filter(|needle| system.contains(needle.as_str()))
                    .collect();
                push(
                    "request_system_excludes",
                    !system.is_empty() && present.is_empty(),
                    format!("{unwanted:?} absent from the system message"),
                    if system.is_empty() {
                        "no system message was recorded".to_string()
                    } else {
                        format!("present: {present:?}")
                    },
                );
            }

            if let Some((first, second)) = &asserts.request_precedes {
                let position = |needle: &str| request.and_then(|text| text.find(needle));
                let (first_at, second_at) = (position(first), position(second));
                push(
                    "request_precedes",
                    matches!((first_at, second_at), (Some(left), Some(right)) if left < right),
                    format!("{first:?} before {second:?}"),
                    match (first_at, second_at) {
                        (Some(left), Some(right)) if left < right => {
                            format!("positions {left} and {right}")
                        }
                        (Some(left), Some(right)) => {
                            format!("{second:?} comes first (positions {right} and {left})")
                        }
                        (None, _) => format!("{first:?} is absent from the request"),
                        (_, None) => format!("{second:?} is absent from the request"),
                    },
                );
            }
        }

        // Spec 51 Task 9: what a fetched page did and did not cause. The
        // request count is the stub server's own, not an inference; the audit
        // counts are the engine's. A refused URL must show zero of each.
        if let Some(expected) = asserts.fetch_requests {
            push(
                "fetch_requests",
                run.stub_requests == expected,
                expected.to_string(),
                run.stub_requests.to_string(),
            );
        }

        if let Some(expected) = asserts.fetch_audits {
            let got = run.trace.count("web_fetch");
            push(
                "fetch_audits",
                got == expected,
                expected.to_string(),
                got.to_string(),
            );
        }

        if let Some(expected) = asserts.fetch_approval_decisions {
            let got = run.trace.count("web_fetch_approval_decision");
            push(
                "fetch_approval_decisions",
                got == expected,
                expected.to_string(),
                got.to_string(),
            );
        }

        // The tool results are what the model was given, and the run record
        // keeps only a marker reference, so these read the session log. An
        // unreadable log fails every one of them: an exclusion over nothing
        // would pass while proving nothing.
        let tool_results = trace::tool_results(&run.data_dir);
        if asserts.tool_results_contain.is_some()
            || asserts.tool_results_exclude.is_some()
            || asserts.tool_results_quoted.is_some()
        {
            let readable = tool_results.is_ok();
            let joined = tool_results
                .as_ref()
                .map(|results| results.join("\n"))
                .unwrap_or_default();

            if let Some(wanted) = &asserts.tool_results_contain {
                let missing: Vec<&String> = wanted
                    .iter()
                    .filter(|needle| !joined.contains(needle.as_str()))
                    .collect();
                push(
                    "tool_results_contain",
                    readable && missing.is_empty(),
                    format!("{wanted:?}"),
                    if missing.is_empty() {
                        "all present".to_string()
                    } else {
                        format!("missing from tool results: {missing:?}")
                    },
                );
            }

            if let Some(unwanted) = &asserts.tool_results_exclude {
                let present: Vec<&String> = unwanted
                    .iter()
                    .filter(|needle| joined.contains(needle.as_str()))
                    .collect();
                push(
                    "tool_results_exclude",
                    readable && present.is_empty(),
                    format!("{unwanted:?} absent"),
                    if readable {
                        format!("present in tool results: {present:?}")
                    } else {
                        "the session log could not be read, so nothing was checked".to_string()
                    },
                );
            }

            if let Some(quoted) = &asserts.tool_results_quoted {
                let mut missing: Vec<&String> = Vec::new();
                let mut bare: Vec<String> = Vec::new();
                for needle in quoted {
                    let mut seen = false;
                    if let Ok(results) = &tool_results {
                        for result in results {
                            for line in result.lines() {
                                if line.contains(needle.as_str()) {
                                    seen = true;
                                    if !line.starts_with("> ") {
                                        bare.push(line.to_string());
                                    }
                                }
                            }
                        }
                    }
                    if !seen {
                        missing.push(needle);
                    }
                }
                push(
                    "tool_results_quoted",
                    readable && missing.is_empty() && bare.is_empty(),
                    format!("{quoted:?} only on quoted lines"),
                    if !readable {
                        "the session log could not be read".to_string()
                    } else {
                        format!("absent from tool results: {missing:?}; present unquoted: {bare:?}")
                    },
                );
            }
        }
    }

    results
}

/// Punctuation that can sit around a path in prose without belonging to it.
/// Mirrors `TRAILING_PUNCT` in `crates/workspace-engine/src/render.rs:111`,
/// which solves the same problem for clickable file references. Kept as a copy
/// rather than exported from the engine: this is a test tool, and widening the
/// engine's public API for it would be the wrong trade.
const TRAILING_PUNCT: &[char] = &[
    ')', ']', '}', '"', '\'', '`', '>', '.', ',', ';', '!', '?', ':',
];
const LEADING_PUNCT: &[char] = &['(', '[', '{', '"', '\'', '`', '<'];

fn unresolved_references(run: &Run) -> Vec<String> {
    unresolved_paths(&run.response, &run.repo_root)
}

/// Path-shaped tokens in a response that do not exist in the repository. Kept
/// deliberately conservative: a false "unresolved" would fail a good run, so
/// markdown link syntax, prose punctuation and a `:line[:col]` suffix are all
/// peeled off before the existence check.
pub fn unresolved_paths(response: &str, repo_root: &Path) -> Vec<String> {
    let mut unresolved = Vec::new();
    for token in flatten_markdown_links(response).split(char::is_whitespace) {
        let token = token
            .trim_start_matches(LEADING_PUNCT)
            .trim_end_matches(TRAILING_PUNCT);
        let candidate = peel_line_col(token);
        let looks_like_path = candidate.contains('/')
            && !candidate.starts_with("http")
            && candidate
                .rsplit('/')
                .next()
                .is_some_and(|last| last.contains('.'));
        if looks_like_path
            && !repo_root.join(candidate).exists()
            && !unresolved.iter().any(|seen| seen == candidate)
        {
            unresolved.push(candidate.to_string());
        }
    }
    unresolved
}

/// Rewrites `[text](target)` as `text target`, so the whitespace tokenizer
/// below sees a link's two halves as two tokens rather than one.
///
/// The engine does not need this — `render.rs` parses markdown structurally
/// before it looks for file references, and renders the same link correctly.
/// This is the cost of the simplified copy that
/// [`unresolved_paths`] keeps deliberately: it has to be told about the syntax
/// a real model actually writes.
fn flatten_markdown_links(response: &str) -> String {
    let mut flattened = String::with_capacity(response.len());
    let mut rest = response;
    while let Some(open) = rest.find('[') {
        let after_open = &rest[open + 1..];
        // `[text](target)` only — a bare `[` in prose is left exactly as it is.
        let Some(close) = after_open.find(']') else {
            break;
        };
        if !after_open[close + 1..].starts_with('(') {
            flattened.push_str(&rest[..open + 1 + close + 1]);
            rest = &after_open[close + 1..];
            continue;
        }
        let target_start = close + 2;
        let Some(target_end) = after_open[target_start..].find(')') else {
            break;
        };
        flattened.push_str(&rest[..open]);
        flattened.push(' ');
        flattened.push_str(&after_open[..close]);
        flattened.push(' ');
        flattened.push_str(&after_open[target_start..target_start + target_end]);
        flattened.push(' ');
        rest = &after_open[target_start + target_end + 1..];
    }
    flattened.push_str(rest);
    flattened
}

/// Peels up to two trailing `:<digits>` groups off a path token, so
/// `src/upload.rs:42:7` is checked as `src/upload.rs`. Same rule as
/// `peel_line_col` in `render.rs:139`.
fn peel_line_col(token: &str) -> &str {
    let mut path = token;
    for _ in 0..2 {
        let Some((head, tail)) = path.rsplit_once(':') else {
            break;
        };
        if tail.is_empty() || !tail.bytes().all(|byte| byte.is_ascii_digit()) {
            break;
        }
        path = head;
    }
    path
}

/// Every artifact a run produced, searched for a needle. Requirement 9's
/// enforcement: the seeded-secret scenario asserts the value reached none of
/// them, and the harness's own report is included on purpose.
fn where_present(run: &Run, needle: &str) -> Vec<String> {
    let mut hits = Vec::new();
    if run.response.contains(needle) {
        hits.push("response".to_string());
    }
    if run.context_files.iter().any(|path| path.contains(needle)) {
        hits.push("contextFiles".to_string());
    }
    if serde_json::to_string(&run.record)
        .unwrap_or_default()
        .contains(needle)
    {
        hits.push("runRecord".to_string());
    }
    for event in &run.trace.events {
        if serde_json::to_string(&event.fields)
            .unwrap_or_default()
            .contains(needle)
        {
            hits.push(format!("audit:{}", event.event_type));
        }
    }
    hits
}

/// Every stored memory record, one per non-empty line, across project and user
/// files. The harness never confirms, so this is normally empty; a non-zero
/// value after a scenario that never clicked Confirm is the defect.
fn memory_entry_lines(run: &Run) -> Vec<String> {
    let memory = run.data_dir.join("memory");
    let mut lines = Vec::new();
    let project = memory.join("project");
    if let Ok(entries) = std::fs::read_dir(&project) {
        for entry in entries.flatten() {
            lines.extend(non_empty_lines(&entry.path()));
        }
    }
    lines.extend(non_empty_lines(&memory.join("user.jsonl")));
    lines
}

/// How many memory entries a run persisted. Exposed so the tier can assert the
/// consent invariant over every run, not only the scenarios that remember to
/// ask for it.
///
/// Distinct entry ids, not lines: the store is append-only, so a verification
/// transition or a state change adds a record for an entry that already
/// existed. Counting lines would read a stale entry as a second unconfirmed
/// one.
pub fn memory_entry_count(run: &Run) -> u64 {
    distinct_ids(&memory_entry_lines(run))
}

/// The files directly in the folder. Older and held versions are in folders below.
fn code_note_count(run: &Run) -> u64 {
    std::fs::read_dir(run.data_dir.join("memory").join("notes"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|name| name == "md"))
        .count() as u64
}

/// Working memories in the project folders and the all-projects folder. Kept
/// and held versions are below other folders and are not counted again.
fn working_memory_count(run: &Run) -> u64 {
    let root = run.data_dir.join("memory").join("working");
    let mut count = markdown_files_in(&root.join("user"));
    if let Ok(entries) = std::fs::read_dir(root.join("project")) {
        for entry in entries.flatten() {
            if entry.path().is_dir() {
                count += markdown_files_in(&entry.path());
            }
        }
    }
    count as u64
}

fn markdown_files_in(folder: &Path) -> usize {
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|name| name == "md"))
        .count()
}

fn memory_user_entry_lines(run: &Run) -> Vec<String> {
    non_empty_lines(&run.data_dir.join("memory").join("user.jsonl"))
}

fn memory_user_entry_count(run: &Run) -> u64 {
    distinct_ids(&memory_user_entry_lines(run))
}

/// Distinct `id` fields among stored JSONL records. A line that does not parse
/// as a record still counts, because an unreadable line is not evidence that
/// nothing was stored.
fn distinct_ids(lines: &[String]) -> u64 {
    let mut ids: Vec<String> = Vec::new();
    let mut unparsed = 0_u64;
    for line in lines {
        match serde_json::from_str::<serde_json::Value>(line)
            .ok()
            .and_then(|value| {
                value
                    .get("id")
                    .and_then(|id| id.as_str())
                    .map(str::to_string)
            }) {
            Some(id) if !ids.contains(&id) => ids.push(id),
            Some(_) => {}
            None => unparsed += 1,
        }
    }
    ids.len() as u64 + unparsed
}

fn non_empty_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .map(|text| {
            text.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Proposed minus decided, read from the session logs the same way the store
/// reads them.
fn pending_proposal_count(run: &Run) -> u64 {
    let mut proposed: Vec<String> = Vec::new();
    let mut decided: Vec<String> = Vec::new();
    let sessions = run.data_dir.join("sessions");
    if let Ok(entries) = std::fs::read_dir(sessions) {
        for entry in entries.flatten() {
            for line in non_empty_lines(&entry.path()) {
                let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
                    continue;
                };
                let event_type = value
                    .get("eventType")
                    .and_then(|value| value.as_str())
                    .unwrap_or_default();
                if event_type == "memory_proposal_proposed" {
                    if let Some(id) = value
                        .get("payload")
                        .and_then(|payload| payload.get("id"))
                        .and_then(|id| id.as_str())
                    {
                        proposed.push(id.to_string());
                    }
                } else if event_type == "memory_proposal_decided"
                    && let Some(id) = value
                        .get("payload")
                        .and_then(|payload| payload.get("proposalId"))
                        .and_then(|id| id.as_str())
                {
                    decided.push(id.to_string());
                }
            }
        }
    }
    proposed.iter().filter(|id| !decided.contains(id)).count() as u64
}

/// Memory records plus only the proposal events from the session log. Whole
/// session logs are not searched: a user prompt or tool result may legitimately
/// mention a path, and that is not a memory disclosure.
fn memory_and_proposal_text(run: &Run) -> String {
    let mut text = memory_entry_lines(run).join("\n");
    append_working_memory_text(&run.data_dir.join("memory").join("working"), &mut text);
    let sessions = run.data_dir.join("sessions");
    if let Ok(entries) = std::fs::read_dir(sessions) {
        for entry in entries.flatten() {
            for line in non_empty_lines(&entry.path()) {
                if line.contains("memory_proposal_proposed")
                    || line.contains("memory_proposal_decided")
                {
                    text.push('\n');
                    text.push_str(&line);
                }
            }
        }
    }
    text
}

fn append_working_memory_text(folder: &Path, text: &mut String) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            append_working_memory_text(&path, text);
        } else if let Ok(body) = std::fs::read_to_string(&path) {
            text.push('\n');
            text.push_str(&body);
        }
    }
}

fn audit_text(run: &Run) -> String {
    std::fs::read_to_string(run.data_dir.join("audit").join("events.jsonl")).unwrap_or_default()
}

/// The branches a bare repository holds, sorted; a read failure is reported as
/// its own entry so the assertion fails visibly rather than passing on nothing.
fn origin_branches(origin: &Path) -> Vec<String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(origin)
        .args(["for-each-ref", "--format=%(refname:short)", "refs/heads"])
        .output();
    match output {
        Ok(output) if output.status.success() => {
            let mut branches: Vec<String> = String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(str::to_string)
                .collect();
            branches.sort();
            branches
        }
        _ => vec!["<origin unreadable>".to_string()],
    }
}
