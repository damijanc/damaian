//! Which files a read-only command would read, for the commands whose text
//! does not say (spec 64 §5.8): `grep -r` over a folder, `git diff` and `git
//! show`. The list is made before the command runs. A protected file in it,
//! or anything that keeps the list from being made, means the command asks.
//! Also which files a `*` in a path stands for (§5.9).

use crate::command_policy::{ApprovalCause, normalize_lexically, restricted_reach};
use crate::git_service::read_git;
use crate::path_policy::PathPolicy;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

/// How many files and folders a search may span before Damaian stops listing
/// them and asks instead.
const MAX_SEARCHED_ENTRIES: usize = 50_000;

/// How many protected files the model is told about, to leave them out.
const MAX_REPORTED_FILES: usize = 100;

/// Stands for an unquoted `*` in a word of the read-only tokenizer, so that a
/// quoted one stays an ordinary character. A private-use character, refused in
/// the command itself.
pub(crate) const GLOB_MARK: char = '\u{E002}';

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FileSetRead {
    /// `grep -r` below `paths`. With `only` set, just the files whose name
    /// ends in one of its entries are read.
    Search {
        paths: Vec<String>,
        only: Vec<String>,
        left_out: LeftOut,
    },
    Git(GitRead),
}

/// What `--exclude-dir=` and `--exclude=` take out of a search. grep compares
/// both with the bare name, upper and lower case apart.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LeftOut {
    pub(crate) folders: Vec<String>,
    pub(crate) files: Vec<String>,
}

impl LeftOut {
    /// `*.pem` and `key.pem` are understood. Any other pattern leaves nothing
    /// out here, so the search is checked as if it were not there.
    pub(crate) fn exclude_files(&mut self, pattern: &str) {
        let name = pattern.strip_prefix('*').unwrap_or(pattern);
        if !name.is_empty() && !name.contains(['*', '?', '[', '\\', '/']) {
            self.files.push(pattern.to_string());
        }
    }

    fn has_file(&self, name: &str) -> bool {
        self.files.iter().any(|file| match file.strip_prefix('*') {
            Some(ending) => name.ends_with(ending),
            None => name == file,
        })
    }
}

/// A `git diff` or `git show` whose options were already admitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GitRead {
    /// `git -C <directory>`.
    pub(crate) directory: Option<String>,
    pub(crate) show: bool,
    pub(crate) cached: bool,
    /// The words before `--`, without `<rev>:<path>`, whose path the caller
    /// checks on its own.
    pub(crate) positionals: Vec<String>,
    pub(crate) paths: Vec<String>,
    /// Whether there is a `--`: without one git refuses a word that is both a
    /// file and a revision, with one it takes it as a revision.
    pub(crate) separated: bool,
    /// `git show <rev>:<path>` with no other revision: it prints that file and
    /// no commit.
    pub(crate) only_files: bool,
    /// Whether it prints lines of files, rather than names and counts only.
    pub(crate) prints_contents: bool,
}

/// Why `read`, run in `directory`, has to ask, or `None` when it reads no
/// protected file.
pub(crate) fn blocked_read(
    read: &FileSetRead,
    path_policy: &PathPolicy,
    repository_root: &Path,
    directory: &Path,
) -> Option<ApprovalCause> {
    let checked = match read {
        FileSetRead::Search { .. } => search(read, path_policy, repository_root, directory, 1)
            .and_then(|protected| match protected.into_iter().next() {
                Some(path) => Err(ApprovalCause::RestrictedPath { path }),
                None => Ok(()),
            }),
        FileSetRead::Git(git) => check_git(git, path_policy, repository_root, directory),
    };
    checked.err()
}

/// The protected files `read` would search, up to [`MAX_REPORTED_FILES`].
/// Empty when it is no search or its files cannot be listed.
pub(crate) fn protected_files_in_search(
    read: &FileSetRead,
    path_policy: &PathPolicy,
    repository_root: &Path,
    directory: &Path,
) -> Vec<String> {
    search(
        read,
        path_policy,
        repository_root,
        directory,
        MAX_REPORTED_FILES,
    )
    .unwrap_or_default()
}

