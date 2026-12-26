//! Spec 54 Task 5: a chat turn with images, from the capability check to the
//! session log, the audit log, the manifest, later turns and the export.

use base64::Engine as _;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use workspace_engine::{
    AuditLog, CancelToken, ChatTurnOptions, ChatTurnResult, ClientError, Config, ContextDecision,
    ContextManifest, ExportFormat, ImageCaps, ImageProvenance, ImageRef, ImageStore,
    ImageTokenRule, MAX_IMAGES_PER_MESSAGE, MockModelAdapter, ModelProviderConfig, ModelTransport,
    Result, SecretScanner, TaskStatus, TurnProgress, TurnSink, WorkspaceEngine, normalise,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);
const RULE_TOKENS: u32 = 1000;

/// A repository, its data directory and every body any engine over it sent.
struct Fixture {
    repo: PathBuf,
    data_dir: PathBuf,
    bodies: Rc<RefCell<Vec<String>>>,
}

/// Answers each request with the next scripted response, the last repeating.
struct Script {
    bodies: Rc<RefCell<Vec<String>>>,
    responses: Vec<String>,
    next: usize,
}

impl ModelTransport for Script {
    fn send(&mut self, request_body: &str) -> Result<String> {
        self.bodies.borrow_mut().push(request_body.to_string());
        let index = self.next.min(self.responses.len() - 1);
        self.next += 1;
        Ok(self.responses[index].clone())
    }
}

