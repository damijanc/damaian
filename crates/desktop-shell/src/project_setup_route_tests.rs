//! Settings › General › Project setup (spec 122 Task 10): the project setup
//! routes, the quick check setting's storage, and the page's escaping.

use super::*;
use std::sync::OnceLock;
use workspace_engine::{
    CheckId, CheckKind, CheckOutcome, CheckScope, CommandOrigin, ProjectSetup, RunsIn,
    SecretScanner, SessionStore, SetupCheck, SetupCommand, SetupPart, SetupPartSelection,
    SetupSelection, SetupStore, VerificationEvent, VerificationOutcome, edit_setup,
    repository_id_for_root,
};

fn isolated_data_dir() -> &'static Path {
    static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();
    DATA_DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!(
            "damaian-project-setup-route-data-{}-{}",
            std::process::id(),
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

fn append_passed_setup_check(
    sessions: &SessionStore,
    session_id: &str,
    subproject: &str,
    directory: &str,
    command: &str,
) {
    let check = CheckId::new(directory, command);
    let setup = SetupCommand {
        part: SetupPart::Check,
        kind: Some(CheckKind::Tests),
        command: command.to_string(),
        directory: directory.to_string(),
        covers: Vec::new(),
        runs_in: RunsIn::Mac,
        sources: Vec::new(),
        origin: CommandOrigin::User,
    };
    let selection = SetupSelection {
        parts: vec![SetupPartSelection {
            subproject: subproject.to_string(),
            files: vec![format!("{directory}/src/a.php")],
            checks: vec![SetupCheck {
                check: check.clone(),
                kind: CheckKind::Tests,
                scope: CheckScope::Full,
                covers: Vec::new(),
                asks_every_time: false,
                command: setup,
            }],
            ..SetupPartSelection::default()
        }],
        limit_ms: 120_000,
        ..SetupSelection::default()
    };
    for event in [
        VerificationEvent::Started {
            task_id: "task".to_string(),
            attempt: 0,
            checks: vec![check.clone()],
        },
        VerificationEvent::Setup {
            task_id: "task".to_string(),
            selection,
        },
        VerificationEvent::Check {
            task_id: "task".to_string(),
            check,
            outcome: CheckOutcome::Ran {
                exit_code: Some(0),
                marker_id: "marker".to_string(),
                termination: None,
            },
            file_hashes: Default::default(),
            generation: 0,
        },
        VerificationEvent::Finished {
            task_id: "task".to_string(),
            outcome: VerificationOutcome::Passed,
        },
    ] {
        sessions
            .append_verification_event(session_id, &event)
            .unwrap();
    }
}

#[test]
fn task_offers_reach_the_session_and_dismiss_and_draft_are_kept_on_reload() {
    let data_dir = isolated_data_dir();
    let repo = repo_fixture("offers");
    fs::write(repo.join("api/Makefile"), "test:\n\ttrue\ncheck:\n\ttrue\n").unwrap();
    let repository_id = repository_id_for_root(&repo);
    let engine = engine_for_repo(&repo.to_string_lossy()).unwrap();
    let sessions = SessionStore::new(data_dir);
    let session = sessions.create_session(&repository_id, "offers").unwrap();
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
    sessions.append_project_setup(&session.id, &setup).unwrap();
    append_passed_setup_check(&sessions, &session.id, "api", "api", "make test");
    let _ = &engine;
    let (port, token) = serve();
    let session_query = format!(
        "/api/session?repo={}&session_id={}",
        encode(&repo.to_string_lossy()),
        encode(&session.id)
    );
    let first = get(port, &token, &session_query);
    assert!(first.starts_with("HTTP/1.1 200"), "{first}");
    let offers = body_json(&first)["taskOffers"].clone();
    assert_eq!(
        offers,
        serde_json::json!([{
            "kind": "saveSetup",
            "subproject": "api",
            "setup": {
                "commands": [{
                    "part": "check",
                    "kind": "tests",
                    "command": "make test",
                    "directory": "api",
                    "covers": [],
                    "runsIn": {"where": "mac"},
                    "sources": ["api/Makefile"],
                    "origin": "declared"
                }],
                "notes": []
            }
        }]),
        "{first}"
    );
    let after_a_turn = get(
        port,
        &token,
        &format!(
            "/api/project-setup/offers?repo={}&session={}",
            encode(&repo.to_string_lossy()),
            encode(&session.id)
        ),
    );
    assert_eq!(body_json(&after_a_turn)["taskOffers"], offers);

    let dismissed = post(
        port,
        &token,
        "/api/project-setup/dismiss",
        &[
            ("repo", &repo.to_string_lossy()),
            ("session", &session.id),
            ("subproject", "api"),
        ],
    );
    assert!(dismissed.starts_with("HTTP/1.1 200"), "{dismissed}");
    assert_eq!(body_json(&dismissed)["taskOffers"], serde_json::json!([]));
    let reloaded = get(port, &token, &session_query);
    assert_eq!(body_json(&reloaded)["taskOffers"], serde_json::json!([]));

    // A stale dismiss of an offer that is gone is refused, not repeated.
    let again = post(
        port,
        &token,
        "/api/project-setup/dismiss",
        &[
            ("repo", &repo.to_string_lossy()),
            ("session", &session.id),
            ("subproject", "api"),
        ],
    );
    assert!(again.starts_with("HTTP/1.1 500"), "{again}");

    // Save, then the draft offer appears; taking it returns a prompt and is kept.
    let second = sessions.create_session(&repository_id, "draft").unwrap();
    sessions.append_project_setup(&second.id, &setup).unwrap();
    append_passed_setup_check(&sessions, &second.id, "api", "api", "make test");
    let saved = post(
        port,
        &token,
        "/api/project-setup/save",
        &[
            ("repo", &repo.to_string_lossy()),
            ("session", &second.id),
            ("subproject", "api"),
        ],
    );
    assert!(saved.starts_with("HTTP/1.1 200"), "{saved}");
    assert_eq!(
        body_json(&saved)["taskOffers"],
        serde_json::json!([{"kind": "draftInstructions", "subproject": "api"}])
    );
    let draft = post(
        port,
        &token,
        "/api/project-setup/draft-instructions",
        &[
            ("repo", &repo.to_string_lossy()),
            ("session", &second.id),
            ("subproject", "api"),
        ],
    );
    assert!(draft.starts_with("HTTP/1.1 200"), "{draft}");
    let draft_json = body_json(&draft);
    let prompt = draft_json["prompt"].as_str().unwrap_or_default();
    assert!(prompt.contains("AGENTS.md"), "{prompt}");
    assert!(prompt.contains("make test"), "{prompt}");
    assert_eq!(draft_json["taskOffers"], serde_json::json!([]));
    let reloaded = get(
        port,
        &token,
        &format!(
            "/api/session?repo={}&session_id={}",
            encode(&repo.to_string_lossy()),
            encode(&second.id)
        ),
    );
    assert_eq!(body_json(&reloaded)["taskOffers"], serde_json::json!([]));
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

/// Spec 122 Task 9: Save uses the setup in force for the conversation, and a
/// command the user edited in Settings stays the command they wrote.
#[test]
fn save_keeps_a_command_edited_in_settings_after_the_conversation_opened() {
    let data_dir = isolated_data_dir();
    let repo = repo_fixture("save-settings");
    fs::write(repo.join("api/Makefile"), "test:\n\ttrue\ncheck:\n\ttrue\n").unwrap();
    let store = SetupStore::new(data_dir, SecretScanner::new(Vec::new()));
    let repository_id = repository_id_for_root(&repo);
    let shown = project_setup(
        "api",
        vec![command(
            SetupPart::Check,
            Some(CheckKind::Tests),
            "make test",
            "api",
            &["api/Makefile"],
        )],
    );
    store.save(&repository_id, &shown).unwrap();
    let engine = engine_for_repo(&repo.to_string_lossy()).unwrap();
    let sessions = SessionStore::new(data_dir);
    let session = sessions
        .create_session(&repository_id, "open before the edit")
        .unwrap();
    // The conversation worked out its own setup before Settings changed.
    sessions
        .append_project_setup(
            &session.id,
            &project_setup(
                "api",
                vec![command(
                    SetupPart::Check,
                    Some(CheckKind::Tests),
                    "make old",
                    "api",
                    &["api/Makefile"],
                )],
            ),
        )
        .unwrap();
    let mut edited = shown.clone();
    edited.commands[0].command = "make check".to_string();
    let edited = edit_setup(&repo, &shown, edited, &engine.scanner, &engine.path_policy).unwrap();
    assert!(
        store
            .replace_shown(&repository_id, "api", Some(&shown), Some(&edited))
            .unwrap()
    );
    let (port, token) = serve();
    let response = post(
        port,
        &token,
        "/api/project-setup/save",
        &[
            ("repo", &repo.to_string_lossy()),
            ("session", &session.id),
            ("subproject", "api"),
        ],
    );
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    let saved = store.saved(&repository_id).unwrap();
    assert_eq!(saved[0].commands[0].command, "make check");
    assert_eq!(saved[0].commands[0].origin, CommandOrigin::User);
}

/// Spec 122 Task 9: the page prints the engine's report sentences and offers,
/// uses text only, and asks the server for every action.
#[test]
fn the_project_setup_page_prints_engine_report_data_and_offers_as_text() {
    let app = include_str!("../static/app.js");
    for needed in [
        "report.subprojects",
        "display.subprojects",
        "report.couldNotRun",
        "report.unreliable",
        "report.undecided",
        "report.leftFailing",
        "report.withoutTests",
        "display.couldNotRun",
        "display.unreliable",
        "display.undecided",
        "display.leftFailing",
        "display.withoutTests",
        "display.notRun",
        "attachCommandBlocks(bubble, currentSessionId, repo(), message.content || \"\");",
        "renderTaskOffers",
        "taskOfferSetupLines",
        "task-offer-setup",
        "/api/project-setup/save",
        "/api/project-setup/dismiss",
        "/api/project-setup/draft-instructions",
        "Not now",
        "Draft AGENTS.md",
        "Write a test",
        "onTryToFix",
        "onLeaveFailing",
        "/api/try-to-fix-stream",
        "/api/leave-failing-stream",
        "decisionRunning",
        "setupSource",
        "setupRunsIn",
        "subprojectLabelForPath",
        "subprojectLabelForStep",
        "Git cannot undo this change",
    ] {
        assert!(app.contains(needed), "missing {needed:?} in app.js");
    }
    for name in [
        "drawTaskOffer",
        "taskOfferSetupLines",
        "renderTaskOffers",
        "createVerificationReportCard",
        "renderVerificationActions",
        "subprojectLabelForPath",
        "subprojectLabelForStep",
        "tryToFix",
        "leaveFailing",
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
    let card = crate::tests::app_js_function("createVerificationReportCard");
    assert!(
        card.contains("report.actions || []") && card.contains("action.kind === \"try_to_fix\""),
        "{card}"
    );
    assert!(
        card.contains("action.kind === \"leave_failing\"")
            && card.contains("other.disabled = true"),
        "{card}"
    );
    // The verdict's text asks for one of the two, so they stay in view: in the
    // footer, not in the collapsed details.
    assert!(
        card.contains("decisions.append(button)") && card.contains("footer.append(decisions)"),
        "{card}"
    );
    let row = crate::tests::app_js_function("drawTaskOffer");
    assert!(
        row.contains("save.disabled = true")
            && row.contains("dismiss.disabled = true")
            && row.contains("draft.disabled = true"),
        "{row}"
    );
    assert!(
        row.contains("taskOfferSetupLines(offer.setup)") && row.contains("task-offer-setup"),
        "{row}"
    );
    // The project setup row kinds include project_setup as plain text.
    let kinds = app
        .split("const SKILL_ROW_KINDS = new Set([")
        .nth(1)
        .and_then(|rest| rest.split("]);").next())
        .expect("plain status kinds");
    assert!(kinds.contains("\"project_setup\""), "{kinds}");
}

/// Spec 122 Task 9: Try to fix and Leave them are streams that the engine
/// refuses once the task went on, in plain words.
#[test]
fn try_to_fix_and_leave_failing_streams_refuse_when_the_task_went_on() {
    unsafe { std::env::set_var("DAMAIAN_MOCK_MODEL_RESPONSE", "Done.") };
    let data_dir = isolated_data_dir();
    let repo = repo_fixture("refuse-decide");
    let repository_id = repository_id_for_root(&repo);
    let sessions = SessionStore::new(data_dir);
    let session = sessions
        .create_session(&repository_id, "no failure")
        .unwrap();
    let (port, token) = serve();
    for path in ["/api/try-to-fix-stream", "/api/leave-failing-stream"] {
        let response = post(
            port,
            &token,
            path,
            &[
                ("repo", &repo.to_string_lossy()),
                ("session_id", &session.id),
            ],
        );
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(
            response.contains("The task went on, so there is no failure left to decide about"),
            "{response}"
        );
        assert!(!response.contains(r#"{"error":"{"#), "{response}");
    }
}
