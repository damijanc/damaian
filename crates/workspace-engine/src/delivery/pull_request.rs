//! The pull request: its draft, its creation and its recovery (spec 37
//! proposal §5.1, §5.3, §5.5, §5.6; decisions D4, D11, D13).
//!
//! A pull request is prepared only from a push record that finished (`pushed`,
//! or `already_pushed` when the remote already had the commit), with the
//! remote head still at that commit. Preparation searches for an existing
//! pull request first and shows an open one instead of preparing another. The
//! transport is chosen once, here, and recorded; the apply and the recovery
//! reopen exactly that one and never fall back to another.
//!
//! The body is composed in fixed sections, from recorded data only, and is
//! secret-scanned as composed (not a redacted preview). The user may edit
//! everything; the apply sends the edited text and records its SHA-256 and
//! size, never the text, in the audit log.
//!
//! The creation is bracketed by a `pull_request_create` side-effecting marker.
//! A crash between the markers leaves an unknown outcome, which
//! [`DeliveryEngine::inspect_pull_request`] resolves by searching, never by
//! creating: one new match is adopted, none means a retry needs a fresh
//! preparation and approval, several are listed and nothing happens.

use super::{
    BaseEvidence, BaseResolution, DeliveryEngine, DeliveryError, DeliveryRecord, ExternalWrite,
    McpTokenLookup, PULL_REQUEST_CREATE_ACTION, PullRequestPayload, PullRequestTransportKind,
    PushPreparation, Refusal, ReportedPullRequest, TransportContext, TransportSelection,
};
use crate::cancel::CancelToken;
use crate::commit::session_verification_report;
use crate::error::{ClientError, Result};
use crate::git_service::GitHubRepo;
use crate::hash::{create_id, now_millis, sha256_hex};
use crate::model::{ModelAdapter, ModelMessage, ModelRequest};
use crate::plan::TaskPlan;
use crate::session::TaskStatus;
use crate::verification::VerificationReport;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// What the validation section says when the session recorded no checks
/// (proposal §5.6).
pub const NO_CHECKS_RUN: &str = "No checks were run by Damaian for these changes.";

/// The most commit-message text one drafting call carries.
const DRAFT_PROMPT_CHARS: usize = 6_000;
/// A title longer than this is cut; GitHub shows about this much.
const TITLE_CHARS: usize = 120;

/// What reaches a remote transport: the MCP token resolver and the stop.
#[derive(Clone, Copy)]
pub struct RemoteAccess<'a> {
    pub tokens: McpTokenLookup<'a>,
    pub cancel: &'a CancelToken,
}

impl<'a> RemoteAccess<'a> {
    pub(super) fn context(
        &self,
        root: &'a Path,
        session_id: &'a str,
        task_id: Option<&'a str>,
    ) -> TransportContext<'a> {
        TransportContext {
            root,
            session_id,
            task_id,
            tokens: self.tokens,
            cancel: self.cancel,
        }
    }
}

/// What the caller brings to a pull-request preparation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestInputs {
    /// The base the user chose; otherwise the push record's evidence, or a
    /// question.
    #[serde(default)]
    pub base: Option<String>,
    /// The caller's title and summary (the model's `propose_pull_request`
    /// tool). When either is set, no drafting call is made.
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    /// Issue references as the user typed them, quoted verbatim.
    #[serde(default)]
    pub issues: String,
    #[serde(default)]
    pub draft: bool,
}

/// One top-level directory's share of the diff against the base.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeArea {
    /// `crates/`, or `(repository root)` for top-level files. Redacted.
    pub area: String,
    pub files: usize,
    pub additions: u64,
    pub deletions: u64,
    /// Files Git reports as binary, which have no line counts.
    pub binary_files: usize,
}

/// The composed pull request (proposal §5.6), shown in full and editable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestDraft {
    pub title: String,
    /// The whole body, as composed and as scanned. Not redacted: it is what
    /// would be sent, so the user must see and be able to edit exactly it.
    pub body: String,
    /// `model`, `caller` or `fallback`.
    pub summary_source: String,
    /// Why the fallback was used, for the dialog to say.
    pub summary_note: Option<String>,
    /// `<abbrev> <subject>` per commit, newest first, redacted.
    pub commits: Vec<String>,
    pub areas: Vec<ChangeArea>,
    /// The validation section's lines, exactly as they appear in the body.
    pub validation: Vec<String>,
    /// Unverified plan steps, one per line.
    pub known_limitations: Vec<String>,
    pub issues: String,
    pub draft: bool,
    /// The secret categories found in the composed title and body. Never the
    /// values.
    pub secret_findings: Vec<String>,
    pub secrets_require_override: bool,
}

/// What a pull-request preparation tells the dialog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestPreparation {
    /// `prepared` (a record to approve), `existing` (an open pull request is
    /// shown instead), `needs_base` (the base is asked for: `base` holds the
    /// question) or `refused`.
    pub status: String,
    pub prepare_id: Option<String>,
    pub push_id: String,
    pub repository_root: String,
    pub session_id: String,
    pub repository: Option<GitHubRepo>,
    pub head: Option<String>,
    pub head_oid: Option<String>,
    pub base: Option<BaseResolution>,
    /// `Some(true)` when the transport reports the base protected. Shown, and
    /// the pull request is still creatable (§5.3).
    pub base_protected: Option<bool>,
    pub transport: Option<PullRequestTransportKind>,
    /// Why this transport, in the user's words; for `no_transport`, how to set
    /// one up.
    pub transport_reason: Option<String>,
    /// The exact act the publication approval names.
    pub write: Option<ExternalWrite>,
    pub draft: Option<PullRequestDraft>,
    /// The open pull requests found for this head and base (`existing`).
    pub existing: Vec<ReportedPullRequest>,
    pub refusal_code: Option<String>,
    pub refusal: Option<String>,
    pub can_apply: bool,
}

/// The publication approval, with the text the user approved. Owned strings:
/// it crosses the shell boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestRequest {
    pub prepare_id: String,
    /// The prepared record's write, sent back. Its repository, transport,
    /// head, head commit and base must be the record's; the title, body and
    /// draft flag come from the fields below, which the user may have edited.
    pub approved: ExternalWrite,
    pub title: String,
    pub body: String,
    pub draft: bool,
    /// The user ticked the override for a secret found in the title or body.
    pub allow_secrets: bool,
    pub approved_by: String,
}

/// A pull request the transport reported creating.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestOutcome {
    pub prepare_id: String,
    /// The write as sent: its `bodySha256` is the sent body's.
    pub write: ExternalWrite,
    pub pull_request: ReportedPullRequest,
}

