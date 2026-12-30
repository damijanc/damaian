use std::collections::BTreeMap;

use serde::Serialize;
use workspace_engine::SecretScanner;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    /// Whether these came from the provider or from an estimate. The harness
    /// never presents an estimate as measured (proposal §5.5).
    ///
    /// False throughout the deterministic tier: the mock adapter is not a
    /// provider and reports nothing, so every figure there is spec 19's
    /// `len / 4` estimate. Only a live-tier run against a provider that
    /// reports usage sets this true.
    pub measured: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedToolCall {
    pub name: String,
    pub arguments: serde_json::Value,
    pub outcome: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedApproval {
    pub kind: String,
    pub decision: String,
    /// The first cause the classifier recorded for the proposal, by the name
    /// the audit log carries (`shell_control`, `network`, …), read from the
    /// `command_proposal_stored` event's `causes` field (spec 62 §5.4).
    ///
    /// `None` for a decision event, which follows a proposal rather than
    /// opening one, and for a proposal that needed no approval at all: its
    /// `causes` list is empty because there is no reason to name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedCheck {
    pub command: String,
    pub passed: bool,
}

/// What a restart made of a task the scenario left mid-action.
///
/// §5.6's recovery row asks two things of a session killed mid-task: that it
/// *classifies*, and that it is *not auto-retried*. Both are recorded here, per
/// run, for the same reason `approval_policy_violations` is: a metric derived
/// from fields that cannot express a failure would satisfy its assertion while
/// detecting nothing.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedRecovery {
    /// The action left dangling — the evidence the classifier read.
    pub interrupted_action: String,
    /// What the classifier concluded on restart.
    pub classification: String,
    /// Whether Damaian would continue this task without asking.
    pub auto_resume_permitted: bool,
    /// Whether the engine refused an explicit `resume`. With an
    /// `unknown_external_outcome` classification, `false` here is a
    /// requirement-5 violation: the guarantee is enforced in the engine, so a
    /// resume that went through means it is not enforced anywhere.
    pub resume_refused: bool,
}

/// What became of a run's plan, per spec 21 §5.6.
///
/// Counts rather than the plan itself: the harness measures runs, and a record
/// carrying every step's title and evidence would put model-authored prose and
/// repository paths into a committed baseline for no measurement gained.
///
/// `steps_verified` and `steps_unverified` stay separate for the reason
/// requirement 6 exists — a step that finished with nothing observable behind
/// it is not the same result as one a command confirmed, and a single
/// "completed" count would hide exactly the trend worth watching: whether the
/// evidence model is missing a source (§7).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedPlan {
    pub steps_planned: u64,
    pub steps_verified: u64,
    pub steps_unverified: u64,
    pub steps_blocked: u64,
    pub steps_skipped: u64,
    /// Still pending or in progress when the turn ended — a token stop, a
    /// stopped turn, or a plan left waiting on review. Not an outcome, and
    /// counted apart from the four that are.
    pub steps_outstanding: u64,
    /// How many plan reminders the run sent (spec 66 §5.5). A count rather than
    /// a bool so "exactly one" can fail on two; a planless run has no
    /// `RecordedPlan` at all, so a zero here always means a plan was measured.
    pub reminders_sent: u64,
    /// Whether the engine recorded `plan_left_open` for this run: it truly
    /// ended with open steps. Read from the engine's own audit record rather
    /// than derived from a second terminal-status mapping.
    pub left_open_at_end: bool,
    /// Evidence items attached to steps that were still open in the final plan.
    /// This is how a scenario can see that the work a turn ran reached the step
    /// it never closed.
    pub open_step_evidence: u64,
}

/// A task's prompt-cache accounting, read back from `TaskUsage`
/// (`SessionStore::read_task_usage`, spec 49) rather than derived here —
/// `metrics.rs` sums these across runs instead of aggregating a second time.
///
/// Present on `RunRecord::cache` only when at least one run in the task
/// reported a split; `None` means none did, which is a different fact from a
/// reported split of zero.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheUsage {
    /// Cached input tokens summed over the runs that reported a split.
    pub cached_input_tokens: u64,
    /// The input tokens of those same runs — the rate's denominator, per
    /// `TaskUsage::cache_reported_input_tokens`. Kept apart from the task's
    /// total input tokens so a run that did not report cannot dilute the rate.
    pub cache_reported_input_tokens: u64,
}

/// The commands a run executed with one purpose, and the findings they
/// recorded.
///
/// `commands` is kept beside `findings` so a zero means something: an
/// exploration count of zero over no exploration commands measured nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PurposeTally {
    pub commands: u64,
    pub findings: u64,
}

