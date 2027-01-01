//! Browser diagnostics through an MCP server, and the artifacts a
//! diagnostic run leaves for the UI.

use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) fn handle_reveal_web_diagnostic_artifact(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let repo = required_form(&form, "repo")?;
    let relative_path = required_form(&form, "path")?;
    let config = config_for_repo(&repo)?;
    let path = reveal_web_diagnostic_artifact(&config, &relative_path)?;
    write_response(
        stream,
        request,
        200,
        "application/json",
        &format!("{{\"path\":\"{}\"}}", escape_json(&path.to_string_lossy())),
    )
}

pub(crate) fn handle_web_diagnostic_artifact(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let repo = request.param("repo").unwrap_or_default();
    let relative_path = request
        .param("path")
        .ok_or_else(|| "path is required".to_string())?;
    let engine = engine_for_repo(&repo)?;
    let path = web_diagnostic_artifact_path(&engine.config, &relative_path)?;
    let bytes = fs::read(&path).map_err(|error| error.to_string())?;
    write_binary_response(stream, request, 200, content_type_for_path(&path), &bytes)
}

/// The run-code tool of the official Playwright server, newest name first. It
/// has no tool that inspects a page, so Damaian sends it one fixed script.
const PLAYWRIGHT_CODE_TOOLS: [&str; 2] = ["browser_run_code_unsafe", "browser_run_code"];
const PLAYWRIGHT_SCRIPT: &str = include_str!("playwright_diagnostic.js");

#[derive(Clone)]
struct McpBrowserDiagnosticsRunner {
    pub(crate) servers: Vec<BrowserDiagnosticsMcpServer>,
    pub(crate) data_dir: PathBuf,
}

#[derive(Clone)]
struct BrowserDiagnosticsMcpServer {
    pub(crate) config: McpServerConfig,
    pub(crate) auth_token: Option<String>,
}

