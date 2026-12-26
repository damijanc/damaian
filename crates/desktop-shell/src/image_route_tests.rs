use super::tests::{
    isolated_data_dir, percent_encode_for_test as encode, serve_for_test, temp_shell_repo,
    write_inspection_png,
};
use super::{default_engine, run_chat_request_with};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::Duration;
use workspace_engine::{
    CancelToken, ChatTurnResult, Config, ImageCaps, ImageProvenance, ImageRef, ImageStore,
    MAX_INPUT_BYTES, MockModelAdapter, WebDiagnosticArtifact, WebDiagnosticRecord,
    WebDiagnosticReport, normalise,
};

/// A repository, a served shell, and a user config with a provider that
/// accepts images (`sees`) and one that does not (`blind`).
struct Fixture {
    repo: PathBuf,
    port: u16,
    token: String,
}

struct Answer {
    status: u16,
    head: String,
    body: Vec<u8>,
}

impl Answer {
    fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|_| panic!("not JSON: {}", String::from_utf8_lossy(&self.body)))
    }

    fn error(&self) -> String {
        self.json()["error"].as_str().unwrap_or("").to_string()
    }
}

impl Fixture {
    fn new(name: &str) -> Self {
        let repo = temp_shell_repo(name);
        fs::write(repo.join("README.md"), "readme\n").unwrap();
        let user_config = Config {
            data_dir: isolated_data_dir().to_path_buf(),
            ..Config::default()
        }
        .user_config_path();
        fs::create_dir_all(user_config.parent().unwrap()).unwrap();
        fs::write(
            user_config,
            "model_provider.sees.label=Sees\n\
             model_provider.sees.base_url=http://127.0.0.1:9\n\
             model_provider.sees.models=sees-model\n\
             model_provider.sees.supports_image_input=true\n\
             model_provider.sees.image_token_rule=fixed 321\n\
             model_provider.blind.label=Blind\n\
             model_provider.blind.base_url=http://127.0.0.1:9\n\
             model_provider.blind.models=blind-model\n\
             model_provider.blind.supports_image_input=false\n",
        )
        .unwrap();
        let (port, token) = serve_for_test();
        Self { repo, port, token }
    }

    fn repo(&self) -> &str {
        self.repo.to_str().unwrap()
    }

    /// Sends a head declaring `declared` bytes, then `body`, and reads the
    /// whole answer.
    fn exchange(&self, method: &str, path: &str, declared: u64, body: &[u8]) -> Answer {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nx-damaian-api-token: {}\r\ncontent-length: {declared}\r\nconnection: close\r\n\r\n",
            self.token
        );
        stream.write_all(head.as_bytes()).unwrap();
        stream.write_all(body).unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("a whole response");
        let split = response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("a response head");
        let head = String::from_utf8(response[..split].to_vec()).unwrap();
        Answer {
            status: head.split(' ').nth(1).unwrap().parse().unwrap(),
            head,
            body: response[split + 4..].to_vec(),
        }
    }

    fn post(&self, path: &str, fields: &[(&str, &str)]) -> Answer {
        let body = fields
            .iter()
            .map(|(key, value)| format!("{key}={}", encode(value)))
            .collect::<Vec<_>>()
            .join("&");
        self.exchange("POST", path, body.len() as u64, body.as_bytes())
    }

    fn get(&self, path: &str) -> Answer {
        self.exchange("GET", path, 0, b"")
    }

    fn upload_path(&self) -> String {
        format!(
            "/api/image?repo={}&model_provider=sees",
            encode(self.repo())
        )
    }

    fn png_file(&self, name: &str) -> PathBuf {
        let path = self.repo.join(name);
        write_inspection_png(&path, [163, 55, 55]);
        path
    }

    fn stored(&self, provenance: ImageProvenance) -> ImageRef {
        let bytes = fs::read(self.png_file("seed.png")).unwrap();
        let normalised = normalise(&bytes, provenance, ImageCaps::default()).unwrap();
        store().put(&normalised).unwrap()
    }

    /// A session whose one diagnostic has `artifacts`.
    fn diagnosed_session(&self, artifacts: Vec<(&str, String)>) -> String {
        let engine = default_engine().unwrap();
        let session = engine
            .session_store
            .create_session("repo_image_route_test", "diagnosed")
            .unwrap();
        let mut report = WebDiagnosticReport::from_text("{}".to_string(), false);
        report.artifacts = artifacts
            .into_iter()
            .map(|(kind, path)| WebDiagnosticArtifact {
                kind: kind.to_string(),
                path,
                mime_type: Some("image/png".to_string()),
                width: Some(160),
                height: Some(90),
            })
            .collect();
        engine
            .session_store
            .append_web_diagnostic(
                &session.id,
                &WebDiagnosticRecord {
                    id: "webdiagrec_images".to_string(),
                    task_id: "task_images".to_string(),
                    tool: "inspect_web_page".to_string(),
                    url: "http://localhost:5001/".to_string(),
                    recorded_at_ms: 1,
                    report,
                },
            )
            .unwrap();
        session.id
    }

    fn include(&self, session: &str, diagnostic: &str, artifact: &str) -> Answer {
        self.post(
            "/api/image-from-diagnostic",
            &[
                ("repo", self.repo()),
                ("model_provider", "sees"),
                ("session_id", session),
                ("diagnostic_id", diagnostic),
                ("artifact", artifact),
            ],
        )
    }

    fn ask(&self, images: &str) -> Result<ChatTurnResult, String> {
        let form: HashMap<String, String> = [
            ("repo", self.repo()),
            ("prompt", "What is this?"),
            ("model_provider", "sees"),
            ("images", images),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
        let (events, _receiver) = std::sync::mpsc::channel();
        run_chat_request_with(&form, &CancelToken::new(), &events, &mut |_| {
            Ok(Box::new(MockModelAdapter::new("A page.")))
        })
    }
}

