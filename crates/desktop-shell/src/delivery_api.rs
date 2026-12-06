//! Delivery routes (spec 37): the status the header reads, the push and
//! pull-request preparations, and their two typed approvals.
//!
//! The approvals are separate routes with separate values, `approval=push` and
//! `approval=pull_request`, and each route accepts only its own: a granted push
//! never reaches the pull-request apply, and the reverse. Each apply takes the
//! prepared `ExternalWrite` back as JSON and the engine compares it with the
//! durable record, so a route can only perform the act the user reviewed. No
//! question answer, command approval or session approval reaches either one
//! (decision D5).
//!
//! No token passes through here. The MCP token stays a reference the shell's
//! Keychain/environment resolver turns into a header inside the engine; `gh`
//! and Git use their own credentials.

use super::*;
use workspace_engine::{
    DeliveryEngine, DeliveryError, ExternalWrite, PullRequestInputs, PullRequestProposalOutcome,
    PullRequestRequest, RemoteAccess,
};

/// The engine's delivery half, with the `gh` it runs. A test names a fake for
/// its own repository ([`set_test_gh_program`]); every other test gets a path
/// that does not exist, so no shell test can reach the real `gh` by accident.
pub(crate) fn delivery_engine(engine: &WorkspaceEngine, root: &str) -> DeliveryEngine {
    #[cfg(test)]
    {
        engine
            .delivery
            .clone()
            .with_gh_program(test_gh_program(root))
    }
    #[cfg(not(test))]
    {
        let _ = root;
        engine.delivery.clone()
    }
}

#[cfg(test)]
static TEST_GH_PROGRAMS: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

/// Runs `program` as `gh` for deliveries in the repository at `root`. Keyed by
/// repository so parallel tests never see each other's fake.
#[cfg(test)]
pub(crate) fn set_test_gh_program(root: &str, program: &str) {
    TEST_GH_PROGRAMS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap()
        .insert(root.to_string(), program.to_string());
}

#[cfg(test)]
fn test_gh_program(root: &str) -> String {
    TEST_GH_PROGRAMS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap()
        .get(root)
        .cloned()
        .unwrap_or_else(|| "/nonexistent/damaian-test-gh".to_string())
}

/// The MCP token lookup the engine's transports use: the shell's Keychain and
/// environment resolver. The value goes into a request header and nowhere
/// else.
fn mcp_tokens(reference: &str) -> Option<String> {
    resolve_mcp_token(reference)
}

fn delivery_error_body(code: &str, message: &str) -> String {
    format!(
        "{{\"error\":\"{}\",\"code\":\"{}\",\"message\":\"{}\"}}",
        escape_json(message),
        escape_json(code),
        escape_json(message),
    )
}

/// A refused apply is a 409 with its stable code; an apply that ran and
/// failed (a rejected push, a failed transport call) is a 502 with the
/// redacted reason, because the remote, not the request, said no.
fn delivery_apply_error_response(error: &DeliveryError, failed_code: &str) -> (u16, String) {
    match error {
        DeliveryError::Refused { code, message } => (409, delivery_error_body(code, message)),
        DeliveryError::Engine(message) => (502, delivery_error_body(failed_code, message)),
    }
}

fn bad_request(
    stream: &mut dyn Write,
    request: &Request,
    code: &str,
    message: &str,
) -> Result<(), String> {
    write_response(
        stream,
        request,
        400,
        "application/json",
        &delivery_error_body(code, message),
    )
}

/// The record named by an apply must belong to this folder and this session.
/// `None` when it does; otherwise the response was written.
fn check_record_owner(
    stream: &mut dyn Write,
    request: &Request,
    delivery: &DeliveryEngine,
    prepare_id: &str,
    repo: &str,
    session_id: &str,
) -> Result<Option<()>, String> {
    match delivery.load_record(prepare_id) {
        Ok(record) if record.repository_root == repo && record.session_id == session_id => {
            Ok(Some(()))
        }
        Ok(record) if record.repository_root != repo => bad_request(
            stream,
            request,
            "delivery_repository_mismatch",
            "That preparation belongs to a different folder. Nothing ran.",
        )
        .map(|()| None),
        Ok(_) => bad_request(
            stream,
            request,
            "delivery_session_mismatch",
            "That preparation belongs to a different session. Nothing ran.",
        )
        .map(|()| None),
        Err(error) => bad_request(
            stream,
            request,
            "delivery_unknown_preparation",
            &format!("That preparation could not be read: {error}. Nothing ran."),
        )
        .map(|()| None),
    }
}