impl std::fmt::Debug for McpBrowserDiagnosticsRunner {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpBrowserDiagnosticsRunner")
            .field(
                "servers",
                &self
                    .servers
                    .iter()
                    .map(|server| server.config.id.as_str())
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl WebDiagnosticsRunner for McpBrowserDiagnosticsRunner {
    fn inspect(&self, call: &WebDiagnosticCall) -> workspace_engine::Result<WebDiagnosticReport> {
        self.call_compatible_tool(&["inspect_page", "inspect_web_page"], call)
    }

    fn run_scenario(
        &self,
        call: &WebDiagnosticCall,
    ) -> workspace_engine::Result<WebDiagnosticReport> {
        self.call_compatible_tool(&["run_web_scenario", "run_scenario"], call)
    }
}

impl McpBrowserDiagnosticsRunner {
    fn call_compatible_tool(
        &self,
        preferred_tools: &[&str],
        call: &WebDiagnosticCall,
    ) -> workspace_engine::Result<WebDiagnosticReport> {
        let mut last_error = None;
        // Diagnostics run outside any turn, so there is no session to attribute
        // these servers to — the entry's kind still identifies them.
        let registry = ProcessRegistry::open(&self.data_dir)?;
        for server in &self.servers {
            let scratch = BrowserScratch::create()?;
            let mut client = match McpClient::connect(
                &scratch.config_for(&server.config),
                server.auth_token.clone(),
                &registry,
                "",
                Duration::from_secs(15),
            ) {
                Ok(client) => client,
                Err(error) => {
                    last_error = Some(format!("{}: {error}", server.config.id));
                    continue;
                }
            };
            let tools = match client.list_tools(Duration::from_secs(15)) {
                Ok(tools) => tools,
                Err(error) => {
                    last_error = Some(format!("{}: {error}", server.config.id));
                    continue;
                }
            };
            let Some(tool_name) = preferred_tools
                .iter()
                .chain(&PLAYWRIGHT_CODE_TOOLS)
                .find(|candidate| tools.iter().any(|tool| tool.name == **candidate))
            else {
                continue;
            };
            let runs_script = PLAYWRIGHT_CODE_TOOLS.contains(tool_name);
            let arguments = if runs_script {
                // A server on another machine could not hand the file over.
                let screenshots = (server.config.transport == McpTransport::Stdio)
                    .then_some(scratch.folder.as_path());
                playwright_arguments(call, screenshots)?
            } else {
                mcp_browser_arguments(tool_name, call)?
            };
            match client.call_tool(tool_name, &arguments, Duration::from_secs(60)) {
                Ok(result) => {
                    let text = if runs_script {
                        playwright_result(&result.text)
                    } else {
                        result.text
                    };
                    return Ok(browser_report_from_tool_result(
                        WebDiagnosticReport::from_text(text, result.is_error),
                        call,
                        &self.data_dir,
                        &format!("MCP server `{}` tool `{}`", server.config.id, tool_name),
                    ));
                }
                Err(error) => {
                    last_error = Some(format!("{} {tool_name}: {error}", server.config.id));
                }
            }
        }
        Err(workspace_engine::ClientError::InvalidInput(format!(
            "No compatible browser diagnostic MCP tool found. Expected one of: {}, {}.{}",
            preferred_tools.join(", "),
            PLAYWRIGHT_CODE_TOOLS.join(", "),
            last_error
                .map(|error| format!(" Last error: {error}"))
                .unwrap_or_default()
        )))
    }
}

/// A folder for what one diagnostic leaves behind, deleted with it. The
/// screenshots worth keeping are copied into the data directory before that.
struct BrowserScratch {
    folder: PathBuf,
}

impl BrowserScratch {
    fn create() -> workspace_engine::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let folder = std::env::temp_dir().join(format!(
            "damaian-browser-{}-{}-{}",
            std::process::id(),
            browser_diagnostic_run_id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&folder)?;
        Ok(Self { folder })
    }

    /// The official server writes its logs into the folder it was started in:
    /// the user's repository, or `/` for the installed app, where that fails.
    fn config_for(&self, config: &McpServerConfig) -> McpServerConfig {
        const OUTPUT: &str = "PLAYWRIGHT_MCP_OUTPUT_DIR";
        let mut config = config.clone();
        if !config.env.iter().any(|(key, _)| key == OUTPUT) {
            let folder = self.folder.to_string_lossy().to_string();
            config.env.push((OUTPUT.to_string(), folder));
        }
        config
    }
}

impl Drop for BrowserScratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

/// The fixed script with this call's arguments as its only data.
pub(crate) fn playwright_arguments(
    call: &WebDiagnosticCall,
    screenshots: Option<&Path>,
) -> workspace_engine::Result<String> {
    let invalid = |message: String| workspace_engine::ClientError::InvalidInput(message);
    // The server refuses other schemes in its own tool, but not in a script.
    let scheme = call.url.split("://").next().unwrap_or_default();
    if !["http", "https"].contains(&scheme.to_ascii_lowercase().as_str()) {
        return Err(invalid(
            "A browser diagnostic opens only http and https pages.".to_string(),
        ));
    }
    let mut input = serde_json::from_str::<serde_json::Value>(&call.arguments_json)
        .map_err(|error| invalid(error.to_string()))?;
    let Some(object) = input.as_object_mut() else {
        return Err(invalid(
            "browser diagnostic arguments must be an object".to_string(),
        ));
    };
    object.insert("url".to_string(), call.url.clone().into());
    object.insert(
        "screenshots".to_string(),
        serde_json::json!(screenshots.map(|folder| folder.to_string_lossy())),
    );
    let code = PLAYWRIGHT_SCRIPT.replacen("__DAMAIAN_INPUT__", &input.to_string(), 1);
    Ok(serde_json::json!({ "code": code.trim_end() }).to_string())
}

/// The script's JSON out of the server's Markdown, which also repeats the
/// script and describes the page. Anything else is returned as it came.
pub(crate) fn playwright_result(text: &str) -> String {
    text.split_once("### Result\n")
        .and_then(|(_, rest)| {
            serde_json::Deserializer::from_str(rest)
                .into_iter::<serde_json::Value>()
                .next()?
                .ok()
        })
        .map_or_else(|| text.to_string(), |value| value.to_string())
}

pub(crate) fn browser_diagnostics_runner_for_config(
    config: &Config,
) -> Option<WebDiagnosticsRunnerHandle> {
    let servers = config
        .active_mcp_servers()
        .into_iter()
        .filter(|server| looks_like_browser_diagnostics_server(server))
        .map(|server| BrowserDiagnosticsMcpServer {
            config: server.clone(),
            auth_token: if server.transport == McpTransport::Http {
                resolve_mcp_token(&server.auth_token_env)
            } else {
                None
            },
        })
        .collect::<Vec<_>>();
    (!servers.is_empty()).then(|| {
        WebDiagnosticsRunnerHandle::new(McpBrowserDiagnosticsRunner {
            servers,
            data_dir: config.data_dir.clone(),
        })
    })
}

/// Copies artifacts into the data dir and records which server answered.
/// A structured report carries that in `via` and is rendered by the engine;
/// only unstructured output gets the prose prefix.
pub(crate) fn browser_report_from_tool_result(
    mut report: WebDiagnosticReport,
    call: &WebDiagnosticCall,
    data_dir: &Path,
    via: &str,
) -> WebDiagnosticReport {
    materialize_browser_artifacts(&mut report, call, data_dir);
    if report.details.is_none() {
        // Unstructured output: keep the old prose prefix, which is the only
        // place the model learns which server answered.
        report.text = format!(
            "{} via {via}:\n{}",
            if report.is_error {
                "Browser diagnostic failed"
            } else {
                "Browser diagnostic result"
            },
            report.text
        );
    }
    report.via = Some(via.to_string());
    report
}

fn materialize_browser_artifacts(
    report: &mut WebDiagnosticReport,
    call: &WebDiagnosticCall,
    data_dir: &Path,
) {
    if report.artifacts.is_empty() {
        return;
    }
    let session_id = call.session_id.as_deref().unwrap_or("unknown-session");
    let task_id = call.task_id.as_deref().unwrap_or("unknown-task");
    let run_id = browser_diagnostic_run_id();
    let relative_dir = PathBuf::from("web-diagnostics")
        .join(session_id)
        .join(task_id)
        .join(run_id);
    let target_dir = data_dir.join(&relative_dir);

    for artifact in &mut report.artifacts {
        let source = PathBuf::from(&artifact.path);
        if !source.is_absolute() || !source.is_file() {
            continue;
        }
        let Some(file_name) = source.file_name() else {
            continue;
        };
        if fs::create_dir_all(&target_dir).is_err() {
            continue;
        }
        let target = target_dir.join(file_name);
        if fs::copy(&source, &target).is_ok() {
            let relative = relative_dir.join(file_name);
            let source_text = artifact.path.clone();
            artifact.path = relative.to_string_lossy().to_string();
            report.text = report.text.replace(&source_text, &artifact.path);
        }
    }
}

fn browser_diagnostic_run_id() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default();
    format!("run-{millis}")
}

pub(crate) fn web_diagnostic_artifact_path(
    config: &Config,
    relative_path: &str,
) -> Result<PathBuf, String> {
    let relative = Path::new(relative_path);
    if relative.is_absolute()
        || !relative_path.starts_with("web-diagnostics/")
        || relative
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err("artifact path must be a Damaian web-diagnostics relative path".to_string());
    }
    let candidate = config.data_dir.join(relative);
    let data_dir = config
        .data_dir
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let canonical = candidate
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if !canonical.starts_with(&data_dir) {
        return Err("artifact path escapes the Damaian data directory".to_string());
    }
    Ok(canonical)
}

