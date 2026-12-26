//! `damaian provider-check` (spec 117 Task 5): runs the provider test from the
//! command line, prints what it found and saves it for the app and the CLI.

use std::env;

use workspace_engine::{
    Capability, ClientError, Config, CurlModelTransport, ModelCapabilityProfile, Observation,
    ProbeOptions, ProcessRegistry, Result, WorkspaceEngine, normalize_model_provider,
    ollama_truncation_warning, run_provider_test, store_provider_test, url_host, visible_line,
};

const HELP: &str = "Usage:
  damaian provider-check [--provider <id>] [--model <name>] [--image] [--key-env <variable>]

Tests what a provider and model support, prints the result and saves it.
Without options it tests the active provider and model.

The test sends up to seven small billed requests, built from fixed text. They
carry no repository content.

  --provider <id>       a configured provider; its first model unless --model is given
  --model <name>        the model to test
  --image               also test image input with a built-in picture, in up to
                        two more requests; done without asking when an earlier
                        test of this model has an image result, which would
                        otherwise be lost
  --key-env <variable>  read the API key from this environment variable

Exits with an error, and saves nothing, when the provider cannot be reached or
refuses the key.
";

#[derive(Default)]
struct Options {
    provider: Option<String>,
    model: Option<String>,
    key_env: Option<String>,
    image: bool,
}

pub fn run(args: &[String]) -> Result<()> {
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        print!("{HELP}");
        return Ok(());
    }
    let options = parse(args)?;
    let mut config = Config::load_for_repository(None)?;
    choose_model(&mut config, &options)?;
    let api_key = api_key(&config, options.key_env.as_deref())?;
    let mut engine = WorkspaceEngine::new(config);

    let (provider, model, base_url) = (
        engine.config.model_provider.clone(),
        engine.config.model_name.clone(),
        engine.config.model_base_url.clone(),
    );
    let had_image_result = engine
        .config
        .capability_profile(&provider, &model)
        .is_some_and(|profile| {
            *profile.observation(Capability::ImageInput) != Observation::NotTested
        });
    println!(
        "Testing {} / {} at {}",
        visible_line(&provider),
        visible_line(&model),
        visible_line(url_host(&base_url).unwrap_or("an address without a host"))
    );

    let mut transport = CurlModelTransport::new(
        &base_url,
        api_key,
        ProcessRegistry::open(&engine.config.data_dir)?,
        &engine.config.data_dir,
    );
    let profile = run_provider_test(
        &provider,
        &model,
        &base_url,
        &mut transport,
        &engine.config,
        &engine.audit_log,
        ProbeOptions {
            image: options.image || had_image_result,
        },
    )?;
    // Printed before saving, so a file that cannot be written does not cost
    // the user the answers they paid for.
    print!("{}", table(&profile));

    if !store_provider_test(&engine.config.data_dir, &profile)? {
        return Err(ClientError::InvalidInput(
            "The provider test could not connect, so its result was not saved.".to_string(),
        ));
    }
    engine.config.provider_capabilities.upsert(profile.clone());
    for warning in [
        engine.config.native_tools_warning(),
        ollama_truncation_warning(&profile),
    ]
    .into_iter()
    .flatten()
    {
        println!("Warning: {}", visible_line(&warning));
    }
    Ok(())
}

/// Strict, because a mistyped option would otherwise start a paid test of
/// something the user did not name.
fn parse(args: &[String]) -> Result<Options> {
    let mut options = Options::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let target = match arg.as_str() {
            "--image" => {
                options.image = true;
                continue;
            }
            "--provider" => &mut options.provider,
            "--model" => &mut options.model,
            "--key-env" => &mut options.key_env,
            other => {
                return Err(ClientError::InvalidInput(format!(
                    "Unknown provider-check option: {other}. See damaian provider-check --help."
                )));
            }
        };
        match args.next() {
            Some(value) if !value.trim().is_empty() && !value.starts_with("--") => {
                *target = Some(value.trim().to_string());
            }
            _ => {
                return Err(ClientError::InvalidInput(format!("{arg} needs a value")));
            }
        }
    }
    Ok(options)
}

/// Makes the requested provider and model the active ones, in memory only.
fn choose_model(config: &mut Config, options: &Options) -> Result<()> {
    if let Some(provider) = &options.provider {
        let provider = normalize_model_provider(provider)?;
        // The active provider keeps its own overrides, such as an explicit
        // `model_base_url`, which the defaults would replace.
        if provider != config.model_provider {
            if config.model_provider_config(&provider).is_none() {
                return Err(ClientError::InvalidInput(format!(
                    "No provider named {provider} is configured."
                )));
            }
            config.model_provider = provider;
            config.apply_model_provider_defaults();
        }
    }
    if let Some(model) = &options.model {
        config.model_name = model.clone();
    }
    Ok(())
}

fn api_key(config: &Config, key_env: Option<&str>) -> Result<String> {
    if let Some(variable) = key_env {
        return env::var(variable)
            .map_err(|_| ClientError::InvalidInput(format!("{variable} is not set.")));
    }
    let reference = &config.model_api_key_env;
    match env::var(reference) {
        Ok(key) => Ok(key),
        Err(_) if config.model_endpoint_is_loopback() => Ok(String::new()),
        Err(_) if reference.starts_with("keychain:") => Err(ClientError::InvalidInput(
            "This provider's API key is in the macOS Keychain, which the command line does not \
             read. Put the key in an environment variable and name it with --key-env."
                .to_string(),
        )),
        Err(_) => Err(ClientError::InvalidInput(format!(
            "{reference} is not set. Set it, or name another variable with --key-env."
        ))),
    }
}

fn label(capability: Capability) -> &'static str {
    match capability {
        Capability::Connect => "Connection",
        Capability::Streaming => "Streaming",
        Capability::UsageReporting => "Usage reporting",
        Capability::NativeToolCall => "Native tool calls",
        Capability::ToolResultReplay => "Tool results",
        Capability::ParallelToolCalls => "Parallel tool calls",
        Capability::ReasoningEffort => "Reasoning effort",
        Capability::ReasoningContent => "Reasoning content",
        Capability::ImageInput => "Image input",
    }
}

fn table(profile: &ModelCapabilityProfile) -> String {
    let mut output = String::new();
    for capability in Capability::ALL {
        let observation = profile.observation(capability);
        let state = match observation {
            Observation::NotTested if capability == Capability::ImageInput => {
                "not tested (--image tests it)"
            }
            Observation::NotTested => "not tested",
            tested => tested.as_str(),
        };
        output.push_str(&format!("  {:<20}  {state}", label(capability)));
        // Written by the provider, so shown the way untrusted text is.
        if let Some(reason) = observation.reason() {
            output.push_str(&format!(": {}", visible_line(reason)));
        }
        output.push('\n');
    }
    if let Some(cost) = &profile.image_calibration {
        output.push_str(&format!(
            "The {}×{} test image cost {} tokens.\n",
            cost.width,
            cost.height,
            cost.prompt_tokens_with_image
                .saturating_sub(cost.prompt_tokens_without)
        ));
    }
    let limits = &profile.limits;
    let figures: Vec<String> = [
        ("context window", limits.context_window),
        ("longest answer", limits.max_output_tokens),
    ]
    .into_iter()
    .filter_map(|(name, tokens)| tokens.map(|tokens| format!("{name} {tokens} tokens")))
    .collect();
    if figures.is_empty() {
        output.push_str("Published limits: none\n");
    } else {
        output.push_str(&format!("Published limits: {}\n", figures.join(", ")));
    }
    output
}
