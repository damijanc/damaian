//! The delivery status the header and the *Create PR* dialog open with (spec 37
//! Task 5): the branch, its base and how far ahead of it the branch is, the
//! transport and why, and an open pull request for the same head and base.
//!
//! It is a read. It writes no record and no audit event of its own, and it
//! changes nothing on the remote; the duplicate search it may run is the same
//! read the preparation runs. Whether the flow may start is its own field, so
//! the view never has to infer it from the others.

use super::{
    BaseResolution, DeliveryEngine, PullRequestTransportKind, Refusal, RemoteAccess,
    ReportedPullRequest, TransportSelection, head_refusal,
};
use crate::error::{ClientError, Result};
use crate::git_service::GitHubRepo;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// What `GET /api/delivery-status` serves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryStatus {
    pub repository_root: String,
    pub session_id: String,
    pub branch: Option<String>,
    pub head_oid: Option<String>,
    pub remote: Option<String>,
    pub repository: Option<GitHubRepo>,
    /// The base from evidence, or the question (proposal §5.3). Never a
    /// guess.
    pub base: Option<BaseResolution>,
    /// Commits on the branch that its base does not have, counted locally.
    /// `None` when the base is asked for or is not known locally.
    pub ahead_of_base: Option<usize>,
    /// The transport a pull request would use now. Recorded again at
    /// preparation; this is only what the dialog shows beforehand.
    pub transport: Option<PullRequestTransportKind>,
    /// Why that transport, or, with none, how to set one up.
    pub transport_reason: Option<String>,
    /// Open pull requests from this head into this base, as the transport
    /// reported them. Empty when none, and when no search ran.
    pub existing: Vec<ReportedPullRequest>,
    /// Why the duplicate search could not run, when it was tried.
    pub search_error: Option<String>,
    /// The flow may start: the policy allows it, the head is a pushable
    /// branch of a github.com remote, it is ahead of its base (or the base is
    /// asked for) and no open pull request exists. A missing transport does
    /// not stop it: the push still works (§5.2).
    pub can_start: bool,
    /// Why it cannot start, with a stable code, when it cannot.
    pub unavailable_code: Option<String>,
    pub unavailable: Option<String>,
}

impl DeliveryEngine {
    /// Read the delivery status for the current branch of `root`. A refusal is
    /// a value (`unavailable_code`), never an error; an error is a failed Git
    /// read.
    pub fn delivery_status(
        &self,
        root: impl AsRef<Path>,
        session_id: &str,
        access: RemoteAccess<'_>,
    ) -> Result<DeliveryStatus> {
        let root = root.as_ref();
        let mut status = DeliveryStatus {
            repository_root: root.to_string_lossy().to_string(),
            session_id: session_id.to_string(),
            branch: None,
            head_oid: None,
            remote: None,
            repository: None,
            base: None,
            ahead_of_base: None,
            transport: None,
            transport_reason: None,
            existing: Vec::new(),
            search_error: None,
            can_start: false,
            unavailable_code: None,
            unavailable: None,
        };
        if let Some(refusal) = self.policy_refusal(session_id)? {
            return Ok(unavailable(status, refusal));
        }
        let info = match self.git.branch_info(root) {
            Ok(info) => info,
            Err(ClientError::InvalidInput(_)) => {
                return Ok(unavailable(
                    status,
                    Refusal::new(
                        "push_not_a_repository",
                        "This folder is not a Git repository.",
                    ),
                ));
            }
            Err(error) => return Err(error),
        };
        status.head_oid = info.head_oid.clone();
        let branch = match head_refusal(&info) {
            Ok(branch) => branch,
            Err(refusal) => return Ok(unavailable(status, refusal)),
        };
        status.branch = Some(branch.clone());
        let target = match self.remote_target(root, &branch)? {
            Ok(target) => target,
            Err(refusal) => return Ok(unavailable(status, refusal)),
        };
        status.remote = Some(target.remote.clone());
        status.repository = Some(target.repository.clone());
        let base = self.resolve_base(root, &branch, &target.remote)?;
        status.base = Some(base.clone());
        if let Some(refusal) = self.target_refusal(root, &branch, &target.remote, &base)? {
            return Ok(unavailable(status, refusal));
        }
        if info.head_oid.is_none() {
            return Ok(unavailable(
                status,
                Refusal::new(
                    "push_no_commits",
                    "This branch has no commits yet. Commit something before pushing.",
                ),
            ));
        }
        status.ahead_of_base = base
            .base()
            .and_then(|base| self.count_ahead(root, &branch, &target.remote, base));

        match self.select_pull_request_transport(access.context(root, session_id, None)) {
            TransportSelection::Selected {
                mut transport,
                reason,
            } => {
                status.transport = Some(transport.kind());
                status.transport_reason = Some(reason);
                if let Some(base) = base.base() {
                    match transport.find(&target.repository, &branch, base) {
                        Ok(found) => {
                            status.existing = found
                                .into_iter()
                                .filter(|pull_request| {
                                    pull_request.state.as_deref() == Some("open")
                                })
                                .collect();
                        }
                        Err(error) => status.search_error = Some(error.message),
                    }
                }
            }
            TransportSelection::NoTransport { guidance } => {
                status.transport_reason = Some(guidance);
            }
        }

        if let Some(open) = status.existing.first() {
            let number = open
                .number
                .map(|number| format!(" #{number}"))
                .unwrap_or_default();
            return Ok(unavailable(
                status.clone(),
                Refusal::new(
                    "pull_request_exists",
                    format!("A pull request{number} from `{branch}` is already open."),
                ),
            ));
        }
        if status.ahead_of_base == Some(0) {
            let base = base.base().unwrap_or_default().to_string();
            return Ok(unavailable(
                status,
                Refusal::new(
                    "delivery_nothing_ahead",
                    format!("`{branch}` has no commits that `{base}` does not have."),
                ),
            ));
        }
        status.can_start = true;
        Ok(status)
    }

    /// Commits on `branch` not on `base`, from local refs only: the
    /// remote-tracking branch when it exists, else the local one.
    fn count_ahead(&self, root: &Path, branch: &str, remote: &str, base: &str) -> Option<usize> {
        let base_ref = [
            format!("refs/remotes/{remote}/{base}"),
            format!("refs/heads/{base}"),
        ]
        .into_iter()
        .find(|reference| self.ref_exists(root, reference))?;
        let local = format!("refs/heads/{branch}");
        self.git_line(root, &["rev-list", "--count", &local, "--not", &base_ref])
            .ok()
            .flatten()
            .and_then(|count| count.parse().ok())
    }
}

fn unavailable(mut status: DeliveryStatus, refusal: Refusal) -> DeliveryStatus {
    status.can_start = false;
    status.unavailable_code = Some(refusal.code.to_string());
    status.unavailable = Some(refusal.message);
    status
}