/// A duplicate search for a pull-request record (§5.5). It never creates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestInspection {
    pub prepare_id: String,
    /// The record's state after the inspection.
    pub state: String,
    /// `adopted` (exactly one new pull request: it is this one),
    /// `none_found` (none: a retry needs a new preparation and approval),
    /// `several` (listed; nothing is done) or `search_failed` (the outcome
    /// stays unknown).
    pub outcome: String,
    pub found: Vec<ReportedPullRequest>,
    pub message: String,
}

impl DeliveryEngine {
    /// [`Self::prepare_push`], then the protected-head refusal (§5.3): when a
    /// pull-request transport is available and reports the head branch
    /// protected, the push is refused before its card. A transport that
    /// cannot tell, or no transport at all, is unknown and never a refusal.
    pub fn prepare_push_checked(
        &self,
        root: impl AsRef<Path>,
        session_id: &str,
        requested_base: Option<&str>,
        access: RemoteAccess<'_>,
    ) -> Result<PushPreparation> {
        let root = root.as_ref();
        let preparation = self.prepare_push(root, session_id, requested_base)?;
        let (true, Some(prepare_id), Some(branch), Some(repository)) = (
            preparation.can_apply,
            preparation.prepare_id.clone(),
            preparation.branch.clone(),
            preparation.repository.clone(),
        ) else {
            return Ok(preparation);
        };
        let TransportSelection::Selected { mut transport, .. } =
            self.select_pull_request_transport(access.context(root, session_id, None))
        else {
            return Ok(preparation);
        };
        if transport.head_protected(&repository, &branch) != Some(true) {
            return Ok(preparation);
        }
        let refusal = Refusal::new(
            "push_head_protected",
            format!(
                "`{branch}` is a protected branch on {}/{}. Damaian does not push to it; create a \
                 branch for this work and push that instead.",
                repository.owner(),
                repository.name()
            ),
        );
        let mut record = self.load_record(&prepare_id)?;
        record.state = "refused".to_string();
        record.failure = Some(refusal.message.clone());
        self.save_record(&record)?;
        let mut preparation = preparation;
        preparation.prepare_id = None;
        preparation.write = None;
        self.refused_preparation(preparation, refusal)
    }

    /// Prepare a pull request from a finished push (proposal §5.1, §5.5, §5.6).
    ///
    /// Refused outside Code mode, with `allow_remote_writes` off, before its
    /// push finished, when the remote head moved off the pushed commit, with
    /// no transport, when the transport reports the head protected, and when
    /// the duplicate search cannot run. An open pull request for the same
    /// head and base is returned (`existing`) instead of a preparation; a base
    /// without evidence comes back as a question (`needs_base`).
    ///
    /// `model` drafts the title and summary from the commit messages and a
    /// redacted diff stat when the caller gave neither; without one, or when
    /// its answer is unusable, the first commit's subject and the commit list
    /// are used and the draft says so.
    pub fn prepare_pull_request(
        &self,
        root: impl AsRef<Path>,
        session_id: &str,
        push_id: &str,
        inputs: &PullRequestInputs,
        model: Option<&mut dyn ModelAdapter>,
        access: RemoteAccess<'_>,
    ) -> Result<PullRequestPreparation> {
        let root = root.as_ref();
        let mut preparation = PullRequestPreparation {
            status: "refused".to_string(),
            prepare_id: None,
            push_id: push_id.to_string(),
            repository_root: root.to_string_lossy().to_string(),
            session_id: session_id.to_string(),
            repository: None,
            head: None,
            head_oid: None,
            base: None,
            base_protected: None,
            transport: None,
            transport_reason: None,
            write: None,
            draft: None,
            existing: Vec::new(),
            refusal_code: None,
            refusal: None,
            can_apply: false,
        };
        if let Some(refusal) = self.policy_refusal(session_id)? {
            return self.refused_pull_request(preparation, refusal);
        }
        let push = match self.finished_push(root, push_id)? {
            Ok(push) => push,
            Err(refusal) => return self.refused_pull_request(preparation, refusal),
        };
        preparation.repository = Some(push.repository.clone());
        preparation.head = Some(push.head.clone());
        preparation.head_oid = Some(push.head_oid.clone());

        let base = match &inputs.base {
            Some(base) => match self.validate_base_name(root, base) {
                Ok(()) => BaseResolution::Resolved {
                    base: base.clone(),
                    evidence: vec![BaseEvidence::UserStated],
                },
                Err(refusal) => {
                    return self.refused_pull_request(
                        preparation,
                        Refusal::new("pull_request_invalid_base", refusal.message),
                    );
                }
            },
            None => match push.record.base.clone() {
                Some(resolved @ BaseResolution::Resolved { .. }) => resolved,
                _ => self.resolve_base(root, &push.head, &push.remote)?,
            },
        };
        preparation.base = Some(base.clone());
        let Some(base_name) = base.base().map(str::to_string) else {
            preparation.status = "needs_base".to_string();
            return Ok(preparation);
        };
        if base_name == push.head {
            return self.refused_pull_request(
                preparation,
                Refusal::new(
                    "pull_request_head_is_base",
                    format!("`{base_name}` is both the head and the base of this pull request."),
                ),
            );
        }
        let Some(base_ref) = self.base_ref(root, &push.remote, &base_name) else {
            return self.refused_pull_request(
                preparation,
                Refusal::new(
                    "pull_request_unknown_base",
                    format!(
                        "Damaian cannot find `{base_name}` in this repository. Fetch `{}` and \
                         prepare the pull request again.",
                        push.remote
                    ),
                ),
            );
        };

        let (mut transport, reason) =
            match self.select_pull_request_transport(access.context(root, session_id, None)) {
                TransportSelection::Selected { transport, reason } => (transport, reason),
                TransportSelection::NoTransport { guidance } => {
                    preparation.transport_reason = Some(guidance.clone());
                    return self.refused_pull_request(
                        preparation,
                        Refusal::new("pull_request_no_transport", guidance),
                    );
                }
            };
        let kind = transport.kind();
        preparation.transport = Some(kind.clone());
        preparation.transport_reason = Some(reason);
        if transport.head_protected(&push.repository, &push.head) == Some(true) {
            return self.refused_pull_request(
                preparation,
                Refusal::new(
                    "pull_request_head_protected",
                    format!(
                        "`{}` is a protected branch. Damaian does not open a pull request from \
                         it; create a branch for this work instead.",
                        push.head
                    ),
                ),
            );
        }
        preparation.base_protected = transport.head_protected(&push.repository, &base_name);

        let found = match transport.find(&push.repository, &push.head, &base_name) {
            Ok(found) => found,
            Err(error) => {
                self.audit_search(
                    &kind,
                    session_id,
                    None,
                    "prepare",
                    "search_failed",
                    0,
                    Some(&error.message),
                );
                return self.refused_pull_request(
                    preparation,
                    Refusal::new(
                        "pull_request_search_failed",
                        format!(
                            "Damaian could not check whether a pull request from `{}` into \
                             `{base_name}` already exists, so it will not prepare one: {}",
                            push.head, error.message
                        ),
                    ),
                );
            }
        };
        let open: Vec<ReportedPullRequest> = found
            .iter()
            .filter(|pull_request| pull_request.state.as_deref() == Some("open"))
            .cloned()
            .collect();
        self.audit_search(
            &kind,
            session_id,
            None,
            "prepare",
            if open.is_empty() { "none_open" } else { "open" },
            found.len(),
            None,
        );
        if !open.is_empty() {
            preparation.status = "existing".to_string();
            preparation.existing = open;
            return Ok(preparation);
        }

        let draft = self.compose_draft(
            root,
            session_id,
            &push.head_oid,
            &base_ref,
            inputs,
            model,
            access.cancel,
        )?;
        let body_sha256 = sha256_hex(draft.body.as_bytes());
        let write = ExternalWrite::CreatePullRequest {
            transport: kind,
            repository: push.repository.clone(),
            base: base_name,
            head: push.head.clone(),
            head_oid: push.head_oid.clone(),
            title: draft.title.clone(),
            body_sha256,
            body_bytes: draft.body.len(),
            draft: draft.draft,
        };
        let record = DeliveryRecord {
            prepare_id: create_id("pull_request"),
            repository_root: push.record.repository_root.clone(),
            session_id: session_id.to_string(),
            task_id: None,
            write: write.clone(),
            repository: push.repository.clone(),
            remote_url: push.record.remote_url.clone(),
            base: Some(base),
            remote_oid_at_prepare: Some(push.head_oid.clone()),
            state: "prepared".to_string(),
            prepared_at_ms: now_millis(),
            applied_at_ms: None,
            git_commands: Vec::new(),
            failure: None,
            depends_on: Some(push.record.prepare_id.clone()),
            pull_request_draft: Some(draft.clone()),
            known_pull_requests: found
                .iter()
                .filter_map(|pull_request| pull_request.number)
                .collect(),
            pull_request: None,
        };
        self.save_record(&record)?;
        self.audit_pull_request(
            "pull_request_prepared",
            &record,
            &[
                ("summarySource", draft.summary_source.clone()),
                ("secretFindings", draft.secret_findings.len().to_string()),
                ("outcome", "prepared".to_string()),
            ],
        )?;
        preparation.status = "prepared".to_string();
        preparation.prepare_id = Some(record.prepare_id);
        preparation.write = Some(write);
        preparation.draft = Some(draft);
        preparation.can_apply = true;
        Ok(preparation)
    }

