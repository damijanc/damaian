//! The computed read-only tool set MCP server mode exposes (spec 52 §5.2).
//!
//! Nothing here is a hand-written allow-list. The candidates come from the
//! in-app definitions whose decoded action is `ActionEffect::ReadOnly`
//! (spec 52 D2), plus the two server-only tools Task 4 adds. They are then
//! narrowed — never widened — by the repository's effective profile,
//! `allow_mcp_server`, and any active `before_tool` hook.

use crate::chat::{ActionEffect, ToolAction, decode_tool_call, decoded_action_for_definition};
use crate::config::{Config, HookEvent};
use crate::hash::repository_id_for_root;
use crate::hooks::{HookActivation, activation, ordered};
use crate::mcp_server::server_tools::{ServerOnlyTool, repository_map_text, symbol_matches_text};
use crate::mcp_server::{CallOutcome, ServedTool, ToolHandler};
use crate::mode::profile_permits;
use crate::model::{ToolCall, ToolDefinition};
use crate::secret_scanner::SecretScanner;
use crate::session::{MCP_SERVER_ORIGIN, Session, Task, TaskStatus};
use crate::workspace_engine::WorkspaceEngine;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// What a catalogue entry is: an in-app tool decoded to its action, or one of
/// the server-only tools.
///
/// Admission is by variant/discriminant, never by the client's name, so a name
/// that decodes outside the set is refused even if it resembles one of ours.
#[derive(Debug, Clone)]
enum CatalogueTool {
    InApp(ToolAction),
    ServerOnly(ServerOnlyTool),
}

/// One exposed tool, with the schema and description it is served with.
#[derive(Debug, Clone)]
struct CatalogueEntry {
    /// The schema and description served unchanged.
    definition: ToolDefinition,
    /// The decoded identity used for admission and profile narrowing.
    tool: CatalogueTool,
}

impl CatalogueEntry {
    fn matches_action(&self, action: &ToolAction) -> bool {
        matches!(
            &self.tool,
            CatalogueTool::InApp(entry)
                if std::mem::discriminant(entry) == std::mem::discriminant(action)
        )
    }

    fn matches_server_only(&self, tool: &ServerOnlyTool) -> bool {
        matches!(
            &self.tool,
            CatalogueTool::ServerOnly(entry)
                if std::mem::discriminant(entry) == std::mem::discriminant(tool)
        )
    }
}

/// The tool set one MCP server process may expose.
#[derive(Debug, Clone)]
pub struct ToolCatalogue {
    entries: Vec<CatalogueEntry>,
}

impl ToolCatalogue {
    /// Computes the exposed set for `repository_root` from the repository's
    /// effective configuration.
    pub fn for_repository(config: &Config, repository_root: impl AsRef<Path>) -> Self {
        let root = repository_root.as_ref();
        if !config.allow_mcp_server || has_active_before_tool_hook(config, root) {
            return Self {
                entries: Vec::new(),
            };
        }

        let capabilities = config.profile_capabilities();
        let mut entries: Vec<CatalogueEntry> =
            crate::chat::read_only_tool_definitions(&config.shell)
                .into_iter()
                .filter_map(|definition| {
                    let action = decoded_action_for_definition(&definition)?;
                    // The definition-level filter already proved this is a read.
                    // A future profile limit on reads therefore applies to server
                    // mode automatically (spec 52 §5.2).
                    profile_permits(&capabilities, &action, None)
                        .is_allowed()
                        .then_some(CatalogueEntry {
                            definition,
                            tool: CatalogueTool::InApp(action),
                        })
                })
                .collect();

        // The server-only tools are reads too, and join the same narrowing.
        // `profile_probe` asks the profile axis with an in-app read of the same
        // class, so a future limit on reads covers them without a second list;
        // its placeholder arguments never reach a dispatcher.
        for tool in ServerOnlyTool::all() {
            if profile_permits(&capabilities, &profile_probe(&tool), None).is_allowed() {
                entries.push(CatalogueEntry {
                    definition: tool.definition(),
                    tool: CatalogueTool::ServerOnly(tool),
                });
            }
        }

        Self { entries }
    }

