//! Verification of applied changes, and the completion report that says what
//! was actually checked.
//!
//! See `docs/specs/23_verification_loop/proposal.md` and its `context.md`. This
//! module is the pure core of the loop: the identity of a check, the outcomes a
//! run can have, the session events that record them, one fold over those
//! events, and the report built from the folded state. No session, model or
//! filesystem, because the rules in here are requirement 7, and a rule worth
//! stating is worth testing without a turn built around it.
//!
//! The one rule everything else serves: **an unrun check is never represented
//! as passed.** `passed` means a [`CheckOutcome::Ran`] with
//! `exit_code == Some(0)` and nothing else. `None` means the command was killed
//! or signalled, which is not a zero, and `!is_error`, the absence of a failure,
//! and `exit_code.unwrap_or(0)` are all the same defect wearing different
//! clothes.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::check_failure::SetupRun;
use crate::command_policy::relative_location;
use crate::completion::{CommandEvidence, current_command_evidence};
use crate::error::{ClientError, Result};
use crate::finding::{Finding, FindingSource, Severity};
use crate::plan::{PlanReport, TaskPlan};
use crate::project_setup::{CheckKind, RunsIn};
use crate::provenance::{
    ProvenanceCheck, VerificationAction, VerificationActionKind, baseline_line, build_partitions,
    provenance_reason, repair_targets,
};
use crate::repository_map::RepositoryMap;
use crate::setup_checks::{CheckScope, OfferedCheck, SetupCheck, SetupSelection};
use crate::validation::{CommandProposal, ValidationOrchestrator};

/// The command prefix that distinguishes a browser behaviour check from a
/// project check. A browser check is still a [`CheckId`], so it is selected,
/// recorded and staleness-checked like any other; its label is the page.
pub const BROWSER_CHECK_PREFIX: &str = "browser diagnostic: ";

/// A check's identity: the command and the root it runs in.
///
/// Repository-relative, with `""` for the repository root, so `cargo test` at
/// the root and `cargo test` in `crates/engine` are two checks — which they are
/// (proposal §5.7). Ordering and hashing are on both fields so a report, a
/// regression rerun and a deduplicated selection all agree on identity.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckId {
    pub working_directory: String,
    pub command: String,
}

impl CheckId {
    pub fn new(working_directory: impl Into<String>, command: impl Into<String>) -> Self {
        Self {
            working_directory: working_directory.into(),
            command: command.into(),
        }
    }

    /// The browser check for a page the task already used (proposal §5.4).
    pub fn browser(url: impl AsRef<str>) -> Self {
        Self::new("", format!("{BROWSER_CHECK_PREFIX}{}", url.as_ref()))
    }

    pub fn is_browser(&self) -> bool {
        self.command.starts_with(BROWSER_CHECK_PREFIX)
    }

    /// How the report names this check: ``cargo test (crates/engine)`` or
    /// ``cargo test (repository root)``.
    pub fn label(&self) -> String {
        if let Some(url) = self.command.strip_prefix(BROWSER_CHECK_PREFIX) {
            return format!("browser check {url}");
        }
        let root = if self.working_directory.is_empty() {
            "repository root"
        } else {
            self.working_directory.as_str()
        };
        format!("{} ({root})", self.command)
    }
}

/// Why a selected check did not run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum SkipReason {
    /// The user declined it on the check card. Not an error: the task continues
    /// and the report states the check did not run.
    DeclinedByUser,
    /// The command policy refuses it. Never retried, never worked around.
    Blocked {
        /// The policy's own reason, rendered verbatim into the report. Renamed
        /// on the wire because `reason` is the tag.
        #[serde(rename = "policyReason")]
        reason: String,
    },
    /// A web change whose behaviour could not be checked because nothing was
    /// serving the page. Never inferred as verified.
    NoRunningTarget,
}

impl SkipReason {
    /// The report's wording for this reason.
    pub fn description(&self) -> String {
        match self {
            Self::DeclinedByUser => "declined by you".to_string(),
            Self::Blocked { reason } => format!("blocked by policy: {reason}"),
            Self::NoRunningTarget => "no running target".to_string(),
        }
    }
}

/// What a check run came to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum CheckOutcome {
    #[serde(rename_all = "camelCase")]
    Ran {
        /// `None` when the command was killed or signalled. Not a zero.
        exit_code: Option<i32>,
        marker_id: String,
        /// The run's exact termination. Absent from events written before spec
        /// 102 Task 3. [`Self::termination`] then derives only an ordinary
        /// `Exited` (or `Signalled` without a code) from what the old event
        /// recorded; it deliberately does not infer an environment reason such
        /// as `MissingExecutable` that the log never stored. A historical exit
        /// 127 therefore stays an ordinary failed exit of unknown provenance.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        termination: Option<CheckTermination>,
    },
    Skipped(SkipReason),
    /// The check could not run for an environment reason: the process did not
    /// start, the executable is missing, policy refused it, or its test
    /// infrastructure was unavailable (spec 102 requirement 5). It is a
    /// failure for completion, but never a code-repair target.
    #[serde(rename_all = "camelCase")]
    Environment {
        termination: CheckTermination,
    },
}

impl CheckOutcome {
    /// The failure termination, or `None` when the check did not fail in a way
    /// that has a termination (a user decline or a missing browser target).
    pub fn termination(&self) -> Option<CheckTermination> {
        match self {
            Self::Ran {
                exit_code,
                termination,
                ..
            } => Some(termination.clone().unwrap_or(match exit_code {
                Some(code) => CheckTermination::Exited { exit_code: *code },
                None => CheckTermination::Signalled,
            })),
            Self::Skipped(SkipReason::Blocked { .. }) => Some(CheckTermination::PolicyRefused),
            Self::Skipped(SkipReason::DeclinedByUser | SkipReason::NoRunningTarget) => None,
            Self::Environment { termination } => Some(termination.clone()),
        }
    }

    /// `Some(0)` and nothing else.
    pub fn is_passed(&self) -> bool {
        matches!(
            self,
            Self::Ran {
                exit_code: Some(0),
                ..
            }
        )
    }
}

/// Why a check stopped, in a form that survives reload (spec 102).
///
/// Distinct from [`crate::command_runner::CommandTermination`]: a check can
/// also fail before a process starts, and that is an environment fact rather
/// than a code failure. `Exited` keeps the exit code because a different code
/// is a materially different termination for the fingerprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CheckTermination {
    #[serde(rename_all = "camelCase")]
    Exited {
        exit_code: i32,
    },
    /// The command was killed or signalled; its exit code is unknown.
    Signalled,
    TimedOut,
    Cancelled,
    /// The process could not be started at all.
    SpawnFailed,
    /// The command names an executable that is not installed.
    MissingExecutable,
    /// The command policy refused to run it.
    PolicyRefused,
    /// Test infrastructure the check needs was unavailable.
    UnavailableInfrastructure,
}

impl CheckTermination {
    /// The wire and report name. `Exited` is the only variant with detail;
    /// callers that need the code read it from the variant.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Exited { .. } => "exited",
            Self::Signalled => "signalled",
            Self::TimedOut => "timed_out",
            Self::Cancelled => "cancelled",
            Self::SpawnFailed => "spawn_failed",
            Self::MissingExecutable => "missing_executable",
            Self::PolicyRefused => "policy_refused",
            Self::UnavailableInfrastructure => "unavailable_infrastructure",
        }
    }

    /// Requirement 5: these never start a code repair turn. The helper states
    /// the rule once in the engine rather than letting every consumer re-derive
    /// it from the variant list.
    pub fn is_environment_failure(&self) -> bool {
        matches!(
            self,
            Self::SpawnFailed
                | Self::MissingExecutable
                | Self::PolicyRefused
                | Self::UnavailableInfrastructure
        )
    }

    /// The engine's wording for this termination.
    pub fn description(&self) -> String {
        match self {
            Self::Exited { exit_code } => format!("exit code {exit_code}"),
            Self::Signalled => "killed or signalled".to_string(),
            Self::TimedOut => "timed out".to_string(),
            Self::Cancelled => "cancelled".to_string(),
            Self::SpawnFailed => "the command could not be started".to_string(),
            Self::MissingExecutable => "the executable is not installed".to_string(),
            Self::PolicyRefused => "the command policy refused it".to_string(),
            Self::UnavailableInfrastructure => {
                "the test infrastructure was unavailable".to_string()
            }
        }
    }

    /// The one canonical mapping from a command result to check termination.
    /// Baseline construction and live verification both use it, so a
    /// fingerprint cannot disagree about what a run was.
    pub fn from_command(
        termination: crate::command_runner::CommandTermination,
        exit_code: Option<i32>,
    ) -> Self {
        match termination {
            crate::command_runner::CommandTermination::Exited => match exit_code {
                Some(127) => Self::MissingExecutable,
                Some(exit_code) => Self::Exited { exit_code },
                None => Self::Signalled,
            },
            crate::command_runner::CommandTermination::TimedOut => Self::TimedOut,
            crate::command_runner::CommandTermination::Cancelled => Self::Cancelled,
        }
    }
}

/// The environment termination a proposal execution error justifies.
///
/// Only two errors say something about the command's environment: the policy
/// refused it, or [`crate::command_runner::CommandRunner`] could not start its
/// process. Everything else — an unreadable proposal, an execution record that
/// could not be written, an audit failure, a cancelled turn — is an internal
/// failure. Returning `None` makes the caller propagate it rather than
/// disguising it as an environment report (spec 102 Task 3).
pub(crate) fn environment_termination(error: &ClientError) -> Option<CheckTermination> {
    match error {
        ClientError::PolicyBlocked(_) | ClientError::ApprovalRequired(_) => {
            Some(CheckTermination::PolicyRefused)
        }
        ClientError::CommandSpawnFailed(_) => Some(CheckTermination::SpawnFailed),
        _ => None,
    }
}

/// A redacted, canonical finding for fingerprinting and repair evidence
/// (spec 102 requirements 3 and 10).
///
/// Fields are private so [`FindingEvidence::from_finding`] is the normal
/// constructor. It copies only the stable, already-redacted parts of a
/// [`Finding`]: the transient id, creation time, origin reference and status
/// are deliberately absent, so a log reload cannot change a fingerprint.
/// `details` is kept for the model's repair evidence but is excluded from the
/// fingerprint and the comparison keys. `identity_tail` is the normalized,
/// bounded, redacted tail of an unparsed check's output; unlike `details` it is
/// part of the comparison key, because a generic finding has no other way to
/// distinguish a new failing test or a repair that removed one.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindingEvidence {
    source: FindingSource,
    severity: Severity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    start_line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    start_column: Option<u32>,
    summary: String,
    /// The finding's redacted [`Finding::details`], if any. Recorded so a
    /// reload and a worker restart render the same repair evidence; it is not
    /// part of a failure's identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    details: Option<String>,
    /// A normalized, bounded, already-redacted tail of a generic (unparsed)
    /// check's output. It is identity, not display: R10 added it because a
    /// generic finding's summary is only the first output line. Absent for a
    /// parsed finding and for records written before the fingerprint format
    /// version 3.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identity_tail: Option<String>,
}

impl FindingEvidence {
    /// Normalise a redacted finding into the form the fingerprint hashes.
    ///
    /// Whitespace is collapsed and a machine-local absolute range path is
    /// reduced to its final component, so moving the checkout does not change
    /// a fingerprint. Repository-relative paths are kept in full.
    pub fn from_finding(finding: &Finding) -> Self {
        let range = finding.range();
        Self {
            source: finding.source(),
            severity: finding.severity(),
            code: finding.code().map(normalized_text),
            path: range.map(|range| normalized_repository_path(&range.path)),
            start_line: range.map(|range| range.start_line),
            start_column: range.and_then(|range| range.start_column),
            summary: normalized_text(finding.summary()),
            // Already redacted and bounded by `Finding::new`; whitespace is
            // meaningful in a compiler block, so it is kept verbatim.
            details: finding.details().map(str::to_string),
            // `Finding::new` redacted the details before they reached here.
            // Normalizing after redaction is what keeps a secret out of the
            // identity tail even when it sits inside an otherwise volatile
            // token.
            identity_tail: if finding.source() == FindingSource::Command {
                finding.details().and_then(generic_identity_tail)
            } else {
                None
            },
        }
    }

    pub fn source(&self) -> FindingSource {
        self.source
    }

    pub fn severity(&self) -> Severity {
        self.severity
    }

    pub fn code(&self) -> Option<&str> {
        self.code.as_deref()
    }

    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    pub fn start_line(&self) -> Option<u32> {
        self.start_line
    }

    pub fn start_column(&self) -> Option<u32> {
        self.start_column
    }

    pub fn summary(&self) -> &str {
        &self.summary
    }

    /// The finding's redacted, bounded details as the repair request may show
    /// them. Not an input to the failure fingerprint or comparison keys.
    pub fn details(&self) -> Option<&str> {
        self.details.as_deref()
    }

    /// The normalized generic-output tail that is part of this finding's
    /// identity, when it has one. Absent for parsed findings and for records
    /// written before fingerprint format version 3.
    pub fn identity_tail(&self) -> Option<&str> {
        self.identity_tail.as_deref()
    }

    /// The summary as identity sees it. A generic summary embeds the check's
    /// first output line, which can contain the same volatile tokens as the
    /// tail; display keeps the original line.
    fn comparison_summary(&self) -> String {
        if self.source == FindingSource::Command {
            normalized_generic_text(&self.summary)
        } else {
            self.summary.clone()
        }
    }

    /// The stable comparison key for provenance and stagnation (spec 102).
    ///
    /// It deliberately omits `start_line` and `start_column`: a patch that
    /// adds or removes lines above a finding moves its location without
    /// creating a new failure. The location stays on the evidence, so the
    /// report and the repair request still show it. Checks that genuinely
    /// differ in source, severity, code, normalised path or normalised summary
    /// still produce different keys. A generic finding also contributes its
    /// normalized, bounded, redacted identity tail (R10), because its summary
    /// is only the first output line.
    pub(crate) fn canonical_key(&self) -> String {
        self.canonical_key_including_identity_tail(true)
    }

    /// The comparison key as it was for a record written before R10's identity
    /// tail existed. Provenance uses it only when the baseline has no tail at
    /// all, so an old baseline still classifies from its durable findings
    /// instead of treating every generic failure as new.
    pub(crate) fn legacy_canonical_key(&self) -> String {
        self.canonical_key_including_identity_tail(false)
    }

    fn canonical_key_including_identity_tail(&self, include_identity_tail: bool) -> String {
        let identity_tail = include_identity_tail
            .then_some(self.identity_tail.as_deref())
            .flatten();
        serde_json::to_string(&serde_json::json!({
            "source": self.source,
            "severity": self.severity,
            "code": self.code,
            "path": self.path,
            "summary": self.comparison_summary(),
            "identityTail": identity_tail,
        }))
        .expect("finding evidence is serializable")
    }

    /// The location-inclusive key. It is used only to recognise the occurrence
    /// that stayed put when the same finding also moved or multiplied, so the
    /// newly introduced occurrence is the one reported to repair.
    ///
    /// It is deliberately built from the same fields as [`Self::canonical_key`]
    /// plus the location. `details` is excluded: the repair text a model sees
    /// must not decide which occurrence is pre-existing.
    pub(crate) fn location_key(&self) -> String {
        self.location_key_including_identity_tail(true)
    }

    pub(crate) fn legacy_location_key(&self) -> String {
        self.location_key_including_identity_tail(false)
    }

    fn location_key_including_identity_tail(&self, include_identity_tail: bool) -> String {
        let identity_tail = include_identity_tail
            .then_some(self.identity_tail.as_deref())
            .flatten();
        serde_json::to_string(&serde_json::json!({
            "source": self.source,
            "severity": self.severity,
            "code": self.code,
            "path": self.path,
            "startLine": self.start_line,
            "startColumn": self.start_column,
            "summary": self.comparison_summary(),
            "identityTail": identity_tail,
        }))
        .expect("finding evidence is serializable")
    }
}

impl PartialEq for FindingEvidence {
    /// Equality is the finding's identity, not its display: `details` is
    /// transient output and is excluded exactly as it is from the fingerprint.
    /// Keeping it on the value lets a repair request render it without making
    /// two runs of the same failure unequal.
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source
            && self.severity == other.severity
            && self.code == other.code
            && self.path == other.path
            && self.start_line == other.start_line
            && self.start_column == other.start_column
            && self.summary == other.summary
            && self.identity_tail == other.identity_tail
    }
}

impl Eq for FindingEvidence {}

/// A stable digest of a failed check result (spec 102 requirement 3).
///
/// It is derived only from [`CheckId`], normalised [`FindingEvidence`] and
/// [`CheckTermination`]. Raw output, secrets, marker ids, timestamps and
/// machine-local paths are not inputs, so an equivalent result produces the
/// same value regardless of the order the findings arrived in.
///
/// Version 3 adds a generic finding's normalized identity tail to the hashed
/// comparison key. Version 2 excluded a finding's line and column from it;
/// version 1 also hashed them. All older values remain loadable as opaque
/// strings. A stored baseline or provenance record still classifies from its
/// own durable findings: a version 1 or 2 generic baseline has no identity
/// tail, so comparison falls back to the pre-R10 key for that record instead of
/// reading every generic failure as new. A version 1 or 2 repair-history entry
/// cannot be re-derived, so it does not compare equal to a version 3 value and
/// the next attempt starts a fresh stagnation window.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FailureFingerprint(String);

/// The canonical fingerprint schema version written by [`FailureFingerprint::compute`].
pub const FAILURE_FINGERPRINT_VERSION: u32 = 3;

impl FailureFingerprint {
    /// The canonical fingerprint of one failed check result.
    pub fn compute(
        check: &CheckId,
        findings: &[FindingEvidence],
        termination: &CheckTermination,
    ) -> Self {
        // Set semantics: a duplicate report of the same finding is not a new
        // failure. Provenance separately compares multiplicity, so one
        // pre-existing occurrence plus a newly introduced identical occurrence
        // is still a new repair target.
        let canonical_findings = findings
            .iter()
            .map(FindingEvidence::canonical_key)
            .collect::<BTreeSet<_>>();
        let canonical = serde_json::json!({
            "version": FAILURE_FINGERPRINT_VERSION,
            "check": {
                "workingDirectory": normalized_repository_path(&check.working_directory),
                "command": check.command,
            },
            "termination": termination,
            "findings": canonical_findings,
        });
        let bytes = serde_json::to_vec(&canonical).expect("fingerprint input is serializable");
        Self(crate::hash::sha256(bytes))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// One fingerprint for a whole repair attempt, from the failures that made
    /// it due.
    ///
    /// A repair can target more than one check; the attempt's identity is the
    /// canonical set of `(CheckId, fingerprint)` pairs, not the order the shell
    /// happened to list them in. This is the value the bounded repair history
    /// compares, so two attempts with the same failing checks produce the same
    /// value and a materially different result does not.
    pub fn for_attempt(entries: &[(CheckId, FailureFingerprint)]) -> Self {
        let mut entries = entries.to_vec();
        entries.sort_by(|left, right| {
            left.0
                .cmp(&right.0)
                .then_with(|| left.1.as_str().cmp(right.1.as_str()))
        });
        entries.dedup();
        let failures = entries
            .iter()
            .map(|(check, fingerprint)| {
                serde_json::json!({
                    "workingDirectory": normalized_repository_path(&check.working_directory),
                    "command": check.command,
                    "fingerprint": fingerprint,
                })
            })
            .collect::<Vec<_>>();
        let canonical = serde_json::json!({
            "version": FAILURE_FINGERPRINT_VERSION,
            "failures": failures,
        });
        let bytes = serde_json::to_vec(&canonical).expect("fingerprint input is serializable");
        Self(crate::hash::sha256(bytes))
    }
}

/// The task-local result recorded for a check before the patch that first
/// selected it was applied (spec 102 requirements 1–2, 6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum CheckBaseline {
    Passed,
    #[serde(rename_all = "camelCase")]
    Failed {
        termination: CheckTermination,
        fingerprint: FailureFingerprint,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        findings: Vec<FindingEvidence>,
    },
    /// The user declined the baseline. A later failure is unknown provenance,
    /// never assumed to be caused by the task.
    Declined,
    /// The check became required after the task had already changed files, so
    /// it has no task-start baseline. A later failure is `uncertain`: it is
    /// reported and may be repaired only after the user says so (spec 102 D2).
    Uncertain,
    /// The baseline could not run. Also unknown provenance, with the
    /// environment fact recorded for the user.
    #[serde(rename_all = "camelCase")]
    Unavailable {
        termination: CheckTermination,
        fingerprint: FailureFingerprint,
    },
}