/// Where `POST /api/reveal-web-diagnostic-artifact` may point Finder: exactly
/// what `GET /api/web-diagnostic-artifact` may read (spec 12 `context.md`
/// §3.4), so nothing outside `<data-dir>/web-diagnostics/` can be revealed.
pub(crate) fn web_diagnostic_reveal_target(config: &Config, path: &str) -> Result<PathBuf, String> {
    web_diagnostic_artifact_path(config, path)
}

fn reveal_web_diagnostic_artifact(config: &Config, path: &str) -> Result<PathBuf, String> {
    let file = web_diagnostic_reveal_target(config, path)?;
    let status = Command::new("open")
        .arg("-R")
        .arg(&file)
        .status()
        .map_err(|error| format!("failed to open Finder: {error}"))?;
    if status.success() {
        Ok(file)
    } else {
        Err(format!("Finder launch failed with status {status}"))
    }
}

/// A recorded diagnostic as the card reads it, live or on reload. The record
/// is camelCase at the envelope and snake_case inside `report`.
pub(crate) fn web_diagnostic_json(record: &WebDiagnosticRecord) -> String {
    serde_json::to_string(record).unwrap_or_else(|_| "{}".to_string())
}

fn content_type_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "json" => "application/json; charset=utf-8",
        "txt" | "log" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn looks_like_browser_diagnostics_server(server: &McpServerConfig) -> bool {
    let haystack = format!(
        "{} {} {} {} {}",
        server.id,
        server.label,
        server.command,
        server.args.join(" "),
        server.url
    )
    .to_ascii_lowercase();
    haystack.contains("playwright")
        || haystack.contains("browser")
        || haystack.contains("web-diagnostic")
}

