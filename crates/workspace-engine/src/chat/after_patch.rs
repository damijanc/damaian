use super::*;

/// The folder under `chat/` that holds each session's saved request.
const SAVED_REQUESTS_FOLDER: &str = "after-patch";

/// The share of the request limit a saved request may take, in percent.
///
/// Past the limit every request is shortened at another place, so the
/// provider's cache holds nothing of it and the whole history is paid for in
/// each round. The rest is room for the turn that goes on from it.
const SAVED_REQUEST_LIMIT_PERCENT: usize = 75;

/// The request of the last turn that stopped on a patch (spec 77 §4.1).
///
/// `turn.proposal_id` is the patch. A session has one of these: only the
/// verification of that patch goes on from it, and the next patch replaces it.
#[derive(Serialize, Deserialize)]
struct SavedRequest {
    provider: String,
    model: String,
    /// The files the user pinned and the ones the session is restricted to.
    /// Either can change while the patch waits, and only a new request follows.
    pins: Vec<crate::session::ContextPin>,
    restriction: Option<Vec<String>>,
    turn: PendingChatTurn,
}

/// What a turn goes on from once its patch is applied.
pub(super) struct CarriedRequest {
    pub(super) context_files: Vec<String>,
    pub(super) messages: Vec<ModelMessage>,
    pub(super) calls: Vec<RecordedCall>,
    pub(super) completed_tool_rounds: CompletedToolTracker,
}

/// Where a session's saved request is, for the writer and for the deletion of
/// the session.
pub(crate) fn saved_request_path(data_dir: &Path, session_id: &str) -> PathBuf {
    data_dir
        .join("chat")
        .join(SAVED_REQUESTS_FOLDER)
        .join(format!("{session_id}.json"))
}

impl ChatOrchestrator {
    /// Saves the request of a turn that stops on a patch.
    ///
    /// Never fails the turn: without it the task goes on from a new request,
    /// which is right and only costs the model its earlier reads.
    pub(super) fn save_request_for_after_the_patch(&self, turn: PendingChatTurn) {
        let path = saved_request_path(&self.config.data_dir, &turn.session.id);
        let (Ok(pins), Ok(restriction)) = (
            self.session_store.context_pins(&turn.session.id),
            self.session_store.context_restriction(&turn.session.id),
        ) else {
            let _ = fs::remove_file(&path);
            return;
        };
        let saved = SavedRequest {
            provider: self.config.model_provider.clone(),
            model: self.config.model_name.clone(),
            pins,
            restriction,
            turn,
        };
        let written = serde_json::to_vec(&saved)
            .map_err(|error| ClientError::Io(error.to_string()))
            .and_then(|json| {
                if let Some(folder) = path.parent() {
                    fs::create_dir_all(folder)?;
                }
                crate::shared_file::write_replacing(&path, &json)?;
                Ok(())
            });
        if written.is_err() {
            // An older patch's request must not stay behind as this one's.
            let _ = fs::remove_file(&path);
        }
    }