fn answer(text: &str) -> String {
    let chunk = serde_json::json!({"choices": [{"delta": {"content": text}}]});
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

fn tool_call(id: &str, name: &str, arguments: &str) -> String {
    let chunk = serde_json::json!({"choices": [{"delta": {"tool_calls": [{
        "index": 0, "id": id, "type": "function",
        "function": {"name": name, "arguments": arguments},
    }]}}]});
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

impl Fixture {
    fn new(name: &str) -> Self {
        let repo = std::env::temp_dir().join(format!(
            "damaian-image-turn-{name}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&repo);
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join("one.txt"), "first file\n").unwrap();
        fs::write(repo.join("two.txt"), "second file\n").unwrap();
        Self {
            data_dir: repo.join(".damaian"),
            repo,
            bodies: Rc::default(),
        }
    }

    fn config(&self, images: Option<bool>) -> Config {
        let mut config = Config {
            data_dir: self.data_dir.clone(),
            enable_index_watcher: false,
            ..Config::default()
        };
        let provider = ModelProviderConfig {
            id: "vision".to_string(),
            label: "Vision".to_string(),
            base_url: "http://127.0.0.1:9".to_string(),
            api_key_env: String::new(),
            models: vec!["test-model".to_string()],
            supports_native_tools: true,
            max_output_tokens: None,
            context_token_budget: None,
            context_window: None,
            provider_reports_usage: false,
            price_per_million_input_tokens: None,
            price_per_million_output_tokens: None,
            price_per_million_cached_input_tokens: None,
            supports_explicit_cache_breakpoints: false,
            supports_image_input: images,
            image_token_rule: Some(ImageTokenRule::fixed(RULE_TOKENS)),
        };
        config.model_provider = provider.id.clone();
        config.model_name = "test-model".to_string();
        config.model_base_url = provider.base_url.clone();
        config.model_providers.push(provider);
        config
    }

    fn vision(&self) -> Config {
        self.config(Some(true))
    }

    fn image(&self, colour: [u8; 3], provenance: ImageProvenance) -> ImageRef {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(40, 20, image::Rgb(colour))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let normalised = normalise(png.get_ref(), provenance, ImageCaps::default()).unwrap();
        ImageStore::new(&self.data_dir).put(&normalised).unwrap()
    }

    fn red(&self) -> ImageRef {
        self.image([200, 0, 0], ImageProvenance::UserAttached)
    }

    fn blue_screenshot(&self) -> ImageRef {
        self.image([0, 0, 200], ImageProvenance::AgentCaptured)
    }

    fn ask(
        &self,
        config: &Config,
        session: Option<&str>,
        prompt: &str,
        images: Vec<ImageRef>,
        responses: Vec<String>,
    ) -> (Result<ChatTurnResult>, Vec<ContextManifest>) {
        let options = ChatTurnOptions {
            images,
            ..ChatTurnOptions::interactive()
        };
        self.drive(config, responses, |engine, adapter, sink| {
            engine.chat_orchestrator.ask_with_session_with_options(
                &self.repo,
                prompt,
                &[],
                session,
                adapter,
                sink,
                options,
            )
        })
    }

    fn drive(
        &self,
        config: &Config,
        responses: Vec<String>,
        run: impl FnOnce(
            &WorkspaceEngine,
            &mut dyn workspace_engine::ModelAdapter,
            &mut TurnSink<'_>,
        ) -> Result<ChatTurnResult>,
    ) -> (Result<ChatTurnResult>, Vec<ContextManifest>) {
        let engine = WorkspaceEngine::new(config.clone());
        let mut adapter = config.openai_compatible_adapter(Script {
            bodies: self.bodies.clone(),
            responses,
            next: 0,
        });
        let cancel = CancelToken::new();
        let mut manifests = Vec::new();
        let mut on_token = |_: &str| {};
        let mut on_progress = |event: TurnProgress| {
            if let TurnProgress::Context(manifest) = event {
                manifests.push((*manifest).clone());
            }
        };
        let mut sink = TurnSink {
            on_token: &mut on_token,
            on_progress: &mut on_progress,
            cancel: &cancel,
            steering: None,
        };
        let result = run(&engine, &mut adapter, &mut sink);
        (result, manifests)
    }

    fn sent(&self) -> Vec<serde_json::Value> {
        self.bodies
            .borrow()
            .iter()
            .map(|body| serde_json::from_str(body).unwrap())
            .collect()
    }

    fn audit(&self, event_type: &str) -> Vec<HashMap<String, String>> {
        AuditLog::new(&self.data_dir, true, SecretScanner::new(Vec::new())).read_events(event_type)
    }

    fn engine(&self) -> WorkspaceEngine {
        WorkspaceEngine::new(self.vision())
    }

    /// The stored bytes of `image` as they would appear in a request.
    fn base64(&self, image: &ImageRef) -> String {
        base64::engine::general_purpose::STANDARD
            .encode(ImageStore::new(&self.data_dir).read(image).unwrap())
    }

    /// Every file under the data directory except the image store itself.
    fn records(&self) -> Vec<(PathBuf, Vec<u8>)> {
        fn walk(dir: &Path, found: &mut Vec<(PathBuf, Vec<u8>)>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    if path.file_name().unwrap() != "images" {
                        walk(&path, found);
                    }
                } else {
                    let bytes = fs::read(&path).unwrap();
                    found.push((path, bytes));
                }
            }
        }
        let mut found = Vec::new();
        walk(&self.data_dir, &mut found);
        found
    }

    fn assert_no_record_contains(&self, needle: &str) {
        for (path, bytes) in self.records() {
            assert!(
                !bytes
                    .windows(needle.len())
                    .any(|window| window == needle.as_bytes()),
                "{} contains {needle:.40}",
                path.display()
            );
        }
    }
}

/// The `data:` URIs of one request, in order.
fn image_urls(body: &serde_json::Value) -> Vec<String> {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .filter(|part| part["type"] == "image_url")
        .map(|part| part["image_url"]["url"].as_str().unwrap().to_string())
        .collect()
}

fn user_text(body: &serde_json::Value) -> String {
    let content = &body["messages"][1]["content"];
    content
        .as_str()
        .or_else(|| content[0]["text"].as_str())
        .unwrap()
        .to_string()
}

const RED_PLACEHOLDER: &str = "[image: 40×20 PNG, attached by you, not resent]";

#[test]
fn a_turn_sends_its_images_and_records_them_by_reference_only() {
    let fixture = Fixture::new("sends");
    let (red, blue) = (fixture.red(), fixture.blue_screenshot());

    let (result, _) = fixture.ask(
        &fixture.vision(),
        None,
        "What is wrong here?",
        vec![red.clone(), blue.clone()],
        vec![answer("It is red.")],
    );
    let result = result.expect("the turn runs");

    let sent = fixture.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        image_urls(&sent[0]),
        [
            format!("data:image/png;base64,{}", fixture.base64(&red)),
            format!("data:image/png;base64,{}", fixture.base64(&blue)),
        ]
    );
    assert!(user_text(&sent[0]).contains("What is wrong here?"));

    let messages = fixture
        .engine()
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    assert_eq!(messages[0].role, "user");
    assert_eq!(messages[0].content, "What is wrong here?");
    assert_eq!(messages[0].images, [red.clone(), blue.clone()]);
    assert!(messages[1].images.is_empty());

    let audited = fixture.audit("image_included");
    assert_eq!(audited.len(), 2);
    for (event, image, provenance) in [
        (&audited[0], &red, "userAttached"),
        (&audited[1], &blue, "agentCaptured"),
    ] {
        assert_eq!(event["hash"], image.hash);
        assert_eq!(event["bytes"], image.bytes.to_string());
        assert_eq!(event["width"], "40");
        assert_eq!(event["height"], "20");
        assert_eq!(event["mimeType"], "image/png");
        assert_eq!(event["provenance"], provenance);
        assert_eq!(event["sessionId"], result.session.id);
        assert_eq!(event["taskId"], result.task.id);
    }
    fixture.assert_no_record_contains(&fixture.base64(&red));
    fixture.assert_no_record_contains("base64");
}