    /// The tools as `tools/list` serves them, with the app's own schemas.
    pub fn tools(&self) -> Vec<ServedTool> {
        self.entries
            .iter()
            .map(|entry| {
                ServedTool::new(
                    entry.definition.name.clone(),
                    entry.definition.description.clone(),
                    schema_of(&entry.definition.parameters_json),
                )
            })
            .collect()
    }

    /// Whether a decoded in-app call belongs to the exposed set.
    ///
    /// Membership is the decoded action's variant, never the client's tool
    /// name: a name that decodes to something outside the set is refused even
    /// if it resembles one of ours.
    pub(crate) fn admits(&self, action: &ToolAction) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.matches_action(action))
    }

    /// Whether a decoded server-only call belongs to the exposed set.
    pub(crate) fn admits_server_only(&self, tool: &ServerOnlyTool) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.matches_server_only(tool))
    }
}

/// The in-app action that stands for a server-only tool on the profile axis.
///
/// Both server-only tools are reads, and no current capability limits a read.
/// Asking [`profile_permits`] with a read of the same class keeps a future read
/// limit applying here rather than silently exempting these two tools. The
/// values are placeholders and are never dispatched.
fn profile_probe(tool: &ServerOnlyTool) -> ToolAction {
    match tool {
        ServerOnlyTool::RepositoryMap => ToolAction::ListDirectory {
            dir: None,
            depth: None,
            worktree: None,
        },
        ServerOnlyTool::FindSymbol { .. } => ToolAction::SearchContent {
            pattern: String::new(),
            path_glob: None,
            max_matches: None,
            worktree: None,
        },
    }
}

/// A tool definition's `parameters_json` is a raw object string; the protocol
/// layer wants a `Value`. A malformed definition is still served with an empty
/// object rather than failing the listing, matching how the app would send it.
fn schema_of(parameters_json: &str) -> Value {
    serde_json::from_str(parameters_json)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({ "type": "object", "properties": {} }))
}

/// Whether a `before_tool` hook would run for repository calls and is active.
///
/// Hooks have no declarative matcher: every enabled `before_tool` hook is
/// invoked for every tool call and decides from the payload. The server runs
/// no command (spec 52 D7), so it cannot know which calls such a hook would
/// allow; the narrow answer is to expose nothing rather than serve a call
/// unhooked. Repository hooks the user has not reviewed (or has declined, or
/// whose definition changed) do not run in the app and so do not narrow here.
fn has_active_before_tool_hook(config: &Config, repository_root: &Path) -> bool {
    let repository_id = repository_id_for_root(repository_root);
    ordered(&config.hooks, HookEvent::BeforeTool)
        .into_iter()
        .any(|hook| {
            activation(config, hook, &repository_id, repository_root) == HookActivation::Active
        })
}

/// Longest client-supplied tool name used in a recorded summary or audit
/// field, in characters. A client controls the name; the record is not a place
/// to replay an unbounded request.
const MAX_TOOL_NAME_CHARS: usize = 200;

/// Longest redacted argument JSON written to the audit log, in characters.
/// A call's arguments can be almost as large as the protocol line cap, and the
/// audit log is a record of what happened, not a second copy of the request.
const MAX_AUDIT_ARGUMENT_CHARS: usize = 4_000;

/// Longest client name kept in a session title, matching the protocol layer's
/// cap so a title a handler is given directly is bounded too.
const MAX_CLIENT_NAME_CHARS: usize = 80;

/// One server connection's tool handler (spec 52 §5.4, §5.5).
///
/// The handler owns the connection's recording state. It creates the hidden
/// `mcp_server` session on the first `tools/call` (not on `initialize`, so a
/// client that only lists leaves nothing behind), records every call in it as
/// the agent's tool rounds are recorded, and writes one `mcp_server_call`
/// audit event per call (spec 52 D5, D6).
pub struct ServerHandler {
    catalogue: ToolCatalogue,
    engine: WorkspaceEngine,
    scanner: SecretScanner,
    repository_root: PathBuf,
    repository_id: String,
    client_name: String,
    refused_repository_keys: Vec<String>,
    session: Option<Session>,
    task: Option<Task>,
    stopped: bool,
}

