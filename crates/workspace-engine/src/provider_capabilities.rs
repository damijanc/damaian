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
    /// Accepts an image in a user message and answers from what it shows
    /// (spec 54 §5.2). Per model: one provider can serve models with and
    /// without vision.
    ImageInput,
}

impl Capability {
    /// Every capability a profile can carry, in the order a surface should
    /// show them.
    pub const ALL: [Capability; 9] = [
        Capability::Connect,
        Capability::Streaming,
        Capability::UsageReporting,
        Capability::NativeToolCall,
        Capability::ToolResultReplay,
        Capability::ParallelToolCalls,
        Capability::ReasoningEffort,
        Capability::ReasoningContent,
        Capability::ImageInput,
    ];

    /// The stable name, the same one a stored profile uses.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Connect => "connect",
            Self::Streaming => "streaming",
            Self::UsageReporting => "usageReporting",
            Self::NativeToolCall => "nativeToolCall",
            Self::ToolResultReplay => "toolResultReplay",
            Self::ParallelToolCalls => "parallelToolCalls",
            Self::ReasoningEffort => "reasoningEffort",
            Self::ReasoningContent => "reasoningContent",
            Self::ImageInput => "imageInput",
        }
    }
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
    /// The stable name of the state, without its reason.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Observed => "observed",
            Self::Unsupported { .. } => "unsupported",
            Self::Inconclusive { .. } => "inconclusive",
            Self::NotTested => "notTested",
        }
    }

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
    /// What the probe's image cost, where the image step ran, the model saw
    /// the image and the provider reported usage (spec 54 §5.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_calibration: Option<ImageCalibration>,
}

/// One image's measured cost: the prompt tokens the provider reported for the
/// same question with and without it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageCalibration {
    pub width: u32,
    pub height: u32,
    pub prompt_tokens_with_image: u64,
    pub prompt_tokens_without: u64,
}

impl ImageCalibration {
    /// The prompt tokens the image alone cost, as the provider reported them.
    pub fn image_tokens(&self) -> u64 {
        self.prompt_tokens_with_image
            .saturating_sub(self.prompt_tokens_without)
    }
}

impl ModelCapabilityProfile {
    /// What the test found for `capability`. A missing entry means the same as
    /// an explicit `NotTested`.
    pub fn observation(&self, capability: Capability) -> &Observation {
        self.results
            .get(&capability)
            .unwrap_or(&Observation::NotTested)
    }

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

/// The pixels per token assumed when image support is allowed and the provider
/// sets no `image_token_rule` (spec 54 O3). It estimates above OpenAI's tile
/// rule for screenshot-sized images and above the 1.2-per-patch rule's roughly
/// 853 pixels per token, so an unknown provider's estimate errs towards the
/// budget.
pub const DEFAULT_IMAGE_PIXELS_PER_TOKEN: u32 = 750;

/// The figures OpenAI publishes for its two image-counting rules (spec 54 O3,
/// from the images-and-vision guide as checked on 2026-12-11).
const PATCH_SIDE: u64 = 32;
const MAX_PATCHES: u64 = 30_000;
const TILE_FIT_SIDE: u64 = 2048;
const TILE_SHORT_SIDE: u64 = 768;
const TILE_SIDE: u64 = 512;

/// How a provider counts an image's input tokens (spec 54 §5.6, O3).
///
/// Written in configuration as the formula's name and figures, optionally
/// followed by a lower bound and/or a cap: `pixels_per_token 750`,
/// `fixed 1024`, `patches 1.2`, `tiles 85 170`,
/// `pixels_per_token 1600 min_tokens 184 max_tokens 1024`. [`Display`] writes
/// the same form, so the rule round-trips through the config file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageTokenRule {
    pub formula: ImageTokenFormula,
    /// A lower bound on any formula's result, for a provider that charges a
    /// minimum for even a tiny image (DeepSeek charges 184 tokens; proposal
    /// §7).
    pub min_tokens: Option<u32>,
    /// An upper bound on any formula's result, for a provider that documents
    /// one (DeepSeek counts at most 1024 per image).
    pub max_tokens: Option<u32>,
}

