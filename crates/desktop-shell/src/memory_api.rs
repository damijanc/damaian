//! Memory routes: the proposal list and the two decisions (spec 29), the notes
//! about the code that a conversation shows, and Settings › Memory, which lists
//! both kinds (spec 124).
//!
//! Settings names a project and no session. Which notes and sentences belong to
//! that project is worked out here, never taken from the client.

use super::*;
use workspace_engine::config::ConfigScope;
use workspace_engine::{
    CodeMemoryPage, CodeNoteChange, MemoryEntry, MemoryProvenance, MemoryState, MemoryTarget,
    NoteRefusal, NoteTexts, SeenNote, SeenWorkingMemory, Verification, WorkingMemoryChange,
    WorkingMemoryLine, WorkingMemoryMove, WorkingMemoryRefusal, WorkingMemoryTexts,
    WorkingMemoryUndo,
};

/// `GET /api/memory-proposals`: what is still waiting for a decision in this
/// session, with the origin line the card shows. Read from the session log, so
/// a reload or a restart shows the same list.
pub(crate) fn handle_memory_proposals(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let session_id = required_param(request, "session_id")?;
    let engine = default_engine()?;
    if engine
        .session_store
        .read_session(&session_id)
        .map_err(|error| error.to_string())?
        .is_none()
    {
        return Err(format!("Unknown session: {session_id}"));
    }
    let pending = engine
        .memory_store
        .pending_proposals(&session_id)
        .map_err(|error| error.to_string())?;
    let mut proposals = Vec::new();
    for proposal in pending {
        let mut value = serde_json::to_value(&proposal).map_err(|error| error.to_string())?;
        if let Some(object) = value.as_object_mut() {
            object.insert(
                "sourceLabel".to_string(),
                serde_json::json!(proposal.source_label()),
            );
            object.insert(
                "originKind".to_string(),
                serde_json::json!(proposal.origin.kind()),
            );
        }
        proposals.push(value);
    }
    write_response(
        stream,
        request,
        200,
        "application/json",
        &format!(
            "{{\"proposals\":{},\"userScopeEnabled\":{}}}",
            serde_json::to_string(&proposals).map_err(|error| error.to_string())?,
            engine.config.memory_user_scope_enabled
        ),
    )
}

fn parse_memory_scope(value: &str) -> Result<MemoryScope, String> {
    match value {
        "session" => Ok(MemoryScope::Session),
        "project" => Ok(MemoryScope::Project),
        "user" => Ok(MemoryScope::User),
        other => Err(format!("unknown memory scope: {other}")),
    }
}

/// A memory proposal belongs to the session that produced it, and the session
/// belongs to the repository it was created in. The client supplies both ids,
/// so both are checked here; otherwise `repo=B` with a session from repository
/// A would write A's confirmed statement into B's project memory.
pub(crate) fn require_memory_session_in_repository(
    engine: &WorkspaceEngine,
    session_id: &str,
    repo: &str,
) -> Result<(), String> {
    let session = engine
        .session_store
        .read_session(session_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("Unknown session: {session_id}"))?;
    let expected = repository_id_for_root(Path::new(repo));
    if session.repository_id != expected {
        return Err("That memory proposal belongs to a session in another repository".to_string());
    }
    Ok(())
}

/// `POST /api/memory-confirm`: one proposal id, never a statement. The route
/// reloads the stored proposal and the server resolves the project identity;
/// a client cannot choose either. The confirmation is recorded here because
/// this route is the user action.
pub(crate) fn handle_memory_confirm(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let repo = required_form(&form, "repo")?;
    let session_id = required_form(&form, "session_id")?;
    let proposal_id = required_form(&form, "proposal_id")?;
    let engine = engine_for_repo(&repo)?;
    require_memory_session_in_repository(&engine, &session_id, &repo)?;
    let identity = ProjectIdentity::resolve_for_root(Path::new(&repo), &engine.git)
        .map_err(|error| error.to_string())?;
    let mut confirmation = UserConfirmation::new(&proposal_id);
    if let Some(scope) = form.get("scope").filter(|value| !value.is_empty()) {
        confirmation = confirmation.with_scope(parse_memory_scope(scope)?);
    }
    let entry = engine
        .memory_store
        .confirm_proposal(
            Path::new(&repo),
            Some(&identity),
            &session_id,
            &proposal_id,
            confirmation,
        )
        .map_err(|error| error.to_string())?;
    write_response(
        stream,
        request,
        200,
        "application/json",
        &format!(
            "{{\"proposalId\":{},\"entry\":{}}}",
            serde_json::to_string(&proposal_id).map_err(|error| error.to_string())?,
            serde_json::to_string(&entry).map_err(|error| error.to_string())?
        ),
    )
}

