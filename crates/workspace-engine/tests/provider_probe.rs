//! The provider capability probe, per
//! `docs/specs/117_provider_capability_validation/proposal.md` §5.2.
//!
//! Every test drives [`workspace_engine::MockModelTransport`]; none calls a
//! real provider. The one live test is `#[ignore]`d and names its command.

use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use workspace_engine::model::MetadataRequest;
use workspace_engine::provider_probe::{
    OLLAMA_TRUNCATION_MARKER, PROBE_IMAGE, PROBE_IMAGE_COLOURS, PROBE_IMAGE_HASH,
    PROBE_IMAGE_HEIGHT, PROBE_IMAGE_WIDTH, ollama_truncation_warning, parse_openrouter_limits,
};
use workspace_engine::{
    AuditLog, Capability, CapabilityStore, Config, CurlModelTransport, ImageCalibration,
    MockModelTransport, ModelCapabilityProfile, ModelTransport, Observation, PROBE_TOKEN,
    PROBE_VERSION, ProbeOptions, ProbeStep, ProcessRegistry, SecretScanner, TruncationCheck, probe,
    probe_with_options, run_provider_test, store_provider_test,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

const PROVIDER: &str = "openai";
const MODEL: &str = "gpt-4.1";
const BASE_URL: &str = "https://api.example.test";
const OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";
const OLLAMA_BASE_URL: &str = "http://127.0.0.1:11434";
const SENTINEL_KEY: &str = "sk-live-abcdefghijklmnopqrstuvwxyz";

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "damaian-provider-probe-{name}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("temp dir should be created");
    dir
}

fn config() -> Config {
    Config::default()
}

/// An SSE answer, with the spec 19 usage object on a final chunk when asked.
fn sse(content: &str, usage: Option<(u64, u64)>) -> String {
    let mut body = format!(
        "data: {}\n\n",
        json!({"choices":[{"delta":{"role":"assistant","content":content}}]})
    );
    if let Some((input, output)) = usage {
        body.push_str(&format!(
            "data: {}\n\n",
            json!({"choices":[],"usage":{"prompt_tokens":input,"completion_tokens":output}})
        ));
    }
    body.push_str("data: [DONE]\n\n");
    body
}

/// A non-streaming OpenAI-style answer.
fn message(content: &str, tool_calls: Option<Value>, reasoning: Option<&str>) -> String {
    let mut message = json!({"role":"assistant","content":content});
    if let Some(tool_calls) = tool_calls {
        message["tool_calls"] = tool_calls;
    }
    if let Some(reasoning) = reasoning {
        message["reasoning_content"] = json!(reasoning);
    }
    json!({"choices":[{"message":message}]}).to_string()
}

/// A non-streaming answer carrying the provider-reported prompt tokens the
/// Ollama truncation check compares against its estimate.
fn message_with_usage(content: &str, input: u64, output: u64) -> String {
    json!({
        "choices": [{"message": {"role": "assistant", "content": content}}],
        "usage": {"prompt_tokens": input, "completion_tokens": output},
    })
    .to_string()
}

fn tool_call(id: &str, value: &str) -> Value {
    json!({
        "id": id,
        "type": "function",
        "function": {
            "name": "probe_echo",
            "arguments": json!({"value": value}).to_string(),
        },
    })
}

/// DeepSeek's textual separator markup, which the product recovers but which
/// is not native tool calling (D4).
fn textual_tool_call(value: &str) -> String {
    format!(
        "<｜tool▁calls▁begin｜>function<｜tool▁sep｜>probe_echo\n```json\n{}\n```<｜tool▁call▁end｜><｜tool▁calls▁end｜>",
        json!({"value": value})
    )
}

fn full_sequence() -> Vec<String> {
    vec![
        sse("READY", Some((12, 1))),
        message(
            "",
            Some(json!([tool_call("call_1", PROBE_TOKEN)])),
            Some("thinking about the probe token"),
        ),
        message(&format!("The value was {PROBE_TOKEN}."), None, None),
        message(
            "",
            Some(json!([
                tool_call("call_a", "one"),
                tool_call("call_b", "two")
            ])),
            None,
        ),
        message("READY", None, None),
    ]
}

fn assert_observed(profile: &ModelCapabilityProfile, capability: Capability) {
    assert_eq!(
        profile.results.get(&capability),
        Some(&Observation::Observed),
        "{capability:?}: {:?}",
        profile.results.get(&capability)
    );
}

#[test]
fn every_step_is_observed_on_a_fully_capable_provider() {
    let mut transport = MockModelTransport::sequence(full_sequence());
    let profile = probe(PROVIDER, MODEL, BASE_URL, &mut transport, &config());

    assert_eq!(profile.results.len(), Capability::ALL.len());
    for capability in Capability::ALL {
        if capability == Capability::ImageInput {
            // Only `probe_with_options` runs the image step (spec 54 Task 3).
            assert_eq!(
                profile.results.get(&capability),
                Some(&Observation::NotTested)
            );
            continue;
        }
        assert_observed(&profile, capability);
    }
    assert_eq!(profile.image_calibration, None);
    assert_eq!(profile.provider, PROVIDER);
    assert_eq!(profile.model, MODEL);
    assert_eq!(profile.base_url, BASE_URL);
    assert_eq!(profile.probe_version, PROBE_VERSION);
    assert!(profile.probed_at.ends_with('Z'), "{}", profile.probed_at);
    assert!(!profile.damaian_version.is_empty());
    assert_eq!(
        transport.requests.len(),
        5,
        "Connect/Streaming/Usage share one call; one each for the tool, replay, parallel and effort steps"
    );
}

