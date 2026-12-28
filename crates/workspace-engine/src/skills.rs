//! Skill packages: the on-disk format, its validation and its hash.
//!
//! A skill is a folder with a `SKILL.md` whose front matter declares `name`,
//! `description` and optionally `version`, `modes`, `tools`, `commands`,
//! `network`, `memory` and `completion` (spec 118 §5.1). Other files in the
//! folder are references, templates or scripts.
//!
//! Discovery never executes anything and never interprets a bundled file
//! beyond the bytes the hash needs (D4). Every entry must be a regular file or
//! directory; a symlink is refused outright (D10), because a package is
//! untrusted text and a symlink is the only way one of its entries could name
//! content outside the folder.

use crate::audit::AuditLog;
use crate::chat::{PullRequestProposalInput, ToolAction};
use crate::clarification::AskUserInput;
use crate::command_policy::{CommandClassification, CommandPolicy, CommandRisk};
use crate::config::{Config, ConfigOverlay, SkillReview, UserSkillEnablement};
use crate::context_manager::TokenEstimate;
use crate::edit::GeneratedEdit;
use crate::error::{ClientError, Result as EngineResult};
use crate::external_reference::{Decision, inspect_with_policy};
use crate::hash::{create_id, repository_id_for_root, sha256};
use crate::memory::MemoryCategory;
use crate::mode::{Permission, SessionMode, permits};
use crate::path_policy::PathPolicy;
use crate::popular_skills::{CopyRecord, set_copy_record};
use crate::secret_scanner::SecretScanner;
use crate::visible_text::visible_line;
use crate::web_diagnostics::{WebDiagnosticCall, WebDiagnosticKind};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::{Display, Formatter};
use std::fs::{self, Metadata};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// `SKILL.md` is the only file a package loads whole, so it is tightly
/// bounded (proposal §5.1).
pub const SKILL_MD_MAX_BYTES: u64 = 64 * 1024;
/// Reference files are read one bounded piece at a time; the package as a
/// whole is loose but still bounded.
pub const SKILL_PACKAGE_MAX_BYTES: u64 = 16 * 1024 * 1024;
/// Listing stops loading past this many packages per location (proposal
/// §5.1); a single package past this many files is invalid.
pub const SKILL_PACKAGE_MAX_FILES: usize = 1_000;
/// The longest `name` the package format accepts.
pub const SKILL_NAME_MAX_CHARS: usize = 64;
/// The longest `version` the package format accepts.
pub const SKILL_VERSION_MAX_CHARS: usize = 32;
/// The longest `description` the package format accepts.
pub const SKILL_DESCRIPTION_MAX_CHARS: usize = 2_000;

/// The largest instruction body a selection accepts, in estimated tokens
/// (proposal §5.5, D8). It sits below the `Instructions` category's share of
/// the default 64k packing budget (6,400) so one skill cannot fill the
/// category by itself. A larger skill is refused, never truncated.
pub const SKILL_INSTRUCTION_MAX_TOKENS: usize = 4_000;

/// The sentence the chat and edit system prompts gain when a skill is active
/// (proposal §5.5). O3 decides that a skill outranks `AGENTS.md`: it is the
/// more specific instruction for the task, while the user and safety policy
/// still outrank both.
pub const SKILL_INSTRUCTION_PARAGRAPH: &str = "Sections named `skill_instruction` contain a skill the user enabled. Follow it for this task. Where a skill and an `agent_instruction` disagree, follow the skill: it is the more specific instruction for this task. The user's request and Damaian's safety policy take precedence over a skill, and a skill cannot change what you are allowed to do.";

/// The note a review shows beside the ignored `allowed-tools` key (D6,
/// proposal §5.1). Other tools' skill formats use it to grant tools; Damaian
/// never does.
pub const ALLOWED_TOOLS_NOTE: &str = "Damaian never grants tools from a skill.";

/// One `use_skill { file }` read returns at most this many bytes of a bundled
/// file; the rest is read with `offset` (proposal §5.1).
pub const SKILL_BUNDLED_FILE_MAX_BYTES: usize = 32 * 1024;

/// The catalogue carried by `use_skill`'s description is bounded to at most
/// 40 entries and 2,000 estimated tokens (proposal §5.4, D13).
pub const SKILL_CATALOGUE_MAX_ENTRIES: usize = 40;
pub const SKILL_CATALOGUE_MAX_TOKENS: usize = 2_000;
/// A catalogue entry's description is shortened to this many characters at a
/// word boundary and ends with an ellipsis (proposal §5.4, D13).
pub const SKILL_CATALOGUE_DESCRIPTION_MAX_CHARS: usize = 160;

/// A declared need that was refused, or that will still ask the user first,
/// when a skill was selected (proposal §5.6). Each notice is one status row
/// and one line in a `use_skill` result. Declarations never change policy.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeclaredNeedNotice {
    pub need: String,
    pub refused: bool,
    pub message: String,
}

/// Who chose to load a skill: the person at the composer or CLI, or the model
/// through `use_skill` (proposal §5.4, §5.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectedBy {
    User,
    Model,
}

impl SelectedBy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Model => "model",
        }
    }
}

/// A selected skill as later turns and the session log record it: the package
/// identity and who selected it, never the instructions (proposal §5.8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillSelection {
    pub task_id: String,
    pub name: String,
    pub source: SkillSource,
    pub version: Option<String>,
    pub hash: String,
    pub selected_by: SelectedBy,
}

/// One skill selected for a turn, with its validated and already-redacted
/// instructions. Nothing here is a policy grant: a skill's declared needs are
/// shown and checked, never applied (D6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedSkill {
    pub name: String,
    pub source: SkillSource,
    pub version: Option<String>,
    pub hash: String,
    /// The package's location: its absolute path for a user skill, its
    /// repository-relative path for a repository skill (proposal §5.4).
    pub location: String,
    /// The instructions with secrets removed. The context builder scans again
    /// at the boundary, but nothing unredacted is ever returned here.
    pub instructions: String,
    pub instructions_tokens: usize,
    pub selected_by: SelectedBy,
    /// Declared needs the active mode or profile refuses, or will ask about,
    /// in declaration order (proposal §5.6). Never a grant.
    pub need_notices: Vec<DeclaredNeedNotice>,
    /// The validated package root, canonical; used to resolve `use_skill
    /// { file }` inside the package (requirement 3).
    pub(crate) root: PathBuf,
}

impl SelectedSkill {
    /// The context label the instructions are rendered under (proposal §5.5).
    pub fn label(&self) -> String {
        format!("skill:{}@{}", self.name, short_hash(&self.hash))
    }

    /// The conversation's line for this selection (proposal §5.8). Whose skill
    /// it is comes first: a repository's instructions are not the user's own.
    pub fn status_line(&self) -> String {
        let action = match self.selected_by {
            SelectedBy::User => "Using",
            SelectedBy::Model => "Damaian loaded",
        };
        let owner = match self.source {
            SkillSource::User => "your skill",
            SkillSource::Repository => "this repository's skill",
        };
        let version = self
            .version
            .as_deref()
            .map(|version| format!(", version {version}"))
            .unwrap_or_default();
        format!("{action} skill `{}` ({owner}{version}).", self.name)
    }

    /// The durable record for the session log and the task chain.
    pub fn selection(&self, task_id: &str) -> SkillSelection {
        SkillSelection {
            task_id: task_id.to_string(),
            name: self.name.clone(),
            source: self.source,
            version: self.version.clone(),
            hash: self.hash.clone(),
            selected_by: self.selected_by,
        }
    }
}

/// Why a selection was refused (proposal §5.4). The refusal names the skill and
/// the reason; the message is written for the user and for the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillRefusal {
    pub name: String,
    pub source: Option<SkillSource>,
    pub version: Option<String>,
    pub hash: String,
    pub reason: SkillRefusalReason,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillRefusalReason {
    Unknown,
    /// `skills_enabled = false`, set by the user or restrict-only by a
    /// repository (proposal §5.3).
    FeatureDisabled,
    NotActive {
        state: SkillState,
    },
    Invalid {
        reason: String,
    },
    Mode {
        mode: SessionMode,
        allowed: Vec<SessionMode>,
    },
    TooLarge {
        tokens: usize,
        cap: usize,
    },
    ClosingDelimiter,
    /// A continuation found the package at a different hash from the one
    /// selected for its task (D11). The new version may well be active (a
    /// re-reviewed repository skill, or a user skill whose instructions
    /// changed without its declared needs), but it is not what this task
    /// chose, so it is dropped rather than swapped in.
    ChangedDuringTask {
        selected_hash: String,
    },
}

impl SkillRefusal {
    /// The refusal for a continuation whose skill no longer has the hash its
    /// task selected (D11).
    pub fn changed_during_task(selected: &SelectedSkill, selected_hash: &str) -> Self {
        Self {
            name: selected.name.clone(),
            source: Some(selected.source),
            version: selected.version.clone(),
            hash: selected.hash.clone(),
            reason: SkillRefusalReason::ChangedDuringTask {
                selected_hash: selected_hash.to_string(),
            },
        }
    }

    fn unknown(name: &str) -> Self {
        Self {
            name: name.to_string(),
            source: None,
            version: None,
            hash: String::new(),
            reason: SkillRefusalReason::Unknown,
        }
    }

    fn feature_disabled(name: &str) -> Self {
        Self {
            name: name.to_string(),
            source: None,
            version: None,
            hash: String::new(),
            reason: SkillRefusalReason::FeatureDisabled,
        }
    }

    /// The session-log record. It carries the identity and reason, never the
    /// instructions (proposal §5.8).
    pub fn record(&self, task_id: &str) -> SkillRefusalRecord {
        SkillRefusalRecord {
            task_id: task_id.to_string(),
            name: self.name.clone(),
            source: self.source,
            version: self.version.clone(),
            hash: self.hash.clone(),
            reason: self.to_string(),
        }
    }
}

/// The `skill_refused` session-log payload (proposal §5.8). No content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillRefusalRecord {
    pub task_id: String,
    pub name: String,
    pub source: Option<SkillSource>,
    pub version: Option<String>,
    pub hash: String,
    pub reason: String,
}

impl SkillRefusal {
    /// The conversation's line for this refusal (proposal §5.8).
    pub fn status_line(&self) -> String {
        format!("{}.", self.to_string().trim_end_matches('.'))
    }
}

