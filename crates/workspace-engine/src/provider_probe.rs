//! The provider capability probe (spec 117 §5.2).
//!
//! One run sends a fixed, small set of requests to one provider and model and
//! records what each one proved. The probe drives
//! [`OpenAICompatibleAdapter`] over any [`ModelTransport`], so request
//! building, streamed parsing, textual-call recovery and spec 19's two-pass
//! usage logic are the product's own; this module supplies constants and reads
//! the resulting [`ModelRun`]s.
//!
//! The requests are built only from constants: the probe takes no repository,
//! reads no file, assembles no context and runs no command (requirement 6).
//! Every reason it records is redacted and truncated by
//! [`Observation::unsupported`] (requirement 7).

use crate::audit::AuditLog;
use crate::cancel::CancelToken;
use crate::config::Config;
use crate::error::{ClientError, ProviderRefusal, Result};
use crate::hash::now_millis;
use crate::images::{ImageError, ImageProvenance, ImageRef, ImageSource};
use crate::model::{
    MetadataRequest, ModelAdapter, ModelMessage, ModelRequest, ModelRun, ModelTransport,
    OpenAICompatibleAdapter, ResponseMeta, ToolCall, ToolDefinition, UsageSource,
    extract_error_message, extract_usage, response_was_truncated, supported_reasoning_levels,
};
use crate::provider_capabilities::{
    Capability, CapabilityStore, ImageCalibration, ModelCapabilityProfile, Observation,
    PublishedLimits, Reason, TruncationCheck, normalize_base_url,
};
use crate::secret_scanner::SecretScanner;
use crate::shared_file::CrossProcessLock;
use crate::web_diagnostics::{is_loopback_url, url_host};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;

/// Changes whenever a probe step's request or meaning changes, so an older
/// profile is shown as stale (O4).
pub const PROBE_VERSION: u32 = 2;

/// The value the model is asked to echo. Fixed so a reply that carries it
/// proves the model read the probe's own prompt; it carries nothing else.
pub const PROBE_TOKEN: &str = "PROBE_TOKEN_9F31A";

const CONNECT_PROMPT: &str = "Reply with the single word READY.";
const REPLAY_PROMPT: &str =
    "The tool call returned a value. Reply with that value and nothing else.";
const PARALLEL_PROMPT: &str =
    "Call the probe_echo tool twice: once with value \"one\", once with value \"two\".";
const REASONING_PROMPT: &str = "Reply with the single word READY.";

/// The tool step's prompt, built from the token so the two cannot drift apart.
fn tool_prompt() -> String {
    format!("Call the probe_echo tool once with value \"{PROBE_TOKEN}\", then stop.")
}

/// Every answer is small: one word, or one or two tool calls. A model that
/// thinks first spends the same ceiling on thinking, so it is far above the
/// answer: with 64, `deepseek-v4-pro` never finished a tool call. Only what is
/// written is billed.
const MAX_TOKENS: u32 = 1024;
/// The image question without its image: only its prompt tokens are read.
const CALIBRATION_MAX_TOKENS: u32 = 64;
const CUT_OFF_REASON: &str = "the answer was cut off before it was complete";

/// The image the image step sends: two solid halves, made for this purpose.
/// It is the only image the probe can send, so the step carries nothing of
/// the user's (spec 54 §5.2).
pub const PROBE_IMAGE: &[u8] = include_bytes!("../assets/probe_image.png");
pub const PROBE_IMAGE_HASH: &str =
    "d94715c96fd0a74d2bb0ccdf2790ebe45a55e6b40c889e93119e2d1e6059c0d2";
pub const PROBE_IMAGE_WIDTH: u32 = 256;
pub const PROBE_IMAGE_HEIGHT: u32 = 256;
/// Left half, then right half. Not red and blue, which is what a model that
/// was never shown the image would most likely guess.
pub const PROBE_IMAGE_COLOURS: [&str; 2] = ["yellow", "green"];
/// It says what to answer without a picture: `deepseek-v4-pro`, whose provider
/// drops the picture, otherwise thinks past any ceiling about what it is shown.
const IMAGE_PROMPT: &str = "This image has two halves, each one solid colour. Name the colour of \
     the left half, then the colour of the right half. Reply with only the two colour words, or \
     with only the word NONE if you see no image.";
const IMAGE_NOT_SEEN_REASON: &str = "the image was not seen";
/// The colour words an answer is searched for, so a list of guesses that
/// happens to contain the right two is not taken for an answer.
const COLOUR_WORDS: [&str; 14] = [
    "red", "orange", "yellow", "green", "blue", "purple", "violet", "pink", "magenta", "cyan",
    "brown", "black", "white", "gray",
];

