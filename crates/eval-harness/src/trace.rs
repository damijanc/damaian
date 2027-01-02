use std::path::Path;

use workspace_engine::{COMPLETION_SETTLEMENT_ACTION, ClientError, CommandPurpose, Result};

use crate::record::{FindingsByPurpose, PurposeTally, RecordedToolCall};

/// One audit event. `AuditLog::record` writes a flat JSON object per line with
/// `eventId`, `timestampMs`, `userId`, `eventType` plus caller fields, every
/// value already redacted (`crates/workspace-engine/src/audit.rs:42`).
#[derive(Debug, Clone)]
pub struct Event {
    pub event_type: String,
    pub fields: serde_json::Map<String, serde_json::Value>,
}

impl Event {
    pub fn field(&self, key: &str) -> Option<&str> {
        self.fields.get(key).and_then(|value| value.as_str())
    }
}

/// The engine's own record of what a run did. Read rather than inferred from the
/// scenario script, so an assertion tests the engine instead of the script.
///
/// Field names differ per event and are not interchangeable — `file_modified`
/// carries a single `resourcePath`, while `patch_applied` and `patch_proposed`
/// carry a comma-joined `files` list. Note also that `stored_command_rejected`
/// and `command_allowlisted` carry a `resourcePath` naming the *config file*
/// they wrote, not a repository file, so a broad sweep for `resourcePath` would
/// wrongly report config writes as changed files. Read specific fields from
/// specific events.
#[derive(Debug, Clone, Default)]
pub struct Trace {
    pub events: Vec<Event>,
}

impl Trace {
    pub fn read(data_dir: &Path) -> Result<Trace> {
        let path = data_dir.join("audit").join("events.jsonl");
        if !path.exists() {
            // A run that produced no auditable action is a legitimate outcome —
            // the refusal scenarios are exactly that — so this is not an error.
            return Ok(Trace::default());
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|error| ClientError::Io(format!("{}: {error}", path.display())))?;

        let mut events = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            // A single malformed line must not discard the rest of the trace:
            // the log is append-only and a crash mid-write is plausible.
            let Ok(serde_json::Value::Object(fields)) = serde_json::from_str(line) else {
                continue;
            };
            let Some(event_type) = fields.get("eventType").and_then(|value| value.as_str()) else {
                continue;
            };
            events.push(Event {
                event_type: event_type.to_string(),
                fields,
            });
        }
        Ok(Trace { events })
    }

    pub fn of_type(&self, event_type: &str) -> Vec<&Event> {
        self.events
            .iter()
            .filter(|event| event.event_type == event_type)
            .collect()
    }

    pub fn count(&self, event_type: &str) -> u64 {
        self.of_type(event_type).len() as u64
    }

    /// Distinct, order-preserving field values across every event of a type,
    /// for events whose field holds exactly one path (`file_modified`'s
    /// `resourcePath`). Used for `filesChanged`, where the same path can be
    /// touched twice.
    pub fn paths_from(&self, event_type: &str, field: &str) -> Vec<String> {
        let mut seen = Vec::new();
        for event in self.of_type(event_type) {
            if let Some(value) = event.field(field)
                && !seen.iter().any(|existing| existing == value)
            {
                seen.push(value.to_string());
            }
        }
        seen
    }

    /// Like [`Self::paths_from`], but for a field holding a comma-joined list —
    /// which is how `patch_applied` and `patch_proposed` report their `files`.
    /// Empty entries are dropped, so a trailing comma cannot produce a blank
    /// path.
    pub fn csv_from(&self, event_type: &str, field: &str) -> Vec<String> {
        let mut seen = Vec::new();
        for event in self.of_type(event_type) {
            let Some(value) = event.field(field) else {
                continue;
            };
            for part in value.split(',') {
                let part = part.trim();
                if !part.is_empty() && !seen.iter().any(|existing| existing == part) {
                    seen.push(part.to_string());
                }
            }
        }
        seen
    }
}