/// The approved act, sent back as JSON. Unreadable is a 400: nothing ran.
fn parse_write(
    stream: &mut dyn Write,
    request: &Request,
    form: &HashMap<String, String>,
) -> Result<Option<ExternalWrite>, String> {
    let write = required_form(form, "write")?;
    match serde_json::from_str::<ExternalWrite>(&write) {
        Ok(write) => Ok(Some(write)),
        Err(_) => bad_request(
            stream,
            request,
            "delivery_write_invalid",
            "The approved act is not readable. Nothing ran.",
        )
        .map(|()| None),
    }
}

/// `GET /api/delivery-status?repo&session`: the branch, its base and how far
/// ahead of it the branch is, the transport and why, an open pull request for
/// the same head and base, and whether *Create PR* may start. A read: no
/// record, no audit event of its own, nothing on the remote changes.
pub(crate) fn handle_delivery_status(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let repo = required_param(request, "repo")?;
    let session_id = required_param(request, "session")?;
    let engine = engine_for_repo(&repo)?;
    let delivery = delivery_engine(&engine, &repo);
    let cancel = CancelToken::new();
    let access = RemoteAccess {
        tokens: &mcp_tokens,
        cancel: &cancel,
    };
    match delivery.delivery_status(&repo, &session_id, access) {
        Ok(status) => {
            let body = serde_json::to_string(&status).map_err(|error| error.to_string())?;
            write_response(stream, request, 200, "application/json", &body)
        }
        Err(error) => write_response(
            stream,
            request,
            500,
            "application/json",
            &delivery_error_body("delivery_engine_error", &error.to_string()),
        ),
    }
}

/// `POST /api/push-preparation`: a prepared push, with the protected-head
/// check (`prepare_push_checked`). A remote that already has the commit is a
/// 200 with `alreadyPushed`: its record is what a pull request names. Any
/// other refusal is a 409 with the preparation that explains it, as spec 36
/// does.
pub(crate) fn handle_push_preparation(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let repo = required_form(&form, "repo")?;
    let session_id = required_form(&form, "session_id")?;
    let base = form
        .get("base")
        .map(|value| value.trim())
        .filter(|value| !value.is_empty());
    let engine = engine_for_repo(&repo)?;
    let delivery = delivery_engine(&engine, &repo);
    let cancel = CancelToken::new();
    let access = RemoteAccess {
        tokens: &mcp_tokens,
        cancel: &cancel,
    };
    let preparation = match delivery.prepare_push_checked(&repo, &session_id, base, access) {
        Ok(preparation) => preparation,
        Err(error) => {
            return write_response(
                stream,
                request,
                500,
                "application/json",
                &delivery_error_body("delivery_engine_error", &error.to_string()),
            );
        }
    };
    let json = serde_json::to_string(&preparation).map_err(|error| error.to_string())?;
    if preparation.can_apply || preparation.already_pushed {
        return write_response(stream, request, 200, "application/json", &json);
    }
    let code = preparation
        .refusal_code
        .clone()
        .unwrap_or_else(|| "push_refused".to_string());
    let message = preparation
        .refusal
        .clone()
        .unwrap_or_else(|| "The push was refused.".to_string());
    let body = format!(
        "{{\"error\":\"{}\",\"code\":\"{}\",\"message\":\"{}\",\"preparation\":{json}}}",
        escape_json(&message),
        escape_json(&code),
        escape_json(&message),
    );
    write_response(stream, request, 409, "application/json", &body)
}

/// `POST /api/push`: the push approval. `approval=push` is its own value; a
/// pull-request approval, a question answer or a command approval never
/// satisfies it. The prepared `PushBranch` comes back as `write` and must
/// equal the record's.
pub(crate) fn handle_push(stream: &mut dyn Write, request: &Request) -> Result<(), String> {
    let form = parse_form(&request.body);
    if form.get("approval").map(String::as_str) != Some("push") {
        return bad_request(
            stream,
            request,
            "approval_required",
            "A push needs its own approval (approval=push). Nothing ran.",
        );
    }
    let repo = required_form(&form, "repo")?;
    let session_id = required_form(&form, "session_id")?;
    let prepare_id = required_form(&form, "prepare_id")?;
    let Some(write) = parse_write(stream, request, &form)? else {
        return Ok(());
    };
    let engine = engine_for_repo(&repo)?;
    let delivery = delivery_engine(&engine, &repo);
    if check_record_owner(stream, request, &delivery, &prepare_id, &repo, &session_id)?.is_none() {
        return Ok(());
    }
    match delivery.push(&prepare_id, &write, "desktop_user", &CancelToken::new()) {
        Ok(outcome) => {
            let body = serde_json::to_string(&outcome).map_err(|error| error.to_string())?;
            write_response(stream, request, 200, "application/json", &body)
        }
        Err(error) => {
            let (status, body) = delivery_apply_error_response(&error, "push_failed");
            write_response(stream, request, status, "application/json", &body)
        }
    }
}