const PROBE_TOOL_NAME: &str = "probe_echo";
const TEXTUAL_TOOL_CALL_REASON: &str = "answered with a textual tool call";

/// Which endpoint supplied the figures recorded in [`PublishedLimits::source`].
const OPENROUTER_LIMITS_SOURCE: &str = "openrouter /api/v1/models";
const OLLAMA_LIMITS_SOURCE: &str = "ollama /api/show";

/// The marker the Ollama over-length prompt starts with. If the model can see
/// the start of its context it can repeat this; if it was truncated it cannot.
pub const OLLAMA_TRUNCATION_MARKER: &str = "PROBE_TRUNCATION_MARKER_7C4B";

/// Ollama's documented default context window, used when `/api/show` reports
/// no `num_ctx`. Newer builds may choose a larger default from available VRAM;
/// testing just above the documented figure is a lower bound, so a check that
/// finds no truncation is still safe.
pub const OLLAMA_DEFAULT_CONTEXT_WINDOW: u32 = 4096;

/// Bounds the over-length prompt even when a provider reports an absurd
/// `num_ctx`, so a malformed answer cannot make the probe allocate for ever.
const MAX_TRUNCATION_PROMPT_TOKENS: usize = 1_000_000;

/// Filler chosen to be ordinary prose: one token per few words, so the
/// estimate below is stable across providers.
const TRUNCATION_FILLER: &str =
    "lorem ipsum dolor sit amet consectetur adipiscing elit sed do eiusmod tempor incididunt ";

/// The logical steps, in the order they run.
///
/// One variant per capability, and [`ProbeStep::capability`] maps each to the
/// capability it records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeStep {
    Connect,
    Streaming,
    UsageReporting,
    NativeToolCall,
    ToolResultReplay,
    ParallelToolCalls,
    ReasoningEffort,
    ReasoningContent,
    /// Spec 54's image step. Runs only with [`ProbeOptions::image`], and is
    /// recorded `NotTested` otherwise.
    ImageInput,
}

impl ProbeStep {
    /// Every step, in the order a surface should show them.
    pub const ALL: [ProbeStep; 9] = [
        ProbeStep::Connect,
        ProbeStep::Streaming,
        ProbeStep::UsageReporting,
        ProbeStep::NativeToolCall,
        ProbeStep::ToolResultReplay,
        ProbeStep::ParallelToolCalls,
        ProbeStep::ReasoningEffort,
        ProbeStep::ReasoningContent,
        ProbeStep::ImageInput,
    ];

    pub fn capability(self) -> Capability {
        match self {
            Self::Connect => Capability::Connect,
            Self::Streaming => Capability::Streaming,
            Self::UsageReporting => Capability::UsageReporting,
            Self::NativeToolCall => Capability::NativeToolCall,
            Self::ToolResultReplay => Capability::ToolResultReplay,
            Self::ParallelToolCalls => Capability::ParallelToolCalls,
            Self::ReasoningEffort => Capability::ReasoningEffort,
            Self::ReasoningContent => Capability::ReasoningContent,
            Self::ImageInput => Capability::ImageInput,
        }
    }
}

/// What a probe run does beyond the steps every run takes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProbeOptions {
    /// Send the synthetic [`PROBE_IMAGE`] and check that the model saw it. Off
    /// by default: most models take no images, and the step costs up to two
    /// more requests.
    pub image: bool,
}

/// [`probe_with_options`] with the default options: no image step.
pub fn probe<T: ModelTransport>(
    provider: &str,
    model: &str,
    base_url: &str,
    transport: &mut T,
    config: &Config,
) -> ModelCapabilityProfile {
    probe_with_options(
        provider,
        model,
        base_url,
        transport,
        config,
        ProbeOptions::default(),
    )
}

