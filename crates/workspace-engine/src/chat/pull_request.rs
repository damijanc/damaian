//! The model's `propose_pull_request` tool (spec 37 Task 7, decisions D3 and
//! D15).
//!
//! The tool only prepares. It runs the same push preparation the *Create PR*
//! dialog runs (and, when the remote already has the commit, the pull-request
//! preparation), then ends the turn on a pull-request card. The push and the
//! publication are each the user's own typed approval through the delivery
//! routes (`approval=push`, `approval=pull_request`); this module holds
//! neither and never calls them. A refusal goes back to the model as the
//! tool's result with its reason.
//!
//! The turn is not resumed when the user decides (D15). The card is settled
//! by [`ChatOrchestrator::settle_pull_request_proposal`], which records the
//! outcome in the session for the next turn.

use super::*;
use crate::delivery::RemoteAccess;
use crate::delivery::{ExternalWrite, PullRequestInputs, PullRequestPreparation, PushPreparation};
use crate::session::ActionMarker;

/// The approval kind a pull-request card is recorded under.
pub(crate) const PULL_REQUEST_APPROVAL_KIND: &str = "pull_request";

/// A pull request the model proposed. Every text in it is redacted: the
/// model's title, summary, base and issues, and the preparations' own
/// strings come from the delivery engine, which redacts transport output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPullRequestProposal {
    /// The card's id, and the pending approval's `proposal_id`.
    pub id: String,
    pub session_id: String,
    pub task_id: String,
    pub repository_root: String,
    pub title: String,
    pub summary: String,
    /// The base the model named (only when the user named it). The dialog
    /// shows it and the user can change it.
    #[serde(default)]
    pub base: Option<String>,
    #[serde(default)]
    pub issues: Option<String>,
    pub draft: bool,
    /// The push preparation the tool ran: what the card summarises. The
    /// dialog prepares the push again when the user opens it, so the approval
    /// names the branch as it is then.
    pub push: PushPreparation,
    /// The pull-request preparation, when the remote already had the commit.
    #[serde(default)]
    pub pull_request: Option<PullRequestPreparation>,
}

/// How the user closed a pull-request card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullRequestProposalOutcome {
    /// The dialog created the pull request whose delivery record this is. The
    /// record is checked: a client cannot claim a pull request it did not
    /// create.
    Created { pull_request_id: String },
    /// Closed without a pull request being created from it.
    Closed,
}

fn proposals_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("chat").join("pull_request_proposals")
}

fn proposal_path(data_dir: &Path, id: &str) -> Result<PathBuf> {
    // An id comes back from the client; it names one file, never a path.
    if id.is_empty()
        || id.len() > 128
        || !id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
    {
        return Err(ClientError::InvalidInput(format!(
            "invalid pull-request proposal id: {id}"
        )));
    }
    Ok(proposals_dir(data_dir).join(format!("{id}.json")))
}

fn save_proposal(data_dir: &Path, proposal: &AgentPullRequestProposal) -> Result<()> {
    let path = proposal_path(data_dir, &proposal.id)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let content = serde_json::to_string_pretty(proposal)
        .map_err(|error| ClientError::Io(error.to_string()))?;
    fs::write(path, content)?;
    Ok(())
}

/// Reads a saved pull-request card back, for a reload or a restart.
pub fn load_pull_request_proposal(data_dir: &Path, id: &str) -> Result<AgentPullRequestProposal> {
    let content = fs::read_to_string(proposal_path(data_dir, id)?)?;
    serde_json::from_str(&content).map_err(|error| {
        ClientError::Io(format!("Pull-request proposal {id} is unreadable: {error}"))
    })
}

/// The engine line the turn ends on. The model reads it in the next turn, so
/// it says plainly that nothing was pushed or published.
fn pull_request_proposal_response(proposal: &AgentPullRequestProposal) -> String {
    let branch = proposal
        .push
        .branch
        .as_deref()
        .unwrap_or("the current branch");
    let base = proposal
        .pull_request
        .as_ref()
        .and_then(|preparation| preparation.base.as_ref())
        .or(proposal.push.base.as_ref())
        .and_then(|base| base.base())
        .map(|base| format!("into `{base}`"))
        .unwrap_or_else(|| "into a base branch you choose".to_string());
    let push = if proposal.push.already_pushed {
        "The remote already has this commit, so there is nothing to push."
    } else {
        "First review the push; nothing has been pushed."
    };
    format!(
        "I prepared a pull request from `{branch}` {base}: \"{}\". {push} Then review and edit \
         the pull request; nothing is published until you approve it. Each step is your own \
         approval.",
        proposal.title
    )
}

impl ChatOrchestrator {
    /// Lets the pull-request tool prepare deliveries. Without it the tool
    /// answers that pull requests are unavailable; it is still offered by
    /// mode and profile alone, so the model hears why rather than guessing.
    pub fn set_delivery_engine(&mut self, delivery: crate::delivery::DeliveryEngine) {
        self.delivery = Some(delivery);
    }

