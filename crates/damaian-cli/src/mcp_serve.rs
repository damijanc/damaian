//! `damaian mcp-serve --repository <path>` (spec 52 Task 6, context D1, D9).
//!
//! The repository is fixed by the launching argument and is never reachable
//! from the wire. Stdout carries protocol messages only; every diagnostic goes
//! to stderr.
//!
//! Unlike the other subcommands this one is passive at launch: it refuses a
//! data directory whose schema is not current instead of migrating it, and
//! skips spec 46's orphan sweep, because a process another tool started is not
//! the one to kill Damaian's orphans (spec 52 §5.1). It also never resolves a
//! model credential or reads the Keychain.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use workspace_engine::mcp_server::{ServerHandler, serve};
use workspace_engine::{CURRENT_DATA_SCHEMA_VERSION, ClientError, Config, Result, WorkspaceEngine};

/// The subcommand token `main` recognises before its usual startup steps.
const COMMAND: &str = "mcp-serve";

/// The data directory marker, in the same flat format as the engine's
/// `data_schema` module. This module reads it without writing: the task
/// deliberately does not go through the migrating entry point.
const MARKER_FILE: &str = "schema.conf";
const VERSION_KEY: &str = "schema_version";

/// Whether `args` (the program arguments without `argv[0]`) invoke this
/// subcommand. `--no-color` is the only global flag that may precede it.
pub fn is_invoked(args: &[String]) -> bool {
    args.iter()
        .find(|arg| arg.as_str() != "--no-color")
        .is_some_and(|arg| arg.as_str() == COMMAND)
}

/// Parses the repository from `damaian [--no-color] mcp-serve --repository <path>`.
fn repository_from_args(args: &[String]) -> Result<PathBuf> {
    let mut tokens = args
        .iter()
        .skip_while(|arg| arg.as_str() != COMMAND)
        .skip(1);
    let mut repository: Option<PathBuf> = None;
    while let Some(token) = tokens.next() {
        let token = token.as_str();
        let value = if token == "--repository" {
            Some(
                tokens
                    .next()
                    .ok_or_else(|| invalid("`--repository` needs a <path>"))?
                    .as_str(),
            )
        } else {
            token.strip_prefix("--repository=")
        };
        if let Some(value) = value {
            if repository.is_some() {
                return Err(invalid("`--repository` may be given only once"));
            }
            repository = Some(PathBuf::from(value));
        } else if token != "--no-color" {
            return Err(invalid(format!("Unknown argument for mcp-serve: {token}")));
        }
    }
    repository.ok_or_else(|| invalid("damaian mcp-serve requires --repository <path>"))
}

/// Refuses a data directory whose schema is not current, without migrating it.
///
/// A launch started by another tool must not bring an older directory forward;
/// it either finds this build's layout or stops before answering `initialize`.
fn verify_data_dir_schema_without_migrating(data_dir: &Path) -> Result<()> {
    let marker = data_dir.join(MARKER_FILE);
    let content = match fs::read_to_string(&marker) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(invalid(format!(
                "MCP server mode needs an initialized data directory, and {} has no schema \
                 marker. It does not create or migrate one; run any other Damaian command once, \
                 then start the server again.",
                data_dir.display()
            )));
        }
        Err(error) => {
            return Err(ClientError::Io(format!(
                "Cannot read {}: {error}",
                marker.display()
            )));
        }
    };

    let Some(recorded) = recorded_version(&content) else {
        return Err(invalid(format!(
            "The data directory at {} has a schema marker without a readable {VERSION_KEY}. \
             Nothing in it was changed. Run a version of Damaian that wrote it, or point \
             DAMAIAN_DATA_DIR at a different directory.",
            data_dir.display()
        )));
    };
    if recorded.parse::<u32>() == Ok(CURRENT_DATA_SCHEMA_VERSION) {
        return Ok(());
    }
    Err(invalid(format!(
        "The data directory at {} declares data schema version \"{recorded}\", and this version \
         of Damaian supports version {CURRENT_DATA_SCHEMA_VERSION}. Nothing in it was changed. \
         MCP server mode does not migrate a data directory; run a version of Damaian that \
         supports it, or point DAMAIAN_DATA_DIR at a different directory.",
        data_dir.display()
    )))
}