    /// Create the prepared pull request with the text the user approved.
    ///
    /// The approval must be a pull-request act naming this record's
    /// repository, transport, head, head commit and base; a push approval, a
    /// different pull request, or a record already applied is refused before
    /// anything is sent. The push it depends on must have finished and the
    /// remote head must still be at the prepared commit. A secret in the title
    /// or body needs the override, which is audited. The recorded transport is
    /// reopened, never swapped, and searched once more: an open pull request
    /// that appeared since the preparation is shown instead.
    pub fn create_pull_request(
        &self,
        request: &PullRequestRequest,
        access: RemoteAccess<'_>,
    ) -> std::result::Result<PullRequestOutcome, DeliveryError> {
        let mut record = self
            .load_record(&request.prepare_id)
            .map_err(DeliveryError::from)?;
        let ExternalWrite::CreatePullRequest {
            transport: kind,
            repository,
            base,
            head,
            head_oid,
            ..
        } = record.write.clone()
        else {
            return Err(self.refuse_pull_request_apply(
                &record,
                "pull_request_approval_mismatch",
                "That record is not a pull request. Nothing was sent.",
            ));
        };
        let ExternalWrite::CreatePullRequest {
            transport: approved_kind,
            repository: approved_repository,
            base: approved_base,
            head: approved_head,
            head_oid: approved_head_oid,
            ..
        } = &request.approved
        else {
            return Err(self.refuse_pull_request_apply(
                &record,
                "pull_request_approval_mismatch",
                "That approval is for a different act than a pull request. Nothing was sent; \
                 approve the prepared pull request itself.",
            ));
        };
        if record.state != "prepared" {
            let message = match record.state.as_str() {
                "created" => "This pull request was already created. Nothing was sent.",
                "applying" | "failed" => {
                    "This pull request was already sent once. Nothing was sent again; check \
                     whether it exists before preparing it again."
                }
                "existing" => {
                    "An open pull request for this branch already exists. Nothing was sent."
                }
                _ => "That pull-request preparation is no longer current. Prepare it again.",
            };
            return Err(self.refuse_pull_request_apply(
                &record,
                "pull_request_not_prepared",
                message,
            ));
        }
        if *approved_kind != kind
            || *approved_repository != repository
            || *approved_base != base
            || *approved_head != head
            || *approved_head_oid != head_oid
        {
            return Err(self.refuse_pull_request_apply(
                &record,
                "pull_request_approval_mismatch",
                "That approval names a different pull request. Nothing was sent; approve the \
                 prepared pull request.",
            ));
        }
        if let Some(refusal) = self
            .policy_refusal(&record.session_id)
            .map_err(DeliveryError::from)?
        {
            return Err(self.refuse_pull_request_apply(&record, refusal.code, refusal.message));
        }
        let root = PathBuf::from(&record.repository_root);
        let push_id = record.depends_on.clone().unwrap_or_default();
        match self
            .finished_push(&root, &push_id)
            .map_err(DeliveryError::from)?
        {
            Ok(push) if push.head == head && push.head_oid == head_oid => {}
            Ok(_) => {
                return Err(self.refuse_pull_request_apply(
                    &record,
                    "pull_request_push_mismatch",
                    "The push this pull request depends on is for a different commit. Nothing \
                     was sent; prepare the pull request again.",
                ));
            }
            Err(refusal) => {
                return Err(self.refuse_pull_request_apply(&record, refusal.code, refusal.message));
            }
        }
        let title = request.title.trim().to_string();
        if title.is_empty() {
            return Err(self.refuse_pull_request_apply(
                &record,
                "pull_request_empty_title",
                "A pull request needs a title. Nothing was sent.",
            ));
        }
        let findings = self.secret_categories(&title, &request.body);
        if !findings.is_empty() && !request.allow_secrets {
            return Err(self.refuse_pull_request_apply(
                &record,
                "pull_request_secrets_require_override",
                format!(
                    "The title or body contains what looks like a secret ({}). Nothing was sent; \
                     remove it, or confirm it is safe to publish.",
                    findings.join(", ")
                ),
            ));
        }

        // The task exists first so the transport's commands are attributed to
        // it; the marker comes only once the transport is open and searched.
        let task = self
            .session_store
            .create_task(
                &record.session_id,
                "",
                &self.config.model_provider,
                &self.config.model_name,
            )
            .map_err(DeliveryError::from)?;
        let task = self
            .session_store
            .update_task_status(&task, TaskStatus::RunningTool, None)
            .map_err(DeliveryError::from)?;
        let fail_task = |message: &str| {
            let _ = self
                .session_store
                .update_task_status(&task, TaskStatus::Failed, Some(message));
        };
        let context = access.context(&root, &record.session_id, Some(&task.id));
        let mut transport = match self.open_pull_request_transport(&kind, context) {
            Ok(transport) => transport,
            Err(error) => {
                fail_task(&error.message);
                return Err(self.refuse_pull_request_apply(
                    &record,
                    "pull_request_transport_unavailable",
                    format!(
                        "{} Nothing was sent; this pull request was prepared for that transport \
                         and Damaian does not switch to another.",
                        error.message
                    ),
                ));
            }
        };
        match transport.find(&repository, &head, &base) {
            Ok(found) => {
                self.audit_search(
                    &kind,
                    &record.session_id,
                    Some(&record.prepare_id),
                    "apply",
                    "searched",
                    found.len(),
                    None,
                );
                let open: Vec<_> = found
                    .into_iter()
                    .filter(|pull_request| pull_request.state.as_deref() == Some("open"))
                    .collect();
                if !open.is_empty() {
                    record.state = "existing".to_string();
                    let _ = self.save_record(&record);
                    fail_task("an open pull request already exists");
                    return Err(self.refuse_pull_request_apply(
                        &record,
                        "pull_request_exists",
                        format!(
                            "An open pull request from `{head}` into `{base}` appeared since \
                             this was prepared ({}). Nothing was sent.",
                            describe_pull_requests(&open)
                        ),
                    ));
                }
            }
            Err(error) => {
                self.audit_search(
                    &kind,
                    &record.session_id,
                    Some(&record.prepare_id),
                    "apply",
                    "search_failed",
                    0,
                    Some(&error.message),
                );
                fail_task(&error.message);
                return Err(self.refuse_pull_request_apply(
                    &record,
                    "pull_request_search_failed",
                    format!(
                        "Damaian could not check for an existing pull request, so nothing was \
                         sent: {}",
                        error.message
                    ),
                ));
            }
        }

        let sent = ExternalWrite::CreatePullRequest {
            transport: kind.clone(),
            repository: repository.clone(),
            base: base.clone(),
            head: head.clone(),
            head_oid: head_oid.clone(),
            title: title.clone(),
            body_sha256: sha256_hex(request.body.as_bytes()),
            body_bytes: request.body.len(),
            draft: request.draft,
        };
        if !findings.is_empty() {
            self.audit_pull_request(
                "pull_request_secret_override",
                &DeliveryRecord {
                    write: sent.clone(),
                    ..record.clone()
                },
                &[
                    ("approvedBy", request.approved_by.clone()),
                    ("categories", findings.join(",")),
                    ("findings", findings.len().to_string()),
                ],
            )
            .map_err(DeliveryError::from)?;
        }
        // The durable marker exists before the request leaves, so a crash
        // between the pair classifies as an unknown external outcome.
        let marker = self
            .session_store
            .start_action(&task, PULL_REQUEST_CREATE_ACTION, &record.prepare_id, true)
            .map_err(DeliveryError::from)?;
        record.task_id = Some(task.id.clone());
        record.write = sent.clone();
        record.state = "applying".to_string();
        if let Err(error) = self.save_record(&record) {
            let _ = self.session_store.finish_action(marker, "failed");
            fail_task(&error.to_string());
            return Err(DeliveryError::Engine(format!(
                "The pull-request preparation could not be marked as applying: {error}. Nothing \
                 was sent."
            )));
        }
        let payload = PullRequestPayload {
            title,
            body: request.body.clone(),
            head,
            base,
            draft: request.draft,
        };
        match transport.create(&repository, &payload) {
            Ok(pull_request) => {
                record.state = "created".to_string();
                record.applied_at_ms = Some(now_millis());
                record.pull_request = Some(pull_request.clone());
                let _ = self.save_record(&record);
                let _ = self.session_store.finish_action(marker, "ok");
                let _ = self
                    .session_store
                    .update_task_status(&task, TaskStatus::Complete, None);
                self.audit_pull_request(
                    "pull_request_created",
                    &record,
                    &identity_fields(&request.approved_by, &pull_request),
                )
                .map_err(DeliveryError::from)?;
                Ok(PullRequestOutcome {
                    prepare_id: record.prepare_id.clone(),
                    write: sent,
                    pull_request,
                })
            }
            Err(error) => {
                record.state = "failed".to_string();
                record.failure = Some(error.message.clone());
                let _ = self.save_record(&record);
                let _ = self.session_store.finish_action(marker, "failed");
                fail_task(&error.message);
                let _ = self.audit_pull_request(
                    "pull_request_create_failed",
                    &record,
                    &[
                        ("approvedBy", request.approved_by.clone()),
                        ("detail", error.message.clone()),
                        ("outcome", "failed".to_string()),
                    ],
                );
                Err(DeliveryError::Engine(format!(
                    "{} Damaian does not retry a pull request automatically; check whether it \
                     exists before preparing it again.",
                    error.message
                )))
            }
        }
    }