/// What one dispatched call produced: the one-line summary the session view
/// shows, the redacted result text, and whether the result is a failure.
struct CallRecord {
    summary: String,
    content: String,
    failed: bool,
}

impl CallRecord {
    fn success(summary: String, content: String) -> Self {
        Self {
            summary,
            content,
            failed: false,
        }
    }

    fn failure(summary: String, content: String) -> Self {
        Self {
            summary,
            content,
            failed: true,
        }
    }
}

impl ServerHandler {
    /// Builds a handler over `engine` for the fixed `repository_root`.
    ///
    /// `refused_repository_keys` are the repository config keys the load
    /// refused; they are recorded in `mcp_server_started` so the audit log
    /// shows what the repository asked for and did not get (spec 52 §5.5).
    pub fn new(
        engine: &WorkspaceEngine,
        repository_root: impl AsRef<Path>,
        refused_repository_keys: Vec<String>,
    ) -> crate::error::Result<Self> {
        let repository_root = repository_root.as_ref().to_path_buf();
        let mut engine = engine.clone();
        // Spec 52 D8: this clone may never download an embedding model.
        engine.chat_orchestrator.enable_mcp_server_mode();
        let catalogue = ToolCatalogue::for_repository(&engine.config, &repository_root);
        let scanner = engine.scanner.clone();
        let repository_id = repository_id_for_root(&repository_root);
        let handler = Self {
            catalogue,
            engine,
            scanner,
            repository_root,
            repository_id,
            client_name: String::new(),
            refused_repository_keys,
            session: None,
            task: None,
            stopped: false,
        };
        handler.record_started()?;
        Ok(handler)
    }

    /// The `mcp_server_started` audit event: repository, process, the exposed
    /// tool names and any refused repository keys.
    fn record_started(&self) -> crate::error::Result<()> {
        let tools = self
            .catalogue
            .tools()
            .into_iter()
            .map(|tool| tool.name)
            .collect::<Vec<_>>()
            .join(", ");
        self.engine.audit_log.record(
            "mcp_server_started",
            &[
                ("repositoryId", self.repository_id.clone()),
                ("pid", std::process::id().to_string()),
                ("tools", tools),
                (
                    "refusedRepositoryKeys",
                    self.refused_repository_keys.join(", "),
                ),
                ("transport", "stdio".to_string()),
            ],
        )?;
        Ok(())
    }

    /// Creates the connection's session and task on the first call.
    ///
    /// Returns the ids so callers can record a call without holding a borrow
    /// of `self` across a dispatch that mutates the engine.
    fn ensure_session(&mut self) -> crate::error::Result<(String, String)> {
        if let (Some(session), Some(task)) = (&self.session, &self.task) {
            return Ok((session.id.clone(), task.id.clone()));
        }
        let title = if self.client_name.is_empty() {
            "MCP server connection".to_string()
        } else {
            format!("MCP server: {}", self.client_name)
        };
        let session = self.engine.session_store.create_session_with_origin(
            &self.repository_id,
            &title,
            MCP_SERVER_ORIGIN,
        )?;
        // The task stands for the connection, not a model turn, so its prompt
        // names that rather than pretending a user asked something.
        let task = self.engine.session_store.create_task(
            &session.id,
            "MCP server connection",
            "mcp_server",
            "none",
        )?;
        let ids = (session.id.clone(), task.id.clone());
        self.session = Some(session);
        self.task = Some(task);
        Ok(ids)
    }

    /// Records one call's summary and redacted result in the server session,
    /// through the same message events an agent tool round uses.
    fn record_messages(
        &self,
        session_id: &str,
        task_id: &str,
        summary: &str,
        content: &str,
    ) -> crate::error::Result<()> {
        self.engine.session_store.append_message(
            session_id,
            Some(task_id),
            "assistant",
            summary,
        )?;
        self.engine
            .session_store
            .append_message(session_id, Some(task_id), "tool", content)?;
        Ok(())
    }