#[test]
fn an_authentication_failure_stops_after_connect() {
    let mut transport = MockModelTransport::sequence_with_status(vec![(
        r#"{"error":{"message":"invalid api key","type":"authentication_error"}}"#.to_string(),
        Some(401),
        None,
    )]);
    let profile = probe(PROVIDER, MODEL, BASE_URL, &mut transport, &config());

    assert_eq!(
        profile.results[&Capability::Connect].reason(),
        Some("authentication failed")
    );
    assert_eq!(transport.requests.len(), 1, "no step runs after a 401");
    for capability in [
        Capability::Streaming,
        Capability::UsageReporting,
        Capability::NativeToolCall,
        Capability::ToolResultReplay,
        Capability::ParallelToolCalls,
        Capability::ReasoningEffort,
        Capability::ReasoningContent,
        Capability::ImageInput,
    ] {
        assert_eq!(
            profile.results.get(&capability),
            Some(&Observation::NotTested),
            "{capability:?}"
        );
    }
}

#[test]
fn a_provider_that_rejects_tools_leaves_the_replay_untested() {
    let responses = vec![
        (sse("READY", Some((12, 1))), None, None),
        (
            r#"{"error":{"message":"tools are not supported by this model","type":"invalid_request_error"}}"#
                .to_string(),
            Some(400),
            None,
        ),
    ];
    let mut transport = MockModelTransport::sequence_with_status(responses);
    let profile = probe(PROVIDER, MODEL, BASE_URL, &mut transport, &config());

    assert_observed(&profile, Capability::Connect);
    assert_observed(&profile, Capability::Streaming);
    assert_observed(&profile, Capability::UsageReporting);
    let reason = profile.results[&Capability::NativeToolCall]
        .reason()
        .expect("a rejected tools request carries the provider's message");
    assert!(reason.contains("tools are not supported"), "{reason}");
    assert_eq!(
        profile.results.get(&Capability::ToolResultReplay),
        Some(&Observation::NotTested),
        "there is no native call to replay"
    );
}

#[test]
fn a_textual_tool_call_is_recorded_unsupported() {
    let responses = vec![
        sse("READY", Some((12, 1))),
        message(&textual_tool_call(PROBE_TOKEN), None, None),
        message(
            "",
            Some(json!([
                tool_call("call_a", "one"),
                tool_call("call_b", "two")
            ])),
            None,
        ),
        message("READY", None, None),
    ];
    let mut transport = MockModelTransport::sequence(responses);
    let profile = probe(PROVIDER, MODEL, BASE_URL, &mut transport, &config());

    assert_eq!(
        profile.results[&Capability::NativeToolCall].reason(),
        Some("answered with a textual tool call")
    );
    assert_eq!(
        profile.results.get(&Capability::ToolResultReplay),
        Some(&Observation::NotTested),
        "a recovered call is not replayed as a native one"
    );
}

#[test]
fn one_tool_call_when_two_were_asked_for_is_inconclusive() {
    let responses = vec![
        sse("READY", Some((12, 1))),
        message("", Some(json!([tool_call("call_1", PROBE_TOKEN)])), None),
        message(&format!("The value was {PROBE_TOKEN}."), None, None),
        message("", Some(json!([tool_call("call_a", "one")])), None),
        message("READY", None, None),
    ];
    let mut transport = MockModelTransport::sequence(responses);
    let profile = probe(PROVIDER, MODEL, BASE_URL, &mut transport, &config());

    match &profile.results[&Capability::ParallelToolCalls] {
        Observation::Inconclusive { reason } => {
            assert!(reason.as_str().contains("one tool call"), "{reason}");
        }
        other => panic!("expected Inconclusive, got {other:?}"),
    }
}

/// A model that thinks first can spend its whole allowance before the tool call
/// is complete, or before it starts one. That says nothing about tools, and
/// "not supported" would show a warning above every prompt.
#[test]
fn a_tool_answer_cut_off_by_its_ceiling_is_inconclusive_and_says_so() {
    let cut_off = |tool_calls: Option<Value>| {
        let mut message = json!({"role": "assistant", "content": "", "reasoning_content": "Hm"});
        if let Some(tool_calls) = tool_calls {
            message["tool_calls"] = tool_calls;
        }
        json!({"choices": [{"message": message, "finish_reason": "length"}]}).to_string()
    };
    let half_a_call = json!([{
        "id": "call_1",
        "type": "function",
        "function": {"name": "probe_echo", "arguments": "{\"value\": \"damaian-probe"},
    }]);
    for first in [cut_off(Some(half_a_call)), cut_off(None)] {
        let mut transport = MockModelTransport::sequence(vec![
            sse("READY", Some((12, 1))),
            first,
            cut_off(Some(json!([tool_call("call_a", "one")]))),
            message("READY", None, None),
        ]);
        let profile = probe(PROVIDER, MODEL, BASE_URL, &mut transport, &config());
        for capability in [Capability::NativeToolCall, Capability::ParallelToolCalls] {
            let Observation::Inconclusive { reason } = &profile.results[&capability] else {
                panic!("{capability:?}: {:?}", profile.results[&capability]);
            };
            assert!(format!("{reason:?}").contains("cut off"), "{reason:?}");
        }
        assert_eq!(
            profile.results[&Capability::ToolResultReplay],
            Observation::NotTested,
            "half a call is not replayed"
        );
    }
}