/// Probes one provider and model and returns the profile to store.
///
/// It also reads the limits the provider publishes — `GET /api/v1/models` for
/// OpenRouter and `POST /api/show` for Ollama — and, on a loopback Ollama
/// endpoint only, sends one over-length request to establish whether the model
/// silently truncates (proposal §5.4–5.5). Neither read carries repository
/// content.
///
/// `config` is not read: an observation must never be shaped by the
/// declaration it is meant to check, and with no stored profile every
/// consumer's request body stays byte-identical (spec 117 requirement 5 and
/// the "no profile, no change" rule). It remains the shared entry point the
/// three callers use (D1) and the place later steps can reach the data
/// directory.
pub fn probe_with_options<T: ModelTransport>(
    provider: &str,
    model: &str,
    base_url: &str,
    transport: &mut T,
    config: &Config,
    options: ProbeOptions,
) -> ModelCapabilityProfile {
    let _ = config;

    let scanner = SecretScanner::default();
    // Metadata is a read of what the provider publishes, not a completion: it
    // runs before the steps and is never shaped by their results.
    let mut metadata = fetch_limits(provider, model, base_url, transport);
    let mut results: BTreeMap<Capability, Observation> = ProbeStep::ALL
        .iter()
        .map(|step| (step.capability(), Observation::NotTested))
        .collect();

    let captured = CapturedResponse::default();
    let mut adapter = OpenAICompatibleAdapter::with_provider(
        provider,
        model,
        ProbeTransport {
            inner: transport,
            captured: captured.clone(),
        },
    )
    .with_image_source(EmbeddedProbeImage);

    // Connect, Streaming and Usage share one streamed one-word call. A 401/403
    // is the one failure that stops the run: nothing after it can succeed with
    // the same credential.
    let connect_request = request(
        provider,
        model,
        vec![ModelMessage::user(CONNECT_PROMPT)],
        None,
        true,
    );
    match run_step(&mut adapter, &connect_request) {
        Ok(run) => {
            results.insert(Capability::Connect, Observation::Observed);

            let answer = captured.text();
            results.insert(
                Capability::Streaming,
                if answer.contains("data:") {
                    Observation::Observed
                } else {
                    Observation::unsupported(
                        "the provider answered a stream request without streamed chunks",
                        &scanner,
                    )
                },
            );
            results.insert(
                Capability::UsageReporting,
                usage_observation(&run, &scanner),
            );
        }
        Err(error) => {
            let authentication_failed = matches!(
                &error,
                ClientError::Provider(ProviderRefusal::AuthFailed, _)
            );
            let reason = if authentication_failed {
                "authentication failed".to_string()
            } else {
                error.to_string()
            };
            results.insert(
                Capability::Connect,
                Observation::unsupported(reason, &scanner),
            );
            if authentication_failed {
                return finish(provider, model, base_url, results, metadata.limits);
            }
        }
    }

    // Native tool call. A call recovered from text is not a native one (D4):
    // recovery is a rescue, and the user is warned as for any other
    // unsupported result. The recovered call is not replayed either.
    let mut native: Option<(ModelRun, ToolCall)> = None;
    let tool_request = request(
        provider,
        model,
        vec![ModelMessage::user(tool_prompt())],
        Some(vec![probe_tool()]),
        false,
    );
    captured.clear();
    let native_observation = match run_step(&mut adapter, &tool_request) {
        Ok(run) => {
            let call = if run.tool_call_markup_recovered {
                None
            } else {
                run.tool_calls
                    .iter()
                    .find(|call| call.name == PROBE_TOOL_NAME)
                    .cloned()
            };
            let observation = if run.tool_call_markup_recovered {
                Observation::unsupported(TEXTUAL_TOOL_CALL_REASON, &scanner)
            } else if call
                .as_ref()
                .is_some_and(|call| call.arguments_json.contains(PROBE_TOKEN))
            {
                Observation::Observed
            } else if run.truncated {
                Observation::inconclusive(CUT_OFF_REASON, &scanner)
            } else if call.is_some() {
                Observation::inconclusive("the tool call did not carry the probe token", &scanner)
            } else if run.tool_calls.is_empty() {
                Observation::unsupported("the provider did not make a tool call", &scanner)
            } else {
                Observation::inconclusive("the tool call did not name probe_echo", &scanner)
            };
            // Half a call cannot be replayed: its arguments are not JSON.
            if let Some(call) = call
                && !run.truncated
            {
                native = Some((run, call));
            }
            observation
        }
        Err(error) => step_failure(&error, &captured, &scanner),
    };
    results.insert(Capability::NativeToolCall, native_observation);

    // Tool-result replay, and the reasoning-content check that depends on it.
    if let Some((run, call)) = native.take() {
        let replay_request = request(
            provider,
            model,
            vec![
                ModelMessage::user(tool_prompt()),
                ModelMessage::assistant_with_tool_calls(
                    run.content.clone(),
                    vec![call.clone()],
                    run.reasoning_content.clone(),
                ),
                ModelMessage::tool(call.id.clone(), PROBE_TOKEN),
                ModelMessage::user(REPLAY_PROMPT),
            ],
            None,
            false,
        );
        captured.clear();
        let replay = run_step(&mut adapter, &replay_request);
        let replay_cut_off = response_was_truncated(&captured.text());
        match &replay {
            Ok(replay) => {
                results.insert(
                    Capability::ToolResultReplay,
                    if replay.content.contains(PROBE_TOKEN) {
                        Observation::Observed
                    } else if replay_cut_off {
                        Observation::inconclusive(CUT_OFF_REASON, &scanner)
                    } else {
                        Observation::unsupported(
                            "the provider accepted the replay but did not repeat the probe token",
                            &scanner,
                        )
                    },
                );
            }
            Err(error) => {
                results.insert(
                    Capability::ToolResultReplay,
                    step_failure(error, &captured, &scanner),
                );
            }
        }

        results.insert(
            Capability::ReasoningContent,
            match (&run.reasoning_content, &replay) {
                // A response with no reasoning proves nothing about whether
                // the model can reason; it just did not this time.
                (None, _) => {
                    Observation::inconclusive("the response carried no reasoning content", &scanner)
                }
                (Some(_), Ok(_)) => Observation::Observed,
                // Cut off means it answered, so it accepted the reasoning.
                (Some(_), Err(_)) if replay_cut_off => Observation::Observed,
                (Some(_), Err(error)) => Observation::unsupported(
                    format!("the replay carrying reasoning was rejected: {error}"),
                    &scanner,
                ),
            },
        );
    }

    // Parallel tool calls. One call when two were asked for proves nothing, so
    // it is never recorded as a failure (proposal §5.1).
    let parallel_request = request(
        provider,
        model,
        vec![ModelMessage::user(PARALLEL_PROMPT)],
        Some(vec![probe_tool()]),
        false,
    );
    captured.clear();
    let parallel_observation = match run_step(&mut adapter, &parallel_request) {
        Ok(run) if run.tool_call_markup_recovered => {
            Observation::unsupported(TEXTUAL_TOOL_CALL_REASON, &scanner)
        }
        Ok(run) => {
            let calls = run
                .tool_calls
                .iter()
                .filter(|call| call.name == PROBE_TOOL_NAME)
                .count();
            match calls {
                0 | 1 if run.truncated => Observation::inconclusive(CUT_OFF_REASON, &scanner),
                0 if run.tool_calls.is_empty() => {
                    Observation::unsupported("the provider did not make a tool call", &scanner)
                }
                0 => Observation::inconclusive("the tool calls did not name probe_echo", &scanner),
                1 => Observation::inconclusive(
                    "the provider made one tool call when two were asked for",
                    &scanner,
                ),
                _ => Observation::Observed,
            }
        }
        Err(error) => step_failure(&error, &captured, &scanner),
    };
    results.insert(Capability::ParallelToolCalls, parallel_observation);

    // Reasoning effort. The cheapest level the provider table offers; a
    // provider the table does not name is left untested rather than guessed.
    if let Some(level) = supported_reasoning_levels(provider).first().copied() {
        let mut effort_request = request(
            provider,
            model,
            vec![ModelMessage::user(REASONING_PROMPT)],
            None,
            false,
        );
        effort_request.reasoning_level = Some(level.to_string());
        let observation = match run_step(&mut adapter, &effort_request) {
            Ok(_) => Observation::Observed,
            Err(error) => {
                let message = error.to_string();
                let lowered = message.to_lowercase();
                if lowered.contains("reasoning_effort")
                    || lowered.contains("reasoning effort")
                    || lowered.contains("\"reasoning\"")
                {
                    Observation::unsupported(
                        format!("the provider rejected the reasoning effort field: {message}"),
                        &scanner,
                    )
                } else {
                    // A failure that does not name the field could be
                    // transient; it is no evidence that effort is rejected.
                    Observation::inconclusive(message, &scanner)
                }
            }
        };
        results.insert(Capability::ReasoningEffort, observation);
    }

    let mut image_calibration = None;
    if options.image {
        let (observation, calibration) =
            check_image_input(&mut adapter, &captured, provider, model, &scanner);
        results.insert(Capability::ImageInput, observation);
        image_calibration = calibration;
    }

    // The one behavioural limit check (spec 117 §5.5, D6). Ollama applies the
    // model's `num_ctx` and may truncate an over-length prompt silently; on a
    // loopback endpoint the request is free, so it is worth establishing
    // rather than assuming. It never runs against a remote URL, where an
    // over-length request would be billed.
    if metadata.ollama_answered && is_loopback_url(base_url) {
        let limit = metadata
            .ollama_num_ctx
            .unwrap_or(OLLAMA_DEFAULT_CONTEXT_WINDOW);
        metadata.limits.truncation = Some(check_ollama_truncation(
            &mut adapter,
            provider,
            model,
            limit,
            &scanner,
        ));
    }

    ModelCapabilityProfile {
        image_calibration,
        ..finish(provider, model, base_url, results, metadata.limits)
    }
}

