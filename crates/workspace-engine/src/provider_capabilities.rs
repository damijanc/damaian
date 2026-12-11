//! The stored provider capability profile (spec 117 §5.1).
//!
//! A profile records what one probe observed about one provider and model,
//! against one base URL. It is data-directory state, not configuration: the
//! loader in [`crate::config`] reads it into [`crate::config::Config`], and no
//! overlay of any scope can name, set or forge it (proposal D9, requirement 9).

use crate::error::{ClientError, Result};
use crate::secret_scanner::SecretScanner;
use crate::shared_file::write_replacing;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::{Display, Formatter};
use std::fs;
use std::path::{Path, PathBuf};

/// The schema version of `provider-capabilities.json`. A file that declares
/// another version is refused rather than guessed at.
pub const CAPABILITY_STORE_VERSION: u32 = 1;

/// The profile file, under the data directory.
pub const CAPABILITY_STORE_FILE: &str = "provider-capabilities.json";

/// Reasons are redacted and then cut to this many characters, so no provider
/// response body can fill the profile, a log or the UI.
pub const MAX_REASON_CHARS: usize = 300;

/// A capability the probe can observe (proposal §5.1).
///
/// Deliberately not `#[non_exhaustive]`: a new variant must be handled
/// everywhere, including the probe's step list (#54 adds an image step by
/// adding one).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Capability {
    /// Reachable and authenticated.
    Connect,
    Streaming,
    /// Accepts `stream_options` and reports a usage object (spec 19).
    UsageReporting,
    NativeToolCall,
    ToolResultReplay,
    ParallelToolCalls,
    ReasoningEffort,
    /// Returns reasoning content and accepts it replayed.
    ReasoningContent,
}

impl Capability {
    /// Every capability a profile can carry, in the order a surface should
    /// show them.
    pub const ALL: [Capability; 8] = [
        Capability::Connect,
        Capability::Streaming,
        Capability::UsageReporting,
        Capability::NativeToolCall,
        Capability::ToolResultReplay,
        Capability::ParallelToolCalls,
        Capability::ReasoningEffort,
        Capability::ReasoningContent,
    ];
}

/// What one probe observed for one capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Observation {
    /// Tested and worked.
    Observed,
    /// Tested and failed. The reason is already redacted and truncated.
    Unsupported { reason: Reason },
    /// Tested, but the result proves nothing (for example one tool call when
    /// two were asked for), so it is not recorded as a failure.
    Inconclusive { reason: Reason },
    /// The probe did not run this step, or no probe has run at all.
    NotTested,
}

impl Observation {
    pub fn unsupported(reason: impl AsRef<str>, scanner: &SecretScanner) -> Self {
        Self::Unsupported {
            reason: Reason::new(reason, scanner),
        }
    }

    pub fn inconclusive(reason: impl AsRef<str>, scanner: &SecretScanner) -> Self {
        Self::Inconclusive {
            reason: Reason::new(reason, scanner),
        }
    }

    /// The reason attached to a non-`Observed` result, if any.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Unsupported { reason } | Self::Inconclusive { reason } => Some(reason.as_str()),
            Self::Observed | Self::NotTested => None,
        }
    }
}

/// A redacted, length-bounded reason.
///
/// The inner string is private and there is no public constructor that takes
/// one directly: every `Reason` is made through [`Reason::new`] with a
/// [`SecretScanner`], or by deserialisation, which sanitises the same way. So
/// a caller cannot store a raw provider error body, and a hand-edited file
/// cannot smuggle a credential into a profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Reason(String);

impl Reason {
    /// Redacts, then truncates. Redaction comes first so a cut cannot leave a
    /// fragment of a credential that no longer matches a pattern.
    pub fn new(text: impl AsRef<str>, scanner: &SecretScanner) -> Self {
        let redacted = scanner.redact(text.as_ref()).text;
        Self(truncate_chars(&redacted, MAX_REASON_CHARS))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Display for Reason {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Reason {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        Ok(Self::new(text, &SecretScanner::default()))
    }
}

/// Per-model limits the provider publishes, where it publishes them
/// (proposal §5.4). Unknown stays `None`, never zero.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishedLimits {
    pub context_window: Option<u32>,
    pub max_output_tokens: Option<u32>,
    /// Which endpoint supplied the figures, so a surface can say where they
    /// came from. `None` when nothing was published.
    pub source: Option<String>,
    /// What the loopback Ollama over-length check found (proposal §5.5).
    /// `None` when it did not run. Typed rather than folded into `source`, so
    /// the warning reads a recorded fact instead of matching a sentence whose
    /// wording may change; omitted when absent, so a profile without it reads
    /// back unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncation: Option<TruncationCheck>,
}

/// The outcome of the Ollama over-length check (proposal §5.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "outcome",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum TruncationCheck {
    /// The over-length request was answered with its start intact.
    NotTruncated { estimated_tokens: u64 },
    /// The prompt was cut to `limit` tokens without an error.
    TruncatedSilently { limit: u32 },
    /// Neither could be established, typically because the provider returned
    /// an error instead of truncating; §5.5 shows no warning then.
    Inconclusive { reason: Reason },
}

