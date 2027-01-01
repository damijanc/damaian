//! Files kept as one Markdown document each, with a JSON head, kept versions,
//! a held version and one cross-process lock (spec 124 D8, spec 125 D8).
//!
//! The layout is the one notes about the code use: the primary file, the five
//! previous versions below `versions/<id>/`, and a held version below
//! `held/<id>.md`. What belongs in the head and the body is the record's own
//! business; this module only owns the file, the lock and the version rules.

use crate::hash::sha256;
use crate::shared_file::{CrossProcessLock, write_replacing};
use serde::Serialize;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::marker::PhantomData;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub(crate) const FILE_SCHEMA: u64 = 1;
/// Many times what the limits allow, so an edit by hand has room.
const FILE_MAX_BYTES: u64 = 1024 * 1024;
const FENCE: &str = "---";
pub(crate) const KEPT_VERSIONS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UndoOutcome {
    Restored { version: u32 },
    Removed,
    ChangedSince,
}

/// Why a shared file operation failed. The stores map it to their own error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FolderError {
    Link(String),
    Io(String),
    Unreadable { file: String, reason: String },
    NotFound,
    NothingToUndo,
}

impl fmt::Display for FolderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Link(message) | Self::Io(message) => formatter.write_str(message),
            Self::Unreadable { file, reason } => write!(formatter, "{file}: {reason}"),
            Self::NotFound => formatter.write_str("There is no such record."),
            Self::NothingToUndo => formatter.write_str("No earlier version is kept."),
        }
    }
}

impl std::error::Error for FolderError {}

impl From<std::io::Error> for FolderError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

impl From<crate::error::ClientError> for FolderError {
    fn from(error: crate::error::ClientError) -> Self {
        Self::Io(error.to_string())
    }
}

/// A record that can be written to a file with a head and a body.
pub(crate) trait VersionedRecord: Clone {
    fn id(&self) -> &str;
    fn version(&self) -> u32;
    /// The Markdown body without the newline that separates it from the head.
    fn render_body(&self) -> String;
    /// The whole file, with the body text as it is stored.
    fn render_parts(&self, last_version: u32, body_hash: &str, body: &str) -> String;
    /// Relative to the folder root. Changing it moves the record, as a move
    /// between scopes does.
    fn record_file(&self) -> String;

    fn body_hash(&self) -> String {
        sha256(self.render_body())
    }

    fn render_file(&self, last_version: u32) -> String {
        let body = self.render_body();
        self.render_parts(last_version, &sha256(&body), &format!("\n{body}"))
    }
}

/// A record with what its file holds beside it.
pub(crate) trait VersionedFile: Sized {
    type Record: VersionedRecord;

    fn parse(content: String) -> std::result::Result<Self, &'static str>;
    fn record(&self) -> &Self::Record;
    fn last_version(&self) -> u32;
    fn stored_body_hash(&self) -> &str;
    fn stored_body(&self) -> &str;
    fn content(&self) -> &str;

    fn edited_by_user(&self) -> bool {
        self.record().body_hash() != self.stored_body_hash()
    }

    fn next_version(&self) -> u32 {
        self.last_version()
            .max(self.record().version())
            .saturating_add(1)
    }
}

pub(crate) enum Loaded<F> {
    Missing,
    /// The reason, which quotes nothing from the file.
    Broken(String),
    File(Box<F>),
}

pub(crate) struct UndoDone<R> {
    pub(crate) record: R,
    pub(crate) outcome: UndoOutcome,
}

/// One folder of records with its lock and its versions.
pub(crate) struct VersionedFolder<F> {
    root: PathBuf,
    _file: PhantomData<fn() -> F>,
}

impl<F> Clone for VersionedFolder<F> {
    fn clone(&self) -> Self {
        Self {
            root: self.root.clone(),
            _file: PhantomData,
        }
    }
}

impl<F> fmt::Debug for VersionedFolder<F> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("VersionedFolder")
            .field("root", &self.root)
            .finish()
    }
}

impl<F: VersionedFile> VersionedFolder<F> {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self {
            root,
            _file: PhantomData,
        }
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn path(&self, file: &str) -> PathBuf {
        self.root.join(file)
    }