/// A provider test the user asked for: [`probe_with_options`] plus its one
/// `provider_probe_run` audit event (spec 117 requirement 7).
///
/// The event holds states only. A reason is a provider's own text, and the
/// base URL may carry credentials, so neither is recorded.
pub fn run_provider_test<T: ModelTransport>(
    provider: &str,
    model: &str,
    base_url: &str,
    transport: &mut T,
    config: &Config,
    audit_log: &AuditLog,
    options: ProbeOptions,
) -> Result<ModelCapabilityProfile> {
    let profile = probe_with_options(provider, model, base_url, transport, config, options);
    let mut fields = vec![
        ("actor", "user".to_string()),
        ("provider", profile.provider.clone()),
        ("model", profile.model.clone()),
        (
            "baseUrlHost",
            url_host(&profile.base_url).unwrap_or_default().to_string(),
        ),
        ("probeVersion", profile.probe_version.to_string()),
    ];
    for capability in Capability::ALL {
        fields.push((
            capability.as_str(),
            profile.observation(capability).as_str().to_string(),
        ));
    }
    audit_log.record("provider_probe_run", &fields)?;
    Ok(profile)
}

/// Saves a test's result, replacing the earlier one for the same provider,
/// model and base URL. Returns `false`, saving nothing, when the test never
/// connected: being offline or using a wrong key says nothing about the model,
/// and the failures that follow would replace what an earlier test found.
///
/// The file is read again under a lock, because the app and the CLI may each
/// have finished a test since this process loaded its configuration.
pub fn store_provider_test(data_dir: &Path, profile: &ModelCapabilityProfile) -> Result<bool> {
    if *profile.observation(Capability::Connect) != Observation::Observed {
        return Ok(false);
    }
    let _lock = CrossProcessLock::acquire(&CapabilityStore::path(data_dir).with_extension("lock"))?;
    // An unreadable file is replaced: rerunning the test is how it is
    // repaired. `save` still refuses one written by a newer Damaian.
    let mut store = CapabilityStore::load(data_dir).unwrap_or_default();
    store.upsert(profile.clone());
    store.save(data_dir)?;
    Ok(true)
}