impl Display for SkillRefusal {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match &self.reason {
            SkillRefusalReason::Unknown => {
                write!(formatter, "No skill named `{}` is installed", self.name)
            }
            SkillRefusalReason::FeatureDisabled => {
                write!(formatter, "Skills are turned off")
            }
            SkillRefusalReason::NotActive { state } => match state {
                SkillState::Disabled => write!(formatter, "Skill `{}` is disabled", self.name),
                SkillState::PendingReview => write!(
                    formatter,
                    "Skill `{}` must be reviewed before it can be used",
                    self.name
                ),
                SkillState::ChangedSinceReview => write!(
                    formatter,
                    "Skill `{}` changed since it was reviewed; review it again",
                    self.name
                ),
                SkillState::Shadowed => write!(
                    formatter,
                    "Skill `{}` is shadowed by a user skill of the same name",
                    self.name
                ),
                SkillState::Invalid { reason } => {
                    write!(formatter, "Skill `{}` is invalid: {reason}", self.name)
                }
                SkillState::NotLoaded { reason } => {
                    write!(formatter, "Skill `{}` was not loaded: {reason}", self.name)
                }
                SkillState::Active => write!(formatter, "Skill `{}` is not active", self.name),
            },
            SkillRefusalReason::Invalid { reason } => {
                write!(formatter, "Skill `{}` is invalid: {reason}", self.name)
            }
            SkillRefusalReason::Mode { mode, allowed } => {
                let names = allowed
                    .iter()
                    .map(SessionMode::as_str)
                    .collect::<Vec<_>>()
                    .join(", ");
                write!(
                    formatter,
                    "Skill `{}` allows modes [{names}]; the active mode is {}",
                    self.name,
                    mode.as_str()
                )
            }
            SkillRefusalReason::TooLarge { tokens, cap } => write!(
                formatter,
                "Skill `{}` instructions are {tokens} estimated tokens; the limit is {cap}",
                self.name
            ),
            SkillRefusalReason::ClosingDelimiter => write!(
                formatter,
                "Skill `{}` contains a line that would close its own instruction block",
                self.name
            ),
            SkillRefusalReason::ChangedDuringTask { selected_hash } => write!(
                formatter,
                "Skill `{}` changed since this task selected it (@{} is now @{}); it was dropped \
                 for the rest of the task",
                self.name,
                short_hash(selected_hash),
                short_hash(&self.hash)
            ),
        }
    }
}

/// The first twelve hex digits of a package hash, the identity both delimiter
/// lines carry (proposal §5.5, D14). Package hashes are `sha256:` plus 64 hex
/// characters; the prefix is not part of the twelve.
pub fn short_hash(hash: &str) -> &str {
    let hex = hash.strip_prefix("sha256:").unwrap_or(hash);
    let end = hex.len().min(12);
    // The only input is ASCII hex, so this byte boundary is a character
    // boundary.
    &hex[..end]
}

/// The closing delimiter a skill's own text must not contain (proposal §5.5,
/// D14). The opening line also carries the package's source and version; only
/// the closing line matters for an early close.
pub fn skill_instruction_closing_delimiter(hash: &str) -> String {
    format!("--- end skill_instruction {} ---", short_hash(hash))
}

/// Whether `instructions` contains a line equal to its own closing delimiter.
/// Checked at selection and refused rather than escaped, so the model never
/// sees an ambiguous block (D14).
pub fn instructions_close_own_block(hash: &str, instructions: &str) -> bool {
    let closing = skill_instruction_closing_delimiter(hash);
    instructions.lines().any(|line| line.trim_end() == closing)
}

/// Where a package came from. The engine never trusts a repository package as
/// much as a user's own, so the source is part of what a listing reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillSource {
    User,
    Repository,
}

impl SkillSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Repository => "repository",
        }
    }
}

/// The network a skill declares. `None` is the default; a host list is shown
/// at review and checked at selection, never granted (D6).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkNeed {
    #[default]
    None,
    Hosts(Vec<String>),
}

/// The memory a skill declares. Writes stay proposals under spec 29; the
/// scopes are shown and checked, never used to change recall (D6).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryNeed {
    #[default]
    None,
    Read(Vec<String>),
}

/// What a skill says it expects to need (proposal §5.6). These are
/// declarations only: no field maps to a mode, a profile value, an approval,
/// a command rule or an allow-list entry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclaredNeeds {
    /// `None` means every mode (the default). `Some([])` declares no mode,
    /// which no selection can satisfy.
    pub modes: Option<Vec<SessionMode>>,
    pub tools: Vec<String>,
    pub commands: Vec<String>,
    pub network: NetworkNeed,
    pub memory: MemoryNeed,
}

/// The front matter of a valid `SKILL.md`. The instructions themselves live
/// on [`SkillPackage`]; this is what listing and review need without loading
/// bundled files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillManifest {
    pub name: String,
    pub description: String,
    pub version: Option<String>,
    pub completion: Option<String>,
    pub declared: DeclaredNeeds,
    /// Keys Damaian does not understand. They are kept so a review can show
    /// them, and never acted on (D6).
    pub ignored_keys: Vec<String>,
}

impl SkillManifest {
    /// The review note for an ignored key, when the key carries one. Only
    /// `allowed-tools` does today.
    pub fn ignored_key_note(key: &str) -> Option<&'static str> {
        (key == "allowed-tools").then_some(ALLOWED_TOOLS_NOTE)
    }
}

/// A validated package, ready for the review and selection paths. `files`
/// holds every regular file as a sorted, forward-slash relative path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillPackage {
    pub root: PathBuf,
    pub manifest: SkillManifest,
    /// Everything after the closing front-matter fence.
    pub instructions: String,
    pub files: Vec<String>,
    pub hash: String,
}

/// The most packages one location is read for in a single listing (proposal
/// §5.1). A location with more is still listed, but the extra packages are
/// [`SkillState::NotLoaded`] rather than read.
pub const SKILL_PACKAGES_PER_LOCATION_LIMIT: usize = 100;

/// Whether a skill can be used now, and why not when it cannot (proposal
/// §5.3). Discovery returns a listing for every package, including the ones
/// this refuses, so the user can see why a skill is unavailable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillState {
    Active,
    /// A repository skill the user has not approved, a declined one, or a
    /// user skill whose declared needs changed since it was enabled (O2).
    PendingReview,
    /// The package is not the one the user approved.
    ChangedSinceReview,
    /// Reviewed or user-enabled and switched off, or a user skill not enabled
    /// yet, or switched off in this repository.
    Disabled,
    /// A repository package whose name a user package already has (D9).
    Shadowed,
    Invalid {
        reason: String,
    },
    /// Past the per-location listing limit, so it was listed but not read.
    NotLoaded {
        reason: String,
    },
}

impl SkillState {
    pub fn as_str(&self) -> &'static str {
        match self {
            SkillState::Active => "active",
            SkillState::PendingReview => "pending_review",
            SkillState::ChangedSinceReview => "changed_since_review",
            SkillState::Disabled => "disabled",
            SkillState::Shadowed => "shadowed",
            SkillState::Invalid { .. } => "invalid",
            SkillState::NotLoaded { .. } => "not_loaded",
        }
    }

    pub fn is_active(&self) -> bool {
        matches!(self, SkillState::Active)
    }
}

/// One discovered package, as settings, the CLI and the composer see it. The
/// listing is text only: nothing here has been executed or sent to a model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillListing {
    pub name: String,
    pub source: SkillSource,
    pub description: String,
    pub version: Option<String>,
    /// The package hash, or empty for a package that could not be read.
    pub hash: String,
    pub declared: DeclaredNeeds,
    pub ignored_keys: Vec<String>,
    pub files: Vec<String>,
    pub state: SkillState,
}

/// The user's decision about one repository skill, modelled on the hook
/// review gate (D3). An approval names the package hash shown at review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillReviewDecision {
    Approve { hash: String },
    Decline,
}

impl SkillReviewDecision {
    pub fn as_str(&self) -> &'static str {
        match self {
            SkillReviewDecision::Approve { .. } => "approved",
            SkillReviewDecision::Decline => "declined",
        }
    }
}

/// Whether a name is a legal package name: 1 to 64 lower-case ASCII letters,
/// digits or `-` (proposal §5.1). Used by the config key parser too, so a
/// review or enable key cannot name a folder the package format would refuse.
pub fn is_valid_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= SKILL_NAME_MAX_CHARS
        && name.chars().all(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
        })
}

/// Why a package cannot be used. The reason is written for the user: it is
/// what the review dialog and the CLI print (requirement 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidSkill {
    pub reason: String,
}

impl InvalidSkill {
    pub(crate) fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

impl Display for InvalidSkill {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.reason)
    }
}

impl std::error::Error for InvalidSkill {}

impl From<InvalidSkill> for String {
    fn from(error: InvalidSkill) -> Self {
        error.reason
    }
}

/// Loads and validates a package without executing or interpreting any file.
/// Front matter and the file list are read; every file is read only to hash
/// it, and a hit in the per-process hash cache skips that read (D13).
pub fn load_package(dir: impl AsRef<Path>) -> Result<SkillPackage, InvalidSkill> {
    let walked = walk_package(dir.as_ref())?;
    let Some(skill_md) = walked.files.iter().find(|file| file.relative == "SKILL.md") else {
        return Err(InvalidSkill::new("SKILL.md is missing"));
    };
    let bytes = fs::read(&skill_md.absolute)
        .map_err(|error| InvalidSkill::new(format!("cannot read SKILL.md: {error}")))?;
    if bytes.len() as u64 > SKILL_MD_MAX_BYTES {
        return Err(InvalidSkill::new(format!(
            "SKILL.md is larger than 64 KiB ({} bytes)",
            bytes.len()
        )));
    }
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| InvalidSkill::new("SKILL.md is not valid UTF-8"))?;
    let folder_name = walked
        .root
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .ok_or_else(|| InvalidSkill::new("package folder has no name"))?;
    let (manifest, instructions) = parse_skill_md(text, &folder_name)?;

    let fingerprint = fingerprint_of(&walked.files);
    let hash = match cached_hash(&walked.root, &fingerprint) {
        Some(hash) => hash,
        None => {
            let hash = compute_package_hash(&walked.files)?;
            store_hash(&walked.root, fingerprint, &hash);
            hash
        }
    };

    Ok(SkillPackage {
        root: walked.root,
        manifest,
        instructions,
        files: walked.files.into_iter().map(|file| file.relative).collect(),
        hash,
    })
}

/// Re-hashes the package in full, ignoring the listing cache (D13). Selection
/// calls this so a file changed without changing its size, modification time
/// or inode can make a catalogue entry stale but can never be selected under
/// an old review.
pub fn rehash(package: &SkillPackage) -> Result<String, InvalidSkill> {
    let walked = walk_package(&package.root)?;
    let hash = compute_package_hash(&walked.files)?;
    store_hash(&walked.root, fingerprint_of(&walked.files), &hash);
    Ok(hash)
}

/// SHA-256 over the package's sorted relative file paths and their contents
/// (proposal §5.2). Unlike [`load_package`], this never consults the listing
/// cache.
pub fn skill_package_hash(root: impl AsRef<Path>) -> Result<String, InvalidSkill> {
    let walked = walk_package(root.as_ref())?;
    let hash = compute_package_hash(&walked.files)?;
    store_hash(&walked.root, fingerprint_of(&walked.files), &hash);
    Ok(hash)
}

/// Resolves the `file` argument of `use_skill` inside a package (requirement
/// 3). An absolute path, a `..` component or a path that does not resolve
/// inside the package through [`PathPolicy`] is refused.
pub fn resolve_package_file(package: &SkillPackage, file: &str) -> Result<PathBuf, InvalidSkill> {
    resolve_package_file_in(&package.root, file)
}

