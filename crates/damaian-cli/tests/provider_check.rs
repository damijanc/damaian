//! Spec 117 Task 5: `damaian provider-check`, end to end through the real
//! binary and `curl`, against a stub provider on an ephemeral loopback port.
//! Nothing leaves the machine.

use serde_json::{Value, json};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

static COUNTER: AtomicU64 = AtomicU64::new(1);
const KEY_VARIABLE: &str = "DAMAIAN_TEST_PROVIDER_KEY";
const SENTINEL_KEY: &str = "sk-live-abcdefghijklmnopqrstuvwxyz";
const PROBE_TOKEN: &str = "PROBE_TOKEN_9F31A";

#[derive(Clone, Copy, Default)]
struct Behaviour {
    rejects_key: bool,
    rejects_tools: bool,
}

/// Answers each probe request by what it asks, and keeps what it was sent.
struct Stub {
    base_url: String,
    requests: Arc<Mutex<Vec<(String, Value)>>>,
}

impl Stub {
    fn start(behaviour: Behaviour) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the stub provider");
        let base_url = format!("http://{}", listener.local_addr().expect("address"));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                serve(stream, behaviour, &seen);
            }
        });
        Self { base_url, requests }
    }

    fn bodies(&self) -> Vec<Value> {
        let requests = self.requests.lock().expect("requests");
        requests.iter().map(|(_, body)| body.clone()).collect()
    }

    fn sent_an_image(&self) -> bool {
        self.bodies()
            .iter()
            .any(|body| body.to_string().contains("image_url"))
    }
}

fn serve(mut stream: TcpStream, behaviour: Behaviour, seen: &Mutex<Vec<(String, Value)>>) {
    let mut raw = Vec::new();
    let mut buffer = [0u8; 8192];
    let (head, body) = loop {
        let read = stream.read(&mut buffer).unwrap_or(0);
        if read == 0 {
            return;
        }
        raw.extend_from_slice(&buffer[..read]);
        let Some(end) = raw.windows(4).position(|window| window == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&raw[..end]).to_string();
        let length = head
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
            .and_then(|(_, value)| value.trim().parse::<usize>().ok())
            .unwrap_or(0);
        if raw.len() >= end + 4 + length {
            break (head, raw[end + 4..end + 4 + length].to_vec());
        }
    };
    let (status, answer) = if head.starts_with("POST /v1/chat/completions") {
        let body: Value = serde_json::from_slice(&body).expect("a JSON body");
        let answer = answer(&body, behaviour);
        seen.lock().expect("requests").push((head, body));
        answer
    } else {
        // `/api/show`: this is not Ollama, so no truncation check follows.
        ("404 Not Found", "{}".to_string())
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
        answer.len()
    );
}

fn answer(body: &Value, behaviour: Behaviour) -> (&'static str, String) {
    if behaviour.rejects_key {
        return (
            "401 Unauthorized",
            json!({"error":{"message":format!("bad key {SENTINEL_KEY}")}}).to_string(),
        );
    }
    let text = body["messages"].to_string();
    let has_tools = body.get("tools").is_some_and(|tools| !tools.is_null());
    if has_tools && behaviour.rejects_tools {
        return (
            "400 Bad Request",
            json!({"error":{"message":"tools are not supported by this model"}}).to_string(),
        );
    }
    let call = |id: &str, value: &str| {
        json!({"id":id,"type":"function","function":{
            "name":"probe_echo","arguments":json!({"value":value}).to_string()}})
    };
    let mut message = json!({"role":"assistant","content":"READY"});
    if has_tools {
        message["content"] = json!("");
        message["tool_calls"] = if text.contains(PROBE_TOKEN) {
            json!([call("one", PROBE_TOKEN)])
        } else {
            json!([call("one", "one"), call("two", "two")])
        };
    } else if text.contains(PROBE_TOKEN) {
        message["content"] = json!(PROBE_TOKEN);
    } else if text.contains("two halves") {
        message["content"] = json!("yellow green");
    }
    let usage = json!({"prompt_tokens": if text.contains("image_url") { 300 } else { 40 },
        "completion_tokens":2});
    if body["stream"] == json!(true) {
        let answer = format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            json!({"choices":[{"delta":message}]}),
            json!({"choices":[],"usage":usage})
        );
        ("200 OK", answer)
    } else {
        (
            "200 OK",
            json!({"choices":[{"message":message}],"usage":usage}).to_string(),
        )
    }
}

