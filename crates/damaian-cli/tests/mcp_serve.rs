//! End-to-end tests for `damaian mcp-serve` (spec 52 Task 6).
//!
//! These drive the built binary over pipes with a temporary `DAMAIAN_DATA_DIR`
//! and a fixture repository. Nothing here reaches the network or the user's
//! checkout, and no test starts a model.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};
use workspace_engine::{
    ArchivedFilter, CURRENT_DATA_SCHEMA_VERSION, Config, MCP_SERVER_ORIGIN, OriginFilter,
    SessionStore, USER_ORIGIN, WorkspaceEngine, repository_id_for_root,
};

struct Fixture {
    repo: PathBuf,
    data: PathBuf,
}

fn temp_dir(name: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock should work")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("damaian-cli-mcp-{name}-{stamp}"));
    fs::create_dir_all(&dir).expect("temp dir should be created");
    dir
}

fn write_schema(data: &Path, version: u32) {
    fs::create_dir_all(data).expect("data dir should be created");
    fs::write(
        data.join("schema.conf"),
        format!("schema_version={version}\n"),
    )
    .expect("schema marker should be written");
}

fn fixture(name: &str) -> Fixture {
    let repo = temp_dir(&format!("{name}-repo"));
    let data = temp_dir(&format!("{name}-data"));
    fs::create_dir_all(repo.join("src")).expect("source dir should be created");
    fs::write(
        repo.join("src/lib.rs"),
        "pub fn greet() -> &'static str { \"hello from fixture\" }\n",
    )
    .expect("source file should be written");
    fs::write(repo.join("README.md"), "# Fixture\n").expect("readme should be written");
    write_schema(&data, CURRENT_DATA_SCHEMA_VERSION);
    Fixture { repo, data }
}

fn server_command(fixture: &Fixture) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_damaian"));
    command
        .arg("mcp-serve")
        .arg("--repository")
        .arg(&fixture.repo)
        .env("DAMAIAN_DATA_DIR", &fixture.data)
        .env_remove("DAMAIAN_ADMIN_CONFIG");
    command
}

/// Runs a whole session: all input is written, stdin is closed, and the process
/// runs to completion.
fn run_with_input(fixture: &Fixture, input: &str) -> Output {
    let mut child = server_command(fixture)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the server should start");
    let mut stdin = child.stdin.take().expect("stdin is piped");
    stdin
        .write_all(input.as_bytes())
        .expect("requests should be written");
    drop(stdin);
    child.wait_with_output().expect("the server should finish")
}

/// Runs a launch that should refuse before reading any request.
fn run_to_completion(fixture: &Fixture) -> Output {
    server_command(fixture)
        .output()
        .expect("the server should run")
}

fn request(id: Value, method: &str, params: Option<Value>) -> String {
    let mut message = json!({ "jsonrpc": "2.0", "id": id, "method": method });
    if let Some(params) = params {
        message["params"] = params;
    }
    format!("{message}\n")
}

fn notification(method: &str, params: Option<Value>) -> String {
    let mut message = json!({ "jsonrpc": "2.0", "method": method });
    if let Some(params) = params {
        message["params"] = params;
    }
    format!("{message}\n")
}