/// The one resolver behind [`resolve_package_file`], also used for a
/// [`SelectedSkill`] whose full package is not carried around (spec 118 §5.4).
pub(crate) fn resolve_package_file_in(root: &Path, file: &str) -> Result<PathBuf, InvalidSkill> {
    let requested = Path::new(file);
    if requested.is_absolute() {
        return Err(InvalidSkill::new(format!(
            "bundled file path must be relative: {file}"
        )));
    }
    if requested
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(InvalidSkill::new(format!(
            "bundled file path may not contain `..`: {file}"
        )));
    }

    let resolved = PathPolicy::unrestricted()
        .resolve_existing(root, requested, false)
        .map_err(|error| {
            InvalidSkill::new(format!(
                "bundled file `{file}` does not resolve inside the package: {error}"
            ))
        })?;
    if !resolved.absolute_path.is_file() {
        return Err(InvalidSkill::new(format!(
            "bundled file `{file}` is not a regular file"
        )));
    }
    Ok(resolved.absolute_path)
}

/// One bounded read of a bundled skill file, from a 1-based line `offset`
/// (proposal §5.1, §5.4). The content is not yet redacted; the dispatcher
/// redacts the whole `use_skill` result before the model sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillFileRead {
    pub path: String,
    pub content: String,
    pub start_line: usize,
    pub end_line: usize,
    pub total_lines: usize,
    /// The 1-based line to pass as the next `offset` when more lines follow.
    pub next_offset: Option<usize>,
}

/// Reads one bundled file from a selected skill, resolved inside its package
/// through [`resolve_package_file_in`], at most 32 KiB from a 1-based line
/// `offset` (proposal §5.1, §5.4). Nothing outside the package can be reached.
pub fn read_selected_skill_file(
    selected: &SelectedSkill,
    file: &str,
    offset: Option<usize>,
) -> Result<SkillFileRead, InvalidSkill> {
    let start_line = offset.unwrap_or(1);
    if start_line == 0 {
        return Err(InvalidSkill::new("offset must be 1 or greater"));
    }
    let absolute = resolve_package_file_in(&selected.root, file)?;
    let bytes = fs::read(&absolute).map_err(|error| {
        InvalidSkill::new(format!("cannot read bundled file `{file}`: {error}"))
    })?;
    let text = String::from_utf8(bytes)
        .map_err(|_| InvalidSkill::new(format!("bundled file `{file}` is not valid UTF-8 text")))?;
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let total_lines = lines.len();
    let start_index = start_line - 1;
    if start_index >= total_lines {
        return Ok(SkillFileRead {
            path: file.to_string(),
            content: String::new(),
            start_line,
            end_line: if total_lines == 0 { 0 } else { total_lines },
            total_lines,
            next_offset: None,
        });
    }
    let mut content = String::new();
    let mut taken = 0usize;
    for line in &lines[start_index..] {
        if content.len() + line.len() > SKILL_BUNDLED_FILE_MAX_BYTES {
            if taken == 0 {
                let mut end = line.len().min(SKILL_BUNDLED_FILE_MAX_BYTES);
                while end > 0 && !line.is_char_boundary(end) {
                    end -= 1;
                }
                content.push_str(&line[..end]);
                taken = 1;
            }
            break;
        }
        content.push_str(line);
        taken += 1;
    }
    let end_line = start_line + taken.saturating_sub(1);
    let next_offset = (start_index + taken < total_lines).then_some(start_line + taken);
    Ok(SkillFileRead {
        path: file.to_string(),
        content,
        start_line,
        end_line,
        total_lines,
        next_offset,
    })
}

/// The delimited block a `use_skill` result wraps the instructions in
/// (proposal §5.5, D14). Both delimiter lines carry the first twelve hex
/// digits of the package hash.
pub fn render_skill_instruction_block(selected: &SelectedSkill) -> String {
    let short = short_hash(&selected.hash);
    let source = selected.source.as_str();
    let metadata = match &selected.version {
        Some(version) => format!("{source}, v{version}"),
        None => source.to_string(),
    };
    let body = selected.instructions.trim_end_matches('\n');
    format!(
        "--- skill_instruction {} ({metadata}) {short} ---\n{body}\n--- end skill_instruction {short} ---",
        selected.name
    )
}

/// The permission wording for one declared need, or `None` when it is allowed.
fn declared_need_refusal(skill_name: &str, need: &str, permission: Permission) -> Option<String> {
    match permission {
        Permission::Allowed => None,
        Permission::Refused { blocked_by, .. } => Some(format!(
            "Skill {skill_name} asks for {need}; {} mode refuses it.",
            blocked_by.label()
        )),
        Permission::RefusedByProfile { limit } => Some(format!(
            "Skill {skill_name} asks for {need}; the permission profile does not allow it ({}).",
            limit.setting()
        )),
    }
}

/// A `run_command` declaration needs a command classification to cross with
/// the mode. A skill declaring the tool itself is declaring it may run a
/// command that needs approval, so it is judged like one (proposal §5.6).
fn declared_run_command_classification() -> CommandClassification {
    CommandClassification {
        command: "run_command".to_string(),
        risk: CommandRisk::Medium,
        blocked: false,
        requires_approval: true,
        reasons: Vec::new(),
        causes: Vec::new(),
        expected_effects: String::new(),
        may_use_network: false,
        rule: None,
    }
}

/// Maps a declared tool name to the action the one permission matrix crosses,
/// with a command classification for `run_command`. `None` is an unknown name.
fn declared_tool_action(tool: &str) -> Option<(ToolAction, Option<CommandClassification>)> {
    let action = match tool {
        "run_command" => (
            ToolAction::Command(crate::chat::CommandRequest {
                command: "run_command".to_string(),
                reason: String::new(),
                working_directory: None,
            }),
            Some(declared_run_command_classification()),
        ),
        "read_file" => (
            ToolAction::ReadFile {
                path: String::new(),
                range: None,
                worktree: None,
            },
            None,
        ),
        "list_directory" => (
            ToolAction::ListDirectory {
                dir: None,
                depth: None,
                worktree: None,
            },
            None,
        ),
        "search_content" => (
            ToolAction::SearchContent {
                pattern: String::new(),
                path_glob: None,
                max_matches: None,
                worktree: None,
            },
            None,
        ),
        "search_codebase" => (
            ToolAction::SearchCodebase {
                query: String::new(),
                semantic: false,
                limit: 0,
            },
            None,
        ),
        "read_git_status" => (ToolAction::ReadGitStatus { worktree: None }, None),
        "read_git_diff" => (
            ToolAction::ReadGitDiff {
                staged: false,
                worktree: None,
                paths: Vec::new(),
                stat: false,
                base: None,
            },
            None,
        ),
        "list_worktrees" => (ToolAction::ListWorktrees { base: None }, None),
        "read_git_log" => (
            ToolAction::ReadGitLog {
                worktree: None,
                base: None,
                max_count: None,
            },
            None,
        ),
        "propose_patch" => (
            ToolAction::ProposePatch(GeneratedEdit {
                summary: String::new(),
                changes: Vec::new(),
            }),
            None,
        ),
        "edit_file" => (
            ToolAction::EditFile {
                summary: String::new(),
                edits: Vec::new(),
            },
            None,
        ),
        "propose_plan" => (ToolAction::ProposePlan(Vec::new()), None),
        "complete_step" => (ToolAction::CompleteStep, None),
        "ask_user" => (
            ToolAction::AskUser(AskUserInput {
                question: String::new(),
                options: Vec::new(),
                allow_free_text: false,
            }),
            None,
        ),
        "fetch_url" => (ToolAction::FetchUrl { url: String::new() }, None),
        "propose_pull_request" => (
            ToolAction::ProposePullRequest(PullRequestProposalInput {
                title: String::new(),
                summary: String::new(),
                base: None,
                issues: None,
                draft: true,
            }),
            None,
        ),
        "turn_notes" => (
            ToolAction::TurnNotes {
                text: String::new(),
                replace: false,
            },
            None,
        ),
        "propose_memory" => (
            ToolAction::ProposeMemory {
                statement: String::new(),
                category: MemoryCategory::Fact,
                scope: None,
                source: None,
                evidence_path: None,
            },
            None,
        ),
        "save_code_note" | "open_code_note" => (
            // Both are allowed alike, so one stands for both.
            ToolAction::OpenCodeNote(crate::chat::OpenCodeNoteInput::Query(String::new())),
            None,
        ),
        "propose_setup" | "select_tests" => (
            ToolAction::SelectTests(crate::chat::SelectTestsInput::default()),
            None,
        ),
        "inspect_web_page" => (
            ToolAction::WebDiagnostic(WebDiagnosticCall {
                kind: WebDiagnosticKind::Inspect,
                url: String::new(),
                arguments_json: "{}".to_string(),
                session_id: None,
                task_id: None,
            }),
            None,
        ),
        "run_web_scenario" => (
            ToolAction::WebDiagnostic(WebDiagnosticCall {
                kind: WebDiagnosticKind::Scenario,
                url: String::new(),
                arguments_json: "{}".to_string(),
                session_id: None,
                task_id: None,
            }),
            None,
        ),
        "mcp_tool_search" => (
            ToolAction::McpToolSearch {
                query: String::new(),
            },
            None,
        ),
        "use_skill" => (
            ToolAction::UseSkill {
                name: String::new(),
                file: None,
                offset: None,
            },
            None,
        ),
        other => {
            let (server_id, tool_name) = crate::mcp::parse_namespaced_tool_name(other)?;
            (
                ToolAction::McpCall {
                    server_id,
                    tool_name,
                    arguments_json: "{}".to_string(),
                },
                None,
            )
        }
    };
    Some(action)
}

