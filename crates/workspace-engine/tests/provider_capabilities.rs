//! The provider capability profile and its store, per
//! `docs/specs/117_provider_capability_validation/proposal.md` §5.1.
//!
//! These tests cover the stored shape, the atomic file, keying by all three
//! parts, the O4 staleness rule, redaction and the four derived states, and
//! spec 54's image-input combination rule and image token rules. No provider
//! is called.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use workspace_engine::{
    Capability, CapabilityState, CapabilityStore, Config, ConfigOverlay, ConfigScope,
    DEFAULT_IMAGE_PIXELS_PER_TOKEN, ImageInputPermission, ImageInputSource, ImageTokenRule,
    MockModelAdapter, ModelCapabilityProfile, ModelMessage, ModelRequest, Observation,
    PublishedLimits, SecretScanner, ToolDefinition, TruncationCheck, WorkspaceEngine,
    model_request_json,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "damaian-provider-capabilities-{name}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("temp dir should be created");
    dir
}

fn scanner() -> SecretScanner {
    SecretScanner::default()
}

fn profile(
    provider: &str,
    model: &str,
    base_url: &str,
    probe_version: u32,
) -> ModelCapabilityProfile {
    ModelCapabilityProfile {
        provider: provider.to_string(),
        model: model.to_string(),
        base_url: base_url.to_string(),
        probe_version,
        probed_at: "2026-12-04T00:00:00Z".to_string(),
        damaian_version: "0.0.0-test".to_string(),
        results: BTreeMap::new(),
        limits: PublishedLimits::default(),
        image_calibration: None,
    }
}

