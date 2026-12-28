//! The two tools that exist only in MCP server mode (spec 52 Task 4, req 10).
//!
//! `repository_map` and `find_symbol` read the stored map and symbol index
//! through [`WorkspaceEngine`](crate::workspace_engine::WorkspaceEngine). They
//! never call `symbol_search`, `symbol_references` or anything else that
//! touches a [`LanguageServerHub`](crate::lsp::LanguageServerHub):
//! a server process starts no configured process and reaches no network.
//!
//! The enum's exhaustive [`ServerOnlyTool::effect`] is the classification that
//! keeps this true. A new server-only tool cannot compile until it is placed
//! there, and the catalogue admits only [`ActionEffect::ReadOnly`].

use crate::chat::ActionEffect;
use crate::model::ToolDefinition;
use crate::repository_map::{
    ExclusionReason, MapLoad, RebuildReason, RepositoryMap, RootEvidence, RootOverride,
};
use crate::symbol_index::SymbolMatch;
use serde_json::Value;

/// How many matches `find_symbol` returns, matching `damaian symbols`.
pub(crate) const SYMBOL_LIMIT: usize = 50;

/// A tool that exists only in MCP server mode, decoded from a client call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ServerOnlyTool {
    RepositoryMap,
    FindSymbol { query: String, limit: usize },
}

impl ServerOnlyTool {
    /// Every server-only tool, with placeholder arguments for listing.
    ///
    /// The placeholder values never reach a dispatcher: `tools/list` reads only
    /// [`Self::definition`], and a call is decoded from the client's arguments.
    pub(crate) fn all() -> [Self; 2] {
        [
            Self::RepositoryMap,
            Self::FindSymbol {
                query: String::new(),
                limit: SYMBOL_LIMIT,
            },
        ]
    }

    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::RepositoryMap => "repository_map",
            Self::FindSymbol { .. } => "find_symbol",
        }
    }

    /// The schema and description this tool is served with.
    ///
    /// These are server-only descriptions rather than in-app ones: the app
    /// offers neither tool, so there is no existing definition to reuse.
    pub(crate) fn definition(&self) -> ToolDefinition {
        match self {
            Self::RepositoryMap => ToolDefinition {
                name: self.name().to_string(),
                description: "Read the repository's map: its project roots (monorepo packages), each root's languages and detected commands, and the excluded vendor or build directories. Derived from the local index; starts no language server and reads no file the path policy restricts.".to_string(),
                parameters_json: "{\"type\":\"object\",\"properties\":{},\"required\":[]}".to_string(),
            },
            Self::FindSymbol { .. } => ToolDefinition {
                name: self.name().to_string(),
                description: "Find a symbol (function, type, constant, and so on) by name in the repository's symbol index. Returns each match's kind, path, line and provenance; a heuristic entry is a guess from source text. Reads the local index only and starts no language server.".to_string(),
                parameters_json: "{\"type\":\"object\",\"properties\":{\"query\":{\"type\":\"string\",\"description\":\"Symbol name or prefix to match\"},\"limit\":{\"type\":\"integer\",\"description\":\"Maximum matches to return, up to 50; defaults to 50\"}},\"required\":[\"query\"]}".to_string(),
            },
        }
    }

    /// Decodes a call by name.
    ///
    /// `None` means the name is not a server-only tool. `Some(Err)` means it is
    /// one of ours but the arguments are unusable; the caller returns that as a
    /// tool error rather than reaching a dispatcher.
    pub(crate) fn decode(name: &str, arguments: &Value) -> Option<Result<Self, String>> {
        match name {
            "repository_map" => Some(Ok(Self::RepositoryMap)),
            "find_symbol" => {
                let query = arguments
                    .get("query")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|query| !query.is_empty());
                let Some(query) = query else {
                    return Some(Err(
                        "`find_symbol` requires a non-empty `query` argument.".to_string()
                    ));
                };
                // Match the CLI's cap and its default; a larger limit cannot
                // make one call more expensive than `damaian symbols`.
                let limit = arguments
                    .get("limit")
                    .and_then(Value::as_u64)
                    .and_then(|value| usize::try_from(value).ok())
                    .filter(|value| *value > 0)
                    .unwrap_or(SYMBOL_LIMIT)
                    .min(SYMBOL_LIMIT);
                Some(Ok(Self::FindSymbol {
                    query: query.to_string(),
                    limit,
                }))
            }
            _ => None,
        }
    }

    /// What dispatching this tool can change.
    ///
    /// Exhaustive on purpose, like `action_effect` for in-app tools: both read
    /// the local index and write nothing, so both are [`ActionEffect::ReadOnly`].
    /// A new variant must be classified here before it compiles.
    pub(crate) fn effect(&self) -> ActionEffect {
        match self {
            Self::RepositoryMap | Self::FindSymbol { .. } => ActionEffect::ReadOnly,
        }
    }
}