/// `POST /api/pull-request-preparation`: a prepared pull request from a
/// finished push. `prepared`, `existing` (an open one is shown instead) and
/// `needs_base` (the base is asked for) are 200s the dialog branches on by
/// `status`; `refused` is a 409 with the preparation.
///
/// The title and summary are drafted by one model call with the chat's model
/// selection, like the commit message; without a key the engine's fallback
/// answers and the draft says so. A `title` or `summary` field is the
/// caller's text and replaces the drafting call.
pub(crate) fn handle_pull_request_preparation(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let repo = required_form(&form, "repo")?;
    let session_id = required_form(&form, "session_id")?;
    let push_id = required_form(&form, "push_id")?;
    let optional = |name: &str| {
        form.get(name)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let inputs = PullRequestInputs {
        base: optional("base"),
        title: optional("title"),
        summary: optional("summary"),
        issues: form.get("issues").cloned().unwrap_or_default(),
        draft: form.get("draft").map(String::as_str) == Some("true"),
    };
    let (config, report) = config_for_repo_with_model_options(&repo, &form)?;
    let engine = WorkspaceEngine::new_with_report(config, &report);
    let delivery = delivery_engine(&engine, &repo);
    if check_record_owner(stream, request, &delivery, &push_id, &repo, &session_id)?.is_none() {
        return Ok(());
    }
    // A caller's title or summary means the engine makes no drafting call, so
    // no adapter (and no key lookup) is built for it.
    let mut adapter = if inputs.title.is_none() && inputs.summary.is_none() {
        chat_model_adapter(&engine.config, || {
            resolve_shell_model_api_key(&engine.config)
        })
        .ok()
    } else {
        None
    };
    let cancel = CancelToken::new();
    let access = RemoteAccess {
        tokens: &mcp_tokens,
        cancel: &cancel,
    };
    let prepared = delivery.prepare_pull_request(
        &repo,
        &session_id,
        &push_id,
        &inputs,
        adapter
            .as_mut()
            .map(|adapter| adapter.as_mut() as &mut dyn ModelAdapter),
        access,
    );
    let preparation = match prepared {
        Ok(preparation) => preparation,
        Err(error) => {
            return write_response(
                stream,
                request,
                500,
                "application/json",
                &delivery_error_body("delivery_engine_error", &error.to_string()),
            );
        }
    };
    let json = serde_json::to_string(&preparation).map_err(|error| error.to_string())?;
    if preparation.status != "refused" {
        return write_response(stream, request, 200, "application/json", &json);
    }
    let code = preparation
        .refusal_code
        .clone()
        .unwrap_or_else(|| "pull_request_refused".to_string());
    let message = preparation
        .refusal
        .clone()
        .unwrap_or_else(|| "The pull request was refused.".to_string());
    let body = format!(
        "{{\"error\":\"{}\",\"code\":\"{}\",\"message\":\"{}\",\"preparation\":{json}}}",
        escape_json(&message),
        escape_json(&code),
        escape_json(&message),
    );
    write_response(stream, request, 409, "application/json", &body)
}

/// `POST /api/pull-request`: the publication approval. `approval=pull_request`
/// is its own value; a push approval never satisfies it. The prepared
/// `CreatePullRequest` comes back as `write` (its transport, repository,
/// base, head and head commit must be the record's) beside the text the user
/// approved: `title`, `body` and `draft`, which may be edited, and
/// `allow_secrets` when the user ticked the override.
pub(crate) fn handle_pull_request(stream: &mut dyn Write, request: &Request) -> Result<(), String> {
    let form = parse_form(&request.body);
    if form.get("approval").map(String::as_str) != Some("pull_request") {
        return bad_request(
            stream,
            request,
            "approval_required",
            "Creating a pull request needs its own approval (approval=pull_request). Nothing \
             was sent.",
        );
    }
    let repo = required_form(&form, "repo")?;
    let session_id = required_form(&form, "session_id")?;
    let prepare_id = required_form(&form, "prepare_id")?;
    let title = required_form(&form, "title")?;
    let body = form.get("body").cloned().unwrap_or_default();
    let Some(write) = parse_write(stream, request, &form)? else {
        return Ok(());
    };
    let engine = engine_for_repo(&repo)?;
    let delivery = delivery_engine(&engine, &repo);
    if check_record_owner(stream, request, &delivery, &prepare_id, &repo, &session_id)?.is_none() {
        return Ok(());
    }
    let cancel = CancelToken::new();
    let access = RemoteAccess {
        tokens: &mcp_tokens,
        cancel: &cancel,
    };
    let outcome = delivery.create_pull_request(
        &PullRequestRequest {
            prepare_id,
            approved: write,
            title,
            body,
            draft: form.get("draft").map(String::as_str) == Some("true"),
            allow_secrets: form.get("allow_secrets").map(String::as_str) == Some("true"),
            approved_by: "desktop_user".to_string(),
        },
        access,
    );
    match outcome {
        Ok(outcome) => {
            let body = serde_json::to_string(&outcome).map_err(|error| error.to_string())?;
            write_response(stream, request, 200, "application/json", &body)
        }
        Err(error) => {
            let (status, body) = delivery_apply_error_response(&error, "pull_request_failed");
            write_response(stream, request, status, "application/json", &body)
        }
    }
}

/// Closes the model's pull-request card (spec 37 D15). It authorises
/// nothing: the push and the publication went, or did not go, through their
/// own routes above. `outcome=created` names the pull-request record the
/// dialog created, which the engine checks; `outcome=closed` is every other
/// way the card is closed. The task leaves its pending state and the outcome
/// is written into the session for the next turn.
pub(crate) fn handle_pull_request_proposal_settled(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let repo = required_form(&form, "repo")?;
    let session_id = required_form(&form, "session_id")?;
    let task_id = required_form(&form, "task_id")?;
    let proposal_id = required_form(&form, "proposal_id")?;
    let outcome = match form.get("outcome").map(String::as_str) {
        Some("created") => PullRequestProposalOutcome::Created {
            pull_request_id: required_form(&form, "pull_request_id")?,
        },
        Some("closed") => PullRequestProposalOutcome::Closed,
        _ => {
            return bad_request(
                stream,
                request,
                "outcome_required",
                "Say how the pull-request card was closed (outcome=created or outcome=closed).",
            );
        }
    };
    let engine = engine_for_repo(&repo)?;
    match engine.chat_orchestrator.settle_pull_request_proposal(
        &session_id,
        &task_id,
        &proposal_id,
        outcome,
    ) {
        Ok(task) => write_response(
            stream,
            request,
            200,
            "application/json",
            &format!(
                "{{\"sessionId\":\"{}\",\"taskId\":\"{}\",\"taskStatus\":\"{}\"}}",
                escape_json(&session_id),
                escape_json(&task_id),
                task.status.as_str()
            ),
        ),
        Err(error) => write_response(
            stream,
            request,
            409,
            "application/json",
            &delivery_error_body("pull_request_proposal_refused", &error.to_string()),
        ),
    }
}

/// A recovery inspection of an interrupted push or pull-request creation
/// (proposal §5.5). Never writes to the remote: a push is compared with
/// `git ls-remote`; a pull request is searched for through its recorded
/// transport, which may adopt the one it finds or mark the record
/// `not_created` so the old approval is dead.
pub(crate) fn inspect_delivery(
    engine: &WorkspaceEngine,
    action: &str,
    prepare_id: &str,
) -> Result<String, String> {
    let record = engine
        .delivery
        .load_record(prepare_id)
        .map_err(|error| error.to_string())?;
    let delivery = delivery_engine(engine, &record.repository_root);
    match action {
        workspace_engine::GIT_PUSH_ACTION => delivery
            .inspect_push(prepare_id)
            .map_err(|error| error.to_string())
            .and_then(|inspection| {
                serde_json::to_string(&inspection).map_err(|error| error.to_string())
            }),
        workspace_engine::PULL_REQUEST_CREATE_ACTION => {
            let cancel = CancelToken::new();
            let access = RemoteAccess {
                tokens: &mcp_tokens,
                cancel: &cancel,
            };
            delivery
                .inspect_pull_request(prepare_id, access)
                .map_err(|error| error.to_string())
                .and_then(|inspection| {
                    serde_json::to_string(&inspection).map_err(|error| error.to_string())
                })
        }
        other => Err(format!("{other} has no delivery inspection")),
    }
}
