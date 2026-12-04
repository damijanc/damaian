//! JSON-RPC 2.0 over stdio for MCP server mode (spec 52 §5.3, context D12).
//!
//! One message per line, requests handled in the order they arrive. The
//! exposed tool set is the handler's business; this layer only validates the
//! envelope, negotiates the protocol version, dispatches the four request
//! methods it supports, and never writes a request of its own.

use crate::secret_scanner::SecretScanner;
use serde_json::{Value, json};
use std::io::{self, BufRead, Read, Write};

/// The protocol revision the client half speaks (spec 06). A client that asks
/// for a revision this server does not support is answered with this one.
pub use crate::mcp::PROTOCOL_VERSION;

/// Every protocol revision this server can answer. The tools capability has
/// the same shape in all of them, and server mode exposes nothing version
/// specific, so supporting the published revisions costs nothing.
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// The largest message accepted, in bytes, not counting its newline. A longer
/// line is answered with an error and discarded without being parsed, so a
/// client cannot make the process buffer an unbounded message (spec 52 §5.3).
pub const MAX_LINE_BYTES: usize = 1024 * 1024;

/// Longest client name kept, in characters. A name is a label for a session,
/// not data worth preserving in full, and a client controls its length.
const MAX_CLIENT_NAME_CHARS: usize = 80;

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;

/// One tool as the server advertises it in `tools/list`.
///
/// Every tool this server serves is read-only, so the protocol layer adds the
/// MCP `readOnlyHint` annotation on the way out rather than trusting each
/// handler to remember it.
#[derive(Debug, Clone, PartialEq)]
pub struct ServedTool {
    pub name: String,
    pub description: String,
    /// The tool's JSON-Schema `inputSchema`, as served to the client.
    pub input_schema: Value,
}

impl ServedTool {
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        input_schema: Value,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            input_schema,
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": self.input_schema,
            "annotations": { "readOnlyHint": true },
        })
    }
}

/// The result of one `tools/call`.
///
/// A tool failure is data for the client, not a protocol failure: it becomes a
/// result with `isError: true` so the client's model can see and react to the
/// refusal, exactly as a failed tool call does inside the app (spec 52 §5.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallOutcome {
    Success(String),
    Error(String),
}

/// What the protocol layer needs from the tool side. It knows no tool, no
/// repository and no policy: `list` decides the exposed set and `call` decides
/// whether a name and its arguments may run.
pub trait ToolHandler {
    /// The tools to advertise, in the order they are served.
    fn list(&self) -> Vec<ServedTool>;

    /// Runs one tool call. `arguments` is always a JSON object.
    fn call(&mut self, name: &str, arguments: Value) -> CallOutcome;

    /// Called once the `initialize` response has been decided, with the
    /// client's name already redacted and truncated. The default does nothing;
    /// a handler that records the connection overrides it.
    fn initialized(&mut self, _client_name: &str) {}

    /// Called when the reader reaches end of input cleanly, after the last
    /// response. The default does nothing; a handler that opened a session or
    /// audited the connection closes it here. It is not called when a write
    /// fails part-way, because the connection did not end cleanly.
    fn finished(&mut self) {}

    /// Redacts client-supplied text before the protocol layer stores or
    /// forwards it. The default applies the built-in secret patterns; a
    /// handler built from configuration overrides it to add the repository's
    /// custom patterns.
    fn redact(&self, text: &str) -> String {
        SecretScanner::default().redact(text).text
    }
}