#[test]
fn a_model_without_image_support_refuses_the_turn_before_anything_is_recorded() {
    let fixture = Fixture::new("refused");
    let image = fixture.red();
    for (declared, expected) in [
        (Some(false), "configured not to accept images"),
        (None, "does not know whether"),
    ] {
        let (result, _) = fixture.ask(
            &fixture.config(declared),
            None,
            "Look",
            vec![image.clone()],
            vec![answer("never")],
        );
        let error = result.expect_err("the turn is refused").to_string();
        assert!(error.contains(expected), "{error}");
    }
    assert!(fixture.sent().is_empty(), "nothing was sent");
    let sessions = fixture.engine().session_store.list_sessions(None).unwrap();
    assert!(sessions.is_empty(), "nothing was recorded: {sessions:?}");
    assert!(fixture.audit("image_included").is_empty());
}

#[test]
fn a_model_switch_after_attaching_fails_the_turn_and_never_drops_the_image() {
    let fixture = Fixture::new("switched");
    let config = Config {
        pause_for_context_review: true,
        ..fixture.vision()
    };
    let (paused, _) = fixture.ask(
        &config,
        None,
        "Look",
        vec![fixture.red()],
        vec![answer("never")],
    );
    let paused = paused.unwrap();
    let review = paused.context_review.expect("the turn waits for review");

    let (result, _) = fixture.drive(
        &fixture.config(Some(false)),
        vec![answer("never")],
        |engine, adapter, sink| {
            engine.chat_orchestrator.resume_after_context_decision(
                &review.id,
                ContextDecision::Send,
                "desktop_user",
                adapter,
                sink,
            )
        },
    );
    let error = result.expect_err("the turn fails").to_string();
    assert!(error.contains("configured not to accept images"), "{error}");
    assert!(fixture.sent().is_empty(), "nothing was sent");
    assert!(fixture.audit("image_included").is_empty());
    assert!(fixture.audit("context_assembled").is_empty());

    let store = &fixture.engine().session_store;
    let task = store.read_tasks(&paused.session.id).unwrap().pop().unwrap();
    assert_eq!(task.status, TaskStatus::Failed);
    let last = store.read_messages(&paused.session.id).unwrap().pop();
    let last = last.expect("the reason is in the conversation");
    assert_eq!(last.role, "assistant");
    assert!(last.content.contains("configured not to accept images"));
}

/// `vision` active, with `others` configured after it as possible fallbacks:
/// an id and what it declares about images.
fn config_with_fallbacks(fixture: &Fixture, others: &[(&str, Option<bool>)]) -> Config {
    let mut config = fixture.vision();
    for (id, images) in others {
        let mut other = config.model_providers[0].clone();
        other.id = id.to_string();
        other.label = id.to_string();
        other.models = vec![format!("{id}-model")];
        other.supports_image_input = *images;
        other.api_key_env = "OTHER_KEY".to_string();
        config.model_providers.push(other);
    }
    config
}