pub(crate) fn mcp_browser_arguments(
    tool_name: &str,
    call: &WebDiagnosticCall,
) -> workspace_engine::Result<String> {
    if tool_name != "run_scenario" || call.kind != WebDiagnosticKind::Scenario {
        return Ok(call.arguments_json.clone());
    }
    let mut value = serde_json::from_str::<serde_json::Value>(&call.arguments_json)
        .map_err(|error| workspace_engine::ClientError::InvalidInput(error.to_string()))?;
    let Some(object) = value.as_object_mut() else {
        return Ok(call.arguments_json.clone());
    };
    let mut steps = Vec::new();
    steps.push(serde_json::json!({"action": "goto", "url": call.url}));
    if let Some(serde_json::Value::Array(actions)) = object.remove("actions") {
        steps.extend(actions);
    }
    object.insert("steps".to_string(), serde_json::Value::Array(steps));
    Ok(value.to_string())
}

#[cfg(test)]
mod playwright_tests {
    use super::*;

    fn call(tool: &str, arguments: serde_json::Value) -> WebDiagnosticCall {
        WebDiagnosticCall::from_tool_call(tool, &arguments.to_string())
            .expect("valid arguments")
            .expect("a browser call")
    }

    fn runner(name: &str, command: &str, args: Vec<String>) -> McpBrowserDiagnosticsRunner {
        let data_dir = std::env::temp_dir().join(format!(
            "damaian-playwright-{name}-{}-{}",
            std::process::id(),
            browser_diagnostic_run_id()
        ));
        fs::create_dir_all(&data_dir).unwrap();
        let config = Config {
            data_dir: data_dir.clone(),
            mcp_enabled: true,
            mcp_servers: vec![McpServerConfig {
                id: "playwright".to_string(),
                label: String::new(),
                transport: McpTransport::Stdio,
                command: command.to_string(),
                args,
                env: Vec::new(),
                url: String::new(),
                auth_token_env: String::new(),
                enabled: true,
                require_approval: true,
            }],
            ..Config::default()
        };
        McpBrowserDiagnosticsRunner {
            servers: vec![BrowserDiagnosticsMcpServer {
                config: config.mcp_servers[0].clone(),
                auth_token: None,
            }],
            data_dir,
        }
    }

    #[test]
    fn what_the_model_writes_stays_data_in_the_script() {
        let hostile = "#a\"}; throw 1; //`${x}` __DAMAIAN_INPUT__";
        let call = call(
            "run_web_scenario",
            serde_json::json!({
                "url": "http://localhost:5001/",
                "actions": [{"action": "click", "selector": hostile}],
            }),
        );

        let arguments = playwright_arguments(&call, Some(Path::new("/tmp/shots"))).unwrap();

        let code = serde_json::from_str::<serde_json::Value>(&arguments).unwrap()["code"]
            .as_str()
            .unwrap()
            .to_string();
        let (before, rest) = code.split_once("const input = ").unwrap();
        assert!(!before.contains("__DAMAIAN_INPUT__"));
        let input = serde_json::Deserializer::from_str(rest)
            .into_iter::<serde_json::Value>()
            .next()
            .unwrap()
            .unwrap();
        assert_eq!(input["actions"][0]["selector"], hostile);
        assert_eq!(input["url"], "http://localhost:5001/");
        assert_eq!(input["screenshots"], "/tmp/shots");
    }