/// `POST /api/memory-dismiss`: one proposal id. A dismissal is a decision, not
/// a deletion: the proposal and the dismissal stay in the session log, and no
/// entry is written.
pub(crate) fn handle_memory_dismiss(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let repo = required_form(&form, "repo")?;
    let session_id = required_form(&form, "session_id")?;
    let proposal_id = required_form(&form, "proposal_id")?;
    let engine = engine_for_repo(&repo)?;
    require_memory_session_in_repository(&engine, &session_id, &repo)?;
    engine
        .memory_store
        .dismiss_proposal(&session_id, &proposal_id)
        .map_err(|error| error.to_string())?;
    write_response(
        stream,
        request,
        200,
        "application/json",
        &format!(
            "{{\"proposalId\":{},\"dismissed\":true}}",
            serde_json::to_string(&proposal_id).map_err(|error| error.to_string())?
        ),
    )
}

fn require_session_in_repository(
    engine: &WorkspaceEngine,
    session_id: &str,
    repo: &str,
) -> Result<(), String> {
    let session = engine
        .session_store
        .read_session(session_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("Unknown session: {session_id}"))?;
    if session.repository_id != repository_id_for_root(Path::new(repo)) {
        return Err("That session belongs to another repository.".to_string());
    }
    Ok(())
}

/// The one answer for a note that cannot be shown. Whether it was deleted, is
/// withheld or belongs to another project is not said, since that would tell
/// that it exists.
const NOTE_NOT_AVAILABLE: &str = "This note is not available. It may have been deleted, or it \
     names a file that Damaian may not use now.";

/// `GET /api/code-notes?repo=&session_id=&id=`: one note, with each place
/// checked against the files as they are now. The engine is built for the
/// repository, so that its restrictions decide what is withheld. A conversation
/// names its session, whose restriction counts too; Settings names none.
pub(crate) fn handle_code_note(stream: &mut dyn Write, request: &Request) -> Result<(), String> {
    let repo = required_param(request, "repo")?;
    let note_id = required_param(request, "id")?;
    let engine = engine_for_repo(&repo)?;
    let chat = &engine.chat_orchestrator;
    let session_id = request.param("session_id").filter(|id| !id.is_empty());
    let view = if let Some(session_id) = session_id {
        require_session_in_repository(&engine, &session_id, &repo)?;
        chat.view_code_note(Path::new(&repo), &session_id, &note_id)
    } else {
        chat.view_project_code_note(Path::new(&repo), &note_id)
    }
    .map_err(|error| error.to_string())?;
    let Some(view) = view else {
        return write_response(
            stream,
            request,
            404,
            "application/json",
            &json_error(NOTE_NOT_AVAILABLE),
        );
    };
    write_response(
        stream,
        request,
        200,
        "application/json",
        &serde_json::to_string(&view).map_err(|error| error.to_string())?,
    )
}

/// `POST /api/code-notes/undo`: takes back the version that a line shows, and
/// only that one. The engine refuses a version this session did not save.
pub(crate) fn handle_code_note_undo(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let session_id = required_form(&form, "session_id")?;
    let note_id = required_form(&form, "note_id")?;
    let version = required_form(&form, "version")?
        .parse::<u32>()
        .map_err(|_| "version must be a number".to_string())?;
    let undone = default_engine()?
        .chat_orchestrator
        .undo_code_note(&session_id, &note_id, version)
        .map_err(|error| error.to_string())?;
    let (outcome, line) = match undone {
        CodeNoteUndo::Undone(event) => ("undone", Some(event)),
        CodeNoteUndo::ChangedSince => ("changed_since", None),
        CodeNoteUndo::TooOld => ("too_old", None),
        CodeNoteUndo::Gone => ("gone", None),
    };
    write_code_note_outcome(stream, request, outcome, line)
}