    /// The request the turn after a patch goes on from, or `None` when it has
    /// to start with a new one: the verification was not started by the saved
    /// patch, the model, the skill or the user's choice of files changed, the
    /// history is close to the limit, or the user reviews what is sent, which
    /// only a newly assembled request shows.
    pub(super) fn request_after_the_patch(
        &self,
        repository_root: &Path,
        session_id: &str,
        skill: Option<&str>,
        prompt: &str,
    ) -> Result<Option<CarriedRequest>> {
        if self.config.pause_for_context_review {
            return Ok(None);
        }
        // From the log: the folded state drops the patch once its verification
        // finished, and a task goes on right after that.
        let verified_patch = self
            .session_store
            .read_verification_events(session_id, &[])?
            .into_iter()
            .rev()
            .find_map(|event| match event {
                VerificationEvent::Due { patch_id, .. } => Some(patch_id),
                _ => None,
            });
        let path = saved_request_path(&self.config.data_dir, session_id);
        let Some(saved) = fs::read(path)
            .ok()
            .and_then(|json| serde_json::from_slice::<SavedRequest>(&json).ok())
        else {
            return Ok(None);
        };
        let turn = saved.turn;
        if verified_patch.as_deref() != Some(turn.proposal_id.as_str())
            || saved.provider != self.config.model_provider
            || saved.model != self.config.model_name
            || turn.repository_root != repository_root.to_string_lossy()
            || turn.turn_options.skill.as_deref() != skill
            || saved.pins != self.session_store.context_pins(session_id)?
            || saved.restriction != self.session_store.context_restriction(session_id)?
        {
            return Ok(None);
        }

        let Ok(patch) = self.patch_store.load(&turn.proposal_id) else {
            return Ok(None);
        };
        let result = self.patch_result_for_model(repository_root, &patch);
        let mut messages = turn.messages;
        let mut calls = turn.calls;
        let mut completed_tool_rounds = CompletedToolTracker::from(turn.completed_tool_rounds);
        match &turn.matched_tool_call {
            Some(call) => {
                // Earlier calls of the round already ran: the patch joins their
                // message, so the request holds the response once.
                let round_message = turn
                    .round_calls_fed_back
                    .then(|| messages.iter().rposition(|m| !m.tool_calls.is_empty()))
                    .flatten();
                let message_index = match round_message {
                    Some(index) => {
                        messages[index].tool_calls.push(call.clone());
                        index
                    }
                    None => {
                        messages.push(ModelMessage::assistant_with_tool_calls(
                            turn.last_content,
                            vec![call.clone()],
                            turn.reasoning_content,
                        ));
                        messages.len() - 1
                    }
                };
                messages.push(ModelMessage::tool(call.id.clone(), result));
                // The patch is a write, so reading a file again after it is not
                // a repeated call.
                calls.push(RecordedCall {
                    round: turn.round + turn.exploration_rounds + 1,
                    message_index,
                    line: String::new(),
                    key: None,
                    writes: true,
                    compacted: false,
                });
                if let Ok(Some(action)) = tool_action_from_call(call)
                    && let Some(tracked) =
                        tracked_completed_call(call, &action, &ActionOutcome::Ok, None, None)
                {
                    completed_tool_rounds.push_round(vec![tracked]);
                }
            }
            None => {
                messages.push(
                    ModelMessage::assistant(turn.last_content)
                        .with_reasoning_content(turn.reasoning_content),
                );
                messages.push(ModelMessage::user(result));
            }
        }
        messages.push(ModelMessage::user(self.scanner.redact(prompt).text));

        let fits = match self.config.context_window() {
            Some(window) => {
                let limit = request_threshold_tokens(window, self.config.conversation_window_share);
                let request = self.request_for(messages.clone(), None, None);
                estimate_request_tokens(&request) <= limit * SAVED_REQUEST_LIMIT_PERCENT / 100
            }
            None => messages.len() <= self.config.agent_max_turn_messages,
        };
        Ok(fits.then_some(CarriedRequest {
            context_files: turn.context_files,
            messages,
            calls,
            completed_tool_rounds,
        }))
    }

    /// The answer to the patch call: which files are now as proposed.
    ///
    /// Read from the disk rather than from the decisions, because the user can
    /// reject a file, take part of one, or edit it afterwards, and each leaves
    /// the model with a wrong picture of it in the same way.
    fn patch_result_for_model(&self, repository_root: &Path, patch: &ProposedPatch) -> String {
        let (same, other): (Vec<_>, Vec<_>) = patch.files.iter().partition(|file| {
            let path = repository_root.join(&file.path);
            if file.status == "deleted" {
                !path.exists()
            } else {
                file_hash(path).is_ok_and(|hash| hash == file.new_hash)
            }
        });
        let names = |files: Vec<&ProposedFilePatch>| {
            files
                .iter()
                .map(|file| file.path.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut result = "The user reviewed this patch.".to_string();
        if !same.is_empty() {
            result.push_str(&format!("\nOn disk as proposed: {}", names(same)));
        }
        if !other.is_empty() {
            result.push_str(&format!(
                "\nNot on disk as proposed, read again before editing: {}",
                names(other)
            ));
        }
        self.scanner.redact(&result).text
    }
}
