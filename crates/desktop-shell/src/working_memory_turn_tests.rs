//! Spec 125 Task 2: the typed mark on the turn routes, and the app sends it
//! only from the composer. The feature stays off in the product; these tests
//! check the mark itself, not saving.

use super::tests::{isolated_data_dir, temp_shell_repo};
use super::{CancelToken, run_chat_request_with};
use std::collections::HashMap;
use std::fs;
use workspace_engine::{MockModelAdapter, SessionStore};

fn repo(name: &str) -> std::path::PathBuf {
    isolated_data_dir();
    let repo = temp_shell_repo(name);
    fs::write(repo.join("README.md"), "# Typed mark\n").unwrap();
    repo
}

fn chat(repo: &std::path::Path, fields: &[(&str, &str)]) -> String {
    let mut form: HashMap<String, String> = [
        ("repo", repo.to_str().unwrap()),
        ("prompt", "Look at this."),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), value.to_string()))
    .collect();
    for (key, value) in fields {
        form.insert(key.to_string(), value.to_string());
    }
    let (events, _received) = std::sync::mpsc::channel();
    let result = run_chat_request_with(&form, &CancelToken::new(), &events, &mut |_| {
        Ok(Box::new(MockModelAdapter::new("Done.")))
    })
    .expect("the turn runs");
    result.session.id
}

fn typed(session: &str) -> Vec<(String, bool)> {
    SessionStore::new(isolated_data_dir())
        .read_messages(session)
        .unwrap()
        .into_iter()
        .filter(|message| message.role == "user")
        .map(|message| (message.content, message.typed))
        .collect()
}

#[test]
fn the_turn_route_marks_a_message_typed_only_when_the_request_does() {
    let repo = repo("typed-route");
    let marked = chat(&repo, &[("typed", "true")]);
    assert_eq!(typed(&marked), vec![("Look at this.".to_string(), true)]);

    let card = chat(&repo, &[]);
    assert_eq!(typed(&card), vec![("Look at this.".to_string(), false)]);
    let answered = chat(&repo, &[("typed", "false")]);
    assert_eq!(typed(&answered), vec![("Look at this.".to_string(), false)]);
}

#[test]
fn app_js_sends_the_typed_mark_only_from_the_composer_and_never_with_prompt_override() {
    let send = super::tests::app_js_function("sendChatPrompt");
    assert!(
        send.contains("...(promptOverride ? {} : { typed: \"true\" })"),
        "{send}"
    );
    let steering = super::tests::app_js_function("sendSteeringNote");
    assert!(
        steering.contains("typed: \"true\""),
        "a message into a running turn keeps the mark: {steering}"
    );
    let again = super::tests::app_js_function("askAgainFromExhausted");
    assert!(
        !again.contains("typed"),
        "Ask again wraps the old text in a new prompt: {again}"
    );
    for name in [
        "decideRecovery",
        "proposePatchFromChat",
        "renderWorkerComposer",
        "sendWorkerComposer",
    ] {
        let source = super::tests::app_js_function(name);
        assert!(!source.contains("typed"), "{name} must not send the mark");
    }
}
