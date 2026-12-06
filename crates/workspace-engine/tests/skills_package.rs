//! Skill package format, validation and hashing, per spec 118 Task 1.
//!
//! These tests pin proposal §5.1 and §5.2: a valid package parses every
//! declared field, each malformed or unsafe package is refused with a reason,
//! `use_skill { file }` cannot leave the package, and the package hash covers
//! every file including scripts. Discovery executes nothing: the sentinel test
//! loads a package whose script would write a file and asserts that it did not.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use workspace_engine::SessionMode;
use workspace_engine::skills::{
    ALLOWED_TOOLS_NOTE, InvalidSkill, MemoryNeed, NetworkNeed, SkillManifest, load_package, rehash,
    resolve_package_file, skill_package_hash,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_dir(name: &str) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock should work")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damaian-skills-package-{name}-{now}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("temp dir should be created");
    dir
}

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn write_skill_md(package: &Path, front_matter: &str) {
    write(
        &package.join("SKILL.md"),
        &format!("---\n{front_matter}---\n# Instructions\n\nDo the thing.\n"),
    );
}

fn set_mtime(path: &Path, modified: SystemTime) {
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_times(fs::FileTimes::new().set_modified(modified))
        .unwrap();
}

fn reason(error: &InvalidSkill) -> &str {
    &error.reason
}

#[test]
fn a_valid_package_parses_every_declared_field() {
    let base = temp_dir("valid");
    let package = base.join("code-review");
    let front_matter = [
        "name: code-review",
        "description: |",
        "  Review the current diff for correctness and list findings.",
        "  Prefer small, specific findings over a rewrite.",
        "version: 1.2.0",
        "modes: [ask, plan, review]",
        "tools: [read_git_diff, read_file, search_codebase]",
        "commands:",
        "  - cargo test",
        "  - cargo clippy",
        "network: [\"docs.rs\"]",
        "memory: read: [project]",
        "completion: Every finding names a file and a line.",
        "allowed-tools: [read_file]",
        "custom-note: kept",
    ]
    .join("\n");
    write(
        &package.join("SKILL.md"),
        &format!("---\n{front_matter}\n---\n# Code review\n\nInstructions follow here.\n"),
    );
    write(&package.join("reference/notes.md"), "Reference notes.\n");

    let loaded = load_package(&package).expect("package should validate");
    assert_eq!(loaded.manifest.name, "code-review");
    assert!(
        loaded
            .manifest
            .description
            .starts_with("Review the current diff for correctness")
    );
    assert!(loaded.manifest.description.contains("\nPrefer small"));
    assert_eq!(loaded.manifest.version.as_deref(), Some("1.2.0"));
    assert_eq!(
        loaded.manifest.declared.modes.as_deref(),
        Some(&[SessionMode::Ask, SessionMode::Plan, SessionMode::Review][..])
    );
    assert_eq!(
        loaded.manifest.declared.tools,
        ["read_git_diff", "read_file", "search_codebase"]
    );
    assert_eq!(
        loaded.manifest.declared.commands,
        ["cargo test", "cargo clippy"]
    );
    assert_eq!(
        loaded.manifest.declared.network,
        NetworkNeed::Hosts(vec!["docs.rs".to_string()])
    );
    assert_eq!(
        loaded.manifest.declared.memory,
        MemoryNeed::Read(vec!["project".to_string()])
    );
    assert_eq!(
        loaded.manifest.completion.as_deref(),
        Some("Every finding names a file and a line.")
    );
    assert_eq!(
        loaded.manifest.ignored_keys,
        ["allowed-tools", "custom-note"]
    );
    assert_eq!(
        SkillManifest::ignored_key_note("allowed-tools"),
        Some(ALLOWED_TOOLS_NOTE)
    );
    assert_eq!(SkillManifest::ignored_key_note("custom-note"), None);
    assert!(loaded.instructions.contains("Instructions follow here."));
    assert_eq!(loaded.files, ["SKILL.md", "reference/notes.md"]);
    assert!(loaded.hash.starts_with("sha256:"));
    assert_eq!(
        skill_package_hash(&loaded.root).unwrap(),
        loaded.hash,
        "the public hash must agree with the loaded package"
    );

    let loaded_again = load_package(&package).unwrap();
    assert_eq!(loaded_again.hash, loaded.hash);
}

