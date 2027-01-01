//! Spec 117 Task 6: the provider test over a mock transport and over the
//! served route, and what `GET /api/model-support` says before and after it.
//! No test calls a real provider.

use super::provider_test_api::{RunningTest, run_and_store, tested_config};
use super::tests::{
    app_js_function, isolated_data_dir, percent_encode_for_test as encode, serve_for_test,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;
use workspace_engine::{
    CapabilityStore, Config, MockModelTransport, PROBE_TOKEN, provider_probe::PROBE_IMAGE_COLOURS,
};

const PROVIDER: &str = "deepseek";
const MODEL: &str = "test-model";
const BASE_URL: &str = "https://api.example.test";
const TYPED_KEY: &str = "plain-sentinel-0042";
const MINUTE: Duration = Duration::from_secs(60);

fn fields(extra: &[(&str, &str)]) -> HashMap<String, String> {
    [
        ("provider", PROVIDER),
        ("model", MODEL),
        ("base_url", BASE_URL),
        ("api_key_reference", "DAMAIAN_TEST_KEY_THAT_IS_NOT_SET"),
    ]
    .iter()
    .chain(extra)
    .map(|(key, value)| (key.to_string(), value.to_string()))
    .collect()
}

fn config() -> Config {
    isolated_data_dir();
    tested_config(&fields(&[])).unwrap()
}

fn sse_tokens(content: &str, prompt_tokens: u64) -> String {
    format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"choices":[{"delta":{"role":"assistant","content":content}}]}),
        json!({"choices":[],"usage":{"prompt_tokens":prompt_tokens,"completion_tokens":1}})
    )
}

fn sse(content: &str) -> String {
    sse_tokens(content, 12)
}

fn message(content: &str, calls: usize) -> String {
    let calls: Vec<Value> = (0..calls)
        .map(|index| {
            json!({"id": format!("call_{index}"), "type": "function", "function": {
                "name": "probe_echo",
                "arguments": json!({"value": PROBE_TOKEN}).to_string(),
            }})
        })
        .collect();
    let mut message = json!({"role":"assistant","content":content});
    if !calls.is_empty() {
        message["tool_calls"] = json!(calls);
    }
    json!({"choices":[{"message":message}],"usage":{"prompt_tokens":30,"completion_tokens":5}})
        .to_string()
}

fn error(text: &str) -> String {
    json!({"error":{"message":text}}).to_string()
}

fn capable() -> Vec<String> {
    vec![
        sse("READY"),
        message("", 1),
        message(PROBE_TOKEN, 0),
        message("", 2),
        message("READY", 0),
    ]
}

/// A model without native tools and without reasoning effort.
fn limited() -> Vec<String> {
    vec![
        sse("READY"),
        error("tools are not supported"),
        error("tools are not supported"),
        error("reasoning_effort is not supported"),
    ]
}

fn run(answers: Vec<String>, image: bool) -> Value {
    let transport = MockModelTransport::sequence(answers);
    run_and_store(config(), transport, TYPED_KEY, image, MINUTE).unwrap()
}

fn row<'a>(answer: &'a Value, id: &str) -> &'a Value {
    answer["profile"]["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap_or_else(|| panic!("no row {id}: {answer}"))
}

fn stored() -> CapabilityStore {
    CapabilityStore::load(isolated_data_dir()).unwrap()
}

struct Shell {
    port: u16,
    token: String,
}

impl Shell {
    fn new() -> Self {
        isolated_data_dir();
        let (port, token) = serve_for_test();
        Self { port, token }
    }

    fn exchange(&self, method: &str, path: &str, body: &str) -> (u16, Value) {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(60)))
            .unwrap();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nx-damaian-api-token: {}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            self.token,
            body.len()
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, serde_json::from_str(body).unwrap())
    }

    fn test(&self, extra: &[(&str, &str)]) -> (u16, Value) {
        let body = fields(extra)
            .iter()
            .map(|(key, value)| format!("{key}={}", encode(value)))
            .collect::<Vec<_>>()
            .join("&");
        self.exchange("POST", "/api/provider-test", &body)
    }

    fn support(&self) -> Value {
        let (status, body) = self.exchange(
            "GET",
            &format!(
                "/api/model-support?model_provider={PROVIDER}&model={MODEL}&base_url={}",
                encode(BASE_URL)
            ),
            "",
        );
        assert_eq!(status, 200, "{body}");
        body
    }
}

