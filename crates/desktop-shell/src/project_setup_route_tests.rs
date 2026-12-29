//! Settings › General › Project setup (spec 122 Task 10): the project setup
//! routes, the quick check setting's storage, and the page's escaping.

use super::*;
use std::sync::OnceLock;
use workspace_engine::{
    CheckId, CheckKind, CommandOrigin, ProjectSetup, RunsIn, SecretScanner, SetupCommand,
    SetupPart, SetupStore, repository_id_for_root,
};

fn isolated_data_dir() -> &'static Path {
    static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();
    DATA_DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!(
            "damaian-project-setup-route-data-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        unsafe { std::env::set_var("DAMAIAN_DATA_DIR", &dir) };
        dir
    })
}

fn repo_fixture(name: &str) -> PathBuf {
    let repo = std::env::temp_dir().join(format!(
        "damaian-project-setup-route-{name}-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(repo.join("api")).unwrap();
    fs::create_dir_all(repo.join("web")).unwrap();
    fs::write(repo.join("api/Makefile"), "test:\n\ttrue\n").unwrap();
    fs::write(
        repo.join("web/package.json"),
        "{\"scripts\":{\"test\":\"true\"}}\n",
    )
    .unwrap();
    repo
}

fn serve() -> (u16, String) {
    let options = ShellOptions::new(0, None);
    let token = options.api_token.clone();
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    spawn_with_shell_stack("project-setup-route-shell", move || {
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
        .map(|(_, b)| b)
        .unwrap_or(response);
    serde_json::from_str(body).unwrap_or_else(|error| panic!("{error}: {body}"))
}

fn setup_page(port: u16, token: &str, repo: &Path) -> serde_json::Value {
    let response = get(
        port,
        token,
        &format!(
            "/api/project-setup?repo={}",
            encode(&repo.to_string_lossy())
        ),
    );
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    body_json(&response)
}

fn command(
    part: SetupPart,
    kind: Option<CheckKind>,
    command: &str,
    directory: &str,
    sources: &[&str],
) -> SetupCommand {
    SetupCommand {
        part,
        kind,
        command: command.to_string(),
        directory: directory.to_string(),
        covers: Vec::new(),
        runs_in: RunsIn::Mac,
        sources: sources.iter().map(|source| source.to_string()).collect(),
        origin: CommandOrigin::Declared,
    }
}

fn project_setup(subproject: &str, commands: Vec<SetupCommand>) -> ProjectSetup {
    ProjectSetup {
        subproject: subproject.to_string(),
        commands,
        ..ProjectSetup::default()
    }
}

#[test]
fn the_route_lists_worked_commands_edits_in_place_and_removes_one_subproject() {
    let data_dir = isolated_data_dir();
    let repo = repo_fixture("edit");
    let store = SetupStore::new(data_dir, SecretScanner::new(Vec::new()));
    let repository_id = repository_id_for_root(&repo);
    let api = project_setup(
        "api",
        vec![command(
            SetupPart::Check,
            Some(CheckKind::Tests),
            "make test",
            "api",
            &["api/Makefile"],
        )],
    );
    let web = project_setup(
        "web",
        vec![command(
            SetupPart::Check,
            Some(CheckKind::Tests),
            "npm test",
            "web",
            &["web/package.json"],
        )],
    );
    store.save(&repository_id, &api).unwrap();
    store.save(&repository_id, &web).unwrap();
    store
        .record_run(
            &repository_id,
            &CheckId::new("api", "make test"),
            true,
            Some(1_500),
        )
        .unwrap();

    let (port, token) = serve();
    let page = setup_page(port, &token, &repo);
    assert_eq!(page["repositoryId"], repository_id.as_str());
    let setups = page["setups"].as_array().unwrap();
    assert_eq!(setups.len(), 2, "{page}");
    let shown = setups[0].clone();
    assert_eq!(shown["subproject"], "api");
    assert_eq!(shown["commands"][0]["command"], "make test");
    assert_eq!(shown["commands"][0]["workedHere"], true);
    assert_eq!(shown["commands"][0]["lastFullMs"], 1_500);
    assert_eq!(setups[1]["commands"][0]["workedHere"], false);
    assert!(setups[1]["commands"][0]["lastFullMs"].is_null());

    let mut edited = shown.clone();
    edited["commands"][0]["command"] = serde_json::json!("make check");
    let response = post(
        port,
        &token,
        "/api/project-setup",
        &[
            ("repo", &repo.to_string_lossy()),
            ("action", "save"),
            ("shown", &shown.to_string()),
            ("setup", &edited.to_string()),
        ],
    );
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert_eq!(body_json(&response)["outcome"], "done", "{response}");

    let saved = store.saved(&repository_id).unwrap();
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[0].subproject, "api");
    assert_eq!(saved[0].commands.len(), 1);
    assert_eq!(saved[0].commands[0].command, "make check");
    assert_eq!(saved[0].commands[0].origin, CommandOrigin::User);
    assert_eq!(saved[0].commands[0].directory, "api");
    assert_eq!(saved[0].commands[0].sources, ["api/Makefile"]);
    assert_eq!(saved[1], web);

    // The page that still shows the old setup cannot overwrite the edit.
    let mut late = shown.clone();
    late["commands"][0]["command"] = serde_json::json!("make late");
    let stale = post(
        port,
        &token,
        "/api/project-setup",
        &[
            ("repo", &repo.to_string_lossy()),
            ("action", "save"),
            ("shown", &shown.to_string()),
            ("setup", &late.to_string()),
        ],
    );
    assert_eq!(body_json(&stale)["outcome"], "changed_since", "{stale}");
    assert_eq!(
        store.saved(&repository_id).unwrap()[0].commands[0].command,
        "make check"
    );

    // Removing uses what the page showed too.
    let fresh = setup_page(port, &token, &repo);
    let current = fresh["setups"][0].clone();
    let stale_remove = post(
        port,
        &token,
        "/api/project-setup",
        &[
            ("repo", &repo.to_string_lossy()),
            ("action", "remove"),
            ("subproject", "api"),
            ("shown", &shown.to_string()),
        ],
    );
    assert_eq!(
        body_json(&stale_remove)["outcome"],
        "changed_since",
        "{stale_remove}"
    );
    let removed = post(
        port,
        &token,
        "/api/project-setup",
        &[
            ("repo", &repo.to_string_lossy()),
            ("action", "remove"),
            ("subproject", "api"),
            ("shown", &current.to_string()),
        ],
    );
    assert!(removed.starts_with("HTTP/1.1 200"), "{removed}");
    assert_eq!(body_json(&removed)["outcome"], "done", "{removed}");
    assert_eq!(
        store.saved(&repository_id).unwrap(),
        std::slice::from_ref(&web)
    );
}

#[test]
fn settings_for_one_repository_do_not_list_or_change_another() {
    let data_dir = isolated_data_dir();
    let repo = repo_fixture("mine");
    let other = repo_fixture("other");
    let store = SetupStore::new(data_dir, SecretScanner::new(Vec::new()));
    let setup = project_setup(
        "api",
        vec![command(
            SetupPart::Check,
            Some(CheckKind::Tests),
            "make test",
            "api",
            &["api/Makefile"],
        )],
    );
    store.save(&repository_id_for_root(&repo), &setup).unwrap();

    let (port, token) = serve();
    let other_page = setup_page(port, &token, &other);
    assert_eq!(other_page["setups"], serde_json::json!([]), "{other_page}");

    let shown = setup_page(port, &token, &repo)["setups"][0].clone();
    let mut edited = shown.clone();
    edited["commands"][0]["command"] = serde_json::json!("make other");
    let answer = post(
        port,
        &token,
        "/api/project-setup",
        &[
            ("repo", &other.to_string_lossy()),
            ("action", "save"),
            ("shown", &shown.to_string()),
            ("setup", &edited.to_string()),
        ],
    );
    assert_eq!(body_json(&answer)["outcome"], "changed_since", "{answer}");
    let remove = post(
        port,
        &token,
        "/api/project-setup",
        &[
            ("repo", &other.to_string_lossy()),
            ("action", "remove"),
            ("subproject", "api"),
            ("shown", &shown.to_string()),
        ],
    );
    assert_eq!(body_json(&remove)["outcome"], "changed_since", "{remove}");
    assert_eq!(
        store.saved(&repository_id_for_root(&repo)).unwrap(),
        [setup]
    );
}

#[test]
fn the_route_refuses_outside_directories_bounds_and_credentials_without_storing_or_echoing_them() {
    let data_dir = isolated_data_dir();
    let repo = repo_fixture("refuse");
    let repository_id = repository_id_for_root(&repo);
    let (port, token) = serve();
    let save = |setup: &ProjectSetup| {
        let fields = [
            ("repo".to_string(), repo.to_string_lossy().to_string()),
            ("action".to_string(), "save".to_string()),
            ("setup".to_string(), serde_json::to_string(setup).unwrap()),
        ];
        let borrowed: Vec<(&str, &str)> = fields
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        post(port, &token, "/api/project-setup", &borrowed)
    };

    let outside = save(&project_setup(
        "",
        vec![command(
            SetupPart::Check,
            Some(CheckKind::Tests),
            "make test",
            "../outside",
            &[],
        )],
    ));
    assert!(outside.starts_with("HTTP/1.1 500"), "{outside}");
    assert!(outside.contains("outside"), "{outside}");

    let secret = "ghp_a8Fk2LmQ9xZr4TvB7nWc1YpD6sHj3GeU5iKo".to_string();
    let refused = save(&project_setup(
        "",
        vec![command(
            SetupPart::Check,
            Some(CheckKind::Tests),
            &format!("make {secret}"),
            "",
            &[],
        )],
    ));
    assert!(refused.starts_with("HTTP/1.1 500"), "{refused}");
    assert!(!refused.contains(&secret), "{refused}");
    let mut many = Vec::new();
    for index in 0..21 {
        many.push(command(
            SetupPart::Check,
            Some(CheckKind::Tests),
            &format!("make target{index}"),
            "",
            &[],
        ));
    }
    let too_many = save(&project_setup("", many));
    assert!(too_many.starts_with("HTTP/1.1 500"), "{too_many}");
    assert!(too_many.contains("20"), "{too_many}");

    let store = SetupStore::new(data_dir, SecretScanner::new(Vec::new()));
    assert!(store.saved(&repository_id).unwrap().is_empty());
    let files_hold_secret = fs::read_dir(data_dir)
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().is_file())
        .any(|entry| {
            String::from_utf8_lossy(&fs::read(entry.path()).unwrap_or_default()).contains(&secret)
        });
    assert!(!files_hold_secret);
}

#[test]
fn a_blocked_command_is_stored_without_running_or_being_approved_and_is_still_blocked() {
    let data_dir = isolated_data_dir();
    let repo = repo_fixture("blocked");
    let repository_id = repository_id_for_root(&repo);
    let marker = repo.join("should-not-exist");
    let (port, token) = serve();
    let setup = project_setup(
        "",
        vec![
            command(
                SetupPart::Check,
                Some(CheckKind::Tests),
                "rm -rf /",
                "",
                &[],
            ),
            command(
                SetupPart::Check,
                Some(CheckKind::Tests),
                "touch should-not-exist",
                "",
                &[],
            ),
        ],
    );
    let response = post(
        port,
        &token,
        "/api/project-setup",
        &[
            ("repo", &repo.to_string_lossy()),
            ("action", "save"),
            ("setup", &serde_json::to_string(&setup).unwrap()),
        ],
    );
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");

    let store = SetupStore::new(data_dir, SecretScanner::new(Vec::new()));
    let saved = store.saved(&repository_id).unwrap().remove(0);
    assert_eq!(saved.commands.len(), 2);
    assert_eq!(saved.commands[0].origin, CommandOrigin::User);
    assert!(!marker.exists(), "storing a command must never run it");

    let engine = engine_for_repo(&repo.to_string_lossy()).unwrap();
    let proposal = engine
        .validation_orchestrator
        .propose_setup_command(&repo, &repo, "rm -rf /", &saved.commands[0])
        .unwrap();
    assert!(proposal.blocked, "{proposal:?}");
}

#[test]
fn the_project_setup_page_escapes_data_and_sits_above_project_checks() {
    let html = include_str!("../static/index.html");
    let setup_at = html
        .find("id=\"project-setup-section\"")
        .expect("Project setup section");
    let checks_at = html
        .find("id=\"project-checks-section\"")
        .expect("Project checks section");
    assert!(
        setup_at < checks_at,
        "Project setup is above Project checks"
    );
    for expected in [
        "Project setup",
        "Run the full test suite by itself when it takes at most",
        "quick-check-minutes-input",
    ] {
        assert!(html.contains(expected), "missing {expected:?}");
    }
    let app = include_str!("../static/app.js");
    assert!(
        app.contains("Damaian works this out the first time it changes this project."),
        "the empty setup sentence is shown"
    );
    for name in [
        "refreshProjectSetup",
        "drawProjectSetupList",
        "projectSetupRow",
        "projectSetupStored",
        "editProjectSetup",
        "deleteProjectSetup",
        "refreshProjectSetupPage",
        "refreshQuickCheckSetting",
        "saveQuickCheckSetting",
        "formatQuickCheckMinutes",
    ] {
        let function = crate::tests::app_js_function(name);
        for markup in [
            "innerHTML",
            "insertAdjacentHTML",
            "outerHTML",
            "renderMarkdown",
        ] {
            assert!(!function.contains(markup), "{name} uses {markup}");
        }
    }
    let save = crate::tests::app_js_function("saveQuickCheckSetting");
    assert!(save.contains("dataset.seconds"), "{save}");
    assert!(save.contains("Math.round(Number(value) * 60)"), "{save}");
    assert!(
        save.contains("String(seconds) === input.dataset.seconds"),
        "an unchanged value is not written again: {save}"
    );
    let format = crate::tests::app_js_function("formatQuickCheckMinutes");
    assert!(format.contains("value % 60 === 0"), "{format}");
    assert!(format.contains("toFixed(4)"), "{format}");
    let refresh = crate::tests::app_js_function("refreshQuickCheckSetting");
    assert!(!refresh.contains("/api/config-set"), "{refresh}");
}