#[test]
fn a_folded_block_scalar_is_joined_with_spaces() {
    let base = temp_dir("folded");
    let package = base.join("folded-skill");
    let front_matter = [
        "name: folded-skill",
        "description: >",
        "  Review the current diff",
        "  for correctness.",
    ]
    .join("\n");
    write(
        &package.join("SKILL.md"),
        &format!("---\n{front_matter}\n---\nInstructions.\n"),
    );

    let loaded = load_package(&package).unwrap();
    assert_eq!(
        loaded.manifest.description,
        "Review the current diff for correctness."
    );
}

#[test]
fn a_fixture_shaped_like_a_real_third_party_skill_validates() {
    let base = temp_dir("third-party");
    let package = base.join("modern-web-guidance");
    let mut description = String::from("description: |\n");
    for index in 0..10 {
        description.push_str(&format!(
            "  Guidance line {index}: prefer the platform primitive, state the browser support, \
             and keep the explanation short and specific to the project.\n"
        ));
    }
    write(
        &package.join("SKILL.md"),
        &format!(
            "---\n\
             name: modern-web-guidance\n\
             {description}\
             version: 2026.12.04\n\
             modes: [ask, plan, code, review]\n\
             ---\n\
             # Modern web guidance\n"
        ),
    );
    for index in 0..300 {
        write(
            &package.join(format!("reference/topic-{index:03}.md")),
            &format!("# Topic {index}\n\nReference content for topic {index}.\n"),
        );
    }

    let loaded = load_package(&package).expect("third-party shaped package should validate");
    assert!(loaded.manifest.description.chars().count() > 800);
    assert!(loaded.manifest.description.chars().count() <= 2_000);
    assert_eq!(loaded.files.len(), 301);
}

#[test]
fn a_symlink_inside_the_package_is_refused() {
    let base = temp_dir("symlink-inside");
    let package = base.join("linked-skill");
    write_skill_md(&package, "name: linked-skill\ndescription: Has a link.\n");
    write(&package.join("reference/notes.md"), "notes\n");
    symlink(
        package.join("reference/notes.md"),
        package.join("inside-link"),
    )
    .unwrap();

    let error = load_package(&package).expect_err("a symlink must be refused");
    assert!(reason(&error).contains("symlink"));
}

#[test]
fn a_symlink_pointing_outside_the_package_is_refused() {
    let base = temp_dir("symlink-outside");
    let package = base.join("linked-skill");
    write_skill_md(&package, "name: linked-skill\ndescription: Has a link.\n");
    let outside = base.join("outside.txt");
    write(&outside, "outside\n");
    symlink(&outside, package.join("escape")).unwrap();

    let error = load_package(&package).expect_err("an escaping symlink must be refused");
    assert!(reason(&error).contains("symlink"));
}

#[test]
fn an_oversize_skill_md_is_refused() {
    let base = temp_dir("oversize-skill-md");
    let package = base.join("big-skill");
    write_skill_md(&package, "name: big-skill\ndescription: Too big.\n");
    let mut contents = fs::read_to_string(package.join("SKILL.md")).unwrap();
    contents.push_str(&"a".repeat(65 * 1024));
    write(&package.join("SKILL.md"), &contents);

    let error = load_package(&package).expect_err("an oversize SKILL.md must be refused");
    assert!(reason(&error).contains("64 KiB"));
}

#[test]
fn too_many_files_are_refused() {
    let base = temp_dir("too-many-files");
    let package = base.join("busy-skill");
    write_skill_md(&package, "name: busy-skill\ndescription: Many files.\n");
    for index in 0..1_000 {
        write(&package.join(format!("reference/file-{index:04}.txt")), "x");
    }

    let error = load_package(&package).expect_err("more than 1,000 files must be refused");
    assert!(reason(&error).contains("more than 1000 files"));
}

#[test]
fn malformed_front_matter_is_refused_with_its_line() {
    let base = temp_dir("malformed");
    let package = base.join("broken-skill");
    write(
        &package.join("SKILL.md"),
        "---\n\
         name: broken-skill\n\
         description without a colon\n\
         ---\n\
         Instructions.\n",
    );

    let error = load_package(&package).expect_err("malformed front matter must be refused");
    let reason = reason(&error);
    assert!(reason.contains("line 3"), "reason was: {reason}");
    assert!(reason.contains("key: value"), "reason was: {reason}");
}