    /// Search the record's own transport for the pull request an interrupted
    /// or failed creation may have opened (§5.5). It never creates: exactly
    /// one new match is adopted, none marks the record `not_created` (a retry
    /// needs a new preparation and approval), several are listed and nothing
    /// changes. If the search cannot run, the outcome stays unknown.
    pub fn inspect_pull_request(
        &self,
        prepare_id: &str,
        access: RemoteAccess<'_>,
    ) -> Result<PullRequestInspection> {
        let mut record = self.load_record(prepare_id)?;
        let ExternalWrite::CreatePullRequest {
            transport: kind,
            repository,
            base,
            head,
            ..
        } = record.write.clone()
        else {
            return Err(ClientError::InvalidInput(format!(
                "Delivery record {prepare_id} is not a pull request."
            )));
        };
        if record.state == "prepared" {
            return Err(ClientError::InvalidInput(format!(
                "Pull request {prepare_id} was never sent; there is nothing to inspect."
            )));
        }
        let root = PathBuf::from(&record.repository_root);
        let manual = format!(
            "Check by hand with `gh pr list --repo {}/{} --head {head} --base {base} --state all`, \
             or on the repository's pull requests page.",
            repository.owner(),
            repository.name()
        );
        let searched = self
            .open_pull_request_transport(&kind, access.context(&root, &record.session_id, None))
            .and_then(|mut transport| transport.find(&repository, &head, &base));
        let found = match searched {
            Ok(found) => found,
            Err(error) => {
                self.audit_search(
                    &kind,
                    &record.session_id,
                    Some(prepare_id),
                    "inspect",
                    "search_failed",
                    0,
                    Some(&error.message),
                );
                return Ok(PullRequestInspection {
                    prepare_id: prepare_id.to_string(),
                    state: record.state.clone(),
                    outcome: "search_failed".to_string(),
                    found: Vec::new(),
                    message: self
                        .scanner
                        .redact(&format!(
                            "Damaian could not search for the pull request, so whether it was \
                             created is still unknown: {} {manual}",
                            error.message
                        ))
                        .text,
                });
            }
        };
        // Pull requests that existed before this one was prepared are not it.
        let new: Vec<ReportedPullRequest> = found
            .into_iter()
            .filter(|pull_request| {
                pull_request
                    .number
                    .is_none_or(|number| !record.known_pull_requests.contains(&number))
            })
            .collect();
        let (outcome, message) = match new.as_slice() {
            [one] => {
                if record.state != "created" {
                    record.state = "created".to_string();
                    record.applied_at_ms.get_or_insert_with(now_millis);
                }
                record.pull_request = Some(one.clone());
                self.save_record(&record)?;
                (
                    "adopted",
                    format!(
                        "Found {}: the pull request was created. Damaian adopted it and will not \
                         create another.",
                        describe_pull_requests(&new)
                    ),
                )
            }
            [] => {
                if matches!(record.state.as_str(), "applying" | "failed") {
                    record.state = "not_created".to_string();
                    self.save_record(&record)?;
                }
                (
                    "none_found",
                    format!(
                        "No pull request from `{head}` into `{base}` was found, so it was not \
                         created. Creating it needs a new preparation and your approval again."
                    ),
                )
            }
            several => (
                "several",
                format!(
                    "{} pull requests from `{head}` into `{base}` were found ({}). Damaian cannot \
                     tell which one this was and does nothing; check them on GitHub.",
                    several.len(),
                    describe_pull_requests(several)
                ),
            ),
        };
        self.audit_search(
            &kind,
            &record.session_id,
            Some(prepare_id),
            "inspect",
            outcome,
            new.len(),
            None,
        );
        Ok(PullRequestInspection {
            prepare_id: prepare_id.to_string(),
            state: record.state.clone(),
            outcome: outcome.to_string(),
            found: new,
            message: self.scanner.redact(&message).text,
        })
    }