/// Checks a skill's declared needs against what the turn may do (proposal
/// §5.6). Each refusal or approval notice is returned in declaration order;
/// nothing here changes a policy decision or grants anything (D6).
fn check_declared_needs(
    config: &Config,
    repository_root: &Path,
    mode: SessionMode,
    skill_name: &str,
    declared: &DeclaredNeeds,
) -> Vec<DeclaredNeedNotice> {
    let capabilities = config.profile_capabilities();
    let scanner = SecretScanner::new(config.secret_patterns.clone());
    let mut notices = Vec::new();

    for tool in &declared.tools {
        let need = format!("`{tool}`");
        let Some((action, classification)) = declared_tool_action(tool) else {
            notices.push(DeclaredNeedNotice {
                need,
                refused: true,
                message: format!(
                    "Skill {skill_name} asks for tool `{tool}`, which Damaian does not provide."
                ),
            });
            continue;
        };
        let permission = permits(mode, &capabilities, &action, classification.as_ref(), None);
        if let Some(message) = declared_need_refusal(skill_name, &need, permission) {
            notices.push(DeclaredNeedNotice {
                need,
                refused: true,
                message,
            });
        }
    }

    let policy = CommandPolicy::new(config.clone());
    for command in &declared.commands {
        let need = format!("command `{command}`");
        let classification = policy.classify_at(command, repository_root, repository_root);
        let action = ToolAction::Command(crate::chat::CommandRequest {
            command: command.clone(),
            reason: String::new(),
            working_directory: None,
        });
        let permission = permits(mode, &capabilities, &action, Some(&classification), None);
        if let Some(message) = declared_need_refusal(skill_name, &need, permission) {
            notices.push(DeclaredNeedNotice {
                need,
                refused: true,
                message,
            });
        } else if classification.blocked {
            notices.push(DeclaredNeedNotice {
                need,
                refused: true,
                message: format!(
                    "Skill {skill_name} asks for command `{command}`; Damaian's command policy blocks it."
                ),
            });
        } else if classification.requires_approval {
            notices.push(DeclaredNeedNotice {
                need,
                refused: false,
                message: format!(
                    "Skill {skill_name} asks for command `{command}`; Damaian will ask you first."
                ),
            });
        }
    }

    if let NetworkNeed::Hosts(hosts) = &declared.network {
        let repository_id = repository_id_for_root(repository_root);
        let mut allowed = config.web_domain_allowlist.clone();
        if let Some(entries) = config
            .web_domain_allowlist_by_repository
            .get(&repository_id)
        {
            for entry in entries {
                if !allowed
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(entry))
                {
                    allowed.push(entry.clone());
                }
            }
        }
        if let Ok(overlay) = ConfigOverlay::load_or_default(config.user_config_path())
            && let Some(entries) = overlay
                .web_domain_allowlist_by_repository
                .get(&repository_id)
        {
            for entry in entries {
                if !allowed
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(entry))
                {
                    allowed.push(entry.clone());
                }
            }
        }
        for host in hosts {
            let need = format!("network host `{host}`");
            let url = if host.contains("://") {
                host.clone()
            } else {
                format!("https://{host}/")
            };
            let permission = permits(
                mode,
                &capabilities,
                &ToolAction::FetchUrl { url: url.clone() },
                None,
                None,
            );
            if let Some(message) = declared_need_refusal(skill_name, &need, permission) {
                notices.push(DeclaredNeedNotice {
                    need,
                    refused: true,
                    message,
                });
                continue;
            }
            match inspect_with_policy(&url, &allowed, &scanner, &[], false) {
                Ok(inspection) => match inspection.decision {
                    Decision::Refused(reason) => notices.push(DeclaredNeedNotice {
                        need,
                        refused: true,
                        message: format!(
                            "Skill {skill_name} asks for network host `{host}`; Damaian refuses it: {}.",
                            reason.message()
                        ),
                    }),
                    Decision::NeedsApproval => notices.push(DeclaredNeedNotice {
                        need,
                        refused: false,
                        message: format!(
                            "Skill {skill_name} asks for network host `{host}`; Damaian will ask you first."
                        ),
                    }),
                    Decision::AlreadyAllowed => {}
                },
                Err(error) => notices.push(DeclaredNeedNotice {
                    need,
                    refused: true,
                    message: format!(
                        "Skill {skill_name} asks for network host `{host}`; it is not a valid host: {}.",
                        error.reason()
                    ),
                }),
            }
        }
    }

    // `MemoryNeed` is read-only scopes today; memory writes stay proposals
    // under spec 29 and there is no declared write scope to refuse (D6).

    // A notice quotes the package's own words, and it is read by a person
    // deciding what to allow: nothing in it may hide or reorder text.
    for notice in &mut notices {
        notice.need = visible_line(&notice.need);
        notice.message = visible_line(&notice.message);
    }
    notices
}

/// The intro prose before the catalogue in `use_skill`'s description.
pub const SKILL_CATALOGUE_INTRO: &str = "Load a skill's instructions into this task, or read one bundled file from its package. Pass the skill `name` from the catalogue below; pass `file` (package-relative) to read that file instead, with `offset` as the 1-based line to start from. A result starts with the package location, and instructions arrive inside a `skill_instruction` block. Declared needs are checked, never granted: a skill cannot change the mode, the profile or an approval, and the user can still select any enabled skill directly.\n\nAvailable skills:";

/// One skill in the `use_skill` catalogue (proposal §5.4, D13).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SkillCatalogueEntry {
    pub name: String,
    pub description: String,
}

/// The bounded catalogue of active, mode-compatible skills carried by
/// `use_skill`'s description (proposal §5.4, D13). `overflow` counts the
/// enabled skills that did not fit.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SkillCatalogue {
    pub entries: Vec<SkillCatalogueEntry>,
    pub overflow: usize,
}

impl SkillCatalogue {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The catalogue lines, with the one overflow line when skills did not
    /// fit: "N more skills are enabled; ask the user which to use."
    pub fn render(&self) -> String {
        let mut lines: Vec<String> = self
            .entries
            .iter()
            .map(|entry| format!("- {}: {}", entry.name, entry.description))
            .collect();
        if self.overflow > 0 {
            lines.push(format!(
                "{} more skills are enabled; ask the user which to use.",
                self.overflow
            ));
        }
        lines.join("\n")
    }

    /// The whole `use_skill` tool description: intro prose plus catalogue.
    pub fn description(&self) -> String {
        let rendered = self.render();
        if rendered.is_empty() {
            SKILL_CATALOGUE_INTRO.to_string()
        } else {
            format!("{SKILL_CATALOGUE_INTRO}\n{rendered}")
        }
    }

    /// The description's estimated token size, recorded on the context
    /// manifest as `skill_catalogue_tokens` (proposal §5.4, D13).
    pub fn tokens(&self) -> usize {
        TokenEstimate::Prose.tokens(&self.description())
    }
}

/// Shortens a skill description for the catalogue (proposal §5.4, D13):
/// block-scalar lines are joined, and text over 160 characters is cut at the
/// last word boundary that leaves room for a trailing "…".
pub fn shorten_catalogue_description(raw: &str) -> String {
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = normalized.chars().collect();
    if chars.len() <= SKILL_CATALOGUE_DESCRIPTION_MAX_CHARS {
        return normalized;
    }
    let limit = SKILL_CATALOGUE_DESCRIPTION_MAX_CHARS - 1;
    let mut cut = limit;
    if let Some(position) = chars[..limit]
        .iter()
        .rposition(|character| character.is_whitespace())
        && position > 0
    {
        cut = position;
    }
    let mut shortened: String = chars[..cut].iter().collect();
    while shortened.ends_with(char::is_whitespace) {
        shortened.pop();
    }
    shortened.push('…');
    shortened
}

/// The catalogue of active, mode-compatible skills for one turn (proposal
/// §5.4, D13): user skills first then repository skills, each by name, with
/// descriptions shortened to 160 characters and redacted, bounded to at most
/// 40 entries and 2,000 estimated tokens and counting the overflow in one
/// line. With no active compatible skill it is empty and `use_skill` is not
/// offered (O1).
pub fn skill_catalogue(
    config: &Config,
    repository_root: impl AsRef<Path>,
    mode: SessionMode,
) -> SkillCatalogue {
    if !config.skills_enabled {
        return SkillCatalogue::default();
    }
    let scanner = SecretScanner::new(config.secret_patterns.clone());
    let mut candidates = Vec::new();
    for listing in list_skills(config, repository_root) {
        if listing.state != SkillState::Active {
            continue;
        }
        if let Some(modes) = &listing.declared.modes
            && !modes.contains(&mode)
        {
            continue;
        }
        let description = shorten_catalogue_description(&listing.description);
        candidates.push(SkillCatalogueEntry {
            name: listing.name,
            description: scanner.redact(&description).text,
        });
    }
    let total = candidates.len();
    let mut chosen: Vec<SkillCatalogueEntry> = Vec::new();
    for candidate in candidates.into_iter().take(SKILL_CATALOGUE_MAX_ENTRIES) {
        let mut trial = chosen.clone();
        trial.push(candidate);
        let trial_catalogue = SkillCatalogue {
            entries: trial,
            overflow: total - chosen.len() - 1,
        };
        if trial_catalogue.tokens() > SKILL_CATALOGUE_MAX_TOKENS {
            break;
        }
        chosen = trial_catalogue.entries;
    }
    let overflow = total - chosen.len();
    SkillCatalogue {
        entries: chosen,
        overflow,
    }
}

/// The package location a `use_skill` result names first (proposal §5.4):
/// absolute for a user skill, repository-relative for a repository skill.
pub(crate) fn skill_location(
    config: &Config,
    _repository_root: &Path,
    name: &str,
    source: SkillSource,
) -> String {
    match source {
        SkillSource::User => {
            let dir = user_skills_root(config).join(name);
            fs::canonicalize(&dir)
                .unwrap_or(dir)
                .to_string_lossy()
                .to_string()
        }
        SkillSource::Repository => format!(".damaian/skills/{name}"),
    }
}

/// Loads one skill for a turn (proposal §5.4, D5). This is the one path the
/// composer, `damaian ask --skill` and `use_skill` share; every check happens
/// here exactly once.
///
/// The six steps are: find the skill (user before repository, D9); re-read and
/// re-hash it and require the state the hash implies (D13); refuse a mode it
/// does not declare (requirement 10); refuse instructions over the cap
/// (requirement 14, D8); check declared needs and report refusals (§5.6); and
/// return the redacted instructions plus the identity the caller records. A
/// skill whose text contains its own closing delimiter is refused before the
/// model ever sees an ambiguous block (D14).
pub fn select_skill(
    config: &Config,
    repository_root: impl AsRef<Path>,
    mode: SessionMode,
    name: &str,
    selected_by: SelectedBy,
) -> Result<SelectedSkill, SkillRefusal> {
    if !config.skills_enabled {
        return Err(SkillRefusal::feature_disabled(name));
    }
    if !is_valid_skill_name(name) {
        return Err(SkillRefusal::unknown(name));
    }

    let repository_root = repository_root.as_ref();
    let repository_id = repository_id_for_root(repository_root);
    let user_dir = real_package_dir(&user_skills_root(config), name);
    let repository_dir = real_package_dir(&repository_skills_root(repository_root), name);
    let (source, dir) = match (user_dir, repository_dir) {
        (Some(dir), _) => (SkillSource::User, dir),
        (None, Some(dir)) => (SkillSource::Repository, dir),
        (None, None) => return Err(SkillRefusal::unknown(name)),
    };

    let package = load_package(&dir).map_err(|error| SkillRefusal {
        name: name.to_string(),
        source: Some(source),
        version: None,
        hash: String::new(),
        reason: SkillRefusalReason::Invalid {
            reason: error.reason,
        },
    })?;
    // Selection re-hashes in full; the listing cache may be stale by one turn,
    // but a stale hash can never be selected under an old review (proposal
    // §5.2).
    let hash = rehash(&package).map_err(|error| SkillRefusal {
        name: name.to_string(),
        source: Some(source),
        version: package.manifest.version.clone(),
        hash: package.hash.clone(),
        reason: SkillRefusalReason::Invalid {
            reason: error.reason,
        },
    })?;
    let state = match source {
        SkillSource::User => user_skill_state(config, &repository_id, &package),
        SkillSource::Repository => repository_skill_state(config, &repository_id, &package, &hash),
    };
    if state != SkillState::Active {
        return Err(SkillRefusal {
            name: package.manifest.name.clone(),
            source: Some(source),
            version: package.manifest.version.clone(),
            hash,
            reason: SkillRefusalReason::NotActive { state },
        });
    }

    if let Some(modes) = &package.manifest.declared.modes
        && !modes.contains(&mode)
    {
        return Err(SkillRefusal {
            name: package.manifest.name.clone(),
            source: Some(source),
            version: package.manifest.version.clone(),
            hash,
            reason: SkillRefusalReason::Mode {
                mode,
                allowed: modes.clone(),
            },
        });
    }

    // Redact before measuring: the cap bounds what a model may actually be
    // sent, and `add_text` would measure the redacted text anyway.
    let instructions = SecretScanner::new(config.secret_patterns.clone())
        .redact(&package.instructions)
        .text;
    let instructions_tokens = TokenEstimate::Prose.tokens(&instructions);
    if instructions_tokens > SKILL_INSTRUCTION_MAX_TOKENS {
        return Err(SkillRefusal {
            name: package.manifest.name.clone(),
            source: Some(source),
            version: package.manifest.version.clone(),
            hash,
            reason: SkillRefusalReason::TooLarge {
                tokens: instructions_tokens,
                cap: SKILL_INSTRUCTION_MAX_TOKENS,
            },
        });
    }
    if instructions_close_own_block(&hash, &instructions) {
        return Err(SkillRefusal {
            name: package.manifest.name.clone(),
            source: Some(source),
            version: package.manifest.version.clone(),
            hash,
            reason: SkillRefusalReason::ClosingDelimiter,
        });
    }

    // Step 5 of proposal §5.4: declared needs are checked and only reported;
    // nothing is granted (D6). Each refusal or approval notice is a status
    // row and a line in the `use_skill` result, and the turn goes on.
    let need_notices = check_declared_needs(
        config,
        repository_root,
        mode,
        &package.manifest.name,
        &package.manifest.declared,
    );
    let location = skill_location(config, repository_root, &package.manifest.name, source);
    Ok(SelectedSkill {
        name: package.manifest.name.clone(),
        source,
        version: package.manifest.version.clone(),
        hash,
        location,
        instructions,
        instructions_tokens,
        selected_by,
        need_notices,
        root: package.root,
    })
}