fn initialize(id: Value) -> String {
    request(
        id,
        "initialize",
        Some(json!({
            "protocolVersion": "2025-06-18",
            "clientInfo": { "name": "Fixture Client" },
            "capabilities": {},
        })),
    )
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Parses stdout as JSON-RPC and asserts the server never writes a request or a
/// non-JSON line. Every successful test uses this, so a stray diagnostic on
/// stdout fails the session that produced it.
fn json_responses(output: &Output) -> Vec<Value> {
    let stdout = String::from_utf8(output.stdout.clone()).expect("stdout should be UTF-8");
    if stdout.is_empty() {
        return Vec::new();
    }
    assert!(
        stdout.ends_with('\n'),
        "every stdout message ends with a newline: {stdout:?}"
    );
    stdout
        .lines()
        .map(|line| {
            let message: Value = serde_json::from_str(line)
                .unwrap_or_else(|error| panic!("stdout line is not JSON: {line:?}: {error}"));
            assert_eq!(message["jsonrpc"], "2.0", "not JSON-RPC 2.0: {message}");
            assert!(
                message.get("method").is_none(),
                "the server wrote a request instead of a response: {message}"
            );
            assert!(
                message.get("result").is_some() ^ message.get("error").is_some(),
                "a response carries exactly one of result or error: {message}"
            );
            message
        })
        .collect()
}

fn result_text(response: &Value) -> &str {
    response["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("expected a text tool result: {response}"))
}

#[test]
fn handshake_list_read_and_search_run_end_to_end() {
    let fixture = fixture("end-to-end");
    let mut input = initialize(json!(1));
    input.push_str(&request(json!(2), "tools/list", None));
    input.push_str(&request(
        json!(3),
        "tools/call",
        Some(json!({ "name": "read_file", "arguments": { "path": "src/lib.rs" } })),
    ));
    input.push_str(&request(
        json!(4),
        "tools/call",
        Some(json!({
            "name": "search_content",
            "arguments": { "pattern": "hello from fixture" },
        })),
    ));

    let output = run_with_input(&fixture, &input);
    assert!(
        output.status.success(),
        "the session should succeed: {}",
        stderr(&output)
    );
    let responses = json_responses(&output);
    assert_eq!(responses.len(), 4, "{responses:#?}");

    assert_eq!(responses[0]["id"], 1);
    assert_eq!(responses[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(responses[0]["result"]["serverInfo"]["name"], "damaian");

    let tools = responses[1]["result"]["tools"]
        .as_array()
        .expect("tools/list returns an array");
    let names = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect::<Vec<_>>();
    for expected in [
        "read_file",
        "list_directory",
        "search_content",
        "search_codebase",
        "read_git_status",
        "read_git_diff",
        "list_worktrees",
        "read_git_log",
        "repository_map",
        "find_symbol",
    ] {
        assert!(
            names.contains(&expected),
            "the exposed set should contain {expected}: {names:?}"
        );
    }
    for tool in tools {
        assert_eq!(tool["annotations"]["readOnlyHint"], true, "{tool}");
    }

    assert_eq!(responses[2]["id"], 3);
    assert_eq!(responses[2]["result"]["isError"], false);
    assert!(
        result_text(&responses[2]).contains("hello from fixture"),
        "{}",
        result_text(&responses[2])
    );

    assert_eq!(responses[3]["id"], 4);
    assert_eq!(responses[3]["result"]["isError"], false);
    assert!(
        result_text(&responses[3]).contains("src/lib.rs"),
        "{}",
        result_text(&responses[3])
    );
}

#[test]
fn an_outdated_schema_marker_is_refused_and_left_unmigrated() {
    let fixture = fixture("schema");
    for version in [0_u32, 999_u32] {
        let marker = fixture.data.join("schema.conf");
        let original = format!("schema_version={version}\n");
        fs::write(&marker, &original).expect("marker should be written");

        let output = run_to_completion(&fixture);
        assert!(
            !output.status.success(),
            "schema version {version} should be refused"
        );
        assert!(
            output.stdout.is_empty(),
            "a refusal writes nothing to stdout: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        let message = stderr(&output);
        assert!(message.contains(&version.to_string()), "{message}");
        assert!(
            message.contains(&CURRENT_DATA_SCHEMA_VERSION.to_string()),
            "{message}"
        );
        assert_eq!(
            fs::read_to_string(&marker).expect("marker should still exist"),
            original,
            "the refused marker must not be rewritten"
        );
    }
}

#[test]
fn a_data_directory_without_a_schema_marker_is_refused() {
    let fixture = fixture("no-marker");
    fs::remove_file(fixture.data.join("schema.conf")).expect("marker should be removed");

    let output = run_to_completion(&fixture);
    assert!(
        !output.status.success(),
        "an uninitialized directory is refused"
    );
    assert!(output.stdout.is_empty());
    assert!(
        stderr(&output).contains("schema marker"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn allow_mcp_server_false_exits_before_initialize() {
    let fixture = fixture("allow-off");
    fs::create_dir_all(fixture.data.join("config")).expect("config dir should be created");
    fs::write(
        fixture.data.join("config/user.conf"),
        "allow_mcp_server=false\n",
    )
    .expect("user config should be written");

    let output = run_to_completion(&fixture);
    assert!(!output.status.success(), "the server should not start");
    assert!(
        output.stdout.is_empty(),
        "a refusal writes nothing to stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        stderr(&output).contains("allow_mcp_server"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_repository_outside_allowed_roots_exits_before_initialize() {
    let fixture = fixture("outside-roots");
    let allowed = temp_dir("outside-roots-allowed");
    fs::create_dir_all(fixture.data.join("config")).expect("config dir should be created");
    fs::write(
        fixture.data.join("config/user.conf"),
        format!("allowed_roots={}\n", allowed.display()),
    )
    .expect("user config should be written");

    let output = run_to_completion(&fixture);
    assert!(!output.status.success(), "the server should not start");
    assert!(
        output.stdout.is_empty(),
        "a refusal writes nothing to stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        stderr(&output).contains("not allowed"),
        "the refusal should name the repository root check: {}",
        stderr(&output)
    );
}

#[test]
fn protocol_messages_never_change_repository_profile_or_configuration() {
    let fixture = fixture("no-config-change");
    fs::create_dir_all(fixture.data.join("config")).expect("config dir should be created");
    fs::write(
        fixture.data.join("config/user.conf"),
        "max_read_lines=200\nallow_mcp_server=true\n",
    )
    .expect("user config should be written");
    fs::create_dir_all(fixture.repo.join(".damaian")).expect("repository config dir");
    fs::write(
        fixture.repo.join(".damaian/config.conf"),
        "max_read_lines=100\n",
    )
    .expect("repository config should be written");

    let config_before = snapshot(&fixture.data.join("config"));
    let repository_before = snapshot(&fixture.repo);

    let mut input = initialize(json!(1));
    input.push_str(&notification("notifications/initialized", None));
    input.push_str(&request(json!(2), "roots/list", None));
    input.push_str(&request(
        json!(3),
        "tools/call",
        Some(json!({ "name": "create_issue", "arguments": {} })),
    ));
    input.push_str(&request(json!(4), "resources/list", None));
    input.push_str(&request(json!(5), "prompts/list", None));

    let output = run_with_input(&fixture, &input);
    assert!(
        output.status.success(),
        "the session should succeed: {}",
        stderr(&output)
    );
    let responses = json_responses(&output);
    assert_eq!(
        responses[1]["error"]["code"], -32601,
        "roots/list is method-not-found"
    );
    assert_eq!(
        responses[2]["result"]["isError"], true,
        "an unknown tool is a tool error"
    );
    assert_eq!(responses[3]["error"]["code"], -32601);
    assert_eq!(responses[4]["error"]["code"], -32601);

    assert_eq!(
        snapshot(&fixture.data.join("config")),
        config_before,
        "configuration files changed during a protocol session"
    );
    assert_eq!(
        snapshot(&fixture.repo),
        repository_before,
        "the repository changed during a protocol session"
    );
}

#[test]
fn a_server_and_an_in_process_engine_share_the_data_directory() {
    let fixture = fixture("concurrent");
    let repo_id = repository_id_for_root(&fixture.repo);

    let mut child = server_command(&fixture)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the server should start");
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout is piped"));

    // The first response proves the server is serving and now waiting for the
    // next line, so the in-process work below really overlaps a live server.
    stdin
        .write_all(initialize(json!(1)).as_bytes())
        .expect("initialize should be written");
    stdin.flush().expect("stdin should flush");
    let mut first = String::new();
    stdout
        .read_line(&mut first)
        .expect("the first response should be read");
    assert!(
        first.contains("\"id\":1"),
        "expected the initialize response: {first}"
    );

    let engine = WorkspaceEngine::new(Config {
        data_dir: fixture.data.clone(),
        enable_index_watcher: false,
        ..Config::default()
    });
    let user_session = engine
        .session_store
        .create_session(&repo_id, "user work")
        .expect("the in-process session should be created");
    engine
        .session_store
        .append_message(&user_session.id, None, "user", "hello from the user")
        .expect("the in-process message should be recorded");
    engine
        .audit_log
        .record("in_process_event", &[("note", "user work".to_string())])
        .expect("the in-process audit event should be written");

    // Now the server records its own session and audit event for a call.
    stdin
        .write_all(
            request(
                json!(2),
                "tools/call",
                Some(json!({ "name": "read_file", "arguments": { "path": "src/lib.rs" } })),
            )
            .as_bytes(),
        )
        .expect("the call should be written");
    stdin.flush().expect("stdin should flush");
    drop(stdin);

    let mut rest = String::new();
    stdout
        .read_to_string(&mut rest)
        .expect("remaining responses should be read");
    let status = child.wait().expect("the server should finish");
    assert!(status.success(), "the server should exit cleanly");

    let combined = format!("{first}{rest}");
    let responses = combined
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("stdout lines are JSON"))
        .collect::<Vec<_>>();
    assert_eq!(responses.len(), 2, "{responses:#?}");
    assert_eq!(responses[1]["result"]["isError"], false);

    let audit = fs::read_to_string(fixture.data.join("audit/events.jsonl"))
        .expect("the audit log should exist");
    let event_types = audit
        .lines()
        .map(|line| {
            serde_json::from_str::<Value>(line).expect("every audit line is JSON")["eventType"]
                .as_str()
                .expect("an audit event has a type")
                .to_string()
        })
        .collect::<Vec<_>>();
    for expected in [
        "in_process_event",
        "mcp_server_started",
        "mcp_server_call",
        "file_read",
        "mcp_server_stopped",
    ] {
        assert!(
            event_types.iter().any(|event| event == expected),
            "the audit log should hold {expected}: {event_types:?}"
        );
    }

    let store = SessionStore::new(&fixture.data);
    let all = store
        .list_sessions_filtered_by_origin(None, ArchivedFilter::Include, OriginFilter::All)
        .expect("all sessions should be readable");
    assert!(all.iter().any(|session| session.origin == USER_ORIGIN));
    assert!(
        all.iter()
            .any(|session| session.origin == MCP_SERVER_ORIGIN),
        "the server should have created a hidden session"
    );
    let server_session = all
        .iter()
        .find(|session| session.origin == MCP_SERVER_ORIGIN)
        .expect("server session");

    let default = store
        .list_sessions(None)
        .expect("the default session list should be readable");
    assert!(
        default.iter().any(|session| session.id == user_session.id),
        "the user's session should be in the default list"
    );
    assert!(
        default
            .iter()
            .all(|session| session.id != server_session.id),
        "the server's session should stay out of the default list"
    );
}

#[test]
fn usage_lists_the_subcommand() {
    let data = temp_dir("usage-data");
    write_schema(&data, CURRENT_DATA_SCHEMA_VERSION);
    let output = Command::new(env!("CARGO_BIN_EXE_damaian"))
        .arg("--help")
        .env("DAMAIAN_DATA_DIR", &data)
        .env_remove("DAMAIAN_ADMIN_CONFIG")
        .output()
        .expect("the cli should run");
    assert!(output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("mcp-serve --repository"),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
}

/// Every regular file under `root`, keyed by relative path, for byte-for-byte
/// before/after comparison.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    collect_files(root, root, &mut files);
    files
}

fn collect_files(root: &Path, dir: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries {
        let entry = entry.expect("directory entry should be readable");
        let path = entry.path();
        if entry
            .file_type()
            .expect("file type should be readable")
            .is_dir()
        {
            collect_files(root, &path, files);
        } else {
            let relative = path
                .strip_prefix(root)
                .expect("a child path is under the snapshot root")
                .to_path_buf();
            files.insert(relative, fs::read(&path).expect("file should be readable"));
        }
    }
}