/// Serves [`PROBE_IMAGE`] and nothing else.
struct EmbeddedProbeImage;

impl ImageSource for EmbeddedProbeImage {
    fn image_bytes(&self, image: &ImageRef) -> std::result::Result<Vec<u8>, ImageError> {
        if image.hash == PROBE_IMAGE_HASH {
            Ok(PROBE_IMAGE.to_vec())
        } else {
            Err(ImageError::NotFound {
                hash: image.hash.clone(),
            })
        }
    }
}

/// Asks about [`PROBE_IMAGE`], and when the model saw it, asks the same
/// question without it to learn what the image cost.
///
/// `Unsupported` outranks the user's own `supports_image_input = true`, so it
/// is recorded only for what shows images do not work: a rejected request, or
/// a finished answer that does not describe the image. A rate limit, an
/// exhausted balance, a broken connection or an answer cut off by its token
/// ceiling is `Inconclusive`.
fn check_image_input<T: ModelTransport>(
    adapter: &mut OpenAICompatibleAdapter<ProbeTransport<'_, T>>,
    captured: &CapturedResponse,
    provider: &str,
    model: &str,
    scanner: &SecretScanner,
) -> (Observation, Option<ImageCalibration>) {
    let image = ImageRef {
        hash: PROBE_IMAGE_HASH.to_string(),
        mime_type: "image/png".to_string(),
        width: PROBE_IMAGE_WIDTH,
        height: PROBE_IMAGE_HEIGHT,
        bytes: PROBE_IMAGE.len() as u64,
        provenance: ImageProvenance::AgentCaptured,
    };
    let ask = |message| request(provider, model, vec![message], None, true);

    // Cleared so that a request failing before it is sent cannot be judged by
    // the previous step's response.
    captured.clear();
    let with_image = ask(ModelMessage::user_with_images(IMAGE_PROMPT, vec![image]));
    let run = match run_step(adapter, &with_image) {
        Ok(run) => run,
        Err(error) => {
            let rejected = match &error {
                ClientError::Provider(refusal, _) => {
                    matches!(
                        refusal,
                        ProviderRefusal::BadRequest | ProviderRefusal::Unknown
                    )
                }
                // An error body on a response whose status said nothing.
                _ => extract_error_message(&captured.text()).is_some(),
            };
            let reason = if response_was_truncated(&captured.text()) {
                CUT_OFF_REASON.to_string()
            } else {
                error.to_string()
            };
            let observation = if rejected {
                Observation::unsupported(reason, scanner)
            } else {
                Observation::inconclusive(reason, scanner)
            };
            return (observation, None);
        }
    };
    if !names_the_probe_colours(&run.content) {
        let observation = if run.truncated {
            Observation::inconclusive(CUT_OFF_REASON, scanner)
        } else {
            Observation::unsupported(IMAGE_NOT_SEEN_REASON, scanner)
        };
        return (observation, None);
    }

    let with_image_tokens =
        (run.usage.source == UsageSource::Measured).then_some(run.usage.input_tokens);
    let calibration = with_image_tokens.and_then(|prompt_tokens_with_image| {
        // Only the reported prompt tokens matter, so a small ceiling does, and
        // the figure is read from the response itself: a model that spends the
        // ceiling on thinking answers nothing, which the adapter reports as an
        // error although the usage arrived.
        let mut without_image = ask(ModelMessage::user(IMAGE_PROMPT));
        without_image.max_tokens = Some(CALIBRATION_MAX_TOKENS);
        captured.clear();
        let _ = run_step(adapter, &without_image);
        let without = extract_usage(&captured.text())?;
        Some(ImageCalibration {
            width: PROBE_IMAGE_WIDTH,
            height: PROBE_IMAGE_HEIGHT,
            prompt_tokens_with_image,
            prompt_tokens_without: without.input_tokens,
        })
    });
    (Observation::Observed, calibration)
}