#[test]
fn a_test_returns_the_profile_and_stores_it() {
    let answer = run(capable(), false);

    assert_eq!(answer["saved"], true, "{answer}");
    assert_eq!(answer["message"], Value::Null);
    assert_eq!(answer["profile"]["stale"], false);
    for id in ["connect", "streaming", "nativeToolCall", "toolResultReplay"] {
        assert_eq!(row(&answer, id)["state"], "observed", "{id}");
    }
    assert_eq!(row(&answer, "imageInput")["state"], "notTested");
    assert_eq!(answer["nativeToolsWarning"], Value::Null);
    assert!(stored().profile(PROVIDER, MODEL, BASE_URL).is_some());
}

#[test]
fn a_limited_model_offers_only_default_and_warns_in_the_editor_and_the_composer() {
    let shell = Shell::new();
    let before = shell.support();
    assert_eq!(before["profile"], Value::Null);
    assert_eq!(
        before["reasoningLevels"],
        json!(["default", "none", "low", "high", "max"])
    );

    let answer = run(limited(), false);
    let after = shell.support();
    for body in [&answer, &after] {
        assert_eq!(body["reasoningLevels"], json!(["default"]), "{body}");
        let warning = body["nativeToolsWarning"].as_str().unwrap();
        assert!(
            warning.contains("can't make native tool calls"),
            "{warning}"
        );
        assert_eq!(row(body, "nativeToolCall")["state"], "unsupported");
        assert_eq!(
            row(body, "reasoningEffort")["effect"],
            "Reasoning levels are hidden for this model."
        );
    }
}

/// The image step makes the model usable with images at once, and is offered
/// again by default because a run without it would erase the result.
#[test]
fn an_image_result_is_reported_and_preselects_the_step() {
    let shell = Shell::new();
    assert_eq!(shell.support()["imageStepDefault"], false);

    let mut answers = capable();
    answers.push(message(&PROBE_IMAGE_COLOURS.join(" "), 0));
    let answer = run(answers, true);

    let image = row(&answer, "imageInput");
    assert_eq!(image["state"], "observed", "{answer}");
    assert_eq!(image["effect"], "You can attach images with this model.");
    assert_eq!(shell.support()["imageStepDefault"], true);
}

#[test]
fn the_editor_is_told_when_the_measured_image_cost_is_off_by_more_than_a_quarter() {
    let mut answers = capable();
    answers.push(sse_tokens(&PROBE_IMAGE_COLOURS.join(" "), 196));
    answers.push(sse_tokens("I see no image.", 12));
    let matching = run(answers, true);
    assert_eq!(matching["profile"]["imageTokens"], 184, "{matching}");
    assert_eq!(matching["profile"]["imageEstimate"], 184, "{matching}");
    assert_eq!(matching["profile"]["imageEstimateOff"], false, "{matching}");

    let mut answers = capable();
    answers.push(sse_tokens(&PROBE_IMAGE_COLOURS.join(" "), 82));
    answers.push(sse_tokens("I see no image.", 70));
    let off = run(answers, true);
    assert_eq!(off["profile"]["imageTokens"], 12, "{off}");
    assert_eq!(off["profile"]["imageEstimate"], 184, "{off}");
    assert_eq!(off["profile"]["imageEstimateOff"], true, "{off}");
}

#[test]
fn a_key_the_provider_repeats_is_neither_answered_nor_stored() {
    let mut answers = limited();
    answers[1] = error(&format!("the key {TYPED_KEY} may not use tools"));
    let answer = run(answers, false);

    let reason = row(&answer, "nativeToolCall")["reason"].as_str().unwrap();
    assert!(reason.contains("[redacted]"), "{reason}");
    assert!(!answer.to_string().contains(TYPED_KEY));
    let file = fs::read_to_string(CapabilityStore::path(isolated_data_dir())).unwrap();
    assert!(!file.contains(TYPED_KEY));
}

#[test]
fn an_older_result_is_marked_stale_and_still_used() {
    run(limited(), false);
    let mut store = stored();
    store.profiles[0].probe_version = 0;
    store.save(isolated_data_dir()).unwrap();

    let support = Shell::new().support();
    assert_eq!(support["profile"]["stale"], true);
    assert_eq!(support["reasoningLevels"], json!(["default"]));
}

/// Running out of time says nothing about the model, so the steps that were
/// not sent must not replace an earlier result.
#[test]
fn a_test_that_runs_out_of_time_keeps_the_earlier_result() {
    run(capable(), false);
    let before = stored();

    let transport = MockModelTransport::sequence(limited());
    let answer = run_and_store(config(), transport, "", false, Duration::ZERO).unwrap();

    assert_eq!(answer["saved"], false);
    assert!(answer["message"].as_str().unwrap().contains("5 minutes"));
    assert_eq!(stored(), before);
}

