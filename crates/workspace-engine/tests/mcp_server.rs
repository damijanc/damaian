//! Protocol tests for MCP server mode (spec 52 Task 2). The handler is a stub:
//! these tests are about the JSON-RPC envelope, not about any tool.

use serde_json::{Value, json};
use std::io::Cursor;
use workspace_engine::mcp_server::{
    CallOutcome, MAX_LINE_BYTES, PROTOCOL_VERSION, SUPPORTED_PROTOCOL_VERSIONS, ServedTool,
    ToolHandler, serve,
};

#[derive(Default)]
struct StubHandler {
    tools: Vec<ServedTool>,
    client_names: Vec<String>,
    calls: Vec<(String, Value)>,
}

impl ToolHandler for StubHandler {
    fn list(&self) -> Vec<ServedTool> {
        self.tools.clone()
    }

    fn call(&mut self, name: &str, arguments: Value) -> CallOutcome {
        self.calls.push((name.to_string(), arguments.clone()));
        if name == "refuse" {
            CallOutcome::Error(format!("refused {name}"))
        } else {
            CallOutcome::Success(format!("{name}: {arguments}"))
        }
    }

    fn initialized(&mut self, client_name: &str) {
        self.client_names.push(client_name.to_string());
    }
}

struct Exchange {
    responses: Vec<Value>,
    handler: StubHandler,
}

fn exchange_with(input: &[u8], tools: Vec<ServedTool>) -> Exchange {
    let mut handler = StubHandler {
        tools,
        ..StubHandler::default()
    };
    let mut output = Vec::new();
    serve(Cursor::new(input), &mut output, &mut handler).expect("serve returns cleanly");

    let raw = String::from_utf8(output).expect("responses are UTF-8");
    if !raw.is_empty() {
        assert!(
            raw.ends_with('\n'),
            "every response line ends with a newline"
        );
    }
    let responses: Vec<Value> = raw
        .lines()
        .map(|line| serde_json::from_str(line).expect("one JSON object per line"))
        .collect();
    for response in &responses {
        assert_eq!(response["jsonrpc"], "2.0");
        assert!(
            response.get("result").is_some() ^ response.get("error").is_some(),
            "a response carries exactly one of result or error: {response}"
        );
        assert!(
            response.get("method").is_none(),
            "the server never writes a request: {response}"
        );
    }

    Exchange { responses, handler }
}

