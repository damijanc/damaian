//! The provider capability profile and its store, per
//! `docs/specs/117_provider_capability_validation/proposal.md` §5.1.
//!
//! These tests cover the stored shape, the atomic file, keying by all three
//! parts, the O4 staleness rule, redaction and the four derived states. No
//! provider is called.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use workspace_engine::{
    Capability, CapabilityState, CapabilityStore, Config, ModelCapabilityProfile, Observation,
    PublishedLimits, SecretScanner, TruncationCheck,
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
