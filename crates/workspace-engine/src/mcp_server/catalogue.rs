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
use crate::session::{Session, Task};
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

/// One server connection's tool handler (spec 52 §5.4).
///
/// Task 3 carries the session and task it was given. Task 5 creates them on
/// the first call and records each call; Task 4 adds the two server-only tools
/// to the same catalogue and dispatch.
pub struct ServerHandler {
    catalogue: ToolCatalogue,
    engine: WorkspaceEngine,
    scanner: SecretScanner,
    repository_root: PathBuf,
    session: Session,
    task: Task,
}

impl ServerHandler {
    /// Builds a handler over `engine` for the fixed `repository_root`.
    pub fn new(
        engine: &WorkspaceEngine,
        repository_root: impl AsRef<Path>,
        session: Session,
        task: Task,
    ) -> Self {
        let repository_root = repository_root.as_ref().to_path_buf();
        let mut engine = engine.clone();
        // Spec 52 D8: this clone may never download an embedding model.
        engine.chat_orchestrator.enable_mcp_server_mode();
        let catalogue = ToolCatalogue::for_repository(&engine.config, &repository_root);
        let scanner = engine.scanner.clone();
        Self {
            catalogue,
            engine,
            scanner,
            repository_root,
            session,
            task,
        }
    }
}

impl ToolHandler for ServerHandler {
    fn list(&self) -> Vec<ServedTool> {
        self.catalogue.tools()
    }

    fn call(&mut self, name: &str, arguments: Value) -> CallOutcome {
        let call = ToolCall {
            id: String::new(),
            name: name.to_string(),
            arguments_json: arguments.to_string(),
        };
        match decode_tool_call(&call) {
            Ok(Some(action)) => self.call_in_app(name, action),
            Ok(None) => self.call_server_only(name, &arguments),
            Err(error) => CallOutcome::Error(self.redacted(&format!(
                "The `{name}` call was rejected before execution: {error}"
            ))),
        }
    }

    fn redact(&self, text: &str) -> String {
        self.redacted(text)
    }
}

impl ServerHandler {
    fn call_in_app(&mut self, name: &str, action: ToolAction) -> CallOutcome {
        if !self.catalogue.admits(&action) {
            return CallOutcome::Error(self.unavailable(name));
        }

        let (_, content, outcome) = self.engine.chat_orchestrator.dispatch_mcp_read_only_action(
            &self.repository_root,
            &self.session,
            &self.task,
            &action,
        );
        let content = self.redacted(&content);
        match outcome {
            crate::chat::ActionOutcome::Ok | crate::chat::ActionOutcome::FileRead { .. } => {
                CallOutcome::Success(content)
            }
            crate::chat::ActionOutcome::CommandExit(Some(0), _) => CallOutcome::Success(content),
            crate::chat::ActionOutcome::CommandExit(_, _)
            | crate::chat::ActionOutcome::Failed
            | crate::chat::ActionOutcome::Cancelled => CallOutcome::Error(content),
        }
    }

    fn call_server_only(&mut self, name: &str, arguments: &Value) -> CallOutcome {
        let Some(decoded) = ServerOnlyTool::decode(name, arguments) else {
            return CallOutcome::Error(self.unavailable(name));
        };
        let tool = match decoded {
            Ok(tool) => tool,
            Err(error) => {
                return CallOutcome::Error(self.redacted(&format!(
                    "The `{name}` call was rejected before execution: {error}"
                )));
            }
        };
        if !self.catalogue.admits_server_only(&tool) {
            return CallOutcome::Error(self.unavailable(name));
        }
        // Defence in depth, like the in-app dispatcher's check: the catalogue
        // already admits only classified reads.
        if tool.effect() != ActionEffect::ReadOnly {
            return CallOutcome::Error(
                self.redacted("Refused: MCP server mode exposes read-only tools only."),
            );
        }
        self.dispatch_server_only(tool)
    }

    fn dispatch_server_only(&mut self, tool: ServerOnlyTool) -> CallOutcome {
        match tool {
            ServerOnlyTool::RepositoryMap => {
                match self.engine.repository_map(&self.repository_root) {
                    Ok((map, load)) => {
                        CallOutcome::Success(self.redacted(&repository_map_text(&map, &load)))
                    }
                    Err(error) => CallOutcome::Error(
                        self.redacted(&format!("Cannot read the repository map: {error}")),
                    ),
                }
            }
            ServerOnlyTool::FindSymbol { query, limit } => {
                match self
                    .engine
                    .find_symbols(&self.repository_root, &query, limit)
                {
                    Ok(matches) => {
                        CallOutcome::Success(self.redacted(&symbol_matches_text(&matches)))
                    }
                    Err(error) => CallOutcome::Error(
                        self.redacted(&format!("Cannot search symbols: {error}")),
                    ),
                }
            }
        }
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
}