fn exchange(input: &[u8]) -> Exchange {
    exchange_with(input, Vec::new())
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

fn initialize(id: Value, protocol_version: Option<&str>, client_name: Option<&str>) -> String {
    let mut params = serde_json::Map::new();
    if let Some(version) = protocol_version {
        params.insert("protocolVersion".to_string(), json!(version));
    }
    if let Some(name) = client_name {
        params.insert("clientInfo".to_string(), json!({ "name": name }));
    }
    request(id, "initialize", Some(Value::Object(params)))
}

fn error_code(response: &Value) -> i64 {
    response["error"]["code"]
        .as_i64()
        .expect("an error response has a numeric code")
}

#[test]
fn handshake_negotiates_a_supported_version_and_reports_capabilities() {
    let older = SUPPORTED_PROTOCOL_VERSIONS
        .iter()
        .copied()
        .find(|version| *version != PROTOCOL_VERSION)
        .expect("the server supports more than one revision");
    let mut input = initialize(json!(1), Some(older), Some("Example Client"));
    input.push_str(&request(json!(2), "ping", None));

    let exchange = exchange(input.as_bytes());

    assert_eq!(exchange.handler.client_names, ["Example Client"]);
    assert_eq!(exchange.responses.len(), 2);

    let initialize = &exchange.responses[0];
    assert_eq!(initialize["id"], 1);
    assert_eq!(initialize["result"]["protocolVersion"], older);
    assert_eq!(
        initialize["result"]["capabilities"],
        json!({ "tools": { "listChanged": false } })
    );
    assert_eq!(initialize["result"]["serverInfo"]["name"], "damaian");
    assert!(
        initialize["result"]["serverInfo"]["version"]
            .as_str()
            .is_some_and(|version| !version.is_empty())
    );

    assert_eq!(exchange.responses[1]["id"], 2);
    assert_eq!(exchange.responses[1]["result"], json!({}));
}

#[test]
fn an_unsupported_or_missing_version_answers_with_the_client_half_version() {
    let mut input = initialize(json!(1), Some("1999-01-01"), None);
    input.push_str(&initialize(json!(2), None, None));

    let exchange = exchange(input.as_bytes());

    assert_eq!(
        exchange.responses[0]["result"]["protocolVersion"],
        PROTOCOL_VERSION
    );
    assert_eq!(
        exchange.responses[1]["result"]["protocolVersion"],
        PROTOCOL_VERSION
    );
}

#[test]
fn the_client_name_is_redacted_before_it_is_truncated() {
    let secret = format!("AKIAIOSFODNN7EXAMPLE{}", "x".repeat(100));
    let long_name = "n".repeat(100);
    let mut input = initialize(json!(1), Some(PROTOCOL_VERSION), Some(&secret));
    input.push_str(&initialize(
        json!(2),
        Some(PROTOCOL_VERSION),
        Some(&long_name),
    ));

    let exchange = exchange(input.as_bytes());

    assert_eq!(exchange.handler.client_names.len(), 2);
    let redacted = &exchange.handler.client_names[0];
    assert!(
        !redacted.contains("AKIA"),
        "the key is redacted: {redacted}"
    );
    assert_eq!(redacted.chars().count(), 80);
    assert_eq!(exchange.handler.client_names[1], "n".repeat(80));
}

#[test]
fn tools_list_serves_the_in_app_shape_with_the_read_only_hint() {
    let tool = ServedTool::new(
        "read_file",
        "Read a file from the repository",
        json!({
            "type": "object",
            "properties": { "path": { "type": "string" } },
            "required": ["path"],
        }),
    );
    let mut input = initialize(json!(1), Some(PROTOCOL_VERSION), None);
    input.push_str(&request(json!(2), "tools/list", Some(json!({}))));

    let exchange = exchange_with(input.as_bytes(), vec![tool.clone()]);

    let list = &exchange.responses[1]["result"]["tools"];
    assert_eq!(
        list,
        &json!([{
            "name": "read_file",
            "description": "Read a file from the repository",
            "inputSchema": tool.input_schema,
            "annotations": { "readOnlyHint": true },
        }])
    );
}

#[test]
fn tools_call_round_trips_its_arguments_and_result() {
    let arguments = json!({ "path": "README.md" });
    let mut input = initialize(json!(1), Some(PROTOCOL_VERSION), None);
    input.push_str(&request(
        json!(2),
        "tools/call",
        Some(json!({ "name": "read_file", "arguments": arguments })),
    ));

    let exchange = exchange(input.as_bytes());

    assert_eq!(
        exchange.handler.calls,
        [("read_file".to_string(), arguments.clone())]
    );
    let result = &exchange.responses[1]["result"];
    assert_eq!(result["isError"], false);
    assert_eq!(
        result["content"],
        json!([{ "type": "text", "text": format!("read_file: {arguments}") }])
    );
}

#[test]
fn a_tool_failure_is_a_result_not_a_protocol_error() {
    let mut input = initialize(json!(1), Some(PROTOCOL_VERSION), None);
    input.push_str(&request(
        json!(2),
        "tools/call",
        Some(json!({ "name": "refuse", "arguments": {} })),
    ));

    let exchange = exchange(input.as_bytes());

    let response = &exchange.responses[1];
    assert!(response.get("error").is_none());
    assert_eq!(response["result"]["isError"], true);
    assert_eq!(
        response["result"]["content"],
        json!([{ "type": "text", "text": "refused refuse" }])
    );
}

#[test]
fn tools_call_before_initialize_is_an_error() {
    let input = request(
        json!(1),
        "tools/call",
        Some(json!({ "name": "read_file", "arguments": {} })),
    );

    let exchange = exchange(input.as_bytes());

    assert_eq!(exchange.responses.len(), 1);
    assert_eq!(error_code(&exchange.responses[0]), -32600);
    assert!(exchange.handler.calls.is_empty());
}

#[test]
fn bad_call_arguments_are_tool_errors() {
    let mut input = initialize(json!(1), Some(PROTOCOL_VERSION), None);
    input.push_str(&request(json!(2), "tools/call", Some(json!({}))));
    input.push_str(&request(
        json!(3),
        "tools/call",
        Some(json!({ "name": "read_file", "arguments": [] })),
    ));

    let exchange = exchange(input.as_bytes());

    for response in &exchange.responses[1..] {
        assert!(response.get("error").is_none());
        assert_eq!(response["result"]["isError"], true);
    }
    assert!(exchange.handler.calls.is_empty());
}

#[test]
fn malformed_json_and_invalid_requests_get_their_protocol_codes() {
    let mut input = String::new();
    input.push_str("this is not json\n");
    input.push_str("[]\n");
    input.push_str("{\"jsonrpc\":\"2.0\",\"id\":1}\n");
    input.push_str("{\"jsonrpc\":\"1.0\",\"id\":2,\"method\":\"ping\"}\n");
    input.push_str("{\"jsonrpc\":\"2.0\",\"id\":{},\"method\":\"ping\"}\n");
    input.push_str("{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"ping\",\"params\":[]}\n");
    input.push_str(&request(json!(4), "not/a/method", None));

    let exchange = exchange(input.as_bytes());

    assert_eq!(exchange.responses.len(), 7);
    assert_eq!(exchange.responses[0]["id"], Value::Null);
    assert_eq!(error_code(&exchange.responses[0]), -32700);
    assert_eq!(exchange.responses[1]["id"], Value::Null);
    assert_eq!(error_code(&exchange.responses[1]), -32600);
    assert_eq!(exchange.responses[2]["id"], 1);
    assert_eq!(error_code(&exchange.responses[2]), -32600);
    assert_eq!(exchange.responses[3]["id"], 2);
    assert_eq!(error_code(&exchange.responses[3]), -32600);
    assert_eq!(exchange.responses[4]["id"], Value::Null);
    assert_eq!(error_code(&exchange.responses[4]), -32600);
    assert_eq!(exchange.responses[5]["id"], 3);
    assert_eq!(error_code(&exchange.responses[5]), -32600);
    assert_eq!(exchange.responses[6]["id"], 4);
    assert_eq!(error_code(&exchange.responses[6]), -32601);
}

#[test]
fn invalid_utf8_is_a_parse_error() {
    let mut input = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\",\"pad\":\"".to_vec();
    input.push(0xff);
    input.extend_from_slice(b"\"}\n");

    let exchange = exchange(&input);

    assert_eq!(exchange.responses.len(), 1);
    assert_eq!(error_code(&exchange.responses[0]), -32700);
}

#[test]
fn an_oversized_line_is_answered_and_discarded_without_parsing() {
    let mut input = Vec::new();
    input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\",\"pad\":\"");
    input.extend(std::iter::repeat_n(b'a', MAX_LINE_BYTES));
    input.extend_from_slice(b"\"}\n");
    input.extend_from_slice(&request(json!(2), "ping", None).into_bytes());

    let exchange = exchange(&input);

    assert_eq!(exchange.responses.len(), 2);
    assert_eq!(error_code(&exchange.responses[0]), -32600);
    assert_eq!(exchange.responses[1]["id"], 2);
    assert!(exchange.handler.calls.is_empty());
}