/// A turn whose first model call the provider refuses.
fn ask_refused(
    fixture: &Fixture,
    config: &Config,
    images: Vec<ImageRef>,
) -> Result<ChatTurnResult> {
    let engine = WorkspaceEngine::new(config.clone());
    let cancel = CancelToken::new();
    let (mut on_token, mut on_progress) = (|_: &str| {}, |_: TurnProgress| {});
    let mut sink = TurnSink {
        on_token: &mut on_token,
        on_progress: &mut on_progress,
        cancel: &cancel,
        steering: None,
    };
    engine.chat_orchestrator.ask_with_session_with_options(
        &fixture.repo,
        "Look",
        &[],
        None,
        &mut RefusingAdapter,
        &mut sink,
        ChatTurnOptions {
            images,
            ..ChatTurnOptions::interactive()
        },
    )
}

/// Approving such an offer could only fail the turn, so with no other
/// provider the turn ends as it does when none is configured.
#[test]
fn a_fallback_that_does_not_accept_images_is_not_offered_to_a_turn_with_images() {
    for images in [Some(false), None] {
        let fixture = Fixture::new("no-offer");
        let config = config_with_fallbacks(&fixture, &[("text-only", images)]);

        let error = ask_refused(&fixture, &config, vec![fixture.red()])
            .expect_err("there is nothing to offer");

        assert!(
            matches!(
                &error,
                ClientError::Provider(workspace_engine::ProviderRefusal::QuotaExhausted, message)
                    if message == "quota used up"
            ),
            "{error}"
        );
        assert!(fixture.audit("provider_fallback_offered").is_empty());
        let refusal = &fixture.audit("provider_refusal")[0];
        let store = &fixture.engine().session_store;
        let task = store
            .read_tasks(&refusal["sessionId"])
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(task.status, TaskStatus::Failed);
    }
}

#[test]
fn a_turn_with_images_is_offered_the_first_fallback_that_accepts_them() {
    let fixture = Fixture::new("skips");
    let config = config_with_fallbacks(
        &fixture,
        &[("text-only", Some(false)), ("sees", Some(true))],
    );

    let with_image = ask_refused(&fixture, &config, vec![fixture.red()]).unwrap();
    let offer = with_image.fallback_proposal.expect("one accepts images");
    assert_eq!(offer.fallback_provider, "sees");
    assert_eq!(offer.fallback_model, "sees-model");

    let text = ask_refused(&fixture, &config, Vec::new()).unwrap();
    let offer = text.fallback_proposal.expect("any provider can take text");
    assert_eq!(offer.fallback_provider, "text-only");
}

/// The offer waits for the user, and the settings can change meanwhile, so the
/// approval is checked again.
#[test]
fn a_fallback_that_stopped_accepting_images_fails_the_turn() {
    let fixture = Fixture::new("fallback");
    let mut config = config_with_fallbacks(&fixture, &[("other", Some(true))]);
    let paused = ask_refused(&fixture, &config, vec![fixture.red()]).unwrap();
    let offer = paused.fallback_proposal.expect("another provider exists");

    config.model_provider = "other".to_string();
    config.model_name = offer.fallback_model.clone();
    config
        .model_providers
        .last_mut()
        .unwrap()
        .supports_image_input = Some(false);
    let (result, _) = fixture.drive(&config, vec![answer("never")], |engine, adapter, sink| {
        engine.chat_orchestrator.resume_after_fallback_decision(
            &offer.id,
            true,
            "desktop_user",
            adapter,
            sink,
        )
    });
    let error = result.expect_err("the turn fails").to_string();
    assert!(error.contains("other is configured not to"), "{error}");
    assert!(fixture.sent().is_empty(), "nothing was sent");
    let store = &fixture.engine().session_store;
    let task = store.read_tasks(&paused.session.id).unwrap().pop().unwrap();
    assert_eq!(task.status, TaskStatus::Failed);
}

struct RefusingAdapter;