    /// The server refuses `file:` in its own navigation tool, not in a script.
    #[test]
    fn a_page_that_is_not_http_is_refused() {
        for url in ["file:///etc/passwd", "data:text/html,x", "chrome://version"] {
            let call = call("inspect_web_page", serde_json::json!({ "url": url }));
            assert!(playwright_arguments(&call, None).is_err(), "{url}");
        }
    }

    #[test]
    fn only_the_result_is_read_from_the_servers_answer() {
        let answer = "### Result\n{\"title\":\"a\\n### Result\\n{}\"}\n\
                      ### Ran Playwright code\n```js\nawait x;\n```\n### Page\n- Page URL: y";
        assert_eq!(
            playwright_result(answer),
            r####"{"title":"a\n### Result\n{}"}"####
        );
        assert_eq!(
            playwright_result("### Error\nno page"),
            "### Error\nno page"
        );
    }

    /// A stand-in with the official server's tool names. It answers with a
    /// screenshot in the folder it was given for its output.
    const OFFICIAL_SHAPED_SERVER: &str = r####"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{},"serverInfo":{"name":"Playwright","version":"0"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"browser_navigate","inputSchema":{"type":"object"}},{"name":"browser_run_code_unsafe","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
    *'"name":"browser_run_code_unsafe"'*)
      printf 'png' > "$PLAYWRIGHT_MCP_OUTPUT_DIR/page-1.png"
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"### Result\\n{\\"final_url\\":\\"http://localhost:5001/\\",\\"page_errors\\":[\\"TypeError: boom\\"],\\"artifact_metadata\\":[{\\"kind\\":\\"screenshot\\",\\"path\\":\\"%s/page-1.png\\"}]}\\n### Ran Playwright code"}]}}\n' "$id" "$PLAYWRIGHT_MCP_OUTPUT_DIR" ;;
  esac