#[test]
fn a_line_at_the_cap_is_still_read() {
    let base = r#"{"jsonrpc":"2.0","id":7,"method":"ping","pad":""}"#;
    let padding = MAX_LINE_BYTES - base.len();
    let line = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\",\"pad\":\"{}\"}}\n",
        "a".repeat(padding)
    );
    assert_eq!(line.len(), MAX_LINE_BYTES + 1);

    let exchange = exchange(line.as_bytes());

    assert_eq!(exchange.responses.len(), 1);
    assert_eq!(exchange.responses[0]["id"], 7);
}

#[test]
fn notifications_are_never_answered() {
    let mut input = String::new();
    input.push_str(&notification("notifications/initialized", None));
    input.push_str(&notification(
        "notifications/cancelled",
        Some(json!({ "requestId": 1, "reason": "cancelled" })),
    ));
    input.push_str(&notification("some/other/notification", None));
    input.push_str(&format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "method": "tools/call",
            "params": { "name": "read_file", "arguments": {} },
        })
    ));

    let exchange = exchange(input.as_bytes());

    assert!(exchange.responses.is_empty());
    assert!(exchange.handler.calls.is_empty());
}

#[test]
fn resources_prompts_sampling_roots_and_completion_are_method_not_found() {
    let mut input = initialize(json!(1), Some(PROTOCOL_VERSION), None);
    for (index, method) in [
        "roots/list",
        "resources/list",
        "prompts/list",
        "sampling/createMessage",
        "completion/complete",
    ]
    .into_iter()
    .enumerate()
    {
        input.push_str(&request(json!(index + 2), method, Some(json!({}))));
    }

    let exchange = exchange(input.as_bytes());

    assert_eq!(exchange.responses.len(), 6);
    for (index, response) in exchange.responses[1..].iter().enumerate() {
        assert_eq!(response["id"], index + 2);
        assert_eq!(error_code(response), -32601);
    }
}

#[test]
fn out_of_order_ids_are_echoed_exactly() {
    let mut input = initialize(json!(10), Some(PROTOCOL_VERSION), None);
    input.push_str(&request(json!(5), "ping", None));
    input.push_str(&request(json!("request-1"), "ping", None));
    input.push_str(&request(json!(9_007_199_254_740_993u64), "ping", None));
    input.push_str(&request(json!(-3), "ping", None));

    let exchange = exchange(input.as_bytes());

    let ids: Vec<&Value> = exchange
        .responses
        .iter()
        .map(|response| &response["id"])
        .collect();
    assert_eq!(
        ids,
        [
            &json!(10),
            &json!(5),
            &json!("request-1"),
            &json!(9_007_199_254_740_993u64),
            &json!(-3),
        ]
    );
}

#[test]
fn eof_on_an_empty_stream_or_mid_message_exits_cleanly() {
    let empty = exchange(b"");
    assert!(empty.responses.is_empty());

    let complete_without_newline = request(json!(1), "ping", None);
    let complete = exchange(complete_without_newline.trim_end().as_bytes());
    assert_eq!(complete.responses.len(), 1);
    assert_eq!(complete.responses[0]["id"], 1);

    let mut input = initialize(json!(1), Some(PROTOCOL_VERSION), None);
    input.push_str("{\"jsonrpc\":\"2.0\",\"id\":2,\"meth");
    let truncated = exchange(input.as_bytes());
    assert_eq!(truncated.responses.len(), 2);
    assert!(truncated.responses[0].get("result").is_some());
    assert_eq!(error_code(&truncated.responses[1]), -32700);
}