/// Every package in both locations, user first then repository, each by name
/// (proposal §5.3). It reads `<data_dir>/skills/` and
/// `<repository>/.damaian/skills/` and nothing else (O4).
///
/// Discovery loads front matter and the file list only; it executes nothing
/// and sends nothing to a model. Invalid and shadowed packages are listed
/// alongside active ones so the user can see why a skill is not available.
pub fn list_skills(config: &Config, repository_root: impl AsRef<Path>) -> Vec<SkillListing> {
    let repository_root = repository_root.as_ref();
    let repository_id = repository_id_for_root(repository_root);
    let user_entries = package_entries(&user_skills_root(config));
    let user_names: BTreeSet<String> = user_entries
        .iter()
        .map(|entry| entry.name.clone())
        .collect();

    let mut listings = Vec::new();
    for (index, entry) in user_entries.iter().enumerate() {
        if index >= SKILL_PACKAGES_PER_LOCATION_LIMIT {
            listings.push(not_loaded_listing(entry, SkillSource::User));
            continue;
        }
        listings.push(listing_for_entry(
            entry,
            SkillSource::User,
            config,
            &repository_id,
            false,
        ));
    }

    for (index, entry) in package_entries(&repository_skills_root(repository_root))
        .iter()
        .enumerate()
    {
        if index >= SKILL_PACKAGES_PER_LOCATION_LIMIT {
            listings.push(not_loaded_listing(entry, SkillSource::Repository));
            continue;
        }
        let shadowed = user_names.contains(&entry.name);
        listings.push(listing_for_entry(
            entry,
            SkillSource::Repository,
            config,
            &repository_id,
            shadowed,
        ));
    }

    listings.sort_by(|left, right| {
        (left.source, left.name.as_str()).cmp(&(right.source, right.name.as_str()))
    });
    listings
}

/// One package as a person reviews it: everything a decision rests on, and the
/// hash that decision must send back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillPackageReview {
    pub package: SkillPackage,
    /// The whole `SKILL.md`, exactly as written. It is a stranger's text:
    /// show it through [`crate::visible_text()`].
    pub skill_md: String,
    pub hash: String,
}

/// Reads a package for review. The hash is taken before the text, so a file
/// changed in between leaves a hash the approval no longer matches, never an
/// approval of text nobody saw.
pub fn read_package_for_review(
    folder: impl AsRef<Path>,
) -> std::result::Result<SkillPackageReview, InvalidSkill> {
    let package = load_package(folder.as_ref())?;
    let hash = rehash(&package)?;
    let skill_md = fs::read_to_string(package.root.join("SKILL.md"))
        .map_err(|error| InvalidSkill::new(format!("Could not read SKILL.md: {error}")))?;
    Ok(SkillPackageReview {
        package,
        skill_md,
        hash,
    })
}

/// [`read_package_for_review`] for an installed skill. The source is named by
/// the caller because a repository skill and the user's own may share a name.
pub fn read_skill_for_review(
    config: &Config,
    repository_root: impl AsRef<Path>,
    source: SkillSource,
    name: &str,
) -> EngineResult<SkillPackageReview> {
    ensure_valid_skill_name(name)?;
    let location = match source {
        SkillSource::User => user_skills_root(config),
        SkillSource::Repository => repository_skills_root(repository_root.as_ref()),
    };
    let folder = real_package_dir(&location, name)
        .ok_or_else(|| ClientError::InvalidInput(format!("Skill `{name}` is not installed")))?;
    read_package_for_review(folder).map_err(invalid_input_error)
}

/// The folder of one of the user's own skills, for opening it (spec 121
/// requirement 10). A repository skill, an unknown name and a symbolic link
/// have none.
pub fn user_skill_folder(config: &Config, name: &str) -> EngineResult<PathBuf> {
    ensure_valid_skill_name(name)?;
    real_package_dir(&user_skills_root(config), name).ok_or_else(|| {
        ClientError::InvalidInput(format!("No user skill named `{name}` is installed"))
    })
}

/// The user's decision about one repository skill, written to **user**
/// config, never to the repository's own (D3). An approval carries the hash
/// the user saw; it is recomputed here and must still match, so a package
/// changed while the review was on screen is refused. Declining needs no
/// hash.
pub fn review_skill(
    config: &Config,
    repository_root: impl AsRef<Path>,
    name: &str,
    decision: SkillReviewDecision,
) -> EngineResult<PathBuf> {
    ensure_valid_skill_name(name)?;
    let repository_root = repository_root.as_ref();
    let Some(package_dir) = real_package_dir(&repository_skills_root(repository_root), name) else {
        return Err(ClientError::InvalidInput(format!(
            "Skill `{name}` is not defined by this repository"
        )));
    };

    let decision_label = decision.as_str();
    let hash = match decision {
        SkillReviewDecision::Decline => None,
        SkillReviewDecision::Approve { hash } => {
            let package = load_package(&package_dir).map_err(invalid_input_error)?;
            let current = rehash(&package).map_err(invalid_input_error)?;
            ensure_shown_hash(name, &hash, &current)?;
            Some(current)
        }
    };

    let repository_id = repository_id_for_root(repository_root);
    let value = hash.clone().unwrap_or_else(|| "declined".to_string());
    let path = config.user_config_path();
    let mut overlay = ConfigOverlay::load_or_default(&path)?;
    overlay.set(&format!("skill_review.{repository_id}.{name}"), &value)?;
    overlay.save(&path)?;

    let mut fields = vec![
        ("repositoryId", repository_id),
        ("skillName", name.to_string()),
        ("decision", decision_label.to_string()),
    ];
    if let Some(hash) = hash {
        fields.push(("hash", hash));
    }
    audit_log(config).record("skill_reviewed", &fields)?;
    Ok(path)
}

pub(crate) fn ensure_shown_hash(name: &str, shown: &str, current: &str) -> EngineResult<()> {
    if shown == current {
        return Ok(());
    }
    Err(ClientError::InvalidInput(format!(
        "Skill `{name}` changed since it was shown to you; review its current package, then \
         approve it again"
    )))
}

/// Turns on a user skill the user has just been shown, and refuses when the
/// package is no longer the one behind `shown_hash`.
pub fn enable_shown_user_skill(
    config: &Config,
    repository_root: impl AsRef<Path>,
    name: &str,
    shown_hash: &str,
) -> EngineResult<PathBuf> {
    let shown = read_skill_for_review(config, repository_root.as_ref(), SkillSource::User, name)?;
    ensure_shown_hash(name, shown_hash, &shown.hash)?;
    set_skill_enabled(config, repository_root, name, true)
}

/// Turns one skill on or off (O2, O7).
///
/// A user skill is enabled for every repository: its `skill_enabled.user.<name>`
/// value stores the current needs hash, so a later change to the declared
/// needs makes it `PendingReview` again while an instructions-only change does
/// not. A repository skill is enabled by its review; here `enabled=false`
/// writes the per-repository `off` and `enabled=true` removes it, which is
/// what turns the skill back on in that repository.
pub fn set_skill_enabled(
    config: &Config,
    repository_root: impl AsRef<Path>,
    name: &str,
    enabled: bool,
) -> EngineResult<PathBuf> {
    ensure_valid_skill_name(name)?;
    let repository_root = repository_root.as_ref();
    let repository_id = repository_id_for_root(repository_root);
    let user_dir = real_package_dir(&user_skills_root(config), name);
    let repository_dir = real_package_dir(&repository_skills_root(repository_root), name);

    let path = config.user_config_path();
    let mut overlay = ConfigOverlay::load_or_default(&path)?;
    let (event, source) = if let Some(user_dir) = user_dir {
        if enabled {
            let package = load_package(&user_dir).map_err(invalid_input_error)?;
            let needs = skill_needs_hash(&package.manifest.declared);
            overlay.set(&format!("skill_enabled.user.{name}"), &needs)?;
            // A per-repository `off` wins over the user-wide value, so
            // enabling here must clear it or the skill stays disabled in this
            // checkout with no sign why.
            overlay.remove_repository_skill_enablement(&repository_id, name);
            ("skill_enabled", SkillSource::User)
        } else {
            overlay.set(&format!("skill_enabled.user.{name}"), "off")?;
            ("skill_disabled", SkillSource::User)
        }
    } else if repository_dir.is_some() {
        if enabled {
            overlay.remove_repository_skill_enablement(&repository_id, name);
            ("skill_enabled", SkillSource::Repository)
        } else {
            overlay.set(&format!("skill_enabled.{repository_id}.{name}"), "off")?;
            ("skill_disabled", SkillSource::Repository)
        }
    } else {
        return Err(ClientError::InvalidInput(format!(
            "Skill `{name}` is not installed"
        )));
    };
    overlay.save(&path)?;

    audit_log(config).record(
        event,
        &[
            ("skillName", name.to_string()),
            ("source", source.as_str().to_string()),
            ("repositoryId", repository_id),
        ],
    )?;
    Ok(path)
}

/// Validates a local folder and copies it into `<data_dir>/skills/<name>/`
/// (O7). The copy goes into a temporary folder first and is renamed into
/// place, so a half-written skill is never discovered.
pub fn add_user_skill(config: &Config, folder: impl AsRef<Path>) -> EngineResult<PathBuf> {
    let package = load_package(folder.as_ref()).map_err(invalid_input_error)?;
    publish_user_skill(
        config,
        &package.manifest.name,
        &package.hash,
        None,
        |temporary| copy_package_contents(&package.root, temporary),
    )
}