#[test]
fn the_route_reports_a_failed_connection_without_saving_the_result_or_the_form() {
    let shell = Shell::new();
    let (status, answer) =
        shell.test(&[("base_url", "http://127.0.0.1:1"), ("api_key", TYPED_KEY)]);

    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["saved"], false);
    assert_eq!(row(&answer, "connect")["state"], "unsupported");
    assert!(
        answer["message"].as_str().unwrap().contains("not connect"),
        "{answer}"
    );
    assert!(!answer.to_string().contains(TYPED_KEY));
    assert!(stored().profiles.is_empty());
    assert!(!config().user_config_path().exists(), "the form was saved");
}

#[test]
fn the_route_refuses_what_it_cannot_test_and_does_not_repeat_the_key_reference() {
    let shell = Shell::new();
    for (extra, expected) in [
        (("base_url", "file:///etc/hosts"), "https://"),
        (("model", ""), "model"),
        (("api_key_reference", TYPED_KEY), "API Key Reference"),
    ] {
        let (status, answer) = shell.test(&[extra]);
        assert_eq!(status, 400, "{answer}");
        assert!(
            answer["error"].as_str().unwrap().contains(expected),
            "{answer}"
        );
        assert!(!answer.to_string().contains(TYPED_KEY));
    }
}

#[test]
fn a_second_test_is_refused_while_one_runs() {
    let shell = Shell::new();
    let running = RunningTest::claim().unwrap();
    assert_eq!(shell.test(&[]).0, 409);
    // Everything else is still answered.
    assert_eq!(shell.support()["profile"], Value::Null);
    drop(running);
    assert_eq!(
        shell.test(&[]).0,
        400,
        "the key is missing, the lane is free"
    );
}

/// Source assertions, as there is no JavaScript test suite.
#[test]
fn app_js_starts_a_test_only_from_its_button_and_renders_text_only() {
    let calls = super::APP_JS.matches("runProviderTest(").count();
    assert_eq!(calls, 2, "the definition and the button's handler");
    let run = app_js_function("runProviderTest");
    assert!(run.contains("if (providerTestRun) return;"), "{run}");
    assert!(run.contains("refreshImagePermission()"), "{run}");
    assert!(!run.contains("saveProviderConfig"), "{run}");
    // Someone sent here by a refused image finds the image step ticked.
    let open = app_js_function("openProviderTest");
    assert!(
        open.contains(r#"focusId === "provider-test-image""#),
        "{open}"
    );
    for name in ["renderProviderTest", "providerTestRow"] {
        assert!(!app_js_function(name).contains("innerHTML"), "{name}");
    }
}

/// Opening Settings shows the conversation's model in the test, except while a
/// test runs: its text says Settings may be closed meanwhile.
#[test]
fn app_js_offers_the_conversations_model_for_the_test() {
    assert!(app_js_function("openSettings").contains("showConversationModelToTest"));
    let show = app_js_function("showConversationModelToTest");
    assert!(show.contains("if (providerTestRun) return;"), "{show}");
    assert!(show.contains("selectedChatModelOptions()"), "{show}");
    assert!(show.contains("refreshProviderTest(model)"), "{show}");
}

/// WebKit, the app's engine, stretches a grid in a real `<dialog>` to the
/// height of the window; Chrome does not.
#[test]
fn style_css_does_not_lay_out_a_real_dialog_as_a_grid() {
    let css = super::STYLE_CSS;
    let start = css
        .find("\ndialog.app-dialog[open] {")
        .expect("style.css should have a rule for real dialogs");
    let rule = &css[start..start + css[start..].find('}').unwrap()];
    assert!(rule.contains("display: flex;"), "{rule}");
}

/// The provider editor says so in plain words when the rule's estimate and
/// the measured test image differ by more than a quarter, and says what to do.
#[test]
fn app_js_warns_when_the_measured_image_cost_is_off_and_says_what_to_do() {
    let render = app_js_function("renderProviderTest");
    assert!(render.contains("providerTestImageCost("), "{render}");
    let cost = app_js_function("providerTestImageCost");
    assert!(cost.contains("profile.imageEstimateOff"), "{cost}");
    assert!(cost.contains("more than a quarter"), "{cost}");
    assert!(
        cost.contains("model_provider.${provider}.image_token_rule"),
        "{cost}"
    );
    assert!(cost.contains("then test again"), "{cost}");
}