struct Fixture {
    data: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.data);
    }
}

impl Fixture {
    /// `stub` is configured but not active: the active provider stays the
    /// built-in one, which no test here may reach.
    fn new(stub: &Stub) -> Self {
        let data = std::env::temp_dir().join(format!(
            "damaian-cli-provider-check-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let fixture = Self { data };
        fixture.configure(&format!(
            "model_provider.stub.label=Stub\n\
             model_provider.stub.base_url={}\n\
             model_provider.stub.api_key_env={KEY_VARIABLE}\n\
             model_provider.stub.models=stub-model|other-model\n",
            stub.base_url
        ));
        fixture
    }

    fn configure(&self, text: &str) {
        fs::create_dir_all(self.data.join("config")).expect("config folder");
        fs::write(self.data.join("config/user.conf"), text).expect("user config");
    }

    fn check(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_damaian"))
            .arg("provider-check")
            .args(args)
            .env("DAMAIAN_DATA_DIR", &self.data)
            .env(KEY_VARIABLE, SENTINEL_KEY)
            .env_remove("DAMAIAN_ADMIN_CONFIG")
            .env_remove("DAMAIAN_MOCK_MODEL_RESPONSE")
            .output()
            .expect("cli should run")
    }

    fn profiles(&self) -> Vec<Value> {
        let Ok(text) = fs::read_to_string(self.data.join("provider-capabilities.json")) else {
            return Vec::new();
        };
        let file: Value = serde_json::from_str(&text).expect("profile JSON");
        file["profiles"].as_array().expect("profiles").clone()
    }

    fn assert_no_key(&self, output: &Output) {
        for stream in [&output.stdout, &output.stderr] {
            assert!(!String::from_utf8_lossy(stream).contains(SENTINEL_KEY));
        }
        assert_no_key_in(&self.data);
    }
}

fn assert_no_key_in(folder: &Path) {
    for entry in fs::read_dir(folder).expect("data folder") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            assert_no_key_in(&path);
        } else {
            let text = fs::read(&path).unwrap_or_default();
            assert!(
                !String::from_utf8_lossy(&text).contains(SENTINEL_KEY),
                "{} holds the key",
                path.display()
            );
        }
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

/// The table row for `label`, without its padding.
fn row(output: &Output, label: &str) -> String {
    let stdout = stdout(output);
    let line = stdout
        .lines()
        .find_map(|line| line.trim_start().strip_prefix(label))
        .unwrap_or_else(|| panic!("no `{label}` row in:\n{stdout}"));
    line.trim().to_string()
}

#[test]
fn it_prints_every_capability_and_stores_the_profile() {
    let stub = Stub::start(Behaviour::default());
    let fixture = Fixture::new(&stub);
    let output = fixture.check(&["--provider", "stub"]);
    assert!(output.status.success(), "{}", stderr(&output));

    for label in [
        "Connection",
        "Streaming",
        "Usage reporting",
        "Native tool calls",
        "Tool results",
        "Parallel tool calls",
    ] {
        assert_eq!(row(&output, label), "observed", "{label}");
    }
    assert!(row(&output, "Image input").starts_with("not tested"));
    assert!(stdout(&output).contains("Published limits: none"));

    let profiles = fixture.profiles();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0]["provider"], "stub");
    assert_eq!(
        profiles[0]["model"], "stub-model",
        "the provider's first model"
    );
    assert!(!stub.sent_an_image());
    let requests = stub.requests.lock().expect("requests");
    assert!(requests[0].0.contains(SENTINEL_KEY), "the key was sent");
    drop(requests);
    let audit = fs::read_to_string(fixture.data.join("audit/events.jsonl")).expect("audit log");
    assert_eq!(audit.matches("provider_probe_run").count(), 1);
    fixture.assert_no_key(&output);
}