fn store() -> ImageStore {
    ImageStore::new(isolated_data_dir())
}

fn assert_attached(answer: &Answer, provenance: ImageProvenance) -> ImageRef {
    assert_eq!(answer.status, 200, "{}", answer.head);
    let json = answer.json();
    let image: ImageRef = serde_json::from_value(json["image"].clone()).unwrap();
    assert_eq!((image.width, image.height), (160, 90));
    assert_eq!(image.provenance, provenance);
    assert_eq!(json["originalWidth"], 160);
    assert_eq!(json["originalHeight"], 90);
    assert_eq!(json["downscaled"], false);
    assert_eq!(json["estimatedTokens"], 321);
    assert_eq!(store().read(&image).unwrap().len() as u64, image.bytes);
    image
}

#[test]
fn a_pasted_image_is_stored_and_served_back_by_hash() {
    let fixture = Fixture::new("image-paste");
    let bytes = fs::read(fixture.png_file("pasted.png")).unwrap();

    let answer = fixture.exchange("POST", &fixture.upload_path(), bytes.len() as u64, &bytes);
    let image = assert_attached(&answer, ImageProvenance::UserAttached);

    let served = fixture.get(&format!("/api/image?hash={}", image.hash));
    assert_eq!(served.status, 200);
    assert!(served.head.contains("content-type: image/png"));
    assert_eq!(served.body, store().read(&image).unwrap());
}

#[test]
fn only_a_stored_image_is_served() {
    let fixture = Fixture::new("image-serve");
    let unknown = fixture.get(&format!("/api/image?hash={}", "0".repeat(64)));
    assert_eq!(unknown.status, 404);
    for hash in [
        "..%2F..%2Fconfig%2Fuser.conf",
        "https://example.com/a.png",
        "",
    ] {
        let refused = fixture.get(&format!("/api/image?hash={hash}"));
        assert_eq!(refused.status, 400, "{hash}");
    }
}

/// The client sends the head only: an answer proves the body was not awaited.
#[test]
fn an_oversize_upload_is_refused_without_reading_the_body() {
    let fixture = Fixture::new("image-oversize");
    let answer = fixture.exchange("POST", &fixture.upload_path(), MAX_INPUT_BYTES + 1, b"");
    assert_eq!(answer.status, 413);
    assert!(
        answer.error().contains("up to 20.0 MiB"),
        "{}",
        answer.error()
    );
}

