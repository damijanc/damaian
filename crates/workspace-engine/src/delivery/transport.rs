//! Where a pull request is created and searched for (spec 37 proposal §5.2,
//! decisions D1, D8, D12, D14).
//!
//! Two transports implement [`PullRequestTransport`]: the GitHub MCP server
//! the user named with `pull_request_mcp_server`, and the user's own `gh`.
//! [`DeliveryEngine::select_pull_request_transport`] picks one by D8's order;
//! [`DeliveryEngine::open_pull_request_transport`] reopens the one a record
//! names, so recovery searches where the write went and never switches.
//!
//! Nothing here reads a credential. The MCP token stays a reference resolved
//! by the caller's resolver into the client's `Authorization` header; `gh`
//! keeps its own sign-in. Every response is untrusted data: its text is
//! redacted, and a URL becomes a link only when it is a pull URL of the
//! recorded repository ([`pull_request_link`]).
//!
//! The engine calls these only from an approved record or a search the user
//! asked for, so spec 33's per-tool approval is not asked again (D14). They
//! never retry: an error is returned once, as it came.

use super::DeliveryEngine;
use crate::cancel::CancelToken;
use crate::command_purpose::CommandPurpose;
use crate::command_runner::{
    CommandExecution, CommandRunOptions, CommandRunner, CommandTermination,
};
use crate::commit::shell_quote;
use crate::config::{Config, McpServerConfig, McpTransport, PullRequestMcpServer};
use crate::delivery::PullRequestTransportKind;
use crate::git_service::GitHubRepo;
use crate::mcp::McpClient;
use crate::process_registry::ProcessRegistry;
use crate::secret_scanner::SecretScanner;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The GitHub MCP server's tool that opens a pull request.
pub const MCP_CREATE_PULL_REQUEST_TOOL: &str = "create_pull_request";
/// The GitHub MCP server's tool the duplicate search uses.
pub const MCP_LIST_PULL_REQUESTS_TOOL: &str = "list_pull_requests";

/// How much of a transport's error text is kept: enough to say what failed,
/// bounded so a server cannot fill the card or the audit log.
const ERROR_TEXT_CHARS: usize = 600;
/// A reported state longer than this is not a state.
const STATE_CHARS: usize = 32;

/// What the user approved to publish, passed to [`PullRequestTransport::create`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestPayload {
    pub title: String,
    pub body: String,
    /// A branch of the recorded repository (D12: same repository only).
    pub head: String,
    pub base: String,
    pub draft: bool,
}

/// A pull request as a transport reported it (requirement 10). Every field is
/// the tool's claim, not a fact Damaian checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportedPullRequest {
    pub reported_by: PullRequestTransportKind,
    pub number: Option<u64>,
    /// The URL as reported, redacted. Display text, never a link by itself.
    pub url: Option<String>,
    /// `url`, only when it is `https://github.com/<owner>/<repo>/pull/<n>` for
    /// the recorded repository (and `n` is the reported number). The only
    /// value a view may render as a link.
    pub link: Option<String>,
    /// Lower-cased (`open`, `closed`, `merged`), redacted; `None` when the
    /// transport did not say (`gh pr create` prints only the URL).
    pub state: Option<String>,
    pub draft: Option<bool>,
}

/// A transport call that failed. The message is redacted and bounded; it is
/// shown as it came and nothing is retried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestTransportError {
    pub message: String,
}

impl std::fmt::Display for PullRequestTransportError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

/// Finds, creates and checks pull requests on one transport (§5.2).
pub trait PullRequestTransport {
    /// What the record stores, so recovery reopens this same transport.
    fn kind(&self) -> PullRequestTransportKind;

    /// Pull requests in any state from `head` (a branch of `repo`) into
    /// `base`. Empty when there are none.
    fn find(
        &mut self,
        repo: &GitHubRepo,
        head: &str,
        base: &str,
    ) -> Result<Vec<ReportedPullRequest>, PullRequestTransportError>;

