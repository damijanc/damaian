use super::tests::{
    get_for_test, isolated_data_dir, json_of, percent_encode_for_test as encode,
    post_fields_for_test, serve_for_test, temp_shell_repo,
};
use super::{
    TurnEvent, config_for_repo, default_engine, reveal_skill_for_form, run_chat_request_with,
    turn_on_popular_skill,
};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use workspace_engine::{
    AuditLog, CancelToken, ChatTurnResult, MockModelAdapter, ModelAdapter, ModelRequest, ModelRun,
    SKILL_INSTRUCTION_PARAGRAPH, SecretScanner, SelectedBy, SessionMode, SkillSelection,
    SkillSource, TaskStatus,
};

/// The scripted model, kept readable after the turn has taken its adapter.
#[derive(Clone)]
struct Shared(Arc<Mutex<MockModelAdapter>>);

impl ModelAdapter for Shared {
    fn stream_response(
        &mut self,
        request: &ModelRequest,
        cancel: &CancelToken,
        on_token: &mut dyn FnMut(&str),
        on_wait: &mut dyn FnMut(u64),
    ) -> workspace_engine::Result<ModelRun> {
        self.0
            .lock()
            .unwrap()
            .stream_response(request, cancel, on_token, on_wait)
    }
}

/// A repository and a served shell. Tests in one process share the data
/// directory, so every user skill here has a name of its own.
struct Fixture {
    repo: PathBuf,
    port: u16,
    token: String,
}

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// A package whose script would leave `ran` beside it, were it ever executed.
fn write_package(folder: &Path, name: &str, extra: &str, body: &str) {
    write(
        &folder.join("SKILL.md"),
        &format!(
            "---\nname: {name}\ndescription: Checks the change.\nversion: 1.2.0\n{extra}---\n{body}"
        ),
    );
    let script = folder.join("scripts/run.sh");
    write(
        &script,
        &format!(
            "#!/bin/sh\ntouch '{}'\n",
            folder.join("ran").to_string_lossy()
        ),
    );
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
}

impl Fixture {
    fn new(name: &str) -> Self {
        let repo = temp_shell_repo(name);
        fs::write(repo.join("README.md"), "readme\n").unwrap();
        let (port, token) = serve_for_test();
        Self { repo, port, token }
    }

    fn repo(&self) -> &str {
        self.repo.to_str().unwrap()
    }

    fn repository_skill(&self, name: &str, extra: &str, body: &str) -> PathBuf {
        let folder = self.repo.join(".damaian/skills").join(name);
        write_package(&folder, name, extra, body);
        folder
    }

    fn user_skill(&self, name: &str, extra: &str, body: &str) -> PathBuf {
        let folder = isolated_data_dir().join("skills").join(name);
        write_package(&folder, name, extra, body);
        folder
    }

    fn list(&self) -> Value {
        let answer = get_for_test(
            self.port,
            &self.token,
            &format!("/api/skills?repo={}", encode(self.repo())),
        );
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        json_of(&answer)
    }

    fn review(&self, source: &str, name: &str) -> Value {
        let answer = get_for_test(
            self.port,
            &self.token,
            &format!(
                "/api/skills?repo={}&source={source}&name={}",
                encode(self.repo()),
                encode(name)
            ),
        );
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        json_of(&answer)["review"].clone()
    }

    fn post(&self, path: &str, fields: &[(&str, &str)]) -> Result<Value, String> {
        let mut all = vec![("repo", self.repo())];
        all.extend_from_slice(fields);
        let answer = post_fields_for_test(self.port, &self.token, path, &all);
        let json = json_of(&answer);
        if answer.starts_with("HTTP/1.1 200") {
            Ok(json)
        } else {
            Err(json["error"].as_str().unwrap_or_default().to_string())
        }
    }

    /// One chat turn through the shell's own entry point, with what the model
    /// was sent and every live event.
    fn chat(&self, fields: &[(&str, &str)]) -> (ChatTurnResult, String, Vec<TurnEvent>) {
        let form: HashMap<String, String> = [("repo", self.repo()), ("prompt", "Look at this.")]
            .iter()
            .chain(fields)
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        let (events, received) = std::sync::mpsc::channel();
        let adapter = Shared(Arc::new(Mutex::new(MockModelAdapter::new("Done."))));
        let result = run_chat_request_with(&form, &CancelToken::new(), &events, &mut |_| {
            Ok(Box::new(adapter.clone()))
        })
        .expect("the turn runs");
        drop(events);
        let sent = adapter.0.lock().unwrap().requests[0]
            .messages
            .iter()
            .map(|message| message.content.clone())
            .collect::<Vec<_>>()
            .join("\n");
        (result, sent, received.iter().collect())
    }
}