/// `POST /api/code-notes/resolve`: the user's choice between their version and
/// the one Damaian kept beside it. A conversation names its session and chooses
/// from its line. Settings names the project and the version it showed.
pub(crate) fn handle_code_note_resolve(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let note_id = required_form(&form, "note_id")?;
    let use_new = required_form(&form, "use_new")?
        .parse::<bool>()
        .map_err(|_| "use_new must be true or false".to_string())?;
    if !form.contains_key("session_id") {
        let (repo, held) = (required_form(&form, "repo")?, seen_note(&form)?);
        let change = engine_for_repo(&repo)?
            .chat_orchestrator
            .resolve_code_note(Path::new(&repo), &note_id, &held, use_new)
            .map_err(|error| error.to_string())?;
        return write_code_note_change(stream, request, change);
    }
    let session_id = required_form(&form, "session_id")?;
    let choice = default_engine()?
        .chat_orchestrator
        .choose_code_note_version(&session_id, &note_id, use_new)
        .map_err(|error| error.to_string())?;
    let (outcome, line) = match choice {
        CodeNoteChoice::Updated(event) => ("updated", Some(event)),
        CodeNoteChoice::Kept => ("kept", None),
        CodeNoteChoice::ChangedSince => ("changed_since", None),
    };
    write_code_note_outcome(stream, request, outcome, line)
}

/// The one answer for a memory that cannot be shown. Whether it was deleted,
/// taken back or belongs to another project is not said, since that would tell
/// that it exists.
const WORKING_MEMORY_NOT_AVAILABLE: &str = "This memory is not available. It may have been \
     deleted, or it belongs to another project.";

/// `GET /api/working-memories?repo=&session_id=&id=`: one memory with the words
/// of the user it rests on, read from this session. Settings names no session
/// and reads the project alone, with both versions when one is held. The engine
/// is built for the repository, so its restrictions and project identity decide
/// what is shown.
pub(crate) fn handle_working_memory(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let repo = required_param(request, "repo")?;
    let memory_id = required_param(request, "id")?;
    let engine = engine_for_repo(&repo)?;
    let view = match request.param("session_id").filter(|id| !id.is_empty()) {
        Some(session_id) => {
            require_session_in_repository(&engine, &session_id, &repo)?;
            engine
                .chat_orchestrator
                .view_working_memory(Path::new(&repo), &session_id, &memory_id)
                .map_err(|error| error.to_string())?
        }
        None => engine
            .chat_orchestrator
            .view_project_working_memory(Path::new(&repo), &memory_id)
            .map_err(|error| error.to_string())?,
    };
    let Some(view) = view else {
        return write_response(
            stream,
            request,
            404,
            "application/json",
            &json_error(WORKING_MEMORY_NOT_AVAILABLE),
        );
    };
    write_response(
        stream,
        request,
        200,
        "application/json",
        &serde_json::to_string(&view).map_err(|error| error.to_string())?,
    )
}

/// `POST /api/working-memories/undo`: takes back the version that a line of
/// this session shows, and only that one. A version the session's log does not
/// show is refused.
pub(crate) fn handle_working_memory_undo(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let session_id = required_form(&form, "session_id")?;
    let memory_id = required_form(&form, "memory_id")?;
    let version = required_form(&form, "version")?
        .parse::<u32>()
        .map_err(|_| "version must be a number".to_string())?;
    let undone = default_engine()?
        .chat_orchestrator
        .undo_working_memory(&session_id, &memory_id, version)
        .map_err(|error| error.to_string())?;
    let (outcome, line) = match undone {
        // Undoing a move brings back the line the move replaced, with its
        // buttons; the engine's line carries whether it can move.
        WorkingMemoryUndo::Undone(line) => ("undone", Some(*line)),
        WorkingMemoryUndo::ChangedSince => ("changed_since", None),
        WorkingMemoryUndo::TooOld => ("too_old", None),
        WorkingMemoryUndo::Gone => ("gone", None),
    };
    write_working_memory_outcome(stream, request, outcome, line)
}