/// The formula part of an [`ImageTokenRule`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageTokenFormula {
    /// `ceil(width × height / N)`.
    PixelsPerToken(u32),
    /// The same figure for every image.
    Fixed(u32),
    /// OpenAI's current rule: `ceil(w/32) × ceil(h/32)` patches, at most
    /// 30,000, times the model's multiplier, rounded up. The multiplier is
    /// held in thousandths so 1.2 is exact and `1000 × 1.2` is 1200, not 1201.
    Patches { multiplier_milli: u32 },
    /// OpenAI's older rule: fit within 2048 px, scale the short side down to
    /// 768 px, then `base + per_tile × ` the number of 512 px tiles.
    Tiles { base: u32, per_tile: u32 },
}

impl Default for ImageTokenRule {
    fn default() -> Self {
        Self {
            formula: ImageTokenFormula::PixelsPerToken(DEFAULT_IMAGE_PIXELS_PER_TOKEN),
            min_tokens: None,
            max_tokens: None,
        }
    }
}

impl ImageTokenRule {
    pub fn fixed(tokens: u32) -> Self {
        Self {
            formula: ImageTokenFormula::Fixed(tokens),
            min_tokens: None,
            max_tokens: None,
        }
    }

    /// The estimated input tokens for one image of the stored dimensions.
    ///
    /// Computed on the stored (already normalised) size. Providers that resize
    /// before counting only ever shrink the image, so this errs high.
    pub fn estimate(&self, width: u32, height: u32) -> u64 {
        let (width, height) = (u64::from(width), u64::from(height));
        let estimate = match self.formula {
            ImageTokenFormula::PixelsPerToken(pixels) => {
                (width * height).div_ceil(u64::from(pixels.max(1)))
            }
            ImageTokenFormula::Fixed(tokens) => u64::from(tokens),
            ImageTokenFormula::Patches { multiplier_milli } => {
                let patches =
                    (width.div_ceil(PATCH_SIDE) * height.div_ceil(PATCH_SIDE)).min(MAX_PATCHES);
                (patches * u64::from(multiplier_milli)).div_ceil(1000)
            }
            ImageTokenFormula::Tiles { base, per_tile } => {
                let (width, height) = tile_dimensions(width, height);
                let tiles = width.div_ceil(TILE_SIDE) * height.div_ceil(TILE_SIDE);
                u64::from(base) + u64::from(per_tile) * tiles
            }
        };
        let estimate = match self.min_tokens {
            Some(floor) => estimate.max(u64::from(floor)),
            None => estimate,
        };
        match self.max_tokens {
            Some(cap) => estimate.min(u64::from(cap)),
            None => estimate,
        }
    }

    /// Whether a measured image cost differs from this rule's estimate for the
    /// same image by more than a quarter of the estimate (spec 54 §5.6). A
    /// difference of exactly a quarter does not count.
    pub fn differs_by_more_than_a_quarter(&self, width: u32, height: u32, measured: u64) -> bool {
        let estimate = self.estimate(width, height);
        measured.abs_diff(estimate).saturating_mul(4) > estimate
    }

