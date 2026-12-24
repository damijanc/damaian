//! Spec 54 Task 4: how a message with images is sent and how it is measured.

use base64::Engine as _;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use workspace_engine::error::Result;
use workspace_engine::model::estimate_request_tokens;
use workspace_engine::request_preparation::{
    RequestPreparationInput, RequestPreparationOutcome, prepare_request,
};
use workspace_engine::task_segments::authorize_task_request;
use workspace_engine::within_turn_compaction::{
    CompactedToolKind, CompletedToolCall, CompletedToolRound, ToolIdentity, ToolResultOutcome,
    WithinTurnCompactionOutcome, WithinTurnCompactionRequest, compact_within_turn,
};
use workspace_engine::{
    CancelToken, Config, ConfigOverlay, ImageCaps, ImageProvenance, ImageRef, ImageStore,
    ImageTokenRule, MockModelAdapter, ModelAdapter, ModelMessage, ModelRequest, ModelRun,
    ModelTransport, OpenAICompatibleAdapter, SecretScanner, TaskExecutionBudget, TaskUsage,
    ToolCall, UsageSource, WorkspaceEngine, model_request_json, normalise,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);
const RULE_TOKENS: u32 = 1000;
const ANSWER: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n";

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "damaian-image-messages-{name}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn stored_image(data_dir: &Path, colour: [u8; 3]) -> ImageRef {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(40, 20, image::Rgb(colour))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let normalised = normalise(
        png.get_ref(),
        ImageProvenance::UserAttached,
        ImageCaps::default(),
    )
    .unwrap();
    ImageStore::new(data_dir).put(&normalised).unwrap()
}

fn request(messages: Vec<ModelMessage>) -> ModelRequest {
    ModelRequest {
        provider: "openai".to_string(),
        model: "test-model".to_string(),
        messages,
        temperature: Some("0".to_string()),
        reasoning_level: None,
        stream: true,
        tools: None,
        max_tokens: None,
        request_usage: false,
        emit_cache_breakpoints: false,
        image_token_rule: ImageTokenRule::fixed(RULE_TOKENS),
    }
}

/// Records every body the adapter sends.
struct Recorder(Rc<RefCell<Vec<String>>>);

impl ModelTransport for Recorder {
    fn send(&mut self, request_body: &str) -> Result<String> {
        self.0.borrow_mut().push(request_body.to_string());
        Ok(ANSWER.to_string())
    }
}

/// Sends `request` through the adapter every product path builds, and returns
/// the outcome with the bodies that reached the transport.
fn send(data_dir: &Path, request: &ModelRequest) -> (Result<ModelRun>, Vec<String>) {
    let bodies = Rc::new(RefCell::new(Vec::new()));
    let config = Config {
        data_dir: data_dir.to_path_buf(),
        ..Config::default()
    };
    let mut adapter = config.openai_compatible_adapter(Recorder(bodies.clone()));
    let result = adapter.stream_response(request, &CancelToken::new(), &mut |_| {}, &mut |_| {});
    let bodies = bodies.borrow().clone();
    (result, bodies)
}

fn text_conversation() -> Vec<ModelMessage> {
    vec![
        ModelMessage::system("Be \"brief\"."),
        ModelMessage::user("Line one\nline two — ok"),
        ModelMessage::assistant_with_tool_calls(
            "",
            vec![ToolCall {
                id: "call_1".to_string(),
                name: "read_file".to_string(),
                arguments_json: "{\"path\":\"a.rs\"}".to_string(),
            }],
            Some("Think.".to_string()),
        ),
        ModelMessage::tool("call_1", "fn a() {}"),
        ModelMessage::assistant("Done."),
    ]
}

/// Recorded from the serialiser before images existed. Prompt caching depends
/// on these bytes, so an intended change here needs spec 49's attention.
const TEXT_BODY: &str = concat!(
    r#"{"model":"test-model","messages":[{"role":"system","content":"Be \"brief\"."},"#,
    r#"{"role":"user","content":"Line one\nline two — ok"},"#,
    r#"{"role":"assistant","content":null,"tool_calls":[{"id":"call_1","type":"function","#,
    r#""function":{"name":"read_file","arguments":"{\"path\":\"a.rs\"}"}}],"#,
    r#""reasoning_content":"Think."},"#,
    r#"{"role":"tool","content":"fn a() {}","tool_call_id":"call_1"},"#,
    r#"{"role":"assistant","content":"Done."}],"stream":true,"temperature":0,"#,
    r#""max_tokens":512,"stream_options":{"include_usage":true}}"#,
);

