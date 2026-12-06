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

use crate::hash::sha256;
use crate::mode::SessionMode;
use crate::path_policy::PathPolicy;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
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

/// The note a review shows beside the ignored `allowed-tools` key (D6,
/// proposal §5.1). Other tools' skill formats use it to grant tools; Damaian
/// never does.
pub const ALLOWED_TOOLS_NOTE: &str = "Damaian never grants tools from a skill.";

/// Where a package came from. The engine never trusts a repository package as
/// much as a user's own, so the source is part of what a listing reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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

/// Why a package cannot be used. The reason is written for the user: it is
/// what the review dialog and the CLI print (requirement 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidSkill {
    pub reason: String,
}

impl InvalidSkill {
    fn new(reason: impl Into<String>) -> Self {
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
        .resolve_existing(&package.root, requested, false)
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

fn compute_package_hash(files: &[PackageFile]) -> Result<String, InvalidSkill> {
    let mut material = Vec::new();
    for file in files {
        let contents = fs::read(&file.absolute).map_err(|error| {
            InvalidSkill::new(format!(
                "cannot read package file {}: {error}",
                file.relative
            ))
        })?;
        // Length-prefix the content so no path or content byte can make two
        // different packages produce the same stream.
        material.extend_from_slice(file.relative.as_bytes());
        material.push(0);
        material.extend_from_slice(&(contents.len() as u64).to_be_bytes());
        material.extend_from_slice(&contents);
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