    pub(crate) fn refuse_linked_root(&self) -> std::result::Result<(), FolderError> {
        if is_link(&self.root) {
            return Err(FolderError::Link(format!(
                "{} is a link, which Damaian does not follow.",
                self.root.display()
            )));
        }
        Ok(())
    }

    /// Whether a folder between the root and `file` is a link.
    pub(crate) fn is_behind_link(&self, file: &str) -> bool {
        self.path(file)
            .ancestors()
            .skip(1)
            .take_while(|folder| *folder != self.root)
            .any(is_link)
    }

    pub(crate) fn lock(&self) -> std::result::Result<CrossProcessLock, FolderError> {
        self.refuse_linked_root()?;
        fs::create_dir_all(&self.root)?;
        fs::set_permissions(&self.root, fs::Permissions::from_mode(0o700))?;
        let lock = self.root.join(".lock");
        if is_link(&lock) {
            return Err(FolderError::Link(format!("{} is a link.", lock.display())));
        }
        Ok(CrossProcessLock::acquire(&lock)?)
    }

    /// The `.md` files directly in the root, sorted.
    pub(crate) fn markdown_files(&self) -> std::result::Result<Vec<String>, FolderError> {
        self.markdown_files_in("")
    }

    /// The `.md` files directly in `folder`, below the root, sorted. A folder
    /// that is or lies behind a link is refused.
    pub(crate) fn markdown_files_in(
        &self,
        folder: &str,
    ) -> std::result::Result<Vec<String>, FolderError> {
        let dir = if folder.is_empty() {
            self.root.clone()
        } else {
            self.root.join(folder)
        };
        let behind_link = if folder.is_empty() {
            false
        } else {
            self.path(folder)
                .ancestors()
                .take_while(|path| path.starts_with(&self.root))
                .any(is_link)
        };
        if behind_link {
            return Err(FolderError::Link(format!("{} is a link.", dir.display())));
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut files = Vec::new();
        for entry in entries {
            let name = entry?.file_name().to_string_lossy().to_string();
            if name.ends_with(".md") && !name.starts_with('.') {
                files.push(name);
            }
        }
        files.sort();
        Ok(files)
    }

    /// Reads and parses a primary record, which must have its own id and live
    /// at the path its scope names.
    pub(crate) fn load_primary(&self, file: &str, id: &str) -> Loaded<F> {
        match self.read_and_parse(file) {
            Ok(Some(parsed)) => {
                if parsed.record().id() == id && parsed.record().record_file() == file {
                    Loaded::File(Box::new(parsed))
                } else {
                    Loaded::Broken("its name and its id differ".to_string())
                }
            }
            Ok(None) => Loaded::Missing,
            Err(reason) => Loaded::Broken(reason),
        }
    }

    /// Reads and parses a kept or held version, which lies at a path of the
    /// store's own and only has to name the record it belongs to.
    pub(crate) fn load_unit(&self, file: &str, id: &str) -> Loaded<F> {
        match self.read_and_parse(file) {
            Ok(Some(parsed)) => {
                if parsed.record().id() == id {
                    Loaded::File(Box::new(parsed))
                } else {
                    Loaded::Broken("its name and its id differ".to_string())
                }
            }
            Ok(None) => Loaded::Missing,
            Err(reason) => Loaded::Broken(reason),
        }
    }

    fn read_and_parse(&self, file: &str) -> std::result::Result<Option<F>, String> {
        if self.is_behind_link(file) {
            return Err("its folder is a link".to_string());
        }
        let content = match read_text(&self.path(file)) {
            Ok(Some(content)) => content,
            Ok(None) => return Ok(None),
            Err(reason) => return Err(reason.to_string()),
        };
        F::parse(content)
            .map(Some)
            .map_err(|reason| reason.to_string())
    }

    pub(crate) fn expect_primary(
        &self,
        file: &str,
        id: &str,
    ) -> std::result::Result<F, FolderError> {
        self.expect(file, id, Self::load_primary)
    }

    pub(crate) fn expect_unit(&self, file: &str, id: &str) -> std::result::Result<F, FolderError> {
        self.expect(file, id, Self::load_unit)
    }

    fn expect(
        &self,
        file: &str,
        id: &str,
        load: impl Fn(&Self, &str, &str) -> Loaded<F>,
    ) -> std::result::Result<F, FolderError> {
        match load(self, file, id) {
            Loaded::File(parsed) => Ok(*parsed),
            Loaded::Missing => Err(FolderError::NotFound),
            Loaded::Broken(reason) => Err(FolderError::Unreadable {
                file: file.to_string(),
                reason,
            }),
        }
    }

    /// The numbers of the kept versions before this one, oldest first.
    pub(crate) fn kept_versions(
        &self,
        id: &str,
        current_version: u32,
    ) -> std::result::Result<Vec<u32>, FolderError> {
        let folder = format!("versions/{id}");
        // Asked about a file in it, so the folder itself is looked at too.
        if self.is_behind_link(&version_file(id, 1)) {
            return Err(FolderError::Unreadable {
                file: folder,
                reason: "it is behind a link".to_string(),
            });
        }
        let entries = match fs::read_dir(self.path(&folder)) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut versions = Vec::new();
        for entry in entries {
            let name = entry?.file_name().to_string_lossy().to_string();
            versions.extend(
                name.strip_suffix(".md")
                    .and_then(|number| number.parse::<u32>().ok())
                    .filter(|number| *number < current_version),
            );
        }
        versions.sort_unstable();
        Ok(versions)
    }

    /// `write_replacing` follows a link, so one is refused before.
    pub(crate) fn write(&self, file: &str, content: &str) -> std::result::Result<(), FolderError> {
        let path = self.path(file);
        if self.is_behind_link(file) || is_link(&path) {
            return Err(FolderError::Unreadable {
                file: file.to_string(),
                reason: "it is a link".to_string(),
            });
        }
        Ok(write_replacing(&path, content.as_bytes())?)
    }

    /// Writes `content`, which is `new`, after `current`, which joins the kept
    /// versions. The copy is written first, so a crash in between loses nothing.
    pub(crate) fn write_after(
        &self,
        current: &F,
        new: &F::Record,
        content: &str,
    ) -> std::result::Result<(), FolderError> {
        let current_record = current.record();
        let current_file = current_record.record_file();
        let new_file = new.record_file();
        self.write(
            &version_file(current_record.id(), current_record.version()),
            current.content(),
        )?;
        self.write(&new_file, content)?;
        if new_file != current_file && !self.is_behind_link(&current_file) {
            ignore_missing(fs::remove_file(self.path(&current_file)))?;
        }
        let kept = self.kept_versions(new.id(), new.version())?;
        for old in &kept[..kept.len().saturating_sub(KEPT_VERSIONS)] {
            fs::remove_file(self.path(&version_file(new.id(), *old)))?;
        }
        Ok(())
    }

    /// Writes `new` as the next version of `current` and removes a held version
    /// that stood beside it.
    pub(crate) fn write_next(
        &self,
        current: &F,
        new: &F::Record,
        content: &str,
    ) -> std::result::Result<(), FolderError> {
        self.write_after(current, new, content)?;
        let held = held_file(new.id());
        if matches!(self.load_unit(&held, new.id()), Loaded::File(_)) {
            ignore_missing(fs::remove_file(self.path(&held)))?;
        }
        Ok(())
    }

    /// Removes a record, its versions and the held one, if it still is what the
    /// user saw. A linked folder is left alone, because its files are not the
    /// store's.
    pub(crate) fn remove_record(&self, record: &F::Record) -> std::result::Result<(), FolderError> {
        let id = record.id();
        let held = held_file(id);
        if !self.is_behind_link(&held) {
            ignore_missing(fs::remove_file(self.path(&held)))?;
        }
        let versions = format!("versions/{id}");
        if !self.is_behind_link(&versions) {
            ignore_missing(fs::remove_dir_all(self.path(&versions)))?;
        }
        ignore_missing(fs::remove_file(self.path(&record.record_file())))?;
        Ok(())
    }

    /// Takes back the last change: the previous version returns, or a record
    /// that never had another one is removed. A record the user edited since is
    /// [`UndoOutcome::ChangedSince`], because no version holds that edit.
    pub(crate) fn undo(
        &self,
        current: &F,
        expected_version: u32,
    ) -> std::result::Result<UndoDone<F::Record>, FolderError> {
        let record = current.record();
        if record.version() != expected_version || current.edited_by_user() {
            return Ok(UndoDone {
                record: record.clone(),
                outcome: UndoOutcome::ChangedSince,
            });
        }
        let Some(previous) = self.kept_versions(record.id(), record.version())?.pop() else {
            if record.version() > 1 {
                return Err(FolderError::NothingToUndo);
            }
            self.remove_record(record)?;
            return Ok(UndoDone {
                record: record.clone(),
                outcome: UndoOutcome::Removed,
            });
        };
        let file = version_file(record.id(), previous);
        let restored = self.expect_unit(&file, record.id())?;
        let content = restored.record().render_parts(
            current.last_version(),
            restored.stored_body_hash(),
            restored.stored_body(),
        );
        let restored_file = restored.record().record_file();
        let current_file = record.record_file();
        self.write(&restored_file, &content)?;
        fs::remove_file(self.path(&file))?;
        if restored_file != current_file && !self.is_behind_link(&current_file) {
            ignore_missing(fs::remove_file(self.path(&current_file)))?;
        }
        Ok(UndoDone {
            record: restored.record().clone(),
            outcome: UndoOutcome::Restored {
                version: restored.record().version(),
            },
        })
    }
}

pub(crate) fn held_file(id: &str) -> String {
    format!("held/{id}.md")
}

pub(crate) fn version_file(id: &str, version: u32) -> String {
    format!("versions/{id}/{version}.md")
}

pub(crate) fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink())
}