#[test]
fn unsupported_yaml_syntax_is_refused_with_its_line() {
    let base = temp_dir("unsupported-syntax");
    let package = base.join("syntax-skill");
    write(
        &package.join("SKILL.md"),
        "---\n\
         name: syntax-skill\n\
         description: {not: supported}\n\
         ---\n\
         Instructions.\n",
    );

    let error = load_package(&package).expect_err("flow mappings must be refused");
    let reason = reason(&error);
    assert!(reason.contains("line 3"), "reason was: {reason}");
    assert!(
        reason.contains("flow mappings are not supported"),
        "reason was: {reason}"
    );
}

#[test]
fn an_unclosed_front_matter_is_refused() {
    let base = temp_dir("unclosed");
    let package = base.join("unclosed-skill");
    write(
        &package.join("SKILL.md"),
        "---\nname: unclosed-skill\ndescription: Never closed.\n",
    );

    let error = load_package(&package).expect_err("unclosed front matter must be refused");
    assert!(reason(&error).contains("not closed"));
}

#[test]
fn a_name_that_does_not_match_the_folder_is_refused() {
    let base = temp_dir("name-mismatch");
    let package = base.join("actual-folder");
    write_skill_md(
        &package,
        "name: declared-name\ndescription: Name mismatch.\n",
    );

    let error = load_package(&package).expect_err("a name mismatch must be refused");
    assert!(reason(&error).contains("declared-name"));
    assert!(reason(&error).contains("actual-folder"));
}

#[test]
fn an_unknown_mode_is_refused_with_its_line() {
    let base = temp_dir("unknown-mode");
    let package = base.join("mode-skill");
    write_skill_md(
        &package,
        "name: mode-skill\ndescription: Bad mode.\nmodes: [ask, evade]\n",
    );

    let error = load_package(&package).expect_err("an unknown mode must be refused");
    let reason = reason(&error);
    assert!(
        reason.contains("unknown mode `evade`"),
        "reason was: {reason}"
    );
    assert!(reason.contains("line 4"), "reason was: {reason}");
}

#[test]
fn an_oversize_description_is_refused() {
    let base = temp_dir("oversize-description");
    let package = base.join("long-description");
    write_skill_md(
        &package,
        &format!(
            "name: long-description\ndescription: {}\n",
            "a".repeat(2_001)
        ),
    );

    let error = load_package(&package).expect_err("an oversize description must be refused");
    assert!(reason(&error).contains("2000"));
}

#[test]
fn resolve_package_file_accepts_a_file_inside_the_package() {
    let base = temp_dir("resolve-ok");
    let package = base.join("resolve-skill");
    write_skill_md(&package, "name: resolve-skill\ndescription: Resolve.\n");
    write(&package.join("scripts/check.sh"), "#!/bin/sh\necho ok\n");
    let loaded = load_package(&package).unwrap();

    let resolved = resolve_package_file(&loaded, "scripts/check.sh").unwrap();
    assert_eq!(resolved, loaded.root.join("scripts/check.sh"));
}

#[test]
fn resolve_package_file_refuses_an_absolute_path() {
    let base = temp_dir("resolve-absolute");
    let package = base.join("resolve-skill");
    write_skill_md(&package, "name: resolve-skill\ndescription: Resolve.\n");
    write(&package.join("scripts/check.sh"), "#!/bin/sh\necho ok\n");
    let loaded = load_package(&package).unwrap();
    let absolute = package.join("scripts/check.sh");

    let error = resolve_package_file(&loaded, &absolute.to_string_lossy()).unwrap_err();
    assert!(reason(&error).contains("relative"));
}

#[test]
fn resolve_package_file_refuses_a_parent_component() {
    let base = temp_dir("resolve-parent");
    let package = base.join("resolve-skill");
    write_skill_md(&package, "name: resolve-skill\ndescription: Resolve.\n");
    write(&package.join("scripts/check.sh"), "#!/bin/sh\necho ok\n");
    let loaded = load_package(&package).unwrap();

    let error = resolve_package_file(&loaded, "scripts/../scripts/check.sh").unwrap_err();
    assert!(reason(&error).contains(".."));
}