#[test]
fn a_rejected_reasoning_effort_is_unsupported() {
    let mut responses: Vec<(String, Option<u16>, Option<u64>)> = full_sequence()
        .into_iter()
        .map(|body| (body, None, None))
        .collect();
    responses[4] = (
        r#"{"error":{"message":"Unsupported parameter: 'reasoning_effort' is not supported for this model.","type":"invalid_request_error"}}"#
            .to_string(),
        Some(400),
        None,
    );
    let mut transport = MockModelTransport::sequence_with_status(responses);
    let profile = probe(PROVIDER, MODEL, BASE_URL, &mut transport, &config());

    let reason = profile.results[&Capability::ReasoningEffort]
        .reason()
        .expect("a rejected effort request carries a reason");
    assert!(reason.contains("reasoning_effort"), "{reason}");
    for capability in [
        Capability::Connect,
        Capability::Streaming,
        Capability::UsageReporting,
        Capability::NativeToolCall,
        Capability::ToolResultReplay,
        Capability::ParallelToolCalls,
        Capability::ReasoningContent,
    ] {
        assert_observed(&profile, capability);
    }
}

#[test]
fn reasoning_returned_and_accepted_on_replay_is_observed() {
    let mut transport = MockModelTransport::sequence(full_sequence());
    let profile = probe(PROVIDER, MODEL, BASE_URL, &mut transport, &config());

    assert_observed(&profile, Capability::ReasoningContent);
    assert!(
        transport.requests[2].contains("\"reasoning_content\":\"thinking about the probe token\""),
        "the replay carries the reasoning back: {}",
        transport.requests[2]
    );
}

#[test]
fn every_step_maps_to_one_capability_and_all_are_covered() {
    let mapped: Vec<Capability> = ProbeStep::ALL
        .iter()
        .map(|step| step.capability())
        .collect();
    assert_eq!(mapped, Capability::ALL.to_vec());
}

#[test]
fn the_probe_sends_no_repository_content_and_its_bodies_are_fixed() {
    let fixture = temp_dir("no-repository-content");
    let sentinel = "REPOSITORY_SENTINEL_5c2e";
    fs::write(
        fixture.join("README.md"),
        format!("secret project note: {sentinel}"),
    )
    .expect("write the fixture file");

    let fixture_config = Config {
        data_dir: fixture.clone(),
        ..Config::default()
    };
    let mut with_repository = MockModelTransport::sequence(full_sequence());
    let first = probe(
        PROVIDER,
        MODEL,
        BASE_URL,
        &mut with_repository,
        &fixture_config,
    );

    let mut without_repository = MockModelTransport::sequence(full_sequence());
    let second = probe(
        PROVIDER,
        MODEL,
        BASE_URL,
        &mut without_repository,
        &config(),
    );

    assert_eq!(
        with_repository.requests, without_repository.requests,
        "the same fixed bodies regardless of what is on disk"
    );
    assert_eq!(with_repository.requests.len(), 5);
    for body in &with_repository.requests {
        assert!(!body.contains(sentinel), "{body}");
    }
    assert_eq!(first.results, second.results);
    let _ = fs::remove_dir_all(fixture);
}

#[test]
fn a_sentinel_key_never_reaches_the_profile_or_a_reason() {
    let mut transport = MockModelTransport::new("");
    // Every send fails with a message that contains the credential. There is
    // no retry keyword here, so each step fails once rather than sleeping.
    transport.fail_before_success = u32::MAX;
    transport.failure_message = format!("provider echoed authorization: Bearer {SENTINEL_KEY}");

    let profile = probe(PROVIDER, MODEL, BASE_URL, &mut transport, &config());

    let serialised = serde_json::to_string(&profile).expect("the profile serialises");
    assert!(!serialised.contains(SENTINEL_KEY), "{serialised}");
    for reason in profile.results.values().filter_map(Observation::reason) {
        assert!(!reason.contains(SENTINEL_KEY), "{reason}");
    }
    assert!(serialised.contains("REDACTED"), "{serialised}");
}

#[test]
fn openrouter_publishes_limits_for_the_requested_model() {
    let mut transport = MockModelTransport::sequence(full_sequence());
    transport.metadata_response = Some(
        json!({
            "data": [
                {"id": "someone-else/model", "context_length": 4096},
                {
                    "id": MODEL,
                    "context_length": 1_047_576,
                    "top_provider": {"max_completion_tokens": 32_768},
                },
            ],
        })
        .to_string(),
    );

    let profile = probe(
        "openrouter",
        MODEL,
        OPENROUTER_BASE_URL,
        &mut transport,
        &config(),
    );

    assert_eq!(profile.limits.context_window, Some(1_047_576));
    assert_eq!(profile.limits.max_output_tokens, Some(32_768));
    assert_eq!(
        profile.limits.source.as_deref(),
        Some("openrouter /api/v1/models")
    );
    assert_eq!(
        transport.metadata_requests,
        vec![MetadataRequest::OpenRouterModels]
    );
    assert_eq!(
        transport.requests.len(),
        5,
        "reading metadata is not a completion step"
    );
}

#[test]
fn an_unparsable_metadata_body_leaves_limits_unknown() {
    let mut transport = MockModelTransport::sequence(full_sequence());
    transport.metadata_response = Some("<html>not the models endpoint</html>".to_string());

    let profile = probe(
        "openrouter",
        MODEL,
        OPENROUTER_BASE_URL,
        &mut transport,
        &config(),
    );

    assert_eq!(profile.limits.context_window, None);
    assert_eq!(profile.limits.max_output_tokens, None);
    assert_eq!(profile.limits.source, None);
}