impl workspace_engine::ModelAdapter for RefusingAdapter {
    fn stream_response(
        &mut self,
        _request: &workspace_engine::ModelRequest,
        _cancel: &CancelToken,
        _on_token: &mut dyn FnMut(&str),
        _on_wait: &mut dyn FnMut(u64),
    ) -> Result<workspace_engine::ModelRun> {
        Err(ClientError::Provider(
            workspace_engine::ProviderRefusal::QuotaExhausted,
            "quota used up".to_string(),
        ))
    }
}

#[test]
fn too_many_or_malformed_image_references_are_refused() {
    let fixture = Fixture::new("limits");
    let image = fixture.red();
    let url = ImageRef {
        hash: "https://example.com/a.png".to_string(),
        ..image.clone()
    };
    for (images, expected) in [
        (vec![image; MAX_IMAGES_PER_MESSAGE + 1], "at most 4 images"),
        (vec![url], "not a stored image's reference"),
    ] {
        let (result, _) = fixture.ask(
            &fixture.vision(),
            None,
            "Look",
            images,
            vec![answer("never")],
        );
        let error = result.expect_err("the turn is refused").to_string();
        assert!(error.contains(expected), "{error}");
    }
    assert!(fixture.sent().is_empty());
}

#[test]
fn every_round_of_a_turn_carries_the_image() {
    let fixture = Fixture::new("rounds");
    let image = fixture.red();
    let (result, _) = fixture.ask(
        &fixture.vision(),
        None,
        "Compare it with the files",
        vec![image.clone()],
        vec![
            tool_call("call_1", "read_file", r#"{"path":"one.txt"}"#),
            tool_call("call_2", "read_file", r#"{"path":"two.txt"}"#),
            answer("Done."),
        ],
    );
    result.expect("the turn runs");

    let sent = fixture.sent();
    assert_eq!(sent.len(), 3);
    let url = format!("data:image/png;base64,{}", fixture.base64(&image));
    for body in &sent {
        assert_eq!(image_urls(body), std::slice::from_ref(&url));
    }
    assert_eq!(
        fixture.audit("image_included").len(),
        1,
        "once per turn, not once per request"
    );
}

#[test]
fn the_image_survives_message_bounding_and_within_turn_compaction() {
    // Unknown window: the message count drops old rounds. Known window: old
    // tool results are compacted instead.
    for (name, window, trace) in [
        ("bounded", None, "were elided"),
        ("compacted", Some(24_000), ""),
    ] {
        let fixture = Fixture::new(name);
        let mut config = fixture.vision();
        config.agent_max_turn_messages = 6;
        config.model_providers.last_mut().unwrap().context_window = window;
        config.conversation_window_share = 10_000;
        let mut script = Vec::new();
        for index in 0..8 {
            let file = format!("big{index}.txt");
            fs::write(
                fixture.repo.join(&file),
                format!("line {index} of a big file\n").repeat(600),
            )
            .unwrap();
            script.push(tool_call(
                &format!("call_{index}"),
                "read_file",
                &serde_json::json!({ "path": file }).to_string(),
            ));
        }
        script.push(answer("Done."));
        let (result, _) = fixture.ask(
            &config,
            None,
            "Read on",
            vec![fixture.red()],
            script.clone(),
        );
        result.expect("the turn runs");

        let sent = fixture.sent();
        assert_eq!(sent.len(), script.len(), "{name}");
        for body in &sent {
            assert_eq!(image_urls(body).len(), 1, "{name}");
        }
        if window.is_some() {
            assert!(!fixture.audit("within_turn_compaction").is_empty());
        } else {
            assert!(sent.last().unwrap().to_string().contains(trace));
        }
    }
}

#[test]
fn a_context_review_keeps_the_image_on_the_rebuilt_message() {
    let fixture = Fixture::new("review");
    let image = fixture.red();
    let config = Config {
        pause_for_context_review: true,
        ..fixture.vision()
    };
    let (paused, _) = fixture.ask(
        &config,
        None,
        "Look",
        vec![image.clone()],
        vec![answer("never")],
    );
    let review = paused.unwrap().context_review.unwrap();
    assert_eq!(review.manifest.images.len(), 1);
    assert!(
        fixture.audit("image_included").is_empty(),
        "a paused turn has sent nothing"
    );
    fixture.assert_no_record_contains(&fixture.base64(&image));

    let (result, _) = fixture.drive(&config, vec![answer("Red.")], |engine, adapter, sink| {
        engine.chat_orchestrator.resume_after_context_decision(
            &review.id,
            ContextDecision::Send,
            "desktop_user",
            adapter,
            sink,
        )
    });
    result.expect("the turn runs");
    assert_eq!(image_urls(&fixture.sent()[0]).len(), 1);
    assert_eq!(fixture.audit("image_included").len(), 1);
}

#[test]
fn the_next_turn_carries_a_placeholder_and_no_image() {
    let fixture = Fixture::new("next-turn");
    let config = fixture.vision();
    // Longer than a history message may be, so the placeholder has to survive
    // the cut.
    let long = format!("Look. {}", "word ".repeat(800));
    let (first, _) = fixture.ask(
        &config,
        None,
        &long,
        vec![fixture.red(), fixture.blue_screenshot()],
        vec![answer("Red and blue.")],
    );
    let session = first.unwrap().session.id;

    // The next turn may even run on a model that takes no images.
    let (second, _) = fixture.ask(
        &fixture.config(Some(false)),
        Some(&session),
        "And now?",
        Vec::new(),
        vec![answer("Same.")],
    );
    second.expect("a turn without images needs no image support");

    let body = &fixture.sent()[1];
    assert!(image_urls(body).is_empty());
    let text = user_text(body);
    assert!(text.contains(RED_PLACEHOLDER), "{text}");
    assert!(
        text.contains("[image: 40×20 PNG, captured by Damaian, not resent]"),
        "{text}"
    );
    assert_eq!(fixture.audit("image_included").len(), 2);
}

#[test]
fn the_manifest_has_a_row_per_image_and_the_estimate_counts_in_the_size_check() {
    let fixture = Fixture::new("manifest");
    let image = fixture.red();
    let (result, manifests) = fixture.ask(
        &fixture.vision(),
        None,
        "Look",
        vec![image.clone()],
        vec![answer("Red.")],
    );
    result.unwrap();
    let rows = &manifests[0].images;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].image, image);
    assert_eq!(rows[0].tokens, RULE_TOKENS as usize);
    assert!(rows[0].estimated);
    let recorded: ContextManifest =
        serde_json::from_str(&fixture.audit("context_assembled")[0]["manifest"]).unwrap();
    assert_eq!(&recorded.images, rows);

    // The same request fits the window without the image and not with it.
    let mut config = fixture.vision();
    config.conversation_window_share = 10_000;
    let provider = config.model_providers.last_mut().unwrap();
    provider.context_window = Some(60_000);
    provider.image_token_rule = Some(ImageTokenRule::fixed(60_000));
    let before = fixture.sent().len();
    let (text_only, _) = fixture.ask(&config, None, "Look", Vec::new(), vec![answer("ok")]);
    text_only.expect("the text fits");
    assert_eq!(fixture.sent().len(), before + 1);
    let (too_big, _) = fixture.ask(&config, None, "Look", vec![image], vec![answer("ok")]);
    assert_ne!(too_big.unwrap().task.status, TaskStatus::Complete);
    assert_eq!(fixture.sent().len(), before + 1, "nothing was sent");
}

