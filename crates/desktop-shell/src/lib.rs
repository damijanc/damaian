use std::collections::{BTreeMap, HashMap};
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use workspace_engine::chat::{
    AgentTerminalReadProposal, TerminalCommand, TerminalReadDecision, TerminalReadEvent,
    TerminalSnapshot, TerminalUnavailable,
};
use workspace_engine::finding::{FindingStatus, RepairRequest};
use workspace_engine::hooks::{
    HookReviewDecision, list_hooks, review_hook, set_hook_enabled, test_run,
};
use workspace_engine::{
    AgentCheckBatch, AgentContextReview, AgentFallbackProposal, AgentFetchProposal,
    AgentPlanProposal, AgentPullRequestProposal, AgentQuestionProposal, AgentRoundBudgetProposal,
    BranchError, CURRENT_DATA_SCHEMA_VERSION, CancelToken, ChatMessage, ChatTurnOptions,
    ChatTurnResult, ClientError, CodeNoteChoice, CodeNoteEvent, CodeNoteEventKind, CodeNoteLine,
    CodeNoteUndo, CommitError, Config, ContextDecision, ContextManifest, CostEstimate,
    CurlModelTransport, DataSchemaOutcome, EffectivePolicy, ExportFormat, FetchDecision,
    GeneratedSecretWarning, GitMutation, HookActivation, HookEvent, LanguageServerStatus,
    LineRange, McpClient, McpServerConfig, McpTokenResolver, McpTransport, MemoryRecallRef,
    MemoryScope, MessageThinking, ModelAdapter, ModelMessage, ModelRequest, ModelRun, OriginFilter,
    PausedTurns, PlanRevisionCheck, PlanRevisionStep, PlannedCheck, ProcessRegistry, ProfileId,
    ProjectIdentity, ProposedFilePatch, QuestionState, RepositoryConfigReport,
    ResumeDecisionOptions, RoundBudgetDecision, SearchOptions, Session, SessionMode, SessionStore,
    StepStatus, SymbolRef, Task, TaskExecutionBudget, TaskPlan, TaskUsage, TokenUsage, TurnNotes,
    TurnPhase, TurnProgress, TurnSink, UserConfirmation, VerificationEvent, VerificationOutcome,
    VerificationReport, WebDiagnosticCall, WebDiagnosticKind, WebDiagnosticRecord,
    WebDiagnosticReport, WebDiagnosticsRunner, WebDiagnosticsRunnerHandle, WorkerReturn,
    WorkingMemoryLine, WorkspaceEngine, allow_always_eligible, builtin_context_window,
    builtin_token_defaults, command_approval_prompt, custom_profile_ids, ensure_data_dir_schema,
    export_profile, fold_verification, import_profile, normalize_mcp_server_id,
    normalize_model_provider, normalize_model_reasoning_level, normalize_planned_check_directory,
    parse_hunk_selection, parse_mcp_transport, patch_diff_text, profile_import_base,
    repository_id_for_root, review_profile_import, review_profile_rejections, select_profile,
};

mod host;
mod keychain;
mod lanes;
mod recovery;
mod routes;
mod session_host;
mod session_hosts;
pub mod terminal;
pub mod terminal_marks;
pub mod terminal_page;
pub mod terminal_recent;
pub mod terminal_runs;
mod worker;
pub mod workers;

pub use session_host::{SESSION_HOST_FLAG, run_session_host_from_args};
pub use session_hosts::{enable_session_hosts, session_host_pid};
pub use worker::{WORKER_FLAG, run_worker_from_args, worker_socket_path};
pub use workers::shutdown_all_workers;

/// For the desktop app's `RunEvent::Exit`: ends every host this process
/// started, workers and session hosts alike (spec 110 D1a, D6). A no-op when
/// none was.
pub fn shutdown_all_hosts() {
    session_hosts::shutdown_all_session_hosts();
    shutdown_all_workers();
}

mod browser_diagnostics;
use browser_diagnostics::*;
mod config_api;
pub use config_api::enable_chat_commands;
use config_api::*;
mod delivery_api;
use delivery_api::*;
mod desktop_api;
pub use desktop_api::*;
mod edit_api;
use edit_api::*;
mod git_api;
use git_api::*;
mod http;
use http::*;
mod image_api;
use image_api::*;
mod json;
use json::*;
mod mcp_health_api;
use mcp_health_api::*;
mod memory_api;
use memory_api::*;
mod provider_test_api;
use provider_test_api::*;
mod repository_api;
use repository_api::*;
mod task_changes_api;
use task_changes_api::*;
mod session_api;
use session_api::*;
mod skill_api;
use skill_api::*;
mod turn_api;
pub use turn_api::*;
mod turn_events;
use turn_events::*;