// ---------------------------------------------------------------------------
// Spec 52 Task 3: the computed read set and its dispatch.
// ---------------------------------------------------------------------------

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use workspace_engine::mcp_server::ServerHandler;
use workspace_engine::{
    ArchivedFilter, Config, HookConfig, HookEvent, HookMode, HookSource, OriginFilter,
    SearchOptions, WorkspaceEngine, classify_all, repository_id_for_root,
};

static FIXTURE_COUNTER: AtomicU64 = AtomicU64::new(1);

struct Fixture {
    root: PathBuf,
    repo: PathBuf,
    data: PathBuf,
}

fn fixture(name: &str) -> Fixture {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock should work")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "damaian-mcp-server-{name}-{now}-{}",
        FIXTURE_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let repo = root.join("repo");
    let data = root.join("data");
    fs::create_dir_all(&repo).unwrap();
    fs::write(root.join("outside.txt"), "outside the repository\n").unwrap();
    let fixture = Fixture { root, repo, data };

    fixture.git(&["init", "-q", "--initial-branch=main"]);
    fixture.git(&["config", "user.name", "Damaian Test"]);
    fixture.git(&["config", "user.email", "test@example.invalid"]);
    fixture.git(&["config", "commit.gpgsign", "false"]);
    fixture.write("README.md", "readme alpha\n");
    fixture.write("src/lib.rs", "pub fn alpha() {}\n");
    fixture.write(
        "src/secret.rs",
        "pub const KEY: &str = \"AKIAIOSFODNN7EXAMPLE\";\n",
    );
    fixture.write(".env", "TOKEN=not-a-real-token\n");
    fixture.write(".gitignore", ".claude/\n");
    fixture.git(&["add", "."]);
    fixture.git(&["commit", "-q", "-m", "initial"]);
    fixture.git(&["worktree", "add", "-q", ".claude/worktrees/a", "-b", "wt-a"]);
    fixture
}