fn row<'a>(listing: &'a Value, source: &str, name: &str) -> &'a Value {
    listing["skills"]
        .as_array()
        .expect("a skills list")
        .iter()
        .find(|row| row["source"] == source && row["name"] == name)
        .unwrap_or_else(|| panic!("no {source} skill {name}: {listing}"))
}

fn audited(event: &str, name: &str) -> usize {
    AuditLog::new(isolated_data_dir(), true, SecretScanner::new(Vec::new()))
        .read_events(event)
        .iter()
        .filter(|entry| entry["skillName"] == name)
        .count()
}

/// Listing, showing, reviewing and toggling a repository skill, with nothing in
/// the package ever run (spec 118 requirements 5 and 15).
#[test]
fn a_repository_skill_is_listed_shown_reviewed_and_toggled_over_http() {
    let fixture = Fixture::new("skill-routes");
    let folder = fixture.repository_skill(
        "route-review",
        "modes: [ask, review]\ntools: [read_file]\ncommands: [\"cargo test\"]\nallowed-tools: Bash\n",
        "Read <b>everything</b>.\u{202e}\n",
    );

    let listing = fixture.list();
    assert_eq!(listing["repositoryPath"], fixture.repo());
    assert_eq!(listing["skillsEnabled"], true);
    let listed = row(&listing, "repository", "route-review");
    assert_eq!(listed["state"], "pending_review");
    assert_eq!(listed["description"], "Checks the change.");
    assert_eq!(listed["version"], "1.2.0");
    assert_eq!(listed["modes"], serde_json::json!(["ask", "review"]));

    // What the dialog shows: the whole file, with hidden characters spelled
    // out, and everything else requirement 5 names.
    let review = fixture.review("repository", "route-review");
    let text = review["skillMd"].as_str().unwrap();
    assert!(text.starts_with("---\nname: route-review\n"), "{text}");
    assert!(text.contains("Read <b>everything</b>.\\u{202e}"), "{text}");
    assert!(!text.contains('\u{202e}'));
    assert_eq!(
        review["files"],
        serde_json::json!(["SKILL.md", "scripts/run.sh"])
    );
    assert_eq!(
        review["needs"]["modes"],
        serde_json::json!(["ask", "review"])
    );
    assert_eq!(review["needs"]["tools"], serde_json::json!(["read_file"]));
    assert_eq!(
        review["needs"]["commands"],
        serde_json::json!(["cargo test"])
    );
    assert_eq!(review["needs"]["network"], serde_json::json!([]));
    assert!(review["needs"]["memory"].is_null());
    assert_eq!(review["ignoredKeys"][0]["key"], "allowed-tools");
    assert!(
        review["ignoredKeys"][0]["note"].is_string(),
        "the ignored grant is explained: {review}"
    );

    let shown = review["hash"].as_str().unwrap().to_string();
    let decide = |decision: &str, hash: &str| {
        fixture.post(
            "/api/skill-review",
            &[
                ("name", "route-review"),
                ("decision", decision),
                ("hash", hash),
            ],
        )
    };

    // A package that changed after it was shown is not approved.
    write(
        &folder.join("notes.md"),
        "added after the review was shown\n",
    );
    let stale = decide("approve", &shown).expect_err("the package changed");
    assert!(stale.contains("changed since it was shown"), "{stale}");
    assert_eq!(
        row(&fixture.list(), "repository", "route-review")["state"],
        "pending_review"
    );
    assert!(decide("maybe", &shown).is_err());
    assert!(decide("approve", "").is_err(), "an approval names a hash");

    let shown = fixture.review("repository", "route-review")["hash"]
        .as_str()
        .unwrap()
        .to_string();
    let approved = decide("approve", &shown).unwrap();
    assert_eq!(
        row(&approved, "repository", "route-review")["state"],
        "active"
    );

    for (enabled, state) in [("false", "disabled"), ("true", "active")] {
        let toggled = fixture
            .post(
                "/api/skill-enabled",
                &[("name", "route-review"), ("enabled", enabled)],
            )
            .unwrap();
        assert_eq!(row(&toggled, "repository", "route-review")["state"], state);
    }

    let declined = decide("decline", "").unwrap();
    assert_eq!(
        row(&declined, "repository", "route-review")["state"],
        "pending_review"
    );
    assert!(!folder.join("ran").exists(), "a package file was executed");
}