const INDEX_HTML: &str = include_str!("../static/index.html");
const STYLE_CSS: &str = include_str!("../static/style.css");
const APP_JS: &str = include_str!("../static/app.js");
const XTERM_JS: &str = include_str!("../static/xterm.js");
const XTERM_CSS: &str = include_str!("../static/xterm.css");
const XTERM_ADDON_FIT_JS: &str = include_str!("../static/xterm-addon-fit.js");
// `style-src` allows 'unsafe-inline' because xterm.js's DOM renderer injects a
// <style> element to colour the cursor and size cells; without it the cursor is
// invisible. `script-src` stays strict ('self' only).
const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; connect-src 'self' ipc: http://ipc.localhost; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; script-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'";
static MODEL_API_KEY_CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

pub fn run_from_env() -> Result<(), String> {
    run_server(ShellOptions::from_args(env::args().skip(1).collect()))
}

pub fn run_server(options: ShellOptions) -> Result<(), String> {
    run_server_with_ready(options, |_| {})
}

/// The stack a request or a turn gets, matching the main thread's 8 MiB.
///
/// The standalone shell serves requests on its main thread, but the desktop
/// app serves them on a spawned thread and every turn runs on one, and a
/// spawned thread defaults to 2 MiB. `handle_connection`'s debug-build frame
/// once reached that by itself; moving route bodies into `handle_*` functions
/// brought it back under, and this keeps the margin rather than relying on
/// every future route staying small.
pub const SHELL_THREAD_STACK_BYTES: usize = 8 * 1024 * 1024;

/// Spawns a thread with [`SHELL_THREAD_STACK_BYTES`]. Use it for anything that
/// runs `handle_connection` or a turn, so a host never gets less stack than the
/// standalone shell's main thread.
pub fn spawn_with_shell_stack<F, T>(
    name: &str,
    work: F,
) -> std::io::Result<std::thread::JoinHandle<T>>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    std::thread::Builder::new()
        .name(name.to_string())
        .stack_size(SHELL_THREAD_STACK_BYTES)
        .spawn(work)
}

/// Resolves the effective data directory and brings its schema marker up to
/// this build's version, or refuses. Called before the shell serves anything,
/// so a directory this build cannot read produces a startup error instead of an
/// empty UI. See `docs/specs/15_install_and_update_verification.md` §5.2.
pub fn verify_data_dir_schema() -> Result<(), String> {
    let config = Config::load_for_repository(None).map_err(|error| error.to_string())?;
    verify_data_dir_schema_at(&config.data_dir)
}

fn verify_data_dir_schema_at(data_dir: &Path) -> Result<(), String> {
    match ensure_data_dir_schema(data_dir).map_err(|error| error.to_string())? {
        DataSchemaOutcome::Adopted => println!(
            "Data directory {} adopted at schema version {CURRENT_DATA_SCHEMA_VERSION}",
            data_dir.display()
        ),
        DataSchemaOutcome::Upgraded { from } => println!(
            "Data directory {} migrated from schema version {from} to {CURRENT_DATA_SCHEMA_VERSION}",
            data_dir.display()
        ),
        DataSchemaOutcome::Initialized | DataSchemaOutcome::Current => {}
    }
    Ok(())
}

/// Kills what a crashed instance left running, per
/// `docs/specs/46_process_registry_and_orphan_sweep/proposal.md` §5.7.
///
/// Eagerly at startup rather than inside `recovery::sweep_once`, which is
/// memoized on the first HTTP request: an orphan must not outlive the crash
/// just because nobody opened the UI. An entry whose owner is still alive is
/// skipped, so running this from both front ends is a no-op the second time.
pub fn sweep_orphaned_processes(config: &Config) -> Result<(), String> {
    let (registry, audit) =
        ProcessRegistry::open_with_audit(config).map_err(|error| error.to_string())?;
    let report = registry.sweep(&audit).map_err(|error| error.to_string())?;
    if report.killed() > 0 || report.refused() > 0 {
        println!(
            "Orphan sweep: killed {}, refused {} on a start-time mismatch",
            report.killed(),
            report.refused()
        );
    }
    Ok(())
}

pub fn run_server_with_ready<F>(options: ShellOptions, ready: F) -> Result<(), String>
where
    F: FnOnce(u16),
{
    verify_data_dir_schema()?;
    // Before the port is bound, so an orphan never overlaps a new session.
    let config = Config::load_for_repository(None).map_err(|error| error.to_string())?;
    sweep_orphaned_processes(&config)?;
    let bind = format!("127.0.0.1:{}", options.port);
    let listener = TcpListener::bind(&bind).map_err(|error| format!("bind {bind}: {error}"))?;
    let actual_port = listener
        .local_addr()
        .map_err(|error| format!("read listener address: {error}"))?
        .port();
    println!("Damaian desktop shell listening at http://127.0.0.1:{actual_port}");
    if let Some(repo) = &options.default_repo {
        println!("Default repository: {repo}");
    }
    ready(actual_port);

    serve_listener(listener, &options);
    // A normal exit: servers get `shutdown` and `exit` before they are
    // killed. A signal goes through `sweep_own` instead (spec 25 context.md §3).
    workspace_engine::LanguageServerHub::shutdown_global();
    Ok(())
}

