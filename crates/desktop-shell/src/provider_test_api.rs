//! The provider test of the desktop app (spec 117 Task 6): `POST
//! /api/provider-test` runs the engine's probe for the provider form, and `GET
//! /api/model-support` says what is known about one model without sending
//! anything.

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Instant;
use workspace_engine::{
    Capability, ImageTokenRule, ModelCapabilityProfile, ModelTransport, Observation, PROBE_VERSION,
    ProbeOptions, ResponseMeta, model::MetadataRequest, ollama_truncation_warning,
    run_provider_test, store_provider_test, url_host,
};

/// Long enough for a local runtime to load a model before its first answer.
const REQUEST_LIMIT: Duration = Duration::from_secs(120);
const RUN_LIMIT: Duration = Duration::from_secs(300);
/// Matches the adapter's attempts at one request, so an address that does not
/// answer costs one step's wait and not every step's.
const FAILURES_BEFORE_GIVING_UP: u32 = 3;
/// A shorter "key" is a placeholder, and replacing it would garble the answer.
const MIN_REDACTED_KEY_LEN: usize = 8;

const NOT_CONNECTED: &str = "The test could not connect, so this result was not saved.";
const OUT_OF_TIME: &str =
    "The test took longer than 5 minutes and was stopped, so this result was not saved.";

static TEST_RUNNING: AtomicBool = AtomicBool::new(false);

/// One test at a time: it is billed, so neither a second click nor a second
/// window may start another.
pub(crate) struct RunningTest;

impl RunningTest {
    pub(crate) fn claim() -> Option<Self> {
        (!TEST_RUNNING.swap(true, Ordering::SeqCst)).then_some(Self)
    }
}

impl Drop for RunningTest {
    fn drop(&mut self) {
        TEST_RUNNING.store(false, Ordering::SeqCst);
    }
}

/// `POST /api/provider-test`: `provider`, `model`, `base_url`,
/// `api_key_reference`, `api_key` (typed but not saved yet, optional) and
/// `image`. Nothing of the form is saved; only the result is.
pub(crate) fn handle_provider_test(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let Some(_running) = RunningTest::claim() else {
        let body = json_error("A provider test is already running. Wait for it to finish.");
        return write_response(stream, request, 409, "application/json", &body);
    };
    let (status, body) = match provider_test(&form) {
        Ok(body) => (200, body.to_string()),
        Err(message) => (400, json_error(&message)),
    };
    write_response(stream, request, status, "application/json", &body)
}

/// `GET /api/model-support?repo=&model_provider=&model=&base_url=`: the levels
/// the composer may offer, the native-tools warning and the stored test result.
/// `base_url` is the editor's, which may not be saved yet.
pub(crate) fn handle_model_support(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let repo = request.param("repo").unwrap_or_default();
    let (mut config, report) = config_for_repo_with_model_options(&repo, &request.query)?;
    if let Some(base_url) = request.param("base_url").filter(|url| !url.is_empty()) {
        config.model_base_url = base_url;
    }
    let profile = config
        .capability_profile(&config.model_provider, &config.model_name)
        .cloned();
    let mut body = support_json(&config, profile.as_ref());
    // A result file that could not be read is ignored, and nothing else says so.
    body["storeWarning"] = serde_json::json!(report.warnings.first());
    write_response(stream, request, 200, "application/json", &body.to_string())
}

fn provider_test(form: &HashMap<String, String>) -> Result<serde_json::Value, String> {
    let config = tested_config(form)?;
    let api_key = tested_api_key(&config, form)?;
    let registry = ProcessRegistry::open(&config.data_dir).map_err(|error| error.to_string())?;
    let transport = CurlModelTransport::new(
        &config.model_base_url,
        api_key.clone(),
        registry,
        &config.data_dir,
    );
    let image = form.get("image").map(String::as_str) == Some("true");
    run_and_store(config, transport, &api_key, image, RUN_LIMIT)
}

/// The user's configuration with the form's provider and model made active, in
/// memory only.
pub(crate) fn tested_config(form: &HashMap<String, String>) -> Result<Config, String> {
    let provider = required_form(form, "provider")?;
    let model = required_form(form, "model")?;
    let base_url = required_form(form, "base_url")?.trim().to_string();
    let is_http = base_url.starts_with("https://") || base_url.starts_with("http://");
    if !is_http || url_host(&base_url).is_none() || base_url.contains(char::is_whitespace) {
        return Err("The base URL must start with https:// or http:// and name a host.".into());
    }
    let mut config = config_for_repo("")?;
    config.model_provider =
        normalize_model_provider(&provider).map_err(|error| error.to_string())?;
    config.model_name = model.trim().to_string();
    config.model_base_url = base_url;
    config.model_api_key_env = form
        .get("api_key_reference")
        .map(|reference| reference.trim().to_string())
        .unwrap_or_default();
    Ok(config)
}