/// `POST /api/working-memories/move`: moves the memory that a line of this
/// session shows to the other scope. Only a version this session's log shows
/// may move. Settings names no session and moves the version it showed.
pub(crate) fn handle_working_memory_move(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let memory_id = required_form(&form, "memory_id")?;
    let version = required_form(&form, "version")?
        .parse::<u32>()
        .map_err(|_| "version must be a number".to_string())?;
    let to_all_projects = required_form(&form, "to_all_projects")?
        .parse::<bool>()
        .map_err(|_| "to_all_projects must be true or false".to_string())?;
    if !form.contains_key("session_id") {
        let repo = required_form(&form, "repo")?;
        let change = engine_for_repo(&repo)?
            .chat_orchestrator
            .move_working_memory_on_page(Path::new(&repo), &memory_id, version, to_all_projects)
            .map_err(|error| error.to_string())?;
        return write_working_memory_change(stream, request, change, "moved");
    }
    let repo = required_form(&form, "repo")?;
    let session_id = required_form(&form, "session_id")?;
    let engine = engine_for_repo(&repo)?;
    require_session_in_repository(&engine, &session_id, &repo)?;
    let moved = engine
        .chat_orchestrator
        .move_working_memory(
            Path::new(&repo),
            &session_id,
            &memory_id,
            version,
            to_all_projects,
        )
        .map_err(|error| error.to_string())?;
    let (outcome, line) = match moved {
        WorkingMemoryMove::Moved(event) => {
            let can_move =
                event.scope == "all_projects" || engine.config.working_memory_all_projects_enabled;
            ("moved", Some(WorkingMemoryLine { event, can_move }))
        }
        WorkingMemoryMove::ChangedSince => ("changed_since", None),
        WorkingMemoryMove::Gone => ("gone", None),
        WorkingMemoryMove::Full => ("full", None),
        WorkingMemoryMove::Off => ("off", None),
    };
    write_working_memory_outcome(stream, request, outcome, line)
}

/// What the page showed when the user decided.
fn seen_working_memory(form: &HashMap<String, String>) -> Result<SeenWorkingMemory, String> {
    Ok(SeenWorkingMemory {
        version: required_form(form, "version")?
            .parse()
            .map_err(|_| "version must be a number".to_string())?,
        texts_hash: required_form(form, "texts_hash")?,
    })
}

/// A refusal in the words of the form the user filled in, and the field it is
/// about when there is one.
fn working_refusal_for_user(refusal: &WorkingMemoryRefusal) -> (String, Option<String>) {
    let name = |field: &str| match field {
        "how_to_apply" => "how to apply it".to_string(),
        other => other.to_string(),
    };
    match refusal {
        WorkingMemoryRefusal::Empty { field } => (
            format!("The {} is empty.", name(field)),
            Some(field.clone()),
        ),
        WorkingMemoryRefusal::TooLong { fields } => {
            let sentences: Vec<String> = fields
                .iter()
                .map(|limit| {
                    format!(
                        "The {} is too long. It can have at most {} characters.",
                        name(&limit.field),
                        limit.limit
                    )
                })
                .collect();
            let field = if fields.len() == 1 {
                Some(fields[0].field.clone())
            } else {
                None
            };
            (sentences.join(" "), field)
        }
        WorkingMemoryRefusal::Permission { field } => (
            format!(
                "The {} gives Damaian a permission or skips a question. Change that in Settings.",
                name(field)
            ),
            Some(field.clone()),
        ),
        WorkingMemoryRefusal::Secret => (
            "One of the texts holds a credential. Damaian does not store credentials.".into(),
            None,
        ),
        WorkingMemoryRefusal::Full { .. } => {
            ("Memory is full. Delete something first.".into(), None)
        }
    }
}

