//! Spec 37 Task 5: the delivery routes through the same token-gated HTTP
//! surface the dialog will use.
//!
//! Pushes go to a local bare repository that Git treats as a github.com
//! remote (`bare_remote.rs`); `gh` is a fake script named for the test's own
//! repository (`set_test_gh_program`). Nothing reaches GitHub, and no test runs
//! the real `gh`: a repository without a named fake gets a path that does not
//! exist.

use super::*;
use std::os::unix::fs::PermissionsExt;
use workspace_engine::SessionStore;

#[path = "../../workspace-engine/tests/support/bare_remote.rs"]
pub(crate) mod bare_remote;
use bare_remote::BareRemote;

const TOKEN_VALUE: &str = "tok_delivery_route_never_shown_7c2e";
const TOKEN_ENV: &str = "DAMAIAN_TEST_DELIVERY_MCP_TOKEN";

/// The data directory every test here uses. Its user config turns off the
/// interactive-`PATH` lookup, which would only add a login shell to each
/// network Git command.
fn isolated_data_dir() -> &'static Path {
    static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();
    DATA_DIR.get_or_init(|| {
        let dir = data_dir_with("command_path_from_interactive_shell=false\n");
        unsafe { std::env::set_var("DAMAIAN_DATA_DIR", &dir) };
        dir
    })
}

fn data_dir_with(user_config: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "damaian-delivery-route-data-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(dir.join("config")).unwrap();
    fs::write(dir.join("config").join("user.conf"), user_config).unwrap();
    dir
}

/// A fake `gh`. Each call writes its argv (one per line) and stdin to
/// `<dir>/call-<n>.args|.stdin`, then answers from `<dir>/<what>.out|.exit`
/// where `<what>` is `auth`, `create`, `list` or `api`.
pub(crate) fn write_fake_gh(dir: &Path) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let script = dir.join("gh");
    fs::write(
        &script,
        format!(
            r#"#!/bin/sh
dir='{dir}'
n=$(ls "$dir" | grep -c '\.args$')
for a in "$@"; do printf '%s\n' "$a"; done > "$dir/call-$n.args"
cat > "$dir/call-$n.stdin"
case "$1 $2" in
  "auth status") f=auth ;;
  "pr create") f=create ;;
  "pr list") f=list ;;
  api*) f=api ;;
  *) f=other ;;
esac
[ -f "$dir/$f.out" ] && cat "$dir/$f.out"
if [ -f "$dir/$f.exit" ]; then exit "$(cat "$dir/$f.exit")"; fi
exit 0
"#,
            dir = dir.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    script
}

pub(crate) fn gh_answers(dir: &Path, what: &str, out: &str, exit: i32) {
    fs::write(dir.join(format!("{what}.out")), out).unwrap();
    fs::write(dir.join(format!("{what}.exit")), exit.to_string()).unwrap();
}

/// The fake `gh`'s calls, in order: (argv, stdin).
pub(crate) fn gh_calls(dir: &Path) -> Vec<(Vec<String>, String)> {
    let mut calls = Vec::new();
    for n in 0.. {
        let args = dir.join(format!("call-{n}.args"));
        if !args.exists() {
            break;
        }
        calls.push((
            fs::read_to_string(args)
                .unwrap()
                .lines()
                .map(str::to_string)
                .collect(),
            fs::read_to_string(dir.join(format!("call-{n}.stdin"))).unwrap_or_default(),
        ));
    }
    calls
}