    /// The push a pull request depends on, when it finished and the remote
    /// head is still at its commit (§5.1).
    fn finished_push(
        &self,
        root: &Path,
        push_id: &str,
    ) -> Result<std::result::Result<FinishedPush, Refusal>> {
        let missing = || {
            Refusal::new(
                "pull_request_push_missing",
                "There is no push for this pull request. Push the branch first.",
            )
        };
        let record = match self.load_record(push_id) {
            Ok(record) => record,
            Err(_) => return Ok(Err(missing())),
        };
        let ExternalWrite::PushBranch {
            remote,
            local_ref,
            remote_ref,
            local_oid,
            ..
        } = &record.write
        else {
            return Ok(Err(missing()));
        };
        if !same_path(root, Path::new(&record.repository_root)) {
            return Ok(Err(Refusal::new(
                "pull_request_push_mismatch",
                "That push is for a different repository.",
            )));
        }
        if !matches!(record.state.as_str(), "pushed" | "already_pushed") {
            return Ok(Err(Refusal::new(
                "pull_request_push_not_finished",
                "The branch has not been pushed yet. Push it first; the pull request comes \
                 after.",
            )));
        }
        let head = local_ref
            .strip_prefix("refs/heads/")
            .unwrap_or(local_ref)
            .to_string();
        match self.ls_remote(root, remote, remote_ref, None, &CancelToken::new()) {
            Ok(Some(now)) if now == *local_oid => {}
            Ok(now) => {
                return Ok(Err(Refusal::new(
                    "pull_request_remote_moved",
                    format!(
                        "`{head}` on `{remote}` is {} instead of the pushed {local_oid}. Push \
                         again before opening a pull request.",
                        now.map_or_else(|| "gone".to_string(), |oid| format!("at {oid}"))
                    ),
                )));
            }
            Err(message) => {
                return Ok(Err(Refusal::new(
                    "pull_request_remote_unreadable",
                    format!("Damaian could not read `{remote}`: {message}"),
                )));
            }
        }
        Ok(Ok(FinishedPush {
            remote: remote.clone(),
            head,
            head_oid: local_oid.clone(),
            repository: record.repository.clone(),
            record,
        }))
    }

    /// The local ref the base is read from: the remote-tracking branch, else
    /// a local branch of that name.
    fn base_ref(&self, root: &Path, remote: &str, base: &str) -> Option<String> {
        [
            format!("refs/remotes/{remote}/{base}"),
            format!("refs/heads/{base}"),
        ]
        .into_iter()
        .find(|reference| self.ref_exists(root, reference))
    }

    /// The draft in proposal §5.6's fixed sections.
    #[allow(clippy::too_many_arguments)] // Each is a distinct input of the draft.
    fn compose_draft(
        &self,
        root: &Path,
        session_id: &str,
        head_oid: &str,
        base_ref: &str,
        inputs: &PullRequestInputs,
        model: Option<&mut dyn ModelAdapter>,
        cancel: &CancelToken,
    ) -> Result<PullRequestDraft> {
        let range = [head_oid, "--not", base_ref];
        let subjects: Vec<String> = self
            .git_text(root, &[&["log", "--format=%h %s"][..], &range[..]].concat())?
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect();
        let numstat = self
            .git_text(
                root,
                &["diff", "--numstat", &format!("{base_ref}...{head_oid}")],
            )?
            .unwrap_or_default();
        let (areas, files) = change_areas(&numstat);
        let areas: Vec<ChangeArea> = areas
            .into_iter()
            .map(|area| ChangeArea {
                area: self.scanner.redact(&area.area).text,
                ..area
            })
            .collect();

        let (title, summary, summary_source, summary_note) = match (&inputs.title, &inputs.summary)
        {
            (None, None) => {
                let messages = self
                    .git_text(
                        root,
                        &[&["log", "--format=%B%x1e"][..], &range[..]].concat(),
                    )?
                    .unwrap_or_default();
                match model {
                    Some(model) => match self.draft_with_model(model, &messages, &areas, cancel) {
                        Ok((title, summary)) => (title, summary, "model", None),
                        Err(why) => {
                            let (title, summary) = fallback_summary(&subjects);
                            (title, summary, "fallback", Some(why))
                        }
                    },
                    None => {
                        let (title, summary) = fallback_summary(&subjects);
                        (
                            title,
                            summary,
                            "fallback",
                            Some(
                                "No model was available, so the title is the first commit's \
                                 subject and the summary lists the commits."
                                    .to_string(),
                            ),
                        )
                    }
                }
            }
            (title, summary) => {
                let fallback = fallback_summary(&subjects);
                (
                    title
                        .as_deref()
                        .map(str::trim)
                        .filter(|title| !title.is_empty())
                        .map(str::to_string)
                        .unwrap_or(fallback.0),
                    summary.clone().unwrap_or_default().trim().to_string(),
                    "caller",
                    None,
                )
            }
        };

        let plan = self.latest_plan(session_id)?;
        let report =
            session_verification_report(&self.session_store, session_id, root, &files, &plan)?;
        let validation = validation_lines(report.as_ref());
        let known_limitations: Vec<String> = match &report {
            Some(report) => report.unverified_steps.clone(),
            None => plan
                .steps
                .iter()
                .filter(|step| step.is_unverified())
                .map(|step| step.title.clone())
                .collect(),
        };
        let issues = inputs.issues.clone();
        let body = compose_body(&summary, &areas, &validation, &known_limitations, &issues);
        let secret_findings = self.secret_categories(&title, &body);
        Ok(PullRequestDraft {
            title: truncate_chars(&title, TITLE_CHARS),
            body,
            summary_source: summary_source.to_string(),
            summary_note,
            commits: subjects
                .iter()
                .map(|line| self.scanner.redact(line).text)
                .collect(),
            areas,
            validation,
            known_limitations,
            issues,
            draft: inputs.draft,
            secrets_require_override: !secret_findings.is_empty(),
            secret_findings,
        })
    }