#[test]
fn ollama_limits_come_from_model_info_and_parameters() {
    let mut responses = full_sequence();
    responses.push(message(
        &format!("The marker was {OLLAMA_TRUNCATION_MARKER}."),
        None,
        None,
    ));
    let mut transport = MockModelTransport::sequence(responses);
    transport.metadata_response = Some(
        json!({
            "model_info": {
                "general.architecture": "llama",
                "llama.context_length": 131_072,
            },
            "parameters": "num_ctx 8192\nstop \"<|eot_id|>\"",
        })
        .to_string(),
    );

    let profile = probe(
        "openai-compatible",
        MODEL,
        OLLAMA_BASE_URL,
        &mut transport,
        &config(),
    );

    assert_eq!(
        profile.limits.context_window,
        Some(8192),
        "num_ctx is the runtime window; model_info is the trained maximum"
    );
    assert_eq!(profile.limits.max_output_tokens, None);
    assert_eq!(profile.limits.source.as_deref(), Some("ollama /api/show"));
    assert!(
        matches!(
            profile.limits.truncation,
            Some(TruncationCheck::NotTruncated { .. })
        ),
        "{:?}",
        profile.limits.truncation
    );
    assert!(ollama_truncation_warning(&profile).is_none());
    assert_eq!(
        transport.metadata_requests,
        vec![MetadataRequest::OllamaShow {
            model: MODEL.to_string(),
        }]
    );
    assert_eq!(
        transport.requests.len(),
        6,
        "five steps plus the loopback over-length request"
    );
}

#[test]
fn a_non_loopback_remote_provider_asks_for_no_metadata() {
    let mut transport = MockModelTransport::sequence(full_sequence());
    transport.metadata_response = Some(json!({"data": []}).to_string());

    let profile = probe(PROVIDER, MODEL, BASE_URL, &mut transport, &config());

    assert!(
        transport.metadata_requests.is_empty(),
        "a remote OpenAI-style endpoint publishes no limits"
    );
    assert_eq!(transport.requests.len(), 5);
    assert_eq!(profile.limits.context_window, None);
    assert_eq!(profile.limits.source, None);
}

#[test]
fn the_truncation_check_never_runs_against_a_non_loopback_url() {
    // Ollama's `/api/show` is still worth reading for a remote server, but an
    // over-length request there would be billed and is not sent.
    let mut transport = MockModelTransport::sequence(full_sequence());
    transport.metadata_response = Some(json!({"parameters": "num_ctx 4096"}).to_string());

    let profile = probe(
        "ollama",
        "llama3.2",
        "https://ollama.example.test",
        &mut transport,
        &config(),
    );

    assert_eq!(
        transport.requests.len(),
        4,
        "no over-length request; the effort step is skipped because the provider table has no levels for `ollama`"
    );
    assert_eq!(profile.limits.context_window, Some(4096));
    assert_eq!(
        profile.limits.source.as_deref(),
        Some("ollama /api/show"),
        "limits only"
    );
    assert_eq!(
        profile.limits.truncation, None,
        "no truncation result is recorded"
    );
    assert_eq!(
        transport.metadata_requests,
        vec![MetadataRequest::OllamaShow {
            model: "llama3.2".to_string(),
        }]
    );
}

#[test]
fn a_loopback_endpoint_whose_show_did_not_answer_is_not_truncation_checked() {
    let mut transport = MockModelTransport::sequence(full_sequence());

    let profile = probe(
        "openai-compatible",
        MODEL,
        OLLAMA_BASE_URL,
        &mut transport,
        &config(),
    );

    assert_eq!(
        transport.metadata_requests,
        vec![MetadataRequest::OllamaShow {
            model: MODEL.to_string(),
        }],
        "the endpoint was asked once, but did not answer"
    );
    assert_eq!(
        transport.requests.len(),
        5,
        "no over-length request without an /api/show answer"
    );
    assert_eq!(profile.limits.context_window, None);
    assert_eq!(profile.limits.source, None);
}

/// §5.5: a provider that errors on the over-length request rather than
/// truncating it records that, and no truncation warning is shown.
#[test]
fn an_over_length_request_that_errors_is_inconclusive_and_warns_nothing() {
    let mut responses: Vec<(String, Option<u16>, Option<u64>)> = full_sequence()
        .into_iter()
        .map(|body| (body, None, None))
        .collect();
    responses.push((
        r#"{"error":{"message":"the input length exceeds the context length","type":"invalid_request_error"}}"#
            .to_string(),
        Some(400),
        None,
    ));
    let mut transport = MockModelTransport::sequence_with_status(responses);
    transport.metadata_response = Some(json!({"parameters": "num_ctx 4096"}).to_string());

    let profile = probe(
        "openai-compatible",
        MODEL,
        OLLAMA_BASE_URL,
        &mut transport,
        &config(),
    );

    match &profile.limits.truncation {
        Some(TruncationCheck::Inconclusive { reason }) => {
            assert!(reason.as_str().contains("context length"), "{reason}");
        }
        other => panic!("expected an inconclusive check, got {other:?}"),
    }
    assert!(ollama_truncation_warning(&profile).is_none());
}

#[test]
fn a_clamped_prompt_token_count_is_reported_as_truncation() {
    let mut responses = full_sequence();
    responses.push(message_with_usage(
        "I cannot see the beginning of this conversation.",
        4096,
        12,
    ));
    let mut transport = MockModelTransport::sequence(responses);
    transport.metadata_response = Some(json!({"parameters": "num_ctx 4096"}).to_string());

    let profile = probe(
        "openai-compatible",
        MODEL,
        OLLAMA_BASE_URL,
        &mut transport,
        &config(),
    );

    assert_eq!(
        profile.limits.truncation,
        Some(TruncationCheck::TruncatedSilently { limit: 4096 })
    );
    let warning = ollama_truncation_warning(&profile).expect("a warning is available");
    assert!(warning.contains("4096"), "{warning}");
}