#[test]
fn an_export_names_the_images_and_says_they_were_not_scanned() {
    let fixture = Fixture::new("export");
    let (red, blue) = (fixture.red(), fixture.blue_screenshot());
    let (result, _) = fixture.ask(
        &fixture.vision(),
        None,
        "Look",
        vec![red.clone(), blue.clone()],
        vec![answer("Red and blue.")],
    );
    let session = result.unwrap().session.id;
    let store = &fixture.engine().session_store;
    let scanner = SecretScanner::default();

    let markdown = store
        .export_session(&session, ExportFormat::Markdown, &scanner)
        .unwrap();
    assert!(
        markdown.contains(&format!(
            "- Image `{}`: 40×20 PNG, attached by you\n- Image `{}`: 40×20 PNG, captured by Damaian\n",
            red.hash, blue.hash
        )),
        "{markdown}"
    );
    assert!(markdown.contains("This export was redacted: 0 secret(s) removed."));
    assert!(
        markdown
            .contains("This conversation includes 2 image(s), which were not scanned for secrets."),
        "{markdown}"
    );

    let text = store
        .export_session(&session, ExportFormat::Json, &scanner)
        .unwrap();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["imagesNotScanned"], 2);
    assert_eq!(json["redactionCount"], 0);
    assert_eq!(json["messages"][0]["images"][0]["hash"], red.hash);
    assert_eq!(
        json["messages"][0]["images"][1]["provenance"],
        "agentCaptured"
    );
    for export in [&markdown, &text] {
        assert!(!export.contains(&fixture.base64(&red)));
        assert!(!export.contains("base64"));
    }
}