pub(crate) fn ignore_missing(result: std::io::Result<()>) -> std::result::Result<(), FolderError> {
    match result {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

pub(crate) struct Document {
    pub(crate) content: String,
    pub(crate) head: serde_json::Value,
    /// Everything after the head, including the leading newline.
    pub(crate) body: String,
}

/// Splits a file into its JSON head and Markdown body and checks the schema.
pub(crate) fn parse_document(content: String) -> std::result::Result<Document, &'static str> {
    const HEAD: &str = "its head cannot be read";
    // An editor may change the line ends or add a byte order mark.
    let content = content.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let (head, body) = content
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .ok_or(HEAD)?;
    let head: serde_json::Value = serde_json::from_str(head).map_err(|_| HEAD)?;
    match head.get("schema").and_then(serde_json::Value::as_u64) {
        Some(FILE_SCHEMA) => {}
        Some(_) => return Err("another version of Damaian wrote it"),
        None => return Err(HEAD),
    }
    let body = body.to_string();
    Ok(Document {
        content,
        head,
        body,
    })
}

pub(crate) fn render_document<T: Serialize>(head: &T, body: &str) -> String {
    let head =
        serde_json::to_string_pretty(head).expect("a head has only texts, numbers and lists");
    format!("{FENCE}\n{head}\n{FENCE}\n{body}")
}

/// `None` when there is no file. A link is not followed, and nothing that is not
/// a plain file is read.
pub(crate) fn read_text(path: &Path) -> std::result::Result<Option<String>, &'static str> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path);
    let file = match file {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) if error.raw_os_error() == Some(libc::ELOOP) => return Err("it is a link"),
        Err(_) => return Err("it cannot be opened"),
    };
    if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Err("it is not a file");
    }
    let mut bytes = Vec::new();
    if file
        .take(FILE_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return Err("it cannot be read");
    }
    if bytes.len() as u64 > FILE_MAX_BYTES {
        return Err("it is too large");
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| "it is not text")
}

pub(crate) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn tidy_lines(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .split('\n')
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// A line of a text that would read as part of the layout.
pub(crate) fn escape_lines(text: &str, is_layout: fn(&str) -> bool) -> String {
    text.split('\n')
        .map(|line| {
            if is_layout(line) {
                format!("\\{line}")
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn unescape_line(line: &str, is_layout: fn(&str) -> bool) -> &str {
    line.strip_prefix('\\')
        .filter(|rest| is_layout(rest))
        .unwrap_or(line)
}
