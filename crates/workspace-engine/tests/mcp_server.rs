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