/// What a failed step says about its capability. An answer that spent its
/// whole ceiling on thinking has no content, which the adapter reports as an
/// error; it says nothing about what the model can do.
fn step_failure(
    error: &ClientError,
    captured: &CapturedResponse,
    scanner: &SecretScanner,
) -> Observation {
    if response_was_truncated(&captured.text()) {
        Observation::inconclusive(CUT_OFF_REASON, scanner)
    } else {
        Observation::unsupported(error.to_string(), scanner)
    }
}

/// Whether the colour words in `answer` are exactly the image's two, in order.
fn names_the_probe_colours(answer: &str) -> bool {
    let answer = answer.to_lowercase();
    let mut named: Vec<&str> = Vec::new();
    for word in answer.split(|character: char| !character.is_alphabetic()) {
        if COLOUR_WORDS.contains(&word) && !named.contains(&word) {
            named.push(word);
        }
    }
    named == PROBE_IMAGE_COLOURS
}

fn finish(
    provider: &str,
    model: &str,
    base_url: &str,
    results: BTreeMap<Capability, Observation>,
    limits: PublishedLimits,
) -> ModelCapabilityProfile {
    ModelCapabilityProfile {
        provider: provider.to_string(),
        model: model.to_string(),
        base_url: normalize_base_url(base_url),
        probe_version: PROBE_VERSION,
        probed_at: crate::external_reference::format_utc_timestamp(now_millis() as u64),
        damaian_version: env!("CARGO_PKG_VERSION").to_string(),
        results,
        limits,
        image_calibration: None,
    }
}

/// The limits a provider publishes plus what the Ollama check needs to know.
#[derive(Debug, Default)]
struct MetadataLookup {
    limits: PublishedLimits,
    /// `num_ctx` from Ollama's `parameters`, when the model sets one.
    ollama_num_ctx: Option<u32>,
    /// Whether Ollama's `/api/show` answered at all. Its absence means the
    /// endpoint is not Ollama, so the truncation check cannot run.
    ollama_answered: bool,
}

fn fetch_limits<T: ModelTransport>(
    provider: &str,
    model: &str,
    base_url: &str,
    transport: &mut T,
) -> MetadataLookup {
    if provider == "openrouter" {
        let Some(body) = transport.fetch_metadata(&MetadataRequest::OpenRouterModels) else {
            return MetadataLookup::default();
        };
        return MetadataLookup {
            limits: parse_openrouter_limits(&body, model),
            ..MetadataLookup::default()
        };
    }
    // Ollama serves a base that looks like any other OpenAI-compatible URL, so
    // a loopback endpoint is the reliable signal. A named `ollama` provider is
    // accepted too, for a remote server.
    if provider == "ollama" || is_loopback_url(base_url) {
        let Some(body) = transport.fetch_metadata(&MetadataRequest::OllamaShow {
            model: model.to_string(),
        }) else {
            return MetadataLookup::default();
        };
        let ollama = parse_ollama_show(&body);
        return MetadataLookup {
            limits: ollama.limits,
            ollama_num_ctx: ollama.num_ctx,
            ollama_answered: true,
        };
    }
    MetadataLookup::default()
}