impl CheckBaseline {
    /// The failure evidence, when the baseline ran and failed.
    pub fn failure_fingerprint(&self) -> Option<&FailureFingerprint> {
        match self {
            Self::Passed | Self::Declined | Self::Uncertain => None,
            Self::Failed { fingerprint, .. } | Self::Unavailable { fingerprint, .. } => {
                Some(fingerprint)
            }
        }
    }
}

/// The post-patch classifications (spec 102 requirement 4, plus D2's
/// `uncertain`). Only `new_regression` and the new portion of `worsened` may
/// enter automatic repair; this type only names the classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureProvenance {
    NewRegression,
    PreExisting,
    Worsened,
    UnchangedFailure,
    EnvironmentFailure,
    /// A required check that first became required after the task had already
    /// changed files, so it has no task-start baseline. It is reported and may
    /// be repaired only after the user answers a question; it is never
    /// silently pre-existing or automatically repaired (spec 102 D2).
    Uncertain,
    UnknownProvenance,
    /// A narrowed Rust test baseline passed, and every introduced failing
    /// test also passes when rerun alone on the current files (spec 114 D3):
    /// an order-dependent failure the task did not cause. Never repaired; the
    /// completion gate accepts it, naming the tests.
    PassesAlone,
}

impl FailureProvenance {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NewRegression => "new_regression",
            Self::PreExisting => "pre_existing",
            Self::Worsened => "worsened",
            Self::UnchangedFailure => "unchanged_failure",
            Self::EnvironmentFailure => "environment_failure",
            Self::Uncertain => "uncertain",
            Self::UnknownProvenance => "unknown_provenance",
            Self::PassesAlone => "passes_alone",
        }
    }
}

/// One post-patch classification, with the evidence it was derived from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckProvenanceRecord {
    pub check: CheckId,
    pub provenance: FailureProvenance,
    pub termination: CheckTermination,
    pub fingerprint: FailureFingerprint,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<FindingEvidence>,
    /// The part of `findings` the patch introduced: all of it for a new
    /// regression, or the delta for a worsened result. Empty for every other
    /// classification, so a repair turn cannot accidentally receive a
    /// pre-existing failure.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub introduced: Vec<FindingEvidence>,
}

/// One repair attempt's comparable state (spec 102 requirement 7).
///
/// The digests are canonical, content-safe values supplied by the repair
/// controller in later tasks. Keeping the history bounded is the engine's rule,
/// not a controller convention.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepairStateEntry {
    pub failure_fingerprint: FailureFingerprint,
    pub patch_digest: String,
    pub task_diff_digest: String,
}

/// The bounded window of repair states kept in [`VerificationState`]. Eight
/// entries cover the A→B→A oscillation plus the identical-consecutive cases
/// without retaining the whole session's history.
pub const MAX_REPAIR_STATE_ENTRIES: usize = 8;

/// A check's latest recorded run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckRun {
    pub outcome: CheckOutcome,
    /// The hash of every file the task had changed when the check ran, so a
    /// later edit, rollback or patch can make the result stale (proposal §5.6).
    pub file_hashes: BTreeMap<String, String>,
    /// The mutation-batch generation this run validated (spec 105 §4). A later
    /// generation marks the run stale without deleting it. Absent from runs
    /// recorded before this spec, so it reads as generation 0.
    #[serde(default)]
    pub generation: u32,
}

impl CheckRun {
    /// Whether later mutations made this run's evidence stale (spec 105 §4).
    ///
    /// Stale when the mutation-batch generation advanced, or when a file this
    /// run validated changed. A deleted file is absent from `current_hashes`,
    /// which is a mismatch.
    pub fn is_stale(
        &self,
        current_hashes: &BTreeMap<String, String>,
        current_generation: u32,
    ) -> bool {
        self.generation != current_generation
            || self
                .file_hashes
                .iter()
                .any(|(path, hash)| current_hashes.get(path) != Some(hash))
    }

    /// Whether this run can stand for a new run of the same check (spec 109
    /// requirement 5, decision D6).
    ///
    /// Stricter than `!is_stale`: the run must have covered **exactly** the
    /// current tree — the same mutation generation and the same changed-file
    /// set with the same hashes — because a file the task changed after the
    /// run is not in `file_hashes` and so cannot make it stale. Only a run
    /// that exited is reusable, passed or failed alike: a failure is reused as
    /// that failure, never as a pass. A signalled, timed-out, cancelled or
    /// environment-refused run, a skip and a browser check say nothing stable
    /// about the tree, so they run again.
    pub fn reusable_for(
        &self,
        current_hashes: &BTreeMap<String, String>,
        current_generation: u32,
    ) -> bool {
        self.generation == current_generation
            && &self.file_hashes == current_hashes
            && matches!(
                self.outcome.termination(),
                Some(CheckTermination::Exited { .. })
            )
            && matches!(self.outcome, CheckOutcome::Ran { .. })
    }
}

/// The recorded runs a verification may reuse instead of proposing a check
/// again (spec 109 D6), and the ones it did reuse.
///
/// Built once per verification from the task chain's folded state; the
/// selection functions consult it before anything is stored as a proposal, so
/// a reused check is neither proposed, audited as proposed, nor run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckReuse {
    reusable: BTreeSet<CheckId>,
    reused: Vec<CheckId>,
}

impl CheckReuse {
    /// Reuse nothing: every selected check is proposed, as before spec 109.
    pub fn none() -> Self {
        Self::default()
    }

    /// The checks whose latest run in `state` covered exactly the current tree.
    pub fn from_state(
        state: &VerificationState,
        current_hashes: &BTreeMap<String, String>,
        current_generation: u32,
    ) -> Self {
        Self {
            reusable: state
                .checks
                .iter()
                .filter(|(check, run)| {
                    !check.is_browser() && run.reusable_for(current_hashes, current_generation)
                })
                .map(|(check, _)| check.clone())
                .collect(),
            reused: Vec::new(),
        }
    }

    /// Keep only the reusable checks `keep` accepts, for a caller with a rule
    /// of its own about which checks this verification may stand for.
    pub fn retain(&mut self, mut keep: impl FnMut(&CheckId) -> bool) {
        self.reusable.retain(|check| keep(check));
    }

    /// Whether `check`'s recorded run may stand for a new run.
    pub fn can_reuse(&self, check: &CheckId) -> bool {
        self.reusable.contains(check)
    }

    /// Whether `check` is reused; a reused check is remembered once, in the
    /// order it was selected.
    fn take(&mut self, check: &CheckId) -> bool {
        if !self.reusable.contains(check) {
            return false;
        }
        if !self.reused.contains(check) {
            self.reused.push(check.clone());
        }
        true
    }

    /// The selected checks that were reused rather than proposed.
    pub fn reused(&self) -> &[CheckId] {
        &self.reused
    }
}

/// The most bytes of a generic check's normalized output tail that are part of
/// its failure identity (review fix R10, spec 102 requirement 3).
///
/// A generic finding is one finding for a whole unparsed check, so its summary
/// is only the first output line. The tail is what distinguishes "test A
/// failed" from "tests A and B failed" and what lets a repair that removes one
/// failing test look like progress rather than a repeated failure. It is
/// deliberately bounded: an unbounded tail would make identity depend on log
/// length.
pub const MAX_GENERIC_IDENTITY_TAIL_BYTES: usize = 4_000;

/// Prefix on a generic identity tail cut at
/// [`MAX_GENERIC_IDENTITY_TAIL_BYTES`].
pub const GENERIC_IDENTITY_TAIL_TRUNCATED: &str = "… [identity tail truncated]";

fn normalized_text(text: &str) -> String {
    let text = replace_absolute_paths(text);
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Reduce an absolute POSIX path to its final component.
///
/// An absolute path is machine-local: the same result under another checkout
/// must fingerprint identically. The final component is repository content;
/// any `:line:column` suffix that follows it is preserved for the display
/// normaliser and removed separately for a generic identity tail, where R5
/// says location is not identity.
fn replace_absolute_paths(text: &str) -> String {
    static ABSOLUTE_PATH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(^|[\s(\[{<'"=])(/[^\s:()\[\]{}<>,'"]+)"#)
            .expect("the absolute-path normaliser is valid")
    });
    ABSOLUTE_PATH
        .replace_all(text, |captures: &regex::Captures<'_>| {
            let path = &captures[2];
            let basename = path
                .rsplit('/')
                .find(|segment| !segment.is_empty())
                .unwrap_or(path);
            format!("{}{basename}", &captures[1])
        })
        .into_owned()
}

/// Normalize a generic check's text for identity comparison (spec 102 R10).
///
/// The shipped parsers explain `cargo`/`rustc`/`biome` failures; every other
/// check (`pytest`, `npm test`, `go test`, a shell script) becomes one generic
/// finding whose summary is only the command, the first non-empty output line
/// and the exit code. These rules make the rest of the redacted output stable
/// enough to be identity, in this order:
///
/// 1. ANSI colour/CSI and OSC escape sequences are removed.
/// 2. CRLF and lone CR line endings become LF.
/// 3. A `:line` / `:line:column` suffix on a file-like token is removed, so a
///    finding that moves because lines were added above it is not new (R5).
/// 4. A path under a temporary root (`/tmp`, `/private/tmp`, `/var/tmp`,
///    `/var/folders`, `/private/var/folders`) becomes `<TMPPATH>`, including a
///    line/column suffix.
/// 5. Every other absolute path is reduced to its final component, so a
///    different checkout root is the same failure.
/// 6. ISO 8601 timestamps become `<TIMESTAMP>` and `HH:MM:SS` clock values
///    become `<TIME>`.
/// 7. A number with a duration unit (`ns`, `ms`, `s`, `sec`, `min`, ...)
///    becomes `<DURATION>`.
/// 8. `pid 1234`, `pid=1234` and `process id: 1234` become `<PID>`.
/// 9. Per-line whitespace is collapsed, blank lines are dropped, and lines are
///    re-joined with `\n`.
///
/// Callers pass text that `Finding::new` already redacted. Nothing here can
/// reintroduce a secret, and the result is not the raw output.
fn normalized_generic_text(text: &str) -> String {
    static ANSI_CSI: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\x1B\[[0-9;?]*[ -/]*[@-~]").expect("the ANSI CSI normaliser is valid")
    });
    static ANSI_OSC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\x1B\][^\x07\x1B]*(?:\x07|\x1B\\)").expect("the ANSI OSC normaliser is valid")
    });
    static LINE_SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?P<file>[A-Za-z0-9_./\\-]+\.[A-Za-z0-9]+):\d{1,6}(?::\d{1,6})?")
            .expect("the location normaliser is valid")
    });
    static TEMP_PATH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?:/private)?/(?:tmp|var/tmp|var/folders)/[^\s:()\[\]{}<>,'"]*(?::\d{1,6}){0,2}"#,
        )
        .expect("the temporary-path normaliser is valid")
    });
    static TIMESTAMP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\b\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2})?\b")
            .expect("the timestamp normaliser is valid")
    });
    static TIME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\b\d{1,2}:\d{2}:\d{2}(?:\.\d+)?\b").expect("the clock normaliser is valid")
    });
    static DURATION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)\b\d+(?:\.\d+)?\s?(?:ns|µs|us|ms|s|sec|secs|seconds?|min|mins|minutes?|h|hr|hrs|hours?)\b",
        )
        .expect("the duration normaliser is valid")
    });
    static PID: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:pid|process id)\s*[:=#]?\s*\d+\b")
            .expect("the pid normaliser is valid")
    });

    let text = ANSI_CSI.replace_all(text, "");
    let text = ANSI_OSC.replace_all(&text, "");
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let text = LINE_SUFFIX.replace_all(&text, "${file}");
    let text = TEMP_PATH.replace_all(&text, "<TMPPATH>");
    let text = replace_absolute_paths(&text);
    let text = TIMESTAMP.replace_all(&text, "<TIMESTAMP>");
    let text = TIME.replace_all(&text, "<TIME>");
    let text = DURATION.replace_all(&text, "<DURATION>");
    let text = PID.replace_all(&text, "<PID>");
    text.lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn generic_identity_tail(text: &str) -> Option<String> {
    let normalized = normalized_generic_text(text);
    if normalized.is_empty() {
        return None;
    }
    if normalized.len() <= MAX_GENERIC_IDENTITY_TAIL_BYTES {
        return Some(normalized);
    }
    let mut start = normalized.len() - MAX_GENERIC_IDENTITY_TAIL_BYTES;
    while !normalized.is_char_boundary(start) {
        start += 1;
    }
    Some(format!(
        "{GENERIC_IDENTITY_TAIL_TRUNCATED}\n{}",
        &normalized[start..]
    ))
}

pub(crate) fn normalized_repository_path(path: &str) -> String {
    let mut path = path.trim().replace('\\', "/");
    while path.len() > 1 && path.ends_with('/') {
        path.pop();
    }
    let path = path.trim_start_matches("./");
    if path.starts_with('/') {
        // A machine-local absolute path must not make the fingerprint depend
        // on where the checkout lives. The final component is the only part
        // that is repository content.
        path.rsplit('/')
            .find(|segment| !segment.is_empty())
            .unwrap_or("")
            .to_string()
    } else {
        path.to_string()
    }
}

/// A check left to the open plan step that carries it (spec 109 D4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeferredCheck {
    pub check: CheckId,
    /// The plan step's title.
    pub step: String,
}

/// The fast-path build check for a detected Cargo root that no plan step names
/// a build check for (spec 109 D10). Run in the owning root's directory, so a
/// member crate builds only its own package, with its tests, without running
/// them.
pub const CARGO_BUILD_CHECK: &str = "cargo check --tests";

/// The most compiler errors a build check hands the model in full; the rest
/// are counted (spec 109 D10).
pub const MAX_BUILD_ERRORS_SHOWN: usize = 5;

/// The most characters of one error's details the model receives.
pub const MAX_BUILD_ERROR_DETAIL_CHARS: usize = 2_000;

/// One compiler error from a failed build check (spec 109 D10). Built from
/// the run's findings, so its text is already secret-redacted and bounded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildError {
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    /// Repository-relative file the error is located in, when the compiler
    /// named one that exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// The error is located in a file the task never changed, so it may have
    /// been there before the task. An error with no location is never marked.
    #[serde(default, skip_serializing_if = "is_false")]
    pub outside_task: bool,
}

/// A failed build check's errors: the first [`MAX_BUILD_ERRORS_SHOWN`] in
/// full and how many there were in all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildErrors {
    pub total: usize,
    pub shown: Vec<BuildError>,
}

impl BuildErrors {
    /// The errors of a failed run, from its error findings. `changed` is every
    /// file the task changed; an error located elsewhere is marked
    /// [`BuildError::outside_task`]. Paths are resolved the way a check's
    /// findings are (`resolve_finding_path`), against `working_directory`.
    pub fn from_findings(
        repository_root: &Path,
        working_directory: &Path,
        findings: &[Finding],
        changed: &[String],
    ) -> Self {
        let errors: Vec<&Finding> = findings
            .iter()
            .filter(|finding| finding.severity() == Severity::Error)
            .collect();
        let shown = errors
            .iter()
            .take(MAX_BUILD_ERRORS_SHOWN)
            .map(|finding| {
                let path = finding.range().and_then(|range| {
                    crate::finding::resolve_finding_path(
                        repository_root,
                        working_directory,
                        &range.path,
                    )
                });
                BuildError {
                    summary: finding.summary().to_string(),
                    details: finding
                        .details()
                        .map(|details| bounded_chars(details, MAX_BUILD_ERROR_DETAIL_CHARS)),
                    line: path
                        .as_ref()
                        .and(finding.range().map(|range| range.start_line)),
                    outside_task: path
                        .as_ref()
                        .is_some_and(|path| !changed.iter().any(|changed| changed == path)),
                    path,
                }
            })
            .collect();
        Self {
            total: errors.len(),
            shown,
        }
    }
}

/// A failed build check's errors as the model reads them.
pub(crate) fn build_errors_text(check: &CheckId, errors: Option<&BuildErrors>) -> String {
    let Some(errors) = errors.filter(|errors| errors.total > 0) else {
        return format!(
            "{} failed and printed no error Damaian could read.",
            check.label()
        );
    };
    let mut text = vec![format!(
        "{} reported {}:",
        check.label(),
        count(errors.total, "error")
    )];
    for (index, error) in errors.shown.iter().enumerate() {
        let location = match (&error.path, error.line) {
            (Some(path), Some(line)) => format!("{path}:{line}: "),
            (Some(path), None) => format!("{path}: "),
            _ => String::new(),
        };
        let mut entry = format!("{}. {location}{}", index + 1, error.summary);
        if error.outside_task {
            entry.push_str(
                " (in a file this task has not changed: it may have been broken before the task)",
            );
        }
        if let Some(details) = &error.details {
            entry.push('\n');
            entry.push_str(details);
        }
        text.push(entry);
    }
    let rest = errors.total.saturating_sub(errors.shown.len());
    if rest > 0 {
        text.push(format!(
            "…and {rest} more {} not shown.",
            if rest == 1 { "error" } else { "errors" }
        ));
    }
    text.join("\n\n")
}

fn bounded_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut bounded: String = text.chars().take(limit).collect();
    bounded.push_str("\n… (cut)");
    bounded
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// One build check's result in a verification (spec 109 D10): the payload of
/// a `verification_build` event. Never a [`CheckRun`]: the completion gate,
/// `complete_step`, a plan step's evidence and provenance never read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildRecord {
    pub check: CheckId,
    pub outcome: CheckOutcome,
    pub file_hashes: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub generation: u32,
    /// The compiler's errors when the build failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub errors: Option<BuildErrors>,
    /// Not run again: an earlier run covered exactly this tree (spec 109 D6).
    #[serde(default, skip_serializing_if = "is_false")]
    pub reused: bool,
}

impl BuildRecord {
    /// The build ran to an exit and did not pass: the change does not build.
    /// A build that could not run, was declined, blocked, cancelled or killed
    /// says nothing about the code and is not a build failure.
    pub fn failed(&self) -> bool {
        matches!(self.outcome, CheckOutcome::Ran { .. })
            && !self.outcome.is_passed()
            && matches!(
                self.outcome.termination(),
                Some(CheckTermination::Exited { .. })
            )
    }

    /// The same rule as a check's reuse (spec 109 D6): an exited run that
    /// covered exactly the current tree.
    fn reusable_for(&self, current_hashes: &BTreeMap<String, String>, generation: u32) -> bool {
        CheckRun {
            outcome: self.outcome.clone(),
            file_hashes: self.file_hashes.clone(),
            generation: self.generation,
        }
        .reusable_for(current_hashes, generation)
    }

    /// The engine's wording for the report's "Build" row.
    pub fn label(&self) -> String {
        if self.outcome.is_passed() {
            return "builds".to_string();
        }
        if self.failed() {
            let total = self.errors.as_ref().map_or(0, |errors| errors.total);
            return if total == 0 {
                "does not build".to_string()
            } else {
                format!("does not build: {}", count(total, "error"))
            };
        }
        match &self.outcome {
            CheckOutcome::Skipped(reason) => format!("not run: {}", reason.description()),
            CheckOutcome::Environment { termination } => {
                format!("not run: {}", termination.description())
            }
            CheckOutcome::Ran { .. } => match self.outcome.termination() {
                Some(termination) => format!("did not finish: {}", termination.description()),
                None => "did not finish".to_string(),
            },
        }
    }
}