/// Spec 110 D1/D5: every connection on its own thread, so a turn's stream
/// never holds the accept loop and the UI answers while sessions work.
fn serve_listener(listener: TcpListener, options: &ShellOptions) {
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let options = options.clone();
                if let Err(error) = spawn_with_shell_stack("damaian-connection", move || {
                    serve_connection(stream, &options)
                }) {
                    eprintln!("start a connection thread: {error}");
                }
            }
            Err(error) => eprintln!("connection failed: {error}"),
        }
    }
}

/// Serves one connection; an error becomes a 500, as it always has.
fn serve_connection(mut stream: TcpStream, options: &ShellOptions) {
    if let Err(error) = handle_connection(&mut stream, options) {
        let _ = write_basic_response(&mut stream, 500, "application/json", &json_error(&error));
    }
    // Whatever path the request took, its lane is free once it is answered.
    lanes::release_current();
}

#[derive(Debug, Clone)]
pub struct ShellOptions {
    pub port: u16,
    pub default_repo: Option<String>,
    pub api_token: String,
}

impl ShellOptions {
    pub fn new(port: u16, default_repo: Option<String>) -> Self {
        Self::with_generated_token(port, default_repo)
    }

    pub fn from_args(args: Vec<String>) -> Self {
        let mut port = env::var("DAMAIAN_DESKTOP_PORT")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(4765);
        let mut default_repo = None;
        let mut index = 0;
        while index < args.len() {
            match args[index].as_str() {
                "--port" => {
                    if let Some(value) = args.get(index + 1).and_then(|value| value.parse().ok()) {
                        port = value;
                    }
                    index += 2;
                }
                "--repo" => {
                    default_repo = args.get(index + 1).cloned();
                    index += 2;
                }
                _ => index += 1,
            }
        }
        Self::with_generated_token(port, default_repo)
    }

    fn with_generated_token(port: u16, default_repo: Option<String>) -> Self {
        let api_token = generate_api_token();
        Self {
            port,
            default_repo,
            api_token,
        }
    }
}

/// Each route's body lives in its own `handle_*` function, not inline in the
/// match. A debug build gives every arm's locals their own stack slot, so one
/// frame pays for all routes at once. With the bodies inline (each holding
/// ~23 KB `WorkspaceEngine` copies) the frame reached 2.05 MiB and overflowed
/// the 2 MiB stack of a spawned thread, which is where both the tests and the
/// desktop app run this.
fn handle_connection(stream: &mut TcpStream, options: &ShellOptions) -> Result<(), String> {
    let (mut request, body) = read_request_head(stream)?;
    if routes::route_for(&request.method, &request.path) == Some(routes::Route::ImageUpload) {
        if let Err(error) = check_upload_length(body.length()) {
            let refusal = json_error(&error.to_string());
            write_response(stream, &request, 413, "application/json", &refusal)?;
            discard_unread_body(stream);
            return Ok(());
        }
        request.upload = body.read(stream)?;
    } else {
        request.body = String::from_utf8_lossy(&body.read(stream)?).into_owned();
    }
    if request.method == "OPTIONS" && request.path.starts_with("/api/") {
        return write_preflight_response(stream, &request);
    }
    if api_request_requires_token(&request.path)
        && let Err(error) = require_api_token(&request, &options.api_token)
    {
        return write_response(
            stream,
            &request,
            401,
            "application/json",
            &json_error(&error),
        );
    }
    let Some(route) = routes::route_for(&request.method, &request.path) else {
        return write_response(
            stream,
            &request,
            404,
            "application/json",
            &json_error("not found"),
        );
    };
    // Spec 126 D9: the shell owns the terminal. Any snapshot a page sent is
    // dropped, and the app's own last commands are added for a turn the user
    // typed or a resume of one. The same body goes to the session's host
    // process or to the shell's own handler.
    if route.is_session_work() {
        request.body = body_with_shell_terminal_snapshot(route, &request.body);
    }
    // Spec 110 D1–D2: a session's work holds that session's lane while it
    // runs; a second piece of work for the same session is refused at once
    // with what the first is doing, never queued. UI routes take no lane.
    let class = route_class(route, &request);
    if let routes::RouteClass::SessionWork(Some(session_id)) = &class {
        match lanes::claim(session_id, route.work_label()) {
            Ok(guard) => lanes::hold_current(guard),
            Err(running) => {
                return write_response(
                    stream,
                    &request,
                    409,
                    "application/json",
                    &session_working_json(session_id, &running),
                );
            }
        }
    }
    // Spec 110 Task 1b: with hosting on, the work itself runs in the
    // session's host process and this connection only copies its response.
    let outcome = match class {
        routes::RouteClass::SessionWork(session)
            if route.runs_in_session_host() && session_hosts::enabled() =>
        {
            session_hosts::forward(stream, &request, route, session)
        }
        _ => dispatch(stream, &request, route, options),
    };
    lanes::release_current();
    outcome
}