/// Runs the Ollama limits and truncation check against a local server. Manual
/// only: it needs a running Ollama and a pulled model, and it sends one
/// over-length request that is free on loopback.
///
/// ```text
/// ollama pull llama3.2:1b
/// DAMAIAN_PROBE_MODEL=llama3.2:1b \
/// DAMAIAN_PROBE_BASE_URL=http://127.0.0.1:11434 \
/// DAMAIAN_DATA_DIR=/tmp/damaian-probe-ollama \
/// cargo test -p workspace-engine --test provider_probe \
///   ollama_truncation_check_runs_against_a_local_ollama -- --ignored --nocapture
/// ```
///
/// Expected: the printed profile's `limits.contextWindow` is the model's
/// `num_ctx` (or its `model_info` context length), and `limits.truncation`
/// records `notTruncated`, `truncatedSilently` with the limit, or
/// `inconclusive` with the provider's error. No key is needed. Only the
/// temporary data directory is written.
#[test]
#[ignore = "needs a local Ollama with a pulled model; see the doc comment for the command"]
fn ollama_truncation_check_runs_against_a_local_ollama() {
    let model = std::env::var("DAMAIAN_PROBE_MODEL")
        .expect("set DAMAIAN_PROBE_MODEL to a model you have pulled, for example llama3.2:1b");
    let base_url = std::env::var("DAMAIAN_PROBE_BASE_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:11434".to_string());

    let custom_data_dir = std::env::var_os("DAMAIAN_DATA_DIR").is_some();
    let data_dir = std::env::var_os("DAMAIAN_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::temp_dir().join(format!("damaian-probe-ollama-{}", std::process::id()))
        });
    fs::create_dir_all(&data_dir).expect("create the temporary data directory");

    let config = Config {
        data_dir: data_dir.clone(),
        ..Config::default()
    };
    let mut transport = CurlModelTransport::new(
        &base_url,
        "",
        ProcessRegistry::open(&data_dir).expect("open the process registry"),
        &data_dir,
    );
    let profile = probe(
        "openai-compatible",
        &model,
        &base_url,
        &mut transport,
        &config,
    );

    println!(
        "{}",
        serde_json::to_string_pretty(&profile).expect("the profile serialises")
    );
    let source = profile
        .limits
        .source
        .as_deref()
        .expect("Ollama's /api/show should answer");
    assert!(source.starts_with("ollama /api/show"), "{source}");
    if !custom_data_dir {
        let _ = fs::remove_dir_all(data_dir);
    }
}

/// Reads OpenRouter's published model limits. Manual only because it needs a
/// key and the network; it sends no completion and spends nothing.
///
/// ```text
/// OPENROUTER_API_KEY=... \
/// DAMAIAN_PROBE_MODEL=anthropic/claude-sonnet-4.5 \
/// DAMAIAN_DATA_DIR=/tmp/damaian-openrouter-models \
/// cargo test -p workspace-engine --test provider_probe \
///   openrouter_publishes_limits_from_its_models_endpoint -- --ignored --nocapture
/// ```
///
/// Expected: a printed `contextWindow` and `maxOutputTokens` for the named
/// model, and `source` "openrouter /api/v1/models". Only the temporary data
/// directory is written.
#[test]
#[ignore = "reads OpenRouter's models endpoint with a real key; see the doc comment for the command"]
fn openrouter_publishes_limits_from_its_models_endpoint() {
    let key = std::env::var("OPENROUTER_API_KEY")
        .expect("set OPENROUTER_API_KEY for OpenRouter's models endpoint");
    let model = std::env::var("DAMAIAN_PROBE_MODEL")
        .unwrap_or_else(|_| "anthropic/claude-sonnet-4.5".to_string());

    let data_dir = std::env::var_os("DAMAIAN_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::temp_dir().join(format!("damaian-openrouter-models-{}", std::process::id()))
        });
    fs::create_dir_all(&data_dir).expect("create the temporary data directory");

    let mut transport = CurlModelTransport::new(
        OPENROUTER_BASE_URL,
        key,
        ProcessRegistry::open(&data_dir).expect("open the process registry"),
        &data_dir,
    );
    let body = transport
        .fetch_metadata(&MetadataRequest::OpenRouterModels)
        .expect("OpenRouter's models endpoint should answer");
    let limits = parse_openrouter_limits(&body, &model);

    println!("{limits:#?}");
    assert!(
        limits.context_window.is_some(),
        "no published context length for {model}"
    );
    assert_eq!(limits.source.as_deref(), Some("openrouter /api/v1/models"));
}

/// Runs the probe with its image step: the ordinary answers, then `image`.
fn probe_image(
    image: Vec<(String, Option<u16>, Option<u64>)>,
) -> (ModelCapabilityProfile, MockModelTransport) {
    let mut responses: Vec<_> = full_sequence()
        .into_iter()
        .map(|body| (body, None, None))
        .collect();
    responses.extend(image);
    let mut transport = MockModelTransport::sequence_with_status(responses);
    let profile = probe_with_options(
        PROVIDER,
        MODEL,
        BASE_URL,
        &mut transport,
        &config(),
        ProbeOptions { image: true },
    );
    (profile, transport)
}

fn ok(body: String) -> (String, Option<u16>, Option<u64>) {
    (body, None, None)
}