/// The files and folders `text` stands for, whose unquoted `*` are
/// [`GLOB_MARK`]s, as the shell will hand them to the program run in
/// `directory`.
///
/// Where shells and their settings differ, more names are returned rather than
/// fewer: names that start with a dot, and names in another case.
pub(crate) fn files_named_by(
    text: &str,
    repository_root: &Path,
    directory: &Path,
) -> Result<Vec<String>, ApprovalCause> {
    // zsh's `extended_glob` gives these a meaning.
    if text.contains(['~', '^', '#']) {
        return Err(unchecked("its file pattern has special characters"));
    }
    let root = normalize_lexically(repository_root);
    let mut found = vec![String::new()];
    let mut seen = 0;
    let parts: Vec<&str> = text.split('/').collect();
    for (index, part) in parts.iter().enumerate() {
        let separator = if index + 1 < parts.len() { "/" } else { "" };
        if !part.contains(GLOB_MARK) {
            for name in &mut found {
                name.push_str(part);
                name.push_str(separator);
            }
            continue;
        }
        if part.starts_with('.') {
            return Err(unchecked("its file pattern may name the folder above"));
        }
        // zsh on macOS compares accented letters in another spelling than the
        // one the file system returns.
        if part.chars().any(|c| c != GLOB_MARK && !c.is_ascii()) {
            return Err(unchecked("its file pattern has letters outside a-z"));
        }
        let mut next = Vec::new();
        for parent in &found {
            let folder = directory.join(parent);
            if !normalize_lexically(&folder).starts_with(&root) {
                return Err(ApprovalCause::OutsideRepository {
                    path: text.replace(GLOB_MARK, "*"),
                });
            }
            if !folder.is_dir() {
                continue;
            }
            let cannot_list = |_| unchecked("a folder in its file pattern cannot be listed");
            for entry in fs::read_dir(&folder).map_err(cannot_list)? {
                seen += 1;
                if seen > MAX_SEARCHED_ENTRIES {
                    return Err(unchecked("its file pattern covers too many files to check"));
                }
                let name = entry.map_err(cannot_list)?.file_name();
                let Some(name) = name.to_str() else {
                    return Err(unchecked("a file name it may cover cannot be read"));
                };
                if matches_pattern(part, name) {
                    next.push(format!("{parent}{name}{separator}"));
                }
            }
        }
        found = next;
    }
    found.retain(|name| fs::symlink_metadata(directory.join(name)).is_ok());
    if found.is_empty() {
        return Err(unchecked("no file matches its file pattern"));
    }
    // The program would read such a name as an option.
    if found.iter().any(|name| name.starts_with('-')) {
        return Err(unchecked("a file name it covers starts with `-`"));
    }
    Ok(found)
}

