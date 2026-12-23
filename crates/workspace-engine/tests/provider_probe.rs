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
    OLLAMA_TRUNCATION_MARKER, ollama_truncation_warning, parse_openrouter_limits,
};
use workspace_engine::{
    Capability, Config, CurlModelTransport, MockModelTransport, ModelTransport, Observation,
    PROBE_TOKEN, PROBE_VERSION, ProbeStep, ProcessRegistry, TruncationCheck, probe,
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

fn assert_observed(profile: &workspace_engine::ModelCapabilityProfile, capability: Capability) {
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
            // Spec 54 Task 2 adds the step; Task 3 gives it an image to send.
            assert_eq!(
                profile.results.get(&capability),
                Some(&Observation::NotTested)
            );
            continue;
        }
        assert_observed(&profile, capability);
    }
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

/// Runs the real probe against a provider the developer names. Manual only:
/// it calls a real provider and spends money.
///
/// ```text
/// DAMAIAN_PROBE_PROVIDER=deepseek \
/// DAMAIAN_PROBE_MODEL=deepseek-v4-flash \
/// DAMAIAN_PROBE_API_KEY_ENV=DEEPSEEK_API_KEY \
/// DAMAIAN_PROBE_BASE_URL=https://api.deepseek.com \
/// DAMAIAN_DATA_DIR=/tmp/damaian-probe-live \
/// cargo test -p workspace-engine --test provider_probe \
///   probe_runs_against_a_real_provider -- --ignored --nocapture
/// ```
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
    let profile = probe(&provider, &model, &base_url, &mut transport, &config);

    println!(
        "{}",
        serde_json::to_string_pretty(&profile).expect("the profile serialises")
    );
    if !custom_data_dir {
        let _ = fs::remove_dir_all(data_dir);
    }
}
