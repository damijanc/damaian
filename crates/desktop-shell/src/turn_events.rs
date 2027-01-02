//! Turn progress as server-sent events: the event type, the relay from the
//! engine's progress channel, and the streamed turn itself.

use super::*;

/// What the worker running a turn reports back to the handler holding the socket.
pub(crate) enum TurnEvent {
    Session(String),
    Phase(TurnPhase),
    /// Boxed because a `TaskPlan` is much larger than the other variants, and
    /// an unboxed one would make every `TurnEvent` — one per streamed token —
    /// carry its footprint. `active` is false only for the final event of a
    /// turn that ended (spec 66 §5.4).
    Plan {
        plan: Box<TaskPlan>,
        active: bool,
    },
    /// Boxed for the same reason as `Plan`: a record carries a whole report.
    WebDiagnostic(Box<WebDiagnosticRecord>),
    /// What the turn is about to send (spec 27 §5.1). Boxed because a manifest
    /// carries every included ref and exclusion.
    Context(Box<ContextManifest>),
    Token(String),
    /// A note the user sent while the turn worked entered the conversation
    /// as this user message (spec 110 D7).
    Note(String),
    /// A status row the engine wrote while the turn runs (spec 118 §5.8).
    StatusRow {
        kind: String,
        text: String,
    },
    /// The memory line to draw: a note about the code was saved, changed,
    /// held or used (spec 124 §5.6).
    CodeNote(Box<CodeNoteLine>),
    /// The memory line to draw: what just happened to a working memory
    /// (spec 125). The same event is in the session log.
    WorkingMemory(Box<WorkingMemoryLine>),
    /// What was just read from the terminal (spec 126 Task 5): the redacted
    /// command summary and result, never the output. The same shape is in
    /// `/api/session`'s `terminalReads`.
    TerminalRead(TerminalReadEvent),
    /// Notes the turn ended without delivering, oldest first, sent just before
    /// its `Done` or `Failed` so the window can send them as the next turn or
    /// put them back in the composer (D7). A turn that paused carries them
    /// to the turn that resumes it instead, and sends none.
    NotesReturned(Vec<String>),
    Done(Box<ChatTurnResult>),
    /// A `/api/ask-stream` that asked to continue after a command had nothing
    /// to continue (spec 126 D6): another request carried the run, it did not
    /// pass, or it belongs to another session. Not an error for the user.
    NothingToContinue {
        session_id: Option<String>,
    },
    /// `decision_pending` is set only by a route that answers a paused turn:
    /// whether that pause still exists after the failure (observation 21).
    Failed {
        error: String,
        decision_pending: Option<bool>,
    },
}

/// The paused turn a resume route answers, as its form names it: a question
/// by `question_id`, every other pause by `proposal_id`.
pub(crate) fn decision_id(form: &HashMap<String, String>) -> Option<String> {
    form.get("proposal_id")
        .or_else(|| form.get("question_id"))
        .filter(|id| is_plain_id(id))
        .cloned()
}

/// The `error` event's body. A resume's failure says whether its pause is
/// still there, so the card re-offers a decision only the engine still holds:
/// most resumes take the pause before they run anything, and a second answer
/// to it is refused, but a few put it back when they fail before acting.
fn failed_json(error: &str, decision_pending: Option<bool>) -> String {
    let error = friendly_chat_error(error);
    match decision_pending {
        Some(pending) => {
            serde_json::json!({ "error": error, "decisionPending": pending }).to_string()
        }
        None => json_error(&error),
    }
}