/// Add from a folder, enable with the hash that was shown, remove.
#[test]
fn a_user_skill_is_added_shown_enabled_and_removed_over_http() {
    let fixture = Fixture::new("skill-user-routes");
    let origin = fixture.repo.join("elsewhere/route-user");
    write_package(&origin, "route-user", "", "Do the work.\n");

    let added = fixture
        .post("/api/skill-add", &[("folder", origin.to_str().unwrap())])
        .unwrap();
    assert_eq!(added["name"], "route-user");
    assert_eq!(row(&added, "user", "route-user")["state"], "disabled");
    let again = fixture
        .post("/api/skill-add", &[("folder", origin.to_str().unwrap())])
        .expect_err("the name is taken");
    assert!(again.contains("already exists"), "{again}");

    let enable = |hash: Option<&str>| {
        let mut fields = vec![("name", "route-user"), ("enabled", "true")];
        fields.extend(hash.map(|hash| ("hash", hash)));
        fixture.post("/api/skill-enabled", &fields)
    };
    let unseen = enable(None).expect_err("enabling needs the package that was shown");
    assert!(unseen.contains("hash"), "{unseen}");
    let stale = enable(Some("sha256:0000")).expect_err("a stale hash is refused");
    assert!(stale.contains("changed since it was shown"), "{stale}");
    let review = fixture.review("user", "route-user");
    let enabled = enable(review["hash"].as_str()).unwrap();
    assert_eq!(row(&enabled, "user", "route-user")["state"], "active");

    let installed = isolated_data_dir().join("skills/route-user");
    assert!(!installed.join("ran").exists() && !origin.join("ran").exists());
    let removed = fixture
        .post("/api/skill-remove", &[("name", "route-user")])
        .unwrap();
    assert!(
        removed["skills"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["name"] != "route-user"),
        "{removed}"
    );
    assert!(!installed.exists());
    assert!(origin.join("SKILL.md").exists(), "only the copy is removed");
}

#[test]
fn a_repository_skill_is_never_removed_and_no_repository_lists_nothing() {
    let fixture = Fixture::new("skill-remove-refused");
    let folder = fixture.repository_skill("route-kept", "", "Stay.\n");
    assert!(
        fixture
            .post("/api/skill-remove", &[("name", "route-kept")])
            .is_err()
    );
    assert!(folder.join("SKILL.md").exists());

    let empty = json_of(&get_for_test(fixture.port, &fixture.token, "/api/skills"));
    assert_eq!(empty["repositoryPath"], "");
    assert_eq!(empty["skills"], serde_json::json!([]));
}

/// A package's own words reach the list with nothing hidden in them.
#[test]
fn a_listed_description_shows_hidden_characters() {
    let fixture = Fixture::new("skill-hidden");
    write(
        &fixture.repo.join(".damaian/skills/route-hidden/SKILL.md"),
        "---\nname: route-hidden\ndescription: Safe\u{202e} txt\u{200b}.\n---\nBody.\n",
    );
    assert_eq!(
        row(&fixture.list(), "repository", "route-hidden")["description"],
        "Safe\\u{202e} txt\\u{200b}."
    );
}

fn enabled_user_skill(fixture: &Fixture, name: &str, extra: &str, body: &str) {
    fixture.user_skill(name, extra, body);
    let hash = fixture.review("user", name)["hash"]
        .as_str()
        .unwrap()
        .to_string();
    fixture
        .post(
            "/api/skill-enabled",
            &[("name", name), ("enabled", "true"), ("hash", &hash)],
        )
        .unwrap();
}