/// What one probe run recorded, keyed by `(provider, model, base_url)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCapabilityProfile {
    pub provider: String,
    pub model: String,
    /// Normalised the way [`crate::model::CurlModelTransport`] normalises it,
    /// so a trailing `/` or `/v1` does not make the same server look new.
    pub base_url: String,
    pub probe_version: u32,
    /// RFC 3339, UTC.
    pub probed_at: String,
    pub damaian_version: String,
    pub results: BTreeMap<Capability, Observation>,
    pub limits: PublishedLimits,
}

impl ModelCapabilityProfile {
    /// The four user-facing states (requirement 3), derived here so callers
    /// never re-derive them from the observation and the declaration.
    ///
    /// `declared` is the configuration's value for a capability that has one
    /// (native tools, usage reporting), or `None` for the rest. An
    /// `Inconclusive` result stays `Unknown`: it proved nothing, and calling
    /// it declared would invent a setting the user never made.
    pub fn state(&self, capability: Capability, declared: Option<bool>) -> CapabilityState {
        match self.results.get(&capability) {
            Some(Observation::Observed) => CapabilityState::Observed,
            Some(Observation::Unsupported { .. }) => CapabilityState::Unsupported,
            Some(Observation::Inconclusive { .. }) => CapabilityState::Unknown,
            // A missing entry means the same as an explicit `NotTested`: the
            // probe did not test it, so fall back to the declaration if one
            // exists.
            Some(Observation::NotTested) | None => {
                if declared.is_some() {
                    CapabilityState::Declared
                } else {
                    CapabilityState::Unknown
                }
            }
        }
    }

    /// A profile is stale when the running probe version differs (O4). Age
    /// never matters: discarding an old profile would silently restore the
    /// guess it replaced. A different base URL does not reach here — a lookup
    /// does not return such a profile at all.
    pub fn is_stale(&self, current_probe_version: u32) -> bool {
        self.probe_version != current_probe_version
    }
}

/// The derived state of one capability, in the four states requirement 3 keeps
/// distinct.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CapabilityState {
    /// Configuration says what this provider does; nothing has been tested.
    Declared,
    /// Tested and worked.
    Observed,
    /// Tested and failed; the profile carries the reason.
    Unsupported,
    /// Neither declared nor tested, or tested without a conclusive result.
    Unknown,
}

/// The profiles loaded from the data directory.
///
/// Keyed by `(provider, model, base_url)` (proposal D2). The base URL is
/// normalised on insert and lookup, so `https://host/v1/` and `https://host`
/// name the same server.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CapabilityStore {
    pub profiles: Vec<ModelCapabilityProfile>,
}

impl CapabilityStore {
    pub fn new(profiles: Vec<ModelCapabilityProfile>) -> Self {
        let mut store = Self::default();
        for profile in profiles {
            store.upsert(profile);
        }
        store
    }