fn tested_api_key(config: &Config, form: &HashMap<String, String>) -> Result<String, String> {
    if let Some(typed) = form.get("api_key").map(|key| key.trim())
        && !typed.is_empty()
    {
        return Ok(typed.to_string());
    }
    resolve_shell_model_api_key(config).map_err(|error| {
        if config.model_api_key_env.starts_with("keychain:") {
            error
        } else {
            // Not repeated back: a key pasted into the wrong field would be
            // shown in the answer.
            "The environment variable named in API Key Reference is not set. Enter an API key, \
             or use a keychain: reference with a saved key."
                .to_string()
        }
    })
}

/// Runs the engine's test over `transport`, saves the result when it says
/// something about the model, and describes it.
pub(crate) fn run_and_store<T: ModelTransport>(
    config: Config,
    transport: T,
    api_key: &str,
    image: bool,
    run_limit: Duration,
) -> Result<serde_json::Value, String> {
    let mut transport = BoundedTransport::new(transport, api_key, run_limit);
    let mut engine = WorkspaceEngine::new(config);
    let config = &mut engine.config;
    let profile = run_provider_test(
        &config.model_provider,
        &config.model_name,
        &config.model_base_url,
        &mut transport,
        config,
        &engine.audit_log,
        ProbeOptions { image },
    )
    .map_err(|error| error.to_string())?;

    // A file that cannot be written must not cost the user the answers they
    // paid for, so they are returned with the reason.
    let (saved, message) = if transport.out_of_time {
        (false, Some(OUT_OF_TIME.to_string()))
    } else {
        match store_provider_test(&config.data_dir, &profile) {
            Ok(true) => (true, None),
            Ok(false) => (false, Some(NOT_CONNECTED.to_string())),
            Err(error) => (
                false,
                Some(format!("The result could not be saved: {error}")),
            ),
        }
    };
    if saved {
        config.provider_capabilities.upsert(profile.clone());
    }
    let mut body = support_json(config, Some(&profile));
    body["saved"] = serde_json::json!(saved);
    body["message"] = serde_json::json!(message);
    Ok(body)
}

/// What the app shows about the active model of `config`. `profile` is the
/// result to list, which a test that was not saved leaves out of `config`.
pub(crate) fn support_json(
    config: &Config,
    profile: Option<&ModelCapabilityProfile>,
) -> serde_json::Value {
    let declared_images = config
        .model_provider_config(&config.model_provider)
        .and_then(|provider| provider.supports_image_input);
    let has_image_result = config
        .capability_profile(&config.model_provider, &config.model_name)
        .is_some_and(|stored| {
            *stored.observation(Capability::ImageInput) != Observation::NotTested
        });
    let image_rule = config.image_token_rule();
    serde_json::json!({
        "provider": config.model_provider,
        "model": config.model_name,
        "reasoningLevels": config.offered_reasoning_levels(),
        "nativeToolsWarning": config.native_tools_warning(),
        "imageStepDefault": declared_images == Some(true) || has_image_result,
        "profile": profile.map(|profile| profile_json(profile, declared_images, image_rule)),
    })
}

/// Without the base URL, which may carry credentials.
fn profile_json(
    profile: &ModelCapabilityProfile,
    declared_images: Option<bool>,
    image_rule: ImageTokenRule,
) -> serde_json::Value {
    let capabilities: Vec<serde_json::Value> = Capability::ALL
        .into_iter()
        .map(|capability| {
            let observation = profile.observation(capability);
            serde_json::json!({
                "id": capability.as_str(),
                "state": observation.as_str(),
                "reason": observation.reason(),
                "effect": effect(capability, observation, declared_images),
            })
        })
        .collect();
    serde_json::json!({
        "probedAt": profile.probed_at,
        "stale": profile.is_stale(PROBE_VERSION),
        "capabilities": capabilities,
        "contextWindow": profile.limits.context_window,
        "maxOutputTokens": profile.limits.max_output_tokens,
        "truncationWarning": ollama_truncation_warning(profile),
        "imageTokens": profile.image_calibration.map(|cost| cost.image_tokens()),
        "imageEstimate": profile.image_calibration.map(|cost| {
            image_rule.estimate(cost.width, cost.height)
        }),
        "imageEstimateOff": profile.image_calibration.is_some_and(|cost| {
            image_rule.differs_by_more_than_a_quarter(
                cost.width,
                cost.height,
                cost.image_tokens(),
            )
        }),
    })
}

