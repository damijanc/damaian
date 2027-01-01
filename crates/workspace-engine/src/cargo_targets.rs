//! Which tests a `cargo … --test <tests>` command can run.
//!
//! `--test` takes the name of a test target: a file or folder in a package's
//! `tests`. Cargo ends with an error for any other name, before a test ran, so
//! a name that is no target must not reach such a command.

use std::path::{Path, PathBuf};

use crate::project_setup::{SetupCommand, TESTS_PLACEHOLDER};

/// How far below the command's directory packages are looked for.
const PACKAGE_DEPTH: usize = 4;
/// Folders read at most. Above it nothing is known, and nothing is refused.
const MAX_FOLDERS: usize = 2_000;

/// Whether `test` is a test target `command` can run. `None` when that is not
/// known: for any other kind of command, and where its packages are not found.
pub(crate) fn names_a_target(
    repository_root: &Path,
    command: &SetupCommand,
    test: &str,
) -> Option<bool> {
    let (before, _) = command.command.split_once(TESTS_PLACEHOLDER)?;
    let words: Vec<&str> = before.split_whitespace().collect();
    if !matches!(words.last(), Some(&"--test" | &"--test="))
        || !words
            .iter()
            .any(|word| word.rsplit('/').next() == Some("cargo"))
    {
        return None;
    }
    let wanted = packages_of(&words);
    let mut folders = 0;
    let mut manifests = Vec::new();
    find_manifests(
        &repository_root.join(&command.directory),
        PACKAGE_DEPTH,
        &mut folders,
        &mut manifests,
    );
    if folders > MAX_FOLDERS {
        return None;
    }
    let packages: Vec<&(PathBuf, String)> = manifests
        .iter()
        .filter(|(_, manifest)| {
            wanted.is_empty()
                || name_in(manifest, "[package]").is_some_and(|name| wanted.contains(&name))
        })
        .collect();
    if packages.is_empty() {
        return None;
    }
    Some(packages.iter().any(|(folder, manifest)| {
        let tests = folder.join("tests");
        tests.join(format!("{test}.rs")).is_file()
            || tests.join(test).join("main.rs").is_file()
            || manifest
                .split("[[test]]")
                .skip(1)
                .any(|table| first_name(table) == Some(test))
    }))
}

/// The packages a command names with `-p` or `--package`.
fn packages_of<'a>(words: &[&'a str]) -> Vec<&'a str> {
    let mut packages = Vec::new();
    for (index, word) in words.iter().enumerate() {
        if matches!(*word, "-p" | "--package") {
            packages.extend(words.get(index + 1).copied());
        } else if let Some(name) = word.strip_prefix("--package=") {
            packages.push(name);
        }
    }
    packages
}

/// `name` in the table that starts with the line `header`.
fn name_in<'a>(manifest: &'a str, header: &str) -> Option<&'a str> {
    let start = manifest
        .lines()
        .position(|line| line.trim() == header)
        .map(|line| {
            manifest
                .lines()
                .take(line + 1)
                .map(|line| line.len() + 1)
                .sum()
        })?;
    first_name(manifest.get(start..)?)
}

/// The `name` key before the next table starts.
fn first_name(table: &str) -> Option<&str> {
    table
        .lines()
        .take_while(|line| !line.trim_start().starts_with('['))
        .find_map(|line| {
            let (key, value) = line.split_once('=')?;
            (key.trim() == "name").then(|| {
                value
                    .split('#')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .trim_matches(['"', '\''])
            })
        })
}

fn find_manifests(
    folder: &Path,
    depth: usize,
    folders: &mut usize,
    found: &mut Vec<(PathBuf, String)>,
) {
    *folders += 1;
    if *folders > MAX_FOLDERS {
        return;
    }
    if let Ok(manifest) = std::fs::read_to_string(folder.join("Cargo.toml")) {
        found.push((folder.to_path_buf(), manifest));
    }
    if depth == 0 {
        return;
    }
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        // `file_type` does not follow a link, so no folder is read twice.
        let is_folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if is_folder && !name.starts_with('.') && name != "target" && name != "node_modules" {
            find_manifests(&entry.path(), depth - 1, folders, found);
        }
    }
}