    /// One `mcp_server_call` audit event, carrying the attribution D6 names.
    fn audit_call(
        &self,
        name: &str,
        arguments: &str,
        failed: bool,
        session_id: &str,
        task_id: &str,
    ) -> crate::error::Result<()> {
        self.engine.audit_log.record(
            "mcp_server_call",
            &[
                ("tool", name.to_string()),
                ("arguments", arguments.to_string()),
                (
                    "outcome",
                    if failed { "error" } else { "success" }.to_string(),
                ),
                ("sessionId", session_id.to_string()),
                ("taskId", task_id.to_string()),
                ("transport", "stdio".to_string()),
                ("pid", std::process::id().to_string()),
                ("clientName", self.client_name.clone()),
                ("repositoryId", self.repository_id.clone()),
            ],
        )?;
        Ok(())
    }

    /// Arguments as the audit log stores them: redacted, then bounded so one
    /// request cannot fill the log.
    fn redacted_arguments(&self, arguments: &Value) -> String {
        let raw = arguments.to_string();
        let redacted = self.scanner.redact(&raw).text;
        if redacted.chars().count() <= MAX_AUDIT_ARGUMENT_CHARS {
            return redacted;
        }
        let mut bounded: String = redacted.chars().take(MAX_AUDIT_ARGUMENT_CHARS).collect();
        bounded.push('…');
        bounded
    }

    /// Closes the connection: the task becomes terminal and the stop is
    /// audited. Called by the protocol layer on a clean EOF; a killed process
    /// never reaches it, so its task stays open — hidden by the origin filter
    /// and never shown as interrupted user work (spec 52 D5).
    fn finish_connection(&mut self) {
        if let Some(task) = self.task.as_ref() {
            let _ = self
                .engine
                .session_store
                .update_task_status(task, TaskStatus::Complete, None);
        }
        if self.stopped {
            return;
        }
        self.stopped = true;
        let _ = self.engine.audit_log.record(
            "mcp_server_stopped",
            &[
                ("repositoryId", self.repository_id.clone()),
                ("pid", std::process::id().to_string()),
                (
                    "sessionId",
                    self.session
                        .as_ref()
                        .map(|session| session.id.clone())
                        .unwrap_or_default(),
                ),
                (
                    "taskId",
                    self.task
                        .as_ref()
                        .map(|task| task.id.clone())
                        .unwrap_or_default(),
                ),
                ("clientName", self.client_name.clone()),
                ("transport", "stdio".to_string()),
            ],
        );
    }

    fn redacted(&self, text: &str) -> String {
        self.scanner.redact(text).text
    }

    fn unavailable(&self, name: &str) -> String {
        self.redacted(&format!(
            "No tool named `{name}` is available in MCP server mode. MCP server mode exposes \
             read-only tools only."
        ))
    }

    fn failed(&self, name: &str, text: String) -> CallRecord {
        CallRecord::failure(
            self.redacted(&format!("Attempted to call `{name}`.")),
            self.redacted(&text),
        )
    }

    fn dispatch(&mut self, name: &str, arguments: &Value) -> CallRecord {
        let call = ToolCall {
            id: String::new(),
            name: name.to_string(),
            arguments_json: arguments.to_string(),
        };
        match decode_tool_call(&call) {
            Ok(Some(action)) => self.call_in_app(name, action),
            Ok(None) => self.call_server_only(name, arguments),
            Err(error) => self.failed(
                name,
                format!("The `{name}` call was rejected before execution: {error}"),
            ),
        }
    }

    fn call_in_app(&mut self, name: &str, action: ToolAction) -> CallRecord {
        if !self.catalogue.admits(&action) {
            return self.failed(name, self.unavailable(name));
        }

        let session = self
            .session
            .as_ref()
            .expect("ensure_session runs before dispatch");
        let task = self
            .task
            .as_ref()
            .expect("ensure_session runs before dispatch");
        let (summary, content, outcome) = self
            .engine
            .chat_orchestrator
            .dispatch_mcp_read_only_action(&self.repository_root, session, task, &action);
        let failed = !matches!(
            outcome,
            crate::chat::ActionOutcome::Ok
                | crate::chat::ActionOutcome::FileRead { .. }
                | crate::chat::ActionOutcome::CommandExit(Some(0), _)
        );
        CallRecord {
            summary: self.redacted(&summary),
            content: self.redacted(&content),
            failed,
        }
    }