/// The map as text: one line per root and exclusion, after a line saying
/// whether the stored map was reused or why it was rebuilt.
pub(crate) fn repository_map_text(map: &RepositoryMap, load: &MapLoad) -> String {
    let mut output = match load {
        MapLoad::Reused => "map reused (inputs unchanged)\n".to_string(),
        MapLoad::Built => "map built (none stored)\n".to_string(),
        MapLoad::Rebuilt { reason } => match reason {
            RebuildReason::Corrupt => "map rebuilt: the stored map was unreadable\n".to_string(),
            RebuildReason::SchemaMismatch { found } => format!(
                "map rebuilt: the stored map was schema version {found}, this build reads {}\n",
                map.schema_version
            ),
            RebuildReason::Stale => {
                "map rebuilt: the repository or its config changed\n".to_string()
            }
        },
    };
    output.push_str(&format!("{} roots\n", map.roots.len()));
    for root in &map.roots {
        let path = if root.path.is_empty() {
            "."
        } else {
            &root.path
        };
        let evidence = match &root.detected_by {
            RootEvidence::RepositoryRoot => "repository root".to_string(),
            RootEvidence::Manifest { path } => path.clone(),
            RootEvidence::Repository => "repository".to_string(),
            RootEvidence::UserOverride => "added by you".to_string(),
        };
        if root.user_override == Some(RootOverride::Removed) {
            output.push_str(&format!("  {path}  ({evidence}, removed by you)\n"));
            continue;
        }
        let commands = root
            .commands
            .iter()
            .map(|command| command.command.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        output.push_str(&format!(
            "  {path}  ({evidence})  languages: {}  commands: {}\n",
            or_none(&root.languages.join(", ")),
            or_none(&commands)
        ));
    }
    for excluded in &map.excluded {
        let reason = match excluded.reason {
            ExclusionReason::Vendor => "vendor or build output",
            ExclusionReason::BelowDepthCeiling => "below the depth ceiling",
            ExclusionReason::InvalidOverride => "override not applied",
        };
        output.push_str(&format!("  excluded {}  ({reason})\n", excluded.path));
    }
    output
}

/// The matches as text: `name  kind  path:line  root  provenance`, one per
/// line. Provenance is always printed, so a heuristic is never shown as fact.
pub(crate) fn symbol_matches_text(matches: &[SymbolMatch]) -> String {
    if matches.is_empty() {
        return "no matching symbols\n".to_string();
    }
    let mut output = String::new();
    for found in matches {
        let symbol = &found.symbol;
        let root = if symbol.root_path.is_empty() {
            "."
        } else {
            &symbol.root_path
        };
        output.push_str(&format!(
            "{}  {}  {}:{}  {root}  {}\n",
            symbol.name,
            symbol.kind.as_str(),
            symbol.path,
            symbol.line,
            symbol.provenance.as_str()
        ));
    }
    output
}

fn or_none(value: &str) -> &str {
    if value.is_empty() { "none" } else { value }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn find_symbol_defaults_and_caps_its_limit() {
        for arguments in [
            json!({ "query": "alpha" }),
            json!({ "query": "alpha", "limit": 0 }),
            json!({ "query": "alpha", "limit": 10_000 }),
        ] {
            match ServerOnlyTool::decode("find_symbol", &arguments) {
                Some(Ok(ServerOnlyTool::FindSymbol { limit, .. })) => {
                    assert_eq!(limit, SYMBOL_LIMIT);
                }
                other => panic!("unexpected decode: {other:?}"),
            }
        }
    }

    #[test]
    fn find_symbol_requires_a_non_empty_query() {
        for arguments in [json!({}), json!({ "query": "" }), json!({ "query": "   " })] {
            assert!(
                matches!(
                    ServerOnlyTool::decode("find_symbol", &arguments),
                    Some(Err(_))
                ),
                "unexpected decode: {arguments}"
            );
        }
    }
}