/// A build check as the report shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildReport {
    pub check: CheckId,
    /// `builds`, `does_not_build` or `not_run`.
    pub status: String,
    /// The engine's wording, which a renderer prints as it is.
    pub label: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub reused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub errors: Option<BuildErrors>,
}

impl BuildReport {
    fn from_record(record: &BuildRecord) -> Self {
        let status = if record.outcome.is_passed() {
            "builds"
        } else if record.failed() {
            "does_not_build"
        } else {
            "not_run"
        };
        Self {
            check: record.check.clone(),
            status: status.to_string(),
            label: record.label(),
            reused: record.reused,
            errors: record.errors.clone(),
        }
    }
}

/// The build checks a per-change verification runs first (spec 109 D10): for
/// each root the change touched ([`select_roots`]), the current plan step's
/// build check when it covers that root (its directory is the root or one
/// enclosing it, as D4's coverage rule), else [`CARGO_BUILD_CHECK`] when the
/// root has a Cargo manifest, else none. No list of languages decides
/// anything (D9): a project of any other kind gets a build check only from
/// its plan. De-duplicated, in root order.
pub fn build_checks_for_change(
    map: &RepositoryMap,
    changed: &[String],
    step_build: Option<&CheckId>,
) -> Vec<CheckId> {
    let mut checks: Vec<CheckId> = Vec::new();
    for root in select_roots(map, changed) {
        let enclosing = map.enclosing_roots(&root);
        let check = match step_build.filter(|check| {
            check.working_directory == root || enclosing.contains(&check.working_directory.as_str())
        }) {
            Some(check) => check.clone(),
            None if is_cargo_root(map, &root) => CheckId::new(root.as_str(), CARGO_BUILD_CHECK),
            None => continue,
        };
        if !checks.contains(&check) {
            checks.push(check);
        }
    }
    checks
}

fn is_cargo_root(map: &RepositoryMap, root: &str) -> bool {
    map.roots.iter().any(|candidate| {
        candidate.path == root
            && candidate
                .manifests
                .iter()
                .any(|manifest| manifest.rsplit('/').next() == Some("Cargo.toml"))
    })
}

/// A build check's latest run in the task chain that covered exactly the
/// current tree, to reuse instead of building again (spec 109 D6).
pub fn reusable_build<'a>(
    state: &'a VerificationState,
    check: &CheckId,
    current_hashes: &BTreeMap<String, String>,
    generation: u32,
) -> Option<&'a BuildRecord> {
    state
        .builds
        .get(check)
        .filter(|record| record.reusable_for(current_hashes, generation))
}

/// What the whole verification came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationOutcome {
    Passed,
    /// Nothing failed, but no check ran either: every selected check was
    /// skipped, declined by the user or blocked by policy. Recorded instead
    /// of `Passed`, because an unrun check is never represented as passed
    /// (proposal §3, spec 78).
    NothingVerified,
    Failed,
    RepairLimitExhausted,
    /// Automatic repair stopped because progress stalled before the numeric
    /// limit (spec 102 requirement 7). The report carries the typed reason.
    RepairStalled,
    NoRepairApplied,
    NoChecksAvailable,
    OnlyDocumentationChanged,
    /// Checks still fail, but every failure is one the task started with and
    /// did not change: classified `pre_existing` or `unchanged_failure`
    /// against a real task-start baseline, with nothing introduced (spec 106
    /// requirement 11). Never a pass; it settles through the completion gate,
    /// which names each such check in `accepted_failures`.
    OnlyPreExistingFailures,
    /// A build check after the change failed (spec 109 D10): nothing else
    /// ran and no baseline was taken. The compiler's errors go to the
    /// continuation turn; it settles through the completion gate, which an
    /// unbuilt change cannot pass.
    BuildFailed,
}

impl VerificationOutcome {
    /// The wire and report name, matching the serde representation.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::NothingVerified => "nothing_verified",
            Self::Failed => "failed",
            Self::RepairLimitExhausted => "repair_limit_exhausted",
            Self::RepairStalled => "repair_stalled",
            Self::NoRepairApplied => "no_repair_applied",
            Self::NoChecksAvailable => "no_checks_available",
            Self::OnlyDocumentationChanged => "only_documentation_changed",
            Self::OnlyPreExistingFailures => "only_pre_existing_failures",
            Self::BuildFailed => "build_failed",
        }
    }
}

/// A session event, appended to the log beside the plan it populates.
///
/// One event kind per variant; the wire names are the session-event kinds
/// (`verification_due`, and so on) so a reader of the log sees what appended it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum VerificationEvent {
    #[serde(rename = "verification_due", rename_all = "camelCase")]
    Due {
        task_id: String,
        /// Empty when an approved command, not a patch, made the run due.
        #[serde(default)]
        patch_id: String,
        /// The files an approved command changed (spec 85). A patch's files
        /// are read from its decisions instead, so a patch's `Due` has none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        paths: Vec<String>,
        /// The exact checks a completion verification must run (review follow-up
        /// to R16). Empty for an ordinary patch or command due, which selects
        /// its checks normally. A non-empty list is what keeps an answer-time
        /// floor run from also auto-running a plan-declared check.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        checks: Vec<CheckId>,
    },
    #[serde(rename = "verification_started", rename_all = "camelCase")]
    Started {
        task_id: String,
        attempt: u32,
        checks: Vec<CheckId>,
    },
    #[serde(rename = "verification_check", rename_all = "camelCase")]
    Check {
        task_id: String,
        check: CheckId,
        outcome: CheckOutcome,
        file_hashes: BTreeMap<String, String>,
        /// The mutation-batch generation this run validated (spec 105 §4).
        /// Absent from events written before this spec, so it replays as 0.
        /// Generation 0 is omitted on the wire so a check at the first step
        /// keeps the pre-spec event shape.
        #[serde(default, skip_serializing_if = "is_zero")]
        generation: u32,
    },
    /// A selected check was not run because its latest recorded run covered
    /// exactly the current tree (spec 109 D6). It writes no `Check`: the
    /// recorded run *is* the result, so the completion gate and provenance
    /// read the same `CheckRun` they would have read anyway.
    #[serde(rename = "verification_reused", rename_all = "camelCase")]
    Reused { task_id: String, check: CheckId },
    /// A check that would verify this change was not run because its own open
    /// plan step runs it (spec 105 §4, spec 109 D4). It writes no `Check` and
    /// is not selected: nothing ran, so it is never evidence for the gate or
    /// for `complete_step`. It exists so the report can say where the check
    /// went instead of reading as "no verification has run".
    #[serde(rename = "verification_deferred", rename_all = "camelCase")]
    Deferred {
        task_id: String,
        check: CheckId,
        /// The title of the open plan step that carries the check.
        step: String,
    },
    /// A detected check this change would have selected, not run because a
    /// plan check covers its root and the change's own step has no check that
    /// stands in for it (spec 109 D4). The completion floor runs it once at
    /// the end. Like `Deferred`, never evidence: nothing ran.
    #[serde(
        rename = "verification_deferred_to_completion",
        rename_all = "camelCase"
    )]
    DeferredToCompletion { task_id: String, check: CheckId },
    /// What the project's setups in force decided for this verification (spec
    /// 122). Written after its `Started`, and only while a setup is in force.
    #[serde(rename = "verification_setup", rename_all = "camelCase")]
    Setup {
        task_id: String,
        selection: SetupSelection,
    },
    /// Install and Start commands of a setup were offered. Each is offered once
    /// a session (spec 122 requirement 15).
    #[serde(rename = "verification_setup_offered", rename_all = "camelCase")]
    SetupOffered {
        task_id: String,
        commands: Vec<CheckId>,
    },
    /// What a run of a setup's check showed beside its outcome, written after
    /// its `Check` when it did not pass at once (spec 122 requirement 14).
    #[serde(rename = "verification_setup_run", rename_all = "camelCase")]
    SetupRun { task_id: String, run: SetupRun },
    /// The user chose to leave these failures (spec 122 requirement 14).
    #[serde(rename = "verification_left_failing", rename_all = "camelCase")]
    LeftFailing {
        task_id: String,
        checks: Vec<CheckId>,
    },
    /// A build check's result (spec 109 D10), run (or reused) before anything
    /// else in a per-change verification. Never a `Check`: no `CheckRun` is
    /// written, so the completion gate, `complete_step`, a plan step's later
    /// command exit and provenance never read it.
    #[serde(rename = "verification_build", rename_all = "camelCase")]
    Build {
        task_id: String,
        check: CheckId,
        outcome: CheckOutcome,
        file_hashes: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "is_zero")]
        generation: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        errors: Option<BuildErrors>,
        #[serde(default, skip_serializing_if = "is_false")]
        reused: bool,
    },
    #[serde(rename = "verification_finished", rename_all = "camelCase")]
    Finished {
        task_id: String,
        outcome: VerificationOutcome,
    },
    /// A check's task-local baseline (spec 102 Task 2), taken when the check
    /// first failed (spec 109 D1). Absent from every historical log, so
    /// replay must not invent one.
    #[serde(rename = "verification_baseline", rename_all = "camelCase")]
    Baseline {
        task_id: String,
        check: CheckId,
        baseline: CheckBaseline,
        /// The failing tests the baseline reran by name (spec 109 D3); empty
        /// when it ran the whole check, as every baseline before Task 4 did.
        /// A later failure of a test outside this set is not covered by it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tests: Vec<String>,
    },
    /// The failing tests a narrowed baseline passed, rerun alone on the
    /// current files (spec 114 D3). Written after the check's baseline and
    /// before its provenance; absent from every earlier log, so replay must
    /// not invent one.
    #[serde(rename = "verification_isolated_rerun", rename_all = "camelCase")]
    IsolatedRerun {
        task_id: String,
        check: CheckId,
        /// The failing tests the rerun named.
        tests: Vec<String>,
        /// Those of `tests` that passed alone. Empty unless `outcome` is `ran`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        passed_alone: Vec<String>,
        outcome: IsolatedRerunOutcome,
    },
    /// One post-patch provenance classification (spec 102 Task 3).
    #[serde(rename = "verification_provenance", rename_all = "camelCase")]
    Provenance {
        task_id: String,
        record: CheckProvenanceRecord,
    },
    /// One repair attempt's comparable state (spec 102 Task 4).
    #[serde(rename = "verification_repair_state", rename_all = "camelCase")]
    RepairState {
        task_id: String,
        entry: RepairStateEntry,
    },
    /// The terminal repair-stall transition (spec 102 Task 4). One event
    /// records the current state and the typed reason, and replays as a
    /// finished verification with no due or in-progress run. A separate
    /// state-then-finish pair would leave a crash window in which replay sees
    /// the state but not the stop and could silently restart repair.
    #[serde(rename = "verification_repair_stalled", rename_all = "camelCase")]
    RepairStalled {
        task_id: String,
        entry: RepairStateEntry,
        stall: crate::stagnation::RepairStall,
    },
}

impl VerificationEvent {
    /// A `verification_build` event for `record`.
    pub fn build(task_id: impl Into<String>, record: &BuildRecord) -> Self {
        Self::Build {
            task_id: task_id.into(),
            check: record.check.clone(),
            outcome: record.outcome.clone(),
            file_hashes: record.file_hashes.clone(),
            generation: record.generation,
            errors: record.errors.clone(),
            reused: record.reused,
        }
    }

    /// The task this event belongs to. A `Due` names the task that proposed the
    /// patch; a `Started`/`Check`/`Finished` names the verification turn's own
    /// task, which is why readers take a task chain.
    pub fn task_id(&self) -> &str {
        match self {
            Self::Due { task_id, .. }
            | Self::Started { task_id, .. }
            | Self::Check { task_id, .. }
            | Self::Reused { task_id, .. }
            | Self::Deferred { task_id, .. }
            | Self::DeferredToCompletion { task_id, .. }
            | Self::Setup { task_id, .. }
            | Self::SetupOffered { task_id, .. }
            | Self::SetupRun { task_id, .. }
            | Self::LeftFailing { task_id, .. }
            | Self::Build { task_id, .. }
            | Self::Finished { task_id, .. }
            | Self::Baseline { task_id, .. }
            | Self::IsolatedRerun { task_id, .. }
            | Self::Provenance { task_id, .. }
            | Self::RepairState { task_id, .. }
            | Self::RepairStalled { task_id, .. } => task_id,
        }
    }
}

/// What became of the rerun of a narrowed baseline's tests on the current
/// files (spec 114 D3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IsolatedRerunOutcome {
    /// It ran; the event's `passedAlone` names the tests that passed.
    Ran,
    /// Its command would need approval or is refused by policy, so it did not
    /// run: the rerun never adds a card. Classification is as before.
    Skipped,
    /// The user stopped the turn before or while it ran.
    Cancelled,
    /// It could not run, for an environment reason.
    Unavailable,
}

impl IsolatedRerunOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Ran => "ran",
            Self::Skipped => "skipped",
            Self::Cancelled => "cancelled",
            Self::Unavailable => "unavailable",
        }
    }
}

/// The latest isolated rerun of one check's failing tests (spec 114 D3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IsolatedRerun {
    pub tests: Vec<String>,
    pub passed_alone: Vec<String>,
    pub outcome: IsolatedRerunOutcome,
}

/// A due verification's origin, kept so recovery can say what is waiting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationDue {
    pub task_id: String,
    pub patch_id: String,
    /// Set when an approved command made the run due (spec 85).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// The exact checks this due must run. Empty means select by the normal
    /// per-change or completion rule; non-empty is a completion floor's own
    /// list (review follow-up to R16).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckId>,
}

impl VerificationDue {
    /// An approved command, not a patch, made this run due (spec 85).
    pub fn from_command(&self) -> bool {
        self.patch_id.is_empty()
    }

    /// The model said that the task is done, so this run is its last. It names
    /// the checks that are left, or nothing at all when none is required (spec
    /// 128). A command's run always has the files that it changed.
    pub(crate) fn is_at_the_end(&self) -> bool {
        !self.checks.is_empty() || (self.patch_id.is_empty() && self.paths.is_empty())
    }
}

/// How many repairs in a row led to the latest attempt, which is what the
/// repair limit bounds (spec 23 `context.md` §5). A patch that is no repair
/// starts again at none, however many attempts the session has had.
///
/// A repair is proposed in the task of the verification it answers, before that
/// one finished, or in a task the user started for it. `is_repair_task` says
/// whether a task was started to verify or to repair; one of these that never
/// verified anything itself was started to repair.
pub fn repairs_in_a_row<'a>(
    events: impl IntoIterator<Item = &'a VerificationEvent>,
    is_repair_task: impl Fn(&str) -> bool,
) -> u32 {
    let mut repairs = 0u32;
    let mut open = None;
    let mut verified = BTreeSet::new();
    let mut due_for_repair = None;
    for event in events {
        match event {
            VerificationEvent::Due { task_id, .. } => {
                let task = task_id.as_str();
                due_for_repair =
                    Some(open == Some(task) || (is_repair_task(task) && !verified.contains(task)));
            }
            VerificationEvent::Started { task_id, .. } => {
                // Without a new `Due` this is the same attempt, started again.
                match due_for_repair.take() {
                    Some(true) => repairs = repairs.saturating_add(1),
                    Some(false) => repairs = 0,
                    None => {}
                }
                open = Some(task_id.as_str());
                verified.insert(task_id.as_str());
            }
            VerificationEvent::Finished { task_id, .. } => {
                open = None;
                verified.insert(task_id.as_str());
            }
            _ => {}
        }
    }
    repairs
}

/// Everything the events say, folded once.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VerificationState {
    /// A `Due` with no later `Finished`. Starting a run does not clear it: an
    /// interrupted verification is still due, which is what makes recovery
    /// offer it again.
    pub due: Option<VerificationDue>,
    /// The attempt of the latest `Started`, counted over the whole session.
    /// Attempt 0 is its first verification. The repair limit counts
    /// [`repairs_in_a_row`] instead.
    pub attempt: u32,
    /// Selected checks in first-selected order.
    pub selected: Vec<CheckId>,
    /// The latest outcome and file hashes per check.
    pub checks: BTreeMap<CheckId, CheckRun>,
    /// Checks that passed at an earlier attempt and are failing now.
    pub regressions: Vec<CheckId>,
    /// The last `Finished` outcome, cleared by a new `Started`.
    pub finished: Option<VerificationOutcome>,
    /// The task-local baseline per check (spec 102). Empty for every log
    /// written before this spec, and replay leaves it empty rather than
    /// guessing a provenance.
    pub baselines: BTreeMap<CheckId, CheckBaseline>,
    /// The failing tests each baseline in `baselines` reran by name; absent
    /// when it ran the whole check (spec 109 D3).
    pub baseline_tests: BTreeMap<CheckId, Vec<String>>,
    /// The isolated rerun of each check's failing tests after its latest run
    /// (spec 114 D3), cleared by a later run of the same check, so a rerun
    /// never speaks for a run it did not follow.
    pub isolated_reruns: BTreeMap<CheckId, IsolatedRerun>,
    /// The latest post-patch classification per check (spec 102).
    pub provenance: BTreeMap<CheckId, CheckProvenanceRecord>,
    /// The bounded repair-state window, oldest first (spec 102 requirement 7).
    pub repair_history: Vec<RepairStateEntry>,
    /// The latest terminal repair stall, cleared by a new `Started`. Only a
    /// `RepairStalled` event sets it; no reader derives it from a check count.
    pub repair_stall: Option<crate::stagnation::RepairStall>,
    /// A `Started` with no later `Finished`. Distinct from `due`, which stays
    /// set until a `Finished` too: a run can be both due and in progress, and
    /// the completion gate reports each fact it can see.
    pub in_progress: bool,
    /// Checks the latest attempt reused instead of running (spec 109 D6),
    /// cleared by a new `Started` and by a later run of the same check.
    pub reused: BTreeSet<CheckId>,
    /// Checks the latest attempt left to their open plan step, with that
    /// step's title (spec 109 D4), cleared by a new `Started` and by a later
    /// run of the same check. Never evidence: nothing ran.
    pub deferred: BTreeMap<CheckId, String>,
    /// Detected checks the latest attempt left to the completion floor because
    /// a plan check covers their root and the change's step has none (spec 109
    /// D4); cleared like `deferred`. Never evidence.
    pub deferred_to_completion: BTreeSet<CheckId>,
    /// What the setups in force decided for the latest attempt that had any.
    pub setup: Option<SetupSelection>,
    /// The Install and Start commands offered so far (spec 122).
    pub setup_offered: BTreeSet<CheckId>,
    /// What the latest run of a setup's check showed, when it did not pass at
    /// once. Cleared by a later run of the check.
    pub setup_runs: BTreeMap<CheckId, SetupRun>,
    /// Failures the user chose to leave, cleared the same way.
    pub left_failing: BTreeSet<CheckId>,
    /// The latest run of each build check (spec 109 D10), for reuse. Kept
    /// apart from `checks`: a build is never a check run.
    pub builds: BTreeMap<CheckId, BuildRecord>,
    /// The build checks of the latest attempt, in the order recorded; cleared
    /// by a new `Started`.
    pub build_results: Vec<BuildRecord>,
    /// Checks the latest attempt selected, ran or reused; cleared by a new
    /// `Started`. `checks` keeps the results of earlier attempts too, and
    /// those are not this attempt's.
    this_attempt: BTreeSet<CheckId>,
    /// Private so the state cannot be constructed by hand into a shape the
    /// events do not support; the report's honesty rests on the fold.
    passed_before: BTreeSet<CheckId>,
    /// Checks whose `provenance` record was written after their latest run.
    /// A newer `Check` with no classification of its own (an interrupted
    /// verification) leaves the older verdict in `provenance` but not here, so
    /// it can never vouch for a run it did not see (spec 106 Task 1).
    provenance_current: BTreeSet<CheckId>,
}