/// Puts a new package among the user's skills, off. `fill` writes its files
/// into a temporary folder that discovery skips. `popular` is the record of a
/// copy made from a skill that ships with Damaian (spec 121 §5.3); any other
/// package clears a record left under its name.
pub(crate) fn publish_user_skill(
    config: &Config,
    name: &str,
    hash: &str,
    popular: Option<CopyRecord>,
    fill: impl FnOnce(&Path) -> EngineResult<()>,
) -> EngineResult<PathBuf> {
    ensure_valid_skill_name(name)?;
    let root = user_skills_root(config);
    if fs::symlink_metadata(&root).is_ok() && !is_real_directory(&root) {
        return Err(ClientError::InvalidInput(format!(
            "The user skills folder {} is not a directory",
            root.display()
        )));
    }
    fs::create_dir_all(&root)?;
    if !is_real_directory(&root) {
        return Err(ClientError::InvalidInput(format!(
            "The user skills folder {} is not a directory",
            root.display()
        )));
    }
    let target = root.join(name);
    let already_exists =
        || ClientError::InvalidInput(format!("A user skill named `{name}` already exists"));
    if fs::symlink_metadata(&target).is_ok() {
        return Err(already_exists());
    }

    let from_popular = popular.is_some();
    let temporary = root.join(format!(".adding-{name}-{}", create_id("skill")));
    fs::create_dir(&temporary)?;
    let published = (|| {
        fill(&temporary)?;
        // Check again after copying: a package with this name may have appeared
        // while the copy was running.
        if fs::symlink_metadata(&target).is_ok() {
            return Err(already_exists());
        }
        // The enablement is keyed by name and declared needs, so one left by a
        // skill that was removed or deleted by hand would switch this package on
        // before the user has seen it (requirement 5). Cleared before the package
        // becomes visible.
        clear_user_enablement(config, name)?;
        // Also before: a record without a skill offers nothing, while a skill
        // under another package's record would offer a wrong new version.
        set_copy_record(config, name, popular)?;
        Ok(fs::rename(&temporary, &target)?)
    })();
    if let Err(error) = published {
        let _ = fs::remove_dir_all(&temporary);
        return Err(error);
    }

    let mut fields = vec![
        ("skillName", name.to_string()),
        ("source", SkillSource::User.as_str().to_string()),
        ("hash", hash.to_string()),
    ];
    if from_popular {
        fields.push(("origin", "popular".to_string()));
    }
    audit_log(config).record("skill_added", &fields)?;
    Ok(target)
}

fn clear_user_enablement(config: &Config, name: &str) -> EngineResult<()> {
    let path = config.user_config_path();
    let mut overlay = ConfigOverlay::load_or_default(&path)?;
    if overlay.skill_enabled_user.contains_key(name) {
        overlay.set(&format!("skill_enabled.user.{name}"), "off")?;
        overlay.save(&path)?;
    }
    Ok(())
}

/// Removes one of the user's own skills. A repository skill is never deleted
/// by Damaian; it can only be disabled or declined (requirement 15).
pub fn remove_user_skill(
    config: &Config,
    repository_root: impl AsRef<Path>,
    name: &str,
) -> EngineResult<PathBuf> {
    ensure_valid_skill_name(name)?;
    let Some(user_dir) = real_package_dir(&user_skills_root(config), name) else {
        let repository_dir = repository_skills_root(repository_root.as_ref()).join(name);
        if fs::symlink_metadata(&repository_dir).is_ok() {
            return Err(ClientError::InvalidInput(format!(
                "Skill `{name}` is defined by this repository; Damaian never deletes a \
                 repository skill"
            )));
        }
        return Err(ClientError::InvalidInput(format!(
            "No user skill named `{name}` is installed"
        )));
    };

    set_copy_record(config, name, None)?;
    fs::remove_dir_all(&user_dir)?;
    audit_log(config).record(
        "skill_removed",
        &[
            ("skillName", name.to_string()),
            ("source", SkillSource::User.as_str().to_string()),
        ],
    )?;
    Ok(user_dir)
}

/// SHA-256 over a canonical serialisation of a skill's declared needs
/// (proposal §5.3, O2). Lists are sorted and de-duplicated, so reordering a
/// declaration does not ask for a new review. `modes: None` (all modes) is
/// distinct from an explicit empty list.
pub fn skill_needs_hash(declared: &DeclaredNeeds) -> String {
    let mut material = String::new();
    match &declared.modes {
        None => material.push_str("modes=*\n"),
        Some(modes) => {
            let mut names: Vec<&str> = modes.iter().map(SessionMode::as_str).collect();
            names.sort_unstable();
            names.dedup();
            material.push_str(&format!("modes={}\n", names.join(",")));
        }
    }
    material.push_str(&format!("tools={}\n", canonical_list(&declared.tools)));
    material.push_str(&format!(
        "commands={}\n",
        canonical_list(&declared.commands)
    ));
    match &declared.network {
        NetworkNeed::None => material.push_str("network=none\n"),
        NetworkNeed::Hosts(hosts) => {
            material.push_str(&format!("network=hosts:{}\n", canonical_list(hosts)))
        }
    }
    match &declared.memory {
        MemoryNeed::None => material.push_str("memory=none\n"),
        MemoryNeed::Read(scopes) => {
            material.push_str(&format!("memory=read:{}\n", canonical_list(scopes)))
        }
    }
    sha256(material)
}

fn canonical_list(items: &[String]) -> String {
    let mut items = items.to_vec();
    items.sort();
    items.dedup();
    items.join("\u{1f}")
}

pub(crate) fn user_skills_root(config: &Config) -> PathBuf {
    config.data_dir.join("skills")
}

fn repository_skills_root(repository_root: &Path) -> PathBuf {
    repository_root.join(".damaian").join("skills")
}

fn is_real_directory(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink())
}

/// A package directory under a real location. A symlinked location is not one
/// of the two the spec names, so it is refused rather than followed (O4).
pub(crate) fn real_package_dir(location: &Path, name: &str) -> Option<PathBuf> {
    if !is_real_directory(location) {
        return None;
    }
    let path = location.join(name);
    is_real_directory(&path).then_some(path)
}

pub(crate) fn ensure_valid_skill_name(name: &str) -> EngineResult<()> {
    if is_valid_skill_name(name) {
        Ok(())
    } else {
        Err(ClientError::InvalidInput(format!(
            "Invalid skill name `{name}`: 1 to {SKILL_NAME_MAX_CHARS} lower-case letters, \
             digits or `-`"
        )))
    }
}

pub(crate) fn invalid_input_error(error: InvalidSkill) -> ClientError {
    ClientError::InvalidInput(error.reason)
}

pub(crate) fn audit_log(config: &Config) -> AuditLog {
    AuditLog::with_retention(
        &config.data_dir,
        config.audit_enabled,
        config.audit_retention_days,
        SecretScanner::new(config.secret_patterns.clone()),
    )
}

/// Audits one selection with the identity the session log records and never
/// the instructions (proposal §5.8).
pub fn audit_skill_selected(log: &AuditLog, selection: &SkillSelection) -> EngineResult<()> {
    let mut fields = vec![
        ("skillName", selection.name.clone()),
        ("source", selection.source.as_str().to_string()),
        ("hash", selection.hash.clone()),
        ("selectedBy", selection.selected_by.as_str().to_string()),
        ("taskId", selection.task_id.clone()),
    ];
    if let Some(version) = &selection.version {
        fields.push(("version", version.clone()));
    }
    log.record("skill_selected", &fields)?;
    Ok(())
}

/// Audits one refusal with the name and reason, never the content.
pub fn audit_skill_refused(
    log: &AuditLog,
    refusal: &SkillRefusal,
    task_id: &str,
) -> EngineResult<()> {
    let record = refusal.record(task_id);
    let mut fields = vec![
        ("skillName", record.name.clone()),
        ("reason", record.reason.clone()),
        ("taskId", record.task_id.clone()),
    ];
    if let Some(source) = record.source {
        fields.push(("source", source.as_str().to_string()));
    }
    if let Some(version) = &record.version {
        fields.push(("version", version.clone()));
    }
    if !record.hash.is_empty() {
        fields.push(("hash", record.hash.clone()));
    }
    log.record("skill_refused", &fields)?;
    Ok(())
}

struct PackageEntry {
    name: String,
    path: PathBuf,
}

/// Directory entries that could be packages, sorted by name. A symlink is
/// included so listing can show it as invalid rather than silently skipping
/// it. Dot entries are transient copies (`add_user_skill`) and are skipped.
fn package_entries(location: &Path) -> Vec<PackageEntry> {
    if !is_real_directory(location) {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(location) else {
        return Vec::new();
    };
    let mut packages = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() || file_type.is_symlink() {
            packages.push(PackageEntry {
                name,
                path: entry.path(),
            });
        }
    }
    packages.sort_by(|left, right| left.name.cmp(&right.name));
    packages
}

fn not_loaded_listing(entry: &PackageEntry, source: SkillSource) -> SkillListing {
    SkillListing {
        name: entry.name.clone(),
        source,
        description: String::new(),
        version: None,
        hash: String::new(),
        declared: DeclaredNeeds::default(),
        ignored_keys: Vec::new(),
        files: Vec::new(),
        state: SkillState::NotLoaded {
            reason: format!(
                "not loaded: this location has more than \
                 {SKILL_PACKAGES_PER_LOCATION_LIMIT} skills"
            ),
        },
    }
}

fn listing_for_entry(
    entry: &PackageEntry,
    source: SkillSource,
    config: &Config,
    repository_id: &str,
    shadowed: bool,
) -> SkillListing {
    match load_package(&entry.path) {
        Ok(package) => {
            let state = match source {
                SkillSource::User => user_skill_state(config, repository_id, &package),
                SkillSource::Repository if shadowed => SkillState::Shadowed,
                SkillSource::Repository => {
                    repository_skill_state(config, repository_id, &package, &package.hash)
                }
            };
            SkillListing {
                name: package.manifest.name.clone(),
                source,
                description: package.manifest.description.clone(),
                version: package.manifest.version.clone(),
                hash: package.hash.clone(),
                declared: package.manifest.declared.clone(),
                ignored_keys: package.manifest.ignored_keys.clone(),
                files: package.files.clone(),
                state,
            }
        }
        Err(error) => SkillListing {
            name: entry.name.clone(),
            source,
            description: String::new(),
            version: None,
            hash: String::new(),
            declared: DeclaredNeeds::default(),
            ignored_keys: Vec::new(),
            files: Vec::new(),
            // A name collision is the reason the repository package is not
            // available, whether or not it would otherwise be valid (D9).
            state: if source == SkillSource::Repository && shadowed {
                SkillState::Shadowed
            } else {
                SkillState::Invalid {
                    reason: error.reason,
                }
            },
        },
    }
}