fn matches_pattern(pattern: &str, name: &str) -> bool {
    let (pattern, name) = (pattern.to_lowercase(), name.to_lowercase());
    let mut pieces = pattern.split(GLOB_MARK);
    let Some(mut rest) = name.strip_prefix(pieces.next().unwrap_or_default()) else {
        return false;
    };
    let last = pieces.next_back().unwrap_or_default();
    for piece in pieces {
        match rest.find(piece) {
            Some(start) => rest = &rest[start + piece.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

fn unchecked(reason: &str) -> ApprovalCause {
    ApprovalCause::UncheckedRead {
        reason: reason.to_string(),
    }
}

/// `path` relative to the repository, unless it is outside it.
fn inside(repository_root: &Path, path: &Path) -> Result<String, ApprovalCause> {
    path.strip_prefix(repository_root)
        .map(|relative| relative.to_string_lossy().into_owned())
        .map_err(|_| ApprovalCause::OutsideRepository {
            path: path.to_string_lossy().into_owned(),
        })
}

/// Walks the folders of a search and returns the protected files in it, up to
/// `limit`. The error is what keeps them from being listed.
fn search(
    read: &FileSetRead,
    path_policy: &PathPolicy,
    repository_root: &Path,
    directory: &Path,
    limit: usize,
) -> Result<Vec<String>, ApprovalCause> {
    let FileSetRead::Search {
        paths,
        only,
        left_out,
    } = read
    else {
        return Ok(Vec::new());
    };
    let mut protected_files = Vec::new();
    let cannot_list = |_| unchecked("a folder it searches cannot be listed");
    let root = fs::canonicalize(repository_root).map_err(cannot_list)?;
    // Each entry says whether a folder above it is already protected.
    let mut pending: Vec<(PathBuf, bool)> = Vec::new();
    for path in paths {
        let named = if path.contains(GLOB_MARK) {
            files_named_by(path, repository_root, directory)?
        } else {
            vec![path.clone()]
        };
        for path in named {
            let path = fs::canonicalize(directory.join(path)).map_err(cannot_list)?;
            pending.push((path, false));
        }
    }
    let name_of = |path: &Path| {
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let mut seen = 0;
    while let Some((path, inside_protected)) = pending.pop() {
        seen += 1;
        if seen > MAX_SEARCHED_ENTRIES {
            return Err(unchecked("it searches too many files to check"));
        }
        let kind = fs::symlink_metadata(&path).map_err(cannot_list)?;
        // `grep -r` does not follow a link it meets on the way; the starting
        // paths are resolved above.
        if kind.is_symlink() {
            continue;
        }
        let relative = inside(&root, &path)?;
        let protected = inside_protected
            || (!relative.is_empty() && path_policy.is_restricted(&relative, kind.is_dir()));
        if kind.is_dir() {
            // Git's packed objects: no file's text is readable there.
            if !protected && path.ends_with(".git/objects") {
                continue;
            }
            for entry in fs::read_dir(&path).map_err(cannot_list)? {
                let entry = entry.map_err(cannot_list)?.path();
                // Only below a starting folder: whether the option applies to
                // the starting folder itself differs between versions.
                if !left_out.folders.contains(&name_of(&entry)) || !entry.is_dir() {
                    pending.push((entry, protected));
                }
            }
        } else if protected
            && (only.is_empty() || only.iter().any(|ending| relative.ends_with(ending)))
            && !left_out.has_file(&name_of(&path))
        {
            protected_files.push(relative);
            if protected_files.len() >= limit {
                break;
            }
        }
    }
    Ok(protected_files)
}

fn check_git(
    read: &GitRead,
    path_policy: &PathPolicy,
    repository_root: &Path,
    directory: &Path,
) -> Result<(), ApprovalCause> {
    let directory = match &read.directory {
        Some(moved) => directory.join(moved),
        None => directory.to_path_buf(),
    };
    let git = |arguments: &[&str]| -> Result<Output, ApprovalCause> {
        read_git(&directory)
            .args(arguments)
            .output()
            .map_err(|_| unchecked("git could not say which files it covers"))
    };
    // Outside a checkout `git diff a b` compares two plain files.
    let top = git(&["rev-parse", "--show-toplevel"])?;
    let top = String::from_utf8(top.stdout)
        .ok()
        .filter(|text| top.status.success() && !text.trim_end_matches('\n').is_empty())
        .ok_or_else(|| unchecked("it does not run in a git checkout"))?;
    let top = PathBuf::from(top.trim_end_matches('\n'));
    // A bare object id can name a file's content, which no list would name.
    // `git show HEAD:file` is told apart by its text and checked as a path.
    for word in &read.positionals {
        if !read.separated && fs::symlink_metadata(directory.join(word)).is_ok() {
            continue;
        }
        let ends: Vec<&str> = match word.split_once("...").or_else(|| word.split_once("..")) {
            Some((from, to)) => vec![from, to],
            None => vec![word],
        };
        for end in ends.into_iter().filter(|end| !end.is_empty()) {
            let commit = format!("{end}^{{commit}}");
            let known = git(&[
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &commit,
            ])?;
            if !known.status.success() {
                return Err(unchecked(&format!(
                    "`{end}` is not a commit or a file here"
                )));
            }
        }
    }
    if !read.prints_contents || read.only_files {
        return Ok(());
    }
    let settings = git(&[
        "config",
        "-z",
        "--get-regexp",
        r"^diff\.(external|submodule|.*\.(textconv|command))$",
    ])?;
    // Exit 1 means that none of them is set.
    if !matches!(settings.status.code(), Some(0 | 1)) {
        return Err(unchecked("git's settings could not be read"));
    }
    let settings = String::from_utf8_lossy(&settings.stdout).into_owned();
    if std::env::var_os("GIT_EXTERNAL_DIFF").is_some()
        || settings
            .split('\0')
            .filter(|setting| !setting.is_empty())
            .any(|setting| {
                !matches!(
                    setting.split_once('\n'),
                    Some(("diff.submodule", "short" | "log"))
                )
            })
    {
        return Err(unchecked(
            "git is set up to use another program or a submodule's files for diffs",
        ));
    }
    // Without renames, both the old and the new name are listed.
    let mut list = if read.show {
        vec!["-c", "log.showSignature=false", "show", "--format=", "-m"]
    } else {
        vec!["diff", "--no-relative"]
    };
    list.extend([
        "--name-only",
        "-z",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
    ]);
    if read.cached {
        list.push("--cached");
    }
    list.extend(read.positionals.iter().map(String::as_str));
    if !read.paths.is_empty() {
        list.push("--");
        list.extend(read.paths.iter().map(String::as_str));
    }
    let listed = git(&list)?;
    if !listed.status.success() {
        return Err(unchecked("git could not say which files it covers"));
    }
    let root = fs::canonicalize(repository_root)
        .map_err(|_| unchecked("the repository cannot be read"))?;
    for name in String::from_utf8_lossy(&listed.stdout).split('\0') {
        let name = name.trim_start_matches('\n');
        if name.is_empty() {
            continue;
        }
        let relative = inside(&root, &top.join(name))?;
        if let Some(path) = restricted_reach(path_policy, &relative, false) {
            return Err(ApprovalCause::RestrictedPath { path });
        }
    }
    Ok(())
}