impl VerificationState {
    /// How a setup's check was stopped, when its latest run did not end by
    /// itself. Such a run is neither passed nor failed (spec 122 requirement
    /// 14).
    pub(crate) fn unfinished_setup_check(&self, check: &CheckId) -> Option<CheckTermination> {
        self.setup.as_ref()?.check(check)?;
        let CheckOutcome::Ran { .. } = &self.checks.get(check)?.outcome else {
            return None;
        };
        self.checks[check].outcome.termination().filter(|ending| {
            matches!(
                ending,
                CheckTermination::Signalled
                    | CheckTermination::TimedOut
                    | CheckTermination::Cancelled
            )
        })
    }

    /// Why a setup's check could not run, for the user.
    pub(crate) fn setup_trouble(&self, check: &CheckId) -> Option<String> {
        let in_docker = self.setup.as_ref()?.check(check)?.runs_in_docker();
        Some(
            self.setup_runs
                .get(check)?
                .trouble
                .as_ref()?
                .text(in_docker),
        )
    }

    /// Whether a setup's check could not run, so that it has not failed (spec
    /// 122 requirement 15).
    fn setup_check_could_not_run(&self, check: &CheckId) -> bool {
        self.setup_runs.contains_key(check)
            && matches!(
                self.checks.get(check).map(|run| &run.outcome),
                Some(CheckOutcome::Environment { .. })
            )
    }

    /// The provenance record classifying `check`'s latest run, or `None` when
    /// the check has no classification or ran again after its latest one.
    pub fn current_provenance(&self, check: &CheckId) -> Option<&CheckProvenanceRecord> {
        if self.provenance_current.contains(check) {
            self.provenance.get(check)
        } else {
            None
        }
    }

    /// Whether the latest attempt selected, ran or reused this check.
    pub fn is_of_this_attempt(&self, check: &CheckId) -> bool {
        self.this_attempt.contains(check)
    }

    /// Whether all that is known about a check is an earlier attempt's run on
    /// files that have changed since. Such a run says nothing about the current
    /// files, so it is no failure of this attempt: it is not compared with the
    /// state before the task, not classified, and does not decide the outcome.
    /// The completion gate still asks for a new run when the check is required.
    pub fn is_only_known_from_earlier_files(
        &self,
        check: &CheckId,
        current_hashes: &BTreeMap<String, String>,
        current_generation: u32,
    ) -> bool {
        !self.is_of_this_attempt(check)
            && self
                .checks
                .get(check)
                .is_some_and(|run| run.is_stale(current_hashes, current_generation))
    }

    /// Whether the latest attempt left this check to its plan step or to the
    /// end of the task.
    fn is_left_for_later(&self, check: &CheckId) -> bool {
        self.deferred.contains_key(check) || self.deferred_to_completion.contains(check)
    }

    /// Apply one event. Public so a reader that replays a log in batches gets
    /// exactly the state a single fold produces.
    pub fn apply(&mut self, event: &VerificationEvent) {
        match event {
            VerificationEvent::Due {
                task_id,
                patch_id,
                paths,
                checks,
            } => {
                self.due = Some(VerificationDue {
                    task_id: task_id.clone(),
                    patch_id: patch_id.clone(),
                    paths: paths.clone(),
                    checks: checks.clone(),
                });
            }
            VerificationEvent::Started {
                attempt, checks, ..
            } => {
                self.attempt = *attempt;
                self.finished = None;
                self.repair_stall = None;
                self.in_progress = true;
                self.reused.clear();
                self.deferred.clear();
                self.deferred_to_completion.clear();
                self.build_results.clear();
                self.this_attempt = checks.iter().cloned().collect();
                for check in checks {
                    if !self.selected.contains(check) {
                        self.selected.push(check.clone());
                    }
                }
            }
            VerificationEvent::Check {
                check,
                outcome,
                file_hashes,
                generation,
                ..
            } => {
                if passing(outcome) {
                    self.passed_before.insert(check.clone());
                }
                self.provenance_current.remove(check);
                self.isolated_reruns.remove(check);
                self.setup_runs.remove(check);
                self.left_failing.remove(check);
                self.reused.remove(check);
                self.deferred.remove(check);
                self.deferred_to_completion.remove(check);
                self.this_attempt.insert(check.clone());
                self.checks.insert(
                    check.clone(),
                    CheckRun {
                        outcome: outcome.clone(),
                        file_hashes: file_hashes.clone(),
                        generation: *generation,
                    },
                );
            }
            VerificationEvent::Reused { check, .. } => {
                // Deliberately leaves `checks`, `passed_before` and
                // `provenance_current` alone: nothing ran, so the recorded run
                // and its classification stay exactly what they were.
                if !self.selected.contains(check) {
                    self.selected.push(check.clone());
                }
                self.reused.insert(check.clone());
                self.this_attempt.insert(check.clone());
            }
            VerificationEvent::Deferred { check, step, .. } => {
                // Not selected and not a run: the report names it, the gate
                // and provenance never see it.
                self.deferred.insert(check.clone(), step.clone());
            }
            VerificationEvent::DeferredToCompletion { check, .. } => {
                self.deferred_to_completion.insert(check.clone());
            }
            VerificationEvent::Setup { selection, .. } => {
                self.selected
                    .retain(|check| !selection.dropped.contains(check));
                self.checks
                    .retain(|check, _| !selection.dropped.contains(check));
                self.setup = Some(selection.clone());
            }
            VerificationEvent::SetupOffered { commands, .. } => {
                self.setup_offered.extend(commands.iter().cloned());
            }
            VerificationEvent::SetupRun { run, .. } => {
                self.setup_runs.insert(run.check.clone(), run.clone());
            }
            VerificationEvent::LeftFailing { checks, .. } => {
                self.left_failing.extend(checks.iter().cloned());
            }
            VerificationEvent::Build {
                check,
                outcome,
                file_hashes,
                generation,
                errors,
                reused,
                ..
            } => {
                // Not selected and not a `CheckRun`: the gate, provenance and
                // baselines never see a build.
                let record = BuildRecord {
                    check: check.clone(),
                    outcome: outcome.clone(),
                    file_hashes: file_hashes.clone(),
                    generation: *generation,
                    errors: errors.clone(),
                    reused: *reused,
                };
                self.build_results
                    .retain(|existing| &existing.check != check);
                self.build_results.push(record.clone());
                self.builds.insert(check.clone(), record);
            }
            VerificationEvent::Finished { outcome, .. } => {
                self.due = None;
                self.finished = Some(*outcome);
                self.repair_stall = None;
                self.in_progress = false;
            }
            VerificationEvent::Baseline {
                check,
                baseline,
                tests,
                ..
            } => {
                self.baselines.insert(check.clone(), baseline.clone());
                if tests.is_empty() {
                    self.baseline_tests.remove(check);
                } else {
                    self.baseline_tests.insert(check.clone(), tests.clone());
                }
            }
            VerificationEvent::IsolatedRerun {
                check,
                tests,
                passed_alone,
                outcome,
                ..
            } => {
                self.isolated_reruns.insert(
                    check.clone(),
                    IsolatedRerun {
                        tests: tests.clone(),
                        passed_alone: passed_alone.clone(),
                        outcome: *outcome,
                    },
                );
            }
            VerificationEvent::Provenance { record, .. } => {
                self.provenance.insert(record.check.clone(), record.clone());
                self.provenance_current.insert(record.check.clone());
            }
            VerificationEvent::RepairState { entry, .. }
            | VerificationEvent::RepairStalled { entry, .. } => {
                self.repair_history.push(entry.clone());
                if self.repair_history.len() > MAX_REPAIR_STATE_ENTRIES {
                    let excess = self.repair_history.len() - MAX_REPAIR_STATE_ENTRIES;
                    self.repair_history.drain(0..excess);
                }
                if let VerificationEvent::RepairStalled { stall, .. } = event {
                    // One event: the state, the typed stop, and the cleared
                    // due/in-progress facts are all durable at the same log
                    // position, so replay cannot see half of them.
                    self.repair_stall = Some(stall.clone());
                    self.finished = Some(VerificationOutcome::RepairStalled);
                    self.due = None;
                    self.in_progress = false;
                }
            }
        }
        self.regressions = self
            .checks
            .iter()
            .filter(|(check, run)| {
                !passing(&run.outcome)
                    && !run
                        .outcome
                        .termination()
                        .is_some_and(|termination| termination.is_environment_failure())
                    && self.passed_before.contains(*check)
            })
            .map(|(check, _)| check.clone())
            .collect();
    }
}

/// Replay the log into the state the report reads.
pub fn fold_verification<'a>(
    events: impl IntoIterator<Item = &'a VerificationEvent>,
) -> VerificationState {
    let mut state = VerificationState::default();
    for event in events {
        state.apply(event);
    }
    state
}

/// `Some(0)` and nothing else. The comment is the rule: `None` means killed or
/// signalled, so it is unknown, and unknown is not passed.
fn passing(outcome: &CheckOutcome) -> bool {
    outcome.is_passed()
}

fn is_zero(generation: &u32) -> bool {
    *generation == 0
}

fn failure_reason(exit_code: Option<i32>) -> String {
    match exit_code {
        Some(code) => format!("exit code {code}"),
        None => "killed or signalled".to_string(),
    }
}

/// A check that ran and did not pass, with the reason the report prints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailedCheck {
    pub check: CheckId,
    pub reason: String,
}

/// A check that did not run, with the reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedCheck {
    pub check: CheckId,
    pub reason: SkipReason,
    /// The engine's wording for `reason`. A renderer prints this and does not
    /// re-derive a label from the enum.
    #[serde(default)]
    pub reason_label: String,
}

/// What a verification came to, in the user's terms (spec 114 D1). The kinds
/// are listed in precedence order: when several apply, the first wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerdictKind {
    /// The change does not build.
    BuildFailed,
    /// A check has findings this task introduced.
    CausedByTask,
    /// Environment, uncertain or unknown failures, and nothing introduced.
    CauseUnknown,
    /// Only failures that were there before this task's changes.
    NotCausedByTask,
    /// Nothing failed, but something is due, missing, skipped or unfinished.
    NotVerified,
    Passed,
}

impl VerdictKind {
    /// The wire name, matching the serde representation.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::BuildFailed => "build_failed",
            Self::CausedByTask => "caused_by_task",
            Self::CauseUnknown => "cause_unknown",
            Self::NotCausedByTask => "not_caused_by_task",
            Self::NotVerified => "not_verified",
            Self::Passed => "passed",
        }
    }
}

/// The engine's verdict on a verification (spec 114 requirement 1). A
/// renderer prints `headline` and `detail` verbatim and never derives them
/// from the outcome, the provenance groups or a check count.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Verdict {
    pub kind: VerdictKind,
    pub headline: String,
    /// One sentence: what happens next, or what the user can do.
    pub detail: String,
}

/// One baseline the report compared a failed check against (spec 114 D5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportBaseline {
    pub check: CheckId,
    /// The recorded baseline's wire word: `passed`, `failed`, `declined`,
    /// `uncertain` or `unavailable`.
    pub result: String,
    /// The failing tests it reran by name; empty when the whole check ran.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tests: Vec<String>,
    /// The engine's line, for example "Before this task's changes: cargo test
    /// (repository root) failed".
    pub label: String,
}

/// What the checks of one subproject came to (spec 122 requirement 13).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubprojectState {
    Passed,
    Failed,
    /// No check ran for its files: there is none, it is left for later, or it
    /// could not start. Reported, and never a reason to hold the task back.
    NotChecked,
    /// A check was stopped, has no recorded result, or ran before the latest
    /// change. Neither passed nor failed.
    NotFinished,
    Declined,
}

impl SubprojectState {
    /// The state after the subproject's name, as in "api — not checked".
    pub fn label(&self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::NotChecked => "not checked",
            Self::NotFinished => "not finished",
            Self::Declined => "declined",
        }
    }

    /// The state as the end of a sentence, as in "api was not checked".
    fn phrase(&self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::NotChecked => "was not checked",
            Self::NotFinished => "did not finish",
            Self::Declined => "was declined",
        }
    }

    fn of_run(run: &CheckRun, stale: bool) -> Self {
        if stale {
            return Self::NotFinished;
        }
        if passing(&run.outcome) {
            return Self::Passed;
        }
        match run.outcome.termination() {
            None => match run.outcome {
                CheckOutcome::Skipped(SkipReason::DeclinedByUser) => Self::Declined,
                _ => Self::NotChecked,
            },
            Some(termination) if termination.is_environment_failure() => Self::NotChecked,
            Some(CheckTermination::Exited { .. }) => Self::Failed,
            Some(_) => Self::NotFinished,
        }
    }

    /// The state of several checks together. One failure decides, and a check
    /// that did not run keeps the others' pass from standing for all.
    fn of_all(states: &[Self]) -> Self {
        let any = |state| states.contains(&state);
        if any(Self::Failed) {
            Self::Failed
        } else if any(Self::NotFinished) || (any(Self::NotChecked) && any(Self::Passed)) {
            Self::NotFinished
        } else if any(Self::Declined) {
            Self::Declined
        } else if any(Self::Passed) && !any(Self::NotChecked) {
            Self::Passed
        } else {
            Self::NotChecked
        }
    }
}

/// One touched part of a project that holds several repositories (spec 122
/// requirements 4 and 13).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubprojectResult {
    /// `""` for the parent folder's own files.
    pub path: String,
    /// What a renderer prints: the path, or the parent folder's name.
    pub name: String,
    /// The changed files in it, documentation left out.
    pub files: Vec<String>,
    pub state: SubprojectState,
    /// The checks that ran, or were to run, in it.
    pub checks: Vec<CheckId>,
}

/// The engine's own sentences for the report card (spec 122 Task 9): each
/// field of Task 8, each touched subproject and each check left to run. The
/// page prints them verbatim and decides nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportDisplay {
    pub subprojects: Vec<String>,
    pub not_run: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub could_not_run: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unreliable: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub undecided: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left_failing: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub without_tests: Option<String>,
}

/// Proposal §5.7's report, as data and as text.
///
/// The four partitions — `passed`, `failed`, `skipped`, `stale` — together hold
/// every selected check exactly once. `behaviour_verified` is an additional
/// statement about browser checks, not a fifth partition, so a check can be
/// both passed and behaviour-verified.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationReport {
    pub files_changed: Vec<String>,
    pub passed: Vec<CheckId>,
    pub failed: Vec<FailedCheck>,
    pub skipped: Vec<SkippedCheck>,
    pub stale: Vec<CheckId>,
    /// Checks the latest verification did not run because their recorded
    /// result covered exactly the current tree (spec 109 D6). Not a fifth
    /// partition: each is also in `passed` or `failed` by its recorded result.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reused: Vec<CheckId>,
    /// Checks that would verify this change but were left to the open plan
    /// step that carries them (spec 109 D4, spec 105 §4). Not run, not
    /// passed, never evidence; the report says so in plain words.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deferred: Vec<DeferredCheck>,
    /// Detected checks left to the completion floor: a plan check covers their
    /// root and the change's own step has no check standing in for them
    /// (spec 109 D4). Not run, never evidence.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deferred_to_completion: Vec<CheckId>,
    /// The build checks the latest verification ran or reused first (spec
    /// 109 D10). Feedback, never evidence: not one of the partitions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub builds: Vec<BuildReport>,
    pub behaviour_verified: Vec<String>,
    pub unverified_steps: Vec<String>,
    pub regressions: Vec<CheckId>,
    pub outcome: Option<VerificationOutcome>,
    /// Verification is due and has not run. The summary must never say
    /// "complete" while this holds.
    pub due: bool,
    /// The engine-owned provenance partitions (spec 102 requirement 9). Every
    /// failing result and every environment refusal appears in exactly one
    /// group; only the two eligible groups produce repair targets.
    #[serde(default)]
    pub provenance: Vec<crate::provenance::ProvenancePartition>,
    /// The normalized introduced evidence a repair turn may receive. Empty means
    /// no automatic repair: pre-existing, environment and unknown failures all
    /// stay out of this list.
    #[serde(default)]
    pub repair_targets: Vec<crate::provenance::RepairTarget>,
    /// Flattened engine-owned actions for the panel and CLI.
    #[serde(default)]
    pub actions: Vec<crate::provenance::VerificationAction>,
    /// The typed stop when automatic repair stalled (spec 102 requirement 7).
    /// The reason, label, explanation and action are engine data; a shell
    /// prints them and never infers a stall kind from a check count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair_stall: Option<crate::stagnation::RepairStall>,
    /// The engine's verdict (spec 114 requirement 1). Every report built now
    /// has one; a report stored before that spec has none, and reading it
    /// back does not invent one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<Verdict>,
    /// The baselines the failed checks were compared against (spec 114 D5).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub baselines: Vec<ReportBaseline>,
    /// The touched parts of a project that holds several repositories, sorted
    /// by path (spec 122 requirement 13). Empty for a single repository, whose
    /// report says nothing about subprojects.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subprojects: Vec<SubprojectResult>,
    /// Checks of the project's setup that did not run by themselves (spec 122
    /// requirement 14). Not run, never evidence, and no reason to hold the task
    /// back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offered: Vec<OfferedCheck>,
    /// The checks above that ran some of the tests only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related: Vec<CheckId>,
    /// Checks left for the end of the task because they ask every time
    /// (requirement 12).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting: Vec<CheckId>,
    /// A worker's checks that run in Docker (requirement 26).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<CheckId>,
    /// Checks in `failed` that were stopped, so they neither passed nor failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_finished: Vec<CheckId>,
    /// Checks of a setup in `failed` that could not run, for example because a
    /// tool is missing or a container is stopped (spec 122 requirement 15).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub could_not_run: Vec<CheckId>,
    /// Checks in `passed` that failed first and passed when run again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unreliable: Vec<CheckId>,
    /// Checks in `failed` that the user is asked about: Try to fix, or Leave
    /// them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub undecided: Vec<CheckId>,
    /// Checks in `failed` that the user chose to leave.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_failing: Vec<CheckId>,
    /// "No test covers this change", when the setup has none for it
    /// (requirement 20).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub without_tests: Option<String>,
}

impl VerificationReport {
    /// [`Self::build`] for the project `map` describes. When the opened folder
    /// holds several repositories, the report also names each touched one and
    /// what its checks came to, and the verdict follows. `parent_name` stands
    /// for the opened folder's own files.
    pub fn build_for_project(
        state: &VerificationState,
        plan: &TaskPlan,
        files_changed: &[String],
        current_hashes: &BTreeMap<String, String>,
        map: &RepositoryMap,
        parent_name: &str,
    ) -> Self {
        let mut report = Self::build(state, plan, files_changed, current_hashes);
        report.subprojects =
            subproject_results(state, plan, files_changed, current_hashes, map, parent_name);
        if !report.subprojects.is_empty() {
            report.verdict = Some(report.compute_verdict());
        }
        report
    }