/// The fields of Ollama's `/api/show` the probe reads.
struct OllamaLimits {
    limits: PublishedLimits,
    num_ctx: Option<u32>,
}

/// Parses `GET /api/v1/models` for one model (OpenRouter, proposal §5.4).
///
/// Unknown fields stay `None`; nothing is defaulted to zero, because zero is a
/// fabricated answer rather than an absent one. Public so the ignored live
/// test can check the endpoint without spending money on a completion.
pub fn parse_openrouter_limits(body: &str, model: &str) -> PublishedLimits {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        return PublishedLimits::default();
    };
    let Some(entry) = value
        .get("data")
        .and_then(serde_json::Value::as_array)
        .and_then(|models| {
            models
                .iter()
                .find(|entry| entry.get("id").and_then(serde_json::Value::as_str) == Some(model))
        })
    else {
        return PublishedLimits::default();
    };
    let context_window = entry.get("context_length").and_then(positive_u32);
    let max_output_tokens = entry
        .get("top_provider")
        .and_then(|provider| provider.get("max_completion_tokens"))
        .and_then(positive_u32);
    if context_window.is_none() && max_output_tokens.is_none() {
        return PublishedLimits::default();
    }
    PublishedLimits {
        context_window,
        max_output_tokens,
        source: Some(OPENROUTER_LIMITS_SOURCE.to_string()),
        truncation: None,
    }
}

/// Parses `POST /api/show` (Ollama, proposal §5.4).
fn parse_ollama_show(body: &str) -> OllamaLimits {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        return OllamaLimits {
            limits: PublishedLimits::default(),
            num_ctx: None,
        };
    };
    let context_length = value
        .get("model_info")
        .and_then(serde_json::Value::as_object)
        .and_then(|info| {
            info.iter()
                .find(|(key, _)| key.ends_with(".context_length"))
                .and_then(|(_, value)| positive_u32(value))
        });
    let num_ctx = value
        .get("parameters")
        .and_then(serde_json::Value::as_str)
        .and_then(parse_num_ctx);
    // The runtime window is `num_ctx` when the model sets one; the model's
    // trained maximum is only a fallback for display.
    let context_window = num_ctx.or(context_length);
    let limits = if context_window.is_some() {
        PublishedLimits {
            context_window,
            max_output_tokens: None,
            source: Some(OLLAMA_LIMITS_SOURCE.to_string()),
            truncation: None,
        }
    } else {
        PublishedLimits::default()
    };
    OllamaLimits { limits, num_ctx }
}

fn positive_u32(value: &serde_json::Value) -> Option<u32> {
    value
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
        .filter(|value| *value > 0)
}

/// The `num_ctx` line of Ollama's `parameters` string (`num_ctx 4096`).
fn parse_num_ctx(parameters: &str) -> Option<u32> {
    parameters.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        if fields.next()? != "num_ctx" {
            return None;
        }
        fields.next()?.parse().ok().filter(|value| *value > 0)
    })
}

fn check_ollama_truncation<T: ModelTransport>(
    adapter: &mut OpenAICompatibleAdapter<ProbeTransport<'_, T>>,
    provider: &str,
    model: &str,
    limit: u32,
    scanner: &SecretScanner,
) -> TruncationCheck {
    let (prompt, estimate) = truncation_prompt(limit);
    let mut over_length = request(
        provider,
        model,
        vec![ModelMessage::user(prompt)],
        None,
        false,
    );
    over_length.stream = false;
    match run_step(adapter, &over_length) {
        Ok(run) => {
            // `input_tokens` clamped below the estimate is direct evidence that
            // the provider cut the prompt to its window, even if the marker
            // happened to be repeated from the question itself.
            let clamped = run.usage.source == UsageSource::Measured
                && run.usage.input_tokens >= u64::from(limit)
                && run.usage.input_tokens < estimate as u64;
            let answered = run.content.contains(OLLAMA_TRUNCATION_MARKER);
            if clamped || !answered {
                TruncationCheck::TruncatedSilently { limit }
            } else {
                TruncationCheck::NotTruncated {
                    estimated_tokens: estimate as u64,
                }
            }
        }
        // Reasons pass through [`Reason`], so a provider error body is
        // redacted and truncated like every other probe reason.
        Err(error) => TruncationCheck::Inconclusive {
            reason: Reason::new(error.to_string(), scanner),
        },
    }
}