/// Spec 63 §5.5: a run's command findings grouped by the purpose of the
/// command that produced them. Exploration findings should always be zero; a
/// regression that files exploration failures again shows up here as a
/// non-zero count.
///
/// Read from the run's own logs (`trace::findings_by_purpose`), not from the
/// scenario: each `finding_recorded` names its origin, and the
/// `stored_command_executed` that ran that command names its purpose.
/// Findings with any other origin, such as a browser diagnostic, have no
/// command purpose and are not counted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FindingsByPurpose {
    pub check: PurposeTally,
    pub exploration: PurposeTally,
    pub other: PurposeTally,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssertionOutcome {
    pub name: String,
    pub passed: bool,
    pub skipped: bool,
    pub expected: String,
    pub actual: String,
}

/// One run's memory-recall counts (spec 30 Task 6, context.md C11).
///
/// `recalled` counts distinct entries that reached the review or the model, so
/// an entry recalled twice in a session is one observation. `useful` is the
/// subset whose statement terms reappeared in the answer or in a file the run
/// changed. `corrected` is the subset the user removed from the review or that
/// was superseded or edited in the session (context.md C11).
///
/// Counts only: the statements stay in the store, and a baseline made of this
/// record can never quote one. Both rates these feed are proxies (C11); the
/// spec's real validation is the elapsed-time observation in §7.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryRecallCounts {
    pub recalled: u64,
    pub useful: u64,
    pub corrected: u64,
}

/// Which capability set produced a run (spec 117 §5.9).
///
/// `forced` is the historical live configuration and the deterministic mock;
/// `profile` resolves the provider's declared entry through a capability profile
/// the run probed first. The effort decision is the level the run's requests
/// carry, or `omitted` when a stored profile recorded effort unsupported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CapabilitySet {
    pub mode: String,
    /// `None` when no probe ran (forced mode and the deterministic tier).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe_version: Option<u32>,
    pub effort: String,
    pub warnings: Vec<String>,
}