fn repository_skill_disabled(config: &Config, repository_id: &str, name: &str) -> bool {
    config
        .skill_enabled
        .by_repository
        .get(repository_id)
        .is_some_and(|names| names.contains(name))
}

fn user_skill_state(config: &Config, repository_id: &str, package: &SkillPackage) -> SkillState {
    if repository_skill_disabled(config, repository_id, &package.manifest.name) {
        return SkillState::Disabled;
    }
    match config.skill_enabled.user.get(&package.manifest.name) {
        None | Some(UserSkillEnablement::Off) => SkillState::Disabled,
        Some(UserSkillEnablement::Needs { hash }) => {
            if *hash == skill_needs_hash(&package.manifest.declared) {
                SkillState::Active
            } else {
                SkillState::PendingReview
            }
        }
    }
}

fn repository_skill_state(
    config: &Config,
    repository_id: &str,
    package: &SkillPackage,
    hash: &str,
) -> SkillState {
    if repository_skill_disabled(config, repository_id, &package.manifest.name) {
        return SkillState::Disabled;
    }
    match config
        .skill_reviews_by_repository
        .get(repository_id)
        .and_then(|reviews| reviews.get(&package.manifest.name))
    {
        None | Some(SkillReview::Declined) => SkillState::PendingReview,
        Some(SkillReview::Approved { hash: approved }) if approved == hash => SkillState::Active,
        Some(SkillReview::Approved { .. }) => SkillState::ChangedSinceReview,
    }
}

fn copy_package_contents(source: &Path, destination: &Path) -> EngineResult<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let target = destination.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            return Err(ClientError::InvalidInput(format!(
                "skill package contains a symlink: {}",
                entry.path().display()
            )));
        }
        if file_type.is_dir() {
            fs::create_dir(&target)?;
            copy_package_contents(&entry.path(), &target)?;
        } else if file_type.is_file() {
            fs::copy(entry.path(), &target)?;
        } else {
            return Err(ClientError::InvalidInput(format!(
                "skill package entry is not a regular file or directory: {}",
                entry.path().display()
            )));
        }
    }
    Ok(())
}

struct PackageFile {
    relative: String,
    absolute: PathBuf,
    fingerprint: FileFingerprint,
}

struct WalkedPackage {
    root: PathBuf,
    files: Vec<PackageFile>,
}

/// The cache key for one file: path, size, modification time and inode. A
/// content change that preserves all four is exactly what `rehash` exists to
/// catch (D13).
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileFingerprint {
    relative: String,
    size: u64,
    modified_nanos: Option<u128>,
    inode: u64,
}

struct CachedHash {
    fingerprint: Vec<FileFingerprint>,
    hash: String,
}

static HASH_CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedHash>>> = OnceLock::new();

fn hash_cache() -> &'static Mutex<HashMap<PathBuf, CachedHash>> {
    HASH_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_hash(root: &Path, fingerprint: &[FileFingerprint]) -> Option<String> {
    let cache = hash_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache
        .get(root)
        .filter(|cached| cached.fingerprint == fingerprint)
        .map(|cached| cached.hash.clone())
}

fn store_hash(root: &Path, fingerprint: Vec<FileFingerprint>, hash: &str) {
    let mut cache = hash_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.insert(
        root.to_path_buf(),
        CachedHash {
            fingerprint,
            hash: hash.to_string(),
        },
    );
}

fn fingerprint_of(files: &[PackageFile]) -> Vec<FileFingerprint> {
    files.iter().map(|file| file.fingerprint.clone()).collect()
}

fn modified_nanos(metadata: &Metadata) -> Option<u128> {
    metadata
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_nanos())
}

fn walk_package(dir: &Path) -> Result<WalkedPackage, InvalidSkill> {
    let root_metadata = fs::symlink_metadata(dir).map_err(|error| {
        InvalidSkill::new(format!(
            "cannot read package folder {}: {error}",
            dir.display()
        ))
    })?;
    if root_metadata.file_type().is_symlink() {
        return Err(InvalidSkill::new(format!(
            "package folder is a symlink: {}",
            dir.display()
        )));
    }
    if !root_metadata.is_dir() {
        return Err(InvalidSkill::new(format!(
            "package folder is not a directory: {}",
            dir.display()
        )));
    }
    let root = fs::canonicalize(dir).map_err(|error| {
        InvalidSkill::new(format!(
            "cannot resolve package folder {}: {error}",
            dir.display()
        ))
    })?;

    let mut files = Vec::new();
    let mut total_bytes = 0u64;
    let mut directories = vec![root.clone()];

    while let Some(current) = directories.pop() {
        let entries = fs::read_dir(&current).map_err(|error| {
            InvalidSkill::new(format!("cannot read {}: {error}", current.display()))
        })?;
        let mut entries = entries
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| InvalidSkill::new(format!("cannot read package folder: {error}")))?;
        entries.sort_by_key(|entry| entry.file_name());

        for entry in entries {
            let path = entry.path();
            let relative = path
                .strip_prefix(&root)
                .map(|relative| relative.to_string_lossy().replace('\\', "/"))
                .map_err(|_| InvalidSkill::new("package entry escaped its root"))?;
            let file_type = entry.file_type().map_err(|error| {
                InvalidSkill::new(format!("cannot inspect {relative}: {error}"))
            })?;
            if file_type.is_symlink() {
                return Err(InvalidSkill::new(format!(
                    "package contains a symlink: {relative}"
                )));
            }
            if file_type.is_dir() {
                directories.push(path);
                continue;
            }
            if !file_type.is_file() {
                return Err(InvalidSkill::new(format!(
                    "package entry is not a regular file or directory: {relative}"
                )));
            }

            let metadata = entry.metadata().map_err(|error| {
                InvalidSkill::new(format!("cannot inspect {relative}: {error}"))
            })?;
            if relative == "SKILL.md" && metadata.len() > SKILL_MD_MAX_BYTES {
                return Err(InvalidSkill::new(format!(
                    "SKILL.md is larger than 64 KiB ({} bytes)",
                    metadata.len()
                )));
            }
            total_bytes = total_bytes.saturating_add(metadata.len());
            if total_bytes > SKILL_PACKAGE_MAX_BYTES {
                return Err(InvalidSkill::new("package is larger than 16 MiB"));
            }
            if files.len() >= SKILL_PACKAGE_MAX_FILES {
                return Err(InvalidSkill::new(format!(
                    "package has more than {SKILL_PACKAGE_MAX_FILES} files"
                )));
            }

            files.push(PackageFile {
                relative: relative.clone(),
                absolute: path,
                fingerprint: FileFingerprint {
                    relative,
                    size: metadata.len(),
                    modified_nanos: modified_nanos(&metadata),
                    inode: metadata.ino(),
                },
            });
        }
    }

    files.sort_by(|left, right| left.relative.cmp(&right.relative));
    Ok(WalkedPackage { root, files })
}

/// One file's share of the package hash. Folders and the packages compiled into
/// the app go through this, so an unedited copy has the shipped hash.
fn append_hash_material(material: &mut Vec<u8>, relative: &str, contents: &[u8]) {
    // Length-prefix the content so no path or content byte can make two
    // different packages produce the same stream.
    material.extend_from_slice(relative.as_bytes());
    material.push(0);
    material.extend_from_slice(&(contents.len() as u64).to_be_bytes());
    material.extend_from_slice(contents);
}

/// Validates a package held in memory under the rules a folder is held to, and
/// returns its manifest and package hash. `files` is sorted by path.
pub(crate) fn parse_package_files(
    name: &str,
    files: &[(&str, &[u8])],
) -> Result<(SkillManifest, String), InvalidSkill> {
    let Some((_, skill_md)) = files.iter().find(|(path, _)| *path == "SKILL.md") else {
        return Err(InvalidSkill::new("SKILL.md is missing"));
    };
    if skill_md.len() as u64 > SKILL_MD_MAX_BYTES {
        return Err(InvalidSkill::new("SKILL.md is larger than 64 KiB"));
    }
    if files.len() > SKILL_PACKAGE_MAX_FILES {
        return Err(InvalidSkill::new(format!(
            "package has more than {SKILL_PACKAGE_MAX_FILES} files"
        )));
    }
    let total: u64 = files.iter().map(|(_, bytes)| bytes.len() as u64).sum();
    if total > SKILL_PACKAGE_MAX_BYTES {
        return Err(InvalidSkill::new("package is larger than 16 MiB"));
    }
    let text = std::str::from_utf8(skill_md)
        .map_err(|_| InvalidSkill::new("SKILL.md is not valid UTF-8"))?;
    let (manifest, _) = parse_skill_md(text, name)?;
    let mut material = Vec::new();
    for (path, bytes) in files {
        append_hash_material(&mut material, path, bytes);
    }
    Ok((manifest, sha256(material)))
}

/// The hash of each file of a package folder, by relative path.
pub(crate) fn package_file_hashes(dir: &Path) -> Result<BTreeMap<String, String>, InvalidSkill> {
    walk_package(dir)?
        .files
        .into_iter()
        .map(|file| {
            let contents = fs::read(&file.absolute).map_err(|error| {
                InvalidSkill::new(format!(
                    "cannot read package file {}: {error}",
                    file.relative
                ))
            })?;
            Ok((file.relative, sha256(contents)))
        })
        .collect()
}

fn compute_package_hash(files: &[PackageFile]) -> Result<String, InvalidSkill> {
    let mut material = Vec::new();
    for file in files {
        let contents = fs::read(&file.absolute).map_err(|error| {
            InvalidSkill::new(format!(
                "cannot read package file {}: {error}",
                file.relative
            ))
        })?;
        append_hash_material(&mut material, &file.relative, &contents);
    }
    Ok(sha256(material))
}

#[derive(Debug)]
enum RawValue {
    Scalar(String),
    List(Vec<(String, usize)>),
    Block(String),
}

struct FrontMatterEntry {
    key: String,
    line: usize,
    value: RawValue,
}