#[test]
fn a_text_only_request_is_byte_identical_to_before_images_existed() {
    let dir = temp_dir("text");
    let mut request = request(text_conversation());
    request.max_tokens = Some(512);
    request.request_usage = true;

    assert_eq!(model_request_json(&request), TEXT_BODY);
    let (result, bodies) = send(&dir, &request);
    result.expect("the request is sent");
    assert_eq!(bodies, [TEXT_BODY]);
    assert_eq!(
        estimate_request_tokens(&request),
        TEXT_BODY.len().div_ceil(4),
        "without images the estimate is the old one"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_message_with_two_images_sends_its_text_then_the_stored_bytes() {
    let dir = temp_dir("two");
    let images = vec![
        stored_image(&dir, [255, 0, 0]),
        stored_image(&dir, [0, 0, 255]),
    ];
    let request = request(vec![
        ModelMessage::system("Be brief."),
        ModelMessage::user_with_images("What is \"this\"?", images.clone()),
    ]);
    let (result, bodies) = send(&dir, &request);
    result.expect("the request is sent");

    let body: serde_json::Value = serde_json::from_str(&bodies[0]).expect("valid JSON");
    assert_eq!(body["messages"][0]["content"], "Be brief.");
    let parts = body["messages"][1]["content"].as_array().expect("parts");
    assert_eq!(parts.len(), 3);
    assert_eq!(parts[0]["type"], "text");
    assert_eq!(parts[0]["text"], "What is \"this\"?");
    for (part, image) in parts[1..].iter().zip(&images) {
        assert_eq!(part["type"], "image_url");
        let url = part["image_url"]["url"].as_str().expect("a URL");
        let payload = url
            .strip_prefix("data:image/png;base64,")
            .expect("an inline PNG");
        let sent = base64::engine::general_purpose::STANDARD
            .decode(payload)
            .expect("valid base64");
        let path = ImageStore::new(&dir).path_for(image).unwrap();
        assert_eq!(sent, fs::read(path).unwrap(), "the stored file, unchanged");
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_missing_or_tampered_image_fails_the_request_and_nothing_is_sent() {
    let dir = temp_dir("missing");
    let image = stored_image(&dir, [255, 0, 0]);
    let request = request(vec![ModelMessage::user_with_images(
        "Look",
        vec![image.clone()],
    )]);
    let path = ImageStore::new(&dir).path_for(&image).unwrap();

    fs::write(&path, b"something else").unwrap();
    let (tampered, bodies) = send(&dir, &request);
    assert!(tampered.is_err());
    assert!(bodies.is_empty(), "{bodies:?}");

    fs::remove_file(&path).unwrap();
    let (missing, bodies) = send(&dir, &request);
    let message = missing.unwrap_err().to_string();
    assert!(message.contains("image"), "{message}");
    assert!(bodies.is_empty(), "{bodies:?}");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn an_adapter_with_no_image_store_refuses_rather_than_dropping_the_image() {
    let dir = temp_dir("no-store");
    let image = stored_image(&dir, [255, 0, 0]);
    let bodies = Rc::new(RefCell::new(Vec::new()));
    let mut adapter = OpenAICompatibleAdapter::new("test-model", Recorder(bodies.clone()));
    let result = adapter.stream_response(
        &request(vec![ModelMessage::user_with_images("Look", vec![image])]),
        &CancelToken::new(),
        &mut |_| {},
        &mut |_| {},
    );
    assert!(result.is_err());
    assert!(bodies.borrow().is_empty());
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn images_on_a_message_that_is_not_the_users_are_refused() {
    let dir = temp_dir("role");
    let image = stored_image(&dir, [255, 0, 0]);
    let mut message = ModelMessage::tool("call_1", "result");
    message.images = vec![image];
    let (result, bodies) = send(&dir, &request(vec![message]));
    assert!(result.is_err());
    assert!(bodies.is_empty());
    let _ = fs::remove_dir_all(dir);
}

/// An image as a message carries it; `bytes` is the only thing that varies.
fn image_of_size(bytes: u64) -> ImageRef {
    ImageRef {
        hash: "a".repeat(64),
        mime_type: "image/png".to_string(),
        width: 800,
        height: 600,
        bytes,
        provenance: ImageProvenance::UserAttached,
    }
}

/// What one image adds beyond the rule: the fixed placeholder's own framing.
const FRAMING_TOKENS: usize = 40;

fn assert_grows_by_the_rule(before: usize, after: usize, images: usize, what: &str) {
    let rule = RULE_TOKENS as usize * images;
    assert!(
        (before + rule..=before + rule + FRAMING_TOKENS * images).contains(&after),
        "{what}: {before} -> {after}"
    );
}

#[test]
fn an_estimate_counts_each_image_by_the_rule_and_never_by_its_bytes() {
    let text = estimate_request_tokens(&request(vec![ModelMessage::user("Look")]));
    let with = |sizes: &[u64]| {
        let images = sizes.iter().copied().map(image_of_size).collect();
        estimate_request_tokens(&request(vec![ModelMessage::user_with_images(
            "Look", images,
        )]))
    };
    assert_eq!(with(&[1_000]), with(&[5_000_000]));
    assert_grows_by_the_rule(text, with(&[1_000]), 1, "one image");
    assert_grows_by_the_rule(text, with(&[1_000, 5_000_000]), 2, "two images");
}

#[test]
fn an_unreported_call_is_booked_at_the_estimate_not_the_base64() {
    let dir = temp_dir("usage");
    let image = stored_image(&dir, [255, 0, 0]);
    let request = request(vec![ModelMessage::user_with_images("Look", vec![image])]);
    let expected = estimate_request_tokens(&request) as u64;

    let (run, _) = send(&dir, &request);
    let usage = run.expect("the request is sent").usage;
    assert_eq!(usage.source, UsageSource::Estimated);
    assert_eq!(usage.input_tokens, expected);

    let mut mock = MockModelAdapter::new("ok");
    let run = mock
        .stream_response(&request, &CancelToken::new(), &mut |_| {}, &mut |_| {})
        .unwrap();
    assert_eq!(run.usage.input_tokens, expected);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_budgeted_task_is_charged_for_its_images() {
    let budget = |input_tokens| TaskExecutionBudget {
        action_rounds: 10,
        exploration_rounds: 10,
        input_tokens,
        output_tokens: 1_000,
    };
    let usage = TaskUsage {
        input_tokens: 0,
        output_tokens: 0,
        source: UsageSource::Measured,
        reported_cost: None,
        run_count: 0,
        cached_input_tokens: None,
        cache_reported_input_tokens: 0,
        runs_without_cache_report: 0,
        models: Default::default(),
    };
    let request = request(vec![ModelMessage::user_with_images(
        "Look",
        vec![image_of_size(5_000_000)],
    )]);
    let required = estimate_request_tokens(&request) as u64;
    assert_eq!(
        authorize_task_request(&request, &budget(required), Some(&usage)),
        Ok(())
    );
    assert!(authorize_task_request(&request, &budget(required - 1), Some(&usage)).is_err());
}

fn long_turn(images: Vec<ImageRef>) -> (Vec<ModelMessage>, Vec<CompletedToolRound>) {
    let call = ToolCall {
        id: "call_1".to_string(),
        name: "read_file".to_string(),
        arguments_json: "{}".to_string(),
    };
    let messages = vec![
        ModelMessage::system("Be brief."),
        ModelMessage::user_with_images("Look", images),
        ModelMessage::assistant_with_tool_calls("", vec![call], None),
        ModelMessage::tool("call_1", "x".repeat(8_000)),
    ];
    let rounds = vec![CompletedToolRound {
        calls: vec![CompletedToolCall {
            call_id: "call_1".to_string(),
            tool_kind: CompactedToolKind::ReadFile,
            identity: ToolIdentity::path("a.rs"),
            range: None,
            outcome: ToolResultOutcome::Succeeded,
            include_excerpt: false,
        }],
    }];
    (messages, rounds)
}

fn prepare(images: Vec<ImageRef>, context_window: usize) -> RequestPreparationOutcome {
    let (messages, rounds) = long_turn(images);
    prepare_request(&RequestPreparationInput {
        request: &request(messages),
        completed_rounds: &rounds,
        pinned_call_ids: &BTreeSet::new(),
        context_window: Some(context_window),
        window_share_bps: 10_000,
        scanner: &SecretScanner::default(),
        session_id: "session",
        task_id: "task",
    })
}

/// About 2,050 tokens of text. A window of 2,600 holds it, and holds it with
/// one 1,000-token image only once the tool result is reduced. Counting the
/// image's five megabytes instead would make it impossible to fit at all.
#[test]
fn request_preparation_makes_room_for_an_image_and_keeps_it() {
    assert_eq!(
        prepare(Vec::new(), 2_600),
        RequestPreparationOutcome::Unchanged
    );

    let image = image_of_size(5_000_000);
    match prepare(vec![image.clone()], 2_600) {
        RequestPreparationOutcome::Compacted { request, attempt } => {
            assert_eq!(request.messages[1].images, [image]);
            assert_eq!(
                attempt.request_tokens_after,
                Some(estimate_request_tokens(&request))
            );
            assert!(estimate_request_tokens(&request) <= 2_600);
            assert!(attempt.message_tokens_before > RULE_TOKENS as usize);
        }
        other => panic!("expected a compacted request, got {other:?}"),
    }
}

#[test]
fn request_preparation_refuses_when_the_images_alone_do_not_fit() {
    match prepare(vec![image_of_size(1_000), image_of_size(2_000)], 1_900) {
        RequestPreparationOutcome::FailedClosed { attempt } => {
            assert!(attempt.request_tokens_minimum.unwrap() > 2_000);
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn within_turn_compaction_measures_an_image_by_the_rule() {
    let minimum = |images: Vec<ImageRef>| {
        let (messages, rounds) = long_turn(images);
        match compact_within_turn(&WithinTurnCompactionRequest {
            messages: &messages,
            rounds: &rounds,
            pinned_call_ids: &BTreeSet::new(),
            token_target: 0,
            image_token_rule: ImageTokenRule::fixed(RULE_TOKENS),
            scanner: &SecretScanner::default(),
        }) {
            WithinTurnCompactionOutcome::CannotFit(refusal) => refusal.minimum_tokens,
            other => panic!("expected a refusal at target zero, got {other:?}"),
        }
    };
    assert_eq!(
        minimum(vec![image_of_size(1)]),
        minimum(vec![image_of_size(5_000_000)])
    );
    assert_grows_by_the_rule(
        minimum(Vec::new()),
        minimum(vec![image_of_size(1)]),
        1,
        "compaction",
    );
}

#[test]
fn a_message_persisted_before_images_existed_still_loads() {
    let old = r#"{"role":"user","content":"hi","tool_call_id":null,"tool_calls":[],"reasoning_content":null}"#;
    let loaded: ModelMessage = serde_json::from_str(old).expect("an old message loads");
    assert_eq!(loaded, ModelMessage::user("hi"));
    assert_eq!(
        serde_json::to_string(&loaded).unwrap(),
        old,
        "a text message is persisted as before"
    );

    let with_image = ModelMessage::user_with_images("hi", vec![image_of_size(5_000_000)]);
    let saved = serde_json::to_string(&with_image).unwrap();
    assert!(saved.len() < 500, "a reference, not pixels: {saved}");
    assert_eq!(
        serde_json::from_str::<ModelMessage>(&saved).unwrap(),
        with_image
    );
}

/// A real turn's request carries the active provider's configured rule, so
/// the size checks above use the user's figure rather than the default.
#[test]
fn a_real_turn_measures_images_by_the_configured_rule() {
    let repo = temp_dir("rule");
    fs::write(repo.join("lib.rs"), "pub fn a() {}\n").unwrap();
    let mut config = Config {
        data_dir: repo.join(".damaian-data"),
        enable_index_watcher: false,
        ..Config::default()
    };
    config.apply_overlay(
        ConfigOverlay::parse(
            "model_provider=openai\nmodel_provider.openai.image_token_rule=fixed 321\n",
        )
        .expect("the config parses"),
    );
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new("Done.");
    engine
        .chat_orchestrator
        .ask(&repo, "Hi", &[], &mut adapter, &mut |_| {})
        .expect("the turn runs");
    assert_eq!(
        adapter.requests[0].image_token_rule,
        ImageTokenRule::fixed(321)
    );
    let _ = fs::remove_dir_all(repo);
}