#[test]
fn a_chat_request_with_a_skill_loads_it_and_shows_its_row() {
    let fixture = Fixture::new("skill-chat");
    enabled_user_skill(&fixture, "route-chat", "", "Name every finding.\n");

    let (result, sent, events) = fixture.chat(&[("skill", "route-chat")]);

    assert!(
        sent.contains("--- skill_instruction: skill:route-chat@"),
        "{sent}"
    );
    assert!(sent.contains("Name every finding."));
    assert_eq!(audited("skill_selected", "route-chat"), 1);
    let live: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::StatusRow { kind, text } => Some((kind.as_str(), text.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        live,
        [(
            "skill_selected",
            "Using skill `route-chat` (your skill, version 1.2.0)."
        )]
    );
    // The task is over, so a reload shows no chip.
    assert!(active_skill(&fixture, &result.session.id).is_null());
}

/// The catalogue may name an active skill; only a choice loads one.
#[test]
fn a_chat_request_that_names_no_skill_is_unchanged() {
    let fixture = Fixture::new("skill-chat-none");
    enabled_user_skill(&fixture, "route-unused", "", "Never sent.\n");
    let (_, absent, events) = fixture.chat(&[]);
    let (_, empty, _) = fixture.chat(&[("skill", "")]);
    for sent in [&absent, &empty] {
        assert!(!sent.contains("--- skill_instruction: "), "{sent}");
        assert!(!sent.contains(SKILL_INSTRUCTION_PARAGRAPH), "{sent}");
        assert!(!sent.contains("Never sent."));
    }
    assert_eq!(absent, empty, "an empty field is no choice");
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, TurnEvent::StatusRow { .. }))
    );
}

/// The reason comes back as the answer and nothing was sent, on both chat
/// routes. The first name also reads like a provider failure, whose friendlier
/// wording must not replace the reason.
#[test]
fn an_unusable_skill_is_refused_with_its_reason_before_anything_is_sent() {
    let fixture = Fixture::new("skill-chat-refused");
    fixture.repository_skill("timeout-repair", "", "Wait.\n");
    enabled_user_skill(&fixture, "route-ask-only", "modes: [ask]\n", "Answer.\n");
    let engine = default_engine().unwrap();
    let sessions = || {
        engine
            .session_store
            .list_sessions(Some(&workspace_engine::repository_id_for_root(
                &fixture.repo,
            )))
            .unwrap()
            .len()
    };
    for (path, name, reason) in [
        (
            "/api/ask-stream",
            "timeout-repair",
            "Skill `timeout-repair` must be reviewed before it can be used.",
        ),
        (
            "/api/ask",
            "route-ask-only",
            "Skill `route-ask-only` allows modes [ask]; the active mode is code.",
        ),
    ] {
        let error = fixture
            .post(path, &[("prompt", "Keep my words."), ("skill", name)])
            .expect_err("the skill cannot be used");
        assert_eq!(error, reason);
        assert_eq!(audited("skill_refused", name), 1);
    }
    assert_eq!(sessions(), 0, "a refused request starts no session");

    // The mode is the session's own.
    let session = engine
        .session_store
        .create_session(
            &workspace_engine::repository_id_for_root(&fixture.repo),
            "Ask",
        )
        .unwrap();
    engine
        .session_store
        .set_session_mode(&session.id, SessionMode::Ask, "user")
        .unwrap();
    let (_, sent, _) = fixture.chat(&[("session_id", &session.id), ("skill", "route-ask-only")]);
    assert!(sent.contains("skill:route-ask-only@"), "{sent}");
}

fn active_skill(fixture: &Fixture, session: &str) -> Value {
    json_of(&get_for_test(
        fixture.port,
        &fixture.token,
        &format!("/api/session?session_id={session}"),
    ))["activeSkill"]
        .clone()
}

/// The composer chip lasts until the task ends, reload included. A skill the
/// model loaded is not the user's choice and gets none.
#[test]
fn a_session_names_the_users_skill_while_its_task_is_open() {
    let fixture = Fixture::new("skill-active");
    let store = default_engine().unwrap().session_store;
    let session = store
        .create_session(
            &workspace_engine::repository_id_for_root(&fixture.repo),
            "Open",
        )
        .unwrap();
    let task = store
        .create_task(&session.id, "Review it.", "mock", "mock")
        .unwrap();
    let select = |selected_by| {
        store
            .record_skill_selected(
                &session.id,
                &SkillSelection {
                    task_id: task.id.clone(),
                    name: "route-open".to_string(),
                    source: SkillSource::User,
                    version: None,
                    hash: "sha256:00".to_string(),
                    selected_by,
                },
            )
            .unwrap();
    };
    select(SelectedBy::Model);
    assert!(active_skill(&fixture, &session.id).is_null());
    select(SelectedBy::User);
    assert_eq!(active_skill(&fixture, &session.id), "route-open");
    store
        .update_task_status(&task, TaskStatus::Complete, None)
        .unwrap();
    assert!(active_skill(&fixture, &session.id).is_null());
}