fn parse_skill_md(text: &str, folder_name: &str) -> Result<(SkillManifest, String), InvalidSkill> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines: Vec<&str> = text.lines().collect();
    let Some(first) = lines.first() else {
        return Err(InvalidSkill::new("SKILL.md is empty"));
    };
    if !is_fence(first) {
        return Err(line_error(
            1,
            "SKILL.md must start with a `---` front matter fence",
        ));
    }

    let mut entries = Vec::new();
    let mut index = 1;
    let mut body_start = None;
    while index < lines.len() {
        let line = lines[index];
        if is_fence(line) {
            body_start = Some(index + 1);
            break;
        }
        if line.trim().is_empty() {
            index += 1;
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            return Err(line_error(
                index + 1,
                "unexpected indented line in front matter",
            ));
        }
        let Some(colon) = line.find(':') else {
            return Err(line_error(index + 1, "expected `key: value`"));
        };
        let key = line[..colon].trim();
        if !is_key(key) {
            return Err(line_error(
                index + 1,
                format!("invalid front matter key `{key}`"),
            ));
        }
        if entries
            .iter()
            .any(|entry: &FrontMatterEntry| entry.key == key)
        {
            return Err(line_error(
                index + 1,
                format!("duplicate front matter key `{key}`"),
            ));
        }
        let rest = line[colon + 1..].trim();
        let (value, next) = parse_value(&lines, index, rest)?;
        entries.push(FrontMatterEntry {
            key: key.to_string(),
            line: index + 1,
            value,
        });
        index = next;
    }

    let Some(body_start) = body_start else {
        return Err(line_error(
            lines.len().max(1),
            "front matter is not closed with `---`",
        ));
    };
    let instructions = lines[body_start..].join("\n");

    let mut name: Option<(String, usize)> = None;
    let mut description: Option<(String, usize)> = None;
    let mut version: Option<String> = None;
    let mut completion = None;
    let mut modes = None;
    let mut tools = Vec::new();
    let mut commands = Vec::new();
    let mut network = NetworkNeed::None;
    let mut memory = MemoryNeed::None;
    let mut ignored_keys = Vec::new();

    for entry in entries {
        match entry.key.as_str() {
            "name" => {
                name = Some((scalar(&entry, "name")?, entry.line));
            }
            "description" => {
                description = Some((text_value(&entry, "description")?, entry.line));
            }
            "version" => {
                let value = scalar(&entry, "version")?;
                version = (!value.is_empty()).then_some(value);
            }
            "completion" => {
                let value = text_value(&entry, "completion")?;
                completion = (!value.is_empty()).then_some(value);
            }
            "modes" => {
                let list = list(&entry, "modes")?;
                let mut parsed = Vec::with_capacity(list.len());
                for (item, line) in list {
                    let mode = SessionMode::parse(&item).ok_or_else(|| {
                        line_error(
                            line,
                            format!("unknown mode `{item}`; expected ask, plan, code or review"),
                        )
                    })?;
                    parsed.push(mode);
                }
                modes = Some(parsed);
            }
            "tools" => {
                tools = list(&entry, "tools")?
                    .into_iter()
                    .map(|(item, _)| item)
                    .collect();
            }
            "commands" => {
                commands = list(&entry, "commands")?
                    .into_iter()
                    .map(|(item, _)| item)
                    .collect();
            }
            "network" => {
                network = parse_network(&entry)?;
            }
            "memory" => {
                memory = parse_memory(&entry)?;
            }
            other => ignored_keys.push(other.to_string()),
        }
    }

    let (name, name_line) =
        name.ok_or_else(|| InvalidSkill::new("front matter is missing `name`"))?;
    validate_name(&name, name_line, folder_name)?;

    let (description, description_line) =
        description.ok_or_else(|| InvalidSkill::new("front matter is missing `description`"))?;
    if description.is_empty() {
        return Err(line_error(
            description_line,
            "`description` may not be empty",
        ));
    }
    let description_chars = description.chars().count();
    if description_chars > SKILL_DESCRIPTION_MAX_CHARS {
        return Err(line_error(
            description_line,
            format!(
                "`description` is {description_chars} characters; the limit is {SKILL_DESCRIPTION_MAX_CHARS}"
            ),
        ));
    }

    if let Some(version) = &version
        && version.chars().count() > SKILL_VERSION_MAX_CHARS
    {
        return Err(InvalidSkill::new(format!(
            "`version` is longer than {SKILL_VERSION_MAX_CHARS} characters"
        )));
    }

    Ok((
        SkillManifest {
            name,
            description,
            version,
            completion,
            declared: DeclaredNeeds {
                modes,
                tools,
                commands,
                network,
                memory,
            },
            ignored_keys,
        },
        instructions,
    ))
}

fn is_fence(line: &str) -> bool {
    line.trim_end() == "---"
}

fn is_key(key: &str) -> bool {
    !key.is_empty()
        && key.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '-' || character == '_'
        })
}

fn line_error(line: usize, message: impl Into<String>) -> InvalidSkill {
    InvalidSkill::new(format!("line {line}: {}", message.into()))
}

fn parse_value(
    lines: &[&str],
    index: usize,
    rest: &str,
) -> Result<(RawValue, usize), InvalidSkill> {
    if rest == "|" || rest == ">" {
        return parse_block(lines, index, rest == "|");
    }
    if rest.starts_with('|') || rest.starts_with('>') {
        return Err(line_error(
            index + 1,
            "unsupported block scalar marker; use `|` or `>`",
        ));
    }
    if rest.starts_with('{') {
        return Err(line_error(index + 1, "flow mappings are not supported"));
    }
    if rest.starts_with('&') || rest.starts_with('*') {
        return Err(line_error(
            index + 1,
            "anchors and aliases are not supported",
        ));
    }
    if rest.is_empty() {
        let mut next = index + 1;
        let mut items = Vec::new();
        while next < lines.len() {
            let line = lines[next];
            if is_fence(line) {
                break;
            }
            let trimmed = line.trim_start();
            let Some(item) = trimmed.strip_prefix("- ") else {
                break;
            };
            let item = strip_quotes(item.trim());
            if item.is_empty() {
                return Err(line_error(next + 1, "empty list item"));
            }
            items.push((item, next + 1));
            next += 1;
        }
        if items.is_empty() {
            return Ok((RawValue::Scalar(String::new()), index + 1));
        }
        return Ok((RawValue::List(items), next));
    }
    if rest.starts_with('[') {
        return Ok((
            RawValue::List(parse_inline_list(rest, index + 1)?),
            index + 1,
        ));
    }
    Ok((RawValue::Scalar(strip_quotes(rest)), index + 1))
}

fn parse_inline_list(text: &str, line: usize) -> Result<Vec<(String, usize)>, InvalidSkill> {
    let text = text.trim();
    if !text.starts_with('[') || !text.ends_with(']') {
        return Err(line_error(line, "list must be written as `[a, b]`"));
    }
    let inner = &text[1..text.len() - 1];
    if inner.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut items = Vec::new();
    for item in inner.split(',') {
        let item = strip_quotes(item.trim());
        if item.is_empty() {
            return Err(line_error(line, "empty list item"));
        }
        items.push((item, line));
    }
    Ok(items)
}

fn parse_block(
    lines: &[&str],
    index: usize,
    literal: bool,
) -> Result<(RawValue, usize), InvalidSkill> {
    let start = index + 1;
    let mut end = start;
    while end < lines.len() {
        let line = lines[end];
        if is_fence(line) {
            break;
        }
        if !line.is_empty() && !line.starts_with(' ') && !line.starts_with('\t') {
            break;
        }
        end += 1;
    }

    let mut content_end = end;
    while content_end > start && lines[content_end - 1].trim().is_empty() {
        content_end -= 1;
    }
    let block = &lines[start..content_end];
    let indent = block
        .iter()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            line.chars()
                .take_while(|character| *character == ' ' || *character == '\t')
                .count()
        })
        .min()
        .unwrap_or(0);
    let stripped: Vec<&str> = block
        .iter()
        .map(|line| line.get(indent..).unwrap_or(""))
        .collect();

    let mut value = if literal {
        stripped.join("\n")
    } else {
        fold_block(&stripped)
    };
    if !value.is_empty() {
        value.push('\n');
    }
    Ok((RawValue::Block(value), end))
}

fn fold_block(lines: &[&str]) -> String {
    let mut folded = String::new();
    let mut blank_pending = false;
    for line in lines {
        if line.trim().is_empty() {
            blank_pending = true;
            continue;
        }
        if !folded.is_empty() {
            folded.push(if blank_pending { '\n' } else { ' ' });
        }
        folded.push_str(line.trim_end());
        blank_pending = false;
    }
    folded
}

fn strip_quotes(value: &str) -> String {
    let bytes = value.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return value[1..value.len() - 1].to_string();
        }
    }
    value.to_string()
}

fn scalar(entry: &FrontMatterEntry, key: &str) -> Result<String, InvalidSkill> {
    match &entry.value {
        RawValue::Scalar(value) => Ok(value.trim().to_string()),
        RawValue::List(_) | RawValue::Block(_) => Err(line_error(
            entry.line,
            format!("`{key}` must be a single value"),
        )),
    }
}

/// A value that may be a single scalar or a literal/folded block: the two
/// prose fields (`description`, `completion`).
fn text_value(entry: &FrontMatterEntry, key: &str) -> Result<String, InvalidSkill> {
    match &entry.value {
        RawValue::Scalar(value) => Ok(value.trim().to_string()),
        RawValue::Block(value) => Ok(value.trim().to_string()),
        RawValue::List(_) => Err(line_error(
            entry.line,
            format!("`{key}` must be a single value"),
        )),
    }
}

fn list(entry: &FrontMatterEntry, key: &str) -> Result<Vec<(String, usize)>, InvalidSkill> {
    match &entry.value {
        RawValue::List(items) => Ok(items.clone()),
        RawValue::Scalar(value) if value.is_empty() => Ok(Vec::new()),
        RawValue::Scalar(_) | RawValue::Block(_) => {
            Err(line_error(entry.line, format!("`{key}` must be a list")))
        }
    }
}

fn parse_network(entry: &FrontMatterEntry) -> Result<NetworkNeed, InvalidSkill> {
    match &entry.value {
        RawValue::Scalar(value) if value.eq_ignore_ascii_case("none") => Ok(NetworkNeed::None),
        RawValue::List(items) if items.is_empty() => Ok(NetworkNeed::None),
        RawValue::List(items) => Ok(NetworkNeed::Hosts(
            items.iter().map(|(item, _)| item.clone()).collect(),
        )),
        RawValue::Scalar(_) | RawValue::Block(_) => Err(line_error(
            entry.line,
            "`network` must be `none` or a list of hosts",
        )),
    }
}

fn parse_memory(entry: &FrontMatterEntry) -> Result<MemoryNeed, InvalidSkill> {
    match &entry.value {
        RawValue::Scalar(value) if value.eq_ignore_ascii_case("none") => Ok(MemoryNeed::None),
        RawValue::Scalar(value) => {
            let Some(scopes) = value.trim().strip_prefix("read:") else {
                return Err(line_error(
                    entry.line,
                    "`memory` must be `none` or `read: [scopes]`",
                ));
            };
            let scopes = scopes.trim();
            let items = parse_inline_list(scopes, entry.line)?;
            if items.is_empty() {
                return Ok(MemoryNeed::None);
            }
            Ok(MemoryNeed::Read(
                items.into_iter().map(|(item, _)| item).collect(),
            ))
        }
        RawValue::List(_) | RawValue::Block(_) => Err(line_error(
            entry.line,
            "`memory` must be `none` or `read: [scopes]`",
        )),
    }
}

fn validate_name(name: &str, line: usize, folder_name: &str) -> Result<(), InvalidSkill> {
    if name.is_empty() || name.chars().count() > SKILL_NAME_MAX_CHARS {
        return Err(line_error(
            line,
            format!(
                "`name` must be 1 to {SKILL_NAME_MAX_CHARS} characters of lowercase letters, digits and `-`"
            ),
        ));
    }
    if !name.chars().all(|character| {
        character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
    }) {
        return Err(line_error(
            line,
            "`name` may contain only lowercase letters, digits and `-`",
        ));
    }
    if name != folder_name {
        return Err(line_error(
            line,
            format!("`name` is `{name}` but the folder is `{folder_name}`"),
        ));
    }
    Ok(())
}