/// A session host's side of one forwarded request (spec 110 D1a): the shell
/// already authorised it and holds the session's lane, and this process runs
/// the same handler the shell would, under a lane of its own so the work's
/// label, cancel token and notes are reachable from the shell.
pub(crate) fn serve_forwarded_work(stream: &mut dyn Write, request: &Request) {
    let options = ShellOptions {
        port: 0,
        default_repo: None,
        api_token: String::new(),
    };
    let outcome = match routes::route_for(&request.method, &request.path) {
        Some(route) if route.runs_in_session_host() => match route_class(route, request) {
            routes::RouteClass::SessionWork(Some(session_id)) => {
                match lanes::claim(&session_id, route.work_label()) {
                    Ok(guard) => {
                        lanes::hold_current(guard);
                        dispatch(stream, request, route, &options)
                    }
                    Err(running) => write_response(
                        stream,
                        request,
                        409,
                        "application/json",
                        &session_working_json(&session_id, &running),
                    ),
                }
            }
            _ => dispatch(stream, request, route, &options),
        },
        _ => write_response(
            stream,
            request,
            404,
            "application/json",
            &json_error("not a session's work"),
        ),
    };
    if let Err(error) = outcome {
        let _ = write_basic_response(stream, 500, "application/json", &json_error(&error));
    }
    lanes::release_current();
}

/// The class of one request, with the session it acts for when it names one
/// (spec 110 D2). A resume route names only its paused turn, so the turn's
/// snapshot says whose it is.
fn route_class(route: routes::Route, request: &Request) -> routes::RouteClass {
    if !route.is_session_work() {
        return routes::RouteClass::Ui;
    }
    let form = parse_form(&request.body);
    // A paused turn belongs to one session, so answering it takes that
    // session's lane and host whatever session the window names. A window
    // that sent the session on screen instead put a recovered card's answer
    // in another session's lane — refused as "already working" while that
    // session ran — and would have resumed the turn in the other's host.
    let paused = form
        .get("proposal_id")
        .filter(|id| is_plain_id(id))
        .and_then(|id| {
            let data_dir = effective_data_dir().ok()?;
            PausedTurns::new(data_dir).session_id(id)
        });
    if paused.is_some() {
        return routes::RouteClass::SessionWork(paused);
    }
    // A rework belongs to the stale patch's own session (spec 115 req. 7),
    // whatever session the window names.
    if route == routes::Route::PatchRework {
        return routes::RouteClass::SessionWork(patch_session(&form));
    }
    let field = routes::session_field(route);
    let named = form
        .get(field)
        .or_else(|| request.query.get(field))
        .filter(|value| !value.is_empty())
        .cloned();
    if named.is_some() {
        return routes::RouteClass::SessionWork(named);
    }
    let resolved = patch_session(&form).or_else(|| checkpoint_session(&form));
    routes::RouteClass::SessionWork(resolved)
}

/// The session a patch belongs to: the chat session it was proposed from when
/// that differs from the one it was stored in (spec 20 §7.3). `None` for a
/// patch stored before patches recorded their session.
fn patch_session(form: &HashMap<String, String>) -> Option<String> {
    let patch_id = form.get("patch_id").filter(|id| is_plain_id(id))?;
    let data_dir = effective_data_dir().ok()?;
    let patch = workspace_engine::PatchStore::new(data_dir)
        .load(patch_id)
        .ok()?;
    [patch.origin_session_id, patch.session_id]
        .into_iter()
        .find(|id| !id.is_empty())
}

/// The session a checkpoint was taken in, from its manifest.
fn checkpoint_session(form: &HashMap<String, String>) -> Option<String> {
    let checkpoint_id = form.get("checkpoint_id").filter(|id| is_plain_id(id))?;
    let repo = form.get("repo").filter(|repo| !repo.is_empty())?;
    let engine = engine_for_repo(repo).ok()?;
    let repository_id = engine.indexer.repository_id_for_path(repo).ok()?;
    engine
        .checkpoint_store
        .read_checkpoint(&repository_id, checkpoint_id)
        .ok()
        .flatten()
        .map(|manifest| manifest.session_id)
        .filter(|id| !id.is_empty())
}