fn write_working_memory_change(
    stream: &mut dyn Write,
    request: &Request,
    change: WorkingMemoryChange,
    done_outcome: &str,
) -> Result<(), String> {
    let body = match &change {
        WorkingMemoryChange::Done => serde_json::json!({ "outcome": done_outcome }),
        WorkingMemoryChange::ChangedSince => serde_json::json!({ "outcome": "changed_since" }),
        WorkingMemoryChange::Gone => serde_json::json!({
            "outcome": "gone",
            "message": WORKING_MEMORY_NOT_AVAILABLE
        }),
        WorkingMemoryChange::Full => serde_json::json!({
            "outcome": "full",
            "message": "Memory is full there. Delete something in Settings first."
        }),
        WorkingMemoryChange::Off => serde_json::json!({
            "outcome": "off",
            "message": "Memory for all projects is turned off in Settings."
        }),
        WorkingMemoryChange::Refused(refusal) => {
            let (message, field) = working_refusal_for_user(refusal);
            serde_json::json!({ "outcome": "refused", "message": message, "field": field })
        }
    };
    write_response(stream, request, 200, "application/json", &body.to_string())
}

/// `POST /api/working-memories/edit`: the user's texts for one memory, as JSON
/// in `texts`. The form has no field for a kind, a scope or a date.
pub(crate) fn handle_working_memory_edit(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let repo = required_form(&form, "repo")?;
    let memory_id = required_form(&form, "memory_id")?;
    let seen = seen_working_memory(&form)?;
    let texts: WorkingMemoryTexts = serde_json::from_str(&required_form(&form, "texts")?)
        .map_err(|_| "texts must hold the texts of a memory".to_string())?;
    let change = engine_for_repo(&repo)?
        .chat_orchestrator
        .edit_working_memory(Path::new(&repo), &memory_id, &seen, texts)
        .map_err(|error| error.to_string())?;
    write_working_memory_change(stream, request, change, "done")
}

/// `POST /api/working-memories/delete`: one memory, as the page showed it.
pub(crate) fn handle_working_memory_delete(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let repo = required_form(&form, "repo")?;
    let memory_id = required_form(&form, "memory_id")?;
    let seen = seen_working_memory(&form)?;
    let change = engine_for_repo(&repo)?
        .chat_orchestrator
        .delete_working_memory(Path::new(&repo), &memory_id, &seen)
        .map_err(|error| error.to_string())?;
    write_working_memory_change(stream, request, change, "done")
}

/// `POST /api/working-memories/resolve`: the user's choice between their
/// version and the one Damaian kept beside it, as the page showed it.
pub(crate) fn handle_working_memory_resolve(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let repo = required_form(&form, "repo")?;
    let memory_id = required_form(&form, "memory_id")?;
    let seen_held = seen_working_memory(&form)?;
    let use_new = required_form(&form, "use_new")?
        .parse::<bool>()
        .map_err(|_| "use_new must be true or false".to_string())?;
    let change = engine_for_repo(&repo)?
        .chat_orchestrator
        .resolve_working_memory(Path::new(&repo), &memory_id, &seen_held, use_new)
        .map_err(|error| error.to_string())?;
    write_working_memory_change(stream, request, change, "done")
}

/// `POST /api/working-memories/delete-all`: the memories of one scope that the
/// question counted. The token comes with the page, so another set is never
/// deleted.
pub(crate) fn handle_working_memory_delete_all(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let repo = required_form(&form, "repo")?;
    let all_projects = match required_form(&form, "scope")?.as_str() {
        "project" => false,
        "all_projects" => true,
        other => return Err(format!("unknown memory scope: {other}")),
    };
    let token = required_form(&form, "token")?;
    let deleted = engine_for_repo(&repo)?
        .chat_orchestrator
        .delete_all_working_memories(Path::new(&repo), all_projects, &token)
        .map_err(|error| error.to_string())?;
    let body = match deleted {
        Some(deleted) => serde_json::json!({ "outcome": "done", "deleted": deleted }),
        None => serde_json::json!({ "outcome": "changed_since" }),
    };
    write_response(stream, request, 200, "application/json", &body.to_string())
}

/// What an action came to, and the line to draw for it when there is one.
fn write_working_memory_outcome(
    stream: &mut dyn Write,
    request: &Request,
    outcome: &str,
    line: Option<WorkingMemoryLine>,
) -> Result<(), String> {
    write_response(
        stream,
        request,
        200,
        "application/json",
        &serde_json::json!({ "outcome": outcome, "line": line }).to_string(),
    )
}