/// The value of the marker's `schema_version` line, if it has one.
fn recorded_version(content: &str) -> Option<&str> {
    content.lines().find_map(|line| {
        let line = line.trim();
        if line.starts_with('#') {
            return None;
        }
        line.strip_prefix(VERSION_KEY)?
            .trim_start()
            .strip_prefix('=')
            .map(str::trim)
    })
}

fn invalid(message: impl Into<String>) -> ClientError {
    ClientError::InvalidInput(message.into())
}

/// Runs the subcommand: configuration, launch checks, then the stdio loop.
pub fn run(args: &[String]) -> Result<()> {
    let repository_arg = repository_from_args(args)?;
    let (config, report) = Config::load_for_repository_reporting(Some(repository_arg.as_path()))?;

    // No migration and no sweep: see this module's header.
    verify_data_dir_schema_without_migrating(&config.data_dir)?;

    if !config.allow_mcp_server {
        return Err(ClientError::AccessDenied(format!(
            "MCP server mode is disabled by `allow_mcp_server` for {}. It can be turned off by the \
             user's configuration, a selected profile, or the repository; this process starts no \
             server.",
            repository_arg.display()
        )));
    }

    // Building the engine resolves no model credential and touches no Keychain.
    let engine = WorkspaceEngine::new_with_report(config, &report);
    let repository_root = engine
        .path_policy
        .canonical_root(&repository_arg)
        .map_err(|error| {
            ClientError::AccessDenied(format!(
                "MCP server mode cannot serve `{}`: {error}. The repository must exist and \
                     lie inside an allowed root.",
                repository_arg.display()
            ))
        })?;

    let refused_repository_keys = report
        .rejected_key_names()
        .into_iter()
        .map(str::to_string)
        .collect::<Vec<_>>();
    if !refused_repository_keys.is_empty() {
        eprintln!(
            "Refused repository configuration keys: {}",
            refused_repository_keys.join(", ")
        );
    }

    let mut handler = ServerHandler::new(&engine, &repository_root, refused_repository_keys)?;
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    serve(stdin.lock(), &mut stdout, &mut handler)
        .map_err(|error| ClientError::Io(format!("MCP server mode stopped: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_the_subcommand_after_the_global_flag() {
        let args = ["--no-color", "mcp-serve", "--repository", "/tmp/repo"]
            .map(str::to_string)
            .to_vec();
        assert!(is_invoked(&args));
        let args = ["read", "mcp-serve", "file"].map(str::to_string).to_vec();
        assert!(!is_invoked(&args));
    }

    #[test]
    fn parses_the_repository_argument_in_both_forms() {
        let spaced = ["mcp-serve", "--repository", "/tmp/repo"]
            .map(str::to_string)
            .to_vec();
        assert_eq!(
            repository_from_args(&spaced).unwrap(),
            PathBuf::from("/tmp/repo")
        );
        let joined = ["mcp-serve", "--repository=/tmp/repo"]
            .map(str::to_string)
            .to_vec();
        assert_eq!(
            repository_from_args(&joined).unwrap(),
            PathBuf::from("/tmp/repo")
        );
        let missing = ["mcp-serve"].map(str::to_string).to_vec();
        assert!(repository_from_args(&missing).is_err());
    }

    #[test]
    fn finds_the_recorded_schema_version() {
        assert_eq!(recorded_version("schema_version=1\n"), Some("1"));
        assert_eq!(
            recorded_version("# written by an older build\nschema_version = 2"),
            Some("2")
        );
        assert_eq!(recorded_version("#schema_version=1\n"), None);
        assert_eq!(recorded_version("other=1\n"), None);
    }
}