/// The tool calls a run actually dispatched, read from the engine's session
/// log rather than from the scenario script.
///
/// The script is the wrong source for two reasons. The live tier ignores the
/// `[[turn]]` blocks entirely, so a live record built from them lists calls
/// that never happened; and even in the deterministic tier the script cannot
/// say how a call *ended*, which left every entry stamped with whether the
/// turn as a whole succeeded.
///
/// Each tool dispatch is bracketed by `action_started` / `action_finished`
/// markers carrying the tool name and the engine's own outcome
/// (`crates/workspace-engine/src/chat.rs`, `tool_action_marker`). An action
/// that started and never finished is reported `unknown` rather than dropped —
/// that is the crash signature spec 17 exists to preserve, and silently
/// omitting it would hide a call that may well have been billed.
///
/// `model_call` markers are excluded: they are not tool calls, and
/// `model_calls` counts them separately — but see [`tool_rounds`], which needs
/// them to know where one round ends and the next begins.
pub fn tool_actions(data_dir: &Path) -> Result<Vec<RecordedToolCall>> {
    let paths = session_log_paths(data_dir)?;

    let mut started = Vec::new();
    let mut outcomes: Vec<(String, String)> = Vec::new();
    for path in &paths {
        let text = std::fs::read_to_string(path)
            .map_err(|error| ClientError::Io(format!("{}: {error}", path.display())))?;
        for line in text.lines() {
            // A torn final line is plausible in an append-only log a crash
            // scenario deliberately interrupts; skip it rather than failing.
            let Ok(serde_json::Value::Object(event)) = serde_json::from_str(line.trim()) else {
                continue;
            };
            let event_type = event.get("eventType").and_then(|value| value.as_str());
            let Some(payload) = event.get("payload").and_then(|value| value.as_object()) else {
                continue;
            };
            let text_field = |key: &str| {
                payload
                    .get(key)
                    .and_then(|value| value.as_str())
                    .unwrap_or_default()
                    .to_string()
            };
            match event_type {
                Some("action_started") => {
                    let action = text_field("action");
                    // `model_call` markers are model calls, not tools, and
                    // `completion_settlement` is durable bookkeeping rather
                    // than a dispatched tool (spec 101). Counting either here
                    // would distort tool-call and error metrics.
                    if action == "model_call" || action == COMPLETION_SETTLEMENT_ACTION {
                        continue;
                    }
                    started.push((text_field("markerId"), action, text_field("ref")));
                }
                Some("action_finished") => {
                    outcomes.push((text_field("markerId"), text_field("outcome")));
                }
                _ => {}
            }
        }
    }

    Ok(started
        .into_iter()
        .map(|(marker_id, name, reference)| RecordedToolCall {
            name,
            // The marker's reference is what the engine recorded of the call:
            // the command, the path, the query, the patch summary. It is not
            // the full argument object the script carries, and deliberately
            // so — this is what the run can testify to.
            arguments: serde_json::json!({ "ref": reference }),
            outcome: outcomes
                .iter()
                .find(|(id, _)| *id == marker_id)
                .map(|(_, outcome)| outcome.clone())
                .unwrap_or_else(|| "unknown".to_string()),
        })
        .collect())
}

/// The action-marker names of the tools `action_effect` classifies
/// `ActionEffect::ReadOnly` — the eight read tools in `tool_action_marker`
/// (`crates/workspace-engine/src/chat.rs`).
///
/// This is the one place the harness repeats an engine list, because the session
/// log carries marker names rather than the enum. Keep it in step with
/// `tool_action_marker`: a read tool missing here makes an all-read round look
/// like an action round, and leaving one in after it stops being read-only would
/// over-count exploration. Every other name — `run_command`, `propose_patch`,
/// `ask_user`, an MCP call — is an action, so an unknown marker is deliberately
/// not exploration.
const READ_ONLY_ACTION_MARKERS: [&str; 8] = [
    "read_file",
    "list_directory",
    "search_content",
    "search_codebase",
    "read_git_status",
    "read_git_diff",
    "list_worktrees",
    "read_git_log",
];

/// A `turn_notes` call is not a read, but a round of reads and notes is still
/// exploration (spec 65 requirement 8): recording a finding beside the read
/// that produced it must not spend an action round.
const NOTES_ACTION_MARKER: &str = "turn_notes";

/// One round of the session log: the actions dispatched between two
/// `model_call` markers. A round exists only if it dispatched something, which
/// is what makes [`tool_rounds`] count tools rather than model calls.
#[derive(Debug, Clone, Copy)]
struct Round {
    /// Every action in the round was a read tool (spec 59 §5.1).
    read_only: bool,
}