/// Builds the over-length prompt and its token estimate. The marker is at the
/// start and the question at the end, so a window that cuts either end is
/// visible in the answer.
fn truncation_prompt(limit: u32) -> (String, usize) {
    let target = usize::try_from(limit)
        .unwrap_or(MAX_TRUNCATION_PROMPT_TOKENS)
        .saturating_add(1024)
        .min(MAX_TRUNCATION_PROMPT_TOKENS);
    let mut prompt = format!("{OLLAMA_TRUNCATION_MARKER}\n\n");
    while prompt.len().div_ceil(4) < target {
        prompt.push_str(TRUNCATION_FILLER);
    }
    prompt.push_str("\n\nWhat marker did this message start with? Reply with only that marker.");
    let estimate = prompt.len().div_ceil(4);
    (prompt, estimate)
}

/// The warning to show when a stored profile recorded silent Ollama
/// truncation (requirement 10); `None` when no over-length check ran, it found
/// no truncation, or it was inconclusive (§5.5 shows no warning then).
pub fn ollama_truncation_warning(profile: &ModelCapabilityProfile) -> Option<String> {
    match profile.limits.truncation {
        Some(TruncationCheck::TruncatedSilently { limit }) => Some(format!(
            "Ollama cut an over-length request to {limit} tokens without an error, so a \
             larger context is truncated silently. Raise the model's num_ctx, or lower \
             Damaian's context budget below it."
        )),
        _ => None,
    }
}

fn usage_observation(run: &ModelRun, scanner: &SecretScanner) -> Observation {
    if run.usage_reporting_unsupported {
        Observation::unsupported("the provider rejected the usage request", scanner)
    } else if run.usage.source == UsageSource::Measured {
        Observation::Observed
    } else {
        Observation::unsupported("the provider did not report a usage object", scanner)
    }
}

fn request(
    provider: &str,
    model: &str,
    messages: Vec<ModelMessage>,
    tools: Option<Vec<ToolDefinition>>,
    request_usage: bool,
) -> ModelRequest {
    ModelRequest {
        provider: provider.to_string(),
        model: model.to_string(),
        messages,
        temperature: None,
        reasoning_level: None,
        stream: true,
        tools,
        max_tokens: Some(MAX_TOKENS),
        request_usage,
        emit_cache_breakpoints: false,
        image_token_rule: crate::provider_capabilities::ImageTokenRule::default(),
    }
}

fn probe_tool() -> ToolDefinition {
    ToolDefinition {
        name: PROBE_TOOL_NAME.to_string(),
        description: "Echo a value back unchanged.".to_string(),
        parameters_json:
            r#"{"type":"object","properties":{"value":{"type":"string"}},"required":["value"]}"#
                .to_string(),
    }
}

fn run_step<T: ModelTransport>(
    adapter: &mut OpenAICompatibleAdapter<ProbeTransport<'_, T>>,
    request: &ModelRequest,
) -> Result<ModelRun> {
    adapter.stream_response(
        request,
        &CancelToken::new(),
        &mut |_token| {},
        &mut |_wait| {},
    )
}

/// The body of the most recent transport call, shared with [`ProbeTransport`].
///
/// The adapter does not expose the raw body, and the probe needs it for one
/// thing only: whether the provider answered with SSE chunks. A cell avoids
/// changing the adapter's public surface for a probe.
#[derive(Debug, Clone, Default)]
struct CapturedResponse(Rc<RefCell<String>>);

impl CapturedResponse {
    fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    fn set(&self, raw: &str) {
        *self.0.borrow_mut() = raw.to_string();
    }

    fn text(&self) -> String {
        self.0.borrow().clone()
    }
}

/// A borrowed transport that remembers the last response body.
struct ProbeTransport<'a, T: ModelTransport> {
    inner: &'a mut T,
    captured: CapturedResponse,
}

impl<T: ModelTransport> ModelTransport for ProbeTransport<'_, T> {
    fn send(&mut self, request_body: &str) -> Result<String> {
        self.captured.clear();
        let raw = self.inner.send(request_body)?;
        self.captured.set(&raw);
        Ok(raw)
    }

    fn send_stream(
        &mut self,
        request_body: &str,
        cancel: &CancelToken,
        on_chunk: &mut dyn FnMut(&str),
    ) -> Result<String> {
        self.captured.clear();
        let raw = self.inner.send_stream(request_body, cancel, on_chunk)?;
        self.captured.set(&raw);
        Ok(raw)
    }

    fn last_response_meta(&self) -> ResponseMeta {
        self.inner.last_response_meta()
    }

    fn fetch_metadata(&mut self, request: &MetadataRequest) -> Option<String> {
        self.inner.fetch_metadata(request)
    }
}