/// Forwards a turn's events to the client as SSE, and stops the turn if the
/// client goes away.
///
/// Runs on the thread that owns the socket while the turn itself runs on a
/// worker, because the turn spends most of its time blocked on the provider and
/// could not otherwise notice a disconnect.
pub(crate) fn relay_turn_events<W: Write + ?Sized>(
    out: &mut W,
    cancel: &CancelToken,
    notes: Option<&std::sync::Arc<lanes::NoteQueue>>,
    events: std::sync::mpsc::Receiver<TurnEvent>,
    keepalive: Duration,
) -> Result<(), String> {
    let mut client_gone = false;
    loop {
        match events.recv_timeout(keepalive) {
            Ok(event) => {
                let finished = matches!(
                    event,
                    TurnEvent::Done(_)
                        | TurnEvent::Failed { .. }
                        | TurnEvent::NothingToContinue { .. }
                );
                // Spec 110 D3: the lane says what the session is doing, and a
                // turn that created its session claims that lane now.
                match &event {
                    TurnEvent::Session(session_id) => {
                        lanes::adopt_current(session_id, routes::Route::AskStream.work_label());
                        lanes::with_current(|lane| {
                            lane.set_cancel(cancel);
                            if let Some(notes) = notes {
                                lane.set_notes(notes);
                            }
                        });
                    }
                    TurnEvent::Phase(phase) if !phase.label.trim().is_empty() => {
                        lanes::with_current(|lane| lane.set_label(&phase.label));
                    }
                    _ => {}
                }
                if !client_gone {
                    let written = match &event {
                        TurnEvent::Session(session_id) => write_sse_event(
                            out,
                            "session",
                            &format!("{{\"sessionId\":\"{}\"}}", escape_json(session_id)),
                        ),
                        TurnEvent::Phase(phase) => {
                            write_sse_event(out, "phase", &phase_json(phase))
                        }
                        TurnEvent::Plan { plan, active } => {
                            write_sse_event(out, "plan", &plan_json(plan, *active))
                        }
                        TurnEvent::WebDiagnostic(record) => {
                            write_sse_event(out, "web_diagnostic", &web_diagnostic_json(record))
                        }
                        TurnEvent::Context(manifest) => write_sse_event(
                            out,
                            "context",
                            &serde_json::to_string(manifest).unwrap_or_default(),
                        ),
                        TurnEvent::Token(token) => write_sse_event(
                            out,
                            "token",
                            &format!("{{\"token\":\"{}\"}}", escape_json(token)),
                        ),
                        TurnEvent::Note(message_id) => {
                            let text = notes.and_then(|notes| notes.delivered());
                            write_sse_event(
                                out,
                                "note",
                                &serde_json::json!({ "messageId": message_id, "text": text })
                                    .to_string(),
                            )
                        }
                        TurnEvent::StatusRow { kind, text } => write_sse_event(
                            out,
                            "status_row",
                            &serde_json::json!({ "kind": kind, "text": text }).to_string(),
                        ),
                        TurnEvent::CodeNote(line) => {
                            write_sse_event(out, "code_note", &serde_json::json!(line).to_string())
                        }
                        TurnEvent::WorkingMemory(line) => write_sse_event(
                            out,
                            "working_memory",
                            &serde_json::json!(line).to_string(),
                        ),
                        TurnEvent::TerminalRead(event) => write_sse_event(
                            out,
                            "terminal_read",
                            &serde_json::to_string(event).unwrap_or_else(|_| "null".to_string()),
                        ),
                        TurnEvent::NotesReturned(returned) => write_sse_event(
                            out,
                            "notes_returned",
                            &serde_json::json!({ "notes": returned }).to_string(),
                        ),
                        TurnEvent::Done(result) => {
                            write_sse_event(out, "done", &chat_result_json(result))
                        }
                        TurnEvent::NothingToContinue { session_id } => write_sse_event(
                            out,
                            "nothing_to_continue",
                            &serde_json::json!({
                                "sessionId": session_id,
                                "message": "Nothing to continue.",
                            })
                            .to_string(),
                        ),
                        TurnEvent::Failed {
                            error,
                            decision_pending,
                        } => write_sse_event(out, "error", &failed_json(error, *decision_pending)),
                    };
                    if written.is_err() {
                        client_gone = true;
                        cancel.cancel();
                    }
                }
                if finished {
                    return Ok(());
                }
            }
            // Nothing to send: poke the socket so a departed client is noticed.
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if client_gone {
                    continue;
                }
                // An SSE comment. The client ignores it; the kernel does not.
                if out
                    .write_all(b": keepalive\n\n")
                    .and_then(|_| out.flush())
                    .is_err()
                {
                    client_gone = true;
                    cancel.cancel();
                }
            }
            // The worker dropped its sender, so the turn is over either way.
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

/// Runs `turn` on a worker thread and relays its events to `stream`.
pub(crate) fn stream_turn<F>(stream: &mut dyn Write, turn: F) -> Result<(), String>
where
    F: FnOnce(&CancelToken, &std::sync::mpsc::Sender<TurnEvent>) -> Result<ChatTurnResult, String>
        + Send
        + 'static,
{
    stream_turn_answering(stream, None, None, move |cancel, events| {
        turn(cancel, events).map(Some)
    })
}

/// [`stream_turn`] for a request that can have nothing to do (spec 126 D6):
/// `Ok(None)` is answered with `nothing_to_continue` naming `session_id`, not
/// with a failed turn.
pub(crate) fn stream_continuation_turn<F>(
    stream: &mut dyn Write,
    session_id: String,
    turn: F,
) -> Result<(), String>
where
    F: FnOnce(
            &CancelToken,
            &std::sync::mpsc::Sender<TurnEvent>,
        ) -> Result<Option<ChatTurnResult>, String>
        + Send
        + 'static,
{
    stream_turn_answering(stream, None, Some(session_id), turn)
}

/// [`stream_turn`] for a route that answers the paused turn `decision_id`:
/// a failure also says whether that pause still waits (observation 21).
pub(crate) fn stream_decision_turn<F>(
    stream: &mut dyn Write,
    decision_id: Option<String>,
    turn: F,
) -> Result<(), String>
where
    F: FnOnce(&CancelToken, &std::sync::mpsc::Sender<TurnEvent>) -> Result<ChatTurnResult, String>
        + Send
        + 'static,
{
    stream_turn_answering(stream, decision_id, None, move |cancel, events| {
        turn(cancel, events).map(Some)
    })
}

fn stream_turn_answering<F>(
    stream: &mut dyn Write,
    decision_id: Option<String>,
    nothing_session: Option<String>,
    turn: F,
) -> Result<(), String>
where
    F: FnOnce(
            &CancelToken,
            &std::sync::mpsc::Sender<TurnEvent>,
        ) -> Result<Option<ChatTurnResult>, String>
        + Send
        + 'static,
{
    let (sender, receiver) = std::sync::mpsc::channel();
    let cancel = CancelToken::new();
    let worker_cancel = cancel.clone();
    // Spec 110 D7: the turn takes notes sent while it works. Notes a paused
    // turn of this session left are queued first, so the turn that resumes it
    // delivers them at its first boundary.
    let notes = lanes::NoteQueue::new();
    let data_dir = effective_data_dir().ok();
    if let (Some(session_id), Some(data_dir)) = (lanes::current_session(), data_dir.as_deref()) {
        for note in lanes::take_carried_marked_notes(data_dir, &session_id) {
            notes.queue_marked(note);
        }
    }
    let worker_notes = std::sync::Arc::clone(&notes);
    let worker = spawn_with_shell_stack("damaian-turn", move || {
        // Spec 109 D8: hooks, MCP calls and browser diagnostics reach the
        // turn's Stop through the thread's scoped token.
        let outcome = worker_cancel
            .scope(|| lanes::with_turn_notes(&worker_notes, || turn(&worker_cancel, &sender)));
        let left = worker_notes.close_marked();
        let returned = settle_left_notes(&outcome, left, data_dir.as_deref());
        if !returned.is_empty() {
            let _ = sender.send(TurnEvent::NotesReturned(returned));
        }
        let event = match outcome {
            Ok(Some(result)) => TurnEvent::Done(Box::new(result)),
            Ok(None) => TurnEvent::NothingToContinue {
                session_id: nothing_session,
            },
            Err(error) => TurnEvent::Failed {
                error,
                // Read after the turn ended, so it is what the engine left.
                decision_pending: decision_id.as_deref().map(|id| {
                    data_dir
                        .as_deref()
                        .is_some_and(|dir| PausedTurns::new(dir).session_id(id).is_some())
                }),
            },
        };
        let _ = sender.send(event);
        // `sender` drops here, which is what disconnects the channel and lets
        // the relay finish even if the terminal event could not be delivered.
    })
    .map_err(|error| format!("start the turn thread: {error}"))?;

    lanes::with_current(|lane| {
        lane.set_cancel(&cancel);
        lane.set_notes(&notes);
    });
    let outcome = relay_turn_events(stream, &cancel, Some(&notes), receiver, KEEPALIVE_INTERVAL);
    // Joined unconditionally: the worker owns the curl child, and leaving it
    // unreaped is how a stopped turn would keep billing tokens.
    let _ = worker.join();
    outcome
}

/// Where the notes a turn ended without delivering go (spec 110 D7). A turn
/// paused for an approval or a question carries them to the turn that resumes
/// it, which delivers them at its first boundary; the window gets them back
/// otherwise: completed or failed, it sends them as the next turn; stopped, it
/// puts them back in the composer. If they cannot be carried, they are
/// returned rather than lost.
fn settle_left_notes(
    outcome: &Result<Option<ChatTurnResult>, String>,
    left: Vec<workspace_engine::SteeringNote>,
    data_dir: Option<&Path>,
) -> Vec<String> {
    if left.is_empty() {
        return Vec::new();
    }
    match (outcome, data_dir) {
        (Ok(Some(result)), Some(data_dir)) if turn_is_paused(result) => {
            match lanes::carry_marked_notes(data_dir, &result.session.id, &left) {
                Ok(()) => Vec::new(),
                Err(_) => left.into_iter().map(|note| note.text).collect(),
            }
        }
        _ => left.into_iter().map(|note| note.text).collect(),
    }
}

/// A turn waiting on a decision that resumes the same turn. A patch proposal
/// is not one: the turn is over, and applying the patch starts no resume.
fn turn_is_paused(result: &ChatTurnResult) -> bool {
    !result.cancelled
        && (result
            .command_proposal
            .as_ref()
            .is_some_and(|proposal| proposal.requires_approval)
            || result.plan_proposal.is_some()
            || result.question_proposal.is_some()
            || result.fetch_proposal.is_some()
            || result.terminal_read_proposal.is_some()
            || result.fallback_proposal.is_some()
            || result.round_budget_proposal.is_some()
            || result.check_batch.is_some()
            || result.context_review.is_some())
}