    /// Reads the profile file. A missing file is an empty store; a file that
    /// declares a version this build does not understand is a clear error
    /// rather than a guess.
    pub fn load(data_dir: &Path) -> Result<Self> {
        let path = Self::path(data_dir);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => {
                return Err(ClientError::Io(format!(
                    "could not read the provider capability profile at {}: {error}",
                    path.display()
                )));
            }
        };
        // Read the version before the profiles, so a future file fails with a
        // version message rather than an unrelated shape error.
        let value: serde_json::Value = serde_json::from_str(&text).map_err(|error| {
            ClientError::InvalidInput(format!(
                "the provider capability profile at {} is not valid JSON: {error}",
                path.display()
            ))
        })?;
        let version = value.get("version").and_then(|value| value.as_u64());
        match version {
            Some(version) if version == u64::from(CAPABILITY_STORE_VERSION) => {}
            Some(version) => {
                return Err(ClientError::InvalidInput(format!(
                    "the provider capability profile at {} declares version {version}, \
                     and this version of Damaian supports version {CAPABILITY_STORE_VERSION}. \
                     Rerun the provider test to write a profile this version can read.",
                    path.display()
                )));
            }
            None => {
                return Err(ClientError::InvalidInput(format!(
                    "the provider capability profile at {} does not declare a version. \
                     Delete it and rerun the provider test.",
                    path.display()
                )));
            }
        }
        let file: CapabilityStoreFile = serde_json::from_value(value).map_err(|error| {
            ClientError::InvalidInput(format!(
                "the provider capability profile at {} could not be read: {error}",
                path.display()
            ))
        })?;
        Ok(Self::new(file.profiles))
    }

    /// Writes the profile file atomically: a temp file in the same directory
    /// and a rename, so a reader sees the old file or the new one, never part
    /// of either, and a failed write leaves the old file in place.
    ///
    /// Refuses to replace a file that declares a newer store version: that
    /// file was written by a newer Damaian, and a downgrade must not destroy
    /// data it cannot read. A corrupt or versionless existing file is
    /// replaceable, because the probe run that writes here is also how the
    /// user repairs it.
    pub fn save(&self, data_dir: &Path) -> Result<()> {
        let path = Self::path(data_dir);
        if let Some(version) = existing_file_version(&path)?
            && version > u64::from(CAPABILITY_STORE_VERSION)
        {
            return Err(ClientError::InvalidInput(format!(
                "the provider capability profile at {} declares version {version}, \
                 newer than this version of Damaian's {CAPABILITY_STORE_VERSION}. \
                 It was written by a newer Damaian, so this version will not overwrite it. \
                 Run that newer version to update the profile.",
                path.display()
            )));
        }
        let file = CapabilityStoreFile {
            version: CAPABILITY_STORE_VERSION,
            profiles: self.profiles.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&file).map_err(|error| {
            ClientError::Io(format!(
                "could not serialise the provider capability profile: {error}"
            ))
        })?;
        write_replacing(&path, &bytes)
    }

    /// Inserts or replaces the profile for its key. The base URL is stored in
    /// its normalised form.
    pub fn upsert(&mut self, mut profile: ModelCapabilityProfile) {
        profile.base_url = normalize_base_url(&profile.base_url);
        if let Some(existing) = self.profiles.iter_mut().find(|existing| {
            existing.provider == profile.provider
                && existing.model == profile.model
                && existing.base_url == profile.base_url
        }) {
            *existing = profile;
        } else {
            self.profiles.push(profile);
        }
    }

    /// The profile for exactly this provider, model and base URL. A profile
    /// taken against a different server is not returned at all.
    pub fn profile(
        &self,
        provider: &str,
        model: &str,
        base_url: &str,
    ) -> Option<&ModelCapabilityProfile> {
        let base_url = normalize_base_url(base_url);
        self.profiles.iter().find(|profile| {
            profile.provider == provider && profile.model == model && profile.base_url == base_url
        })
    }

    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join(CAPABILITY_STORE_FILE)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CapabilityStoreFile {
    version: u32,
    profiles: Vec<ModelCapabilityProfile>,
}

/// Normalises a base URL the way
/// [`crate::model::CurlModelTransport::chat_completions_url`] does: trailing
/// slashes and a trailing `/v1` are dropped, so the same server has one key.
pub fn normalize_base_url(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    base.strip_suffix("/v1").unwrap_or(base).to_string()
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        text.chars().take(max).collect()
    }
}

/// The version an existing profile file declares, when it is readable JSON
/// with a numeric version. A missing, corrupt or versionless file yields
/// `None`, so `save` may replace it; only a known newer version is protected.
fn existing_file_version(path: &Path) -> Result<Option<u64>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(ClientError::Io(format!(
                "could not read the provider capability profile at {}: {error}",
                path.display()
            )));
        }
    };
    let value: serde_json::Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(_) => return Ok(None),
    };
    Ok(value.get("version").and_then(|value| value.as_u64()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scanner() -> SecretScanner {
        SecretScanner::default()
    }

    #[test]
    fn a_reason_is_redacted_then_truncated() {
        let observation = Observation::unsupported(
            format!(
                "provider said Bearer abcdefghijklmnopqrstuvwxyz {}",
                "x".repeat(400)
            ),
            &scanner(),
        );
        let reason = observation.reason().expect("a reason");
        assert!(!reason.contains("abcdefghijklmnopqrstuvwxyz"));
        assert_eq!(reason.chars().count(), MAX_REASON_CHARS);
    }

    #[test]
    fn a_normalised_base_url_keeps_one_key() {
        let mut store = CapabilityStore::default();
        let mut profile = ModelCapabilityProfile {
            provider: "openai".into(),
            model: "gpt-4.1".into(),
            base_url: "https://api.openai.com/v1/".into(),
            probe_version: 1,
            probed_at: "2026-12-04T00:00:00Z".into(),
            damaian_version: "test".into(),
            results: BTreeMap::new(),
            limits: PublishedLimits::default(),
        };
        store.upsert(profile.clone());
        profile.base_url = "https://api.openai.com".into();
        store.upsert(profile);
        assert_eq!(store.profiles.len(), 1);
        assert!(
            store
                .profile("openai", "gpt-4.1", "https://api.openai.com/")
                .is_some()
        );
    }
}