/// A client that does send it still gets the reason, not a reset connection.
#[test]
fn a_client_that_sends_an_oversize_image_still_reads_the_reason() {
    let fixture = Fixture::new("image-oversize-sent");
    let body = vec![0_u8; MAX_INPUT_BYTES as usize + 1];
    let answer = fixture.exchange("POST", &fixture.upload_path(), body.len() as u64, &body);
    assert_eq!(answer.status, 413);
    assert!(answer.error().contains("up to 20.0 MiB"));
}

#[test]
fn a_file_that_is_not_an_image_is_refused_by_type_from_every_source() {
    let fixture = Fixture::new("image-type");
    let text = b"<svg xmlns='http://www.w3.org/2000/svg'/>";
    let path = fixture.repo.join("picture.png");
    fs::write(&path, text).unwrap();

    let pasted = fixture.exchange("POST", &fixture.upload_path(), text.len() as u64, text);
    let picked = fixture.post(
        "/api/image-from-path",
        &[("repo", fixture.repo()), ("path", path.to_str().unwrap())],
    );
    for answer in [pasted, picked] {
        assert_eq!(answer.status, 415);
        assert!(answer.error().contains("not a PNG, JPEG, GIF or WebP"));
    }
}

#[test]
fn a_picked_or_dropped_file_is_stored_from_its_path() {
    let fixture = Fixture::new("image-path");
    let path = fixture.png_file("picked file.png");
    let answer = fixture.post(
        "/api/image-from-path",
        &[
            ("repo", fixture.repo()),
            ("model_provider", "sees"),
            ("path", path.to_str().unwrap()),
        ],
    );
    assert_attached(&answer, ImageProvenance::UserAttached);
}

#[test]
fn the_path_route_takes_only_a_local_absolute_path_to_a_file() {
    let fixture = Fixture::new("image-path-refused");
    fixture.png_file("here.png");
    let folder = fixture.repo().to_string();
    let missing = format!("{folder}/missing.png");
    for path in [
        "https://example.com/a.png",
        "file:///etc/hosts",
        "here.png",
        &folder,
        &missing,
    ] {
        let answer = fixture.post(
            "/api/image-from-path",
            &[("repo", fixture.repo()), ("path", path)],
        );
        assert_eq!(answer.status, 400, "{path}");
        assert!(!answer.error().is_empty());
    }

    let huge = fixture.repo.join("huge.png");
    let file = fs::File::create(&huge).unwrap();
    file.set_len(MAX_INPUT_BYTES + 1).unwrap();
    let answer = fixture.post(
        "/api/image-from-path",
        &[("repo", fixture.repo()), ("path", huge.to_str().unwrap())],
    );
    assert_eq!(answer.status, 413);
}

#[test]
fn a_diagnostic_screenshot_is_stored_as_captured_by_damaian() {
    let fixture = Fixture::new("image-diagnostic");
    let relative = "web-diagnostics/session_x/task_x/run-1/page.png";
    write_inspection_png(&isolated_data_dir().join(relative), [10, 90, 10]);
    let session = fixture.diagnosed_session(vec![("screenshot", relative.to_string())]);

    let answer = fixture.include(&session, "webdiagrec_images", "0");
    let image = assert_attached(&answer, ImageProvenance::AgentCaptured);

    // A turn names it by hash alone, and it is still not "attached by you".
    let result = fixture.ask(&image.hash).unwrap();
    let messages = default_engine()
        .unwrap()
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    assert_eq!(messages[0].images, [image]);
}

/// A server that lists bare paths gives no kind, and the card shows its images
/// all the same, so the content decides.
#[test]
fn an_artifact_without_a_kind_is_included_when_it_is_an_image() {
    let fixture = Fixture::new("image-diagnostic-bare");
    let folder = "web-diagnostics/session_z/task_z/run-1";
    let (page, trace) = (format!("{folder}/page.png"), format!("{folder}/trace.txt"));
    write_inspection_png(&isolated_data_dir().join(&page), [10, 90, 10]);
    fs::write(isolated_data_dir().join(&trace), "a trace").unwrap();
    let session = fixture.diagnosed_session(vec![("artifact", page), ("artifact", trace)]);

    let image = fixture.include(&session, "webdiagrec_images", "0");
    assert_attached(&image, ImageProvenance::AgentCaptured);
    let text = fixture.include(&session, "webdiagrec_images", "1");
    assert_eq!(text.status, 415);
}