/// An id that can name a file under the data directory without leaving it.
fn is_plain_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// A refused request for a session that is already working (spec 110 req. 2).
fn session_working_json(session_id: &str, running: &str) -> String {
    serde_json::json!({
        "error": format!("This session is already working: {running}. Wait for it to finish or stop it first."),
        "code": "session_working",
        "sessionId": session_id,
        "label": running,
    })
    .to_string()
}

/// The handler for each route. Exhaustive, like [`routes::Route::is_session_work`].
fn dispatch(
    stream: &mut dyn Write,
    request: &Request,
    route: routes::Route,
    options: &ShellOptions,
) -> Result<(), String> {
    use routes::Route;
    match route {
        Route::Index => write_response(
            stream,
            request,
            200,
            "text/html; charset=utf-8",
            &index_html(),
        ),
        Route::StyleCss => {
            write_response(stream, request, 200, "text/css; charset=utf-8", STYLE_CSS)
        }
        Route::AppJs => write_response(
            stream,
            request,
            200,
            "application/javascript; charset=utf-8",
            APP_JS,
        ),
        Route::XtermJs => write_response(
            stream,
            request,
            200,
            "application/javascript; charset=utf-8",
            XTERM_JS,
        ),
        Route::XtermAddonFitJs => write_response(
            stream,
            request,
            200,
            "application/javascript; charset=utf-8",
            XTERM_ADDON_FIT_JS,
        ),
        Route::XtermCss => {
            write_response(stream, request, 200, "text/css; charset=utf-8", XTERM_CSS)
        }
        Route::Bootstrap => {
            let repo = options.default_repo.clone().unwrap_or_default();
            write_response(
                stream,
                request,
                200,
                "application/json",
                &format!("{{\"defaultRepo\":\"{}\"}}", escape_json(&repo)),
            )
        }
        Route::WebDiagnosticArtifact => handle_web_diagnostic_artifact(stream, request),
        // Spec 54: attached images. No route takes a URL.
        Route::Image => handle_image(stream, request),
        Route::ImageUpload => handle_image_upload(stream, request),
        Route::ImageFromPath => handle_image_from_path(stream, request),
        Route::ImageFromDiagnostic => handle_image_from_diagnostic(stream, request),
        Route::ImagePermission => handle_image_permission(stream, request),
        Route::Config => handle_config(stream, request),
        Route::GetConfigFile => handle_get_config_file(stream, request),
        Route::EffectivePolicy => handle_effective_policy(stream, request),
        Route::ProviderTokenDefaults => handle_provider_token_defaults(stream, request),
        Route::PermissionProfile => handle_permission_profile(stream, request),
        Route::PermissionProfiles => handle_permission_profiles(stream, request),
        Route::PermissionProfileExport => handle_permission_profile_export(stream, request),
        Route::PermissionProfileImport => handle_permission_profile_import(stream, request),
        Route::ModelKeyStatus => handle_model_key_status(stream, request),
        Route::GitStatus => handle_git_status(stream, request),
        Route::CommitMessage => handle_commit_message(stream, request),
        Route::CommitStatus => handle_commit_status(stream, request),
        // A preparation writes a durable record and an audit entry, so it is a
        // `POST`: a safe-looking `GET` with side effects is a cache and retry
        // hazard (review finding 3h).
        Route::CommitPreparation => handle_commit_preparation(stream, request),
        Route::Commit => handle_commit(stream, request),
        // Spec 36: branch state, the prepared operation, its typed approval,
        // and two read-only reports. There is deliberately no route that runs
        // a merge, rebase, or cherry-pick, and no route takes a raw command.
        Route::BranchInfo => handle_branch_info(stream, request),
        Route::BranchSuggestion => handle_branch_suggestion(stream, request),
        Route::BranchPrepare => handle_branch_prepare(stream, request),
        Route::BranchChange => handle_branch_change(stream, request),
        Route::MergePreparation => handle_merge_preparation(stream, request),
        // Spec 37: the delivery status, the push and pull-request
        // preparations, and their two typed approvals. `approval=push` and
        // `approval=pull_request` are separate values on separate routes, and
        // neither route accepts the other's.
        Route::DeliveryStatus => handle_delivery_status(stream, request),
        Route::PushPreparation => handle_push_preparation(stream, request),
        Route::Push => handle_push(stream, request),
        Route::PullRequestPreparation => handle_pull_request_preparation(stream, request),
        Route::PullRequest => handle_pull_request(stream, request),
        Route::PullRequestProposalSettled => handle_pull_request_proposal_settled(stream, request),
        Route::TerminalCwd => handle_terminal_cwd(stream, request),
        Route::TerminalRun => handle_terminal_run(stream, request),
        Route::ChatCommands => handle_chat_commands(stream, request),
        Route::Sessions => handle_sessions(stream, request),
        Route::SessionSearch => handle_session_search(stream, request),
        Route::SessionExport => handle_session_export(stream, request),
        // Spec 110 D3: which sessions are working, and a cancel for one.
        Route::WorkingSessions => handle_working_sessions(stream, request),
        Route::CancelSessionWork => handle_cancel_session_work(stream, request),
        Route::SessionNote => handle_session_note(stream, request),
        // The launch sweep behind `docs/specs/45_crash_recovery_prompt.md`. It
        // runs once per process; every call after the first serves the same
        // snapshot, minus tasks the user has since dealt with.
        Route::Recovery => handle_recovery(stream, request),
        Route::PendingCard => handle_pending_card(stream, request),
        // Resume, mark failed, or abandon one recovered task. The decision is
        // re-classified server-side: see `recovery::decide`.
        Route::RecoveryDecision => handle_recovery_decision(stream, request),
        // Closes out a task whose reattached approval has been answered, so the
        // next launch does not offer to run the same command again.
        Route::RecoveryApprovalResolved => handle_recovery_approval_resolved(stream, request),
        Route::Checkpoints => handle_checkpoints(stream, request),
        // Rewind. `files` and `conversation` are independent switches, and
        // `path` narrows the file half to one file, which is the fourth of the
        // restore operations rather than a fourth code path.
        Route::Rewind => handle_rewind(stream, request),
        Route::TaskChanges => handle_task_changes(stream, request),
        Route::TaskReview => handle_task_review(stream, request),
        Route::TaskReviewed => handle_task_reviewed(stream, request),
        Route::TaskUndo => handle_task_undo(stream, request),
        Route::Session => handle_session(stream, request),
        Route::SessionCreate => handle_session_create(stream, request),
        Route::SessionRename => handle_session_rename(stream, request),
        Route::SessionArchive => handle_session_archive(stream, request, true),
        Route::SessionUnarchive => handle_session_archive(stream, request, false),
        Route::CommandSessionApproval => handle_command_session_approval(stream, request),
        Route::SessionApprovalsRevoke => handle_session_approvals_revoke(stream, request),
        Route::SessionMode => handle_session_mode(stream, request),
        // Spec 98 Task 4: the user's explicit protected-path control. Every
        // route is repository-bound, and writes go through the engine's
        // canonicalising API rather than appending session events here.
        Route::ContextPin => handle_context_pin(stream, request),
        Route::ContextRestriction => handle_context_restriction(stream, request),
        Route::ContextRemove => handle_context_remove(stream, request),
        Route::ContextRemoveSummary => handle_context_remove_summary(stream, request),
        // The manifest names memory entries but never their statements (spec 30
        // C3); the panel resolves the rows it was shown through this read.
        Route::ContextMemory => handle_context_memory(stream, request),
        Route::ResumeContextStream => handle_resume_context_stream(stream, request),
        // Spec 29: the pending proposals and the two user actions. There is no
        // accept-all route and no route that takes a statement.
        Route::MemoryProposals => handle_memory_proposals(stream, request),
        Route::MemoryConfirm => handle_memory_confirm(stream, request),
        Route::MemoryDismiss => handle_memory_dismiss(stream, request),
        Route::CodeNote => handle_code_note(stream, request),
        Route::CodeNoteUndo => handle_code_note_undo(stream, request),
        Route::CodeNoteResolve => handle_code_note_resolve(stream, request),
        Route::CodeNoteEdit => handle_code_note_edit(stream, request),
        Route::CodeNoteDelete => handle_code_note_delete(stream, request),
        Route::CodeNoteDeleteAll => handle_code_note_delete_all(stream, request),
        Route::CodeNoteReveal => handle_code_note_reveal(stream, request),
        Route::WorkingMemory => handle_working_memory(stream, request),
        Route::WorkingMemoryUndo => handle_working_memory_undo(stream, request),
        Route::WorkingMemoryMove => handle_working_memory_move(stream, request),
        Route::WorkingMemoryEdit => handle_working_memory_edit(stream, request),
        Route::WorkingMemoryDelete => handle_working_memory_delete(stream, request),
        Route::WorkingMemoryDeleteAll => handle_working_memory_delete_all(stream, request),
        Route::WorkingMemoryResolve => handle_working_memory_resolve(stream, request),
        Route::MemoryPage => handle_memory_page(stream, request),
        Route::MemoryEntryEdit => handle_memory_entry_edit(stream, request),
        Route::MemoryEntryDelete => handle_memory_entry_delete(stream, request),
        // Spec 22 Task 10. Each findings route is its own function, so the
        // engine it builds lives in that frame rather than this one: every
        // arm's locals share this function's frame, and inlining three more
        // `WorkspaceEngine`s overflowed a 2 MiB thread stack in a debug build.
        Route::Findings => handle_findings(stream, request),
        Route::FindingStatus => handle_finding_status(stream, request),
        Route::FindingsRepair => handle_findings_repair(stream, request),
        Route::SessionDelete => handle_session_delete(stream, request),
        Route::Compact => handle_compact(stream, request),
        Route::OpenVscode => handle_open_vscode(stream, request),
        Route::RevealInFinder => handle_reveal_in_finder(stream, request),
        // Spec 58: takes `repo` only and opens the URL derived from `origin`.
        Route::OpenGithub => handle_open_github(stream, request),
        Route::RevealWebDiagnosticArtifact => {
            handle_reveal_web_diagnostic_artifact(stream, request)
        }
        Route::ContextFile => handle_context_file(stream, request),
        Route::OpenVscodeFile => handle_open_vscode_file(stream, request),
        Route::RenderMarkdown => handle_render_markdown(stream, request),
        Route::AskStream => handle_ask_stream(stream, request),
        Route::ResumeCommandStream => handle_resume_command_stream(stream, request),
        Route::ResumeFetchStream => handle_resume_fetch_stream(stream, request),
        Route::FetchDecision => handle_fetch_decision(stream, request),
        Route::ResumeTerminalReadStream => handle_resume_terminal_read_stream(stream, request),
        Route::TerminalReadDecision => handle_terminal_read_decision(stream, request),
        Route::VerifyStream => handle_verify_stream(stream, request),
        Route::ContinueRepairStream => handle_continue_repair_stream(stream, request),
        Route::TryToFixStream => handle_try_to_fix_stream(stream, request),
        Route::LeaveFailingStream => handle_leave_failing_stream(stream, request),
        Route::ContinueTaskStream => handle_continue_task_stream(stream, request),
        Route::AcceptStep => handle_accept_step(stream, request),
        Route::ContinueWorkerResultStream => handle_continue_worker_result_stream(stream, request),
        Route::ResumeChecksStream => handle_resume_checks_stream(stream, request),
        Route::ResumePlanStream => handle_resume_plan_stream(stream, request),
        Route::PlanWorkerPrompt => handle_plan_worker_prompt(stream, request),
        Route::PlanToWorker => handle_plan_to_worker(stream, request),
        Route::AnswerQuestionStream => handle_answer_question_stream(stream, request),
        Route::ResumeFallbackStream => handle_resume_fallback_stream(stream, request),
        Route::ResumeRoundBudgetStream => handle_resume_round_budget_stream(stream, request),
        Route::Ask => handle_ask(stream, request),
        Route::ProposeEdit => handle_propose_edit(stream, request),
        Route::PatchRework => handle_patch_rework(stream, request),
        Route::PatchReview => handle_patch_review(stream, request),
        Route::ApplyPatch => handle_apply_patch(stream, request),
        Route::RollbackPatch => handle_rollback_patch(stream, request),
        Route::RejectPatchFiles => handle_reject_patch_files(stream, request),
        Route::RejectPatch => handle_reject_patch(stream, request),
        Route::ProposeCommand => handle_propose_command(stream, request),
        Route::RunCommand => handle_run_command(stream, request),
        Route::RejectCommand => handle_reject_command(stream, request),
        Route::RepositoryMap => handle_repository_map(stream, request),
        Route::RepositoryRoots => handle_repository_roots(stream, request),
        Route::ProjectChecks => handle_project_checks(stream, request),
        Route::ProjectChecksSet => handle_project_checks_set(stream, request),
        Route::ProjectSetup => handle_project_setup(stream, request),
        Route::ProjectSetupSet => handle_project_setup_set(stream, request),
        Route::ProjectSetupOffers => handle_project_setup_offers(stream, request),
        Route::ProjectSetupSave => handle_project_setup_save(stream, request),
        Route::ProjectSetupDismiss => handle_project_setup_dismiss(stream, request),
        Route::ProjectSetupDraftInstructions => {
            handle_project_setup_draft_instructions(stream, request)
        }
        Route::CommandRules => handle_command_rules(stream, request),
        Route::CommandRulesSet => handle_command_rules_set(stream, request),
        // Spec 25 Task 10: symbol search, on-demand references, and the state
        // of each configured language server. Each is its own function for the
        // reason the findings routes are (spec 22 Task 10).
        Route::Symbols => handle_symbols(stream, request),
        Route::SymbolReferences => handle_symbol_references(stream, request),
        Route::LanguageServers => handle_language_servers(stream, request),
        Route::CommandProposal => handle_command_proposal(stream, request),
        Route::RepositoryConfigReview => handle_repository_config_review(stream, request),
        Route::RepositoryConfigAllowlist => handle_repository_config_allowlist(stream, request),
        // Spec 32 Task 9: the hooks the user can see, review, switch and test.
        // None of these takes a config path: user config is the only file they
        // can write, and its location comes from the data directory.
        Route::Hooks => handle_hooks(stream, request),
        Route::HookReview => handle_hook_review(stream, request),
        Route::HookEnabled => handle_hook_enabled(stream, request),
        Route::HookTest => handle_hook_test(stream, request),
        Route::Skills => handle_skills(stream, request),
        Route::SkillReview => handle_skill_review(stream, request),
        Route::SkillEnabled => handle_skill_enabled(stream, request),
        Route::SkillAdd => handle_skill_add(stream, request),
        Route::SkillRemove => handle_skill_remove(stream, request),
        Route::SkillPopularAdd => handle_skill_popular_add(stream, request),
        Route::SkillPopularReplace => handle_skill_popular_replace(stream, request),
        Route::SkillPopularKeep => handle_skill_popular_keep(stream, request),
        Route::SkillReveal => handle_skill_reveal(stream, request),
        Route::ConfigSet => handle_config_set(stream, request),
        Route::PostConfigFile => handle_post_config_file(stream, request),
        Route::ModelKey => handle_model_key(stream, request),
        Route::ProviderKey => handle_provider_key(stream, request),
        Route::ModelKeyDelete => handle_model_key_delete(stream, request),
        Route::McpTest => handle_mcp_test(stream, request),
        Route::ProviderTest => handle_provider_test(stream, request),
        Route::ModelSupport => handle_model_support(stream, request),
        // Spec 33 Task 7: every process's MCP health for one repository.
        Route::McpHealth => handle_mcp_health(stream, request),
        Route::WorkersEnabled
        | Route::WorkerSourceStatus
        | Route::StartWorker
        | Route::ListWorkers
        | Route::WorkerProgress
        | Route::WorkerControl
        | Route::WorkerRestart
        | Route::WorkerRemoveWorktree => handle_worker_route(stream, request),
    }
}

