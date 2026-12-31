//! Which files a read-only command would read, for the commands whose text
//! does not say (spec 64 §5.8): `grep -r` over a folder, `git diff` and `git
//! show`. The list is made before the command runs. A protected file in it,
//! or anything that keeps the list from being made, means the command asks.

use crate::command_policy::{ApprovalCause, restricted_reach};
use crate::git_service::read_git;
use crate::path_policy::PathPolicy;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

/// How many files and folders a search may span before Damaian stops listing
/// them and asks instead.
const MAX_SEARCHED_ENTRIES: usize = 50_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FileSetRead {
    /// `grep -r` below `paths`. With `only` set, just the files whose name
    /// ends in one of its entries are read.
    Search {
        paths: Vec<String>,
        only: Vec<String>,
    },
    Git(GitRead),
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
        FileSetRead::Search { paths, only } => {
            check_search(paths, only, path_policy, repository_root, directory)
        }
        FileSetRead::Git(git) => check_git(git, path_policy, repository_root, directory),
    };
    checked.err()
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

fn check_search(
    paths: &[String],
    only: &[String],
    path_policy: &PathPolicy,
    repository_root: &Path,
    directory: &Path,
) -> Result<(), ApprovalCause> {
    let cannot_list = |_| unchecked("a folder it searches cannot be listed");
    let root = fs::canonicalize(repository_root).map_err(cannot_list)?;
    // Each entry says whether a folder above it is already protected.
    let mut pending: Vec<(PathBuf, bool)> = Vec::new();
    for path in paths {
        let path = fs::canonicalize(directory.join(path)).map_err(cannot_list)?;
        pending.push((path, false));
    }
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
                pending.push((entry.map_err(cannot_list)?.path(), protected));
            }
        } else if protected
            && (only.is_empty() || only.iter().any(|ending| relative.ends_with(ending)))
        {
            return Err(ApprovalCause::RestrictedPath { path: relative });
        }
    }
    Ok(())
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