/// The number of `image_url` parts in one request body.
fn image_parts(body: &str) -> usize {
    let body: Value = serde_json::from_str(body).expect("a request body is JSON");
    body["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .filter(|part| part["type"] == "image_url")
        .count()
}

#[test]
fn the_probe_image_is_what_its_constants_say() {
    use sha2::Digest as _;
    assert!(PROBE_IMAGE.len() < 1024, "{} bytes", PROBE_IMAGE.len());
    let hash: String = sha2::Sha256::digest(PROBE_IMAGE)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(hash, PROBE_IMAGE_HASH);

    let image = image::load_from_memory(PROBE_IMAGE)
        .expect("it decodes")
        .to_rgb8();
    assert_eq!(image.dimensions(), (PROBE_IMAGE_WIDTH, PROBE_IMAGE_HEIGHT));
    assert_eq!(PROBE_IMAGE_COLOURS, ["yellow", "green"]);
    for (x, _, pixel) in image.enumerate_pixels() {
        let expected = if x < PROBE_IMAGE_WIDTH / 2 {
            [255, 220, 0]
        } else {
            [0, 128, 0]
        };
        assert_eq!(pixel.0, expected);
    }
}

#[test]
fn the_image_step_does_not_run_unless_asked() {
    let mut plain = MockModelTransport::sequence(full_sequence());
    probe(PROVIDER, MODEL, BASE_URL, &mut plain, &config());
    let mut off = MockModelTransport::sequence(full_sequence());
    let profile = probe_with_options(
        PROVIDER,
        MODEL,
        BASE_URL,
        &mut off,
        &config(),
        ProbeOptions::default(),
    );
    assert_eq!(off.requests, plain.requests);
    assert_eq!(off.requests.len(), 5);
    assert!(off.requests.iter().all(|body| image_parts(body) == 0));
    assert_eq!(
        profile.results[&Capability::ImageInput],
        Observation::NotTested
    );
}

#[test]
fn naming_both_colours_is_observed_and_calibrated() {
    let (profile, transport) = probe_image(vec![
        ok(sse("Yellow, then green.", Some((130, 5)))),
        ok(sse("I see no image.", Some((41, 6)))),
    ]);
    assert_observed(&profile, Capability::ImageInput);
    assert_eq!(
        profile.image_calibration,
        Some(ImageCalibration {
            width: PROBE_IMAGE_WIDTH,
            height: PROBE_IMAGE_HEIGHT,
            prompt_tokens_with_image: 130,
            prompt_tokens_without: 41,
        })
    );
    for capability in Capability::ALL {
        assert_observed(&profile, capability);
    }

    // Exactly the embedded image, once, and the same question without it.
    assert_eq!(transport.requests.len(), 7);
    let counts: Vec<usize> = transport
        .requests
        .iter()
        .map(|body| image_parts(body))
        .collect();
    assert_eq!(counts, [0, 0, 0, 0, 0, 1, 0]);
    let with: Value = serde_json::from_str(&transport.requests[5]).unwrap();
    let without: Value = serde_json::from_str(&transport.requests[6]).unwrap();
    let parts = &with["messages"][0]["content"];
    assert_eq!(parts[0]["text"], without["messages"][0]["content"]);
    let question = parts[0]["text"].as_str().unwrap().to_lowercase();
    for colour in PROBE_IMAGE_COLOURS {
        assert!(!question.contains(colour), "the question gives it away");
    }
    use base64::Engine as _;
    assert_eq!(
        parts[1]["image_url"]["url"].as_str().unwrap(),
        format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(PROBE_IMAGE)
        )
    );
}

#[test]
fn an_answer_without_the_colours_in_order_is_unsupported() {
    for answer in [
        "I cannot see any image.",
        "red, blue",
        "green, yellow",
        "yellow",
        "red, yellow, green, blue",
    ] {
        let (profile, transport) = probe_image(vec![ok(sse(answer, Some((40, 5))))]);
        assert_eq!(
            profile.results[&Capability::ImageInput],
            Observation::unsupported(
                "the image was not seen",
                &workspace_engine::SecretScanner::default()
            ),
            "{answer}"
        );
        assert_eq!(profile.image_calibration, None);
        assert_eq!(transport.requests.len(), 6, "nothing left to calibrate");
    }
}

#[test]
fn a_rejected_image_is_unsupported_with_a_redacted_reason() {
    let body = json!({"error": {"message":
        format!("unknown variant `image_url` for key {SENTINEL_KEY} {}", "x".repeat(2_000))}})
    .to_string();
    for status in [Some(400), None] {
        let (profile, _) = probe_image(vec![(body.clone(), status, None)]);
        let observation = &profile.results[&Capability::ImageInput];
        assert!(
            matches!(observation, Observation::Unsupported { .. }),
            "{status:?}: {observation:?}"
        );
        let reason = observation.reason().unwrap();
        assert!(reason.contains("image_url"), "{reason}");
        assert!(!reason.contains(SENTINEL_KEY), "{reason}");
        assert!(reason.chars().count() <= 300);
        assert_observed(&profile, Capability::NativeToolCall);
    }
}

/// None of these says anything about images, and `Unsupported` would override
/// the user's own `supports_image_input = true`.
#[test]
fn a_failure_that_is_not_about_the_image_is_inconclusive() {
    let error = |message: &str| json!({"error": {"message": message}}).to_string();
    let truncated = json!({"choices": [{
        "message": {"role": "assistant", "content": "Let me look at the"},
        "finish_reason": "length",
    }]})
    .to_string();
    for (what, response) in [
        ("quota", (error("Insufficient Balance"), Some(402), None)),
        ("cut off", ok(truncated)),
        ("empty", ok(message("", None, None))),
    ] {
        let (profile, _) = probe_image(vec![response]);
        assert!(
            matches!(
                profile.results[&Capability::ImageInput],
                Observation::Inconclusive { .. }
            ),
            "{what}: {:?}",
            profile.results[&Capability::ImageInput]
        );
    }
}

/// Answers the ordinary steps, then the connection fails.
struct DropsImages(MockModelTransport);