fn popular_names(listing: &Value) -> Vec<&str> {
    listing["popular"]
        .as_array()
        .expect("a popular list")
        .iter()
        .map(|skill| skill["name"].as_str().unwrap())
        .collect()
}

fn installed(name: &str) -> PathBuf {
    isolated_data_dir().join("skills").join(name)
}

/// Spec 121 acceptance 1, 4 and 6: listed and shown without a trace, turned on
/// with the hash that was shown, removed, and turned on again as it shipped.
#[test]
fn a_popular_skill_is_shown_turned_on_removed_and_offered_again() {
    let fixture = Fixture::new("skill-popular");
    let name = "test-driven-development";
    let listing = fixture.list();
    assert!(popular_names(&listing).contains(&name), "{listing}");
    let offered = listing["popular"]
        .as_array()
        .unwrap()
        .iter()
        .find(|skill| skill["name"] == name)
        .unwrap();
    assert_eq!(offered["from"], "Superpowers");
    assert_eq!(offered["license"], "MIT");
    assert_eq!(offered["adapted"], true);

    let review = fixture.review("popular", name);
    assert_eq!(review["source"], "popular");
    assert_eq!(
        review["origin"]["url"],
        "https://github.com/obra/superpowers"
    );
    assert_eq!(review["inRepository"], false);
    assert_eq!(review["newer"], Value::Null);
    assert!(
        review["files"]
            .as_array()
            .unwrap()
            .contains(&"SOURCE.md".into())
    );
    let shown_text = review["skillMd"].as_str().unwrap();
    assert!(shown_text.contains("# Test-Driven Development"));
    assert!(!installed(name).exists(), "showing it wrote something");
    assert_eq!(popular_names(&fixture.list()), popular_names(&listing));

    let turn_on =
        |hash: &str| fixture.post("/api/skill-popular-add", &[("name", name), ("hash", hash)]);
    let stale = turn_on("sha256:0000").expect_err("a stale hash is refused");
    assert!(stale.contains("changed since it was shown"), "{stale}");
    assert!(!installed(name).exists());

    let hash = review["hash"].as_str().unwrap();
    let after = turn_on(hash).unwrap();
    let own = row(&after, "user", name);
    assert_eq!(own["state"], "active");
    assert_eq!(own["fromPopular"], true);
    assert_eq!(own["newerVersion"], false);
    assert!(!popular_names(&after).contains(&name), "{after}");
    let taken = turn_on(hash).expect_err("the name is taken");
    assert!(taken.contains("already exists"), "{taken}");

    write(&installed(name).join("SKILL.md"), "mine now");
    let removed = fixture
        .post("/api/skill-remove", &[("name", name)])
        .unwrap();
    assert_eq!(popular_names(&removed), popular_names(&listing));
    turn_on(hash).unwrap();
    assert_eq!(fixture.review("user", name)["skillMd"], shown_text);
}

/// Requirement 8: a user skill hides the popular one, a repository skill of the
/// same name does not, but the dialog can say what will happen to it.
#[test]
fn a_repository_skill_of_the_same_name_does_not_hide_a_popular_one() {
    let fixture = Fixture::new("skill-popular-names");
    let name = "systematic-debugging";
    fixture.repository_skill(name, "", "The team's way.\n");
    assert!(popular_names(&fixture.list()).contains(&name));
    assert_eq!(fixture.review("popular", name)["inRepository"], true);

    fixture.user_skill(name, "", "My own, not a copy.\n");
    let listing = fixture.list();
    assert!(!popular_names(&listing).contains(&name));
    let own = row(&listing, "user", name);
    assert_eq!(own["fromPopular"], false);
    assert_eq!(own["newerVersion"], false);
    assert_eq!(row(&listing, "repository", name)["fromPopular"], false);
    for path in ["/api/skill-popular-replace", "/api/skill-popular-keep"] {
        let hash = fixture.review("popular", name)["hash"].clone();
        let refused = fixture
            .post(
                path,
                &[
                    ("name", name),
                    ("hash", hash.as_str().unwrap()),
                    ("current_hash", "sha256:0000"),
                ],
            )
            .expect_err("it is not a copy");
        assert!(refused.contains("was not made from"), "{refused}");
    }
}