    /// One model call over the redacted commit messages and diff stat. The
    /// answer is the title on its first line and the summary after it.
    fn draft_with_model(
        &self,
        model: &mut dyn ModelAdapter,
        messages: &str,
        areas: &[ChangeArea],
        cancel: &CancelToken,
    ) -> std::result::Result<(String, String), String> {
        let messages = truncate_chars(&messages.replace('\u{1e}', "\n---\n"), DRAFT_PROMPT_CHARS);
        let stat = areas.iter().map(area_line).collect::<Vec<_>>().join("\n");
        // Commit messages and paths leave the machine here, so they cross the
        // scanner like any other model input.
        let prompt = self
            .scanner
            .redact(&format!(
                "Write a pull request title and summary for these commits.\n\nCommit \
                 messages:\n{messages}\n\nChanged files by area:\n{stat}\n\nAnswer with the \
                 title alone on the first line, then a blank line, then a summary of one or two \
                 short paragraphs. Plain text, no headings. Describe only what the commits \
                 say; do not claim anything was tested."
            ))
            .text;
        let request = ModelRequest {
            provider: self.config.model_provider.clone(),
            model: self.config.model_name.clone(),
            messages: vec![ModelMessage::user(prompt)],
            temperature: None,
            reasoning_level: None,
            stream: false,
            tools: None,
            max_tokens: Some(600),
            request_usage: false,
            emit_cache_breakpoints: false,
            image_token_rule: crate::provider_capabilities::ImageTokenRule::default(),
        };
        let mut on_token = |_token: &str| {};
        let mut on_wait = |_millis: u64| {};
        let run = model
            .stream_response(&request, cancel, &mut on_token, &mut on_wait)
            .map_err(|error| {
                format!(
                    "The model could not draft a summary ({}), so the title is the first \
                     commit's subject and the summary lists the commits.",
                    self.scanner.redact(&error.to_string()).text
                )
            })?;
        parse_model_draft(&run.content).ok_or_else(|| {
            "The model's draft was not usable, so the title is the first commit's subject and \
             the summary lists the commits."
                .to_string()
        })
    }

    /// The plan of the session's latest task that has one. Delivery's own
    /// synthetic tasks (a push, a commit) never do.
    fn latest_plan(&self, session_id: &str) -> Result<TaskPlan> {
        let plans = self.session_store.read_session_plans(session_id)?;
        let tasks = self.session_store.read_tasks(session_id)?;
        Ok(tasks
            .iter()
            .rev()
            .find_map(|task| plans.get(&task.id).cloned())
            .unwrap_or_else(|| TaskPlan::new(String::new(), 0)))
    }

    /// The secret categories in what would be published, deduplicated.
    fn secret_categories(&self, title: &str, body: &str) -> Vec<String> {
        let mut categories: Vec<String> = Vec::new();
        for finding in self
            .scanner
            .scan(title)
            .into_iter()
            .chain(self.scanner.scan(body))
        {
            if !categories.contains(&finding.category) {
                categories.push(finding.category);
            }
        }
        categories
    }

    fn refused_pull_request(
        &self,
        mut preparation: PullRequestPreparation,
        refusal: Refusal,
    ) -> Result<PullRequestPreparation> {
        self.audit_log.record(
            "pull_request_refused",
            &[
                ("actor", "user".to_string()),
                ("sessionId", preparation.session_id.clone()),
                ("pushId", preparation.push_id.clone()),
                ("stage", "prepare".to_string()),
                ("head", preparation.head.clone().unwrap_or_default()),
                (
                    "base",
                    preparation
                        .base
                        .as_ref()
                        .and_then(BaseResolution::base)
                        .unwrap_or_default()
                        .to_string(),
                ),
                ("reason", refusal.code.to_string()),
                ("detail", refusal.message.clone()),
                ("outcome", "refused".to_string()),
            ],
        )?;
        preparation.status = "refused".to_string();
        preparation.refusal_code = Some(refusal.code.to_string());
        preparation.refusal = Some(refusal.message);
        preparation.can_apply = false;
        Ok(preparation)
    }

    fn refuse_pull_request_apply(
        &self,
        record: &DeliveryRecord,
        code: &'static str,
        message: impl Into<String>,
    ) -> DeliveryError {
        let message = message.into();
        let _ = self.audit_pull_request(
            "pull_request_refused",
            record,
            &[
                ("stage", "apply".to_string()),
                ("reason", code.to_string()),
                ("detail", message.clone()),
                ("outcome", "refused".to_string()),
            ],
        );
        DeliveryError::refused(code, message)
    }