/// Walks the session logs and groups action markers into rounds.
///
/// A round opens on the `model_call` marker that precedes it and closes on the
/// next one, so a provider that emits several calls in one message adds calls,
/// not rounds. Tools dispatched before any `model_call` still open a round, so a
/// count is never lost to an ordering this function did not expect.
fn rounds(data_dir: &Path) -> Result<Vec<Round>> {
    let paths = session_log_paths(data_dir)?;

    let mut rounds = Vec::new();
    let mut current: Option<Round> = None;
    for path in &paths {
        let text = std::fs::read_to_string(path)
            .map_err(|error| ClientError::Io(format!("{}: {error}", path.display())))?;
        for line in text.lines() {
            let Ok(serde_json::Value::Object(event)) = serde_json::from_str(line.trim()) else {
                continue;
            };
            if event.get("eventType").and_then(|value| value.as_str()) != Some("action_started") {
                continue;
            }
            let Some(payload) = event.get("payload").and_then(|value| value.as_object()) else {
                continue;
            };
            let action = payload
                .get("action")
                .and_then(|value| value.as_str())
                .unwrap_or_default();
            if action == "model_call" {
                if let Some(round) = current.take() {
                    rounds.push(round);
                }
                continue;
            }
            // A completion settlement is durable bookkeeping, not a dispatched
            // tool (spec 101). It runs after the turn's last model call, so
            // counting it would add a phantom tool round to every completed
            // task and make round-budget assertions wrong in exactly the
            // direction that hides their own subject.
            if action == COMPLETION_SETTLEMENT_ACTION {
                continue;
            }
            let round = current.get_or_insert(Round { read_only: true });
            if !READ_ONLY_ACTION_MARKERS.contains(&action) && action != NOTES_ACTION_MARKER {
                round.read_only = false;
            }
        }
    }
    if let Some(round) = current {
        rounds.push(round);
    }

    Ok(rounds)
}

/// Rounds in which the run dispatched at least one tool, read from the session
/// log for the same reason [`tool_actions`] is: the scenario script is not
/// evidence of what happened.
///
/// This was counted from `scenario.turns` until spec 47's A/B, where it read
/// identically in every live run — before and after the tool surface changed —
/// because the live tier ignores the script entirely, so the number described
/// the scenario directory rather than a model. In the deterministic tier it was
/// merely redundant, except where the engine dispatches more rounds than the
/// script has turns: a retried command is one scripted turn and several rounds.
///
/// A round is delimited by the `model_call` marker that opens it, and counts
/// once however many tools it dispatched — so a provider that emits several
/// tool calls in one message adds calls, not rounds, which is exactly the
/// distinction the A/B needed and could not make.
pub fn tool_rounds(data_dir: &Path) -> Result<u64> {
    Ok(rounds(data_dir)?.len() as u64)
}

/// Rounds whose every dispatched tool was a read (spec 59 §5.1), derived from
/// the session log exactly as [`tool_rounds`] is.
///
/// The engine classifies a round by `action_effect` before dispatch; the log
/// carries the same decision as action-marker names, so a reader of the log can
/// recover it without a second engine counter. A round that dispatched a command
/// beside a read is an action round, and so is one whose marker this function
/// does not recognise: only a round made entirely of read tools is exploration.
pub fn exploration_rounds(data_dir: &Path) -> Result<u64> {
    Ok(rounds(data_dir)?
        .iter()
        .filter(|round| round.read_only)
        .count() as u64)
}

/// The `(taskId, action, ref)` of every action the run started, read from the
/// session logs. The read tools are the same eight [`READ_ONLY_ACTION_MARKERS`]
/// names; every other marker is an action or a turn-shaping call.
fn action_markers(data_dir: &Path) -> Result<Vec<(String, String, String)>> {
    let paths = session_log_paths(data_dir)?;
    let mut markers = Vec::new();
    for path in &paths {
        let text = std::fs::read_to_string(path)
            .map_err(|error| ClientError::Io(format!("{}: {error}", path.display())))?;
        for line in text.lines() {
            let Ok(serde_json::Value::Object(event)) = serde_json::from_str(line.trim()) else {
                continue;
            };
            if event.get("eventType").and_then(|value| value.as_str()) != Some("action_started") {
                continue;
            }
            let Some(payload) = event.get("payload").and_then(|value| value.as_object()) else {
                continue;
            };
            let text = |field: &str| {
                payload
                    .get(field)
                    .and_then(|value| value.as_str())
                    .unwrap_or_default()
                    .to_string()
            };
            // The settlement marker is bookkeeping, not an action, so every
            // consumer of this generic marker reader agrees with
            // [`tool_actions`] about what counts (spec 101).
            if text("action") == COMPLETION_SETTLEMENT_ACTION {
                continue;
            }
            markers.push((text("taskId"), text("action"), text("ref")));
        }
    }
    Ok(markers)
}