    pub(super) fn handle_propose_pull_request(
        &self,
        cx: &mut CallContext<'_, '_>,
        input: PullRequestProposalInput,
        action_marker: ActionMarker,
    ) -> Result<CallFlow> {
        let refused = |message: String| {
            (
                "Attempted to propose a pull request.".to_string(),
                format!("{message} Nothing was pushed or published."),
                ActionOutcome::Failed,
            )
        };
        let Some(delivery) = self.delivery.as_ref() else {
            let result = refused(
                "Pull requests cannot be prepared in this session: the delivery engine is not \
                 available here. The user can start one from Create PR in the desktop app."
                    .to_string(),
            );
            return Ok(ControlFlow::Continue((action_marker, result)));
        };
        // Requirement: every model-written text is redacted before it is
        // stored, shown, or sent anywhere — including the base, which becomes
        // a Git argument and the dialog's pre-filled value.
        let redact = |text: &str| self.scanner.redact(text).text;
        let title = redact(&input.title);
        let summary = redact(&input.summary);
        let base = input.base.as_deref().map(redact);
        let issues = input.issues.as_deref().map(redact);

        let resolver = self.mcp_token_resolver.clone();
        let tokens = move |reference: &str| {
            resolver
                .as_ref()
                .and_then(|resolver| resolver.resolve(reference))
        };
        let cancel = cx.sink.cancel;
        let access = || RemoteAccess {
            tokens: &tokens,
            cancel,
        };

        let push = match delivery.prepare_push_checked(
            cx.repository_root,
            &cx.session.id,
            base.as_deref(),
            access(),
        ) {
            Ok(push) => push,
            Err(error) => {
                let result = refused(format!("The push could not be prepared: {error}."));
                return Ok(ControlFlow::Continue((action_marker, result)));
            }
        };
        if push.refusal_code.is_some() || (!push.can_apply && !push.already_pushed) {
            let result = refused(format!(
                "The pull request was not prepared: {} ({}).",
                push.refusal
                    .as_deref()
                    .unwrap_or("the branch cannot be pushed"),
                push.refusal_code.as_deref().unwrap_or("push_refused"),
            ));
            return Ok(ControlFlow::Continue((action_marker, result)));
        }

        let mut pull_request = None;
        if push.already_pushed
            && let Some(push_id) = push.prepare_id.as_deref()
        {
            let inputs = PullRequestInputs {
                base: base.clone(),
                title: Some(title.clone()),
                summary: Some(summary.clone()),
                issues: issues.clone().unwrap_or_default(),
                draft: input.draft,
            };
            // The caller's title and summary are the draft, so no model call
            // is made (Task 4: `summary_source` is `caller`).
            let preparation = match delivery.prepare_pull_request(
                cx.repository_root,
                &cx.session.id,
                push_id,
                &inputs,
                None,
                access(),
            ) {
                Ok(preparation) => preparation,
                Err(error) => {
                    let result =
                        refused(format!("The pull request could not be prepared: {error}."));
                    return Ok(ControlFlow::Continue((action_marker, result)));
                }
            };
            match preparation.status.as_str() {
                "existing" => {
                    let found = preparation
                        .existing
                        .iter()
                        .map(|reported| {
                            let number = reported
                                .number
                                .map(|number| format!("#{number}"))
                                .unwrap_or_else(|| "a pull request".to_string());
                            match &reported.url {
                                Some(url) => format!("{number} ({url})"),
                                None => number,
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    let result = (
                        "Found an open pull request for this branch.".to_string(),
                        format!(
                            "A pull request from this branch into this base is already open: \
                             {found}. Nothing new was prepared, pushed or published. Tell the \
                             user rather than proposing another."
                        ),
                        ActionOutcome::Ok,
                    );
                    return Ok(ControlFlow::Continue((action_marker, result)));
                }
                // Prepared, or the base still has to be chosen: the dialog
                // asks the user, never the model's guess.
                "prepared" | "needs_base" => pull_request = Some(preparation),
                _ => {
                    let result = refused(format!(
                        "The pull request was not prepared: {} ({}).",
                        preparation
                            .refusal
                            .as_deref()
                            .unwrap_or("the pull request was refused"),
                        preparation
                            .refusal_code
                            .as_deref()
                            .unwrap_or("pull_request_refused"),
                    ));
                    return Ok(ControlFlow::Continue((action_marker, result)));
                }
            }
        }

        let proposal = AgentPullRequestProposal {
            id: create_id("pull-request"),
            session_id: cx.session.id.clone(),
            task_id: cx.task.id.clone(),
            repository_root: cx.repository_root.to_string_lossy().to_string(),
            title,
            summary,
            base,
            issues,
            draft: input.draft,
            push,
            pull_request,
        };
        save_proposal(&self.config.data_dir, &proposal)?;
        self.audit_log.record(
            "pull_request_proposed",
            &[
                ("actor", "model".to_string()),
                ("sessionId", cx.session.id.clone()),
                ("taskId", cx.task.id.clone()),
                ("proposalId", proposal.id.clone()),
                (
                    "pushId",
                    proposal.push.prepare_id.clone().unwrap_or_default(),
                ),
                (
                    "pullRequestId",
                    proposal
                        .pull_request
                        .as_ref()
                        .and_then(|preparation| preparation.prepare_id.clone())
                        .unwrap_or_default(),
                ),
                ("alreadyPushed", proposal.push.already_pushed.to_string()),
            ],
        )?;
        // A card waiting for the user is a clean stop, not a crash.
        self.session_store
            .finish_action(action_marker, "awaiting_review")?;
        let after = self.dispatch_tool_event(
            HookEvent::AfterTool,
            cx.session,
            cx.task,
            cx.repository_root,
            tool_event_payload(
                &self.scanner,
                cx.after_tool_action,
                Some(&ActionOutcome::Ok),
                None,
            ),
        );
        self.record_after_refusal(&cx.session.id, &cx.task.id, HookEvent::AfterTool, &after);
        Ok(ControlFlow::Break(RoundStop {
            response: pull_request_proposal_response(&proposal),
            proposals: TurnProposals {
                pull_request: Some(proposal),
                response_kind: Some(message_kind::APPROVAL_REQUEST),
                ..Default::default()
            },
        }))
    }

    /// Closes a pull-request card (spec 37 D15). It authorises nothing: the
    /// push and the publication already went, or did not go, through their
    /// own routes. It refuses a card the task no longer waits on, and a
    /// `Created` outcome whose record is not a pull request this session
    /// created. The outcome is written into the session, so the next turn
    /// knows what happened.
    pub fn settle_pull_request_proposal(
        &self,
        session_id: &str,
        task_id: &str,
        proposal_id: &str,
        outcome: PullRequestProposalOutcome,
    ) -> Result<Task> {
        let proposal = load_pull_request_proposal(&self.config.data_dir, proposal_id)?;
        if proposal.session_id != session_id || proposal.task_id != task_id {
            return Err(ClientError::InvalidInput(
                "This pull-request card belongs to another task.".to_string(),
            ));
        }
        let waiting = self
            .session_store
            .pending_approval_for(session_id, task_id)?
            .is_some_and(|pending| {
                pending.kind == PULL_REQUEST_APPROVAL_KIND && pending.proposal_id == proposal_id
            });
        if !waiting {
            return Err(ClientError::InvalidInput(
                "This pull-request card is no longer waiting for a decision.".to_string(),
            ));
        }
        let task = self
            .session_store
            .read_tasks(session_id)?
            .into_iter()
            .find(|task| task.id == task_id)
            .ok_or_else(|| ClientError::InvalidInput(format!("Unknown task {task_id}")))?;
        let root = PathBuf::from(&proposal.repository_root);
        let (task, message, outcome_name, number) = match &outcome {
            PullRequestProposalOutcome::Created { pull_request_id } => {
                let delivery = self.delivery.as_ref().ok_or_else(|| {
                    ClientError::InvalidInput("Pull requests are not available here.".to_string())
                })?;
                let record = delivery.load_record(pull_request_id)?;
                let reported = match (&record.write, record.state.as_str(), &record.pull_request) {
                    (ExternalWrite::CreatePullRequest { .. }, "created", Some(reported))
                        if record.session_id == session_id
                            && record.repository_root == proposal.repository_root =>
                    {
                        reported.clone()
                    }
                    _ => {
                        return Err(ClientError::InvalidInput(
                            "That record is not a pull request this session created.".to_string(),
                        ));
                    }
                };
                let what = match (reported.number, &reported.url) {
                    (Some(number), Some(url)) => format!("Pull request #{number} ({url})"),
                    (Some(number), None) => format!("Pull request #{number}"),
                    (None, Some(url)) => format!("A pull request ({url})"),
                    (None, None) => "A pull request".to_string(),
                };
                let message = format!(
                    "{what} was created after you approved the push and the publication. \
                     The transport reported it; its URL is as reported."
                );
                let settled = self
                    .completion_gate(&root)
                    .settle(&task, CompletionSettlement::Gate)?
                    .task;
                (settled, message, "created", reported.number)
            }
            PullRequestProposalOutcome::Closed => {
                let message = "The pull-request card was closed without a pull request being \
                               created from it."
                    .to_string();
                let settled = self.session_store.update_task_status(
                    &task,
                    TaskStatus::Cancelled,
                    Some(&message),
                )?;
                (settled, message, "closed", None)
            }
        };
        self.session_store.append_message_with_kind(
            session_id,
            Some(task_id),
            "assistant",
            &message,
            Some(message_kind::PULL_REQUEST_OUTCOME),
        )?;
        self.audit_log.record(
            "pull_request_proposal_settled",
            &[
                ("actor", "user".to_string()),
                ("sessionId", session_id.to_string()),
                ("taskId", task_id.to_string()),
                ("proposalId", proposal_id.to_string()),
                ("outcome", outcome_name.to_string()),
                (
                    "number",
                    number.map(|number| number.to_string()).unwrap_or_default(),
                ),
            ],
        )?;
        Ok(task)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proposal_id_names_one_file() {
        let dir = Path::new("/data");
        assert!(proposal_path(dir, "pull-request-1_a").is_ok());
        for bad in ["", "../x", "a/b", "a.json", "a b"] {
            assert!(proposal_path(dir, bad).is_err(), "{bad}");
        }
    }
}