    /// Parses the configuration form described on [`ImageTokenRule`]. The
    /// error names the accepted forms, so a mistyped rule says how to fix it.
    pub fn parse(text: &str) -> std::result::Result<Self, String> {
        let words: Vec<&str> = text.split_whitespace().collect();
        let options_start = words
            .iter()
            .position(|word| *word == "min_tokens" || *word == "max_tokens")
            .unwrap_or(words.len());
        let formula_words = &words[..options_start];
        let mut min_tokens = None;
        let mut max_tokens = None;
        let mut options = &words[options_start..];
        while !options.is_empty() {
            let (name, value, rest) = match options {
                [name, value, rest @ ..] if *name == "min_tokens" || *name == "max_tokens" => {
                    (*name, *value, rest)
                }
                _ => return Err(rule_syntax_error(text)),
            };
            let slot = if name == "min_tokens" {
                &mut min_tokens
            } else {
                &mut max_tokens
            };
            if slot.is_some() {
                return Err(format!("{name} appears more than once in `{text}`"));
            }
            *slot = Some(parse_whole(value, name)?);
            options = rest;
        }
        if let (Some(min), Some(max)) = (min_tokens, max_tokens)
            && min > max
        {
            return Err(format!(
                "min_tokens {min} must not be greater than max_tokens {max}"
            ));
        }
        let formula = match formula_words {
            ["pixels_per_token", pixels] => {
                let pixels = parse_whole(pixels, "pixels_per_token")?;
                if pixels == 0 {
                    return Err("pixels_per_token must be greater than 0".to_string());
                }
                ImageTokenFormula::PixelsPerToken(pixels)
            }
            ["fixed", tokens] => ImageTokenFormula::Fixed(parse_whole(tokens, "fixed")?),
            ["patches", multiplier] => {
                let multiplier_milli = parse_milli(multiplier)?;
                if multiplier_milli == 0 {
                    return Err("the patches multiplier must be greater than 0".to_string());
                }
                ImageTokenFormula::Patches { multiplier_milli }
            }
            ["tiles", base, per_tile] => ImageTokenFormula::Tiles {
                base: parse_whole(base, "the tiles base")?,
                per_tile: parse_whole(per_tile, "the tiles per-tile figure")?,
            },
            _ => return Err(rule_syntax_error(text)),
        };
        Ok(Self {
            formula,
            min_tokens,
            max_tokens,
        })
    }
}

impl Display for ImageTokenRule {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self.formula {
            ImageTokenFormula::PixelsPerToken(pixels) => {
                write!(formatter, "pixels_per_token {pixels}")?
            }
            ImageTokenFormula::Fixed(tokens) => write!(formatter, "fixed {tokens}")?,
            ImageTokenFormula::Patches { multiplier_milli } => {
                let whole = multiplier_milli / 1000;
                let fraction = multiplier_milli % 1000;
                if fraction == 0 {
                    write!(formatter, "patches {whole}")?
                } else {
                    let digits = format!("{fraction:03}");
                    write!(
                        formatter,
                        "patches {whole}.{}",
                        digits.trim_end_matches('0')
                    )?
                }
            }
            ImageTokenFormula::Tiles { base, per_tile } => {
                write!(formatter, "tiles {base} {per_tile}")?
            }
        }
        if let Some(floor) = self.min_tokens {
            write!(formatter, " min_tokens {floor}")?;
        }
        if let Some(cap) = self.max_tokens {
            write!(formatter, " max_tokens {cap}")?;
        }
        Ok(())
    }
}

/// The tile rule's two scaling steps: fit within a 2048 px square, then bring
/// the short side down to 768 px. As OpenAI's guide states them, neither step
/// enlarges an image and a scaled side is rounded down; a side never reaches 0,
/// so a very thin image still counts as a row of tiles.
fn tile_dimensions(width: u64, height: u64) -> (u64, u64) {
    let shrink = |(width, height): (u64, u64), side: u64, limit: u64| {
        if side <= limit {
            return (width, height);
        }
        let scale = |value: u64| {
            if value == 0 {
                0
            } else {
                (value * limit / side).max(1)
            }
        };
        (scale(width), scale(height))
    };
    let fitted = shrink((width, height), width.max(height), TILE_FIT_SIDE);
    shrink(fitted, fitted.0.min(fitted.1), TILE_SHORT_SIDE)
}

fn parse_whole(text: &str, what: &str) -> std::result::Result<u32, String> {
    text.parse::<u32>()
        .map_err(|_| format!("{what} must be a whole number, not `{text}`"))
}