    /// Opens one pull request with exactly `payload`.
    fn create(
        &mut self,
        repo: &GitHubRepo,
        payload: &PullRequestPayload,
    ) -> Result<ReportedPullRequest, PullRequestTransportError>;

    /// Whether `branch` is protected, when this transport can tell; `None`
    /// when it cannot. Only ever used to refuse more (§5.3).
    fn head_protected(&mut self, repo: &GitHubRepo, branch: &str) -> Option<bool>;
}

/// The outcome of D8's selection.
pub enum TransportSelection {
    /// The transport to use, and why it was chosen, in the user's words.
    Selected {
        transport: Box<dyn PullRequestTransport>,
        reason: String,
    },
    /// No pull request can be created; `guidance` says how to set one up. A
    /// finished push is unaffected.
    NoTransport { guidance: String },
}

impl TransportSelection {
    pub fn kind(&self) -> Option<PullRequestTransportKind> {
        match self {
            Self::Selected { transport, .. } => Some(transport.kind()),
            Self::NoTransport { .. } => None,
        }
    }
}

impl std::fmt::Debug for TransportSelection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Selected { transport, reason } => formatter
                .debug_struct("Selected")
                .field("kind", &transport.kind())
                .field("reason", reason)
                .finish(),
            Self::NoTransport { guidance } => formatter
                .debug_struct("NoTransport")
                .field("guidance", guidance)
                .finish(),
        }
    }
}

/// Resolves an MCP server's `auth_token_env` reference to its token. The
/// engine never reads the Keychain; the shell passes the resolver it already
/// gives the chat orchestrator.
pub type McpTokenLookup<'a> = &'a dyn Fn(&str) -> Option<String>;

/// Where a transport runs: the repository (for `gh`'s working directory), the
/// session (for the spec 46 registration of a stdio MCP server), the task the
/// calls belong to, and the stop.
#[derive(Clone, Copy)]
pub struct TransportContext<'a> {
    pub root: &'a Path,
    pub session_id: &'a str,
    pub task_id: Option<&'a str>,
    pub tokens: McpTokenLookup<'a>,
    pub cancel: &'a CancelToken,
}

impl DeliveryEngine {
    /// Chooses the pull-request transport by D8's order:
    ///
    /// 1. `pull_request_mcp_server` set: that server, if MCP is on, the server
    ///    is enabled (and allowlisted), both pull-request tools are enabled,
    ///    and the server offers both. Otherwise no transport — never `gh`: the
    ///    user chose MCP, and publishing elsewhere would not be their choice.
    ///    An id naming no server is reported with its problem.
    /// 2. Not set: `gh`, if the shell finds it and `gh auth status` succeeds
    ///    for github.com.
    /// 3. Otherwise no transport, with how to set one up.
    pub fn select_pull_request_transport(
        &self,
        context: TransportContext<'_>,
    ) -> TransportSelection {
        match self.config.pull_request_mcp_server() {
            PullRequestMcpServer::Unknown(id) => TransportSelection::NoTransport {
                guidance: PullRequestMcpServer::Unknown(id)
                    .problem()
                    .unwrap_or_default(),
            },
            PullRequestMcpServer::Configured(server) => {
                match McpPullRequestTransport::open(&self.config, server, &self.scanner, context) {
                    Ok(transport) => TransportSelection::Selected {
                        reason: format!(
                            "pull_request_mcp_server names the MCP server `{}`.",
                            server.id
                        ),
                        transport: Box::new(transport),
                    },
                    Err(guidance) => TransportSelection::NoTransport { guidance },
                }
            }
            PullRequestMcpServer::NotConfigured => {
                let gh = self.gh_transport(context);
                match gh.signed_in() {
                    Ok(()) => TransportSelection::Selected {
                        reason: "No pull_request_mcp_server is set, and `gh` is installed and \
                                 signed in to github.com."
                            .to_string(),
                        transport: Box::new(gh),
                    },
                    Err(guidance) => TransportSelection::NoTransport { guidance },
                }
            }
        }
    }