/// A repository on `feature`, one commit ahead of `origin/main`, with a
/// signed-in fake `gh` that finds no pull request.
struct Fixture {
    remote: BareRemote,
    repo: String,
    gh_dir: PathBuf,
    session_id: String,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let data_dir = isolated_data_dir();
        let remote = BareRemote::new(name, true);
        remote.git(&["switch", "-q", "-c", "feature"]);
        remote.commit("src/cache.rs", "pub fn cache() {}\n", "Add the cache");
        let repo = remote.repo.to_string_lossy().to_string();
        let gh_dir = remote.base.join("gh");
        let gh = write_fake_gh(&gh_dir);
        gh_answers(&gh_dir, "auth", "Logged in to github.com account acme\n", 0);
        gh_answers(&gh_dir, "list", "[]", 0);
        gh_answers(&gh_dir, "api", "", 1);
        set_test_gh_program(&repo, &gh.to_string_lossy());
        let session_id = SessionStore::new(data_dir)
            .create_session(&repository_id_for_root(&remote.repo), "Delivery")
            .unwrap()
            .id;
        Self {
            remote,
            repo,
            gh_dir,
            session_id,
        }
    }

    fn prepare_push(&self, port: u16, token: &str) -> String {
        post(
            port,
            token,
            "/api/push-preparation",
            &[("repo", &self.repo), ("session_id", &self.session_id)],
        )
    }

    fn push(&self, port: u16, token: &str, prepared: &serde_json::Value, approval: &str) -> String {
        post(
            port,
            token,
            "/api/push",
            &[
                ("repo", &self.repo),
                ("session_id", &self.session_id),
                ("prepare_id", prepared["prepareId"].as_str().unwrap()),
                ("write", &prepared["write"].to_string()),
                ("approval", approval),
            ],
        )
    }

    /// A pushed `feature` and the preparation of its pull request, with the
    /// caller's title and summary so no drafting call is made.
    fn prepared_pull_request(&self, port: u16, token: &str) -> (serde_json::Value, String) {
        let prepared = body_json(&self.prepare_push(port, token));
        let pushed = self.push(port, token, &prepared, "push");
        assert!(pushed.starts_with("HTTP/1.1 200"), "{pushed}");
        let push_id = prepared["prepareId"].as_str().unwrap().to_string();
        let response = post(
            port,
            token,
            "/api/pull-request-preparation",
            &[
                ("repo", &self.repo),
                ("session_id", &self.session_id),
                ("push_id", &push_id),
                ("title", "Add the cache"),
                ("summary", "Caches lookups."),
                ("issues", "Fixes #12"),
            ],
        );
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        (body_json(&response), push_id)
    }

    fn create(
        &self,
        port: u16,
        token: &str,
        prepare_id: &str,
        write: &serde_json::Value,
        approval: &str,
        body: &str,
    ) -> String {
        post(
            port,
            token,
            "/api/pull-request",
            &[
                ("repo", &self.repo),
                ("session_id", &self.session_id),
                ("prepare_id", prepare_id),
                ("write", &write.to_string()),
                ("title", "Add the cache"),
                ("body", body),
                ("draft", "false"),
                ("approval", approval),
            ],
        )
    }

    fn status(&self, port: u16, token: &str) -> serde_json::Value {
        let response = get(
            port,
            token,
            &format!(
                "/api/delivery-status?repo={}&session={}",
                encode(&self.repo),
                encode(&self.session_id)
            ),
        );
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        body_json(&response)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.remote.base);
    }
}

fn serve() -> (u16, String) {
    let options = ShellOptions::new(0, None);
    let token = options.api_token.clone();
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    spawn_with_shell_stack("delivery-route-shell", move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            if let Err(error) = handle_connection(&mut stream, &options) {
                let _ =
                    write_basic_response(&mut stream, 500, "application/json", &json_error(&error));
            }
        }
    })
    .expect("spawn shell");
    (port, token)
}

fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            b' ' => "+".to_string(),
            other => format!("%{other:02X}"),
        })
        .collect()
}