    /// Identities and sizes; never the body (requirement 17). The audit log
    /// redacts every field as well.
    fn audit_pull_request(
        &self,
        event: &str,
        record: &DeliveryRecord,
        extra: &[(&str, String)],
    ) -> Result<()> {
        let mut fields = vec![
            ("actor", "user".to_string()),
            ("sessionId", record.session_id.clone()),
            ("prepareId", record.prepare_id.clone()),
            ("pushId", record.depends_on.clone().unwrap_or_default()),
        ];
        if let ExternalWrite::CreatePullRequest {
            transport,
            repository,
            base,
            head,
            head_oid,
            title,
            body_sha256,
            body_bytes,
            draft,
        } = &record.write
        {
            fields.extend([
                ("transport", transport_label(transport)),
                (
                    "repository",
                    format!("{}/{}", repository.owner(), repository.name()),
                ),
                ("base", base.clone()),
                ("head", head.clone()),
                ("headOid", head_oid.clone()),
                ("title", title.clone()),
                ("bodyBytes", body_bytes.to_string()),
                ("bodySha256", body_sha256.clone()),
                ("draft", draft.to_string()),
            ]);
        }
        fields.extend(extra.iter().map(|(key, value)| (*key, value.clone())));
        self.audit_log.record(event, &fields)?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)] // One audit event's distinct fields.
    fn audit_search(
        &self,
        transport: &PullRequestTransportKind,
        session_id: &str,
        prepare_id: Option<&str>,
        stage: &str,
        outcome: &str,
        found: usize,
        detail: Option<&str>,
    ) {
        let mut fields = vec![
            ("actor", "user".to_string()),
            ("sessionId", session_id.to_string()),
            ("prepareId", prepare_id.unwrap_or_default().to_string()),
            ("transport", transport_label(transport)),
            ("stage", stage.to_string()),
            ("found", found.to_string()),
            ("outcome", outcome.to_string()),
        ];
        if let Some(detail) = detail {
            fields.push(("detail", detail.to_string()));
        }
        let _ = self.audit_log.record("pull_request_search", &fields);
    }
}

/// A push record a pull request may depend on.
struct FinishedPush {
    remote: String,
    head: String,
    head_oid: String,
    repository: GitHubRepo,
    record: DeliveryRecord,
}

