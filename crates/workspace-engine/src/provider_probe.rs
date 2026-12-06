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

use crate::cancel::CancelToken;
use crate::config::Config;
use crate::error::{ClientError, ProviderRefusal, Result};
use crate::hash::now_millis;
use crate::model::{
    ModelAdapter, ModelMessage, ModelRequest, ModelRun, ModelTransport, OpenAICompatibleAdapter,
    ResponseMeta, ToolCall, ToolDefinition, UsageSource, supported_reasoning_levels,
};
use crate::provider_capabilities::{
    Capability, ModelCapabilityProfile, Observation, PublishedLimits, normalize_base_url,
};
use crate::secret_scanner::SecretScanner;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

/// Changes whenever a probe step's request or meaning changes, so an older
/// profile is shown as stale (O4).
pub const PROBE_VERSION: u32 = 1;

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

/// Every step is small: a one-word answer or one or two tool calls.
const MAX_TOKENS: u32 = 64;
const PROBE_TOOL_NAME: &str = "probe_echo";
const TEXTUAL_TOOL_CALL_REASON: &str = "answered with a textual tool call";

/// The logical steps, in the order they run.
///
/// One variant per capability, and [`ProbeStep::capability`] maps each to the
/// capability it records. #54 adds its image step by adding a variant here and
/// a step in [`probe`].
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
}

impl ProbeStep {
    /// Every step, in the order a surface should show them.
    pub const ALL: [ProbeStep; 8] = [
        ProbeStep::Connect,
        ProbeStep::Streaming,
        ProbeStep::UsageReporting,
        ProbeStep::NativeToolCall,
        ProbeStep::ToolResultReplay,
        ProbeStep::ParallelToolCalls,
        ProbeStep::ReasoningEffort,
        ProbeStep::ReasoningContent,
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
        }
    }
}

/// Probes one provider and model and returns the profile to store.
///
/// `config` is not read: an observation must never be shaped by the
/// declaration it is meant to check, and with no stored profile every
/// consumer's request body stays byte-identical (spec 117 requirement 5 and
/// the "no profile, no change" rule). It remains the shared entry point the
/// three callers use (D1) and the place later steps can reach the data
/// directory.
pub fn probe<T: ModelTransport>(
    provider: &str,
    model: &str,
    base_url: &str,
    transport: &mut T,
    config: &Config,
) -> ModelCapabilityProfile {
    let _ = config;

    let scanner = SecretScanner::default();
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
    );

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
                return finish(provider, model, base_url, results);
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
            } else if call.is_some() {
                Observation::inconclusive("the tool call did not carry the probe token", &scanner)
            } else if run.tool_calls.is_empty() {
                Observation::unsupported("the provider did not make a tool call", &scanner)
            } else {
                Observation::inconclusive("the tool call did not name probe_echo", &scanner)
            };
            if let Some(call) = call {
                native = Some((run, call));
            }
            observation
        }
        Err(error) => Observation::unsupported(error.to_string(), &scanner),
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
        let replay = run_step(&mut adapter, &replay_request);
        match &replay {
            Ok(replay) => {
                results.insert(
                    Capability::ToolResultReplay,
                    if replay.content.contains(PROBE_TOKEN) {
                        Observation::Observed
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
                    Observation::unsupported(error.to_string(), &scanner),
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
        Err(error) => Observation::unsupported(error.to_string(), &scanner),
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

    finish(provider, model, base_url, results)
}

fn finish(
    provider: &str,
    model: &str,
    base_url: &str,
    results: BTreeMap<Capability, Observation>,
) -> ModelCapabilityProfile {
    ModelCapabilityProfile {
        provider: provider.to_string(),
        model: model.to_string(),
        base_url: normalize_base_url(base_url),
        probe_version: PROBE_VERSION,
        probed_at: crate::external_reference::format_utc_timestamp(now_millis() as u64),
        damaian_version: env!("CARGO_PKG_VERSION").to_string(),
        results,
        limits: PublishedLimits::default(),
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
}