/// What Damaian does because of a result, where it differs from what it would
/// do without one (proposal §5.6).
fn effect(
    capability: Capability,
    observation: &Observation,
    declared_images: Option<bool>,
) -> Option<&'static str> {
    match (capability, observation) {
        (Capability::ReasoningEffort, Observation::Unsupported { .. }) => {
            Some("Reasoning levels are hidden for this model.")
        }
        (Capability::UsageReporting, Observation::Unsupported { .. }) => {
            Some("Damaian estimates the tokens this model uses.")
        }
        (Capability::ImageInput, Observation::Observed) => {
            Some("You can attach images with this model.")
        }
        (Capability::ImageInput, Observation::Unsupported { .. }) => {
            Some(if declared_images == Some(true) {
                "Images are refused for this model, although the provider is configured to accept \
                 them."
            } else {
                "Images are refused for this model."
            })
        }
        _ => None,
    }
}

/// Bounds a test in time and keeps the key out of what it records.
///
/// The product's transport allows one request 15 minutes, which is right for a
/// long answer and wrong for a one-word one.
struct BoundedTransport<T> {
    inner: T,
    api_key: String,
    deadline: Instant,
    out_of_time: bool,
    answered: bool,
    failures: u32,
    last_failure: String,
}

impl<T: ModelTransport> BoundedTransport<T> {
    fn new(inner: T, api_key: &str, run_limit: Duration) -> Self {
        Self {
            inner,
            api_key: api_key.to_string(),
            deadline: Instant::now() + run_limit,
            out_of_time: false,
            answered: false,
            failures: 0,
            last_failure: String::new(),
        }
    }

    /// A provider may quote the key it refuses, in a form no secret pattern
    /// knows.
    fn without_key(&self, text: String) -> String {
        if self.api_key.len() < MIN_REDACTED_KEY_LEN {
            text
        } else {
            text.replace(&self.api_key, "[redacted]")
        }
    }
}

impl<T: ModelTransport> ModelTransport for BoundedTransport<T> {
    fn send(&mut self, request_body: &str) -> workspace_engine::Result<String> {
        self.send_stream(request_body, &CancelToken::new(), &mut |_| {})
    }

    fn send_stream(
        &mut self,
        request_body: &str,
        _cancel: &CancelToken,
        on_chunk: &mut dyn FnMut(&str),
    ) -> workspace_engine::Result<String> {
        // Not `Io`, which the adapter would try again.
        let stop = |message: &str| Err(ClientError::InvalidInput(message.to_string()));
        if !self.answered && self.failures >= FAILURES_BEFORE_GIVING_UP {
            return stop(&self.last_failure);
        }
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            self.out_of_time = true;
            return stop("the test ran out of time");
        }

        let limit = remaining.min(REQUEST_LIMIT);
        let cancel = CancelToken::new();
        let (finished, wait) = mpsc::channel::<()>();
        let watchdog = {
            let cancel = cancel.clone();
            std::thread::spawn(move || {
                if wait.recv_timeout(limit) == Err(mpsc::RecvTimeoutError::Timeout) {
                    cancel.cancel();
                }
            })
        };
        let outcome = self.inner.send_stream(request_body, &cancel, on_chunk);
        drop(finished);
        let _ = watchdog.join();

        match outcome {
            Ok(raw) => {
                self.answered = true;
                Ok(self.without_key(raw))
            }
            Err(ClientError::Cancelled) => {
                self.out_of_time |= Instant::now() >= self.deadline;
                stop(&format!(
                    "no complete answer within {} seconds",
                    limit.as_secs()
                ))
            }
            Err(error) => {
                self.failures += 1;
                self.last_failure = self.without_key(error.to_string());
                Err(match error {
                    ClientError::Io(_) => ClientError::Io(self.last_failure.clone()),
                    ClientError::Provider(refusal, _) => {
                        ClientError::Provider(refusal, self.last_failure.clone())
                    }
                    _ => ClientError::InvalidInput(self.last_failure.clone()),
                })
            }
        }
    }

    fn last_response_meta(&self) -> ResponseMeta {
        self.inner.last_response_meta()
    }

    fn fetch_metadata(&mut self, request: &MetadataRequest) -> Option<String> {
        self.inner.fetch_metadata(request)
    }
}