/// Serves one MCP connection until the reader reaches end of input.
///
/// Responses are written one JSON object per line and flushed as they are
/// produced. A write failure ends the connection with that error; a malformed
/// or invalid client message is answered and does not.
pub fn serve<R: BufRead, W: Write, H: ToolHandler>(
    mut reader: R,
    writer: &mut W,
    handler: &mut H,
) -> io::Result<()> {
    let mut initialized = false;

    loop {
        let line = match read_line(&mut reader)? {
            ReadLine::Eof => {
                handler.finished();
                return Ok(());
            }
            ReadLine::TooLong => {
                write_message(
                    writer,
                    &error_response(
                        Value::Null,
                        INVALID_REQUEST,
                        "Request line exceeds the 1 MiB limit",
                    ),
                )?;
                continue;
            }
            ReadLine::Line(line) => line,
        };

        // A blank line is not a message. Clients that send keepalives should
        // not accumulate parse-error noise in their logs.
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }

        let message: Value = match serde_json::from_slice(&line) {
            Ok(message) => message,
            Err(_) => {
                write_message(
                    writer,
                    &error_response(Value::Null, PARSE_ERROR, "Parse error"),
                )?;
                continue;
            }
        };

        let Some(object) = message.as_object() else {
            write_message(
                writer,
                &error_response(Value::Null, INVALID_REQUEST, "Invalid Request"),
            )?;
            continue;
        };

        let has_id = object.contains_key("id");
        let id = object.get("id").cloned().unwrap_or(Value::Null);
        let id_is_usable = matches!(id, Value::Null | Value::String(_) | Value::Number(_));
        if has_id && !id_is_usable {
            write_message(
                writer,
                &error_response(Value::Null, INVALID_REQUEST, "Invalid Request"),
            )?;
            continue;
        }

        let method = object.get("method").and_then(Value::as_str);
        let envelope_is_valid =
            object.get("jsonrpc").and_then(Value::as_str) == Some("2.0") && method.is_some();
        if !envelope_is_valid {
            // A message without an id is notification-shaped, and the server
            // never answers a notification. A malformed one is ignored rather
            // than turned into a request/response exchange the client did not
            // ask for.
            if has_id {
                write_message(
                    writer,
                    &error_response(id, INVALID_REQUEST, "Invalid Request"),
                )?;
            }
            continue;
        }

        // Anything without an id is a notification (`notifications/initialized`,
        // `notifications/cancelled`, or a method this server does not know) and
        // is accepted without a response.
        if !has_id {
            continue;
        }

        let method = method.expect("the envelope check requires a method");
        let params = match object.get("params") {
            None | Some(Value::Null) => None,
            Some(Value::Object(params)) => Some(params),
            Some(_) => {
                write_message(
                    writer,
                    &error_response(
                        id,
                        INVALID_REQUEST,
                        "`params` must be an object when present",
                    ),
                )?;
                continue;
            }
        };

        match method {
            "initialize" => {
                let protocol_version = params
                    .and_then(|params| params.get("protocolVersion"))
                    .and_then(Value::as_str);
                let negotiated = negotiate_protocol_version(protocol_version);
                let client_name = params
                    .and_then(|params| params.get("clientInfo"))
                    .and_then(|info| info.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let client_name =
                    truncate_chars(&handler.redact(client_name), MAX_CLIENT_NAME_CHARS);
                handler.initialized(&client_name);
                initialized = true;
                write_message(
                    writer,
                    &result_response(
                        id,
                        json!({
                            "protocolVersion": negotiated,
                            "capabilities": { "tools": { "listChanged": false } },
                            "serverInfo": {
                                "name": "damaian",
                                "version": env!("CARGO_PKG_VERSION"),
                            },
                        }),
                    ),
                )?;
            }
            "ping" => {
                write_message(writer, &result_response(id, json!({})))?;
            }
            "tools/list" => {
                let tools: Vec<Value> = handler.list().iter().map(ServedTool::to_json).collect();
                write_message(writer, &result_response(id, json!({ "tools": tools })))?;
            }
            "tools/call" => {
                if !initialized {
                    write_message(
                        writer,
                        &error_response(
                            id,
                            INVALID_REQUEST,
                            "tools/call requires a completed initialize handshake",
                        ),
                    )?;
                    continue;
                }

                let name = params
                    .and_then(|params| params.get("name"))
                    .and_then(Value::as_str);
                let arguments = match params.and_then(|params| params.get("arguments")) {
                    None | Some(Value::Null) => Some(json!({})),
                    Some(arguments @ Value::Object(_)) => Some(arguments.clone()),
                    Some(_) => None,
                };

                let outcome = match (name, arguments) {
                    // Bad arguments are the tool's failure to report, not a
                    // broken JSON-RPC exchange (spec 52 §5.3).
                    (None, _) => {
                        CallOutcome::Error("tools/call requires a string `name`".to_string())
                    }
                    (_, None) => CallOutcome::Error(
                        "tools/call `arguments` must be a JSON object".to_string(),
                    ),
                    (Some(name), Some(arguments)) => handler.call(name, arguments),
                };
                write_message(writer, &tool_result_response(id, outcome))?;
            }
            _ => {
                write_message(
                    writer,
                    &error_response(id, METHOD_NOT_FOUND, &format!("Method not found: {method}")),
                )?;
            }
        }
    }
}

/// The version to answer `initialize` with: the client's when this server
/// supports it, otherwise the revision the client half speaks (spec 52 §5.3).
fn negotiate_protocol_version(requested: Option<&str>) -> &'static str {
    let Some(requested) = requested else {
        return PROTOCOL_VERSION;
    };
    SUPPORTED_PROTOCOL_VERSIONS
        .iter()
        .copied()
        .find(|supported| *supported == requested)
        .unwrap_or(PROTOCOL_VERSION)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn result_response(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message },
    })
}

fn tool_result_response(id: Value, outcome: CallOutcome) -> Value {
    let (text, is_error) = match outcome {
        CallOutcome::Success(text) => (text, false),
        CallOutcome::Error(text) => (text, true),
    };
    result_response(
        id,
        json!({
            "content": [{ "type": "text", "text": text }],
            "isError": is_error,
        }),
    )
}

fn write_message<W: Write>(writer: &mut W, message: &Value) -> io::Result<()> {
    let mut encoded = serde_json::to_vec(message).map_err(io::Error::other)?;
    encoded.push(b'\n');
    writer.write_all(&encoded)?;
    writer.flush()
}

enum ReadLine {
    Eof,
    TooLong,
    Line(Vec<u8>),
}

/// Reads one newline-delimited message, bounded so an unterminated line cannot
/// grow without limit. A final line without a newline is still a message; a
/// line over the cap is discarded in full, including whatever follows on it.
fn read_line<R: BufRead>(reader: &mut R) -> io::Result<ReadLine> {
    let mut line = Vec::new();
    let read = {
        let mut limited = Read::take(&mut *reader, MAX_LINE_BYTES as u64 + 1);
        limited.read_until(b'\n', &mut line)?
    };

    if read == 0 {
        return Ok(ReadLine::Eof);
    }

    let ends_with_newline = line.last() == Some(&b'\n');
    if ends_with_newline || read <= MAX_LINE_BYTES {
        return Ok(ReadLine::Line(line));
    }

    discard_rest_of_line(reader)?;
    Ok(ReadLine::TooLong)
}

fn discard_rest_of_line<R: BufRead>(reader: &mut R) -> io::Result<()> {
    let mut discarded = Vec::new();
    loop {
        discarded.clear();
        let read = {
            let mut limited = Read::take(&mut *reader, MAX_LINE_BYTES as u64);
            limited.read_until(b'\n', &mut discarded)?
        };
        if read == 0 || discarded.last() == Some(&b'\n') {
            return Ok(());
        }
    }
}