#[test]
fn it_defaults_to_the_active_provider_and_model() {
    let stub = Stub::start(Behaviour::default());
    let fixture = Fixture::new(&stub);
    let config = fs::read_to_string(fixture.data.join("config/user.conf")).expect("config");
    fixture.configure(&format!(
        "{config}model_provider=stub\nmodel_name=other-model\n"
    ));
    let output = fixture.check(&[]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(fixture.profiles()[0]["model"], "other-model");

    let output = fixture.check(&["--model", "third-model"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let models: Vec<Value> = fixture
        .profiles()
        .iter()
        .map(|profile| profile["model"].clone())
        .collect();
    assert_eq!(models, ["other-model", "third-model"]);
}

#[test]
fn a_failed_connection_exits_non_zero_and_keeps_the_earlier_result() {
    let good = Stub::start(Behaviour::default());
    let fixture = Fixture::new(&good);
    assert!(fixture.check(&["--provider", "stub"]).status.success());
    // The same address, so the same stored profile, with a server that now
    // refuses the key.
    let before = fixture.profiles();
    let refusing = Stub::start(Behaviour {
        rejects_key: true,
        ..Behaviour::default()
    });
    let failing = Fixture::new(&refusing);
    let mut seeded = before.clone();
    seeded[0]["baseUrl"] = json!(refusing.base_url);
    fs::write(
        failing.data.join("provider-capabilities.json"),
        json!({"version":1,"profiles":seeded}).to_string(),
    )
    .expect("seeded profile");

    let output = failing.check(&["--provider", "stub"]);
    assert!(!output.status.success());
    assert_eq!(
        row(&output, "Connection"),
        "unsupported: authentication failed"
    );
    assert_eq!(failing.profiles(), seeded, "the earlier result is kept");
    assert!(stderr(&output).contains("not saved"), "{}", stderr(&output));
    failing.assert_no_key(&output);
}

#[test]
fn a_model_without_native_tools_gets_the_warning() {
    let stub = Stub::start(Behaviour {
        rejects_tools: true,
        ..Behaviour::default()
    });
    let fixture = Fixture::new(&stub);
    let output = fixture.check(&["--provider", "stub"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(row(&output, "Native tool calls").contains("tools are not supported"));
    assert!(stdout(&output).contains("Damaian works poorly without them"));
}

#[test]
fn the_image_step_runs_when_asked_and_again_once_it_has_a_result() {
    let stub = Stub::start(Behaviour::default());
    let fixture = Fixture::new(&stub);
    let output = fixture.check(&["--provider", "stub", "--image"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(row(&output, "Image input"), "observed");
    assert!(
        stdout(&output).contains("260 tokens"),
        "{}",
        stdout(&output)
    );

    // Without the step the new profile would drop the image result.
    stub.requests.lock().expect("requests").clear();
    let output = fixture.check(&["--provider", "stub"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stub.sent_an_image());
    assert_eq!(row(&output, "Image input"), "observed");
}

/// A mistyped option must not turn into a paid run of something else.
#[test]
fn help_and_mistakes_send_nothing() {
    let stub = Stub::start(Behaviour::default());
    let fixture = Fixture::new(&stub);
    let help = fixture.check(&["--help"]);
    assert!(help.status.success());
    let text = stdout(&help);
    assert!(text.contains("up to seven small billed requests"), "{text}");
    assert!(text.contains("two more"), "{text}");
    assert!(text.contains("no repository content"), "{text}");

    for (args, reason) in [
        (vec!["--provider", "stub", "--picture"], "--picture"),
        (vec!["--provider"], "--provider needs"),
        (vec!["--provider", "--image"], "--provider needs"),
        (vec!["--provider", "stub", "--model"], "--model needs"),
        (vec!["--provider", "nowhere"], "nowhere"),
    ] {
        let output = fixture.check(&args);
        assert!(!output.status.success(), "{args:?}");
        assert!(
            stderr(&output).contains(reason),
            "{args:?}: {}",
            stderr(&output)
        );
    }
    assert!(stub.bodies().is_empty());
}

/// The CLI reads keys from the environment only. A key kept in the Keychain
/// is the usual setup, so the message must say what to do about it.
#[test]
fn a_keychain_key_is_explained() {
    let stub = Stub::start(Behaviour::default());
    let fixture = Fixture::new(&stub);
    fixture.configure(
        "model_provider.remote.base_url=https://provider.invalid\n\
         model_provider.remote.api_key_env=keychain:remote-key\n\
         model_provider.remote.models=m\n",
    );
    let output = fixture.check(&["--provider", "remote"]);
    assert!(!output.status.success());
    let message = stderr(&output);
    assert!(message.contains("Keychain"), "{message}");
    assert!(message.contains("--key-env"), "{message}");
    assert!(fixture.profiles().is_empty());
}