#[test]
fn a_conversation_without_images_reads_and_records_as_before() {
    let fixture = Fixture::new("text-only");
    let (result, manifests) = fixture.ask(
        &fixture.vision(),
        None,
        "Hello",
        Vec::new(),
        vec![answer("Hi.")],
    );
    let session = result.unwrap().session.id;
    assert!(fixture.sent()[0]["messages"][1]["content"].is_string());
    assert!(
        !serde_json::to_string(&manifests[0])
            .unwrap()
            .contains("images")
    );
    let log = fixture
        .records()
        .into_iter()
        .find(|(path, _)| path.ends_with(format!("{session}.jsonl")))
        .expect("the session log");
    assert!(!String::from_utf8(log.1).unwrap().contains("\"images\""));
    let store = &fixture.engine().session_store;
    let scanner = SecretScanner::default();
    let markdown = store
        .export_session(&session, ExportFormat::Markdown, &scanner)
        .unwrap();
    assert!(!markdown.contains("image"), "{markdown}");
    let json = store
        .export_session(&session, ExportFormat::Json, &scanner)
        .unwrap();
    assert!(json.contains("\"imagesNotScanned\": 0"), "{json}");
}

#[test]
fn a_conversation_summary_sees_the_placeholder() {
    let fixture = Fixture::new("summary");
    let config = fixture.vision();
    let (first, _) = fixture.ask(
        &config,
        None,
        "Look at this and tell me what you see",
        vec![fixture.red()],
        vec![answer("Red.")],
    );
    let session = first.unwrap().session.id;
    // A window this small leaves everything but the newest message outside it.
    let engine = WorkspaceEngine::new(Config {
        conversation_window_share: 1,
        ..config
    });
    let mut summariser = MockModelAdapter::new(
        r#"{"constraints":[],"decisions":[],"failed_approaches":[],"uncertainty":[]}"#,
    );
    let outcome = engine
        .chat_orchestrator
        .compact_conversation(
            &fixture.repo,
            &session,
            &mut summariser,
            &CancelToken::new(),
        )
        .unwrap();
    let request = &summariser.requests[0].messages[0];
    assert!(request.images.is_empty());
    assert!(request.content.contains(RED_PLACEHOLDER));
    assert_eq!(
        outcome.summary().expect("a summary").objective,
        format!("Look at this and tell me what you see\n{RED_PLACEHOLDER}")
    );
}

#[test]
fn a_worker_prompt_names_the_image_the_worker_does_not_get() {
    let fixture = Fixture::new("worker");
    let (paused, _) = fixture.ask(
        &fixture.vision(),
        None,
        "Rebuild the page from this screenshot",
        vec![fixture.red()],
        // The plan is put up for review when the turn first wants to change
        // something.
        vec![
            tool_call(
                "call_1",
                "propose_plan",
                r#"{"steps":[{"title":"Read the page"},{"title":"Change the layout"}]}"#,
            ),
            tool_call(
                "call_2",
                "propose_patch",
                r#"{"summary":"Change it","files":[{"path":"one.txt","content":"new\n"}]}"#,
            ),
        ],
    );
    let plan = paused.unwrap().plan_proposal.expect("a plan to review");
    let handoff = fixture
        .engine()
        .chat_orchestrator
        .plan_worker_prompt(&plan.id, None)
        .unwrap();
    assert!(
        handoff.prompt.starts_with(&format!(
            "Rebuild the page from this screenshot\n{RED_PLACEHOLDER}\n\n"
        )),
        "{}",
        handoff.prompt
    );
}