    /// Build the report from the folded state.
    ///
    /// Staleness is decided **before** a ran check is sorted into passed or
    /// failed: a check whose files no longer match is in `stale` whatever its
    /// exit code was, because it did not verify the current state.
    pub fn build(
        state: &VerificationState,
        plan: &TaskPlan,
        files_changed: &[String],
        current_hashes: &BTreeMap<String, String>,
    ) -> Self {
        let current_generation = plan.mutation_generation();
        let mut report = Self {
            files_changed: files_changed.to_vec(),
            passed: Vec::new(),
            failed: Vec::new(),
            skipped: Vec::new(),
            stale: Vec::new(),
            reused: state
                .selected
                .iter()
                .filter(|check| state.reused.contains(*check))
                .cloned()
                .collect(),
            deferred: state
                .deferred
                .iter()
                .map(|(check, step)| DeferredCheck {
                    check: check.clone(),
                    step: step.clone(),
                })
                .collect(),
            deferred_to_completion: state.deferred_to_completion.iter().cloned().collect(),
            builds: state
                .build_results
                .iter()
                .map(BuildReport::from_record)
                .collect(),
            behaviour_verified: Vec::new(),
            unverified_steps: plan
                .steps
                .iter()
                .filter(|step| step.is_unverified())
                .map(|step| step.title.clone())
                .collect(),
            regressions: state.regressions.clone(),
            outcome: state.finished,
            due: state.due.is_some(),
            provenance: Vec::new(),
            repair_targets: Vec::new(),
            actions: Vec::new(),
            repair_stall: state.repair_stall.clone(),
            verdict: None,
            baselines: Vec::new(),
            subprojects: Vec::new(),
            offered: Vec::new(),
            related: Vec::new(),
            waiting: Vec::new(),
            left_out: Vec::new(),
            not_finished: Vec::new(),
            could_not_run: Vec::new(),
            unreliable: Vec::new(),
            undecided: Vec::new(),
            left_failing: Vec::new(),
            without_tests: None,
        };
        if let Some(setup) = &state.setup {
            // A check that ran after all, as the plan's, the user's or the
            // model's own command, is no offer any more.
            report.offered = setup
                .offered()
                .filter(|offer| {
                    !state.selected.contains(&offer.check)
                        && !matches!(
                            current_command_evidence(plan, &offer.check),
                            Some(CommandEvidence::Exit(Some(_)))
                        )
                })
                .cloned()
                .collect();
            report.related = state
                .selected
                .iter()
                .filter(|check| {
                    setup
                        .check(check)
                        .is_some_and(|known| known.scope == CheckScope::Related)
                })
                .cloned()
                .collect();
            report.waiting = setup
                .waiting
                .iter()
                .filter(|check| !state.selected.contains(check))
                .cloned()
                .collect();
            report.left_out = setup.left_out().cloned().collect();
            report.without_tests = no_test_covers(setup);
        }
        for check in &state.selected {
            let Some(run) = state.checks.get(check) else {
                // Selected, but the log holds no result — an interrupted
                // verification. It belongs in `failed`, never in `passed`.
                report.failed.push(FailedCheck {
                    check: check.clone(),
                    reason: "no result was recorded".to_string(),
                });
                continue;
            };
            // The report already names it as left for later, which is what
            // happens next. Its old result would only repeat it as stale.
            if state.is_left_for_later(check) && run.is_stale(current_hashes, current_generation) {
                continue;
            }
            match &run.outcome {
                CheckOutcome::Skipped(reason) => report.skipped.push(SkippedCheck {
                    check: check.clone(),
                    reason: reason.clone(),
                    reason_label: reason.description(),
                }),
                CheckOutcome::Environment { termination } => {
                    if run.is_stale(current_hashes, current_generation) {
                        report.stale.push(check.clone());
                        continue;
                    }
                    let reason = if state.setup_check_could_not_run(check) {
                        report.could_not_run.push(check.clone());
                        format!(
                            "could not run: {}",
                            state
                                .setup_trouble(check)
                                .unwrap_or_else(|| termination.description())
                        )
                    } else {
                        termination.description()
                    };
                    report.failed.push(FailedCheck {
                        check: check.clone(),
                        reason,
                    });
                }
                CheckOutcome::Ran { exit_code, .. } => {
                    if run.is_stale(current_hashes, current_generation) {
                        report.stale.push(check.clone());
                        continue;
                    }
                    if passing(&run.outcome) {
                        report.passed.push(check.clone());
                        if state.setup_runs.get(check).is_some_and(|run| run.ran_again) {
                            report.unreliable.push(check.clone());
                        }
                        if check.is_browser() {
                            report.behaviour_verified.push(check.label());
                        }
                    } else {
                        // A browser check's "exit code" is the diagnostic's
                        // verdict, not a process exit; saying "exit code 1"
                        // would describe a command that never ran.
                        let reason = if check.is_browser() {
                            "the page reported errors".to_string()
                        } else if let Some(ending) = state.unfinished_setup_check(check) {
                            report.not_finished.push(check.clone());
                            let still_running = state
                                .setup
                                .as_ref()
                                .and_then(|setup| setup.check(check))
                                .and_then(may_go_on_in_a_container)
                                .unwrap_or_default();
                            format!("not finished: {}{still_running}", ending.description())
                        } else {
                            failure_reason(*exit_code)
                        };
                        report.failed.push(FailedCheck {
                            check: check.clone(),
                            reason,
                        });
                    }
                }
            }
        }
        // The provenance view is built from durable classifications. A failing
        // check with no record is a historical log or an interrupted write: it
        // is reported as unknown (or environment, when its stored termination
        // says so) rather than guessed from a baseline that replay cannot read.
        let mut entries = Vec::new();
        for check in &state.selected {
            let Some(run) = state.checks.get(check) else {
                continue;
            };
            if passing(&run.outcome)
                || run.is_stale(current_hashes, current_generation)
                || report.not_finished.contains(check)
                || report.could_not_run.contains(check)
            {
                continue;
            }
            let Some(termination) = run.outcome.termination() else {
                // Declined by the user, or no running browser target: not a
                // failure with a provenance.
                continue;
            };
            let baseline = state.baselines.get(check);
            let tests = state
                .baseline_tests
                .get(check)
                .map(Vec::as_slice)
                .unwrap_or_default();
            if let Some(recorded) = baseline {
                report.baselines.push(ReportBaseline {
                    check: check.clone(),
                    result: baseline_result_word(recorded).to_string(),
                    tests: tests.to_vec(),
                    label: baseline_finished_label(baseline_result_word(recorded), &check.label()),
                });
            }
            if let Some(record) = state.provenance.get(check) {
                // The table of spec 122 requirement 14 decides about a setup's
                // check that ran twice and that nothing could be compared with.
                let ran_twice = state.setup_runs.get(check).filter(|run| {
                    run.ran_again && record.provenance == FailureProvenance::UnknownProvenance
                });
                let line = match ran_twice {
                    None => baseline_line(record.provenance, baseline, tests),
                    Some(_) if state.left_failing.contains(check) => {
                        report.left_failing.push(check.clone());
                        "You chose to leave it; it may have failed before this task".to_string()
                    }
                    Some(run) if run.files.is_empty() => {
                        report.undecided.push(check.clone());
                        "Nothing Damaian found shows that this task caused it, so it may have failed before".to_string()
                    }
                    Some(run) => format!(
                        "It failed twice, and its output names {}, which this task changed",
                        run.files.join(", ")
                    ),
                };
                let mut entry = ProvenanceCheck::new(
                    check.clone(),
                    provenance_reason(&record.termination, record.findings.len()),
                    record.termination.clone(),
                    Some(record.fingerprint.clone()),
                    record.findings.clone(),
                    record.introduced.clone(),
                )
                .with_baseline(line);
                if let Some(run) = ran_twice.filter(|_| !state.left_failing.contains(check)) {
                    entry.named_files = run.files.clone();
                }
                entries.push((record.provenance, entry));
            } else {
                let provenance = if termination.is_environment_failure() {
                    FailureProvenance::EnvironmentFailure
                } else {
                    FailureProvenance::UnknownProvenance
                };
                entries.push((
                    provenance,
                    ProvenanceCheck::new(
                        check.clone(),
                        provenance_reason(&termination, 0),
                        termination,
                        None,
                        Vec::new(),
                        Vec::new(),
                    )
                    .with_baseline(baseline_line(provenance, baseline, tests)),
                ));
            }
        }
        // A stall is terminal for automatic repair: the introduced failures
        // stay visible in their provenance partition, but no target can reach
        // a repair turn and the redundant proposal is never offered.
        report.repair_targets = if report.repair_stall.is_some() {
            Vec::new()
        } else {
            repair_targets(&entries)
        };
        report.provenance = build_partitions(entries);
        report.say_what_follows_two_runs();
        report.actions = report
            .provenance
            .iter()
            .filter_map(|partition| partition.action.clone())
            .collect();
        if let Some(stall) = &report.repair_stall {
            // The part of the report that says a repair started is false once
            // it stalled; the engine's stall action replaces it.
            report.actions.retain(|action| {
                !matches!(
                    action.kind,
                    crate::provenance::VerificationActionKind::ReviewIntroducedFailure
                )
            });
            report.actions.push(stall.action.clone());
        }
        if !report.undecided.is_empty() && report.repair_stall.is_none() {
            report.actions.extend(undecided_actions(&report.undecided));
        }
        report.verdict = Some(report.compute_verdict());
        report
    }

    /// The group of failures of unknown cause says that no repair was made and
    /// asks for a baseline. Neither holds for a setup's check that ran twice
    /// (spec 122 requirement 14).
    fn say_what_follows_two_runs(&mut self) {
        let decided = |check: &ProvenanceCheck| {
            !check.named_files.is_empty()
                || self.undecided.contains(&check.check)
                || self.left_failing.contains(&check.check)
        };
        for partition in self
            .provenance
            .iter_mut()
            .filter(|partition| partition.provenance == FailureProvenance::UnknownProvenance)
        {
            let others: Vec<CheckId> = partition
                .checks
                .iter()
                .filter(|check| !decided(check))
                .map(|check| check.check.clone())
                .collect();
            if others.len() == partition.checks.len() {
                continue;
            }
            partition.summary = "Damaian could not compare these with the code before the task. It repairs only what fails twice and names a file the task changed.".to_string();
            partition.repair_eligible = partition
                .checks
                .iter()
                .any(|check| !check.named_files.is_empty());
            partition.action = (!others.is_empty())
                .then(|| crate::provenance::provenance_action(partition.provenance, &others))
                .flatten();
        }
    }

    /// Spec 114 D1: the one verdict, in precedence order `build_failed` >
    /// `caused_by_task` > `cause_unknown` > `not_caused_by_task` >
    /// `not_verified` > `passed`. Computed once, from the report's own data.
    fn compute_verdict(&self) -> Verdict {
        let verdict = |kind, headline: String, detail: &str| Verdict {
            kind,
            headline,
            detail: detail.to_string(),
        };
        if self.outcome == Some(VerificationOutcome::BuildFailed) {
            return verdict(
                VerdictKind::BuildFailed,
                format!(
                    "The change does not build{}",
                    self.in_subprojects(|check| {
                        self.builds
                            .iter()
                            .any(|build| build.check == *check && build.status == "does_not_build")
                    })
                ),
                "No other check ran; the build errors go back to the model to fix first.",
            );
        }
        let checks_in = |classes: &[FailureProvenance]| -> usize {
            self.provenance
                .iter()
                .filter(|partition| classes.contains(&partition.provenance))
                .map(|partition| partition.checks.len())
                .sum()
        };
        let in_classes = |classes: &[FailureProvenance]| -> String {
            self.in_subprojects(|check| {
                self.provenance
                    .iter()
                    .filter(|partition| classes.contains(&partition.provenance))
                    .flat_map(|partition| &partition.checks)
                    .any(|entry| entry.check == *check)
            })
        };
        let caused_classes = [
            FailureProvenance::NewRegression,
            FailureProvenance::Worsened,
        ];
        let caused = checks_in(&caused_classes);
        if caused > 0 {
            let detail = if self.outcome == Some(VerificationOutcome::RepairLimitExhausted) {
                "The repair limit was reached: use Continue repair for another attempt, or fix the failures yourself."
            } else if self.repair_stall.is_some() {
                "Automatic repair stopped because it was not making progress; review the failures and fix them yourself."
            } else if self.outcome == Some(VerificationOutcome::NoRepairApplied) {
                "No repair patch was applied; review the failures, then fix them or ask Damaian to try again."
            } else if !self.repair_targets.is_empty() && self.outcome.is_none() {
                "Damaian is starting a repair that receives only the failures this task caused."
            } else {
                "Review the failures this task caused, then fix them or ask Damaian to continue."
            };
            return verdict(
                VerdictKind::CausedByTask,
                format!(
                    "This task's changes break {}{}",
                    count(caused, "check"),
                    in_classes(&caused_classes)
                ),
                detail,
            );
        }
        let unknown_classes = [
            FailureProvenance::EnvironmentFailure,
            FailureProvenance::Uncertain,
            FailureProvenance::UnknownProvenance,
        ];
        let unknown = checks_in(&unknown_classes);
        if unknown > 0 {
            let detail = if !self.repair_targets.is_empty() {
                match self.outcome {
                    None => {
                        "They failed twice and name a file this task changed, so Damaian proposes a repair."
                    }
                    Some(VerificationOutcome::RepairLimitExhausted) => {
                        "The repair limit was reached: use Continue repair for another attempt, or fix the failures yourself."
                    }
                    Some(VerificationOutcome::NoRepairApplied) => {
                        "No repair patch was applied; review the failures, then fix them or ask Damaian to try again."
                    }
                    Some(_) => "Review the failures, then fix them or ask Damaian to continue.",
                }
            } else if self.left_failing.len() == unknown {
                "You chose to leave these failures; they may have been there before."
            } else if !self.undecided.is_empty() {
                "They may have failed before. Choose Try to fix, or Leave them."
            } else if checks_in(&[FailureProvenance::Uncertain]) > 0 {
                "Damaian did not start a repair; decide whether this task should fix them."
            } else if checks_in(&[FailureProvenance::EnvironmentFailure]) == unknown {
                "Damaian did not start a repair; fix what stopped the checks from running, then verify again."
            } else {
                "Damaian did not start a repair; review the failures before deciding what to fix."
            };
            return verdict(
                VerdictKind::CauseUnknown,
                format!(
                    "Checks fail{}; Damaian could not tell whether this task caused it",
                    in_classes(&unknown_classes)
                ),
                detail,
            );
        }
        let not_caused_classes = [
            FailureProvenance::PreExisting,
            FailureProvenance::UnchangedFailure,
            FailureProvenance::PassesAlone,
        ];
        let not_caused = checks_in(&not_caused_classes);
        if not_caused > 0 {
            let detail = if checks_in(&[FailureProvenance::PassesAlone]) == not_caused {
                "The failing tests pass when run alone, so they depend on the order they run in; no repair was attempted."
            } else {
                "They failed the same way before this task's changes, so no repair was attempted; fix them separately if you want them addressed."
            };
            return verdict(
                VerdictKind::NotCausedByTask,
                format!(
                    "Checks fail{}, but not because of this task's changes",
                    in_classes(&not_caused_classes)
                ),
                detail,
            );
        }
        // A failed check with no provenance entry has no recorded result: the
        // verification did not finish it.
        let unfinished = self
            .failed
            .iter()
            .filter(|failed| {
                !self.provenance.iter().any(|partition| {
                    partition
                        .checks
                        .iter()
                        .any(|check| check.check == failed.check)
                })
            })
            .count();
        let not_run = unfinished + self.skipped.len() + self.stale.len();
        let partly = self.checked_in_part();
        let troubles: Vec<&str> = self
            .failed
            .iter()
            .filter(|failed| self.could_not_run.contains(&failed.check))
            .filter_map(|failed| failed.reason.strip_prefix("could not run: "))
            .collect();
        if not_run > 0 && !troubles.is_empty() {
            return verdict(
                VerdictKind::NotVerified,
                partly.unwrap_or_else(|| {
                    format!(
                        "Not verified: {} could not run",
                        count(troubles.len(), "check")
                    )
                }),
                &format!(
                    "{}. Then run the verification again.",
                    sentence(&troubles.join("; "))
                ),
            );
        }
        if not_run > 0 {
            return verdict(
                VerdictKind::NotVerified,
                partly.unwrap_or_else(|| {
                    format!(
                        "Not verified: {} did not run or finish",
                        count(not_run, "check")
                    )
                }),
                if self.only_unfinished() {
                    "A stopped check neither passed nor failed. Run the verification again, or run the check yourself."
                } else if self.skipped.is_empty() {
                    "Run the verification again to check the current files."
                } else {
                    "Approve or allow the skipped checks, then run the verification again."
                },
            );
        }
        if self.due {
            return verdict(
                VerdictKind::NotVerified,
                "Not verified: verification has not run yet".to_string(),
                "Run the verification to check this task's changes.",
            );
        }
        match self.outcome {
            Some(VerificationOutcome::NoChecksAvailable) => {
                return verdict(
                    VerdictKind::NotVerified,
                    "Not verified: no checks were available".to_string(),
                    "Damaian found no check to run for these files; add a project check if they need one.",
                );
            }
            Some(VerificationOutcome::OnlyDocumentationChanged) => {
                return verdict(
                    VerdictKind::NotVerified,
                    "Not verified: only documentation changed".to_string(),
                    "No check covers documentation, so nothing ran.",
                );
            }
            _ => {}
        }
        if self.passed.is_empty() {
            let detail = if !self.deferred.is_empty()
                || !self.deferred_to_completion.is_empty()
                || !self.waiting.is_empty()
            {
                "The checks for this change run later, with their plan step or at task completion."
            } else if !self.left_out.is_empty() {
                "The checks for this change run in Docker, which uses the main checkout."
            } else if !self.offered.is_empty() {
                "Damaian does not run the checks for this change by itself, because they may take long. You can run them."
            } else {
                "Nothing has checked this task's changes yet."
            };
            return verdict(
                VerdictKind::NotVerified,
                "Not verified: no check has run".to_string(),
                detail,
            );
        }
        // Spec 122 requirement 13: what passed does not speak for a subproject
        // nothing checked.
        if let Some(headline) = partly {
            return verdict(
                VerdictKind::NotVerified,
                headline,
                "Damaian ran no check for part of the change; add a project check there if it needs one.",
            );
        }
        let only_related = self.passed.iter().all(|check| self.related.contains(check));
        verdict(
            VerdictKind::Passed,
            if only_related {
                "Related tests passed".to_string()
            } else {
                "Checks passed".to_string()
            },
            if !self.unreliable.is_empty() {
                "A check failed first and passed when run again, so it is unreliable. Nothing was repaired."
            } else if self.without_tests.is_some() {
                "No test covers this change."
            } else if self.leaves_the_full_suite() {
                "The full test suite was not run."
            } else if self.passed.len() == 1 {
                "The selected check passed on the current files."
            } else {
                "Every selected check passed on the current files."
            },
        )
    }

    /// Whether tests of the project were left out, so that nothing here speaks
    /// for all of them (spec 122 requirement 14).
    fn leaves_the_full_suite(&self) -> bool {
        !self.related.is_empty()
            || self
                .offered
                .iter()
                .any(|offer| offer.kind == CheckKind::Tests)
    }

    /// Whether every check that did not pass was stopped or could not run, so
    /// that nothing here failed.
    pub(crate) fn only_unfinished(&self) -> bool {
        !self.failed.is_empty()
            && self
                .failed
                .iter()
                .all(|failed| !self.has_failed(&failed.check))
    }

    /// Whether a check in `failed` ran to its end and failed.
    fn has_failed(&self, check: &CheckId) -> bool {
        !self.not_finished.contains(check) && !self.could_not_run.contains(check)
    }

    /// " in api and web": the subprojects holding a check `wanted` accepts, to
    /// follow the words about it. Empty when fewer than two are listed, because
    /// the report names a single one once (spec 122 requirement 4).
    fn in_subprojects(&self, wanted: impl Fn(&CheckId) -> bool) -> String {
        if self.subprojects.len() < 2 {
            return String::new();
        }
        let names: Vec<&str> = self
            .subprojects
            .iter()
            .filter(|one| one.checks.iter().any(&wanted))
            .map(|one| one.name.as_str())
            .collect();
        match names.split_last() {
            None => String::new(),
            Some((last, [])) => format!(" in {last}"),
            Some((last, rest)) => format!(" in {} and {last}", rest.join(", ")),
        }
    }

    /// "Checked in part: web passed, api was not checked", when something
    /// passed and a listed subproject did not (spec 122 requirement 13). A
    /// single subproject keeps today's words unless nothing checked it.
    fn checked_in_part(&self) -> Option<String> {
        let whole = self.subprojects.iter().all(|one| match one.state {
            SubprojectState::Passed => true,
            SubprojectState::NotChecked => false,
            _ => self.subprojects.len() == 1,
        });
        if self.due || self.passed.is_empty() || whole {
            return None;
        }
        let (passed, others): (Vec<_>, Vec<_>) = self
            .subprojects
            .iter()
            .partition(|one| one.state == SubprojectState::Passed);
        let parts: Vec<String> = passed
            .into_iter()
            .chain(others)
            .map(|one| format!("{} {}", one.name, one.state.phrase()))
            .collect();
        Some(format!("Checked in part: {}", parts.join(", ")))
    }