/// What an action came to, and the line to draw for it when there is one.
fn write_code_note_outcome(
    stream: &mut dyn Write,
    request: &Request,
    outcome: &str,
    event: Option<CodeNoteEvent>,
) -> Result<(), String> {
    let line = event.map(|event| CodeNoteLine {
        event,
        can_choose: false,
    });
    write_response(
        stream,
        request,
        200,
        "application/json",
        &serde_json::json!({ "outcome": outcome, "line": line }).to_string(),
    )
}

/// What the page showed when the user decided.
fn seen_note(form: &HashMap<String, String>) -> Result<SeenNote, String> {
    Ok(SeenNote {
        version: required_form(form, "version")?
            .parse()
            .map_err(|_| "version must be a number".to_string())?,
        texts_hash: required_form(form, "texts_hash")?,
    })
}

/// A refusal in the words of the form the user filled in, and the field it is
/// about when there is one.
fn refusal_for_user(refusal: &NoteRefusal) -> (String, Option<&str>) {
    let name = |field: &str| match field.strip_suffix(" hands_on") {
        Some(step) => format!("What {step} hands on"),
        None => {
            let named = if field.starts_with("step") || field.starts_with("open question") {
                field.to_string()
            } else {
                format!("the {field}")
            };
            named[..1].to_uppercase() + &named[1..]
        }
    };
    match refusal {
        NoteRefusal::Secret => (
            "One of the texts holds a credential. Damaian does not store credentials.".into(),
            None,
        ),
        NoteRefusal::InstructionShaped { field } => (
            format!(
                "{} reads like an instruction to an assistant. Say what the code does instead.",
                name(field)
            ),
            Some(field),
        ),
        NoteRefusal::TooLong { field, limit } if field == "open questions" => (
            format!("There can be at most {limit} open questions."),
            Some(field),
        ),
        NoteRefusal::TooLong { field, limit } => (
            format!(
                "{} is too long. It can have at most {limit} characters.",
                name(field)
            ),
            Some(field),
        ),
        NoteRefusal::Empty { field } => (format!("{} is empty.", name(field)), Some(field)),
        NoteRefusal::StepCount => ("Steps cannot be added or removed here.".into(), None),
        NoteRefusal::RepositoryFull { .. } => (format!("{refusal}"), None),
    }
}

fn write_code_note_change(
    stream: &mut dyn Write,
    request: &Request,
    change: CodeNoteChange,
) -> Result<(), String> {
    let body = match &change {
        CodeNoteChange::Done => serde_json::json!({ "outcome": "done" }),
        CodeNoteChange::ChangedSince => serde_json::json!({ "outcome": "changed_since" }),
        CodeNoteChange::Gone => {
            serde_json::json!({ "outcome": "gone", "message": NOTE_NOT_AVAILABLE })
        }
        CodeNoteChange::Refused(refusal) => {
            let (message, field) = refusal_for_user(refusal);
            serde_json::json!({ "outcome": "refused", "message": message, "field": field })
        }
    };
    write_response(stream, request, 200, "application/json", &body.to_string())
}

/// `POST /api/code-notes/edit`: the user's texts for one note, as JSON in
/// `texts`. The form has no field for a place, a date or the hash.
pub(crate) fn handle_code_note_edit(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let repo = required_form(&form, "repo")?;
    let note_id = required_form(&form, "note_id")?;
    let seen = seen_note(&form)?;
    let texts: NoteTexts = serde_json::from_str(&required_form(&form, "texts")?)
        .map_err(|_| "texts must hold the texts of a note".to_string())?;
    let change = engine_for_repo(&repo)?
        .chat_orchestrator
        .edit_code_note(Path::new(&repo), &note_id, &seen, texts)
        .map_err(|error| error.to_string())?;
    write_code_note_change(stream, request, change)
}