fn same_path(left: &Path, right: &Path) -> bool {
    match (fs::canonicalize(left), fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

fn transport_label(transport: &PullRequestTransportKind) -> String {
    match transport {
        PullRequestTransportKind::Mcp { server } => format!("mcp:{server}"),
        PullRequestTransportKind::Gh => "gh".to_string(),
    }
}

fn identity_fields(
    approved_by: &str,
    pull_request: &ReportedPullRequest,
) -> Vec<(&'static str, String)> {
    vec![
        ("approvedBy", approved_by.to_string()),
        (
            "number",
            pull_request
                .number
                .map(|number| number.to_string())
                .unwrap_or_default(),
        ),
        ("url", pull_request.url.clone().unwrap_or_default()),
        ("linked", pull_request.link.is_some().to_string()),
        ("outcome", "created".to_string()),
    ]
}

fn describe_pull_requests(pull_requests: &[ReportedPullRequest]) -> String {
    pull_requests
        .iter()
        .map(|pull_request| {
            let name = pull_request.number.map_or_else(
                || "a pull request".to_string(),
                |number| format!("#{number}"),
            );
            match (&pull_request.state, &pull_request.url) {
                (Some(state), Some(url)) => format!("{name} ({state}, {url})"),
                (Some(state), None) => format!("{name} ({state})"),
                (None, Some(url)) => format!("{name} ({url})"),
                (None, None) => name,
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Per-area totals from `git diff --numstat`, and the changed paths.
fn change_areas(numstat: &str) -> (Vec<ChangeArea>, Vec<String>) {
    let mut areas: BTreeMap<String, ChangeArea> = BTreeMap::new();
    let mut files = Vec::new();
    for line in numstat.lines() {
        let mut fields = line.splitn(3, '\t');
        let (Some(added), Some(deleted), Some(path)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        // A rename reads `old => new` or `dir/{old => new}`; the new side is
        // what the branch has.
        let path = renamed_to(path);
        let area = match path.split_once('/') {
            Some((top, _)) => format!("{top}/"),
            None => "(repository root)".to_string(),
        };
        let entry = areas.entry(area.clone()).or_insert_with(|| ChangeArea {
            area,
            files: 0,
            additions: 0,
            deletions: 0,
            binary_files: 0,
        });
        entry.files += 1;
        match (added.parse::<u64>(), deleted.parse::<u64>()) {
            (Ok(added), Ok(deleted)) => {
                entry.additions += added;
                entry.deletions += deleted;
            }
            _ => entry.binary_files += 1,
        }
        files.push(path);
    }
    (areas.into_values().collect(), files)
}

fn renamed_to(path: &str) -> String {
    if let (Some(open), Some(close)) = (path.find('{'), path.find('}'))
        && open < close
        && let Some((_, to)) = path[open + 1..close].split_once(" => ")
    {
        let joined = format!("{}{to}{}", &path[..open], &path[close + 1..]);
        return joined.replace("//", "/");
    }
    match path.split_once(" => ") {
        Some((_, to)) => to.to_string(),
        None => path.to_string(),
    }
}

fn area_line(area: &ChangeArea) -> String {
    let files = if area.files == 1 {
        "1 file".to_string()
    } else {
        format!("{} files", area.files)
    };
    let binary = if area.binary_files > 0 {
        format!(", {} binary", area.binary_files)
    } else {
        String::new()
    };
    format!(
        "- `{}` — {files}, +{} −{}{binary}",
        area.area, area.additions, area.deletions
    )
}

/// The validation section's lines, from the recorded results only (proposal
/// §5.6, requirement 13): passing means ran and exited zero, a check that did
/// not run carries its reason, and a stale result is stated as not covering
/// this pull request.
fn validation_lines(report: Option<&VerificationReport>) -> Vec<String> {
    let Some(report) = report else {
        return vec![NO_CHECKS_RUN.to_string()];
    };
    let mut lines = Vec::new();
    if report.due {
        lines.push(
            "Verification was due and had not run when this was prepared; the results below do \
             not cover the latest changes."
                .to_string(),
        );
    }
    lines.extend(
        report
            .passed
            .iter()
            .map(|check| format!("Passed: {} — ran and exited zero.", check.label())),
    );
    lines.extend(
        report
            .failed
            .iter()
            .map(|failed| format!("Failed: {} — {}.", failed.check.label(), failed.reason)),
    );
    lines.extend(report.skipped.iter().map(|skipped| {
        let reason = if skipped.reason_label.is_empty() {
            skipped.reason.description()
        } else {
            skipped.reason_label.clone()
        };
        format!("Not run: {} — {reason}.", skipped.check.label())
    }));
    lines.extend(report.deferred.iter().map(|deferred| {
        format!(
            "Not run: {} — left to the plan step \"{}\".",
            deferred.check.label(),
            deferred.step
        )
    }));
    lines.extend(
        report
            .deferred_to_completion
            .iter()
            .map(|check| format!("Not run: {} — left to the completion check.", check.label())),
    );
    lines.extend(report.stale.iter().map(|check| {
        format!(
            "Stale: {} — ran before later changes; its result does not cover what is in this \
             pull request.",
            check.label()
        )
    }));
    if lines.is_empty() {
        lines.push(NO_CHECKS_RUN.to_string());
    }
    lines
}

fn compose_body(
    summary: &str,
    areas: &[ChangeArea],
    validation: &[String],
    known_limitations: &[String],
    issues: &str,
) -> String {
    let mut body = String::new();
    body.push_str("## Summary\n\n");
    body.push_str(summary.trim());
    body.push_str("\n\n## Changes by area\n\n");
    if areas.is_empty() {
        body.push_str("No file changes against the base.\n");
    } else {
        for area in areas {
            body.push_str(&area_line(area));
            body.push('\n');
        }
    }
    body.push_str("\n## Validation\n\n");
    for line in validation {
        if line == NO_CHECKS_RUN {
            body.push_str(line);
            body.push('\n');
        } else {
            body.push_str(&format!("- {line}\n"));
        }
    }
    if !known_limitations.is_empty() {
        body.push_str("\n## Known limitations\n\n");
        for step in known_limitations {
            body.push_str(&format!("- Not verified: {step}\n"));
        }
    }
    let issues = issues.trim();
    if !issues.is_empty() {
        body.push_str("\n## Issues\n\n");
        body.push_str(issues);
        body.push('\n');
    }
    body
}

/// The first commit's subject as the title and the commit list as the
/// summary. `subjects` is newest first; the first commit is the oldest.
fn fallback_summary(subjects: &[String]) -> (String, String) {
    let subject = |line: &str| {
        line.split_once(' ')
            .map_or(line, |(_, subject)| subject)
            .to_string()
    };
    let title = subjects
        .last()
        .map(|line| subject(line))
        .unwrap_or_else(|| "Pull request".to_string());
    let summary = subjects
        .iter()
        .rev()
        .map(|line| format!("- {}", subject(line)))
        .collect::<Vec<_>>()
        .join("\n");
    (title, summary)
}

/// The title from the reply's first non-empty line, the summary from the
/// rest. `None` when either is empty.
fn parse_model_draft(reply: &str) -> Option<(String, String)> {
    let mut lines = reply.trim().lines();
    let first = lines
        .by_ref()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    let first = first.trim_start_matches('#').trim();
    let first = strip_label(first, "title:");
    let title = first
        .trim_matches(|character: char| matches!(character, '"' | '`' | '*' | '\''))
        .trim();
    let rest = lines.collect::<Vec<_>>().join("\n");
    let summary = strip_label(rest.trim(), "summary:").trim();
    if title.is_empty() || summary.is_empty() {
        return None;
    }
    Some((truncate_chars(title, TITLE_CHARS), summary.to_string()))
}

fn strip_label<'a>(text: &'a str, label: &str) -> &'a str {
    if text.len() >= label.len()
        && text.is_char_boundary(label.len())
        && text[..label.len()].eq_ignore_ascii_case(label)
    {
        text[label.len()..].trim()
    } else {
        text
    }
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    text.chars().take(limit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verification::{CheckId, FailedCheck, SkipReason, SkippedCheck};

    #[test]
    fn areas_group_by_top_level_directory_and_follow_renames() {
        let (areas, files) = change_areas(
            "3\t1\tcrates/a/src/lib.rs\n2\t0\tcrates/b/x.rs\n-\t-\tdocs/logo.png\n1\t1\tREADME.md\n\
             0\t0\tsrc/{old.rs => new.rs}\n",
        );
        let names: Vec<_> = areas.iter().map(|area| area.area.as_str()).collect();
        assert_eq!(names, ["(repository root)", "crates/", "docs/", "src/"]);
        let crates = &areas[1];
        assert_eq!(
            (crates.files, crates.additions, crates.deletions),
            (2, 5, 1)
        );
        assert_eq!(areas[2].binary_files, 1);
        assert!(files.contains(&"src/new.rs".to_string()), "{files:?}");
        assert_eq!(renamed_to("a.rs => b.rs"), "b.rs");
    }

    #[test]
    fn the_validation_section_says_only_what_was_recorded() {
        assert_eq!(validation_lines(None), [NO_CHECKS_RUN]);
        let mut report: VerificationReport = serde_json::from_value(serde_json::json!({
            "filesChanged": [], "passed": [], "failed": [], "skipped": [], "stale": [],
            "behaviourVerified": [], "unverifiedSteps": [], "regressions": [],
            "outcome": null, "due": false
        }))
        .unwrap();
        assert_eq!(validation_lines(Some(&report)), [NO_CHECKS_RUN]);
        report.passed.push(CheckId::new("", "cargo test"));
        report.failed.push(FailedCheck {
            check: CheckId::new("web", "npm test"),
            reason: "exit code 1".to_string(),
        });
        report.skipped.push(SkippedCheck {
            check: CheckId::new("", "cargo clippy"),
            reason: SkipReason::DeclinedByUser,
            reason_label: String::new(),
        });
        report.stale.push(CheckId::new("", "cargo fmt --check"));
        assert_eq!(
            validation_lines(Some(&report)),
            [
                "Passed: cargo test (repository root) — ran and exited zero.",
                "Failed: npm test (web) — exit code 1.",
                "Not run: cargo clippy (repository root) — declined by you.",
                "Stale: cargo fmt --check (repository root) — ran before later changes; its \
                 result does not cover what is in this pull request.",
            ]
        );
    }

    #[test]
    fn a_model_reply_is_a_title_line_and_a_summary() {
        assert_eq!(
            parse_model_draft("# Title: \"Cache widgets\"\n\nSummary: Adds a cache.\n"),
            Some(("Cache widgets".to_string(), "Adds a cache.".to_string()))
        );
        assert_eq!(parse_model_draft("Only a title"), None);
        assert_eq!(parse_model_draft("   "), None);
    }

    #[test]
    fn the_fallback_uses_the_first_commit_and_lists_them_all() {
        let (title, summary) = fallback_summary(&[
            "bbb2 Second change".to_string(),
            "aaa1 First change".to_string(),
        ]);
        assert_eq!(title, "First change");
        assert_eq!(summary, "- First change\n- Second change");
    }

    #[test]
    fn the_body_has_its_sections_in_order() {
        let body = compose_body(
            "Adds a cache.",
            &[],
            &[NO_CHECKS_RUN.to_string()],
            &["Wire the cache".to_string()],
            "Fixes #12",
        );
        let order: Vec<_> = [
            "## Summary",
            "## Changes by area",
            "## Validation",
            "## Known limitations",
            "## Issues",
        ]
        .iter()
        .map(|heading| body.find(heading).expect(heading))
        .collect();
        assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{body}");
        assert!(body.contains("- Not verified: Wire the cache\n"));
        assert!(body.ends_with("Fixes #12\n"));
    }
}