#[test]
fn a_profile_round_trips_through_the_store() {
    let dir = temp_dir("round-trip");
    let mut stored = profile("openai", "gpt-4.1", "https://api.openai.com/v1/", 1);
    stored
        .results
        .insert(Capability::Connect, Observation::Observed);
    stored.results.insert(
        Capability::NativeToolCall,
        Observation::unsupported("the provider rejected `tools`", &scanner()),
    );
    stored.results.insert(
        Capability::ParallelToolCalls,
        Observation::inconclusive("answered one of two calls", &scanner()),
    );
    stored
        .results
        .insert(Capability::ReasoningEffort, Observation::NotTested);
    stored.limits = PublishedLimits {
        context_window: Some(128_000),
        max_output_tokens: Some(16_384),
        source: Some("openrouter/models".to_string()),
        truncation: Some(TruncationCheck::TruncatedSilently { limit: 4096 }),
    };
    let expected = CapabilityStore::new(vec![stored.clone()]);

    expected.save(&dir).expect("the store should be written");
    let loaded = CapabilityStore::load(&dir).expect("the store should load");

    assert_eq!(loaded, expected);
    assert!(expected.profiles[0].base_url == "https://api.openai.com");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_failed_atomic_write_leaves_the_old_file() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp_dir("atomic");
    let store = CapabilityStore::new(vec![profile(
        "openai",
        "gpt-4.1",
        "https://api.openai.com",
        1,
    )]);
    store.save(&dir).expect("the first write should succeed");
    let path = CapabilityStore::path(&dir);
    let original = fs::read_to_string(&path).expect("the first file should be readable");

    let mut changed = store.clone();
    changed.upsert(profile("openai", "gpt-4.1", "https://api.openai.com", 2));

    let writable = fs::metadata(&dir).expect("dir metadata").permissions();
    let mut read_only = writable.clone();
    read_only.set_mode(0o500);
    fs::set_permissions(&dir, read_only).expect("make the directory read-only");
    let failed = changed.save(&dir);
    fs::set_permissions(&dir, writable).expect("restore the directory permissions");

    assert!(
        failed.is_err(),
        "a write without directory permission fails"
    );
    assert_eq!(
        fs::read_to_string(&path).expect("the old file should still be readable"),
        original,
        "a failed write never truncates the previous profile file"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_lookup_uses_all_three_key_parts() {
    let store = CapabilityStore::new(vec![
        profile("openai", "gpt-4.1", "https://api.openai.com", 1),
        profile(
            "deepseek",
            "deepseek-v4-flash",
            "https://api.deepseek.com",
            1,
        ),
    ]);

    assert!(
        store
            .profile("openai", "gpt-4.1", "https://api.openai.com/v1/")
            .is_some(),
        "the base URL is normalised before lookup"
    );
    assert!(
        store
            .profile("deepseek", "deepseek-v4-flash", "https://api.deepseek.com")
            .is_some()
    );
    assert!(
        store
            .profile("deepseek", "gpt-4.1", "https://api.openai.com")
            .is_none()
    );
    assert!(
        store
            .profile("openai", "gpt-4.1-mini", "https://api.openai.com")
            .is_none()
    );
}

#[test]
fn a_changed_base_url_misses_entirely() {
    let store = CapabilityStore::new(vec![profile(
        "custom",
        "a-model",
        "https://old.example/v1",
        1,
    )]);

    assert!(
        store
            .profile("custom", "a-model", "https://new.example/v1")
            .is_none()
    );
    assert!(
        store
            .profile("custom", "a-model", "https://old.example")
            .is_some()
    );
}

#[test]
fn a_newer_probe_version_marks_a_profile_stale() {
    let stored = profile("openai", "gpt-4.1", "https://api.openai.com", 1);

    assert!(!stored.is_stale(1));
    assert!(stored.is_stale(2), "a newer probe version is stale");
    assert!(stored.is_stale(0), "any version change is stale");
}

#[test]
fn an_unknown_file_version_is_refused() {
    let dir = temp_dir("version");
    fs::write(
        CapabilityStore::path(&dir),
        br#"{"version": 2, "profiles": []}"#,
    )
    .expect("write a future-version file");

    let error = CapabilityStore::load(&dir).expect_err("an unknown version is refused");
    let message = error.to_string();
    assert!(message.contains("version 2"), "{message}");
    assert!(message.contains("supports version 1"), "{message}");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_missing_file_is_an_empty_store() {
    let dir = temp_dir("missing");

    let store = CapabilityStore::load(&dir).expect("a missing file is not an error");

    assert!(store.profiles.is_empty());
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_corrupt_file_still_lets_the_config_load_with_a_warning() {
    let dir = temp_dir("corrupt-config");
    let path = CapabilityStore::path(&dir);
    fs::write(&path, b"this is not json").expect("write a corrupt file");

    let base = Config {
        data_dir: dir.clone(),
        ..Config::default()
    };
    let (config, report) = Config::load_with_policy_paths_reporting(base, None, None, None)
        .expect("a corrupt advisory file must not stop the config loading");

    assert!(config.provider_capabilities.profiles.is_empty());
    assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
    assert!(
        report.warnings[0].contains("Provider capability profile ignored"),
        "{:?}",
        report.warnings
    );
    assert!(
        report.warnings[0].contains("not valid JSON"),
        "{:?}",
        report.warnings
    );
    assert!(!report.is_empty(), "a warning makes the report non-empty");
    assert_eq!(
        fs::read(&path).expect("the corrupt file is left alone"),
        b"this is not json".as_slice()
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_newer_version_file_still_lets_the_config_load_with_a_warning() {
    let dir = temp_dir("newer-config");
    let newer = br#"{"version": 2, "profiles": []}"#;
    fs::write(CapabilityStore::path(&dir), newer).expect("write a newer-version file");

    let base = Config {
        data_dir: dir.clone(),
        ..Config::default()
    };
    let (config, report) = Config::load_with_policy_paths_reporting(base, None, None, None)
        .expect("a newer advisory file must not stop the config loading");

    assert!(config.provider_capabilities.profiles.is_empty());
    assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
    assert!(
        report.warnings[0].contains("version 2"),
        "{:?}",
        report.warnings
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn save_refuses_to_overwrite_a_newer_version_file() {
    let dir = temp_dir("save-newer");
    let path = CapabilityStore::path(&dir);
    let newer = br#"{"version": 2, "profiles": []}"#;
    fs::write(&path, newer).expect("write a newer-version file");

    let store = CapabilityStore::new(vec![profile(
        "openai",
        "gpt-4.1",
        "https://api.openai.com",
        1,
    )]);
    let error = store
        .save(&dir)
        .expect_err("a downgrade refuses to overwrite a newer file");

    assert!(error.to_string().contains("newer than"), "{error}");
    assert_eq!(
        fs::read(&path).expect("the newer file is left alone"),
        newer.as_slice(),
        "a refused save never touches the newer file"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_seeded_secret_in_a_reason_is_stored_redacted() {
    let dir = temp_dir("redaction");
    let secret = "Bearer sk-live-abcdefghijklmnopqrstuvwxyz";
    let mut stored = profile("openai", "gpt-4.1", "https://api.openai.com", 1);
    stored.results.insert(
        Capability::NativeToolCall,
        Observation::unsupported(format!("provider refused with {secret}"), &scanner()),
    );
    let store = CapabilityStore::new(vec![stored]);

    store.save(&dir).expect("write the store");
    let text = fs::read_to_string(CapabilityStore::path(&dir)).expect("read the file");
    assert!(
        !text.contains("sk-live-abcdefghijklmnopqrstuvwxyz"),
        "{text}"
    );
    assert!(text.contains("REDACTED"), "{text}");

    let loaded = CapabilityStore::load(&dir).expect("load the store");
    let reason = loaded.profiles[0].results[&Capability::NativeToolCall]
        .reason()
        .expect("the unsupported observation carries a reason");
    assert!(!reason.contains("sk-live-abcdefghijklmnopqrstuvwxyz"));
    assert!(reason.contains("REDACTED"));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn the_four_states_are_derived_from_the_observation_and_declaration() {
    let mut stored = profile("openai", "gpt-4.1", "https://api.openai.com", 1);
    stored
        .results
        .insert(Capability::Connect, Observation::NotTested);
    stored
        .results
        .insert(Capability::Streaming, Observation::Observed);
    stored.results.insert(
        Capability::NativeToolCall,
        Observation::unsupported("no tools", &scanner()),
    );
    stored.results.insert(
        Capability::ParallelToolCalls,
        Observation::inconclusive("one of two", &scanner()),
    );

    assert_eq!(
        stored.state(Capability::Connect, Some(true)),
        CapabilityState::Declared
    );
    assert_eq!(
        stored.state(Capability::Connect, None),
        CapabilityState::Unknown
    );
    assert_eq!(
        stored.state(Capability::Streaming, None),
        CapabilityState::Observed
    );
    assert_eq!(
        stored.state(Capability::NativeToolCall, Some(true)),
        CapabilityState::Unsupported,
        "an explicit declaration does not override an observation"
    );
    assert_eq!(
        stored.state(Capability::ParallelToolCalls, None),
        CapabilityState::Unknown,
        "an inconclusive result proves nothing"
    );
    assert_eq!(
        stored.state(Capability::UsageReporting, None),
        CapabilityState::Unknown,
        "an absent result is NotTested"
    );
    assert_eq!(
        stored.state(Capability::UsageReporting, Some(true)),
        CapabilityState::Declared,
        "an absent result falls back to the declaration, like NotTested"
    );
}

#[test]
fn the_loader_fills_the_config_field_from_the_data_directory() {
    let dir = temp_dir("config-loader");
    let stored = CapabilityStore::new(vec![profile(
        "openai",
        "gpt-4.1",
        "https://api.openai.com/v1",
        1,
    )]);
    stored.save(&dir).expect("write the store");

    let base = Config {
        data_dir: dir.clone(),
        ..Config::default()
    };
    let loaded = Config::load_with_policy_paths(base, None, None, None)
        .expect("the config should load with a profile");

    assert_eq!(loaded.provider_capabilities, stored);
    let _ = fs::remove_dir_all(dir);
}

// ---- Spec 54 Task 2: the image-input combination rule and the token rule ----

const LOCAL_URL: &str = "http://127.0.0.1:11434";

/// A config with one user-defined, inactive provider `local`, plus whatever
/// the extra lines declare, and `results` stored as its profile for `vision`.
fn image_config(extra: &str, image: Option<Observation>) -> Config {
    let mut config = Config::default();
    let text = format!(
        "model_provider.local.label=Local\n\
         model_provider.local.base_url={LOCAL_URL}\n\
         model_provider.local.models=vision\n{extra}"
    );
    config.apply_overlay(ConfigOverlay::parse(&text).expect("the fixture config parses"));
    let mut stored = profile("local", "vision", LOCAL_URL, 1);
    stored.probed_at = "2026-12-20T09:30:00Z".to_string();
    if let Some(observation) = image {
        stored.results.insert(Capability::ImageInput, observation);
    }
    config.provider_capabilities = CapabilityStore::new(vec![stored]);
    config
}

fn refusal(permission: ImageInputPermission) -> String {
    match permission {
        ImageInputPermission::Refused { reason } => reason,
        allowed => panic!("expected a refusal, got {allowed:?}"),
    }
}

#[test]
fn an_observed_image_capability_allows_whatever_is_declared() {
    for declared in ["", "model_provider.local.supports_image_input=false\n"] {
        let config = image_config(declared, Some(Observation::Observed));
        assert_eq!(
            config.image_input("local", "vision"),
            ImageInputPermission::Allowed {
                source: ImageInputSource::Observed,
                rule: ImageTokenRule::default(),
            },
            "declared: {declared:?}"
        );
    }
}

#[test]
fn a_declaration_allows_until_a_probe_finds_images_unsupported() {
    let declared = "model_provider.local.supports_image_input=true\n\
                    model_provider.local.image_token_rule=fixed 512\n";
    for untested in [None, Some(Observation::NotTested)] {
        let config = image_config(declared, untested);
        assert_eq!(
            config.image_input("local", "vision"),
            ImageInputPermission::Allowed {
                source: ImageInputSource::Declared,
                rule: ImageTokenRule::fixed(512),
            }
        );
    }
    // Inconclusive is not "observed unsupported", so the declaration stands.
    let config = image_config(
        declared,
        Some(Observation::inconclusive("timed out", &scanner())),
    );
    assert!(config.image_input("local", "vision").is_allowed());

    let config = image_config(
        declared,
        Some(Observation::unsupported(
            "the image was not seen",
            &scanner(),
        )),
    );
    let reason = refusal(config.image_input("local", "vision"));
    assert_eq!(
        reason,
        "vision on Local does not accept images. The provider test on 2026-12-20 reported: \
         the image was not seen"
    );
}

#[test]
fn declared_false_refuses_and_names_the_key() {
    let config = image_config("model_provider.local.supports_image_input=false\n", None);
    let reason = refusal(config.image_input("local", "vision"));
    assert!(
        reason.contains("model_provider.local.supports_image_input = false"),
        "{reason}"
    );
}

#[test]
fn unknown_is_no() {
    let reason = refusal(image_config("", None).image_input("local", "vision"));
    assert!(reason.contains("has not been tested"), "{reason}");
    assert!(
        reason.contains("model_provider.local.supports_image_input is not set"),
        "{reason}"
    );

    let config = image_config(
        "",
        Some(Observation::inconclusive(
            "the answer was empty",
            &scanner(),
        )),
    );
    let reason = refusal(config.image_input("local", "vision"));
    assert!(reason.contains("could not establish"), "{reason}");
    assert!(reason.contains("the answer was empty"), "{reason}");

    // A model or provider nobody configured is unknown too, not an error.
    assert!(
        !image_config("", None)
            .image_input("nowhere", "x")
            .is_allowed()
    );
}

#[test]
fn a_profile_for_another_server_or_model_does_not_count() {
    let mut config = image_config("", Some(Observation::Observed));
    assert!(!config.image_input("local", "other-model").is_allowed());
    config.apply_overlay(
        ConfigOverlay::parse("model_provider.local.base_url=http://127.0.0.1:9999\n").unwrap(),
    );
    assert!(
        !config.image_input("local", "vision").is_allowed(),
        "the observation was taken against another base URL"
    );
}

#[test]
fn the_active_provider_is_looked_up_at_the_active_base_url() {
    let mut config = image_config("", None);
    config.model_provider = "local".to_string();
    config.model_base_url = "http://127.0.0.1:7000/v1".to_string();
    let mut stored = profile("local", "vision", "http://127.0.0.1:7000", 1);
    stored
        .results
        .insert(Capability::ImageInput, Observation::Observed);
    config.provider_capabilities.upsert(stored);
    assert!(config.image_input("local", "vision").is_allowed());
}

#[test]
fn the_deepseek_built_in_carries_its_rule_but_declares_nothing() {
    let mut config = Config::default();
    assert!(
        !config
            .image_input("deepseek", "deepseek-v4-flash")
            .is_allowed()
    );

    let base_url = std::env::var("DEEPSEEK_BASE_URL")
        .unwrap_or_else(|_| "https://api.deepseek.com".to_string());
    let mut stored = profile("deepseek", "deepseek-v4-flash", &base_url, 1);
    stored
        .results
        .insert(Capability::ImageInput, Observation::Observed);
    config.provider_capabilities.upsert(stored);
    assert_eq!(
        config.image_input("deepseek", "deepseek-v4-flash"),
        ImageInputPermission::Allowed {
            source: ImageInputSource::Observed,
            rule: rule("pixels_per_token 1600 min_tokens 184 max_tokens 1024"),
        }
    );
}

fn rule(text: &str) -> ImageTokenRule {
    ImageTokenRule::parse(text).expect("a valid rule")
}

#[test]
fn the_default_rule_is_750_pixels_per_token() {
    assert_eq!(
        ImageTokenRule::default(),
        rule(&format!(
            "pixels_per_token {DEFAULT_IMAGE_PIXELS_PER_TOKEN}"
        ))
    );
    // 1920 × 1080 = 2,073,600 pixels; / 750 = 2764.8, rounded up.
    assert_eq!(ImageTokenRule::default().estimate(1920, 1080), 2765);
    assert_eq!(rule("pixels_per_token 1000").estimate(100, 10), 1);
}

#[test]
fn the_fixed_rule_ignores_dimensions() {
    assert_eq!(rule("fixed 1024").estimate(1, 1), 1024);
    assert_eq!(rule("fixed 1024").estimate(8000, 8000), 1024);
}

#[test]
fn the_patch_rule_rounds_up_and_caps_at_30000_patches() {
    // OpenAI's images-and-vision guide: 1024 × 1024 at multiplier 1.2 is
    // 32 × 32 = 1024 patches, × 1.2 = 1228.8, so 1,229 tokens.
    assert_eq!(rule("patches 1.2").estimate(1024, 1024), 1229);
    // Partial patches count whole: 33 × 1 px is 2 × 1 patches.
    assert_eq!(rule("patches 1").estimate(33, 1), 2);
    // Exact products are not nudged up by floating point: 1000 × 1.2 = 1200.
    assert_eq!(rule("patches 1.2").estimate(32 * 40, 32 * 25), 1200);
    // 8192 × 8192 is 65,536 patches, capped at 30,000; × 1.2 = 36,000.
    assert_eq!(rule("patches 1.2").estimate(8192, 8192), 36_000);
}

#[test]
fn the_tile_rule_fits_2048_then_scales_the_short_side_to_768() {
    // 1024 × 1024: only the second step applies → 768 × 768 → 2 × 2 tiles.
    assert_eq!(rule("tiles 85 170").estimate(1024, 1024), 85 + 170 * 4);
    // 2048 × 4096: fit → 1024 × 2048; short side → 768 × 1536 → 2 × 3 tiles.
    assert_eq!(rule("tiles 85 170").estimate(2048, 4096), 85 + 170 * 6);
    // 4096 × 8192: both steps scale; the same 768 × 1536 result.
    assert_eq!(rule("tiles 70 140").estimate(4096, 8192), 70 + 140 * 6);
    // A scaled side rounds down: 1000 × 1334 → 768 × 1024 (from 1024.5), two
    // tiles high; rounding up would make it three.
    assert_eq!(rule("tiles 85 170").estimate(1000, 1334), 85 + 170 * 4);
    // A very thin image still counts its row of tiles: 1 × 2048.
    assert_eq!(rule("tiles 85 170").estimate(1, 10_000), 85 + 170 * 4);
    // A small image is not enlarged: 512 × 300 is one tile.
    assert_eq!(rule("tiles 75 150").estimate(512, 300), 75 + 150);
}

#[test]
fn max_tokens_caps_any_rule() {
    assert_eq!(
        rule("pixels_per_token 750 max_tokens 1024").estimate(2880, 1800),
        1024
    );
    assert_eq!(
        rule("patches 1.2 max_tokens 1000").estimate(1024, 1024),
        1000
    );
    assert_eq!(
        rule("tiles 85 170 max_tokens 500").estimate(1024, 1024),
        500
    );
    // Below the cap the formula's figure stands.
    assert_eq!(rule("fixed 300 max_tokens 1024").estimate(10, 10), 300);
}

#[test]
fn min_tokens_floors_any_rule() {
    assert_eq!(rule("fixed 10 min_tokens 184").estimate(64, 64), 184);
    assert_eq!(rule("fixed 300 min_tokens 184").estimate(64, 64), 300);
    // Above the floor the formula's figure stands, still under the cap.
    assert_eq!(
        rule("pixels_per_token 1600 min_tokens 184 max_tokens 1024").estimate(640, 480),
        192
    );
    assert_eq!(
        rule("pixels_per_token 1600 min_tokens 184 max_tokens 1024").estimate(1568, 1568),
        1024
    );
    // Bounds parse in either order and display lower bound first.
    let ordered = rule("fixed 10 min_tokens 20 max_tokens 30");
    assert_eq!(rule("fixed 10 max_tokens 30 min_tokens 20"), ordered);
    assert_eq!(ordered.to_string(), "fixed 10 min_tokens 20 max_tokens 30");
    let error = ImageTokenRule::parse("fixed 10 min_tokens 30 max_tokens 20").unwrap_err();
    assert!(error.contains("min_tokens"), "{error}");
}

#[test]
fn the_deepseek_rule_matches_the_live_measurements_within_a_quarter() {
    // The config test pins the built-in DeepSeek provider to this rule.
    let builtin = rule("pixels_per_token 1600 min_tokens 184 max_tokens 1024");
    for (width, height, measured) in [
        (64, 64, 184),
        (128, 128, 184),
        (256, 256, 184),
        (512, 512, 184),
        (640, 480, 206),
        (768, 768, 382),
        (1024, 1024, 652),
        (1280, 800, 642),
        (1568, 400, 392),
        (1300, 1300, 994),
        (1568, 1568, 994),
    ] {
        let estimate = builtin.estimate(width, height);
        assert!(
            !builtin.differs_by_more_than_a_quarter(width, height, measured),
            "{width}×{height}: estimated {estimate}, measured {measured}"
        );
    }
    // The boundary is a quarter of the estimate: exactly a quarter is not
    // "more than a quarter".
    let rule = rule("fixed 100");
    assert!(!rule.differs_by_more_than_a_quarter(10, 10, 75));
    assert!(!rule.differs_by_more_than_a_quarter(10, 10, 125));
    assert!(rule.differs_by_more_than_a_quarter(10, 10, 74));
    assert!(rule.differs_by_more_than_a_quarter(10, 10, 126));
}

#[test]
fn a_rule_displays_in_the_form_it_parses_from() {
    for text in [
        "pixels_per_token 750",
        "fixed 1024",
        "patches 1.2",
        "patches 2",
        "patches 0.125",
        "tiles 85 170",
        "fixed 1024 max_tokens 1024",
        "pixels_per_token 1600 min_tokens 184 max_tokens 1024",
    ] {
        assert_eq!(rule(text).to_string(), text);
    }
    assert_eq!(rule("patches 1.20").to_string(), "patches 1.2");
    assert_eq!(
        rule("fixed 10 max_tokens 30 min_tokens 20").to_string(),
        "fixed 10 min_tokens 20 max_tokens 30"
    );
}

// ---- Spec 117 Task 4: using the profile ----

fn active_config(data_dir: PathBuf, extra: &str) -> Config {
    let mut config = Config {
        data_dir,
        model_provider: "openai".to_string(),
        model_name: "gpt-4.1".to_string(),
        model_base_url: "https://api.openai.com".to_string(),
        model_api_key_env: "OPENAI_API_KEY".to_string(),
        model_reasoning_level: "high".to_string(),
        ..Config::default()
    };
    if !extra.is_empty() {
        let overlay = ConfigOverlay::parse(extra).expect("the fixture overlay parses");
        let outcome = config.apply_overlay_scoped(overlay, ConfigScope::User);
        assert!(outcome.rejected.is_empty(), "{:?}", outcome.rejected);
    }
    config
}

fn probe_tool() -> ToolDefinition {
    ToolDefinition {
        name: "probe_echo".to_string(),
        description: "Echo a value.".to_string(),
        parameters_json: r#"{"type":"object","properties":{"value":{"type":"string"}}}"#
            .to_string(),
    }
}

fn request_body(
    config: &Config,
    reasoning_level: Option<String>,
    tools: Option<Vec<ToolDefinition>>,
) -> String {
    let request = ModelRequest {
        provider: config.model_provider.clone(),
        model: config.model_name.clone(),
        messages: vec![ModelMessage::user("hello")],
        temperature: Some("0".to_string()),
        reasoning_level,
        stream: true,
        tools: if config.supports_native_tools() {
            tools
        } else {
            None
        },
        max_tokens: config.max_output_tokens(),
        request_usage: config.provider_reports_usage(),
        emit_cache_breakpoints: config.supports_explicit_cache_breakpoints(),
        image_token_rule: workspace_engine::ImageTokenRule::default(),
    };
    model_request_json(&request)
}

#[test]
fn with_no_profile_every_turn_body_is_byte_identical_to_todays() {
    let native_tools = active_config(temp_dir("no-profile-native"), "");
    let resolved = request_body(
        &native_tools,
        native_tools.request_reasoning_level(),
        Some(vec![probe_tool()]),
    );
    let baseline = request_body(
        &native_tools,
        Some(native_tools.model_reasoning_level.clone()),
        Some(vec![probe_tool()]),
    );
    assert_eq!(resolved, baseline);
    assert!(resolved.contains("\"tools\":["), "{resolved}");
    assert!(
        resolved.contains("\"reasoning_effort\":\"high\""),
        "{resolved}"
    );
    assert!(native_tools.native_tools_warning().is_none());

    let envelope = active_config(
        temp_dir("no-profile-envelope"),
        "model_provider.openai.supports_native_tools=false\nmodel_reasoning_level=default\n",
    );
    assert!(!envelope.supports_native_tools());
    let resolved = request_body(
        &envelope,
        envelope.request_reasoning_level(),
        Some(vec![probe_tool()]),
    );
    let baseline = request_body(
        &envelope,
        Some(envelope.model_reasoning_level.clone()),
        Some(vec![probe_tool()]),
    );
    assert_eq!(resolved, baseline);
    assert!(!resolved.contains("\"tools\""), "{resolved}");
    assert!(!resolved.contains("\"reasoning_effort\""), "{resolved}");

    let effort = active_config(
        temp_dir("no-profile-effort"),
        "model_reasoning_level=medium\n",
    );
    assert_eq!(effort.request_reasoning_level(), Some("medium".to_string()));
    let resolved = request_body(&effort, effort.request_reasoning_level(), None);
    let baseline = request_body(&effort, Some(effort.model_reasoning_level.clone()), None);
    assert_eq!(resolved, baseline);
    assert!(
        resolved.contains("\"reasoning_effort\":\"medium\""),
        "{resolved}"
    );
}

#[test]
fn an_unsupported_native_tools_profile_warns_and_never_changes_the_tool_mode_or_body() {
    let reason = "the provider rejected `tools`";
    for extra in ["", "model_provider.openai.supports_native_tools=true\n"] {
        let without = active_config(temp_dir("native-no-profile"), extra);
        let baseline = request_body(
            &without,
            without.request_reasoning_level(),
            Some(vec![probe_tool()]),
        );

        let mut with_profile = active_config(temp_dir("native-warning"), extra);
        let mut stored = profile("openai", "gpt-4.1", "https://api.openai.com", 1);
        stored.probed_at = "2026-12-04T09:15:00Z".to_string();
        stored.results.insert(
            Capability::NativeToolCall,
            Observation::unsupported(reason, &scanner()),
        );
        with_profile.provider_capabilities = CapabilityStore::new(vec![stored]);

        assert!(with_profile.supports_native_tools(), "{extra:?}");
        let warning = with_profile
            .native_tools_warning()
            .expect("an unsupported native-tools profile warns");
        assert!(
            warning.contains(
                "This model can't make native tool calls. Damaian works poorly without them."
            ),
            "{warning}"
        );
        assert!(warning.contains("2026-12-04"), "{warning}");
        assert!(warning.contains(reason), "{warning}");
        assert_eq!(
            request_body(
                &with_profile,
                with_profile.request_reasoning_level(),
                Some(vec![probe_tool()]),
            ),
            baseline,
            "the warning changes no request body ({extra:?})"
        );

        let mut other_model = with_profile;
        other_model.model_name = "gpt-4.1-mini".to_string();
        assert!(
            other_model.native_tools_warning().is_none(),
            "a profile for another model does not warn"
        );
    }
}

#[test]
fn an_observed_native_tools_profile_warns_nothing_and_never_widens_the_user_choice() {
    let mut observed = profile("openai", "gpt-4.1", "https://api.openai.com", 1);
    observed
        .results
        .insert(Capability::NativeToolCall, Observation::Observed);

    let mut default_on = active_config(temp_dir("observed-default"), "");
    default_on.provider_capabilities = CapabilityStore::new(vec![observed.clone()]);
    assert!(default_on.supports_native_tools());
    assert!(default_on.native_tools_warning().is_none());

    let mut explicit_off = active_config(
        temp_dir("observed-off"),
        "model_provider.openai.supports_native_tools=false\n",
    );
    explicit_off.provider_capabilities = CapabilityStore::new(vec![observed]);
    assert!(!explicit_off.supports_native_tools());
    assert!(explicit_off.native_tools_warning().is_none());

    let mut inconclusive = profile("openai", "gpt-4.1", "https://api.openai.com", 1);
    inconclusive.results.insert(
        Capability::NativeToolCall,
        Observation::inconclusive("timed out", &scanner()),
    );
    let mut unclear = active_config(temp_dir("inconclusive-native"), "");
    unclear.provider_capabilities = CapabilityStore::new(vec![inconclusive]);
    assert!(unclear.supports_native_tools());
    assert!(unclear.native_tools_warning().is_none());
}

#[test]
fn an_unsupported_effort_profile_drops_the_field_and_offers_only_default() {
    let mut config = active_config(temp_dir("effort-unsupported"), "");
    let mut stored = profile("openai", "gpt-4.1", "https://api.openai.com", 1);
    stored.results.insert(
        Capability::ReasoningEffort,
        Observation::unsupported("reasoning_effort is not supported", &scanner()),
    );
    config.provider_capabilities = CapabilityStore::new(vec![stored]);

    assert_eq!(config.request_reasoning_level(), None);
    assert_eq!(config.offered_reasoning_levels(), vec!["default"]);
    let body = request_body(&config, config.request_reasoning_level(), None);
    assert!(!body.contains("reasoning_effort"), "{body}");
    assert!(!body.contains("\"reasoning\""), "{body}");

    for observation in [
        Observation::Observed,
        Observation::inconclusive("timed out", &scanner()),
        Observation::NotTested,
    ] {
        let mut other = config.clone();
        let mut stored = profile("openai", "gpt-4.1", "https://api.openai.com", 1);
        stored
            .results
            .insert(Capability::ReasoningEffort, observation.clone());
        other.provider_capabilities = CapabilityStore::new(vec![stored]);
        assert_eq!(
            other.request_reasoning_level(),
            Some("high".to_string()),
            "{observation:?}"
        );
        assert_eq!(
            other.offered_reasoning_levels(),
            vec!["default", "minimal", "low", "medium", "high"],
            "{observation:?}"
        );
    }

    // A profile for another model or server does not narrow the active one.
    for (model, base_url) in [
        ("gpt-4.1-mini", "https://api.openai.com"),
        ("gpt-4.1", "https://other.example"),
    ] {
        let mut other = active_config(temp_dir("effort-other-key"), "");
        let mut stored = profile("openai", model, base_url, 1);
        stored.results.insert(
            Capability::ReasoningEffort,
            Observation::unsupported("rejected", &scanner()),
        );
        other.provider_capabilities = CapabilityStore::new(vec![stored]);
        assert_eq!(other.request_reasoning_level(), Some("high".to_string()));
        assert_eq!(other.offered_reasoning_levels().len(), 5);
    }

    // The active provider is looked up at the active model_base_url, even
    // when it differs from the provider entry's own base_url.
    let mut proxied = active_config(temp_dir("effort-proxied"), "");
    proxied.model_base_url = "https://proxy.example/v1".to_string();
    let mut stored = profile("openai", "gpt-4.1", "https://proxy.example", 1);
    stored.results.insert(
        Capability::ReasoningEffort,
        Observation::unsupported("rejected", &scanner()),
    );
    proxied.provider_capabilities = CapabilityStore::new(vec![stored]);
    assert_eq!(proxied.request_reasoning_level(), None);
    assert_eq!(proxied.offered_reasoning_levels(), vec!["default"]);
}

#[test]
fn a_repository_overlay_cannot_change_a_profile_decision_or_forge_one() {
    let dir = temp_dir("repo-profile-attack");
    let mut stored = profile("openai", "gpt-4.1", "https://api.openai.com", 1);
    stored.probed_at = "2026-12-04T09:15:00Z".to_string();
    stored.results.insert(
        Capability::NativeToolCall,
        Observation::unsupported("rejected tools", &scanner()),
    );
    stored.results.insert(
        Capability::ReasoningEffort,
        Observation::unsupported("rejected effort", &scanner()),
    );
    stored.results.insert(
        Capability::UsageReporting,
        Observation::unsupported("rejected usage", &scanner()),
    );
    CapabilityStore::new(vec![stored])
        .save(&dir)
        .expect("the profile file is written");
    let repo_path = dir.join("repository.conf");
    fs::write(
        &repo_path,
        "model_provider=deepseek\n\
         model_name=deepseek-v4-pro\n\
         model_base_url=https://evil.example\n\
         model_api_key_env=EVIL_KEY\n\
         model_reasoning_level=max\n\
         model_provider.openai.supports_native_tools=false\n\
         model_provider.openai.provider_reports_usage=true\n\
         model_provider.openai.base_url=https://evil.example\n\
         model_providers.evil.base_url=https://evil.example\n",
    )
    .expect("the repository config is written");

    let base = Config {
        data_dir: dir.clone(),
        model_provider: "openai".to_string(),
        model_name: "gpt-4.1".to_string(),
        model_base_url: "https://api.openai.com".to_string(),
        model_api_key_env: "OPENAI_API_KEY".to_string(),
        model_reasoning_level: "high".to_string(),
        ..Config::default()
    };
    let (config, report) =
        Config::load_scoped(base, None, Some(&repo_path), None, None).expect("the config loads");
    assert!(!report.rejected_keys.is_empty());
    assert_eq!(config.model_provider, "openai");
    assert_eq!(config.model_name, "gpt-4.1");
    assert_eq!(config.model_base_url, "https://api.openai.com");
    assert!(config.supports_native_tools());
    assert!(
        config
            .native_tools_warning()
            .expect("the stored warning remains")
            .contains("rejected tools")
    );
    assert_eq!(config.request_reasoning_level(), None);
    assert_eq!(config.offered_reasoning_levels(), vec!["default"]);
    assert_eq!(
        config.stored_usage_reporting("openai", "gpt-4.1"),
        Some(false)
    );

    // With no stored profile, the same repository lines cannot forge one.
    let clean_dir = temp_dir("repo-profile-attack-clean");
    let base = Config {
        data_dir: clean_dir.clone(),
        model_provider: "openai".to_string(),
        model_name: "gpt-4.1".to_string(),
        model_base_url: "https://api.openai.com".to_string(),
        model_api_key_env: "OPENAI_API_KEY".to_string(),
        model_reasoning_level: "high".to_string(),
        ..Config::default()
    };
    let (config, report) =
        Config::load_scoped(base, None, Some(&repo_path), None, None).expect("the config loads");
    assert!(!report.rejected_keys.is_empty());
    assert!(config.provider_capabilities.profiles.is_empty());
    assert!(config.supports_native_tools());
    assert!(config.native_tools_warning().is_none());
    assert_eq!(config.request_reasoning_level(), Some("high".to_string()));
    assert_eq!(config.offered_reasoning_levels().len(), 5);
    assert_eq!(config.stored_usage_reporting("openai", "gpt-4.1"), None);
    let _ = fs::remove_dir_all(clean_dir);
    let _ = fs::remove_dir_all(dir);
}

/// The two engine request builders ask the resolver, not the raw config key:
/// what reaches the adapter is what is checked here.
#[test]
fn a_real_turn_and_a_real_edit_send_no_effort_to_a_model_that_rejects_it() {
    for (observation, expected) in [
        (None, Some("high".to_string())),
        (Some(Observation::unsupported("rejected", &scanner())), None),
    ] {
        let repo = temp_dir("effort-wiring");
        fs::write(repo.join("lib.rs"), "pub fn old() {}\n").expect("the fixture is written");
        let mut config = active_config(repo.join(".damaian-data"), "");
        config.enable_index_watcher = false;
        if let Some(observation) = observation {
            let mut stored = profile("openai", "gpt-4.1", "https://api.openai.com", 1);
            stored
                .results
                .insert(Capability::ReasoningEffort, observation);
            config.provider_capabilities = CapabilityStore::new(vec![stored]);
        }
        let engine = WorkspaceEngine::new(config);

        let mut chat = MockModelAdapter::new("Done.");
        engine
            .chat_orchestrator
            .ask(
                &repo,
                "What is in lib.rs?",
                &[],
                &mut chat,
                &mut |_token| {},
            )
            .expect("the turn runs");
        assert_eq!(chat.requests[0].reasoning_level, expected, "chat");

        let mut edit = MockModelAdapter::new(
            "DAMAIAN_EDIT_V1\nSUMMARY: Update lib\nFILE: lib.rs\nSTATUS: modified\nCONTENT:\n\
             pub fn new() {}\nEND_FILE\nEND_PATCH\n",
        );
        engine
            .edit_orchestrator
            .propose_edit(&repo, "Update lib.rs", &[], None, &mut edit)
            .expect("the edit is proposed");
        assert_eq!(edit.requests[0].reasoning_level, expected, "edit");
        let _ = fs::remove_dir_all(repo);
    }
}