/// Requirement 12 over HTTP. The record says the copy was made from a version
/// that no longer ships, as it would after an update of the app.
#[test]
fn a_newer_version_is_offered_kept_and_taken() {
    let fixture = Fixture::new("skill-popular-newer");
    let name = "write-a-skill";
    let hash = fixture.review("popular", name)["hash"]
        .as_str()
        .unwrap()
        .to_string();
    fixture
        .post("/api/skill-popular-add", &[("name", name), ("hash", &hash)])
        .unwrap();
    let records = isolated_data_dir().join("skills/.popular.json");
    let made_from_an_old_version = || {
        let mut all: Value = serde_json::from_slice(&fs::read(&records).unwrap()).unwrap();
        all[name] = serde_json::json!({
            "hash": "sha256:old",
            "files": { "SKILL.md": "sha256:old", "gone.md": "sha256:old" },
        });
        fs::write(&records, all.to_string()).unwrap();
    };
    made_from_an_old_version();

    assert_eq!(row(&fixture.list(), "user", name)["newerVersion"], true);
    let review = fixture.review("popular", name);
    let newer = &review["newer"];
    assert_eq!(newer["edited"], true);
    assert_eq!(newer["added"], serde_json::json!([]));
    assert_eq!(newer["changed"], serde_json::json!(["SKILL.md"]));
    assert_eq!(newer["removed"], serde_json::json!(["gone.md"]));

    let kept = fixture
        .post(
            "/api/skill-popular-keep",
            &[("name", name), ("hash", &hash)],
        )
        .unwrap();
    assert_eq!(row(&kept, "user", name)["newerVersion"], false);

    made_from_an_old_version();
    let current = newer["currentHash"].as_str().unwrap();
    let replace = |current: &str| {
        fixture.post(
            "/api/skill-popular-replace",
            &[("name", name), ("hash", &hash), ("current_hash", current)],
        )
    };
    let late = replace("sha256:0000").expect_err("the copy was edited meanwhile");
    assert!(late.contains("changed since it was shown"), "{late}");
    let replaced = replace(current).unwrap();
    let own = row(&replaced, "user", name);
    assert_eq!(own["state"], "active", "a skill that was on stays on");
    assert_eq!(own["newerVersion"], false);
}

/// Requirement 6: a copy that cannot be turned on stays, off, and the message
/// says so.
#[test]
fn a_copy_that_cannot_be_enabled_stays_off_and_says_so() {
    let fixture = Fixture::new("skill-popular-half");
    let name = "code-review";
    let mut config = config_for_repo(fixture.repo()).unwrap();
    config.data_dir = fixture.repo.join("own-data");
    // Where the enablement would be written.
    let settings = config.user_config_path().parent().unwrap().to_path_buf();
    fs::create_dir_all(&settings).unwrap();
    fs::set_permissions(&settings, fs::Permissions::from_mode(0o555)).unwrap();
    let hash = fixture.review("popular", name)["hash"]
        .as_str()
        .unwrap()
        .to_string();
    let error = turn_on_popular_skill(&config, fixture.repo(), name, &hash).unwrap_err();
    fs::set_permissions(&settings, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        error.contains("could not be turned on and is off"),
        "{error}"
    );
    assert!(config.data_dir.join("skills/code-review/SKILL.md").exists());
}

/// Acceptance 8. The launcher is replaced, so no window opens.
#[test]
fn only_the_folder_of_a_users_own_skill_is_revealed() {
    let fixture = Fixture::new("skill-reveal");
    let folder = fixture.user_skill("route-reveal", "", "Mine.\n");
    fixture.repository_skill("route-not-revealed", "", "Theirs.\n");
    std::os::unix::fs::symlink(&folder, installed("route-link")).unwrap();
    let reveal = |name: &str| {
        let form: HashMap<String, String> = [("repo", fixture.repo()), ("name", name)]
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        let mut opened = None;
        let result = reveal_skill_for_form(&form, |path| {
            opened = Some(path.to_path_buf());
            Ok(())
        });
        (result, opened)
    };
    assert_eq!(reveal("route-reveal"), (Ok(()), Some(folder)));
    for name in [
        "route-not-revealed",
        "route-unknown",
        "route-link",
        "../skills/route-reveal",
        "",
    ] {
        let (result, opened) = reveal(name);
        assert!(result.is_err() && opened.is_none(), "{name}: {opened:?}");
    }
}