fn post(port: u16, token: &str, path: &str, fields: &[(&str, &str)]) -> String {
    let body = fields
        .iter()
        .map(|(key, value)| format!("{key}={}", encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .write_all(
            format!(
                "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\ncontent-type: application/x-www-form-urlencoded\r\nx-damaian-api-token: {token}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

fn get(port: u16, token: &str, path: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .write_all(
            format!(
                "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nx-damaian-api-token: {token}\r\nconnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

fn body_json(response: &str) -> serde_json::Value {
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body)
        .unwrap_or(response);
    serde_json::from_str(body).unwrap_or_else(|error| panic!("{error}: {body}"))
}

#[test]
fn a_push_needs_approval_push_and_nothing_else() {
    let fixture = Fixture::new("route-push");
    let (port, token) = serve();
    let response = fixture.prepare_push(port, &token);
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    let prepared = body_json(&response);
    assert_eq!(prepared["canApply"], true, "{prepared}");
    assert_eq!(prepared["write"]["kind"], "pushBranch");

    for approval in ["", "pull_request", "commit", "branch", "yes"] {
        let refused = fixture.push(port, &token, &prepared, approval);
        assert!(refused.starts_with("HTTP/1.1 400"), "{approval}: {refused}");
        assert_eq!(body_json(&refused)["code"], "approval_required");
    }
    assert_eq!(fixture.remote.origin_branch("feature"), None, "nothing ran");

    let pushed = fixture.push(port, &token, &prepared, "push");
    assert!(pushed.starts_with("HTTP/1.1 200"), "{pushed}");
    assert_eq!(
        fixture.remote.origin_branch("feature").as_deref(),
        Some(fixture.remote.head().as_str())
    );

    let again = fixture.push(port, &token, &prepared, "push");
    assert!(again.starts_with("HTTP/1.1 409"), "{again}");
    assert_eq!(body_json(&again)["code"], "push_not_prepared");
}

#[test]
fn a_pull_request_needs_approval_pull_request_and_neither_record_stands_in() {
    let fixture = Fixture::new("route-pull-request");
    let (port, token) = serve();
    let (preparation, push_id) = fixture.prepared_pull_request(port, &token);
    assert_eq!(preparation["status"], "prepared", "{preparation}");
    assert_eq!(preparation["transport"]["kind"], "gh");
    let prepare_id = preparation["prepareId"].as_str().unwrap();
    let write = &preparation["write"];
    assert_eq!(write["kind"], "createPullRequest");

    // The push value on the publication route, whatever the record.
    for approval in ["", "push", "commit"] {
        let refused = fixture.create(port, &token, prepare_id, write, approval, "Body");
        assert!(refused.starts_with("HTTP/1.1 400"), "{approval}: {refused}");
        assert_eq!(body_json(&refused)["code"], "approval_required");
    }
    // The publication record sent to the push route, with the push value.
    let as_push = post(
        port,
        &token,
        "/api/push",
        &[
            ("repo", &fixture.repo),
            ("session_id", &fixture.session_id),
            ("prepare_id", prepare_id),
            ("write", &write.to_string()),
            ("approval", "push"),
        ],
    );
    assert!(as_push.starts_with("HTTP/1.1 409"), "{as_push}");
    assert_eq!(body_json(&as_push)["code"], "push_approval_mismatch");
    // The push record's act sent as the publication approval.
    let push_write = fixture.create(
        port,
        &token,
        prepare_id,
        &serde_json::to_value(
            workspace_engine::WorkspaceEngine::new(Config {
                data_dir: isolated_data_dir().to_path_buf(),
                ..Config::default()
            })
            .delivery
            .load_record(&push_id)
            .unwrap()
            .write,
        )
        .unwrap(),
        "pull_request",
        "Body",
    );
    assert!(push_write.starts_with("HTTP/1.1 409"), "{push_write}");
    assert_eq!(
        body_json(&push_write)["code"],
        "pull_request_approval_mismatch"
    );
    assert!(
        !gh_calls(&fixture.gh_dir)
            .iter()
            .any(|(args, _)| args[..2] == ["pr", "create"]),
        "nothing was sent"
    );

    gh_answers(
        &fixture.gh_dir,
        "create",
        "https://github.com/acme/widget/pull/7\n",
        0,
    );
    let created = fixture.create(
        port,
        &token,
        prepare_id,
        write,
        "pull_request",
        "The edited body.",
    );
    assert!(created.starts_with("HTTP/1.1 200"), "{created}");
    let created = body_json(&created);
    assert_eq!(created["pullRequest"]["number"], 7);
    assert_eq!(
        created["pullRequest"]["link"],
        "https://github.com/acme/widget/pull/7"
    );
    let sent = gh_calls(&fixture.gh_dir)
        .into_iter()
        .find(|(args, _)| args[..2] == ["pr", "create"])
        .expect("created through gh");
    assert_eq!(
        sent.1, "The edited body.",
        "the edited body is what was sent"
    );
}

#[test]
fn refusals_are_409s_that_carry_their_reason_and_preparation() {
    let fixture = Fixture::new("route-refusals");
    let (port, token) = serve();

    // The head is the remote's default branch.
    fixture.remote.git(&["switch", "-q", "main"]);
    let on_main = fixture.prepare_push(port, &token);
    assert!(on_main.starts_with("HTTP/1.1 409"), "{on_main}");
    let on_main = body_json(&on_main);
    assert_eq!(on_main["code"], "push_head_is_default", "{on_main}");
    assert!(
        on_main["message"]
            .as_str()
            .unwrap()
            .contains("default branch")
    );
    assert_eq!(
        on_main["preparation"]["refusalCode"],
        "push_head_is_default"
    );
    assert_eq!(on_main["preparation"]["canApply"], false);

    // Code mode only.
    fixture.remote.git(&["switch", "-q", "feature"]);
    SessionStore::new(isolated_data_dir())
        .set_session_mode(&fixture.session_id, SessionMode::Ask, "test")
        .unwrap();
    let ask = fixture.prepare_push(port, &token);
    assert!(ask.starts_with("HTTP/1.1 409"), "{ask}");
    assert_eq!(body_json(&ask)["code"], "delivery_not_code_mode");
    let status = fixture.status(port, &token);
    assert_eq!(status["canStart"], false);
    assert_eq!(status["unavailableCode"], "delivery_not_code_mode");

    // A pull request before its push finished.
    SessionStore::new(isolated_data_dir())
        .set_session_mode(&fixture.session_id, SessionMode::Code, "test")
        .unwrap();
    let prepared = body_json(&fixture.prepare_push(port, &token));
    let early = post(
        port,
        &token,
        "/api/pull-request-preparation",
        &[
            ("repo", &fixture.repo),
            ("session_id", &fixture.session_id),
            ("push_id", prepared["prepareId"].as_str().unwrap()),
            ("title", "Add the cache"),
        ],
    );
    assert!(early.starts_with("HTTP/1.1 409"), "{early}");
    let early = body_json(&early);
    assert_eq!(early["code"], "pull_request_push_not_finished", "{early}");
    assert_eq!(early["preparation"]["status"], "refused");

    // A record from another session is not applied from this one.
    let other = SessionStore::new(isolated_data_dir())
        .create_session(&repository_id_for_root(&fixture.remote.repo), "Other")
        .unwrap()
        .id;
    let foreign = post(
        port,
        &token,
        "/api/push",
        &[
            ("repo", &fixture.repo),
            ("session_id", &other),
            ("prepare_id", prepared["prepareId"].as_str().unwrap()),
            ("write", &prepared["write"].to_string()),
            ("approval", "push"),
        ],
    );
    assert!(foreign.starts_with("HTTP/1.1 400"), "{foreign}");
    assert_eq!(body_json(&foreign)["code"], "delivery_session_mismatch");
    assert_eq!(fixture.remote.origin_branch("feature"), None);
}

#[test]
fn the_status_reports_the_base_the_transport_and_an_open_pull_request() {
    let fixture = Fixture::new("route-status");
    let (port, token) = serve();
    let status = fixture.status(port, &token);
    assert_eq!(status["branch"], "feature", "{status}");
    assert_eq!(status["base"]["kind"], "resolved");
    assert_eq!(status["base"]["base"], "main");
    assert_eq!(status["aheadOfBase"], 1);
    assert_eq!(status["transport"]["kind"], "gh");
    assert!(status["transportReason"].as_str().unwrap().contains("gh"));
    assert_eq!(status["canStart"], true, "{status}");

    gh_answers(
        &fixture.gh_dir,
        "list",
        r#"[{"isDraft":false,"number":7,"state":"OPEN","url":"https://github.com/acme/widget/pull/7"}]"#,
        0,
    );
    let status = fixture.status(port, &token);
    assert_eq!(status["canStart"], false);
    assert_eq!(status["unavailableCode"], "pull_request_exists");
    assert_eq!(status["existing"][0]["number"], 7);

    // Signed out: no transport and how to set one up; the push may still start.
    gh_answers(&fixture.gh_dir, "auth", "", 1);
    let status = fixture.status(port, &token);
    assert!(status["transport"].is_null(), "{status}");
    assert!(!status["transportReason"].as_str().unwrap().is_empty());
    assert_eq!(status["canStart"], true);
}

/// The MCP token is a reference resolved inside the engine. With a server
/// that cannot be reached, no route's answer and no audit line carries it.
///
/// This test points `DAMAIAN_DATA_DIR` at a directory of its own, which
/// relies on nextest's process per test.
#[test]
fn no_route_answer_carries_the_mcp_token() {
    let data_dir = data_dir_with(&format!(
        "command_path_from_interactive_shell=false\n\
         mcp_server.github.transport=http\n\
         mcp_server.github.url=http://127.0.0.1:9/mcp\n\
         mcp_server.github.auth_token_env={TOKEN_ENV}\n\
         mcp_server.github.enabled=true\n\
         pull_request_mcp_server=github\n"
    ));
    unsafe {
        std::env::set_var("DAMAIAN_DATA_DIR", &data_dir);
        std::env::set_var(TOKEN_ENV, TOKEN_VALUE);
    }
    let remote = BareRemote::new("route-token", true);
    remote.git(&["switch", "-q", "-c", "feature"]);
    remote.commit("src/cache.rs", "pub fn cache() {}\n", "Add the cache");
    let repo = remote.repo.to_string_lossy().to_string();
    let session_id = SessionStore::new(&data_dir)
        .create_session(&repository_id_for_root(&remote.repo), "Token")
        .unwrap()
        .id;
    let (port, token) = serve();

    let status = get(
        port,
        &token,
        &format!(
            "/api/delivery-status?repo={}&session={}",
            encode(&repo),
            encode(&session_id)
        ),
    );
    assert!(status.starts_with("HTTP/1.1 200"), "{status}");
    let status_json = body_json(&status);
    assert!(status_json["transport"].is_null(), "{status_json}");
    let prepared = post(
        port,
        &token,
        "/api/push-preparation",
        &[("repo", &repo), ("session_id", &session_id)],
    );
    let prepared_json = body_json(&prepared);
    let pushed = post(
        port,
        &token,
        "/api/push",
        &[
            ("repo", &repo),
            ("session_id", &session_id),
            ("prepare_id", prepared_json["prepareId"].as_str().unwrap()),
            ("write", &prepared_json["write"].to_string()),
            ("approval", "push"),
        ],
    );
    assert!(pushed.starts_with("HTTP/1.1 200"), "{pushed}");
    let pull_request = post(
        port,
        &token,
        "/api/pull-request-preparation",
        &[
            ("repo", &repo),
            ("session_id", &session_id),
            ("push_id", prepared_json["prepareId"].as_str().unwrap()),
            ("title", "Add the cache"),
        ],
    );
    assert!(pull_request.starts_with("HTTP/1.1 409"), "{pull_request}");
    assert_eq!(
        body_json(&pull_request)["code"],
        "pull_request_no_transport"
    );
    for response in [&status, &prepared, &pushed, &pull_request] {
        assert!(!response.contains(TOKEN_VALUE), "{response}");
    }
    let audit = fs::read_to_string(data_dir.join("audit").join("events.jsonl")).unwrap_or_default();
    assert!(!audit.contains(TOKEN_VALUE));
    let _ = fs::remove_dir_all(&remote.base);
}

/// Spec 37 Task 7: closing the model's pull-request card is not an approval.
/// The route needs a stated outcome, and refuses a card the task is not
/// waiting on, so a client cannot settle a task by naming any proposal, or
/// claim a pull request the delivery engine never created.
#[test]
fn settling_a_pull_request_card_needs_an_outcome_and_a_pending_card() {
    let fixture = Fixture::new("route-proposal-settled");
    let (port, token) = serve();
    let settle = |outcome: &str, extra: &[(&str, &str)]| {
        let mut form = vec![
            ("repo", fixture.repo.as_str()),
            ("session_id", fixture.session_id.as_str()),
            ("task_id", "task-without-a-card"),
            ("proposal_id", "proposal-1"),
            ("outcome", outcome),
        ];
        form.extend_from_slice(extra);
        post(port, &token, "/api/pull-request-proposal-settled", &form)
    };

    for outcome in ["", "approve", "push"] {
        let refused = settle(outcome, &[]);
        assert!(refused.starts_with("HTTP/1.1 400"), "{outcome}: {refused}");
        assert_eq!(body_json(&refused)["code"], "outcome_required");
    }
    let unnamed = settle("created", &[]);
    assert!(
        unnamed.contains("missing form field: pull_request_id"),
        "{unnamed}"
    );

    for (outcome, extra) in [
        ("closed", &[][..]),
        ("created", &[("pull_request_id", "not-a-record")][..]),
    ] {
        let refused = settle(outcome, extra);
        assert!(refused.starts_with("HTTP/1.1 409"), "{outcome}: {refused}");
        assert_eq!(body_json(&refused)["code"], "pull_request_proposal_refused");
    }
    // Nothing was pushed or published by any of it.
    assert_eq!(fixture.remote.origin_branch("feature"), None);
    assert!(gh_calls(&fixture.gh_dir).is_empty());
}
