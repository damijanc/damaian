//! What a task changed without a review, its review and its **Undo** (spec 128
//! requirements 15 to 19).

use super::*;
use serde_json::json;
use std::io::Write;

/// `{"tasks":[…]}`, the newest first. Reads only, so it answers while the
/// session works.
pub(crate) fn handle_task_changes(stream: &mut dyn Write, request: &Request) -> Result<(), String> {
    let repo = required_param(request, "repo")?;
    let session_id = required_param(request, "session_id")?;
    let engine = engine_for_repo(&repo)?;
    session_in_repository(&engine, &repo, &session_id)?;
    let tasks = engine
        .checkpoint_store
        .session_task_changes(&repo, &session_id)
        .map_err(|error| error.to_string())?;
    respond(stream, request, &json!({ "tasks": tasks }))
}

/// Every file of the task against its state before it, with credentials taken
/// out.
pub(crate) fn handle_task_review(stream: &mut dyn Write, request: &Request) -> Result<(), String> {
    let repo = required_param(request, "repo")?;
    let session_id = required_param(request, "session_id")?;
    let task_id = required_param(request, "task_id")?;
    let engine = engine_for_repo(&repo)?;
    session_in_repository(&engine, &repo, &session_id)?;
    let scanner = workspace_engine::SecretScanner::new(engine.config.secret_patterns.clone());
    let (changes, files) = engine
        .checkpoint_store
        .review_task_changes(&repo, &session_id, &task_id, &scanner)
        .map_err(|error| error.to_string())?;
    let mut body = json!(changes);
    body["files"] = files
        .iter()
        .map(|file| {
            let mut entry = json!(file.change);
            if let Some(diff) = &file.diff {
                entry["diff"] = json!(diff.text);
                entry["hunks"] = json!(diff.hunks);
            }
            entry
        })
        .collect();
    respond(stream, request, &body)
}

/// Records that the user has the review open, for the label of the commit
/// draft.
pub(crate) fn handle_task_reviewed(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let repo = required_form(&form, "repo")?;
    let session_id = required_form(&form, "session_id")?;
    let task_id = required_form(&form, "task_id")?;
    let engine = engine_for_repo(&repo)?;
    session_in_repository(&engine, &repo, &session_id)?;
    engine
        .checkpoint_store
        .mark_task_changes_reviewed(&repo, &session_id, &task_id)
        .map_err(|error| error.to_string())?;
    respond(stream, request, &json!({}))
}

/// Takes the whole task back, or the one file in `path`.
pub(crate) fn handle_task_undo(stream: &mut dyn Write, request: &Request) -> Result<(), String> {
    let form = parse_form(&request.body);
    let repo = required_form(&form, "repo")?;
    let session_id = required_form(&form, "session_id")?;
    let task_id = required_form(&form, "task_id")?;
    let path = form.get("path").filter(|path| !path.is_empty());
    let engine = engine_for_repo(&repo)?;
    session_in_repository(&engine, &repo, &session_id)?;
    let undo = engine
        .checkpoint_store
        .undo_task_changes(
            &repo,
            &session_id,
            &task_id,
            path.map(String::as_str),
            "desktop_user",
        )
        .map_err(|error| error.to_string())?;
    respond(stream, request, &json!(undo))
}

fn respond(
    stream: &mut dyn Write,
    request: &Request,
    body: &serde_json::Value,
) -> Result<(), String> {
    write_response(stream, request, 200, "application/json", &body.to_string())
}