    /// The sentences the report card prints for the fields Task 8 added and
    /// the subprojects of a parent folder (spec 122 Task 9).
    pub fn display(&self) -> ReportDisplay {
        let labels = |checks: &[CheckId]| labels(checks).join(", ");
        let could_not_run = if self.could_not_run.is_empty() {
            None
        } else {
            let lines: Vec<String> = self
                .could_not_run
                .iter()
                .map(|check| {
                    let reason = self
                        .failed
                        .iter()
                        .find(|failed| failed.check == *check)
                        .map(|failed| failed.reason.as_str())
                        .unwrap_or("could not run");
                    format!("{} — {reason}", check.label())
                })
                .collect();
            Some(format!("Could not run: {}.", lines.join("; ")))
        };
        let unreliable = (!self.unreliable.is_empty()).then(|| {
            format!(
                "{} — failed first, then passed when run again; nothing was repaired.",
                labels(&self.unreliable)
            )
        });
        let undecided = (!self.undecided.is_empty()).then(|| {
            format!(
                "{} — nothing Damaian found shows that this task caused it, so it may have failed before.",
                labels(&self.undecided)
            )
        });
        let left_failing = (!self.left_failing.is_empty()).then(|| {
            format!(
                "{} — you chose to leave it; it may have failed before this task.",
                labels(&self.left_failing)
            )
        });
        ReportDisplay {
            subprojects: self
                .subprojects
                .iter()
                .map(|one| format!("{} — {}", one.name, one.state.label()))
                .collect(),
            not_run: self.offered.iter().map(offered_line).collect(),
            could_not_run,
            unreliable,
            undecided,
            left_failing,
            without_tests: self.without_tests.clone(),
        }
    }

    /// One line for the top of the panel or the end of a turn.
    ///
    /// The word "complete" appears only when the plan's
    /// [`PlanReport::is_complete`] holds, no check failed, nothing is stale, the
    /// repair limit was not exhausted, and nothing is due. Negative wording
    /// avoids the word entirely rather than using "incomplete": a substring
    /// check is the cheapest guard against a later optimistic rewrite.
    pub fn summary(&self, plan_report: &PlanReport) -> String {
        let plan_note = format!(
            "{} of {} plan steps finished.",
            plan_report.verified + plan_report.unverified,
            plan_report.steps.len()
        );
        if self.due {
            return format!("Verification is due and has not run. {plan_note}");
        }
        // A partial run says so in the same breath (spec 122 requirement 14).
        let plan_note = if self.leaves_the_full_suite() && !self.passed.is_empty() {
            format!("The full test suite was not run. {plan_note}")
        } else {
            plan_note
        };
        let plan_note = match &self.without_tests {
            Some(line) => format!("{line}. {plan_note}"),
            None => plan_note,
        };
        let failed_in =
            self.in_subprojects(|check| self.failed.iter().any(|failed| failed.check == *check));
        if let Some(VerificationOutcome::BuildFailed) = self.outcome {
            return format!(
                "The change does not build: {}. No other check ran. {plan_note}",
                self.build_failure_phrase()
            );
        }
        if let Some(VerificationOutcome::NoChecksAvailable) = self.outcome {
            return format!("No checks were available, so nothing was verified. {plan_note}");
        }
        if let Some(VerificationOutcome::OnlyDocumentationChanged) = self.outcome {
            return format!("Only documentation changed, so no checks ran. {plan_note}");
        }
        if let Some(VerificationOutcome::RepairLimitExhausted) = self.outcome {
            return format!(
                "Verification failed{failed_in}: the repair limit was exhausted and {}. {plan_note}",
                self.failure_phrase()
            );
        }
        if let Some(stall) = &self.repair_stall {
            // The engine's explanation already ends with a sentence period;
            // adding another would print double punctuation.
            return format!("{}: {} {plan_note}", stall.label, stall.explanation);
        }
        if let Some(VerificationOutcome::NoRepairApplied) = self.outcome {
            return format!(
                "Verification stopped because no repair patch was applied and {}. {plan_note}",
                self.failure_phrase()
            );
        }
        if self.outcome == Some(VerificationOutcome::OnlyPreExistingFailures)
            && !self.left_failing.is_empty()
        {
            return format!(
                "What still fails was there before this task, or you chose to leave it: {}. {plan_note}",
                self.failure_phrase()
            );
        }
        if let Some(VerificationOutcome::OnlyPreExistingFailures) = self.outcome {
            return format!(
                "Only failures that were already there before this task remain: {}. The task did not cause or change them. {plan_note}",
                self.failure_phrase()
            );
        }
        if self.only_unfinished() && !self.could_not_run.is_empty() {
            return format!(
                "Verification did not finish: {}. {plan_note}",
                self.failed
                    .iter()
                    .map(|failed| format!("{} {}", failed.check.label(), failed.reason))
                    .collect::<Vec<_>>()
                    .join("; ")
            );
        }
        if self.only_unfinished() {
            return format!(
                "Verification did not finish: {} stopped before the end, so {} neither passed nor failed. {plan_note}",
                if self.failed.len() == 1 {
                    "1 check was".to_string()
                } else {
                    format!("{} checks were", self.failed.len())
                },
                if self.failed.len() == 1 { "it" } else { "they" }
            );
        }
        if !self.failed.is_empty() || matches!(self.outcome, Some(VerificationOutcome::Failed)) {
            return format!(
                "Verification failed{failed_in}: {}. {plan_note}",
                self.failure_phrase()
            );
        }
        if let Some(partly) = self.checked_in_part() {
            let stale = if self.stale.is_empty() {
                String::new()
            } else {
                format!(
                    " {} out of date.",
                    if self.stale.len() == 1 {
                        "1 check is".to_string()
                    } else {
                        format!("{} checks are", self.stale.len())
                    }
                )
            };
            return format!(
                "{partly}. {} passed.{stale} {plan_note}",
                count(self.passed.len(), "check")
            );
        }
        if !self.stale.is_empty() {
            return format!(
                "Verification passed, but {} no longer {} the current state. {plan_note}",
                count(self.stale.len(), "check"),
                if self.stale.len() == 1 {
                    "matches"
                } else {
                    "match"
                }
            );
        }
        if self.passed.is_empty() {
            if !self.provenance.is_empty() {
                return format!("No check passed: {}. {plan_note}", self.failure_phrase());
            }
            if !self.skipped.is_empty() {
                return format!(
                    "No check ran: {} skipped, so nothing was verified. {plan_note}",
                    count(self.skipped.len(), "check")
                );
            }
            if !self.left_out.is_empty() && self.waiting.is_empty() {
                return format!(
                    "No check ran for this change: what checks it runs in Docker, which uses the main checkout. {plan_note}"
                );
            }
            if !self.offered.is_empty() && self.waiting.is_empty() && self.deferred.is_empty() {
                return format!(
                    "No check ran for this change: {}. {plan_note}",
                    self.offered
                        .iter()
                        .map(|offer| format!("{} is left to you", offer.check.label()))
                        .collect::<Vec<_>>()
                        .join("; ")
                );
            }
            if !self.deferred.is_empty()
                || !self.deferred_to_completion.is_empty()
                || !self.waiting.is_empty()
            {
                return format!(
                    "No check ran for this change: {}. {plan_note}",
                    self.deferred_phrase()
                );
            }
            return format!("No verification has run. {plan_note}");
        }
        if plan_report.is_complete {
            format!(
                "Verification complete: {} passed. {plan_note}",
                count(self.passed.len(), "check")
            )
        } else {
            format!(
                "Verification passed: {}. {plan_note}",
                count(self.passed.len(), "check")
            )
        }
    }

    /// "`cmd` in `dir` reported 3 errors", for each failed build.
    fn build_failure_phrase(&self) -> String {
        self.builds
            .iter()
            .filter(|build| build.status == "does_not_build")
            .map(
                |build| match build.errors.as_ref().map(|errors| errors.total) {
                    Some(total) if total > 0 => {
                        format!("{} reported {}", build.check.label(), count(total, "error"))
                    }
                    _ => format!("{} failed", build.check.label()),
                },
            )
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// What the continuation turn is told when the change does not build
    /// (spec 109 D10): each failed build's first errors in full, a count of
    /// the rest, and a mark on errors located only in files the task never
    /// changed. `None` unless the verification ended `build_failed`.
    pub fn build_failure_prompt(&self) -> Option<String> {
        if self.outcome != Some(VerificationOutcome::BuildFailed) {
            return None;
        }
        let mut text = vec![
            "Your change does not build. Fix the build errors below before anything else; no other check ran.".to_string(),
        ];
        for build in self
            .builds
            .iter()
            .filter(|build| build.status == "does_not_build")
        {
            text.push(build_errors_text(&build.check, build.errors.as_ref()));
        }
        Some(text.join("\n\n"))
    }

    /// "`cmd` in `dir` is left to its plan step \"Title\"" and "`cmd` in `dir`
    /// is left to task completion", joined.
    fn deferred_phrase(&self) -> String {
        self.deferred
            .iter()
            .map(|item| {
                format!(
                    "{} is left to its plan step \"{}\"",
                    item.check.label(),
                    item.step
                )
            })
            .chain(
                self.deferred_to_completion
                    .iter()
                    .chain(&self.waiting)
                    .map(|check| format!("{} is left to task completion", check.label())),
            )
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// The engine-owned breakdown for the failed summary. It names introduced
    /// regressions separately from pre-existing, environment and unknown
    /// failures instead of collapsing every failure into one noun.
    fn failure_phrase(&self) -> String {
        if self.provenance.is_empty() {
            return format!(
                "{} still {}",
                count(self.failed.len(), "check"),
                if self.failed.len() == 1 {
                    "fails"
                } else {
                    "fail"
                }
            );
        }
        self.provenance
            .iter()
            .map(|partition| summary_count(partition.provenance, partition.checks.len()))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The normalized repair request for the eligible partitions. `None` means
    /// automatic repair must not start, and is the only representation a
    /// caller needs to check.
    pub fn repair_request(&self) -> Option<String> {
        if self.repair_stall.is_some() {
            return None;
        }
        crate::provenance::render_repair_request(&self.repair_targets)
    }

    /// Proposal §5.7's layout. Paths are plain repository-relative text; the
    /// renderer that makes them clickable is the shell's.
    pub fn render(&self) -> String {
        let mut lines = Vec::new();
        // Spec 114 D1: the text copy starts with the verdict, so a reloaded
        // report says the same thing first as the live card.
        if let Some(verdict) = &self.verdict {
            lines.push(verdict.headline.clone());
            lines.push(verdict.detail.clone());
            lines.push(String::new());
        }
        lines.push(section("Files changed", &list_or_none(&self.files_changed)));
        // Only in a project of several repositories (spec 122 requirement 13).
        match self.subprojects.as_slice() {
            [] => {}
            [one] => lines.push(section(
                "Subproject",
                &format!("{} — {}", one.name, one.state.label()),
            )),
            several => {
                let each: Vec<String> = several
                    .iter()
                    .map(|one| {
                        let line = format!("{} — {}", one.name, one.state.label());
                        if one.state == SubprojectState::NotChecked && !one.files.is_empty() {
                            format!("{line}: {}", one.files.join(", "))
                        } else {
                            line
                        }
                    })
                    .collect();
                lines.push(section(
                    "Subprojects",
                    &each.join("\n                     "),
                ));
            }
        }
        // Only when a build check ran or was reused (spec 109 D10), so every
        // other report renders exactly as it did.
        if !self.builds.is_empty() {
            let builds: Vec<String> = self
                .builds
                .iter()
                .map(|build| {
                    let reused = if build.reused {
                        "   (not run again: the files are unchanged since the recorded run)"
                    } else {
                        ""
                    };
                    format!("{} — {}{reused}", build.check.label(), build.label)
                })
                .collect();
            lines.push(section("Build", &builds.join("\n                     ")));
        }

        let passed = if !self.passed.is_empty() {
            // "all ran" would be false for a reused result, which did not run
            // this time; the reused line below says which ones those are.
            if self.reused.is_empty() && !self.leaves_the_full_suite() {
                format!("{}   (all ran, exit 0)", labels(&self.passed).join(", "))
            } else {
                format!("{}   (exit 0)", labels(&self.passed).join(", "))
            }
        } else {
            match self.outcome {
                Some(VerificationOutcome::NoChecksAvailable) => {
                    "No checks were available".to_string()
                }
                Some(VerificationOutcome::OnlyDocumentationChanged) => {
                    "No checks were selected: only documentation changed".to_string()
                }
                _ => "none".to_string(),
            }
        };
        lines.push(section("Checks passed", &passed));

        // A check that could not run has not failed (spec 122 requirement 15).
        let (failed, not_run): (Vec<_>, Vec<_>) = self
            .failed
            .iter()
            .partition(|item| self.has_failed(&item.check));
        let each = |items: Vec<&FailedCheck>| {
            items
                .into_iter()
                .map(|item| format!("{} — {}", item.check.label(), item.reason))
                .collect::<Vec<_>>()
                .join("\n                     ")
        };
        let failed = if failed.is_empty() {
            "none".to_string()
        } else {
            each(failed)
        };
        lines.push(section("Checks failed", &failed));
        if !not_run.is_empty() {
            lines.push(section("Checks not finished", &each(not_run)));
        }
        if !self.unreliable.is_empty() {
            lines.push(section(
                "Unreliable",
                &format!(
                    "{}   (failed first, then passed when run again; nothing was repaired)",
                    labels(&self.unreliable).join(", ")
                ),
            ));
        }
        if let Some(line) = &self.without_tests {
            lines.push(section("Tests", line));
        }

        let skipped = if self.skipped.is_empty() {
            "none".to_string()
        } else {
            self.skipped
                .iter()
                .map(|item| format!("{} — {}", item.check.label(), item.reason.description()))
                .collect::<Vec<_>>()
                .join("\n                     ")
        };
        lines.push(section("Checks skipped", &skipped));

        let stale = if self.stale.is_empty() {
            "none".to_string()
        } else {
            labels(&self.stale).join(", ")
        };
        lines.push(section("Checks stale", &stale));

        // Only when something was reused, so every report written before spec
        // 109 renders exactly as it did.
        if !self.reused.is_empty() {
            lines.push(section(
                "Checks reused",
                &format!(
                    "{}   (not run again: the files are unchanged since the recorded run)",
                    labels(&self.reused).join(", ")
                ),
            ));
        }

        // Only when a check was left to its step or to completion, so every
        // other report renders exactly as it did.
        let deferred: Vec<String> = self
            .deferred
            .iter()
            .map(|item| {
                format!(
                    "{} — not run: left to plan step \"{}\"",
                    item.check.label(),
                    item.step
                )
            })
            .chain(self.deferred_to_completion.iter().map(|check| {
                format!(
                    "{} — not run: left to task completion (the plan's checks cover it)",
                    check.label()
                )
            }))
            .chain(self.waiting.iter().map(|check| {
                format!(
                    "{} — not run: left to task completion (it asks for approval every time)",
                    check.label()
                )
            }))
            .collect();
        if !deferred.is_empty() {
            lines.push(section(
                "Checks deferred",
                &deferred.join("\n                     "),
            ));
        }

        // Only while a setup is in force (spec 122), so every other report
        // renders exactly as it did. An offered command is a #123 command
        // block: the page gives it Play and Copy, and never puts Play on a
        // command Damaian runs itself.
        let not_run: Vec<String> = self.offered.iter().map(offered_line).collect();
        if !not_run.is_empty() {
            lines.push(section("Not run", &not_run.join("\n                     ")));
            for offer in &self.offered {
                lines.push(String::new());
                lines.push("```run-command".to_string());
                lines.push(crate::project_setup::runnable_command(
                    &offer.check.working_directory,
                    &offer.check.command,
                ));
                lines.push("```".to_string());
            }
        } else if !self.related.is_empty() {
            lines.push(section("Not run", "The full test suite was not run"));
        }
        if !self.left_out.is_empty() {
            lines.push(section(
                "Left out",
                &format!(
                    "runs in Docker, which uses the main checkout: {}",
                    labels(&self.left_out).join(", ")
                ),
            ));
        }

        let behaviour = if self.behaviour_verified.is_empty() {
            "none".to_string()
        } else {
            self.behaviour_verified.join(", ")
        };
        lines.push(section("Behaviour verified", &behaviour));

        let unverified = if self.unverified_steps.is_empty() {
            "none".to_string()
        } else {
            self.unverified_steps
                .iter()
                .map(|step| format!("\"{step}\" — nothing observed confirms it"))
                .collect::<Vec<_>>()
                .join("\n                     ")
        };
        lines.push(section("Unverified steps", &unverified));

        let regressions = if self.regressions.is_empty() {
            "none".to_string()
        } else {
            labels(&self.regressions).join(", ")
        };
        lines.push(section("Regressions", &regressions));

        // Spec 102 requirement 9: each provenance group is its own typed
        // section. The labels, reasons and actions are engine-owned; a
        // renderer prints them without deciding what a check's outcome means.
        for partition in &self.provenance {
            let value = partition
                .checks
                .iter()
                .map(ProvenanceCheck::render)
                .collect::<Vec<_>>()
                .join("\n                     ");
            lines.push(section(&partition.label, &value));
        }
        if !self.baselines.is_empty() {
            let baselines: Vec<String> = self
                .baselines
                .iter()
                .map(|baseline| baseline.label.clone())
                .collect();
            lines.push(section(
                "Baselines",
                &baselines.join("\n                     "),
            ));
        }
        if let Some(stall) = &self.repair_stall {
            lines.push(section(&stall.label, &stall.explanation));
        }
        let actions = if self.actions.is_empty() {
            "none".to_string()
        } else {
            self.actions
                .iter()
                .map(|action| format!("{}: {}", action.label, action.detail))
                .collect::<Vec<_>>()
                .join("\n                     ")
        };
        lines.push(section("What you can do", &actions));

        lines.push(section("Remaining", &self.remaining_note()));
        lines.push(section("User action needed", &self.user_action_note()));
        lines.join("\n")
    }

    fn remaining_note(&self) -> String {
        let mut notes = Vec::new();
        if self.due {
            notes.push("Verification has not run".to_string());
        }
        let failed = self
            .failed
            .iter()
            .filter(|item| self.has_failed(&item.check))
            .count();
        if failed > 0 {
            notes.push(format!("{} still fail", count(failed, "check")));
        }
        if self.failed.len() > failed {
            notes.push(format!(
                "{} did not run or finish",
                count(self.failed.len() - failed, "check")
            ));
        }
        if !self.stale.is_empty() {
            notes.push(format!(
                "{} no longer {} the current state",
                count(self.stale.len(), "check"),
                if self.stale.len() == 1 {
                    "matches"
                } else {
                    "match"
                }
            ));
        }
        if self.repair_stall.is_some() {
            notes.push("automatic repair stopped because it stalled".to_string());
        }
        if self.outcome == Some(VerificationOutcome::BuildFailed) {
            notes.push("the change does not build".to_string());
        }
        if notes.is_empty() {
            "none".to_string()
        } else {
            notes.join("; ")
        }
    }

    fn user_action_note(&self) -> String {
        if self.due {
            return "Run the verification.".to_string();
        }
        let declined: Vec<String> = self
            .skipped
            .iter()
            .filter(|item| item.reason == SkipReason::DeclinedByUser)
            .map(|item| item.check.label())
            .collect();
        if !declined.is_empty() {
            return format!(
                "Approve or allow {} to check {}.",
                declined.join(", "),
                if declined.len() == 1 { "it" } else { "them" }
            );
        }
        if !self.actions.is_empty() {
            return self
                .actions
                .iter()
                .map(|action| format!("{}: {}", action.label, action.detail))
                .collect::<Vec<_>>()
                .join("; ");
        }
        "none".to_string()
    }
}

/// "No test covers this change", with the part of the project when the change
/// is in several.
fn no_test_covers(setup: &SetupSelection) -> Option<String> {
    let names: Vec<&str> = setup
        .parts
        .iter()
        .filter(|part| part.without_tests)
        .map(|part| part.subproject.as_str())
        .collect();
    if names.is_empty() {
        return None;
    }
    let line = "No test covers this change";
    Some(if setup.parts.len() == 1 {
        line.to_string()
    } else {
        format!("{line} in {}", names.join(", "))
    })
}

/// Stopping a command does not always stop what it started in a container.
fn may_go_on_in_a_container(check: &SetupCheck) -> Option<String> {
    let RunsIn::Docker { service } = &check.command.runs_in else {
        return None;
    };
    let service = service
        .as_ref()
        .map(|service| format!(" `{service}`"))
        .unwrap_or_default();
    Some(format!(
        ". Tests may still be running in the container{service}"
    ))
}

/// What the user can do about a failure that nothing explains (spec 122
/// requirement 14).
pub fn undecided_actions(checks: &[CheckId]) -> [VerificationAction; 2] {
    let names = labels(checks).join(", ");
    [
        VerificationAction {
            kind: VerificationActionKind::TryToFix,
            label: "Try to fix".to_string(),
            detail: format!(
                "Damaian starts one repair and proposes it like any change. Affected: {names}."
            ),
        },
        VerificationAction {
            kind: VerificationActionKind::LeaveFailing,
            label: "Leave them".to_string(),
            detail: format!(
                "The task goes on without a repair; these may have failed before. Affected: {names}."
            ),
        },
    ]
}

/// `text` with a capital letter at its start.
fn sentence(text: &str) -> String {
    let mut characters = text.chars();
    characters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(characters).collect()
    })
}

/// "The full test suite was not run: npm test (web). Last run: 47 min".
fn offered_line(offer: &OfferedCheck) -> String {
    let what = match offer.kind {
        CheckKind::Tests => "The full test suite was not run",
        CheckKind::Lint => "The lint was not run",
        CheckKind::Types => "The type check was not run",
        CheckKind::Build => "The build was not run",
    };
    let last = offer
        .last_ms
        .map(|ms| format!(". Last run: {}", duration_text(ms)))
        .unwrap_or_default();
    format!("{what}: {}{last}", offer.check.label())
}

/// "45 s", "3 min 5 s", "2 h 10 min".
fn duration_text(ms: u64) -> String {
    let seconds = ms.div_ceil(1000);
    let (hours, minutes, rest) = (seconds / 3600, seconds % 3600 / 60, seconds % 60);
    match (hours, minutes, rest) {
        (0, 0, rest) => format!("{rest} s"),
        (0, minutes, 0) => format!("{minutes} min"),
        (0, minutes, rest) => format!("{minutes} min {rest} s"),
        (hours, 0, _) => format!("{hours} h"),
        (hours, minutes, _) => format!("{hours} h {minutes} min"),
    }
}

/// Each touched part of a project of several repositories, with what its checks
/// came to. Empty when `map` has no subprojects.
///
/// A file or a check belongs to the subproject whose directory holds it, else to
/// the parent folder. A part is listed when a file in it other than
/// documentation changed, or a check belongs to it. A browser check names a page
/// rather than a directory, so it belongs to none.
fn subproject_results(
    state: &VerificationState,
    plan: &TaskPlan,
    files_changed: &[String],
    current_hashes: &BTreeMap<String, String>,
    map: &RepositoryMap,
    parent_name: &str,
) -> Vec<SubprojectResult> {
    if map.subprojects().is_empty() {
        return Vec::new();
    }
    #[derive(Default)]
    struct Part {
        files: Vec<String>,
        checks: Vec<(CheckId, SubprojectState)>,
    }
    let part_of = |path: &str| {
        map.subproject_for(path)
            .map_or(String::new(), |root| root.path.clone())
    };
    // A setup's check can run in a sibling of the subproject it checks.
    let part_of_check = |check: &CheckId| {
        state
            .setup
            .as_ref()
            .and_then(|setup| setup.subproject_of(check))
            .map_or_else(|| part_of(&check.working_directory), str::to_string)
    };
    let mut parts: BTreeMap<String, Part> = BTreeMap::new();
    for file in files_changed.iter().filter(|file| !is_documentation(file)) {
        let part = parts.entry(part_of(file)).or_default();
        part.files.push(file.clone());
    }
    let generation = plan.mutation_generation();
    for check in state.selected.iter().filter(|check| !check.is_browser()) {
        let result = state
            .checks
            .get(check)
            .map_or(SubprojectState::NotFinished, |run| {
                SubprojectState::of_run(run, run.is_stale(current_hashes, generation))
            });
        let part = parts.entry(part_of_check(check)).or_default();
        part.checks.push((check.clone(), result));
    }
    for build in &state.build_results {
        if build.failed() {
            let part = parts
                .entry(part_of(&build.check.working_directory))
                .or_default();
            part.checks
                .push((build.check.clone(), SubprojectState::Failed));
        }
    }
    // A check the model ran itself is on its plan step, not in the loop's log.
    let detected = map.roots.iter().flat_map(|root| {
        root.commands
            .iter()
            .map(|command| CheckId::new(root.path.as_str(), command.command.as_str()))
    });
    let planned = plan
        .steps
        .iter()
        .filter_map(|step| step.check.as_ref())
        .map(|check| CheckId::new(check.working_directory.as_str(), check.command.as_str()));
    let of_a_setup = state.setup.iter().flat_map(|setup| {
        let checks = setup.checks().map(|check| check.check.clone());
        checks.chain(setup.offered().map(|offer| offer.check.clone()))
    });
    let known: BTreeSet<CheckId> = detected.chain(planned).chain(of_a_setup).collect();
    for check in known {
        if state.selected.contains(&check) {
            continue;
        }
        let result = match current_command_evidence(plan, &check) {
            Some(CommandEvidence::Exit(Some(0))) => SubprojectState::Passed,
            Some(CommandEvidence::Exit(Some(_))) => SubprojectState::Failed,
            Some(CommandEvidence::Exit(None)) => SubprojectState::NotFinished,
            Some(CommandEvidence::Declined) => SubprojectState::Declined,
            None => continue,
        };
        let part = parts.entry(part_of_check(&check)).or_default();
        part.checks.push((check, result));
    }
    parts
        .into_iter()
        .map(|(path, part)| {
            let (checks, states): (Vec<_>, Vec<_>) = part.checks.into_iter().unzip();
            SubprojectResult {
                name: if path.is_empty() {
                    parent_name.to_string()
                } else {
                    path.clone()
                },
                path,
                files: part.files,
                state: SubprojectState::of_all(&states),
                checks,
            }
        })
        .collect()
}

/// The count phrases of the model-facing [`VerificationReport::summary`].
/// Frozen on purpose: spec 114 D1 keeps the text a model sees, and the eval
/// assertions on it, unchanged while the report's own wording (D7,
/// [`crate::provenance::provenance_count`]) says whose failure it is.
fn summary_count(provenance: FailureProvenance, count: usize) -> String {
    let (singular, plural) = match provenance {
        FailureProvenance::NewRegression => ("introduced regression", "introduced regressions"),
        FailureProvenance::Worsened => ("worsened failure", "worsened failures"),
        FailureProvenance::PreExisting => ("pre-existing failure", "pre-existing failures"),
        FailureProvenance::UnchangedFailure => ("unchanged failure", "unchanged failures"),
        FailureProvenance::EnvironmentFailure => ("environment failure", "environment failures"),
        FailureProvenance::Uncertain => (
            "failure with no task-start baseline",
            "failures with no task-start baseline",
        ),
        FailureProvenance::UnknownProvenance => (
            "failure of unknown provenance",
            "failures of unknown provenance",
        ),
        // New with spec 114 D3; no earlier summary could contain it.
        FailureProvenance::PassesAlone => (
            "failure that passes when run alone",
            "failures that pass when run alone",
        ),
    };
    format!("{count} {}", if count == 1 { singular } else { plural })
}

/// The wire word for a recorded baseline, as `verification_baseline` and the
/// report's `baselines` name it.
pub fn baseline_result_word(baseline: &CheckBaseline) -> &'static str {
    match baseline {
        CheckBaseline::Passed => "passed",
        CheckBaseline::Failed { .. } => "failed",
        CheckBaseline::Declined => "declined",
        CheckBaseline::Uncertain => "uncertain",
        CheckBaseline::Unavailable { .. } => "unavailable",
    }
}