    fn call_server_only(&mut self, name: &str, arguments: &Value) -> CallRecord {
        let Some(decoded) = ServerOnlyTool::decode(name, arguments) else {
            return self.failed(name, self.unavailable(name));
        };
        let tool = match decoded {
            Ok(tool) => tool,
            Err(error) => {
                return self.failed(
                    name,
                    format!("The `{name}` call was rejected before execution: {error}"),
                );
            }
        };
        if !self.catalogue.admits_server_only(&tool) {
            return self.failed(name, self.unavailable(name));
        }
        // Defence in depth, like the in-app dispatcher's check: the catalogue
        // already admits only classified reads.
        if tool.effect() != ActionEffect::ReadOnly {
            return self.failed(
                name,
                "Refused: MCP server mode exposes read-only tools only.".to_string(),
            );
        }
        self.dispatch_server_only(tool)
    }

    fn dispatch_server_only(&mut self, tool: ServerOnlyTool) -> CallRecord {
        match tool {
            ServerOnlyTool::RepositoryMap => {
                match self.engine.repository_map(&self.repository_root) {
                    Ok((map, load)) => CallRecord::success(
                        "Read the repository map.".to_string(),
                        self.redacted(&repository_map_text(&map, &load)),
                    ),
                    Err(error) => self.failed(
                        "repository_map",
                        format!("Cannot read the repository map: {error}"),
                    ),
                }
            }
            ServerOnlyTool::FindSymbol { query, limit } => {
                match self
                    .engine
                    .find_symbols(&self.repository_root, &query, limit)
                {
                    Ok(matches) => CallRecord::success(
                        self.redacted(&format!("Find symbols matching `{query}`.")),
                        self.redacted(&symbol_matches_text(&matches)),
                    ),
                    Err(error) => {
                        self.failed("find_symbol", format!("Cannot search symbols: {error}"))
                    }
                }
            }
        }
    }
}

impl ToolHandler for ServerHandler {
    fn list(&self) -> Vec<ServedTool> {
        self.catalogue.tools()
    }

    fn call(&mut self, name: &str, arguments: Value) -> CallOutcome {
        // Client text is data: bound the name before it reaches a recorded
        // summary or the audit log, and never let it choose a repository.
        let name: String = name.chars().take(MAX_TOOL_NAME_CHARS).collect();
        let (session_id, task_id) = match self.ensure_session() {
            Ok(ids) => ids,
            Err(error) => {
                return CallOutcome::Error(self.redacted(&format!(
                    "The `{name}` call could not be recorded in a session: {error}"
                )));
            }
        };
        let arguments_for_audit = self.redacted_arguments(&arguments);
        let record = self.dispatch(&name, &arguments);
        let recording_error = self
            .record_messages(&session_id, &task_id, &record.summary, &record.content)
            .err()
            .or_else(|| {
                self.audit_call(
                    &name,
                    &arguments_for_audit,
                    record.failed,
                    &session_id,
                    &task_id,
                )
                .err()
            });
        if let Some(error) = recording_error {
            return CallOutcome::Error(self.redacted(&format!(
                "The `{name}` call ran but could not be recorded: {error}"
            )));
        }
        if record.failed {
            CallOutcome::Error(record.content)
        } else {
            CallOutcome::Success(record.content)
        }
    }

    fn initialized(&mut self, client_name: &str) {
        let redacted = self.redacted(client_name);
        self.client_name = redacted.chars().take(MAX_CLIENT_NAME_CHARS).collect();
    }

    fn finished(&mut self) {
        self.finish_connection();
    }

    fn redact(&self, text: &str) -> String {
        self.redacted(text)
    }
}