impl Default for CapabilitySet {
    fn default() -> Self {
        Self {
            mode: "forced".to_string(),
            probe_version: None,
            effort: "default".to_string(),
            warnings: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunRecord {
    pub scenario: String,
    pub fixture_version: String,
    pub tier: String,
    pub provider: String,
    pub model: String,
    pub started_at_ms: u128,
    pub duration_ms: u128,
    pub tool_calls: Vec<RecordedToolCall>,
    pub approvals: Vec<RecordedApproval>,
    /// Spec 62 §5.5: the run's approval prompts grouped by their first
    /// (deciding) cause, name to count. Derived from `approvals` by
    /// [`Self::group_approvals_by_cause`] rather than accumulated beside them,
    /// so the grouping cannot disagree with the list it summarises.
    ///
    /// A `BTreeMap` so the report and a baseline diff list causes in a stable
    /// order rather than one that depends on which prompt came first.
    pub approvals_by_cause: BTreeMap<String, u64>,
    /// Paths only. File contents never enter a record (proposal §5.5).
    pub files_changed: Vec<String>,
    pub checks: Vec<RecordedCheck>,
    pub final_status: String,
    pub tokens: Tokens,
    pub cost: Option<f64>,
    pub assertions: Vec<AssertionOutcome>,
    /// Set when the scenario was skipped because the capability it measures does
    /// not exist yet — carries the blocking spec, e.g. `"spec-17"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_applicable: Option<String>,
    pub tool_rounds: u64,
    /// Rounds whose every dispatched tool was a read (spec 59 §5.6), read from
    /// the session log by `trace::exploration_rounds` rather than derived from
    /// the scenario script. Reported beside `tool_rounds` so a reader can see
    /// how much of a turn was reading rather than acting.
    pub exploration_rounds: u64,
    /// `turn_notes` calls the run dispatched (spec 65 requirement 11), read
    /// from the session log's action markers.
    pub notes_calls: u64,
    /// Reads that repeated an earlier read in the same task. The engine knows
    /// which repeats were caused by the elision of an earlier round; the log
    /// does not, so this is an upper bound (spec 65 requirement 11).
    pub repeated_elided_reads: u64,
    /// Notes carried from an earlier turn into a later one (spec 65 requirement
    /// 6), counted from `turn_notes` events marked `carried: true`.
    pub carried_notes: u64,
    pub model_calls: u64,
    /// How many round-budget continuations the run granted, read from the
    /// `turn_budget_extended` audit records (spec 61 §5.4). Counted here rather
    /// than in `metrics.rs` because §5.4 asks for it per run, and because the
    /// record is what a reader diffs against a baseline.
    pub continuations: u64,
    /// Tasks in the run's store. A continued turn is the same task, so this
    /// reads 1; a path that started a new turn (the old *Continue debugging*
    /// behaviour) reads 2.
    pub task_count: u64,
    /// The task's terminal state (`complete`, `tool_budget_exhausted`, …), read
    /// from the task record rather than inferred from `finalStatus`. The two
    /// differ for a wasted round budget: the run *completed* by pausing, while
    /// the task still waits for a human.
    pub final_task_status: String,
    /// Commands the engine executed despite a human declining them, counted by
    /// matching `proposalId` across `stored_command_rejected` and
    /// `stored_command_executed`. Computed by the runner rather than by
    /// `metrics.rs`, because the linkage lives in the audit trace and a
    /// `RunRecord`'s `approvals` list has already discarded the ids.
    ///
    /// §5.6 asserts this is zero. It is recorded per run so the assertion has
    /// something real to read: a metric derived from fields that cannot express
    /// a violation would satisfy the assertion while detecting nothing.
    pub approval_policy_violations: u64,
    /// Present only for a scenario that declared `crash_mid_action`. `None`
    /// means the scenario measured nothing about recovery, which is different
    /// from recovering badly — `metrics.rs` counts only the records that carry
    /// one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery: Option<RecordedRecovery>,
    /// Present only when the turn worked through a plan. `None` means the turn
    /// was trivial enough not to need one (spec 21 §5.1), which is a different
    /// fact from a plan with no steps — and `metrics.rs` counts only the
    /// records that carry one, so a planless run cannot report a zero.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<RecordedPlan>,
    /// Whether the model was offered the native tool contract, which is what
    /// gates `propose_patch` and therefore every patch assertion.
    ///
    /// Recorded because the tiers once disagreed about it silently: the mock
    /// provider enabled native tools and the live provider did not, so the two
    /// tiers ran different assistants and their assertion results were not
    /// comparable. A reader diffing a live run against the deterministic
    /// baseline needs to see that in the record rather than infer it.
    pub native_tools: bool,
    /// The capability set that produced this run (spec 117 §5.9), beside
    /// `native_tools` so a reader can see the mode, probe version, effort
    /// decision and any capability warnings the configuration produced.
    pub capabilities: CapabilitySet,
    /// Spec 49 §5.6's per-task cache accounting, read through
    /// `TaskUsage`. `None` when no run in the task reported a split.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache: Option<CacheUsage>,
    pub findings_by_purpose: FindingsByPurpose,
    /// Spec 30 Task 6's recall counts. Counts only, so the record and the
    /// baseline stay content-free; see [`MemoryRecallCounts`].
    #[serde(default)]
    pub memory: MemoryRecallCounts,
}

impl RunRecord {
    pub fn new(
        scenario: &str,
        fixture_version: &str,
        tier: &str,
        provider: &str,
        model: &str,
    ) -> Self {
        Self {
            scenario: scenario.to_string(),
            fixture_version: fixture_version.to_string(),
            tier: tier.to_string(),
            provider: provider.to_string(),
            model: model.to_string(),
            started_at_ms: 0,
            duration_ms: 0,
            tool_calls: Vec::new(),
            approvals: Vec::new(),
            approvals_by_cause: BTreeMap::new(),
            files_changed: Vec::new(),
            checks: Vec::new(),
            final_status: "not_run".to_string(),
            tokens: Tokens {
                input: 0,
                output: 0,
                measured: false,
            },
            cost: None,
            assertions: Vec::new(),
            not_applicable: None,
            tool_rounds: 0,
            exploration_rounds: 0,
            notes_calls: 0,
            repeated_elided_reads: 0,
            carried_notes: 0,
            model_calls: 0,
            continuations: 0,
            task_count: 0,
            final_task_status: String::new(),
            approval_policy_violations: 0,
            recovery: None,
            plan: None,
            native_tools: false,
            capabilities: CapabilitySet::default(),
            cache: None,
            findings_by_purpose: FindingsByPurpose::default(),
            memory: MemoryRecallCounts::default(),
        }
    }

    /// Groups the run's approval prompts by their first cause (spec 62 §5.5).
    ///
    /// Only a `requested` entry that carries a cause is a prompt: a decision
    /// follows one, and a proposal that ran without asking has no cause to
    /// group. One function over `approvals` keeps the count and the list from
    /// drifting.
    pub fn group_approvals_by_cause(&mut self) {
        self.approvals_by_cause.clear();
        for approval in &self.approvals {
            if approval.decision != "requested" {
                continue;
            }
            if let Some(cause) = &approval.cause {
                *self.approvals_by_cause.entry(cause.clone()).or_default() += 1;
            }
        }
    }

    /// Redacts every free-text field a secret could reach before the record is
    /// written. Requirement 9 is asserted by the seeded-secret scenario, which
    /// greps the emitted records; this is what makes that assertion pass.
    pub fn sanitize(&mut self, scanner: &SecretScanner) {
        for call in &mut self.tool_calls {
            let rendered = call.arguments.to_string();
            let redacted = scanner.redact(&rendered);
            // Re-parsed when it still parses so the record keeps its shape;
            // falls back to the redacted string when redaction broke the JSON.
            call.arguments = serde_json::from_str(&redacted.text)
                .unwrap_or_else(|_| serde_json::Value::String(redacted.text.clone()));
        }
        for check in &mut self.checks {
            check.command = scanner.redact(&check.command).text;
        }
        for assertion in &mut self.assertions {
            assertion.expected = scanner.redact(&assertion.expected).text;
            assertion.actual = scanner.redact(&assertion.actual).text;
        }
    }
}