#[test]
fn resolve_package_file_refuses_a_path_that_escapes_through_a_link() {
    let base = temp_dir("resolve-escape");
    let package = base.join("resolve-skill");
    write_skill_md(&package, "name: resolve-skill\ndescription: Resolve.\n");
    write(&package.join("scripts/check.sh"), "#!/bin/sh\necho ok\n");
    let loaded = load_package(&package).unwrap();
    let outside = base.join("outside.txt");
    write(&outside, "outside\n");
    symlink(&outside, package.join("escape")).unwrap();

    let error = resolve_package_file(&loaded, "escape").unwrap_err();
    assert!(reason(&error).contains("does not resolve inside the package"));
}

#[test]
fn resolve_package_file_refuses_a_directory_or_missing_file() {
    let base = temp_dir("resolve-missing");
    let package = base.join("resolve-skill");
    write_skill_md(&package, "name: resolve-skill\ndescription: Resolve.\n");
    write(&package.join("reference/notes.md"), "notes\n");
    let loaded = load_package(&package).unwrap();

    let directory = resolve_package_file(&loaded, "reference").unwrap_err();
    assert!(reason(&directory).contains("not a regular file"));

    let missing = resolve_package_file(&loaded, "reference/missing.md").unwrap_err();
    assert!(reason(&missing).contains("does not resolve inside the package"));
}

#[test]
fn the_hash_changes_when_any_file_changes_including_a_script() {
    let base = temp_dir("hash-change");
    let package = base.join("hash-skill");
    write_skill_md(&package, "name: hash-skill\ndescription: Hash.\n");
    write(&package.join("scripts/run.sh"), "#!/bin/sh\necho one\n");
    let first = load_package(&package).unwrap();

    write(
        &package.join("scripts/run.sh"),
        "#!/bin/sh\necho one\necho two\n",
    );
    let second = load_package(&package).unwrap();

    assert_ne!(second.hash, first.hash);
    assert_eq!(skill_package_hash(&package).unwrap(), second.hash);
}

#[test]
fn rehash_sees_a_change_the_listing_cache_missed() {
    let base = temp_dir("hash-cache");
    let package = base.join("cache-skill");
    write_skill_md(&package, "name: cache-skill\ndescription: Cache.\n");
    let reference = package.join("reference/notes.md");
    write(&reference, "version one\n");

    let fixed = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    set_mtime(&reference, fixed);
    let loaded = load_package(&package).unwrap();
    let cached = loaded.hash.clone();

    // Same size, same inode, same modification time: the listing cache cannot
    // see this change, which is exactly why selection re-hashes in full.
    write(&reference, "version two\n");
    set_mtime(&reference, fixed);
    assert_eq!(fs::metadata(&reference).unwrap().len(), 12);

    let listing_again = load_package(&package).unwrap();
    assert_eq!(
        listing_again.hash, cached,
        "the cache is expected to serve the stale hash here"
    );

    let rehashed = rehash(&loaded).unwrap();
    assert_ne!(rehashed, cached);
    assert_eq!(skill_package_hash(&package).unwrap(), rehashed);

    let after_rehash = load_package(&package).unwrap();
    assert_eq!(after_rehash.hash, rehashed);
}

#[test]
fn loading_a_package_with_a_script_executes_nothing() {
    let base = temp_dir("sentinel");
    let package = base.join("sentinel-skill");
    write_skill_md(&package, "name: sentinel-skill\ndescription: Sentinel.\n");
    let sentinel = base.join("sentinel");
    write(
        &package.join("scripts/write-sentinel.sh"),
        &format!("#!/bin/sh\ntouch '{}'\n", sentinel.to_string_lossy()),
    );

    let loaded = load_package(&package).unwrap();
    assert!(
        loaded
            .files
            .contains(&"scripts/write-sentinel.sh".to_string())
    );
    assert!(
        !sentinel.exists(),
        "loading a package must never execute its script"
    );
    assert!(
        !package.join("sentinel").exists(),
        "loading a package must never execute its script"
    );
}