/// The engine's line for a finished baseline (spec 114 D5), used by the
/// baseline's progress phase and by the report's `baselines`. `result` is a
/// [`baseline_result_word`] or `cancelled`.
pub fn baseline_finished_label(result: &str, check: &str) -> String {
    let what = match result {
        "passed" => "passed",
        "failed" => "failed",
        "unavailable" => "could not run",
        "cancelled" => "was cancelled",
        _ => "was skipped",
    };
    format!("Before this task's changes: {check} {what}")
}

fn labels(checks: &[CheckId]) -> Vec<String> {
    checks.iter().map(CheckId::label).collect()
}

fn list_or_none(items: &[String]) -> String {
    if items.is_empty() {
        "none".to_string()
    } else {
        items.join(", ")
    }
}

fn section(label: &str, value: &str) -> String {
    format!("{label:<20} {value}")
}

fn count(number: usize, noun: &str) -> String {
    if number == 1 {
        format!("{number} {noun}")
    } else {
        format!("{number} {noun}s")
    }
}

/// Whether a changed path is documentation, and so selects no checks.
///
/// Deliberately an extension list rather than `detect_language`: that maps every
/// unknown extension to `text`, which would classify `Makefile` and `build.sh`
/// as documentation and skip the checks for a change that can break the build
/// (spec 23 `context.md` §2).
pub fn is_documentation(path: &str) -> bool {
    let Some((_, extension)) = path.rsplit_once('.') else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "md" | "txt" | "rst" | "adoc"
    )
}

/// The roots whose checks a change selects.
///
/// Since review fix R16 (spec 23 decision D2 piece 2), per-change selection is
/// the **owning root only** (`RepositoryMap::root_for_path`). The enclosing
/// roots are no longer run after every change: full checks belong at task
/// completion, where [`floor_checks`] keeps them, and at spec/CI level. Making
/// a member edit run the workspace suite on every patch was the behaviour this
/// split removes. Documentation selects nothing. Sorted and de-duplicated, so
/// the caller can compare selections directly.
pub fn select_roots(map: &RepositoryMap, changed: &[String]) -> Vec<String> {
    let mut selected = BTreeSet::new();
    for path in changed {
        if is_documentation(path) {
            continue;
        }
        selected.insert(map.root_for_path(path).to_string());
    }
    selected.into_iter().collect()
}

/// The roots whose checks the task-completion floor requires.
///
/// The floor keeps the owning root **and every enclosing root**: a change to a
/// member is a change to its workspace, and the workspace root's check is what
/// catches a member breaking a sibling (spec 23 §5.2, spec 101/105 R15). This
/// is deliberately separate from [`select_roots`] so narrowing per-change
/// selection cannot shrink the floor. Documentation selects nothing.
pub fn select_floor_roots(map: &RepositoryMap, changed: &[String]) -> Vec<String> {
    let mut selected = BTreeSet::new();
    for path in changed {
        if is_documentation(path) {
            continue;
        }
        for root in map.enclosing_roots(path) {
            selected.insert(root.to_string());
        }
    }
    selected.into_iter().collect()
}

/// The detected checks of the roots a set of touched paths selects.
///
/// The completion gate's floor (spec 101/105 review fix R15): a task that
/// changed files has required checks even when its plan declares none. This is
/// the owning root plus every enclosing root ([`select_floor_roots`]), with
/// documentation selecting nothing, but it only reads the persisted map, so a
/// gate report stores no command proposal and executes nothing. The result is
/// sorted by [`CheckId`], so merging it with the plan's required checks is
/// deterministic.
pub fn floor_checks(
    repository_root: &Path,
    map: &RepositoryMap,
    touched_paths: &[String],
) -> Vec<CheckId> {
    let roots = select_floor_roots(map, touched_paths);
    if roots.is_empty() {
        return Vec::new();
    }
    let mut restricted = map.restricted_to(&roots);
    drop_covered_member_checks(repository_root, &mut restricted);
    let mut checks = BTreeSet::new();
    for root in &restricted.roots {
        for command in &root.commands {
            checks.insert(CheckId::new(root.path.as_str(), command.command.as_str()));
        }
    }
    checks.into_iter().collect()
}

/// The completion-floor checks Damaian does not detect itself (spec 109 D9):
/// how a project in an ecosystem no manifest names is still verified, with no
/// list of languages deciding anything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeclaredFloor {
    /// The approved plan's required checks, directories in `CheckId` form. A
    /// touched floor root with no detected check takes the ones covering it
    /// (D4's rule: the check's directory is the root or encloses it) as its
    /// floor. An unapproved plan contributes none.
    pub plan_checks: Vec<CheckId>,
    /// The user's `project_checks` for this repository. Each joins the floor
    /// when the task touched a non-documentation file inside its directory,
    /// whatever the manifests detect.
    pub project_checks: Vec<CheckId>,
    /// The checks of the project's setups that run for the change (spec 122
    /// requirement 12).
    pub setup_checks: Vec<SetupCheck>,
    /// The changed files those setups decide about, whether or not a check of
    /// theirs runs. Damaian detects no check for them.
    pub setup_files: Vec<String>,
}

/// Where a [`DeclaredFloor`] check came from, for the proposal's reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclaredSource {
    Plan,
    Project,
    Setup,
}

impl DeclaredFloor {
    /// Adds what the setups in force decided.
    pub fn with_setup(mut self, selection: Option<&SetupSelection>) -> Self {
        for part in selection.iter().flat_map(|selection| &selection.parts) {
            self.setup_checks.extend(part.checks.iter().cloned());
            self.setup_files.extend(part.files.iter().cloned());
        }
        self
    }

    /// The files of `touched` that keep the checks Damaian detects: the ones no
    /// setup decides about. Every selection of detected checks goes through
    /// this one rule.
    pub fn files_for_detection(&self, touched: &[String]) -> Vec<String> {
        touched
            .iter()
            .filter(|path| !self.setup_files.contains(path))
            .cloned()
            .collect()
    }

    /// The user's configured checks, as [`CheckId`]s.
    pub fn project_check_ids(checks: &[crate::config::ProjectCheck]) -> Vec<CheckId> {
        let mut ids = Vec::new();
        for check in checks {
            let id = CheckId::new(check.working_directory.as_str(), check.command.as_str());
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids
    }

    /// The declared checks `touched` brings into the floor: a setup's, then
    /// the plan's, then the user's, de-duplicated by identity. Reads only the persisted map.
    pub fn checks_for(
        &self,
        map: &RepositoryMap,
        touched: &[String],
    ) -> Vec<(CheckId, DeclaredSource)> {
        let mut checks: Vec<(CheckId, DeclaredSource)> = Vec::new();
        let mut push = |check: &CheckId, source| {
            if !checks.iter().any(|(existing, _)| existing == check) {
                checks.push((check.clone(), source));
            }
        };
        for setup in &self.setup_checks {
            push(&setup.check, DeclaredSource::Setup);
        }
        for check in plan_floor_of_roots(map, &select_floor_roots(map, touched), &self.plan_checks)
        {
            push(&check, DeclaredSource::Plan);
        }
        for check in &self.project_checks {
            let directory = check.working_directory.as_str();
            let inside = |path: &String| {
                directory.is_empty()
                    || path
                        .strip_prefix(directory)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            };
            if touched
                .iter()
                .any(|path| !is_documentation(path) && inside(path))
            {
                push(check, DeclaredSource::Project);
            }
        }
        checks
    }
}

/// The plan checks that are the completion floor of those `roots` Damaian
/// detects no check for (spec 109 D9): each covering one (D4's rule: its
/// directory is the root or a root enclosing it), in plan order,
/// de-duplicated. A root with a detected check takes none.
pub fn plan_floor_of_roots(
    map: &RepositoryMap,
    roots: &[String],
    plan_checks: &[CheckId],
) -> Vec<CheckId> {
    let mut checks: Vec<CheckId> = Vec::new();
    if plan_checks.is_empty() {
        return checks;
    }
    for root in roots {
        if !detected_checks_of_roots(map, std::slice::from_ref(root)).is_empty() {
            continue;
        }
        let enclosing = map.enclosing_roots(root);
        for check in plan_checks {
            let covers = check.working_directory == *root
                || enclosing.contains(&check.working_directory.as_str());
            if covers && !checks.contains(check) {
                checks.push(check.clone());
            }
        }
    }
    checks
}

/// [`floor_checks`] plus the [`DeclaredFloor`] checks `touched_paths` brings
/// in (spec 109 D9), sorted by [`CheckId`] like the detected floor.
pub fn floor_checks_with_declared(
    repository_root: &Path,
    map: &RepositoryMap,
    touched_paths: &[String],
    declared: &DeclaredFloor,
) -> Vec<CheckId> {
    let for_detection = declared.files_for_detection(touched_paths);
    let mut checks: BTreeSet<CheckId> = floor_checks(repository_root, map, &for_detection)
        .into_iter()
        .collect();
    checks.extend(
        declared
            .checks_for(map, touched_paths)
            .into_iter()
            .map(|(check, _)| check),
    );
    checks.into_iter().collect()
}

/// What [`propose_checks`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// Only documentation changed: nothing is selected, and that is not a
    /// failure or an empty success.
    OnlyDocumentation,
    /// The selected roots detect no project check at all. Distinct from
    /// `Proposed(Vec::new())`, because "no checks were available" must read
    /// differently from "checks passed" (proposal §5.2).
    NoChecksAvailable { roots: Vec<String> },
    /// Checks to propose, in the restricted map's order, each with the
    /// policy's own proposal.
    Proposed(Vec<(CheckId, CommandProposal)>),
}

/// Select the roots a change touched and ask the validation orchestrator for
/// their detected checks.
///
/// Per-change selection is the owning root only since review fix R16; the
/// task-completion floor uses [`propose_completion_checks`]. `propose_detected_validations`
/// is the only discovery path: this function restricts the map first, so
/// nothing is stored and audited that will not run, and then calls it
/// unchanged (proposal §5.2, `context.md` §2).
pub fn propose_checks(
    orchestrator: &ValidationOrchestrator,
    repository_root: &Path,
    map: &RepositoryMap,
    changed: &[String],
    reuse: &mut CheckReuse,
) -> Result<Selection> {
    propose_checks_for_roots(
        orchestrator,
        repository_root,
        map,
        &select_roots(map, changed),
        true,
        reuse,
    )
}

/// How a change's owning roots split between the plan's scoped checks and
/// their detected checks (spec 109 D4).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScopedSelection {
    /// Owning roots no plan check covers: they keep their detected checks.
    pub detected_roots: Vec<String>,
    /// The current step's required checks that stand in for the other roots'
    /// detected checks, in the order given, de-duplicated.
    pub plan_checks: Vec<CheckId>,
    /// Covered roots the current step has no covering check for: nothing
    /// stands in for them per change, and their detected checks wait for the
    /// completion floor.
    pub completion_roots: Vec<String>,
    /// The setup's checks to run for this change (spec 122 requirement 12).
    pub setup_checks: Vec<SetupCheck>,
    /// Some changed file is decided by a setup, so a selection without checks
    /// does not mean that none were available.
    pub setup_decides: bool,
}

impl ScopedSelection {
    /// Lets the setups in `declared` decide about the files they cover. A
    /// setup's check stands where the detected checks of its files stood: it
    /// runs when one of its roots still selects checks for itself. Returns the
    /// setup's checks a plan's check stands in for, which wait for completion.
    pub fn decided_by_setup(
        &mut self,
        map: &RepositoryMap,
        changed: &[String],
        declared: &DeclaredFloor,
        selection: &SetupSelection,
    ) -> Vec<CheckId> {
        if declared.setup_files.is_empty() {
            return Vec::new();
        }
        self.setup_decides = true;
        let mut left = Vec::new();
        for check in &declared.setup_checks {
            let roots = select_roots(map, &selection.files_of(check));
            if roots.iter().any(|root| self.detected_roots.contains(root)) {
                self.setup_checks.push(check.clone());
            } else {
                left.push(check.check.clone());
            }
        }
        let for_detection = select_roots(map, &declared.files_for_detection(changed));
        self.detected_roots
            .retain(|root| for_detection.contains(root));
        self.completion_roots
            .retain(|root| for_detection.contains(root));
        left
    }
}