done
"####;

    #[test]
    fn the_official_server_gives_a_typed_report_and_leaves_no_files_behind() {
        let mut runner = runner("official", "/bin/sh", Vec::new());
        let script = runner.data_dir.join("server.sh");
        fs::write(&script, OFFICIAL_SHAPED_SERVER).unwrap();
        runner.servers[0].config.args = vec![script.to_string_lossy().to_string()];

        let report = runner
            .inspect(&call(
                "inspect_web_page",
                serde_json::json!({ "url": "http://localhost:5001/" }),
            ))
            .expect("a report");

        assert!(!report.tool_failed());
        let details = report.details.expect("typed details");
        assert_eq!(details.page_errors, ["TypeError: boom"]);
        let screenshot = &report.artifacts[0].path;
        assert!(screenshot.starts_with("web-diagnostics/"), "{screenshot}");
        assert_eq!(fs::read(runner.data_dir.join(screenshot)).unwrap(), b"png");
        let ours = format!("damaian-browser-{}-", std::process::id());
        let left = fs::read_dir(std::env::temp_dir())
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(&ours))
            .count();
        assert_eq!(left, 0, "the server's own folder is removed");
    }

    /// Runs the script in a real browser through the official server. Give the
    /// command and its arguments separated by `|`:
    ///
    /// ```sh
    /// DAMAIAN_TEST_PLAYWRIGHT="npx|-y|@playwright/mcp@latest|--headless|--isolated" \
    ///   cargo test -p desktop-shell --lib -- --ignored --nocapture the_real_playwright_server
    /// ```
    #[test]
    #[ignore]
    fn the_real_playwright_server_reports_errors_and_runs_a_scenario() {
        const PAGE: &str = r####"<!doctype html><title>Shop</title><h1>Shop</h1>
<form id="f"><input id="name"><select id="size"><option>S</option><option>L</option></select>
<button type="button" id="go">Say hello</button></form><p role="status" id="out"></p>
<script>
const out = document.getElementById("out");
document.getElementById("go").onclick = () => { alert("hi"); out.textContent = `Hello ${document.getElementById("name").value} ${document.getElementById("size").value}`; };
document.getElementById("f").onsubmit = (event) => { event.preventDefault(); out.textContent = "Sent"; };
console.error("config missing"); console.warn("old api"); fetch("/api/missing");
setTimeout(() => { throw new TypeError("cart is undefined"); }, 20);
</script>"####;
        let command = std::env::var("DAMAIAN_TEST_PLAYWRIGHT").expect("DAMAIAN_TEST_PLAYWRIGHT");
        let mut parts = command.split('|').map(str::to_string);
        let runner = runner("real", &parts.next().unwrap(), parts.collect());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut request = [0_u8; 4096];
                let read = stream.read(&mut request).unwrap_or(0);
                let missing = request[..read].starts_with(b"GET /api");
                let (status, body) = if missing {
                    ("404 Not Found", "")
                } else {
                    ("200 OK", PAGE)
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });

        let report = runner
            .inspect(&call("inspect_web_page", serde_json::json!({ "url": url })))
            .expect("an inspection");
        println!("{}", report.render_for_model().unwrap_or_default());
        let details = report.details.expect("typed details");
        assert_eq!(details.status, Some(200));
        assert_eq!(details.title.as_deref(), Some("Shop"));
        assert_eq!(details.page_errors, ["TypeError: cart is undefined"]);
        let missing = details
            .console
            .iter()
            .find(|entry| entry.text == "config missing");
        let at = missing.and_then(|entry| entry.location.clone()).unwrap();
        assert_eq!(at.line, Some(8), "the page's own line");
        assert_eq!(details.failed_requests.len(), 1);
        assert_eq!(details.failed_requests[0].status, Some(404));
        let png = fs::read(runner.data_dir.join(&report.artifacts[0].path)).unwrap();
        assert!(png.starts_with(b"\x89PNG"));

        let report = runner
            .run_scenario(&call(
                "run_web_scenario",
                serde_json::json!({
                    "url": url,
                    "viewport": {"width": 800, "height": 600},
                    "actions": [
                        {"action": "goto", "value": url},
                        {"action": "fill", "selector": "#name", "value": "Ada"},
                        {"action": "select", "selector": "#size", "value": "L"},
                        {"action": "click", "selector": "#go"},
                        {"action": "expect_text", "text": "Hello Ada L"},
                        {"action": "screenshot"},
                        {"action": "submit", "selector": "#f"},
                        {"action": "expect_text", "selector": "#out", "text": "Sent"},
                        {"action": "press", "key": "Tab"},
                        {"action": "wait", "ms": 50},
                        {"action": "expect_selector", "selector": "#go"},
                        {"action": "goto", "value": "http://example.com/"},
                        {"action": "click", "selector": "#go"},
                    ],
                }),
            ))
            .expect("a scenario");
        println!(
            "{}",
            report.render_for_model().unwrap_or(report.text.clone())
        );
        let details = report.details.expect("typed details");
        let failed = details.steps.iter().filter(|step| !step.success);
        let failed = failed.map(|step| step.step).collect::<Vec<_>>();
        assert_eq!(failed, [12], "{:?}", details.steps);
        assert_eq!(details.steps.len(), 12, "nothing runs after a failed step");
        assert_eq!(details.page_errors.len(), 1, "the page is loaded once");
        assert_eq!(report.artifacts.len(), 2);
        assert_eq!(report.artifacts[0].width, Some(800));

        let report = runner
            .inspect(&call(
                "inspect_web_page",
                serde_json::json!({ "url": "http://127.0.0.1:1/" }),
            ))
            .expect("a report of the failure");
        assert!(report.tool_failed(), "{report:?}");
    }
}