impl ModelTransport for DropsImages {
    fn send(&mut self, request_body: &str) -> workspace_engine::error::Result<String> {
        if image_parts(request_body) > 0 {
            return Err(workspace_engine::ClientError::Io(
                "Model provider transport failed: connection reset".to_string(),
            ));
        }
        self.0.send(request_body)
    }
}

#[test]
fn a_transport_failure_on_the_image_step_is_inconclusive() {
    let mut transport = DropsImages(MockModelTransport::sequence(full_sequence()));
    let profile = probe_with_options(
        PROVIDER,
        MODEL,
        BASE_URL,
        &mut transport,
        &config(),
        ProbeOptions { image: true },
    );
    assert!(matches!(
        profile.results[&Capability::ImageInput],
        Observation::Inconclusive { .. }
    ));
}

#[test]
fn a_provider_that_reports_no_usage_is_not_calibrated() {
    let (profile, transport) = probe_image(vec![ok(sse("yellow, green", None))]);
    assert_observed(&profile, Capability::ImageInput);
    assert_eq!(profile.image_calibration, None);
    assert_eq!(transport.requests.len(), 6);
}

/// A model that thinks first can spend its whole allowance on the question
/// without an image and answer nothing. Its prompt tokens still count.
#[test]
fn calibration_does_not_need_an_answer_without_the_image() {
    let thought_only = json!({
        "choices": [{
            "message": {"role": "assistant", "content": "", "reasoning_content": "No image?"},
            "finish_reason": "length",
        }],
        "usage": {"prompt_tokens": 41, "completion_tokens": 64},
    })
    .to_string();
    let (profile, _) = probe_image(vec![
        ok(sse("yellow, green", Some((130, 5)))),
        ok(thought_only),
    ]);
    assert_observed(&profile, Capability::ImageInput);
    assert_eq!(
        profile
            .image_calibration
            .map(|calibration| calibration.prompt_tokens_without),
        Some(41)
    );
}

#[test]
fn the_calibration_round_trips_through_the_store() {
    let dir = temp_dir("calibration");
    let (calibrated, _) = probe_image(vec![
        ok(sse("yellow, green", Some((130, 5)))),
        ok(sse("none", Some((41, 6)))),
    ]);
    let store = CapabilityStore::new(vec![calibrated]);
    store.save(&dir).expect("the store is written");
    assert_eq!(CapabilityStore::load(&dir).expect("it loads"), store);

    // Absent is not written, so a profile stored before the field existed and
    // one without calibration read the same.
    let mut plain = store.profiles[0].clone();
    plain.image_calibration = None;
    let text = serde_json::to_string(&plain).unwrap();
    assert!(!text.contains("imageCalibration"), "{text}");
    assert_eq!(
        serde_json::from_str::<ModelCapabilityProfile>(&text).unwrap(),
        plain
    );
    let _ = fs::remove_dir_all(dir);
}

/// Runs the real probe against a provider the developer names. Manual only:
/// it calls a real provider and spends money.
///
/// ```text
/// DAMAIAN_PROBE_PROVIDER=deepseek \
/// DAMAIAN_PROBE_MODEL=deepseek-v4-flash \
/// DAMAIAN_PROBE_API_KEY_ENV=DEEPSEEK_API_KEY \
/// DAMAIAN_PROBE_BASE_URL=https://api.deepseek.com \
/// DAMAIAN_PROBE_IMAGE=1 \
/// DAMAIAN_DATA_DIR=/tmp/damaian-probe-live \
/// cargo test -p workspace-engine --test provider_probe \
///   probe_runs_against_a_real_provider -- --ignored --nocapture
/// ```
///
/// `DAMAIAN_PROBE_IMAGE=1` adds spec 54's image step and expects the model to
/// see the image; leave it out for a model without vision.
///
/// `DAMAIAN_PROBE_BASE_URL` is optional for `openai`, `deepseek` and
/// `openrouter`, whose built-in endpoints are used otherwise. The key is read
/// from `DAMAIAN_PROBE_API_KEY_ENV`, defaulting to `<PROVIDER>_API_KEY`. The
/// probe writes only the temporary data directory's curl header files; it does
/// not store the profile.
#[test]
#[ignore = "calls a real provider and spends money; see the doc comment for the command"]
fn probe_runs_against_a_real_provider() {
    let provider = std::env::var("DAMAIAN_PROBE_PROVIDER")
        .expect("set DAMAIAN_PROBE_PROVIDER (for example deepseek)");
    let model = std::env::var("DAMAIAN_PROBE_MODEL")
        .expect("set DAMAIAN_PROBE_MODEL (for example deepseek-v4-flash)");

    let base_url = std::env::var("DAMAIAN_PROBE_BASE_URL")
        .ok()
        .or_else(|| match provider.as_str() {
            "openai" => Some("https://api.openai.com".to_string()),
            "deepseek" => Some("https://api.deepseek.com".to_string()),
            "openrouter" => Some("https://openrouter.ai/api/v1".to_string()),
            _ => None,
        })
        .expect("set DAMAIAN_PROBE_BASE_URL for a provider with no built-in endpoint");

    let key_env = std::env::var("DAMAIAN_PROBE_API_KEY_ENV").unwrap_or_else(|_| {
        format!(
            "{}_API_KEY",
            provider.to_uppercase().replace(['-', '.'], "_")
        )
    });
    let api_key =
        std::env::var(&key_env).unwrap_or_else(|_| panic!("set {key_env} to the provider's key"));

    let custom_data_dir = std::env::var_os("DAMAIAN_DATA_DIR").is_some();
    let data_dir = std::env::var_os("DAMAIAN_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::temp_dir().join(format!("damaian-probe-live-{}", std::process::id()))
        });
    fs::create_dir_all(&data_dir).expect("create the temporary data directory");

    let config = Config {
        data_dir: data_dir.clone(),
        ..Config::default()
    };
    let mut transport = CurlModelTransport::new(
        base_url.clone(),
        api_key,
        ProcessRegistry::open(&data_dir).expect("open the process registry"),
        &data_dir,
    );
    let image = std::env::var("DAMAIAN_PROBE_IMAGE").is_ok_and(|value| value == "1");
    let profile = probe_with_options(
        &provider,
        &model,
        &base_url,
        &mut transport,
        &config,
        ProbeOptions { image },
    );

    println!(
        "{}",
        serde_json::to_string_pretty(&profile).expect("the profile serialises")
    );
    if !custom_data_dir {
        let _ = fs::remove_dir_all(data_dir);
    }
    if image {
        assert_observed(&profile, Capability::ImageInput);
    }
}