#[test]
fn only_a_screenshot_a_diagnostic_recorded_under_its_own_folder_is_included() {
    let fixture = Fixture::new("image-diagnostic-refused");
    let data_dir = isolated_data_dir();
    write_inspection_png(&data_dir.join("outside.png"), [1, 2, 3]);
    let absolute = fixture.png_file("absolute.png");
    let session = fixture.diagnosed_session(vec![
        ("screenshot", "outside.png".to_string()),
        ("screenshot", "web-diagnostics/../outside.png".to_string()),
        ("screenshot", absolute.to_string_lossy().into_owned()),
    ]);

    for artifact in ["0", "1", "2", "3", "-1", ""] {
        let answer = fixture.include(&session, "webdiagrec_images", artifact);
        assert_eq!(answer.status, 400, "artifact {artifact:?}");
    }
    for (session, diagnostic) in [
        (session.as_str(), "webdiagrec_other"),
        ("session_unknown", "webdiagrec_images"),
        ("../sessions", "webdiagrec_images"),
    ] {
        let answer = fixture.include(session, diagnostic, "0");
        assert_eq!(answer.status, 400, "{session} {diagnostic}");
    }
    assert!(!store().dir().exists(), "nothing was stored");
}

#[test]
fn the_permission_says_whether_the_selected_model_takes_images_and_why_not() {
    let fixture = Fixture::new("image-permission");
    let permission = |query: &str| {
        let answer = fixture.get(&format!(
            "/api/image-permission?repo={}&{query}",
            encode(fixture.repo())
        ));
        assert_eq!(answer.status, 200, "{}", answer.head);
        answer.json()
    };

    let allowed = permission("model_provider=sees");
    assert_eq!(allowed["allowed"], true);
    assert_eq!(allowed["source"], "declared");
    assert_eq!(allowed["reason"], serde_json::Value::Null);
    assert_eq!(allowed["provider"], "sees");
    assert_eq!(allowed["model"], "sees-model");
    assert_eq!(allowed["maxImages"], 4);

    let refused = permission("model_provider=blind&model=another-model");
    assert_eq!(refused["allowed"], false);
    assert_eq!(refused["source"], serde_json::Value::Null);
    assert_eq!(refused["model"], "another-model");
    let reason = refused["reason"].as_str().unwrap();
    assert!(
        reason.contains("Blind is configured not to accept images"),
        "{reason}"
    );
}

#[test]
fn a_turn_takes_images_by_hash_and_the_reloaded_session_has_the_references() {
    let fixture = Fixture::new("image-turn");
    let image = fixture.stored(ImageProvenance::UserAttached);

    let result = fixture.ask(&format!("{}\n", image.hash)).unwrap();

    let session = fixture
        .get(&format!("/api/session?session_id={}", result.session.id))
        .json();
    let messages = session["messages"].as_array().unwrap();
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[0]["images"], serde_json::json!([image]));
    assert!(
        messages[1].get("images").is_none(),
        "a message without images reads as before"
    );
}

#[test]
fn a_turn_with_an_image_that_is_not_stored_fails_before_it_starts() {
    let fixture = Fixture::new("image-turn-unknown");
    let stored = fixture.stored(ImageProvenance::UserAttached);
    let sessions =
        || fs::read_dir(isolated_data_dir().join("sessions")).map_or(0, |dir| dir.count());
    let before = sessions();

    for images in [
        format!("{}\n{}", stored.hash, "0".repeat(64)),
        "https://example.com/a.png".to_string(),
    ] {
        assert!(fixture.ask(&images).is_err(), "{images}");
        let answer = fixture.post(
            "/api/ask",
            &[
                ("repo", fixture.repo()),
                ("prompt", "What is this?"),
                ("model_provider", "sees"),
                ("images", &images),
            ],
        );
        assert_eq!(answer.status, 500);
        assert!(answer.error().contains("image"), "{}", answer.error());
    }
    assert_eq!(sessions(), before, "no session was created");
}