/// `POST /api/code-notes/delete`: one note, as the page showed it.
pub(crate) fn handle_code_note_delete(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let repo = required_form(&form, "repo")?;
    let note_id = required_form(&form, "note_id")?;
    let seen = seen_note(&form)?;
    let change = engine_for_repo(&repo)?
        .chat_orchestrator
        .delete_code_note(Path::new(&repo), &note_id, &seen)
        .map_err(|error| error.to_string())?;
    write_code_note_change(stream, request, change)
}

/// `POST /api/code-notes/delete-all`: the notes that the question counted. The
/// token comes with the page, so another set of notes is never deleted.
pub(crate) fn handle_code_note_delete_all(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let repo = required_form(&form, "repo")?;
    let token = required_form(&form, "token")?;
    let deleted = engine_for_repo(&repo)?
        .chat_orchestrator
        .delete_all_code_notes(Path::new(&repo), &token)
        .map_err(|error| error.to_string())?;
    let body = match deleted {
        Some(deleted) => serde_json::json!({ "outcome": "done", "deleted": deleted }),
        None => serde_json::json!({ "outcome": "changed_since" }),
    };
    write_response(stream, request, 200, "application/json", &body.to_string())
}

/// `POST /api/code-notes/reveal`: Finder, at a file the page lists as
/// unreadable. `show` is injected so tests can see the path without a window.
pub(crate) fn reveal_code_note_for_form(
    form: &HashMap<String, String>,
    show: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    let file = required_form(form, "file")?;
    let path = default_engine()?
        .chat_orchestrator
        .unreadable_code_note(&file)
        .map_err(|error| error.to_string())?;
    show(&path)
}

pub(crate) fn handle_code_note_reveal(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    reveal_code_note_for_form(&parse_form(&request.body), select_in_finder)?;
    write_response(stream, request, 200, "application/json", "{\"ok\":true}")
}

/// The three switches as they count for this project, and which configuration
/// decides each when that is not the user's own.
fn memory_switches(
    repo: &str,
) -> Result<(serde_json::Value, serde_json::Value, serde_json::Value), String> {
    let (config, report) = config_and_report_for_repo(repo)?;
    let switch = |key: &str, on: bool| {
        let decided = report.applied.iter().rfind(|applied| applied.key == key);
        let set_by = decided.and_then(|applied| match applied.scope {
            ConfigScope::User => None,
            ConfigScope::Repository => Some("repository"),
            ConfigScope::Admin => Some("admin"),
            ConfigScope::Profile => Some("profile"),
        });
        serde_json::json!({ "on": on, "setBy": set_by })
    };
    Ok((
        switch("code_memory_enabled", config.code_memory_enabled),
        switch("working_memory_enabled", config.working_memory_enabled),
        switch(
            "working_memory_all_projects_enabled",
            config.working_memory_all_projects_enabled,
        ),
    ))
}

fn entry_source(entry: &MemoryEntry) -> String {
    match &entry.provenance {
        MemoryProvenance::UserRequest { .. } => "You asked for it".to_string(),
        MemoryProvenance::SuggestedAndConfirmed { .. } => {
            "Damaian suggested it and you confirmed it".to_string()
        }
        MemoryProvenance::RepositoryEvidence { paths } => {
            let files: Vec<&str> = paths.iter().map(|path| path.path.as_str()).collect();
            let changed = if entry.verification == Verification::EvidenceStale {
                ", which has changed since"
            } else {
                ""
            };
            format!(
                "Damaian read it in {}{changed}, and you confirmed it",
                files.join(", ")
            )
        }
    }
}

/// The sentences that count in this project: its own, the user's when that scope
/// is on, and those of the open conversation. Another conversation's stay there.
fn memory_entries(
    engine: &WorkspaceEngine,
    repo: &str,
    session_id: Option<&str>,
) -> Result<Vec<serde_json::Value>, String> {
    let identity = ProjectIdentity::resolve_for_root(Path::new(repo), &engine.git)
        .map_err(|error| error.to_string())?;
    let mut targets = vec![MemoryTarget::Project(&identity), MemoryTarget::User];
    targets.extend(session_id.map(MemoryTarget::Session));
    let mut listed = Vec::new();
    for target in targets {
        let entries = engine
            .memory_store
            .current_entries(target)
            .map_err(|error| error.to_string())?;
        listed.extend(entries.iter().map(|entry| {
            serde_json::json!({
                "id": entry.id,
                "scope": entry.scope.as_str(),
                "statement": entry.statement,
                "source": entry_source(entry),
                "updatedAtMs": entry.updated_at_ms,
            })
        }));
    }
    Ok(listed)
}