/// The effective data directory, for callers outside this crate that need one
/// without building a whole engine — the Tauri app opening a terminal, say.
pub fn effective_data_dir() -> Result<PathBuf, String> {
    Config::load_for_repository(None)
        .map(|config| config.data_dir)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod acceptance_tests;
#[cfg(test)]
mod responsive_tests;

/// Spec 115 Task 2: a stale patch's 409 and the rework route.
#[cfg(test)]
mod stale_patch_tests;

/// Spec 120 Task 1: a decided patch's states after a reload.
#[cfg(test)]
mod patch_review_tests;

/// Spec 120 Task 2: the review panel's rules, read from the page's source.
#[cfg(test)]
mod review_panel_tests;

#[cfg(test)]
mod tests;

/// The shell half of spec 56: the offer's JSON and the decision route.
#[cfg(test)]
mod provider_fallback_tests;

/// The shell half of spec 61's round-budget pause: the route that resumes it.
#[cfg(test)]
mod round_budget_tests;

#[cfg(test)]
mod commit_message_tests;

/// The display side of spec 55: the marker's data and the manual route.
#[cfg(test)]
mod conversation_compaction_tests;

/// Spec 29 Task 6: the proposal list and the two decisions, through the same
/// token-gated routes the UI calls. There is deliberately no accept-all route
/// and no route that takes a statement.
#[cfg(test)]
mod memory_route_tests;
#[cfg(test)]
mod working_memory_turn_tests;

/// The routes of what a task changed: the list, the review and **Undo**
/// (spec 128 Task 4).
#[cfg(test)]
mod task_changes_route_tests;

/// Spec 36 Task 7: the branch routes through the same token-gated HTTP surface
/// the dialog uses. Each test drives the real routes, so a create proves the
/// ref appears and `HEAD` does not move, and a merge report proves the index,
/// `HEAD`, and status are unchanged byte for byte.
#[cfg(test)]
mod branch_route_tests;

/// Spec 37 Task 5: the delivery routes and their two typed approvals, against
/// a local bare remote and a fake `gh`.
#[cfg(test)]
mod delivery_route_tests;

/// Spec 117 Task 6: testing a provider, and what the composer learns from it.
#[cfg(test)]
mod provider_test_route_tests;

/// Spec 54 Task 6: attaching images, their permission, and a turn's images.
#[cfg(test)]
mod image_route_tests;

// Spec 54 Task 7: images in the composer (source assertions over `app.js`).
#[cfg(test)]
mod image_ui_tests;

/// Spec 123 Task 2: what may run, the stored runs, and the app's say that it
/// can run them.
#[cfg(test)]
mod chat_command_route_tests;
/// Spec 123, Task 4: the command block in the page.
#[cfg(test)]
mod command_block_tests;

/// Spec 118 Task 6: the skill routes, and a chat request that names a skill.
#[cfg(test)]
mod skill_route_tests;

/// Spec 122 Task 10: Settings › General › Project setup and quick checks.
#[cfg(test)]
mod project_setup_route_tests;