impl Fixture {
    fn git(&self, args: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(&self.repo)
            .args(args)
            .output()
            .expect("git should run");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn write(&self, relative_path: &str, content: &str) {
        write_file(&self.repo, relative_path, content);
    }

    fn write_in(&self, worktree: &str, relative_path: &str, content: &str) {
        write_file(
            &self.repo.join(".claude/worktrees").join(worktree),
            relative_path,
            content,
        );
    }

    fn config(&self) -> Config {
        Config {
            data_dir: self.data.clone(),
            enable_index_watcher: false,
            ..Config::default()
        }
    }

    fn handler(&self) -> (WorkspaceEngine, ServerHandler) {
        self.handler_with(self.config())
    }

    fn handler_with(&self, config: Config) -> (WorkspaceEngine, ServerHandler) {
        let engine = WorkspaceEngine::new(config);
        let handler = ServerHandler::new(&engine, &self.repo, Vec::new()).unwrap();
        (engine, handler)
    }
}

fn write_file(root: &Path, relative_path: &str, content: &str) {
    let path = root.join(relative_path);
    fs::create_dir_all(path.parent().expect("a fixture path has a parent")).unwrap();
    fs::write(path, content).unwrap();
}

fn call(handler: &mut ServerHandler, name: &str, arguments: Value) -> (bool, String) {
    match handler.call(name, arguments) {
        CallOutcome::Success(text) => (false, text),
        CallOutcome::Error(text) => (true, text),
    }
}

const PINNED_TOOLS: [&str; 10] = [
    "read_file",
    "list_directory",
    "search_content",
    "search_codebase",
    "read_git_status",
    "read_git_diff",
    "list_worktrees",
    "read_git_log",
    // Spec 52 Task 4: server-only tools, after the in-app reads.
    "repository_map",
    "find_symbol",
];

#[test]
fn the_exposed_set_equals_the_pinned_tools() {
    let fixture = fixture("pinned");
    let (_engine, handler) = fixture.handler();
    let names: Vec<String> = handler.list().into_iter().map(|tool| tool.name).collect();
    let pinned: Vec<String> = PINNED_TOOLS.iter().map(|name| name.to_string()).collect();

    assert_eq!(
        names, pinned,
        "The MCP server read set changed. Review any newly read-only tool for server exposure \
         before adding it to this pinned list; a tool added later stays excluded until it is \
         deliberately classified."
    );
}

/// `#[test]` names are part of the durable record; this one lists every tool
/// class the server must never expose.
#[test]
fn write_turn_notes_fetch_web_and_mcp_tools_are_absent_and_refused() {
    let fixture = fixture("absent");
    let (_engine, mut handler) = fixture.handler();
    let advertised: Vec<String> = handler.list().into_iter().map(|tool| tool.name).collect();

    for name in [
        "run_command",
        "propose_patch",
        "propose_plan",
        "complete_step",
        "ask_user",
        "fetch_url",
        "propose_memory",
        "save_code_note",
        "open_code_note",
        "propose_setup",
        "select_tests",
        "turn_notes",
        "mcp_tool_search",
        "edit_file",
        "inspect_web_page",
        "run_web_scenario",
        "mcp__example__read_file",
        "not_a_real_tool",
    ] {
        assert!(
            !advertised.iter().any(|tool| tool == name),
            "`{name}` must not be advertised in MCP server mode: {advertised:?}"
        );
        let (is_error, text) = call(&mut handler, name, json!({}));
        assert!(is_error, "calling `{name}` must be refused: {text}");
    }

    // A well-formed write call decodes to a real action and is still refused by
    // the computed set, not by a name check.
    let (is_error, text) = call(&mut handler, "run_command", json!({ "command": "pwd" }));
    assert!(is_error, "a well-formed write call is refused: {text}");
    assert!(
        text.contains("read-only tools only"),
        "the refusal names the boundary: {text}"
    );
}

#[test]
fn a_path_outside_the_repository_is_refused_with_the_in_app_text() {
    let fixture = fixture("outside");
    let (_engine, mut handler) = fixture.handler();

    for path in [
        "../outside.txt".to_string(),
        fixture
            .root
            .join("outside.txt")
            .to_string_lossy()
            .to_string(),
    ] {
        let (is_error, text) = call(&mut handler, "read_file", json!({ "path": path }));
        assert!(is_error, "a path outside the repository is refused: {text}");
        assert!(
            text.contains("Path resolves outside the selected repository"),
            "the in-app PathPolicy refusal text is returned: {text}"
        );
    }
}

#[test]
fn an_absolute_path_inside_the_repository_reads() {
    let fixture = fixture("absolute-inside");
    let (_engine, mut handler) = fixture.handler();

    let (is_error, text) = call(
        &mut handler,
        "read_file",
        json!({ "path": fixture.repo.join("README.md").to_string_lossy() }),
    );

    assert!(
        !is_error,
        "an absolute path inside the repository reads: {text}"
    );
    assert!(text.contains("readme alpha"), "{text}");
}

#[test]
fn a_restricted_path_is_refused() {
    let fixture = fixture("restricted");
    let (_engine, mut handler) = fixture.handler();

    let (is_error, text) = call(&mut handler, "read_file", json!({ "path": ".env" }));

    assert!(is_error, "a restricted path is refused: {text}");
    assert!(text.contains("restricted by policy"), "{text}");
}

#[test]
fn worktrees_follow_spec_60_rules() {
    let fixture = fixture("worktrees");
    fixture.write_in("a", "only-in-a.txt", "alpha marker\n");
    let (_engine, mut handler) = fixture.handler();

    let (is_error, text) = call(
        &mut handler,
        "read_file",
        json!({ "path": "only-in-a.txt", "worktree": ".claude/worktrees/a" }),
    );
    assert!(!is_error, "a registered worktree is readable: {text}");
    assert!(text.contains("alpha marker"), "{text}");

    let (is_error, text) = call(
        &mut handler,
        "read_file",
        json!({ "path": "README.md", "worktree": ".claude/worktrees/missing" }),
    );
    assert!(is_error, "an unregistered worktree is refused: {text}");
    assert!(text.contains("reachable worktrees"), "{text}");
    assert!(text.contains(".claude/worktrees/a"), "{text}");
}

#[test]
fn seeded_secrets_are_redacted_on_every_read_path() {
    let fixture = fixture("secrets");
    fixture.write(
        "src/secret.rs",
        "pub const KEY: &str = \"AKIAIOSFODNN7EXAMPLE\";\n// rotated: AKIAIOSFODNN7EXAMPLE\n",
    );
    let (_engine, mut handler) = fixture.handler();

    let (is_error, text) = call(
        &mut handler,
        "read_file",
        json!({ "path": "src/secret.rs" }),
    );
    assert!(!is_error, "{text}");
    assert!(
        !text.contains("AKIAIOSFODNN7EXAMPLE"),
        "read_file redacts: {text}"
    );

    let (is_error, text) = call(
        &mut handler,
        "search_content",
        json!({ "pattern": "AKIAIOSFODNN7EXAMPLE" }),
    );
    assert!(!is_error, "{text}");
    assert!(
        !text.contains("AKIAIOSFODNN7EXAMPLE"),
        "search_content redacts: {text}"
    );

    let (is_error, text) = call(&mut handler, "read_git_diff", json!({}));
    assert!(!is_error, "{text}");
    assert!(
        !text.contains("AKIAIOSFODNN7EXAMPLE"),
        "read_git_diff redacts: {text}"
    );
    assert!(
        text.contains("REDACTED"),
        "the diff still reports the match: {text}"
    );
}

#[test]
fn an_active_before_tool_hook_leaves_no_exposed_tool() {
    let fixture = fixture("hook");
    let mut config = fixture.config();
    config.hooks.push(HookConfig {
        id: "guard".to_string(),
        command: "true".to_string(),
        args: Vec::new(),
        events: vec![HookEvent::BeforeTool],
        mode: HookMode::Optional,
        order: 0,
        timeout_ms: None,
        enabled: true,
        source: HookSource::User,
    });
    let (_engine, mut handler) = fixture.handler_with(config);

    // Hooks have no declarative matcher: every enabled before_tool hook sees
    // every tool. The server cannot run it, so it exposes nothing rather than
    // serve an unhooked call (spec 52 D7).
    assert!(
        handler.list().is_empty(),
        "an enabled before_tool hook removes the read tools it would have seen"
    );
    let (is_error, text) = call(&mut handler, "read_file", json!({ "path": "README.md" }));
    assert!(is_error, "{text}");
}

#[test]
fn allow_mcp_server_false_yields_an_empty_set() {
    let fixture = fixture("allow-off");
    let mut config = fixture.config();
    config.allow_mcp_server = false;
    let (_engine, mut handler) = fixture.handler_with(config);

    assert!(handler.list().is_empty());
    let (is_error, text) = call(&mut handler, "read_file", json!({ "path": "README.md" }));
    assert!(is_error, "{text}");
}

#[test]
fn semantic_mode_without_an_on_disk_model_falls_back_without_downloading() {
    let fixture = fixture("semantic");
    let mut config = fixture.config();
    config.enable_semantic_search = true;
    let (_engine, mut handler) = fixture.handler_with(config);

    let (is_error, text) = call(
        &mut handler,
        "search_codebase",
        json!({ "query": "alpha", "mode": "semantic" }),
    );

    assert!(!is_error, "{text}");
    assert!(
        text.contains("does not download it"),
        "the fallback says why semantic ranking was unavailable: {text}"
    );
    assert!(
        !fixture.data.join("models").exists(),
        "MCP server mode must not create or download an embedding model"
    );
}

// ---------------------------------------------------------------------------
// Spec 52 Task 4: repository_map and find_symbol.
// ---------------------------------------------------------------------------

#[test]
fn repository_map_and_find_symbol_serve_a_fixture_repository() {
    let fixture = fixture("server-tools");
    let (_engine, mut handler) = fixture.handler();

    let (is_error, text) = call(&mut handler, "repository_map", json!({}));
    assert!(!is_error, "{text}");
    assert!(text.contains("roots"), "{text}");
    assert!(text.contains("repository root"), "{text}");

    let (is_error, text) = call(&mut handler, "find_symbol", json!({ "query": "alpha" }));
    assert!(!is_error, "{text}");
    assert!(text.contains("alpha"), "{text}");
    assert!(text.contains("src/lib.rs:1"), "{text}");
}

#[test]
fn find_symbol_output_goes_through_the_secret_scanner() {
    let fixture = fixture("symbol-secret");
    // The secret is on the symbol's own line, and again in the file name so it
    // actually reaches the result: `find_symbols` returns declaration metadata
    // (name, kind, path, line), not source text, so a path is the part of a
    // result a seeded value can appear in.
    fixture.write(
        "src/AKIAIOSFODNN7EXAMPLE.rs",
        "pub fn leaky_symbol() { let _ = \"AKIAIOSFODNN7EXAMPLE\"; }\n",
    );
    let (_engine, mut handler) = fixture.handler();

    let (is_error, text) = call(
        &mut handler,
        "find_symbol",
        json!({ "query": "leaky_symbol" }),
    );
    assert!(!is_error, "{text}");
    assert!(
        text.contains("leaky_symbol"),
        "the symbol is still reported: {text}"
    );
    assert!(
        !text.contains("AKIAIOSFODNN7EXAMPLE"),
        "find_symbol redacts a secret on a symbol's source line and path: {text}"
    );
    assert!(
        text.contains("REDACTED"),
        "the redaction is visible in place of the secret: {text}"
    );
}

#[test]
fn server_only_tools_never_start_a_language_server() {
    let fixture = fixture("no-language-server");
    let marker = fixture.root.join("language-server-started");
    let script = fixture.root.join("fake-language-server.sh");
    fs::write(
        &script,
        format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    let mut config = fixture.config();
    config
        .language_servers
        .insert("rust".to_string(), script.display().to_string());
    let (_engine, mut handler) = fixture.handler_with(config);

    let (is_error, text) = call(&mut handler, "repository_map", json!({}));
    assert!(!is_error, "{text}");
    let (is_error, text) = call(&mut handler, "find_symbol", json!({ "query": "alpha" }));
    assert!(!is_error, "{text}");
    assert!(
        !marker.exists(),
        "neither server-only tool may start a configured language server"
    );
}

#[test]
fn a_restricted_files_symbols_are_not_returned() {
    let fixture = fixture("symbol-restricted");
    fixture.write("secrets/hidden.rs", "pub fn restricted_alpha() {}\n");
    let (_engine, mut handler) = fixture.handler();

    let (is_error, text) = call(
        &mut handler,
        "find_symbol",
        json!({ "query": "restricted_alpha" }),
    );
    assert!(!is_error, "{text}");
    assert!(text.contains("no matching symbols"), "{text}");
    assert!(!text.contains("restricted_alpha"), "{text}");

    // The same index still finds a symbol outside the restricted path.
    let (is_error, text) = call(&mut handler, "find_symbol", json!({ "query": "alpha" }));
    assert!(!is_error, "{text}");
    assert!(text.contains("alpha"), "{text}");
}

#[test]
fn find_symbol_requires_a_query() {
    let fixture = fixture("symbol-args");
    let (_engine, mut handler) = fixture.handler();

    let (is_error, text) = call(&mut handler, "find_symbol", json!({}));
    assert!(is_error, "{text}");
    assert!(text.contains("non-empty"), "{text}");
}

#[test]
fn the_real_handler_answers_list_and_call_over_the_protocol() {
    let fixture = fixture("protocol");
    let (_engine, mut handler) = fixture.handler();
    let mut input = initialize(json!(1), Some(PROTOCOL_VERSION), Some("Example Client"));
    input.push_str(&request(json!(2), "tools/list", Some(json!({}))));
    input.push_str(&request(
        json!(3),
        "tools/call",
        Some(json!({ "name": "read_file", "arguments": { "path": "README.md" } })),
    ));
    let mut output = Vec::new();

    workspace_engine::mcp_server::serve(Cursor::new(input.as_bytes()), &mut output, &mut handler)
        .expect("the real handler serves cleanly");

    let responses: Vec<Value> = String::from_utf8(output)
        .expect("responses are UTF-8")
        .lines()
        .map(|line| serde_json::from_str(line).expect("one JSON object per line"))
        .collect();
    assert_eq!(responses.len(), 3);

    let tools = responses[1]["result"]["tools"]
        .as_array()
        .expect("tools/list returns tools");
    assert!(
        tools
            .iter()
            .all(|tool| tool["annotations"]["readOnlyHint"] == true)
    );
    let read_file = tools
        .iter()
        .find(|tool| tool["name"] == "read_file")
        .expect("read_file is served");
    assert_eq!(
        read_file["inputSchema"]["properties"]["worktree"]["type"], "string",
        "the in-app schema, including worktree, is served unchanged"
    );

    assert_eq!(responses[2]["result"]["isError"], false);
    let text = responses[2]["result"]["content"][0]["text"]
        .as_str()
        .expect("a text result");
    assert!(text.contains("readme alpha"), "{text}");
}

// ---------------------------------------------------------------------------
// Spec 52 Task 5: server sessions and audit.
// ---------------------------------------------------------------------------

fn all_sessions(engine: &WorkspaceEngine) -> Vec<workspace_engine::Session> {
    engine
        .session_store
        .list_sessions_filtered_by_origin(None, ArchivedFilter::Include, OriginFilter::All)
        .unwrap()
}

#[test]
fn a_list_only_connection_creates_no_session() {
    let fixture = fixture("session-list-only");
    let (engine, mut handler) = fixture.handler();
    let mut input = initialize(json!(1), Some(PROTOCOL_VERSION), Some("List Only Client"));
    input.push_str(&request(json!(2), "tools/list", Some(json!({}))));
    let mut output = Vec::new();

    serve(Cursor::new(input.as_bytes()), &mut output, &mut handler).unwrap();

    assert!(
        all_sessions(&engine).is_empty(),
        "a connection that only lists tools leaves no session behind"
    );
    assert!(
        engine.audit_log.read_events("mcp_server_call").is_empty(),
        "nothing was called, so there is no call to audit"
    );
}

#[test]
fn a_call_creates_a_hidden_server_session_and_records_it() {
    let fixture = fixture("session-call");
    let (engine, mut handler) = fixture.handler();
    handler.initialized("Example Client");

    let (is_error, text) = call(&mut handler, "read_file", json!({ "path": "README.md" }));
    assert!(!is_error, "{text}");

    let sessions = all_sessions(&engine);
    assert_eq!(sessions.len(), 1, "one call creates one session");
    let session = &sessions[0];
    assert_eq!(session.origin, "mcp_server");
    assert!(
        session.title.contains("Example Client"),
        "the session is titled for the client: {}",
        session.title
    );
    assert!(
        engine.session_store.list_sessions(None).unwrap().is_empty(),
        "a server session is absent from the default list"
    );

    let messages = engine.session_store.read_messages(&session.id).unwrap();
    assert!(
        messages
            .iter()
            .any(|message| message.role == "assistant" && message.content.contains("Read")),
        "the call's summary is recorded: {messages:?}"
    );
    assert!(
        messages
            .iter()
            .any(|message| message.role == "tool" && message.content.contains("readme alpha")),
        "the redacted result is recorded: {messages:?}"
    );

    let options = SearchOptions {
        whole_word: false,
        literal_phrase: true,
        max_results: 10,
    };
    let search = engine
        .session_store
        .search_sessions(None, "readme alpha", options, &engine.scanner)
        .unwrap();
    assert!(
        search.hits.is_empty(),
        "a server session is absent from session search: {:?}",
        search.hits
    );
}

#[test]
fn server_calls_are_audited_with_tags_and_redacted_arguments() {
    let fixture = fixture("session-audit");
    fixture.write("src/AKIAIOSFODNN7EXAMPLE.rs", "pub fn leaky() {}\n");
    let (engine, mut handler) = fixture.handler();
    handler.initialized("Audit Client");

    let (is_error, text) = call(
        &mut handler,
        "read_file",
        json!({ "path": "src/AKIAIOSFODNN7EXAMPLE.rs" }),
    );
    assert!(!is_error, "{text}");

    let started = engine.audit_log.read_events("mcp_server_started");
    assert_eq!(started.len(), 1);
    let started = &started[0];
    let repository_id = repository_id_for_root(&fixture.repo);
    assert_eq!(started.get("repositoryId"), Some(&repository_id));
    let pid = std::process::id().to_string();
    assert_eq!(started.get("pid"), Some(&pid));
    assert!(
        started["tools"].contains("read_file"),
        "the started event names the exposed tools: {started:?}"
    );

    let calls = engine.audit_log.read_events("mcp_server_call");
    assert_eq!(calls.len(), 1);
    let event = &calls[0];
    assert_eq!(event.get("tool").map(String::as_str), Some("read_file"));
    assert_eq!(event.get("outcome").map(String::as_str), Some("success"));
    assert_eq!(event.get("transport").map(String::as_str), Some("stdio"));
    assert_eq!(event.get("pid"), Some(&pid));
    assert_eq!(
        event.get("clientName").map(String::as_str),
        Some("Audit Client")
    );
    assert!(
        event
            .get("sessionId")
            .is_some_and(|value| !value.is_empty()),
        "the call names its session: {event:?}"
    );
    assert!(
        event.get("taskId").is_some_and(|value| !value.is_empty()),
        "the call names its task: {event:?}"
    );
    let arguments = event.get("arguments").expect("arguments are recorded");
    assert!(
        !arguments.contains("AKIAIOSFODNN7EXAMPLE"),
        "the audit redacts a secret in the arguments: {arguments}"
    );
    assert!(
        arguments.contains("REDACTED"),
        "the redaction is visible in place of the secret: {arguments}"
    );
}

#[test]
fn a_clean_end_finishes_the_server_task_and_audits_the_stop() {
    let fixture = fixture("session-stop");
    let (engine, mut handler) = fixture.handler();
    let mut input = initialize(json!(1), Some(PROTOCOL_VERSION), Some("Stop Client"));
    input.push_str(&request(
        json!(2),
        "tools/call",
        Some(json!({ "name": "read_file", "arguments": { "path": "README.md" } })),
    ));
    let mut output = Vec::new();

    serve(Cursor::new(input.as_bytes()), &mut output, &mut handler).unwrap();

    let sessions = all_sessions(&engine);
    assert_eq!(sessions.len(), 1);
    let statuses = engine
        .session_store
        .read_task_statuses(&sessions[0].id)
        .unwrap();
    assert_eq!(statuses.len(), 1);
    assert!(
        statuses.values().all(|status| status == "complete"),
        "a clean EOF finishes the connection's task: {statuses:?}"
    );

    let stopped = engine.audit_log.read_events("mcp_server_stopped");
    assert_eq!(stopped.len(), 1);
    assert_eq!(stopped[0].get("sessionId"), Some(&sessions[0].id));
    assert_eq!(
        stopped[0].get("clientName").map(String::as_str),
        Some("Stop Client")
    );
}

#[test]
fn a_killed_server_leaves_no_recovery_card() {
    let fixture = fixture("session-killed");
    let (engine, mut handler) = fixture.handler();
    handler.initialized("Killed Client");

    let (is_error, text) = call(&mut handler, "read_file", json!({ "path": "README.md" }));
    assert!(!is_error, "{text}");

    let sessions = all_sessions(&engine);
    assert_eq!(sessions.len(), 1);
    let server_session = &sessions[0];
    assert!(
        engine
            .session_store
            .dangling_actions(&server_session.id)
            .unwrap()
            .is_empty(),
        "read tools leave no dangling action marker"
    );
    // No `finished` call, as after a SIGKILL: the connection's task stays open.
    let statuses = engine
        .session_store
        .read_task_statuses(&server_session.id)
        .unwrap();
    assert!(
        statuses.values().all(|status| status == "created"),
        "the server task is left open: {statuses:?}"
    );

    // The launch sweep still classifies an interrupted user task, and the
    // open server task is not among the cards it produces.
    let user = engine
        .session_store
        .create_session("repo_user", "User work")
        .unwrap();
    engine
        .session_store
        .create_task(&user.id, "do something", "test", "test")
        .unwrap();
    let recovered = classify_all(&engine.session_store, &engine.audit_log).unwrap();
    assert_eq!(
        recovered.len(),
        1,
        "only the user's task is recovered: {recovered:?}"
    );
    assert_eq!(recovered[0].session_id, user.id);
    assert!(
        recovered
            .iter()
            .all(|task| task.session_id != server_session.id),
        "a killed server leaves no recovery card: {recovered:?}"
    );
}