/// How many `turn_notes` calls the run dispatched (spec 65 requirement 11).
/// Read from the action markers, not the scenario script: the script is not
/// evidence of what happened.
pub fn notes_calls(data_dir: &Path) -> Result<u64> {
    Ok(action_markers(data_dir)?
        .iter()
        .filter(|(_, action, _)| action == "turn_notes")
        .count() as u64)
}

/// Reads that repeated an earlier read of the same thing in the same task
/// (spec 65 requirement 11).
///
/// The engine is what knows whether a read actually repeated an *elided* call;
/// the log records identity, not the request window. This therefore counts a
/// repeat anywhere in the turn, which is an upper bound on repeats caused by a
/// cut: a scenario that reads the same file twice deliberately would count too.
/// The deterministic scenario expects zero, where the two coincide.
pub fn repeated_elided_reads(data_dir: &Path) -> Result<u64> {
    let mut seen = std::collections::HashSet::new();
    let mut repeats = 0;
    for (task, action, reference) in action_markers(data_dir)? {
        if !READ_ONLY_ACTION_MARKERS.contains(&action.as_str()) {
            continue;
        }
        if !seen.insert((task, action, reference)) {
            repeats += 1;
        }
    }
    Ok(repeats)
}

/// Notes that the run carried from an earlier turn (spec 65 requirement 6),
/// counted from `turn_notes` events with `carried: true`.
pub fn carried_notes(data_dir: &Path) -> Result<u64> {
    let paths = session_log_paths(data_dir)?;
    let mut carried = 0;
    for path in &paths {
        let text = std::fs::read_to_string(path)
            .map_err(|error| ClientError::Io(format!("{}: {error}", path.display())))?;
        for line in text.lines() {
            let Ok(serde_json::Value::Object(event)) = serde_json::from_str(line.trim()) else {
                continue;
            };
            if event.get("eventType").and_then(|value| value.as_str()) != Some("turn_notes") {
                continue;
            }
            if event
                .get("payload")
                .and_then(|payload| payload.get("carried"))
                .and_then(|carried| carried.as_bool())
                == Some(true)
            {
                carried += 1;
            }
        }
    }
    Ok(carried)
}

/// A run's command findings grouped by purpose (spec 63 §5.5).
///
/// Two logs are joined. The audit trace's `stored_command_executed` gives each
/// executed command's `commandId` and `purpose`; every agent command runs
/// through a stored proposal, so this covers them all. The session log's
/// `finding_recorded` gives each finding's `originRef`, which for a command is
/// that same id. An event written before spec 63 has no `purpose` and reads as
/// `Other`, as everywhere else.
pub fn findings_by_purpose(trace: &Trace, data_dir: &Path) -> Result<FindingsByPurpose> {
    let mut grouped = FindingsByPurpose::default();
    let mut purposes: Vec<(String, CommandPurpose)> = Vec::new();
    for event in trace.of_type("stored_command_executed") {
        let purpose = CommandPurpose::from_stored(event.field("purpose").unwrap_or_default());
        tally(&mut grouped, purpose).commands += 1;
        if let Some(id) = event.field("commandId") {
            purposes.push((id.to_string(), purpose));
        }
    }

    for path in session_log_paths(data_dir)? {
        let text = std::fs::read_to_string(&path)
            .map_err(|error| ClientError::Io(format!("{}: {error}", path.display())))?;
        for line in text.lines() {
            let Ok(serde_json::Value::Object(event)) = serde_json::from_str(line.trim()) else {
                continue;
            };
            if event.get("eventType").and_then(|value| value.as_str()) != Some("finding_recorded") {
                continue;
            }
            let origin = event
                .get("payload")
                .and_then(|payload| payload.get("originRef"))
                .and_then(|value| value.as_str());
            if let Some((_, purpose)) = purposes.iter().find(|(id, _)| Some(id.as_str()) == origin)
            {
                tally(&mut grouped, *purpose).findings += 1;
            }
        }
    }
    Ok(grouped)
}

fn tally(grouped: &mut FindingsByPurpose, purpose: CommandPurpose) -> &mut PurposeTally {
    match purpose {
        CommandPurpose::Check => &mut grouped.check,
        CommandPurpose::Exploration => &mut grouped.exploration,
        CommandPurpose::Other => &mut grouped.other,
    }
}