/// A positive decimal with at most three fractional digits, in thousandths.
fn parse_milli(text: &str) -> std::result::Result<u32, String> {
    let invalid = || {
        format!("the patches multiplier must be a number with at most three decimals, not `{text}`")
    };
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if whole.is_empty()
        || fraction.len() > 3
        || !whole.bytes().all(|byte| byte.is_ascii_digit())
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(invalid());
    }
    let whole: u32 = whole.parse().map_err(|_| invalid())?;
    let fraction: u32 = format!("{fraction:0<3}").parse().map_err(|_| invalid())?;
    whole
        .checked_mul(1000)
        .and_then(|milli| milli.checked_add(fraction))
        .ok_or_else(invalid)
}

fn rule_syntax_error(text: &str) -> String {
    format!(
        "`{text}` is not an image token rule. Use one of `pixels_per_token N`, `fixed N`, \
         `patches MULTIPLIER` or `tiles BASE PER_TILE`, optionally followed by `min_tokens N` \
         and/or `max_tokens N`"
    )
}

/// Whether an image may be attached for one provider and model, and if so on
/// whose word and at what estimated cost (spec 54 §5.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageInputPermission {
    Allowed {
        source: ImageInputSource,
        /// The provider's rule, or the O3 default when it sets none.
        rule: ImageTokenRule,
    },
    /// Not allowed. The reason is written for the user and is shown as is.
    Refused { reason: String },
}

impl ImageInputPermission {
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allowed { .. })
    }
}

/// What an [`ImageInputPermission::Allowed`] rests on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageInputSource {
    /// The probe sent the synthetic image and the model described it.
    Observed,
    /// The provider declares `supports_image_input = true` and no probe has
    /// found it unsupported.
    Declared,
}

/// Spec 54 §5.2's combination rule over one profile and one declaration.
/// Callers go through [`crate::Config::image_input`], which finds both.
///
/// Observed allows; declared `true` and not observed unsupported allows;
/// everything else refuses. An observation outranks the declaration in both
/// directions, and an inconclusive result is no better than none.
pub(crate) fn image_input_permission(
    provider_id: &str,
    provider_label: &str,
    model: &str,
    profile: Option<&ModelCapabilityProfile>,
    declared: Option<bool>,
    rule: Option<ImageTokenRule>,
) -> ImageInputPermission {
    let observation = profile.and_then(|profile| profile.results.get(&Capability::ImageInput));
    let allowed = |source| ImageInputPermission::Allowed {
        source,
        rule: rule.unwrap_or_default(),
    };
    let refused = |reason: String| ImageInputPermission::Refused { reason };
    let key = format!("model_provider.{provider_id}.supports_image_input");
    match observation {
        Some(Observation::Observed) => allowed(ImageInputSource::Observed),
        Some(Observation::Unsupported { reason }) => {
            let date = profile
                .map(|profile| profile.probed_at.get(..10).unwrap_or(&profile.probed_at))
                .unwrap_or_default();
            refused(format!(
                "{model} on {provider_label} does not accept images. The provider test on \
                 {date} reported: {reason}"
            ))
        }
        inconclusive_or_untested => match (declared, inconclusive_or_untested) {
            (Some(true), _) => allowed(ImageInputSource::Declared),
            (Some(false), _) => refused(format!(
                "{provider_label} is configured not to accept images ({key} = false)."
            )),
            (None, Some(Observation::Inconclusive { reason })) => refused(format!(
                "The provider test could not establish whether {model} on {provider_label} \
                 accepts images ({reason}). Run the test again, or set {key} = true if you \
                 know it does."
            )),
            (None, _) => refused(format!(
                "Damaian does not know whether {model} on {provider_label} accepts images: \
                 it has not been tested, and {key} is not set. Run the provider test with the \
                 image step, or set {key} = true if you know it does."
            )),
        },
    }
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
            image_calibration: None,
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