/// `GET /api/memory?repo=&session_id=`: Settings › Memory. One half that cannot
/// be read says why and does not take the other with it.
pub(crate) fn handle_memory_page(stream: &mut dyn Write, request: &Request) -> Result<(), String> {
    let repo = request.param("repo").unwrap_or_default();
    let (code_switch, working_switch, all_projects_switch) = memory_switches(&repo)?;
    let mut body = serde_json::json!({
        "switch": code_switch,
        "workingSwitch": working_switch,
        "allProjectsSwitch": all_projects_switch,
    });
    if !repo.is_empty() {
        let engine = engine_for_repo(&repo)?;
        let session_id = request
            .param("session_id")
            .filter(|id| !id.is_empty())
            .filter(|id| require_session_in_repository(&engine, id, &repo).is_ok());
        let code: Result<CodeMemoryPage, String> = engine
            .chat_orchestrator
            .code_memory_page(Path::new(&repo))
            .map_err(|error| error.to_string());
        match code {
            Ok(page) => body["code"] = serde_json::json!(page),
            Err(error) => body["codeError"] = error.into(),
        }
        match engine
            .chat_orchestrator
            .working_memory_page(Path::new(&repo))
            .map_err(|error| error.to_string())
        {
            Ok(page) => body["working"] = serde_json::json!(page),
            Err(error) => body["workingError"] = error.into(),
        }
        match memory_entries(&engine, &repo, session_id.as_deref()) {
            Ok(entries) => body["entries"] = entries.into(),
            Err(error) => body["entriesError"] = error.into(),
        }
        body["userScopeEnabled"] = engine.config.memory_user_scope_enabled.into();
    }
    write_response(stream, request, 200, "application/json", &body.to_string())
}

/// Runs `change` on the store that `scope` names. The project is worked out from
/// the repository, so an id of another project is not found.
fn change_memory_entry(
    request: &Request,
    change: impl FnOnce(
        &WorkspaceEngine,
        &Path,
        MemoryTarget<'_>,
        &str,
        &HashMap<String, String>,
    ) -> Result<(), String>,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let repo = required_form(&form, "repo")?;
    let id = required_form(&form, "id")?;
    let scope = parse_memory_scope(&required_form(&form, "scope")?)?;
    let engine = engine_for_repo(&repo)?;
    let root = Path::new(&repo);
    match scope {
        MemoryScope::Project => {
            let identity = ProjectIdentity::resolve_for_root(root, &engine.git)
                .map_err(|error| error.to_string())?;
            change(&engine, root, MemoryTarget::Project(&identity), &id, &form)
        }
        MemoryScope::User => change(&engine, root, MemoryTarget::User, &id, &form),
        MemoryScope::Session => {
            let session_id = required_form(&form, "session_id")?;
            require_session_in_repository(&engine, &session_id, &repo)?;
            change(
                &engine,
                root,
                MemoryTarget::Session(&session_id),
                &id,
                &form,
            )
        }
    }
}

/// `POST /api/memory/edit`: the user's new words for a sentence they confirmed.
pub(crate) fn handle_memory_entry_edit(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    change_memory_entry(request, |engine, root, target, id, form| {
        engine
            .memory_store
            .edit_statement(root, target, id, &required_form(form, "statement")?)
            .map(drop)
            .map_err(|error| error.to_string())
    })?;
    write_response(stream, request, 200, "application/json", "{\"ok\":true}")
}

/// `POST /api/memory/delete`: one sentence.
pub(crate) fn handle_memory_entry_delete(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    change_memory_entry(request, |engine, _, target, id, _| {
        engine
            .memory_store
            .mark_state(target, id, MemoryState::Deleted)
            .map(drop)
            .map_err(|error| error.to_string())
    })?;
    write_response(stream, request, 200, "application/json", "{\"ok\":true}")
}