fn audited_config(name: &str) -> Config {
    Config {
        data_dir: temp_dir(name),
        ..Config::default()
    }
}

fn audit_events(config: &Config) -> Vec<Value> {
    fs::read_to_string(config.data_dir.join("audit/events.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).expect("an audit line is JSON"))
        .collect()
}

#[test]
fn a_provider_test_writes_one_audit_event_with_states_and_no_text() {
    let config = audited_config("audit");
    let mut responses: Vec<(String, Option<u16>, Option<u64>)> = full_sequence()
        .into_iter()
        .map(|body| (body, None, None))
        .collect();
    responses[4] = (
        format!(r#"{{"error":{{"message":"reasoning_effort refused for {SENTINEL_KEY}"}}}}"#),
        Some(400),
        None,
    );
    let mut transport = MockModelTransport::sequence_with_status(responses);
    run_provider_test(
        PROVIDER,
        MODEL,
        "https://user:hunter2@api.example.test:8443/v1",
        &mut transport,
        &config,
        &AuditLog::new(&config.data_dir, true, SecretScanner::default()),
        ProbeOptions::default(),
    )
    .expect("the run is audited");

    let events = audit_events(&config);
    assert_eq!(events.len(), 1, "{events:?}");
    let event = events[0].as_object().expect("an object");
    let probe_version = PROBE_VERSION.to_string();
    let expected = [
        ("eventType", "provider_probe_run"),
        ("actor", "user"),
        ("provider", PROVIDER),
        ("model", MODEL),
        ("baseUrlHost", "api.example.test"),
        ("probeVersion", probe_version.as_str()),
        ("connect", "observed"),
        ("streaming", "observed"),
        ("usageReporting", "observed"),
        ("nativeToolCall", "observed"),
        ("toolResultReplay", "observed"),
        ("parallelToolCalls", "observed"),
        ("reasoningEffort", "unsupported"),
        ("reasoningContent", "observed"),
        ("imageInput", "notTested"),
    ];
    for (key, value) in expected {
        assert_eq!(event.get(key), Some(&json!(value)), "{key}");
    }
    // Beyond those, only what every event carries: nothing holds free text.
    let mut others: Vec<&str> = event
        .keys()
        .map(String::as_str)
        .filter(|key| !expected.iter().any(|(expected, _)| expected == key))
        .collect();
    others.sort_unstable();
    assert_eq!(others, ["eventId", "timestampMs", "userId"]);
    let _ = fs::remove_dir_all(&config.data_dir);
}

#[test]
fn storing_a_result_keeps_the_other_profiles_on_disk() {
    let config = audited_config("store");
    for model in ["first", "second"] {
        let mut transport = MockModelTransport::sequence(full_sequence());
        let profile = probe(PROVIDER, model, BASE_URL, &mut transport, &config);
        assert!(store_provider_test(&config.data_dir, &profile).expect("stored"));
    }
    let store = CapabilityStore::load(&config.data_dir).expect("readable");
    for model in ["first", "second"] {
        assert!(
            store.profile(PROVIDER, model, BASE_URL).is_some(),
            "{model}"
        );
    }
    let _ = fs::remove_dir_all(&config.data_dir);
}

/// Being offline or using a wrong key says nothing about the model, so it must
/// not replace what an earlier test found, nor start a native-tools warning.
#[test]
fn a_test_that_never_connected_does_not_replace_the_stored_result() {
    let config = audited_config("offline");
    let mut transport = MockModelTransport::sequence(full_sequence());
    let good = probe(PROVIDER, MODEL, BASE_URL, &mut transport, &config);
    assert!(store_provider_test(&config.data_dir, &good).expect("stored"));

    let mut offline = MockModelTransport::failing("", 100);
    let failed = probe(PROVIDER, MODEL, BASE_URL, &mut offline, &config);
    assert!(!store_provider_test(&config.data_dir, &failed).expect("not an error"));

    let store = CapabilityStore::load(&config.data_dir).expect("readable");
    assert_eq!(store.profile(PROVIDER, MODEL, BASE_URL), Some(&good));
    let _ = fs::remove_dir_all(&config.data_dir);
}

#[test]
fn storing_a_result_repairs_a_damaged_file() {
    let config = audited_config("repair");
    fs::write(CapabilityStore::path(&config.data_dir), "not json").expect("damaged file");
    let mut transport = MockModelTransport::sequence(full_sequence());
    let profile = probe(PROVIDER, MODEL, BASE_URL, &mut transport, &config);
    assert!(store_provider_test(&config.data_dir, &profile).expect("stored"));
    let store = CapabilityStore::load(&config.data_dir).expect("readable again");
    assert_eq!(store.profile(PROVIDER, MODEL, BASE_URL), Some(&profile));
    let _ = fs::remove_dir_all(&config.data_dir);
}