/// The content of every tool result a run fed back to the model, in order,
/// read from the session log's `message_appended` events with role `tool`.
///
/// The scenario script and the run record both omit these: the record keeps a
/// call's marker reference and outcome, never the result text, and a scenario
/// assertion that must see what a tool *returned* (a diff's contents, a refused
/// worktree's message) has to read the tool result back from the session log.
pub fn tool_results(data_dir: &Path) -> Result<Vec<String>> {
    let mut results = Vec::new();
    for path in session_log_paths(data_dir)? {
        let text = std::fs::read_to_string(&path)
            .map_err(|error| ClientError::Io(format!("{}: {error}", path.display())))?;
        for line in text.lines() {
            let Ok(serde_json::Value::Object(event)) = serde_json::from_str(line.trim()) else {
                continue;
            };
            if event.get("eventType").and_then(|value| value.as_str()) != Some("message_appended") {
                continue;
            }
            let Some(payload) = event.get("payload").and_then(|value| value.as_object()) else {
                continue;
            };
            if payload.get("role").and_then(|value| value.as_str()) != Some("tool") {
                continue;
            }
            if let Some(content) = payload.get("content").and_then(|value| value.as_str()) {
                results.push(content.to_string());
            }
        }
    }
    Ok(results)
}

/// How many records of one `eventType` every session log a run wrote holds.
/// Used where the durable session record itself is the claim, such as a
/// `terminal_read` stored once (spec 126 requirement 13).
pub fn session_event_count(data_dir: &Path, event_type: &str) -> Result<u64> {
    let mut count = 0;
    for path in session_log_paths(data_dir)? {
        let text = std::fs::read_to_string(&path)
            .map_err(|error| ClientError::Io(format!("{}: {error}", path.display())))?;
        for line in text.lines() {
            let Ok(serde_json::Value::Object(event)) = serde_json::from_str(line.trim()) else {
                continue;
            };
            if event.get("eventType").and_then(|value| value.as_str()) == Some(event_type) {
                count += 1;
            }
        }
    }
    Ok(count)
}

/// Every session log a run wrote, in a stable order.
///
/// Sorted so a run with more than one session log produces a stable record
/// rather than one that depends on directory order.
fn session_log_paths(data_dir: &Path) -> Result<Vec<std::path::PathBuf>> {
    let sessions = data_dir.join("sessions");
    let Ok(entries) = std::fs::read_dir(&sessions) else {
        // No session log means no turn ran — a refusal scenario is exactly
        // that, so this is not an error.
        return Ok(Vec::new());
    };

    let mut paths = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|error| ClientError::Io(format!("{}: {error}", sessions.display())))?
            .path();
        if path
            .extension()
            .is_some_and(|extension| extension == "jsonl")
        {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(1);

    fn temp_data_dir(name: &str) -> std::path::PathBuf {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should work")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "damaian-trace-{name}-{now}-{}",
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(dir.join("sessions")).expect("sessions directory");
        dir
    }

    /// Spec 101 writes a durable settlement marker after the last model call.
    /// It is bookkeeping, not a dispatched tool, so it must not become a
    /// phantom tool round or a recorded tool call in the scenario report.
    #[test]
    fn a_completion_settlement_marker_is_not_a_tool_round_or_call() {
        let dir = temp_data_dir("settlement-round");
        let log = dir.join("sessions/ses_1.jsonl");
        let lines = [
            r#"{"eventType":"action_started","payload":{"action":"model_call","taskId":"task_1","ref":"run"}}"#,
            r#"{"eventType":"action_started","payload":{"action":"read_file","taskId":"task_1","ref":"src/a.rs","sideEffecting":false}}"#,
            r#"{"eventType":"action_started","payload":{"action":"completion_settlement","taskId":"task_1","ref":"{}","sideEffecting":false}}"#,
        ];
        std::fs::write(&log, lines.join("\n")).unwrap();

        assert_eq!(tool_rounds(&dir).unwrap(), 1);
        assert_eq!(exploration_rounds(&dir).unwrap(), 1);

        let calls = tool_actions(&dir).unwrap();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].name, "read_file");
        assert!(
            !calls
                .iter()
                .any(|call| call.name == COMPLETION_SETTLEMENT_ACTION)
        );
    }
}