    /// Reopens the transport a pull-request record names (§5.2: recorded at
    /// preparation, never switched). Its preconditions are checked again; a
    /// server that is no longer usable is an error, not a fallback.
    pub fn open_pull_request_transport(
        &self,
        kind: &PullRequestTransportKind,
        context: TransportContext<'_>,
    ) -> Result<Box<dyn PullRequestTransport>, PullRequestTransportError> {
        match kind {
            PullRequestTransportKind::Mcp { server } => {
                let Some(config) = self.config.mcp_server_config(server) else {
                    return Err(PullRequestTransportError {
                        message: format!(
                            "The MCP server `{server}` this pull request was prepared with is \
                             no longer configured."
                        ),
                    });
                };
                McpPullRequestTransport::open(&self.config, config, &self.scanner, context)
                    .map(|transport| Box::new(transport) as Box<dyn PullRequestTransport>)
                    .map_err(|message| PullRequestTransportError { message })
            }
            PullRequestTransportKind::Gh => {
                let gh = self.gh_transport(context);
                gh.signed_in()
                    .map(|()| Box::new(gh) as Box<dyn PullRequestTransport>)
                    .map_err(|message| PullRequestTransportError { message })
            }
        }
    }

    fn gh_transport(&self, context: TransportContext<'_>) -> GhPullRequestTransport {
        GhPullRequestTransport {
            program: self.gh_program.clone(),
            runner: self.command_runner.clone(),
            scanner: self.scanner.clone(),
            root: context.root.to_path_buf(),
            task_id: context.task_id.map(str::to_string),
            cancel: context.cancel.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// MCP
// ---------------------------------------------------------------------------

/// GitHub's MCP server (`github/github-mcp-server`), through spec 33's
/// client. The payload is Damaian's; the server's tool descriptions and
/// `readOnlyHint` are not consulted (spec 33 §5.5).
pub struct McpPullRequestTransport {
    server: String,
    client: McpClient,
    scanner: SecretScanner,
    call_timeout: Duration,
}

impl McpPullRequestTransport {
    fn open(
        config: &Config,
        server: &McpServerConfig,
        scanner: &SecretScanner,
        context: TransportContext<'_>,
    ) -> Result<Self, String> {
        mcp_server_usable(config, server)?;
        let id = &server.id;
        let token = match server.transport {
            McpTransport::Http if !server.auth_token_env.trim().is_empty() => {
                match (context.tokens)(&server.auth_token_env) {
                    Some(token) => Some(token),
                    None => {
                        return Err(format!(
                            "The token for the MCP server `{id}` could not be read. Check its \
                             auth_token_env reference in Settings."
                        ));
                    }
                }
            }
            McpTransport::Http | McpTransport::Stdio => None,
        };
        let registry = ProcessRegistry::open(&config.data_dir)
            .map_err(|error| redacted_error(scanner, &error.to_string()))?;
        let mut client = McpClient::connect(
            server,
            token,
            &registry,
            context.session_id,
            Duration::from_millis(config.mcp_connect_timeout_ms),
        )
        .map_err(|error| {
            format!(
                "The MCP server `{id}` did not start: {}",
                redacted_error(scanner, &error.to_string())
            )
        })?;
        let tools = client
            .list_tools(Duration::from_millis(config.mcp_list_timeout_ms))
            .map_err(|error| {
                format!(
                    "The MCP server `{id}` did not list its tools: {}",
                    redacted_error(scanner, &error.to_string())
                )
            })?;
        for wanted in [MCP_CREATE_PULL_REQUEST_TOOL, MCP_LIST_PULL_REQUESTS_TOOL] {
            if !tools.iter().any(|tool| tool.name == wanted) {
                return Err(format!(
                    "The MCP server `{id}` does not offer `{wanted}`. Pull requests need \
                     GitHub's MCP server with its pull-request tools."
                ));
            }
        }
        Ok(Self {
            server: id.clone(),
            client,
            scanner: scanner.clone(),
            call_timeout: Duration::from_millis(config.mcp_call_timeout_ms),
        })
    }

    fn call(&mut self, tool: &str, arguments: Value) -> Result<String, PullRequestTransportError> {
        let result = self
            .client
            .call_tool(tool, &arguments.to_string(), self.call_timeout)
            .map_err(|error| PullRequestTransportError {
                message: format!(
                    "`{tool}` on the MCP server `{}` failed: {}",
                    self.server,
                    redacted_error(&self.scanner, &error.to_string())
                ),
            })?;
        if result.is_error {
            return Err(PullRequestTransportError {
                message: format!(
                    "`{tool}` on the MCP server `{}` reported an error: {}",
                    self.server,
                    redacted_error(&self.scanner, &result.text)
                ),
            });
        }
        Ok(result.text)
    }
}

impl PullRequestTransport for McpPullRequestTransport {
    fn kind(&self) -> PullRequestTransportKind {
        PullRequestTransportKind::Mcp {
            server: self.server.clone(),
        }
    }

    fn find(
        &mut self,
        repo: &GitHubRepo,
        head: &str,
        base: &str,
    ) -> Result<Vec<ReportedPullRequest>, PullRequestTransportError> {
        let text = self.call(
            MCP_LIST_PULL_REQUESTS_TOOL,
            json!({
                "owner": repo.owner(),
                "repo": repo.name(),
                "state": "all",
                // GitHub's `head` filter is `user:branch`; same repository
                // only (D12), so the user is the repository's owner.
                "head": format!("{}:{head}", repo.owner()),
                "base": base,
            }),
        )?;
        parse_list(&self.scanner, &self.kind(), repo, &text)
    }

    fn create(
        &mut self,
        repo: &GitHubRepo,
        payload: &PullRequestPayload,
    ) -> Result<ReportedPullRequest, PullRequestTransportError> {
        let text = self.call(
            MCP_CREATE_PULL_REQUEST_TOOL,
            json!({
                "owner": repo.owner(),
                "repo": repo.name(),
                "title": payload.title,
                "body": payload.body,
                "head": payload.head,
                "base": payload.base,
                "draft": payload.draft,
            }),
        )?;
        // GitHub's server answers `{"id": "<database id>", "url": "<html url>"}`;
        // the number comes from the URL when it is this repository's.
        match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(object)) => Ok(reported(
                &self.scanner,
                &self.kind(),
                repo,
                &Value::Object(object),
            )),
            _ => Err(unreadable(
                &self.scanner,
                MCP_CREATE_PULL_REQUEST_TOOL,
                &text,
            )),
        }
    }

    /// GitHub's MCP server has no single-branch read; `list_branches` pages
    /// through every branch. Not worth a search on every preparation for a
    /// check that only narrows, so this transport cannot tell.
    fn head_protected(&mut self, _repo: &GitHubRepo, _branch: &str) -> Option<bool> {
        None
    }
}

/// Whether the named server may carry pull requests: MCP on, the server
/// enabled and allowlisted, and both tools enabled under spec 33.
fn mcp_server_usable(config: &Config, server: &McpServerConfig) -> Result<(), String> {
    let id = &server.id;
    if !config.mcp_enabled {
        return Err(format!(
            "pull_request_mcp_server names `{id}`, but MCP servers are turned off \
             (mcp_enabled = false)."
        ));
    }
    if !config
        .active_mcp_servers()
        .iter()
        .any(|active| active.id == *id)
    {
        return Err(format!(
            "pull_request_mcp_server names `{id}`, but that MCP server is turned off or not \
             on the allowlist. Turn it on in Settings."
        ));
    }
    for tool in [MCP_CREATE_PULL_REQUEST_TOOL, MCP_LIST_PULL_REQUESTS_TOOL] {
        if !config.mcp_tool_settings(id, tool).enabled {
            return Err(format!(
                "The MCP server `{id}` has `{tool}` turned off. Pull requests need both \
                 `{MCP_CREATE_PULL_REQUEST_TOOL}` and `{MCP_LIST_PULL_REQUESTS_TOOL}`."
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// gh
// ---------------------------------------------------------------------------

/// The user's `gh`, run as argv through [`CommandRunner`] (timeout,
/// truncation, redaction, PID registration) with prompts off and no input but
/// what Damaian writes to stdin. Damaian never reads `gh`'s token.
pub struct GhPullRequestTransport {
    /// `gh`, found on the shell's `PATH`. Tests point it at a fake: a login
    /// shell's profile can put the real `gh` ahead of any test directory.
    program: String,
    runner: CommandRunner,
    scanner: SecretScanner,
    root: PathBuf,
    task_id: Option<String>,
    cancel: CancelToken,
}

impl GhPullRequestTransport {
    /// `Ok` when `gh` runs and is signed in to github.com; otherwise what to
    /// do about it.
    fn signed_in(&self) -> Result<(), String> {
        let execution = match self.run(&["auth", "status", "--hostname=github.com"], "") {
            Ok(execution) => execution,
            Err(error) => {
                return Err(format!(
                    "No pull_request_mcp_server is set, and `gh` could not be run: {error}"
                ));
            }
        };
        match execution.exit_code {
            Some(0) if execution.termination == CommandTermination::Exited => Ok(()),
            // The shell's "command not found".
            Some(127) => Err(
                "No pull-request transport: no pull_request_mcp_server is set and `gh` is not \
                 installed. Install GitHub CLI and run `gh auth login`, or name a GitHub MCP \
                 server with pull_request_mcp_server."
                    .to_string(),
            ),
            _ => Err(format!(
                "No pull-request transport: `gh` is not signed in to github.com. Run `gh auth \
                 login` in Terminal, or name a GitHub MCP server with pull_request_mcp_server. \
                 ({})",
                first_line(
                    &execution.stderr,
                    &execution.stdout,
                    "gh auth status failed"
                )
            )),
        }
    }

    fn run(
        &self,
        args: &[&str],
        stdin: &str,
    ) -> Result<CommandExecution, PullRequestTransportError> {
        let mut command = shell_quote(&self.program);
        for arg in args {
            command.push(' ');
            command.push_str(&shell_quote(arg));
        }
        let mut on_output = |_chunk: &str| {};
        self.runner
            .run_at_with_input(
                &command,
                &self.root,
                &self.root,
                "Spec 37 pull-request transport",
                CommandRunOptions {
                    // Built by the engine from an approved record, or a search
                    // the user asked for; never a model-typed command.
                    approved: true,
                    approved_by: Some("delivery"),
                    task_id: self.task_id.as_deref(),
                    cancel: &self.cancel,
                    on_output: &mut on_output,
                    purpose: CommandPurpose::Other,
                },
                &[
                    ("GH_PROMPT_DISABLED", "1".to_string()),
                    ("GH_NO_UPDATE_NOTIFIER", "1".to_string()),
                    ("GH_SPINNER_DISABLED", "1".to_string()),
                    ("NO_COLOR", "1".to_string()),
                ],
                // Always a pipe, so `gh` never reads the app's own stdin.
                Some(stdin),
            )
            .map_err(|error| PullRequestTransportError {
                message: redacted_error(&self.scanner, &error.to_string()),
            })
    }

    /// [`Self::run`], requiring a clean exit.
    fn run_ok(&self, args: &[&str], stdin: &str) -> Result<String, PullRequestTransportError> {
        let execution = self.run(args, stdin)?;
        match (execution.termination, execution.exit_code) {
            (CommandTermination::Exited, Some(0)) => Ok(execution.stdout),
            (CommandTermination::Exited, code) => Err(PullRequestTransportError {
                message: format!(
                    "`gh {}` failed (exit {}): {}",
                    args.first().copied().unwrap_or_default(),
                    code.map_or_else(|| "unknown".to_string(), |code| code.to_string()),
                    redacted_error(
                        &self.scanner,
                        &first_line(&execution.stderr, &execution.stdout, "no output")
                    )
                ),
            }),
            (termination, _) => Err(PullRequestTransportError {
                message: format!("`gh` did not finish: {}", termination.as_str()),
            }),
        }
    }
}

impl PullRequestTransport for GhPullRequestTransport {
    fn kind(&self) -> PullRequestTransportKind {
        PullRequestTransportKind::Gh
    }

    fn find(
        &mut self,
        repo: &GitHubRepo,
        head: &str,
        base: &str,
    ) -> Result<Vec<ReportedPullRequest>, PullRequestTransportError> {
        let args = gh_list_args(repo, head, base);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let stdout = self.run_ok(&args, "")?;
        parse_list(&self.scanner, &self.kind(), repo, &stdout)
    }

    fn create(
        &mut self,
        repo: &GitHubRepo,
        payload: &PullRequestPayload,
    ) -> Result<ReportedPullRequest, PullRequestTransportError> {
        let args = gh_create_args(repo, payload);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let stdout = self.run_ok(&args, &payload.body)?;
        // `gh pr create` prints the new pull request's URL as its last line.
        let url = stdout
            .lines()
            .map(str::trim)
            .rfind(|line| !line.is_empty())
            .unwrap_or_default();
        if url.is_empty() {
            return Err(PullRequestTransportError {
                message: "`gh pr create` finished without printing the pull request's URL."
                    .to_string(),
            });
        }
        Ok(reported(
            &self.scanner,
            &self.kind(),
            repo,
            &json!({ "url": url }),
        ))
    }

    fn head_protected(&mut self, repo: &GitHubRepo, branch: &str) -> Option<bool> {
        let path = format!(
            "repos/{}/{}/branches/{}",
            repo.owner(),
            repo.name(),
            encode_branch(branch)
        );
        let execution = self.run(&["api", &path], "").ok()?;
        match (execution.termination, execution.exit_code) {
            (CommandTermination::Exited, Some(0)) => {
                serde_json::from_str::<Value>(&execution.stdout)
                    .ok()?
                    .get("protected")?
                    .as_bool()
            }
            // A branch the remote does not have yet is not protected.
            (CommandTermination::Exited, Some(_))
                if format!("{}\n{}", execution.stderr, execution.stdout).contains("HTTP 404") =>
            {
                Some(false)
            }
            _ => None,
        }
    }
}

/// `gh pr create`'s argv after the program. Values are attached with `=` so a
/// title starting with `-` stays a value; the body is read from stdin.
pub fn gh_create_args(repo: &GitHubRepo, payload: &PullRequestPayload) -> Vec<String> {
    let mut args = vec![
        "pr".to_string(),
        "create".to_string(),
        format!("--repo={}/{}", repo.owner(), repo.name()),
        format!("--base={}", payload.base),
        format!("--head={}", payload.head),
        format!("--title={}", payload.title),
        "--body-file=-".to_string(),
    ];
    if payload.draft {
        args.push("--draft".to_string());
    }
    args
}

/// `gh pr list`'s argv after the program: every state, this head and base.
pub fn gh_list_args(repo: &GitHubRepo, head: &str, base: &str) -> Vec<String> {
    vec![
        "pr".to_string(),
        "list".to_string(),
        format!("--repo={}/{}", repo.owner(), repo.name()),
        format!("--head={head}"),
        format!("--base={base}"),
        "--state=all".to_string(),
        "--json=number,url,state,isDraft".to_string(),
    ]
}

/// A branch name as one path segment's worth of URL: Git allows `#` and `%`
/// in names, which a URL path would read as syntax. `/` stays, as GitHub's
/// branch route expects it.
fn encode_branch(branch: &str) -> String {
    let mut encoded = String::with_capacity(branch.len());
    for byte in branch.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

// ---------------------------------------------------------------------------
// Responses
// ---------------------------------------------------------------------------

/// `url` as a link, when it is exactly `https://github.com/<owner>/<repo>/pull/<n>`
/// for `repo` (owner and name compared as GitHub does, ignoring case) and `n`
/// is `number` when one was reported. Returns the link and its number.
pub fn pull_request_link(
    repo: &GitHubRepo,
    url: &str,
    number: Option<u64>,
) -> Option<(String, u64)> {
    let rest = url.strip_prefix("https://github.com/")?;
    let mut parts = rest.split('/');
    let (owner, name, pull, digits) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some()
        || !owner.eq_ignore_ascii_case(repo.owner())
        || !name.eq_ignore_ascii_case(repo.name())
        || pull != "pull"
        || digits.is_empty()
        || !digits.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let parsed: u64 = digits.parse().ok()?;
    if parsed == 0 || parsed.to_string() != digits || number.is_some_and(|number| number != parsed)
    {
        return None;
    }
    Some((url.to_string(), parsed))
}

fn parse_list(
    scanner: &SecretScanner,
    kind: &PullRequestTransportKind,
    repo: &GitHubRepo,
    text: &str,
) -> Result<Vec<ReportedPullRequest>, PullRequestTransportError> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Ok(Vec::new());
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Array(items)) => Ok(items
            .iter()
            .filter(|item| item.is_object())
            .map(|item| reported(scanner, kind, repo, item))
            .collect()),
        _ => Err(unreadable(scanner, "the pull-request search", text)),
    }
}

/// One reported pull request from a response object: `number`, `html_url` or
/// `url`, `state`, and `draft` or `isDraft` (GitHub's MCP server and `gh`
/// name them differently).
fn reported(
    scanner: &SecretScanner,
    kind: &PullRequestTransportKind,
    repo: &GitHubRepo,
    item: &Value,
) -> ReportedPullRequest {
    let number = item.get("number").and_then(Value::as_u64);
    let url = item
        .get("html_url")
        .or_else(|| item.get("url"))
        .and_then(Value::as_str)
        .map(|url| scanner.redact(url.trim()).text);
    let link = url
        .as_deref()
        .and_then(|url| pull_request_link(repo, url, number));
    let state = item
        .get("state")
        .and_then(Value::as_str)
        .map(|state| scanner.redact(state.trim()).text.to_ascii_lowercase())
        .filter(|state| !state.is_empty() && state.chars().count() <= STATE_CHARS);
    let draft = item
        .get("draft")
        .or_else(|| item.get("isDraft"))
        .and_then(Value::as_bool);
    ReportedPullRequest {
        reported_by: kind.clone(),
        number: number.or(link.as_ref().map(|(_, number)| *number)),
        url,
        link: link.map(|(link, _)| link),
        state,
        draft,
    }
}

fn unreadable(scanner: &SecretScanner, what: &str, text: &str) -> PullRequestTransportError {
    PullRequestTransportError {
        message: format!(
            "{what} returned something that is not a pull-request response: {}",
            redacted_error(scanner, text)
        ),
    }
}

/// Redacted first, then bounded, so the cut never leaves part of a secret the
/// scanner would no longer recognise.
fn redacted_error(scanner: &SecretScanner, text: &str) -> String {
    let redacted = scanner.redact(text.trim()).text;
    if redacted.chars().count() <= ERROR_TEXT_CHARS {
        return redacted;
    }
    let kept: String = redacted.chars().take(ERROR_TEXT_CHARS).collect();
    format!("{kept}…")
}

fn first_line(primary: &str, secondary: &str, fallback: &str) -> String {
    primary
        .lines()
        .chain(secondary.lines())
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or(fallback)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_service::parse_github_remote;

    fn repo() -> GitHubRepo {
        parse_github_remote("https://github.com/acme/widget").unwrap()
    }

    #[test]
    fn only_a_pull_url_of_the_recorded_repository_is_a_link() {
        let repo = repo();
        let ok = "https://github.com/acme/widget/pull/42";
        assert_eq!(
            pull_request_link(&repo, ok, None),
            Some((ok.to_string(), 42))
        );
        assert_eq!(
            pull_request_link(&repo, ok, Some(42)).map(|l| l.1),
            Some(42)
        );
        assert_eq!(
            pull_request_link(&repo, "https://github.com/ACME/Widget/pull/7", None).map(|l| l.1),
            Some(7)
        );
        for foreign in [
            "https://github.com/acme/widget/pull/42?x=1",
            "https://github.com/acme/widget/pull/42/files",
            "https://github.com/acme/widget/pull/042",
            "https://github.com/acme/widget/pull/0",
            "https://github.com/acme/widget/issues/42",
            "https://github.com/evil/widget/pull/42",
            "https://github.com.evil.example/acme/widget/pull/42",
            "http://github.com/acme/widget/pull/42",
            "https://evil.example/acme/widget/pull/42",
            "javascript:alert(1)//https://github.com/acme/widget/pull/42",
        ] {
            assert_eq!(pull_request_link(&repo, foreign, None), None, "{foreign}");
        }
        assert_eq!(
            pull_request_link(&repo, ok, Some(41)),
            None,
            "number mismatch"
        );
    }

    #[test]
    fn gh_argv_attaches_values_and_never_carries_the_body() {
        let payload = PullRequestPayload {
            title: "--draft and more".to_string(),
            body: "secret-free body".to_string(),
            head: "feature/x".to_string(),
            base: "main".to_string(),
            draft: true,
        };
        let args = gh_create_args(&repo(), &payload);
        assert_eq!(
            args,
            [
                "pr",
                "create",
                "--repo=acme/widget",
                "--base=main",
                "--head=feature/x",
                "--title=--draft and more",
                "--body-file=-",
                "--draft"
            ]
        );
        assert!(!args.iter().any(|arg| arg.contains("secret-free body")));
        assert_eq!(
            gh_list_args(&repo(), "feature/x", "main"),
            [
                "pr",
                "list",
                "--repo=acme/widget",
                "--head=feature/x",
                "--base=main",
                "--state=all",
                "--json=number,url,state,isDraft"
            ]
        );
    }

    #[test]
    fn branch_names_are_encoded_for_the_api_path() {
        assert_eq!(encode_branch("feature/x-1.2_~"), "feature/x-1.2_~");
        assert_eq!(encode_branch("a#b%c"), "a%23b%25c");
    }

    #[test]
    fn responses_from_both_transports_read_the_same() {
        let scanner = SecretScanner::default();
        let mcp = PullRequestTransportKind::Mcp {
            server: "github".to_string(),
        };
        let list = parse_list(
            &scanner,
            &mcp,
            &repo(),
            r#"[{"number":3,"html_url":"https://github.com/acme/widget/pull/3","state":"open","draft":true}]"#,
        )
        .unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].number, Some(3));
        assert_eq!(list[0].draft, Some(true));
        assert_eq!(list[0].state.as_deref(), Some("open"));
        assert!(list[0].link.is_some());
        let gh = parse_list(
            &scanner,
            &PullRequestTransportKind::Gh,
            &repo(),
            r#"[{"number":4,"url":"https://github.com/acme/widget/pull/4","state":"MERGED","isDraft":false}]"#,
        )
        .unwrap();
        assert_eq!(gh[0].state.as_deref(), Some("merged"));
        assert_eq!(gh[0].draft, Some(false));
        assert!(
            parse_list(&scanner, &mcp, &repo(), "null")
                .unwrap()
                .is_empty()
        );
        assert!(parse_list(&scanner, &mcp, &repo(), "not json").is_err());
    }
}