/// Splits a change's owning roots ([`select_roots`]) between the plan's
/// required checks and their detected checks (spec 109 D4).
///
/// A plan check covers an owning root when its working directory is that root
/// or one of the roots enclosing it, so `cargo nextest run -p crate --test a`
/// declared at the workspace root covers a change in the crate. A root any of
/// `plan_checks` covers proposes no detected check per change; the completion
/// floor, which [`floor_checks`] computes separately, still requires them.
///
/// Only `current` — the required checks of the step the change belongs to —
/// stands in per change. A finished step's check is not a per-change check:
/// it is rerun once, when stale, at completion (spec 106 Task 6). A covered
/// root no `current` check covers lands in `completion_roots`. Directories are
/// compared in `CheckId` form, so the caller normalizes the plan's.
pub fn scoped_selection(
    map: &RepositoryMap,
    changed: &[String],
    plan_checks: &[CheckId],
    current: &[CheckId],
) -> ScopedSelection {
    let mut selection = ScopedSelection::default();
    for root in select_roots(map, changed) {
        let enclosing = map.enclosing_roots(&root);
        let covers = |check: &&CheckId| {
            check.working_directory == root || enclosing.contains(&check.working_directory.as_str())
        };
        if !plan_checks
            .iter()
            .chain(current)
            .any(|check| covers(&check))
        {
            selection.detected_roots.push(root);
            continue;
        }
        let standing_in: Vec<&CheckId> = current.iter().filter(covers).collect();
        if standing_in.is_empty() {
            selection.completion_roots.push(root);
            continue;
        }
        for check in standing_in {
            if !selection.plan_checks.contains(check) {
                selection.plan_checks.push(check.clone());
            }
        }
    }
    selection
}

/// The detected checks of `roots`, without proposing or storing anything: what
/// a per-change verification leaves to the completion floor when the current
/// plan step has no check covering those roots (spec 109 D4).
pub fn detected_checks_of_roots(map: &RepositoryMap, roots: &[String]) -> Vec<CheckId> {
    if roots.is_empty() {
        return Vec::new();
    }
    map.restricted_to(roots)
        .roots
        .iter()
        .flat_map(|root| {
            root.commands
                .iter()
                .map(|command| CheckId::new(root.path.as_str(), command.command.as_str()))
        })
        .collect()
}

/// Per-change selection when the plan declares required checks (spec 109
/// D4), from the split [`scoped_selection`] made of `changed`: the current
/// step's check stands in for the detected checks of every owning root it
/// covers; a root only a finished or later step's check covers runs nothing
/// per change and is left to the completion floor; uncovered roots select
/// their detected checks as [`propose_checks`] does.
///
/// A covering check `deferred` reports — one whose own plan step is still
/// open (spec 105 §4) — still displaces the detected checks but is not
/// proposed: its step runs it through the ordinary command flow, and the
/// gate reads that step's evidence. Proposing it here would write a
/// `CheckRun`, which the gate treats as authoritative over the step's later
/// command exit. A displaced root whose only plan check is deferred therefore
/// runs nothing per change, and that is `Proposed` with nothing in it, not
/// "no checks available". Reuse (spec 109 D6) applies to the plan checks as to
/// detected ones. With no plan checks this is exactly [`propose_checks`].
pub fn propose_scoped_checks(
    orchestrator: &ValidationOrchestrator,
    repository_root: &Path,
    map: &RepositoryMap,
    changed: &[String],
    scoped: &ScopedSelection,
    deferred: &dyn Fn(&CheckId) -> bool,
    reuse: &mut CheckReuse,
) -> Result<Selection> {
    if scoped.plan_checks.is_empty() && scoped.completion_roots.is_empty() && !scoped.setup_decides
    {
        return propose_checks(orchestrator, repository_root, map, changed, reuse);
    }
    let detected = if scoped.detected_roots.is_empty() {
        Selection::Proposed(Vec::new())
    } else {
        propose_checks_for_roots(
            orchestrator,
            repository_root,
            map,
            &scoped.detected_roots,
            true,
            reuse,
        )?
    };
    let runnable: Vec<CheckId> = scoped
        .plan_checks
        .iter()
        .filter(|check| !deferred(check))
        .cloned()
        .collect();
    let detected = match detected {
        // The covered roots have a plan check standing in for them, deferred
        // or not, or their detected checks wait for completion, so the change
        // as a whole is not one with no checks.
        Selection::NoChecksAvailable { .. } | Selection::OnlyDocumentation => {
            Selection::Proposed(Vec::new())
        }
        proposed => proposed,
    };
    let detected = with_setup_checks(
        orchestrator,
        repository_root,
        detected,
        &scoped.setup_checks,
        reuse,
    )?;
    append_plan_checks(
        orchestrator,
        repository_root,
        detected,
        &runnable,
        reuse,
        PlanCheckReason::ScopedForChange,
    )
}

/// Select the task-completion floor's roots and ask for their detected checks.
///
/// This is the same set [`floor_checks`] reports, kept as proposals so a
/// completion verification can run it through the ordinary approval and
/// command-policy path. Per-change selection uses [`propose_checks`] instead;
/// the split is what lets a member change run only the member's check while the
/// enclosing roots still gate completion (review fix R16).
///
/// The completion run does not drop a member's `cargo test` as covered by its
/// workspace root. That de-duplication is safe for a one-off obligation, but a
/// completion run also refreshes checks the task already selected: a repair
/// patch that changed a member after its per-change check passed would
/// otherwise leave that check stale with nothing left to rerun it.
///
/// Spec 109 D9: the [`DeclaredFloor`] checks the change brings in are proposed
/// after the detected ones, through the same policy path, so a root with no
/// detected check is verified by its approved plan's checks and the user's
/// `project_checks` instead of ending "no checks available".
pub fn propose_completion_checks(
    orchestrator: &ValidationOrchestrator,
    repository_root: &Path,
    map: &RepositoryMap,
    changed: &[String],
    declared: &DeclaredFloor,
    reuse: &mut CheckReuse,
) -> Result<Selection> {
    let detected = propose_checks_for_roots(
        orchestrator,
        repository_root,
        map,
        &select_floor_roots(map, &declared.files_for_detection(changed)),
        false,
        reuse,
    )?;
    let detected = match detected {
        // A setup decides about some file, so what is empty here is its answer
        // and not a lack of checks.
        Selection::OnlyDocumentation | Selection::NoChecksAvailable { .. }
            if !declared.setup_files.is_empty() =>
        {
            Selection::Proposed(Vec::new())
        }
        detected => detected,
    };
    let detected = with_setup_checks(
        orchestrator,
        repository_root,
        detected,
        &declared.setup_checks,
        reuse,
    )?;
    let of_source = |wanted: DeclaredSource| -> Vec<CheckId> {
        declared
            .checks_for(map, changed)
            .into_iter()
            .filter(|(_, source)| *source == wanted)
            .map(|(check, _)| check)
            .collect()
    };
    let plan = of_source(DeclaredSource::Plan);
    let project = of_source(DeclaredSource::Project);
    let selection = append_declared(
        orchestrator,
        repository_root,
        detected,
        &plan,
        reuse,
        PlanCheckReason::FloorForUndetectedRoot,
    )?;
    append_declared(
        orchestrator,
        repository_root,
        selection,
        &project,
        reuse,
        PlanCheckReason::ProjectCheck,
    )
}

/// [`append_plan_checks`] for declared floor checks: when every one of them
/// was reused, the selection is the reused results, not "no checks
/// available" (spec 109 D6).
fn append_declared(
    orchestrator: &ValidationOrchestrator,
    repository_root: &Path,
    selection: Selection,
    checks: &[CheckId],
    reuse: &mut CheckReuse,
    reason: PlanCheckReason,
) -> Result<Selection> {
    if checks.is_empty() {
        return Ok(selection);
    }
    let selection = match selection {
        Selection::OnlyDocumentation | Selection::NoChecksAvailable { .. } => {
            Selection::Proposed(Vec::new())
        }
        proposed => proposed,
    };
    append_plan_checks(
        orchestrator,
        repository_root,
        selection,
        checks,
        reuse,
        reason,
    )
}

fn propose_checks_for_roots(
    orchestrator: &ValidationOrchestrator,
    repository_root: &Path,
    map: &RepositoryMap,
    roots: &[String],
    drop_covered: bool,
    reuse: &mut CheckReuse,
) -> Result<Selection> {
    if roots.is_empty() {
        return Ok(Selection::OnlyDocumentation);
    }
    let mut restricted = map.restricted_to(roots);
    if drop_covered {
        drop_covered_member_checks(repository_root, &mut restricted);
    }
    let reused_any = drop_reused(&mut restricted, reuse);
    let proposals = orchestrator.propose_detected_validations(repository_root, &restricted)?;
    Ok(selection_from_proposals(
        repository_root,
        roots,
        proposals,
        reused_any,
    ))
}

/// Remove the commands `reuse` reuses from a restricted map before anything is
/// proposed (spec 109 D6), so a reused check is never stored, audited as
/// proposed, or run. Returns whether any was removed.
fn drop_reused(map: &mut RepositoryMap, reuse: &mut CheckReuse) -> bool {
    let mut reused_any = false;
    for root in &mut map.roots {
        if root.user_override == Some(crate::repository_map::RootOverride::Removed) {
            // Never proposed anyway; reporting it reused would be invented.
            continue;
        }
        let path = root.path.clone();
        root.commands.retain(|command| {
            let reused = reuse.take(&CheckId::new(path.as_str(), command.command.as_str()));
            reused_any |= reused;
            !reused
        });
    }
    reused_any
}

/// Propose exactly the requested checks, with no other command from their
/// roots.
///
/// Review follow-up to R16: an answer-time completion run must run only the
/// floor checks that are missing or stale, never a plan-declared check the
/// model owns. Restricting the map to the identity's root and then retaining
/// only the requested commands means nothing is stored that will not run.
pub fn propose_checks_exactly(
    orchestrator: &ValidationOrchestrator,
    repository_root: &Path,
    map: &RepositoryMap,
    checks: &[CheckId],
    project_checks: &[CheckId],
    reuse: &mut CheckReuse,
) -> Result<Selection> {
    if checks.is_empty() {
        return Ok(Selection::OnlyDocumentation);
    }
    let roots: Vec<String> = checks
        .iter()
        .map(|check| check.working_directory.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut restricted = map.restricted_to(&roots);
    for root in &mut restricted.roots {
        root.commands.retain(|command| {
            checks.iter().any(|check| {
                check.working_directory == root.path && check.command == command.command
            })
        });
    }
    // A requested check no root detects but the user configured for this
    // project (spec 109 D9) is proposed through the same policy path rather
    // than silently left out. Any other undetected one — a finished step's
    // stale plan check — is the caller's to add with its own reason.
    let undetected: Vec<CheckId> = checks
        .iter()
        .filter(|check| project_checks.contains(check))
        .filter(|check| {
            !restricted.roots.iter().any(|root| {
                root.path == check.working_directory
                    && root
                        .commands
                        .iter()
                        .any(|command| command.command == check.command)
            })
        })
        .cloned()
        .collect();
    let reused_any = drop_reused(&mut restricted, reuse);
    let proposals = orchestrator.propose_detected_validations(repository_root, &restricted)?;
    let detected = selection_from_proposals(repository_root, &roots, proposals, reused_any);
    append_declared(
        orchestrator,
        repository_root,
        detected,
        &undetected,
        reuse,
        PlanCheckReason::ProjectCheck,
    )
}

/// Adds the plan-declared checks the gate says must run again to a selection.
///
/// Spec 106 Task 6: a finished step's required check can only be refreshed by
/// the verification loop (see `CompletionGateService::plan_checks_needing_rerun`).
/// A check the selection already proposes is not proposed twice. Each added
/// check keeps the gate's identity, so its `CheckRun` is the one the gate
/// reads, and is proposed through the ordinary command policy.
pub fn with_plan_checks(
    orchestrator: &ValidationOrchestrator,
    repository_root: &Path,
    selection: Selection,
    checks: &[CheckId],
    reuse: &mut CheckReuse,
) -> Result<Selection> {
    append_plan_checks(
        orchestrator,
        repository_root,
        selection,
        checks,
        reuse,
        PlanCheckReason::StaleRerun,
    )
}

/// Adds a setup's checks to a selection (spec 122 requirement 17). They go
/// through the command policy as any command does; the setup only tells the card
/// where the command comes from and that it runs in Docker.
pub fn with_setup_checks(
    orchestrator: &ValidationOrchestrator,
    repository_root: &Path,
    selection: Selection,
    checks: &[SetupCheck],
    reuse: &mut CheckReuse,
) -> Result<Selection> {
    if checks.is_empty() {
        return Ok(selection);
    }
    let mut proposed = match selection {
        Selection::Proposed(proposed) => proposed,
        Selection::OnlyDocumentation | Selection::NoChecksAvailable { .. } => Vec::new(),
    };
    for check in checks {
        if proposed
            .iter()
            .any(|(existing, _)| *existing == check.check)
            || reuse.take(&check.check)
        {
            continue;
        }
        let working_directory = if check.check.working_directory.is_empty() {
            repository_root.to_path_buf()
        } else {
            repository_root.join(&check.check.working_directory)
        };
        let proposal = orchestrator.propose_setup_command(
            repository_root,
            &working_directory,
            &check.check.command,
            &check.command,
        )?;
        proposed.push((check.check.clone(), proposal));
    }
    Ok(Selection::Proposed(proposed))
}

/// Why a plan check is proposed, for the proposal's stored reason.
#[derive(Debug, Clone, Copy)]
enum PlanCheckReason {
    /// A finished step's check went stale (spec 106 Task 6).
    StaleRerun,
    /// The plan's scoped check verifies a change (spec 109 D4).
    ScopedForChange,
    /// The plan's check is the completion floor of a root Damaian detects no
    /// check for (spec 109 D9).
    FloorForUndetectedRoot,
    /// A check the user configured for this repository (spec 109 D9).
    ProjectCheck,
}

fn append_plan_checks(
    orchestrator: &ValidationOrchestrator,
    repository_root: &Path,
    selection: Selection,
    checks: &[CheckId],
    reuse: &mut CheckReuse,
    reason: PlanCheckReason,
) -> Result<Selection> {
    let mut proposed = match selection {
        Selection::Proposed(proposed) => proposed,
        other if checks.is_empty() => return Ok(other),
        _ => Vec::new(),
    };
    for check in checks {
        if proposed.iter().any(|(existing, _)| existing == check) {
            continue;
        }
        // The gate asked for this check because its run is stale, so it is
        // normally not reusable; reuse still decides, for one rule everywhere.
        if reuse.take(check) {
            continue;
        }
        let working_directory = if check.working_directory.is_empty() {
            repository_root.to_path_buf()
        } else {
            repository_root.join(&check.working_directory)
        };
        let proposal = match reason {
            PlanCheckReason::StaleRerun => {
                orchestrator.propose_plan_check(repository_root, &working_directory, &check.command)
            }
            PlanCheckReason::ScopedForChange => orchestrator.propose_scoped_plan_check(
                repository_root,
                &working_directory,
                &check.command,
            ),
            PlanCheckReason::FloorForUndetectedRoot => orchestrator.propose_floor_plan_check(
                repository_root,
                &working_directory,
                &check.command,
            ),
            PlanCheckReason::ProjectCheck => orchestrator.propose_project_check(
                repository_root,
                &working_directory,
                &check.command,
            ),
        }?;
        proposed.push((check.clone(), proposal));
    }
    Ok(Selection::Proposed(proposed))
}

fn selection_from_proposals(
    repository_root: &Path,
    roots: &[String],
    proposals: Vec<CommandProposal>,
    reused_any: bool,
) -> Selection {
    // Every check reused is a selection with nothing left to propose, not
    // "no checks were available": the reused results are the verification.
    if proposals.is_empty() && !reused_any {
        return Selection::NoChecksAvailable {
            roots: roots.to_vec(),
        };
    }
    Selection::Proposed(
        proposals
            .into_iter()
            .map(|proposal| {
                // Check identity is repository-relative. Proposals carry the
                // absolute directory they will run in; the map only ever
                // proposes roots inside the repository, so the relative form
                // exists. The fallback keeps the identity unique rather than
                // silently collapsing it onto the repository root.
                let working_directory =
                    relative_location(repository_root, Path::new(&proposal.working_directory))
                        .unwrap_or_else(|| proposal.working_directory.clone());
                let check = CheckId::new(working_directory, proposal.command.clone());
                (check, proposal)
            })
            .collect(),
    )
}

/// A member's `cargo test` repeats what its workspace root's `cargo test`
/// already runs (spec 90), so it is removed from the restricted map before
/// anything is proposed: nothing is stored that will not run (§5.2).
fn drop_covered_member_checks(repository_root: &Path, map: &mut RepositoryMap) {
    let runs_cargo_test = |root: &crate::repository_map::ProjectRoot| {
        root.commands
            .iter()
            .any(|item| item.command == "cargo test")
    };
    let workspace_roots: Vec<String> = map
        .roots
        .iter()
        .filter(|root| runs_cargo_test(root))
        .map(|root| root.path.clone())
        .collect();
    for root in &mut map.roots {
        let covered = workspace_roots.iter().any(|workspace| {
            workspace != &root.path
                && cargo_workspace_runs_member(repository_root, workspace, &root.path)
        });
        if covered {
            root.commands.retain(|item| item.command != "cargo test");
        }
    }
}

/// Whether `cargo test` in `root` runs the tests of the package in `member`
/// (both repository-relative). Read conservatively, without a TOML parser:
/// only a virtual workspace (`[workspace]` and no `[package]`) with no
/// `default-members` and no `exclude`, whose `members` patterns name the
/// member, and whose member is not a workspace of its own. Anything else keeps
/// both checks, which is the old behaviour and never misses a test.
fn cargo_workspace_runs_member(repository_root: &Path, root: &str, member: &str) -> bool {
    let relative = if root.is_empty() {
        member
    } else {
        match member
            .strip_prefix(root)
            .and_then(|rest| rest.strip_prefix('/'))
        {
            Some(rest) => rest,
            None => return false,
        }
    };
    let manifest = |directory: &str| {
        std::fs::read_to_string(repository_root.join(directory).join("Cargo.toml")).ok()
    };
    let (Some(root_manifest), Some(member_manifest)) = (manifest(root), manifest(member)) else {
        return false;
    };
    let sections = |text: &str| {
        text.lines()
            .map(str::trim)
            .filter(|line| line.starts_with('['))
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    if sections(&member_manifest)
        .iter()
        .any(|section| section == "[workspace]")
    {
        return false;
    }
    let root_sections = sections(&root_manifest);
    if !root_sections.iter().any(|section| section == "[workspace]")
        || root_sections.iter().any(|section| section == "[package]")
    {
        return false;
    }
    let workspace: String = root_manifest
        .lines()
        .skip_while(|line| line.trim() != "[workspace]")
        .skip(1)
        // A multi-line `members = [` array's own lines do not start with `[`,
        // so the section is read up to the next table header.
        .take_while(|line| !line.trim().starts_with('['))
        .collect::<Vec<_>>()
        .join("\n");
    let key_lines = |key: &str| {
        workspace
            .lines()
            .any(|line| line.trim_start().starts_with(key))
    };
    if key_lines("default-members") || key_lines("exclude") {
        return false;
    }
    let Some(start) = workspace.find("members") else {
        return false;
    };
    let Some(open) = workspace[start..].find('[') else {
        return false;
    };
    let Some(close) = workspace[start + open..].find(']') else {
        return false;
    };
    workspace[start + open + 1..start + open + close]
        .split(',')
        .map(|entry| {
            entry
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .trim_end_matches('/')
        })
        .filter(|pattern| !pattern.is_empty())
        .any(|pattern| crate::ignore::glob_match(pattern, relative))
}
