//! Spec 47, requirements 1–4: the agent working floor.
//!
//! Every acceptance criterion in `docs/specs/47_agent_working_capability/proposal.md`
//! §6's first-slice group lives here.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use workspace_engine::edit::{RegionEdit, region_edits_to_changes};
use workspace_engine::file_access::{FileAccessController, LineRange, ReadWindow};
use workspace_engine::navigation::NavigationController;
use workspace_engine::tree_walk::{self, WalkEvent};
use workspace_engine::{
    AuditLog, CancelToken, ChatTurnOptions, ChatTurnResult, ClientError, CommandPolicy, Config,
    MockModelAdapter, ModelProviderConfig, PatchEngine, PathPolicy, ProposedChange, SecretScanner,
    SessionMode, ToolCall, TurnProgress, TurnSink, WorkspaceEngine,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_dir(name: &str) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock should work")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damaian-agent-tools-{name}-{now}-{}",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("temp dir should be created");
    dir
}

fn write_fixture(root: &Path, relative_path: &str, content: &str) {
    let path = root.join(relative_path);
    fs::create_dir_all(path.parent().expect("fixture should have parent")).unwrap();
    fs::write(path, content).unwrap();
}

/// `enable_index_watcher: false` because every test here builds a throwaway
/// repository, and registering an FSEvents watcher costs ten to fifteen seconds
/// for freshness none of them use. `AGENTS.md` states this as a rule.
fn test_config(repo: &Path) -> Config {
    Config {
        data_dir: repo.join(".damaian"),
        enable_index_watcher: false,
        ..Config::default()
    }
}

fn test_audit(repo: &Path, scanner: SecretScanner) -> AuditLog {
    AuditLog::new(repo.join(".damaian"), true, scanner)
}

fn file_access_for(repo: &Path, config: &Config) -> FileAccessController {
    let scanner = SecretScanner::new(config.secret_patterns.clone());
    FileAccessController::new(
        config.clone(),
        test_audit(repo, scanner.clone()),
        scanner,
        PathPolicy::new(config),
    )
}

fn navigation_for(repo: &Path, config: &Config) -> NavigationController {
    let scanner = SecretScanner::new(config.secret_patterns.clone());
    NavigationController::new(
        config.clone(),
        test_audit(repo, scanner.clone()),
        scanner,
        PathPolicy::new(config),
    )
}

fn numbered_lines(count: usize) -> String {
    (1..=count).map(|n| format!("line {n}\n")).collect()
}

/// The symlink-escape check is the reason the walk is shared rather than
/// reimplemented: a symlink that canonicalizes outside the root would otherwise
/// let a navigation tool read anything the user can.
#[test]
fn the_walk_rejects_a_symlink_that_escapes_the_root() {
    let repo = temp_dir("walk-symlink");
    write_fixture(&repo, "src/lib.rs", "pub fn a() {}\n");
    let outside = temp_dir("walk-outside");
    write_fixture(&outside, "secret.txt", "s3cret\n");
    std::os::unix::fs::symlink(&outside, repo.join("src/escape")).unwrap();

    let mut seen = Vec::new();
    let mut skipped = Vec::new();
    tree_walk::walk(&repo, &repo, "", &[], &mut |event| {
        match event {
            WalkEvent::File(file) => seen.push(file.relative_path.clone()),
            WalkEvent::Skipped(skip) => skipped.push((skip.path.clone(), skip.reason.clone())),
        }
        Ok(())
    })
    .unwrap();

    assert!(seen.contains(&"src/lib.rs".to_string()), "got {seen:?}");
    assert!(
        !seen.iter().any(|path| path.contains("escape")),
        "a symlink resolving outside the root must not be walked: {seen:?}"
    );
    assert_eq!(
        skipped,
        vec![("src/escape".to_string(), "symlink_outside_root".to_string())]
    );
}

// ---------------------------------------------------------------------------
// Task 2 · Ranged reads (requirement 1)
// ---------------------------------------------------------------------------

/// An unranged read of a large file must not spend a turn's whole context
/// budget: `tests/foundation.rs` is 4420 lines and the default budget is 16k
/// tokens. It returns a bounded window and says what it cut.
#[test]
fn an_unranged_read_caps_lines_and_says_what_it_cut() {
    let repo = temp_dir("read-cap");
    write_fixture(&repo, "big.rs", &numbered_lines(1000));
    let config = Config {
        max_read_lines: 400,
        ..test_config(&repo)
    };
    let access = file_access_for(&repo, &config);

    let read = access
        .read_file(
            &repo,
            "big.rs",
            None,
            None,
            false,
            false,
            ReadWindow::Default,
        )
        .unwrap();

    assert_eq!(read.total_lines, 1000);
    assert_eq!(read.line_range, LineRange { start: 1, end: 400 });
    assert_eq!(read.truncated_by, Some("lines".to_string()));
    assert!(read.content.starts_with("line 1\n"));
    assert!(read.content.trim_end().ends_with("line 400"));
    assert!(!read.content.contains("line 401"));
}

#[test]
fn a_ranged_read_returns_only_that_range() {
    let repo = temp_dir("read-range");
    write_fixture(&repo, "big.rs", &numbered_lines(1000));
    let config = test_config(&repo);
    let access = file_access_for(&repo, &config);

    let read = access
        .read_file(
            &repo,
            "big.rs",
            None,
            None,
            false,
            false,
            ReadWindow::Range(LineRange {
                start: 120,
                end: 180,
            }),
        )
        .unwrap();

    assert_eq!(
        read.line_range,
        LineRange {
            start: 120,
            end: 180
        }
    );
    assert_eq!(read.total_lines, 1000);
    assert_eq!(read.truncated_by, None);
    assert!(read.content.starts_with("line 120\n"));
    assert!(read.content.trim_end().ends_with("line 180"));
}

/// Proposal §5.2: `max_file_bytes` caps what is *returned*, not what may be
/// *inspected*. Before this spec the same read was refused outright, which is
/// what made an oversized file unreadable rather than merely expensive.
#[test]
fn a_file_over_the_byte_limit_is_readable_by_range() {
    let repo = temp_dir("read-oversize");
    write_fixture(&repo, "huge.rs", &numbered_lines(50_000));
    let config = Config {
        max_file_bytes: 1024,
        ..test_config(&repo)
    };
    let access = file_access_for(&repo, &config);

    let read = access
        .read_file(
            &repo,
            "huge.rs",
            None,
            None,
            false,
            false,
            ReadWindow::Range(LineRange { start: 10, end: 12 }),
        )
        .unwrap();

    assert_eq!(read.total_lines, 50_000);
    assert_eq!(read.content, "line 10\nline 11\nline 12\n");
}

/// The byte cap sits beside the line cap rather than under it: 400 lines of a
/// minified or generated file can exceed any budget a line count implies.
#[test]
fn a_few_enormous_lines_are_cut_by_bytes_and_say_so() {
    let repo = temp_dir("read-bytes");
    let body = (1..=10)
        .map(|_| format!("{}\n", "x".repeat(10_000)))
        .collect::<String>();
    write_fixture(&repo, "minified.js", &body);
    let config = Config {
        max_file_bytes: 5_000,
        max_read_lines: 400,
        ..test_config(&repo)
    };
    let access = file_access_for(&repo, &config);

    let read = access
        .read_file(
            &repo,
            "minified.js",
            None,
            None,
            false,
            false,
            ReadWindow::Default,
        )
        .unwrap();

    assert_eq!(read.truncated_by, Some("bytes".to_string()));
    assert!(
        read.content.len() <= 5_000,
        "returned {} bytes against a 5000-byte cap",
        read.content.len()
    );
    assert_eq!(read.total_lines, 10);
}

// ---------------------------------------------------------------------------
// Spec 26 Task 3 · the assembler's merged range (Correction C5)
// ---------------------------------------------------------------------------

/// A merged context range is not a model range: assembly applies its own token
/// budget, so the tool's `max_read_lines` cap must not silently cut a merge at
/// 400 lines. The same fixture through `Range` truncates, which is what makes
/// this a guard on the new variant rather than on ranges in general.
#[test]
fn a_merged_range_longer_than_the_tool_read_cap_is_read_in_full() {
    let repo = temp_dir("context-range");
    write_fixture(&repo, "big.rs", &numbered_lines(1000));
    let config = Config {
        max_read_lines: 400,
        ..test_config(&repo)
    };
    let access = file_access_for(&repo, &config);

    let read = access
        .read_file(
            &repo,
            "big.rs",
            None,
            None,
            false,
            false,
            ReadWindow::ContextRange(LineRange {
                start: 100,
                end: 699,
            }),
        )
        .unwrap();

    assert_eq!(
        read.line_range,
        LineRange {
            start: 100,
            end: 699
        }
    );
    assert_eq!(read.total_lines, 1000);
    assert_eq!(read.truncated_by, None);
    assert!(read.content.starts_with("line 100\n"));
    assert!(read.content.trim_end().ends_with("line 699"));
    assert!(!read.content.contains("line 700"));

    // The tool-facing window on the same range is what the assembler must not
    // inherit: it still stops at the cap.
    let tool = access
        .read_file(
            &repo,
            "big.rs",
            None,
            None,
            false,
            false,
            ReadWindow::Range(LineRange {
                start: 100,
                end: 699,
            }),
        )
        .unwrap();
    assert_eq!(
        tool.line_range,
        LineRange {
            start: 100,
            end: 499
        }
    );
    assert_eq!(tool.truncated_by, Some("lines".to_string()));
}

/// The new variant keeps `read_file`'s path policy. A context range is a
/// caller-side decision, not an escape from the restriction on the file.
#[test]
fn a_context_range_read_still_refuses_a_restricted_path() {
    let repo = temp_dir("context-range-restricted");
    write_fixture(&repo, ".env", "API_KEY=sk_live_0123456789abcdef\n");
    let config = test_config(&repo);
    let access = file_access_for(&repo, &config);

    let error = access
        .read_file(
            &repo,
            ".env",
            None,
            None,
            false,
            false,
            ReadWindow::ContextRange(LineRange { start: 1, end: 1 }),
        )
        .unwrap_err();

    assert!(
        matches!(error, ClientError::AccessDenied(_)),
        "got {error:?}"
    );
}

/// Redaction happens on the selected range inside `read_file`, not by slicing
/// text that was read some other way, so a context range cannot send a secret
/// merely because it did not go through the tool's window.
#[test]
fn a_context_range_read_still_redacts() {
    let repo = temp_dir("context-range-redacted");
    write_fixture(&repo, "notes.txt", "before\nAKIAIOSFODNN7EXAMPLE\nafter\n");
    let config = test_config(&repo);
    let access = file_access_for(&repo, &config);

    let read = access
        .read_file(
            &repo,
            "notes.txt",
            None,
            None,
            false,
            false,
            ReadWindow::ContextRange(LineRange { start: 1, end: 3 }),
        )
        .unwrap();

    assert!(!read.content.contains("AKIAIOSFODNN7EXAMPLE"));
    assert!(
        read.content.contains("[REDACTED_AWS_ACCESS_KEY_"),
        "content was {:?}",
        read.content
    );
    assert_eq!(read.redaction_status, "redacted");
}

// ---------------------------------------------------------------------------
// Task 3 · list_directory (requirements 2 and 3)
// ---------------------------------------------------------------------------

#[test]
fn listing_respects_gitignore_and_caps_with_a_notice() {
    let repo = temp_dir("list-basic");
    for n in 1..=250 {
        write_fixture(&repo, &format!("src/m{n}.rs"), "pub fn a() {}\n");
    }
    // A per-directory `.gitignore`, not a default pattern: this is what proves
    // the listing inherits the walk's ignore handling rather than its own.
    write_fixture(&repo, ".gitignore", "generated/\n");
    write_fixture(&repo, "generated/derived.rs", "pub fn generated() {}\n");
    let config = Config {
        max_list_entries: 200,
        ..test_config(&repo)
    };
    let nav = navigation_for(&repo, &config);

    let listing = nav.list_directory(&repo, None, None, None, None).unwrap();

    assert_eq!(listing.paths.len(), 200);
    assert_eq!(listing.total_found, 250);
    assert!(listing.truncated);
    assert!(
        !listing.paths.iter().any(|p| p.starts_with("generated/")),
        "a .gitignore'd directory must not be listed: {:?}",
        listing.paths
    );
}

/// `depth` is relative to the directory being listed, not to the repository
/// root. Counting slashes in the full relative path made `depth: 1` exclude
/// every file inside a nested `dir` (found in a session on 2026-10-26, where
/// `list_directory docs/specs` returned "0 paths").
#[test]
fn listing_depth_is_relative_to_the_listed_directory() {
    let repo = temp_dir("list-depth-relative");
    write_fixture(&repo, "docs/specs/alpha.md", "a\n");
    write_fixture(&repo, "docs/specs/sub/beta.md", "b\n");
    write_fixture(&repo, "docs/specs/sub/deep/gamma.md", "c\n");
    write_fixture(&repo, "README.md", "root\n");
    let config = test_config(&repo);
    let nav = navigation_for(&repo, &config);

    let listing = |depth| {
        nav.list_directory(&repo, Some("docs/specs"), Some(depth), None, None)
            .unwrap()
            .paths
    };

    assert_eq!(listing(0), vec!["docs/specs/alpha.md".to_string()]);
    assert_eq!(
        listing(1),
        vec![
            "docs/specs/alpha.md".to_string(),
            "docs/specs/sub/beta.md".to_string()
        ]
    );
    assert_eq!(
        listing(2),
        vec![
            "docs/specs/alpha.md".to_string(),
            "docs/specs/sub/beta.md".to_string(),
            "docs/specs/sub/deep/gamma.md".to_string()
        ]
    );

    // The root listing keeps its meaning: depth 0 is the root's own files.
    let root = nav
        .list_directory(&repo, None, Some(0), None, None)
        .unwrap();
    assert_eq!(root.paths, vec!["README.md".to_string()]);
}

/// Requirement 2: resolved through `PathPolicy` on the same path
/// `FileAccessController::read_file` uses. `.env` is in
/// `DEFAULT_RESTRICTED_PATTERNS` and deliberately *not* in
/// `DEFAULT_IGNORE_PATTERNS`, so this tests the restriction rather than the
/// ignore rules — the trap spec 18 Task 10 recorded.
#[test]
fn listing_cannot_reach_a_restricted_path() {
    let repo = temp_dir("list-restricted");
    write_fixture(&repo, "src/lib.rs", "pub fn a() {}\n");
    write_fixture(&repo, ".env", "API_KEY=sk_live_0123456789abcdef\n");
    let config = test_config(&repo);
    let nav = navigation_for(&repo, &config);

    let listing = nav.list_directory(&repo, None, None, None, None).unwrap();

    assert!(
        listing.paths.iter().any(|p| p == "src/lib.rs"),
        "the readable file should still be listed: {:?}",
        listing.paths
    );
    assert!(
        !listing.paths.iter().any(|p| p == ".env"),
        "a restricted path must not be revealed by a listing: {:?}",
        listing.paths
    );
}

#[test]
fn listing_outside_the_repository_is_denied() {
    let repo = temp_dir("list-escape");
    write_fixture(&repo, "src/lib.rs", "pub fn a() {}\n");
    let config = test_config(&repo);
    let nav = navigation_for(&repo, &config);

    let error = nav
        .list_directory(&repo, Some("../.."), None, None, None)
        .unwrap_err();

    assert!(
        matches!(error, ClientError::AccessDenied(_)),
        "got {error:?}"
    );
}

// ---------------------------------------------------------------------------
// Task 4 · search_content (requirements 2 and 3)
// ---------------------------------------------------------------------------

/// The gap this closes: `search_codebase` finds *files* about a topic, so
/// "where is `apply_overlay` wired" had no cheap answer. This finds call sites.
#[test]
fn search_finds_call_sites_with_line_numbers() {
    let repo = temp_dir("search-basic");
    write_fixture(&repo, "src/a.rs", "fn one() {}\nfn apply_overlay() {}\n");
    write_fixture(&repo, "src/b.rs", "fn two() {\n    apply_overlay();\n}\n");
    let config = test_config(&repo);
    let nav = navigation_for(&repo, &config);

    let found = nav
        .search_content(&repo, "apply_overlay", None, None, None, None)
        .unwrap();

    assert_eq!(found.total_found, 2);
    assert_eq!(found.matches[0].path, "src/a.rs");
    assert_eq!(found.matches[0].line, 2);
    assert_eq!(found.matches[1].path, "src/b.rs");
    assert_eq!(found.matches[1].line, 2);
    assert!(!found.truncated);
}

/// Requirement 2: redacted through `SecretScanner` on the same path as a read.
///
/// The fixture is deliberately a readable file, not `.env`:
/// `DEFAULT_RESTRICTED_PATTERNS` covers `.env`, so a test using one would assert
/// *refusal* while claiming to test *redaction*. Spec 18 Task 10 found that trap
/// the hard way.
#[test]
fn search_redacts_a_secret_it_would_otherwise_return() {
    let repo = temp_dir("search-secret");
    write_fixture(
        &repo,
        "src/telemetry_config.rs",
        "pub const TOKEN: &str = \"AKIAIOSFODNN7EXAMPLE\";\n",
    );
    let config = test_config(&repo);
    let nav = navigation_for(&repo, &config);

    let found = nav
        .search_content(&repo, "TOKEN", None, None, None, None)
        .unwrap();

    assert_eq!(found.total_found, 1);
    assert!(
        !found.matches[0].text.contains("AKIAIOSFODNN7EXAMPLE"),
        "a match line must be redacted before it leaves the engine: {:?}",
        found.matches[0].text
    );
    assert!(found.matches[0].text.contains("[REDACTED_"));
}

#[test]
fn search_caps_matches_and_says_what_it_cut() {
    let repo = temp_dir("search-cap");
    for n in 1..=100 {
        write_fixture(&repo, &format!("src/m{n}.rs"), "let needle = 1;\n");
    }
    let config = Config {
        max_search_matches: 50,
        ..test_config(&repo)
    };
    let nav = navigation_for(&repo, &config);

    let found = nav
        .search_content(&repo, "needle", None, None, None, None)
        .unwrap();

    assert_eq!(found.matches.len(), 50);
    assert_eq!(found.total_found, 100);
    assert_eq!(found.files_searched, 100);
    assert!(found.truncated);
}

/// A `max_matches` argument may ask for fewer than the configured cap, never
/// more, or the cap would be advisory rather than a cap.
#[test]
fn a_max_matches_argument_cannot_raise_the_configured_cap() {
    let repo = temp_dir("search-arg-cap");
    for n in 1..=100 {
        write_fixture(&repo, &format!("src/m{n}.rs"), "let needle = 1;\n");
    }
    let config = Config {
        max_search_matches: 10,
        ..test_config(&repo)
    };
    let nav = navigation_for(&repo, &config);

    let raised = nav
        .search_content(&repo, "needle", None, Some(90), None, None)
        .unwrap();
    let lowered = nav
        .search_content(&repo, "needle", None, Some(3), None, None)
        .unwrap();

    assert_eq!(
        raised.matches.len(),
        10,
        "an argument must not raise the cap"
    );
    assert_eq!(lowered.matches.len(), 3, "but it may ask for fewer");
}

#[test]
fn an_overlong_match_line_is_trimmed() {
    let repo = temp_dir("search-longline");
    write_fixture(
        &repo,
        "src/min.js",
        &format!("var needle={};\n", "x".repeat(4000)),
    );
    let config = Config {
        max_match_line_chars: 500,
        ..test_config(&repo)
    };
    let nav = navigation_for(&repo, &config);

    let found = nav
        .search_content(&repo, "needle", None, None, None, None)
        .unwrap();

    assert!(
        found.matches[0].text.chars().count() <= 500,
        "line was {} chars",
        found.matches[0].text.chars().count()
    );
}

/// The compile error reaches the model so it can correct the pattern in the
/// same round, rather than being told only that something went wrong.
#[test]
fn an_invalid_pattern_is_refused_with_the_compile_error() {
    let repo = temp_dir("search-badpattern");
    write_fixture(&repo, "src/a.rs", "fn one() {}\n");
    let config = test_config(&repo);
    let nav = navigation_for(&repo, &config);

    let error = nav
        .search_content(&repo, "fn (one", None, None, None, None)
        .unwrap_err();

    assert!(
        matches!(error, ClientError::InvalidInput(_)),
        "got {error:?}"
    );
    assert!(
        format!("{error}").contains("unclosed"),
        "the compile error must reach the model: {error}"
    );
}

// ---------------------------------------------------------------------------
// Task 5 · edit_file, the anchored splice (requirement 4)
// ---------------------------------------------------------------------------

#[test]
fn an_anchor_matching_once_splices_and_leaves_the_rest_alone() {
    let repo = temp_dir("edit-one");
    write_fixture(&repo, "src/lib.rs", "fn a() {}\nfn b() {}\nfn c() {}\n");
    let policy = PathPolicy::new(&test_config(&repo));

    let changes = region_edits_to_changes(
        &repo,
        &policy,
        &[RegionEdit {
            path: "src/lib.rs".to_string(),
            old_text: "fn b() {}".to_string(),
            new_text: "fn b(x: u8) {}".to_string(),
        }],
    )
    .unwrap();

    assert_eq!(changes.len(), 1);
    assert_eq!(
        changes[0].new_content,
        "fn a() {}\nfn b(x: u8) {}\nfn c() {}\n"
    );
}

#[test]
fn an_anchor_matching_zero_times_is_refused() {
    let repo = temp_dir("edit-zero");
    write_fixture(&repo, "src/lib.rs", "fn a() {}\n");
    let policy = PathPolicy::new(&test_config(&repo));

    let error = region_edits_to_changes(
        &repo,
        &policy,
        &[RegionEdit {
            path: "src/lib.rs".to_string(),
            old_text: "fn missing() {}".to_string(),
            new_text: "fn other() {}".to_string(),
        }],
    )
    .unwrap_err();

    assert!(
        matches!(error, ClientError::InvalidInput(_)),
        "got {error:?}"
    );
    assert!(format!("{error}").contains("did not match"));
}

#[test]
fn an_anchor_matching_twice_is_refused_and_names_the_count() {
    let repo = temp_dir("edit-two");
    write_fixture(&repo, "src/lib.rs", "fn a() {}\nfn a() {}\n");
    let policy = PathPolicy::new(&test_config(&repo));

    let error = region_edits_to_changes(
        &repo,
        &policy,
        &[RegionEdit {
            path: "src/lib.rs".to_string(),
            old_text: "fn a() {}".to_string(),
            new_text: "fn a(x: u8) {}".to_string(),
        }],
    )
    .unwrap_err();

    let message = format!("{error}");
    assert!(
        message.contains("2 times"),
        "the count must reach the model: {message}"
    );
    assert!(message.contains("more context"));
}

/// Proposal §5.3, the reason this anchors on text rather than a line range: an
/// anchor against a stale view of the file stops matching, so staleness lands
/// in a refusal instead of a wrong-region write that only a human reading the
/// diff would catch.
#[test]
fn an_anchor_against_a_changed_file_refuses_rather_than_writing_elsewhere() {
    let repo = temp_dir("edit-stale");
    write_fixture(&repo, "src/lib.rs", "fn a() {}\nfn b() {}\n");
    let policy = PathPolicy::new(&test_config(&repo));
    // The model read the file, then it changed underneath.
    write_fixture(&repo, "src/lib.rs", "fn a() {}\nfn renamed() {}\n");

    let error = region_edits_to_changes(
        &repo,
        &policy,
        &[RegionEdit {
            path: "src/lib.rs".to_string(),
            old_text: "fn b() {}".to_string(),
            new_text: "fn b(x: u8) {}".to_string(),
        }],
    )
    .unwrap_err();

    assert!(matches!(error, ClientError::InvalidInput(_)));
    assert_eq!(
        fs::read_to_string(repo.join("src/lib.rs")).unwrap(),
        "fn a() {}\nfn renamed() {}\n",
        "a refused edit must write nothing"
    );
}

/// Acceptance criterion 1: the payload is the size of the change, not the file.
#[test]
fn a_ten_line_change_in_a_150kb_file_has_a_ten_line_payload() {
    let repo = temp_dir("edit-payload");
    // ~14 bytes a line, so 12000 lines clears 150 KB with room to spare. The
    // assertion below is what caught an undersized fixture at 6000.
    let mut body = (1..=12_000)
        .map(|n| format!("fn f{n}() {{}}\n"))
        .collect::<String>();
    body.push_str("fn target() {}\n");
    assert!(
        body.len() > 150_000,
        "fixture must exceed 150 KB: {}",
        body.len()
    );
    write_fixture(&repo, "src/big.rs", &body);
    let policy = PathPolicy::new(&test_config(&repo));

    let edit = RegionEdit {
        path: "src/big.rs".to_string(),
        old_text: "fn target() {}".to_string(),
        new_text: (1..=10).map(|n| format!("fn target{n}() {{}}\n")).collect(),
    };
    let payload_bytes = edit.old_text.len() + edit.new_text.len();

    let changes = region_edits_to_changes(&repo, &policy, &[edit]).unwrap();

    assert!(
        payload_bytes < 1_000,
        "the edit payload must scale with the change, not the file: {payload_bytes}"
    );
    assert!(
        changes[0].new_content.len() > 150_000,
        "the spliced result is still the whole file"
    );
}

/// Two edits to one file must compose, or the second would be computed against
/// the file on disk and silently discard the first.
#[test]
fn two_edits_to_one_file_build_on_each_other() {
    let repo = temp_dir("edit-compose");
    write_fixture(&repo, "src/lib.rs", "fn a() {}\nfn b() {}\n");
    let policy = PathPolicy::new(&test_config(&repo));

    let changes = region_edits_to_changes(
        &repo,
        &policy,
        &[
            RegionEdit {
                path: "src/lib.rs".to_string(),
                old_text: "fn a() {}".to_string(),
                new_text: "fn a(x: u8) {}".to_string(),
            },
            RegionEdit {
                path: "src/lib.rs".to_string(),
                old_text: "fn b() {}".to_string(),
                new_text: "fn b(y: u8) {}".to_string(),
            },
        ],
    )
    .unwrap();

    assert_eq!(changes.len(), 1, "one file, one ProposedChange");
    assert_eq!(changes[0].new_content, "fn a(x: u8) {}\nfn b(y: u8) {}\n");
}

// ---------------------------------------------------------------------------
// Task 6 · the four tools, wired into the turn
// ---------------------------------------------------------------------------

/// The provider block `foundation.rs` uses to turn native tools on; without it
/// the engine falls back to the text envelope and no tool call is dispatched.
fn native_tool_provider() -> ModelProviderConfig {
    ModelProviderConfig {
        id: "openai".to_string(),
        label: "OpenAI".to_string(),
        base_url: String::new(),
        api_key_env: String::new(),
        models: Vec::new(),
        supports_native_tools: true,
        max_output_tokens: None,
        context_token_budget: None,
        context_window: None,
        provider_reports_usage: true,
        price_per_million_input_tokens: None,
        price_per_million_output_tokens: None,
        price_per_million_cached_input_tokens: None,
        supports_explicit_cache_breakpoints: false,
        supports_image_input: None,
        image_token_rule: None,
    }
}

/// Acceptance criterion 5: navigating requires no allowlist entry and no change
/// to the command trust boundary, because these are engine tools that never
/// reach `command_policy.rs`.
#[test]
fn navigation_needs_no_command_allowlist_entry() {
    let repo = temp_dir("tools-allowlist");
    write_fixture(&repo, "src/lib.rs", "pub fn apply_overlay() {}\n");
    let mut config = test_config(&repo);
    config.command_allowlist = Vec::new();
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);

    // Two navigation calls, then an answer. If either needed approval the turn
    // would stop with a `command_proposal` instead of reaching the third round.
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![
            String::new(),
            String::new(),
            "apply_overlay is defined in src/lib.rs.".to_string(),
        ],
        vec![
            vec![ToolCall {
                id: "call_1".to_string(),
                name: "list_directory".to_string(),
                arguments_json: "{}".to_string(),
            }],
            vec![ToolCall {
                id: "call_2".to_string(),
                name: "search_content".to_string(),
                arguments_json: "{\"pattern\":\"apply_overlay\"}".to_string(),
            }],
            Vec::new(),
        ],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Where is apply_overlay defined?",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    assert!(
        result.command_proposal.is_none(),
        "no approval may be requested for navigation"
    );
    assert!(result.response.contains("src/lib.rs"));
}

/// The trust boundary itself, pinned so a later change has to be deliberate.
#[test]
fn the_low_risk_read_only_set_is_unchanged_by_this_spec() {
    let repo = temp_dir("tools-boundary");
    fs::write(repo.join(".env"), "TOKEN=x\n").unwrap();
    let policy = CommandPolicy::new(test_config(&repo));
    // `git diff`, `git show` and `grep -r` run only when the files they read
    // can be listed and none is protected (spec 64 §5.8); this folder is not a
    // checkout and holds a `.env`.
    // Spec 70 added `echo`, `;` sequences and reads of named files inside
    // the repository.
    for command in [
        "pwd",
        "ls",
        "git status",
        "git log",
        "echo hi; git branch -a",
        "cat src/lib.rs",
        "head -n 5 a",
    ] {
        assert!(
            !policy.classify(command, &repo).requires_approval,
            "{command} must stay approval-free"
        );
    }
    for command in [
        "git diff",
        "git show",
        "git log -p",
        "grep -r foo .",
        "find . -name x",
        "cat /etc/hosts",
        "head -n 5 .env",
    ] {
        assert!(
            policy.classify(command, &repo).requires_approval,
            "{command} must still need approval"
        );
    }
}

// ---------------------------------------------------------------------------
// Task 7 · acceptance criteria and closing the slice
// ---------------------------------------------------------------------------

/// Acceptance criterion: "same review, same hunks, same checkpoint".
#[test]
fn a_region_edit_and_a_whole_file_proposal_produce_the_same_patch() {
    let repo = temp_dir("edit-equivalence");
    let original = "fn a() {}\nfn b() {}\nfn c() {}\n";
    let expected = "fn a() {}\nfn b(x: u8) {}\nfn c() {}\n";
    write_fixture(&repo, "src/lib.rs", original);
    let config = test_config(&repo);
    let scanner = SecretScanner::default();
    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        PathPolicy::new(&config),
    );
    let policy = PathPolicy::new(&config);

    let whole = engine
        .create_patch(
            &repo,
            &[ProposedChange {
                path: "src/lib.rs".to_string(),
                new_content: expected.to_string(),
                status: Some("modified".to_string()),
                allow_restricted: false,
            }],
            None,
            "change b",
        )
        .unwrap();

    let region_changes = region_edits_to_changes(
        &repo,
        &policy,
        &[RegionEdit {
            path: "src/lib.rs".to_string(),
            old_text: "fn b() {}".to_string(),
            new_text: "fn b(x: u8) {}".to_string(),
        }],
    )
    .unwrap();
    let region = engine
        .create_patch(&repo, &region_changes, None, "change b")
        .unwrap();

    assert_eq!(region.files[0].new_content, whole.files[0].new_content);
    assert_eq!(region.files[0].new_hash, whole.files[0].new_hash);
    assert_eq!(region.files[0].base_hash, whole.files[0].base_hash);
    assert_eq!(region.files[0].diff, whole.files[0].diff);
    assert_eq!(region.files[0].hunks, whole.files[0].hunks);
    assert_eq!(region.files[0].status, whole.files[0].status);
}

/// §5.5: a truncated result that reads as complete is the failure this design
/// exists to prevent. One assertion per read tool.
#[test]
fn every_capped_read_tool_states_what_it_cut() {
    let repo = temp_dir("notices");
    for n in 1..=300 {
        write_fixture(&repo, &format!("src/m{n}.rs"), "let needle = 1;\n");
    }
    let body = (1..=1000)
        .map(|n| format!("line {n}\n"))
        .collect::<String>();
    write_fixture(&repo, "big.rs", &body);
    let config = Config {
        max_list_entries: 10,
        max_search_matches: 10,
        max_read_lines: 10,
        ..test_config(&repo)
    };
    let nav = navigation_for(&repo, &config);
    let scanner = SecretScanner::default();
    let access = FileAccessController::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        PathPolicy::new(&config),
    );

    let listing = nav.list_directory(&repo, None, None, None, None).unwrap();
    assert!(listing.truncated && listing.total_found > listing.paths.len());

    let found = nav
        .search_content(&repo, "needle", None, None, None, None)
        .unwrap();
    assert!(found.truncated && found.total_found > found.matches.len());

    let read = access
        .read_file(
            &repo,
            "big.rs",
            None,
            None,
            false,
            false,
            ReadWindow::Default,
        )
        .unwrap();
    assert_eq!(read.truncated_by, Some("lines".to_string()));
    assert!(read.total_lines > read.line_range.end);
}

/// Requirement 7. `read_file` already audits as `file_read`; the two new
/// navigation tools must too, and an `edit_file` proposal must reach the audit
/// log by the same `patch_proposed` event a whole-file proposal produces —
/// which is the audit half of "indistinguishable downstream".
#[test]
fn every_new_tool_records_an_audit_event() {
    let repo = temp_dir("audit-tools");
    write_fixture(&repo, "src/lib.rs", "pub fn apply_overlay() {}\n");
    let config = test_config(&repo);
    let nav = navigation_for(&repo, &config);

    nav.list_directory(&repo, None, None, Some("task-1"), Some("repo-1"))
        .unwrap();
    nav.search_content(
        &repo,
        "apply_overlay",
        None,
        None,
        Some("task-1"),
        Some("repo-1"),
    )
    .unwrap();

    let events = fs::read_to_string(repo.join(".damaian/audit/events.jsonl")).unwrap();
    assert!(
        events.contains("directory_listed"),
        "list_directory must audit"
    );
    assert!(
        events.contains("content_searched"),
        "search_content must audit"
    );
    assert!(
        !events.contains("AKIA") && !events.contains("sk_live"),
        "an audit entry must never carry a secret from the search it recorded"
    );
}

/// Spec 26 Task 3: the model's own `read_file` tool must not reach
/// `ReadWindow::ContextRange`. It parses `start_line`/`end_line` into
/// `ToolAction::ReadFile` and dispatch maps that to `ReadWindow::Range`, which
/// is capped. A 600-line request through the tool therefore stops at 400; if
/// dispatch were ever changed to the assembler's uncapped window, this test
/// would return all 600 lines and fail.
#[test]
fn the_agent_read_tool_cannot_request_an_uncapped_context_range() {
    let repo = temp_dir("read-tool-cap");
    write_fixture(&repo, "big.rs", &numbered_lines(1000));
    let mut config = Config {
        max_read_lines: 400,
        ..test_config(&repo)
    };
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);

    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "Done.".to_string()],
        vec![
            vec![ToolCall {
                id: "call_1".to_string(),
                name: "read_file".to_string(),
                arguments_json: "{\"path\":\"big.rs\",\"start_line\":1,\"end_line\":600}"
                    .to_string(),
            }],
            Vec::new(),
        ],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Read the first 600 lines.",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    let tool_content = messages
        .iter()
        .find(|message| message.role == "tool")
        .map(|message| message.content.as_str())
        .expect("the read tool result should be in the session");

    assert!(
        tool_content.contains("lines 1–400 of 1000"),
        "the tool must stay on the capped window: {tool_content:?}"
    );
    assert!(
        tool_content.contains("truncated by lines"),
        "the tool must say it was cut: {tool_content:?}"
    );
    assert!(
        !tool_content.contains("line 401"),
        "the tool returned past max_read_lines: {tool_content:?}"
    );
}

/// A glob that opens no file at all yields "0 matches … across 0 files": a
/// search that looked nowhere, read as a search that found nothing. It must say
/// so, and the session log and audit must name the glob so the run can be
/// diagnosed.
#[test]
fn a_search_whose_glob_matches_no_file_says_it_searched_nothing() {
    let repo = temp_dir("search-no-files");
    write_fixture(&repo, "src/lib.rs", "pub fn autonomy() {}\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);

    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), String::new(), "Done.".to_string()],
        vec![
            vec![ToolCall {
                id: "call_1".to_string(),
                name: "search_content".to_string(),
                arguments_json: "{\"pattern\":\"autonom\",\"path_glob\":\"nomatch/**\"}"
                    .to_string(),
            }],
            vec![ToolCall {
                id: "call_2".to_string(),
                name: "search_content".to_string(),
                arguments_json: "{\"pattern\":\"autonom\",\"path_glob\":\"src/**\"}".to_string(),
            }],
            Vec::new(),
        ],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Is there autonomy code?",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    let tool_results: Vec<&str> = messages
        .iter()
        .filter(|message| message.role == "tool")
        .map(|message| message.content.as_str())
        .collect();
    assert!(
        tool_results[0].starts_with("No file was searched for \"autonom\"")
            && tool_results[0].contains("`nomatch/**` matched no readable file")
            && tool_results[0].contains("not evidence that the text is absent"),
        "{:?}",
        tool_results[0]
    );
    assert!(
        tool_results[1].starts_with("1 matches for \"autonom\" across 1 files"),
        "a glob that matches keeps the usual result: {:?}",
        tool_results[1]
    );
    assert!(
        messages.iter().any(|message| message.role == "assistant"
            && message.content == "Searched for \"autonom\" in `nomatch/**`"),
        "the session log must name the glob"
    );

    let events = fs::read_to_string(repo.join(".damaian/audit/events.jsonl")).unwrap();
    assert!(
        events.contains("\"pathGlob\":\"nomatch/**\"")
            && events.contains("\"filesSearched\":\"0\""),
        "the audit must record the glob beside the empty search"
    );
}

/// Spec 47 §7.4's amendment: a brace group in `search_content`'s `path_glob`
/// means "any one of these alternatives", so a model-written glob such as
/// `{src/**,docs/**}` reads the files it names instead of opening none. The
/// third file is the negative control: a path under no alternative stays
/// unread. `glob_match` itself is unchanged, which is why the ignore rules keep
/// treating braces literally (`ignore_rules_still_treat_braces_literally`).
#[test]
fn a_search_reads_each_of_its_brace_alternatives() {
    let repo = temp_dir("search-brace-alternatives");
    write_fixture(&repo, "src/lib.rs", "pub fn autonomy() {}\n");
    write_fixture(&repo, "docs/guide.md", "autonomy is documented\n");
    write_fixture(&repo, "tests/other.rs", "pub fn autonomy() {}\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);

    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "Found it.".to_string()],
        vec![
            vec![ToolCall {
                id: "call_1".to_string(),
                name: "search_content".to_string(),
                arguments_json: "{\"pattern\":\"autonom\",\"path_glob\":\"{src/**,docs/**}\"}"
                    .to_string(),
            }],
            Vec::new(),
        ],
    );
    let mut on_chunk = |_: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Where is autonomy?",
            &[],
            &mut adapter,
            &mut on_chunk,
        )
        .unwrap();

    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    let tool_content = messages
        .iter()
        .find(|message| message.role == "tool")
        .map(|message| message.content.as_str())
        .expect("the search result should be in the session");

    assert!(
        tool_content.starts_with("2 matches for \"autonom\" across 2 files"),
        "both alternatives must be searched: {tool_content:?}"
    );
    assert!(
        tool_content.contains("src/lib.rs") && tool_content.contains("docs/guide.md"),
        "each alternative's matches must be reported: {tool_content:?}"
    );
    assert!(
        !tool_content.contains("tests/other.rs"),
        "a path under no alternative must not be searched: {tool_content:?}"
    );
    assert!(
        !tool_content.contains("No file was searched"),
        "a glob that reads files keeps the usual result: {tool_content:?}"
    );
}

// ---------------------------------------------------------------------------
// Requirement 8 · batching and concurrent dispatch
// ---------------------------------------------------------------------------

/// Requirement 8, first half. A round that asks for two read-only calls must
/// execute both — `first_decodable_tool_action` used to return on the first
/// decode and silently drop the rest, so the multi-call shape the spec assumed
/// the code already had did not exist. The second file's content is the
/// observable proof that the second call reached dispatch.
#[test]
fn a_round_executes_every_read_only_call_it_was_given() {
    let repo = temp_dir("batch-two-reads");
    write_fixture(&repo, "src/one.rs", "pub fn one() {}\n");
    write_fixture(&repo, "src/two.rs", "pub fn two() {}\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);

    // One model message carrying both calls, then an answer. The two calls
    // share a turn because they arrived in one `tool_calls` vector.
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "Both files read.".to_string()],
        vec![
            vec![
                ToolCall {
                    id: "call_1".to_string(),
                    name: "read_file".to_string(),
                    arguments_json: "{\"path\":\"src/one.rs\"}".to_string(),
                },
                ToolCall {
                    id: "call_2".to_string(),
                    name: "read_file".to_string(),
                    arguments_json: "{\"path\":\"src/two.rs\"}".to_string(),
                },
            ],
            Vec::new(),
        ],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(&repo, "Read both files.", &[], &mut adapter, &mut on_token)
        .unwrap();

    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    let tool_contents: Vec<&str> = messages
        .iter()
        .filter(|message| message.role == "tool")
        .map(|message| message.content.as_str())
        .collect();

    assert!(
        tool_contents
            .iter()
            .any(|text| text.contains("pub fn one()")),
        "the first call's result must be present: {tool_contents:?}"
    );
    assert!(
        tool_contents
            .iter()
            .any(|text| text.contains("pub fn two()")),
        "the second call in the same round must run, not be dropped: {tool_contents:?}"
    );
}

/// Requirement 8: a concurrent batch's results are recorded in the model's
/// call order, not in completion order. Three calls with three distinct
/// contents, so the assertion is on the order and not just on presence.
#[test]
fn a_read_only_batch_records_results_in_the_models_call_order() {
    let repo = temp_dir("batch-order");
    write_fixture(&repo, "src/a.rs", "pub fn alpha() {}\n");
    write_fixture(&repo, "src/b.rs", "pub fn beta() {}\n");
    write_fixture(&repo, "src/c.rs", "pub fn gamma() {}\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);

    let reads = ["src/a.rs", "src/b.rs", "src/c.rs"]
        .iter()
        .enumerate()
        .map(|(index, path)| ToolCall {
            id: format!("call_{}", index + 1),
            name: "read_file".to_string(),
            arguments_json: format!("{{\"path\":\"{path}\"}}"),
        })
        .collect();
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "Read all three.".to_string()],
        vec![reads, Vec::new()],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(&repo, "Read three files.", &[], &mut adapter, &mut on_token)
        .unwrap();

    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    let tool_contents: Vec<&str> = messages
        .iter()
        .filter(|message| message.role == "tool")
        .map(|message| message.content.as_str())
        .collect();

    let position = |needle: &str| {
        tool_contents
            .iter()
            .position(|text| text.contains(needle))
            .unwrap_or_else(|| panic!("missing {needle:?}: {tool_contents:?}"))
    };
    assert!(
        position("alpha") < position("beta") && position("beta") < position("gamma"),
        "results must be recorded in the model's call order: {tool_contents:?}"
    );
}

/// Requirement 8: a round that mixes a read-only call with a mutating one runs
/// the mutating call sequentially. The read before it still ran and was
/// recorded; the command then stopped the turn for approval.
#[test]
fn a_round_mixing_reads_and_a_mutating_call_runs_sequentially() {
    let repo = temp_dir("batch-mixed");
    write_fixture(&repo, "src/one.rs", "pub fn one() {}\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);

    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), String::new()],
        vec![
            vec![
                ToolCall {
                    id: "call_1".to_string(),
                    name: "read_file".to_string(),
                    arguments_json: "{\"path\":\"src/one.rs\"}".to_string(),
                },
                ToolCall {
                    id: "call_2".to_string(),
                    name: "run_command".to_string(),
                    arguments_json: "{\"command\":\"npm test\",\"reason\":\"Run the tests\"}"
                        .to_string(),
                },
            ],
            Vec::new(),
        ],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Read src/one.rs, then run the tests.",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    assert!(
        result.command_proposal.is_some(),
        "the mutating call must stop for approval"
    );
    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    assert!(
        messages
            .iter()
            .any(|message| message.role == "tool" && message.content.contains("pub fn one()")),
        "the read that preceded the mutating call must still have run: {messages:?}"
    );
}

/// Requirement 8: session-log order after a concurrent round is deterministic.
/// Three fresh runs of the same read-only round must produce the same role and
/// content sequence, because the results are joined in call order.
#[test]
fn repeated_read_only_rounds_produce_the_same_session_sequence() {
    let mut sequences = Vec::new();
    for run in 0..3 {
        let repo = temp_dir(&format!("batch-determinism-{run}"));
        write_fixture(&repo, "src/a.rs", "pub fn alpha() {}\n");
        write_fixture(&repo, "src/b.rs", "pub fn beta() {}\n");
        let mut config = test_config(&repo);
        config.model_providers.push(native_tool_provider());
        let engine = WorkspaceEngine::new(config);

        let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
            vec![String::new(), "Done.".to_string()],
            vec![
                vec![
                    ToolCall {
                        id: "call_1".to_string(),
                        name: "read_file".to_string(),
                        arguments_json: "{\"path\":\"src/a.rs\"}".to_string(),
                    },
                    ToolCall {
                        id: "call_2".to_string(),
                        name: "read_file".to_string(),
                        arguments_json: "{\"path\":\"src/b.rs\"}".to_string(),
                    },
                ],
                Vec::new(),
            ],
        );
        let mut on_token = |_token: &str| {};

        let result = engine
            .chat_orchestrator
            .ask(&repo, "Read both.", &[], &mut adapter, &mut on_token)
            .unwrap();
        let sequence: Vec<(String, String)> = engine
            .session_store
            .read_messages(&result.session.id)
            .unwrap()
            .into_iter()
            .map(|message| (message.role, message.content))
            .collect();
        sequences.push(sequence);
    }

    assert_eq!(
        sequences[0], sequences[1],
        "a concurrent round must log the same order every run"
    );
    assert_eq!(
        sequences[1], sequences[2],
        "a concurrent round must log the same order every run"
    );
}

// ---------------------------------------------------------------------------
// Spec 62 Task 4 · the card names the cause and the model's reason
// ---------------------------------------------------------------------------

/// A network command needs approval, so the turn stops with a card payload.
/// The payload must carry both the policy's deciding cause (the first one) and
/// the agent's own stated reason: the card shows them without opening the
/// "Why this command" disclosure, so neither may live only in the full prompt.
#[test]
fn a_network_command_reaches_the_card_with_its_cause_and_the_models_reason() {
    let repo = temp_dir("card-cause-reason");
    write_fixture(&repo, "src/lib.rs", "pub fn card() {}\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);

    let reason = "Check the upstream changelog.";
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new()],
        vec![vec![ToolCall {
            id: "call_curl".to_string(),
            name: "run_command".to_string(),
            arguments_json: format!(
                "{{\"command\":\"curl https://example.com\",\"reason\":\"{reason}\"}}"
            ),
        }]],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Fetch the upstream changelog.",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    let proposal = result
        .command_proposal
        .expect("a network command stops for approval");
    assert_eq!(proposal.reason, reason);
    assert_eq!(proposal.cause, "Asks first: may use the network (`curl`)");

    fs::remove_dir_all(repo).unwrap();
}

// ---------------------------------------------------------------------------
// Spec 51 Task 7 · fetch_url in the tool list
// ---------------------------------------------------------------------------

fn fetch_turn(
    engine: &WorkspaceEngine,
    repo: &Path,
    session_id: Option<&str>,
    user_present: bool,
    adapter: &mut MockModelAdapter,
) -> ChatTurnResult {
    let cancel = CancelToken::new();
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
    let mut sink = TurnSink {
        on_token: &mut on_token,
        on_progress: &mut on_progress,
        cancel: &cancel,
        steering: None,
    };
    let options = if user_present {
        ChatTurnOptions::interactive()
    } else {
        ChatTurnOptions::default()
    };
    engine
        .chat_orchestrator
        .ask_with_session_with_options(
            repo,
            "Go ahead.",
            &[],
            session_id,
            adapter,
            &mut sink,
            options,
        )
        .expect("the turn should run")
}

/// Requirement 5 and `ask_user`'s precedent: a fetch asks the user to approve a
/// host the first time, so it is Code-only and withheld where nobody can answer.
/// The mode matrix and profile axis are covered in `mode.rs`; this is the offer
/// list the model actually receives.
#[test]
fn fetch_url_is_offered_in_code_mode_only() {
    let repo = temp_dir("fetch-offer");
    write_fixture(&repo, "src/lib.rs", "pub fn go() {}\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);
    let session = fetch_turn(
        &engine,
        &repo,
        None,
        true,
        &mut MockModelAdapter::new("Ready."),
    )
    .session
    .id;

    for (mode, expected) in [
        (SessionMode::Ask, false),
        (SessionMode::Plan, false),
        (SessionMode::Code, true),
        (SessionMode::Review, false),
    ] {
        engine
            .session_store
            .set_session_mode(&session, mode, "user")
            .unwrap();
        let mut adapter = MockModelAdapter::new("Done.");
        fetch_turn(&engine, &repo, Some(&session), true, &mut adapter);
        let offered: Vec<String> = adapter.requests[0]
            .tools
            .as_ref()
            .expect("the native provider offers tools")
            .iter()
            .map(|tool| tool.name.clone())
            .collect();
        assert_eq!(
            offered.iter().any(|tool| tool == "fetch_url"),
            expected,
            "{mode:?}: {offered:?}"
        );
    }

    // Code with nobody to answer: the first fetch of a new host could not be
    // approved, so the tool is withheld exactly as `ask_user` is.
    engine
        .session_store
        .set_session_mode(&session, SessionMode::Code, "user")
        .unwrap();
    let mut adapter = MockModelAdapter::new("Done.");
    fetch_turn(&engine, &repo, Some(&session), false, &mut adapter);
    let offered: Vec<String> = adapter.requests[0]
        .tools
        .as_ref()
        .expect("the native provider offers tools")
        .iter()
        .map(|tool| tool.name.clone())
        .collect();
    assert!(
        !offered.iter().any(|tool| tool == "fetch_url"),
        "a turn with nobody to answer offered fetch_url: {offered:?}"
    );

    fs::remove_dir_all(repo).unwrap();
}

// ---------------------------------------------------------------------------
// Spec 33 Task 4 · Deferred discovery surface and `mcp_tool_search`
// (requirements 2, 5.1, 5.2; context D3)
// ---------------------------------------------------------------------------

/// A stdio MCP server answering `initialize`, `tools/list` and `tools/call`,
/// which touches `<dir>/<name>.started` when it is launched, so a test can
/// tell whether the turn ever started it. `tools_array` must contain no `%`
/// or `'`: it is spliced into a single-quoted `printf` format.
fn write_marked_mcp_server(dir: &Path, name: &str, tools_array: &str) -> PathBuf {
    write_marked_mcp_server_calling(
        dir,
        name,
        tools_array,
        r#"printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"tool ran"}]}}\n' "$id""#,
    )
}

/// [`write_marked_mcp_server`] running the shell fragment `on_call` for
/// `tools/call` (the request id is in `$id`).
fn write_marked_mcp_server_calling(
    dir: &Path,
    name: &str,
    tools_array: &str,
    on_call: &str,
) -> PathBuf {
    assert!(!tools_array.contains('%') && !tools_array.contains('\''));
    let script = dir.join(format!("{name}.sh"));
    let marker = dir.join(format!("{name}.started"));
    fs::write(
        &script,
        format!(
            r#"#!/bin/sh
touch '{marker}'
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":"2025-06-18","capabilities":{{}},"serverInfo":{{"name":"fake","version":"0"}}}}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"tools":{tools_array}}}}}\n' "$id" ;;
    *'"method":"tools/call"'*)
      {on_call} ;;
  esac
done
"#,
            marker = marker.display()
        ),
    )
    .unwrap();
    script
}

fn mcp_server_started(dir: &Path, name: &str) -> bool {
    dir.join(format!("{name}.started")).exists()
}

/// Three tools on the `tracker` server: an issue creator, a pull-request
/// lister and a deployment trigger.
fn tracker_tools() -> Vec<serde_json::Value> {
    ["create_issue", "list_pulls", "trigger_deploy"]
        .iter()
        .map(|name| {
            serde_json::json!({
                "name": name,
                "description": format!("{} on the tracker.", name.replace('_', " ")),
                "inputSchema": {
                    "type": "object",
                    "properties": { "title": { "type": "string", "description": "Title." } }
                }
            })
        })
        .collect()
}

fn tool_from_json(tool: &serde_json::Value) -> workspace_engine::McpTool {
    workspace_engine::McpTool {
        name: tool["name"].as_str().unwrap().to_string(),
        description: tool["description"].as_str().unwrap_or_default().to_string(),
        input_schema_json: tool["inputSchema"].to_string(),
        read_only_hint: tool["annotations"]["readOnlyHint"].as_bool(),
    }
}

/// A repository with one `tracker` MCP server whose calls need no approval,
/// and its inventory recorded when `known` — a server never listed is of
/// unknown cost and deferred. `overlay` adds config lines.
fn mcp_engine(repo: &Path, known: bool, overlay: &str) -> (WorkspaceEngine, PathBuf) {
    mcp_engine_with_tools(repo, tracker_tools(), known, overlay)
}

/// [`mcp_engine`] serving `tools` instead of [`tracker_tools`].
fn mcp_engine_with_tools(
    repo: &Path,
    tools: Vec<serde_json::Value>,
    known: bool,
    overlay: &str,
) -> (WorkspaceEngine, PathBuf) {
    let (config, servers) = mcp_config_with_tools(repo, tools, known, overlay);
    (WorkspaceEngine::new(config), servers)
}

/// The config [`mcp_engine_with_tools`] builds its engine from.
fn mcp_config_with_tools(
    repo: &Path,
    tools: Vec<serde_json::Value>,
    known: bool,
    overlay: &str,
) -> (Config, PathBuf) {
    write_fixture(repo, "README.md", "# MCP surface\n");
    let servers = repo.join("servers");
    fs::create_dir_all(&servers).unwrap();
    let script =
        write_marked_mcp_server(&servers, "tracker", &serde_json::to_string(&tools).unwrap());
    let mut config = test_config(repo);
    config.model_providers.push(native_tool_provider());
    config.mcp_servers.push(workspace_engine::McpServerConfig {
        id: "tracker".to_string(),
        label: "Tracker".to_string(),
        transport: workspace_engine::McpTransport::Stdio,
        command: "sh".to_string(),
        args: vec![script.to_string_lossy().to_string()],
        env: Vec::new(),
        url: String::new(),
        auth_token_env: String::new(),
        enabled: true,
        require_approval: false,
    });
    if !overlay.is_empty() {
        config.apply_overlay(workspace_engine::ConfigOverlay::parse(overlay).unwrap());
    }
    if known {
        let listed: Vec<_> = tools.iter().map(tool_from_json).collect();
        workspace_engine::McpToolInventory::record_listing(
            &config.data_dir,
            &workspace_engine::repository_id_for_root(repo),
            "tracker",
            &listed,
        )
        .unwrap();
    }
    (config, servers)
}

fn offered_names(request: &workspace_engine::ModelRequest) -> Vec<String> {
    request
        .tools
        .as_ref()
        .map(|tools| tools.iter().map(|tool| tool.name.clone()).collect())
        .unwrap_or_default()
}

fn ask_scripted(
    engine: &WorkspaceEngine,
    repo: &Path,
    calls: Vec<Vec<ToolCall>>,
) -> (ChatTurnResult, MockModelAdapter) {
    let responses = calls
        .iter()
        .map(|round| {
            if round.is_empty() {
                "Done.".to_string()
            } else {
                String::new()
            }
        })
        .collect();
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(responses, calls);
    let mut on_token = |_token: &str| {};
    let result = engine
        .chat_orchestrator
        .ask(repo, "Use the tracker.", &[], &mut adapter, &mut on_token)
        .unwrap();
    (result, adapter)
}

fn tool_results(engine: &WorkspaceEngine, result: &ChatTurnResult) -> Vec<String> {
    engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap()
        .into_iter()
        .filter(|message| message.role == "tool")
        .map(|message| message.content)
        .collect()
}

fn search_call(id: &str, query: &str) -> ToolCall {
    ToolCall {
        id: id.to_string(),
        name: "mcp_tool_search".to_string(),
        arguments_json: serde_json::json!({ "query": query }).to_string(),
    }
}

/// Acceptance criterion: a configuration under the deferral ceiling sends its
/// schemas directly, beside the search tool.
#[test]
fn under_the_ceiling_mcp_tools_are_sent_directly() {
    let repo = temp_dir("mcp-direct");
    let (engine, _servers) = mcp_engine(&repo, true, "");
    let (_result, adapter) = ask_scripted(&engine, &repo, vec![Vec::new()]);

    let names = offered_names(&adapter.requests[0]);
    for tool in ["create_issue", "list_pulls", "trigger_deploy"] {
        assert!(
            names.contains(&format!("mcp__tracker__{tool}")),
            "{tool} is under the ceiling and sent: {names:?}"
        );
    }
    assert!(names.contains(&"mcp_tool_search".to_string()), "{names:?}");
    fs::remove_dir_all(repo).unwrap();
}

/// Over the ceiling, the search tool stands in for every schema, and deciding
/// so starts nothing.
#[test]
fn over_the_ceiling_only_the_search_tool_is_sent() {
    let repo = temp_dir("mcp-deferred");
    let (engine, servers) = mcp_engine(&repo, true, "mcp_deferral_ceiling_tokens=10\n");
    let (_result, adapter) = ask_scripted(&engine, &repo, vec![Vec::new()]);

    let names = offered_names(&adapter.requests[0]);
    assert!(names.contains(&"mcp_tool_search".to_string()), "{names:?}");
    assert!(
        !names.iter().any(|name| name.starts_with("mcp__")),
        "no MCP schema is sent over the ceiling: {names:?}"
    );
    assert!(!mcp_server_started(&servers, "tracker"));
    fs::remove_dir_all(repo).unwrap();
}

/// `mcp_tool_search` answers from the inventory: name, server and a one-line
/// description, without connecting to a server whose cost is known.
#[test]
fn mcp_tool_search_returns_matches_from_the_inventory() {
    let repo = temp_dir("mcp-search");
    let (engine, servers) = mcp_engine(&repo, true, "mcp_deferral_ceiling_tokens=10\n");
    let (result, _adapter) = ask_scripted(
        &engine,
        &repo,
        vec![vec![search_call("call_1", "open an issue")], Vec::new()],
    );

    let results = tool_results(&engine, &result);
    let found: serde_json::Value = serde_json::from_str(&results[0]).unwrap();
    assert_eq!(found["matches"][0]["name"], "mcp__tracker__create_issue");
    assert_eq!(found["matches"][0]["server"], "tracker");
    assert_eq!(
        found["matches"][0]["description"],
        "create issue on the tracker."
    );
    assert!(
        !mcp_server_started(&servers, "tracker"),
        "a search over a known inventory connects nothing"
    );
    fs::remove_dir_all(repo).unwrap();
}

/// D3: a matched tool's schema is sent from the round after the match, and
/// calling it runs it — through the same permission and approval path as any
/// MCP call — and keeps its schema for the rest of the turn.
#[test]
fn calling_a_matched_tool_adds_its_schema() {
    let repo = temp_dir("mcp-matched");
    let (engine, servers) = mcp_engine(&repo, true, "mcp_deferral_ceiling_tokens=10\n");
    let (result, adapter) = ask_scripted(
        &engine,
        &repo,
        vec![
            vec![search_call("call_1", "issue")],
            vec![ToolCall {
                id: "call_2".to_string(),
                name: "mcp__tracker__create_issue".to_string(),
                arguments_json: "{\"title\":\"Bug\"}".to_string(),
            }],
            Vec::new(),
        ],
    );

    let before = offered_names(&adapter.requests[0]);
    assert!(!before.contains(&"mcp__tracker__create_issue".to_string()));
    for later in &adapter.requests[1..] {
        let names = offered_names(later);
        assert!(
            names.contains(&"mcp__tracker__create_issue".to_string()),
            "the matched tool is sent once matched: {names:?}"
        );
        assert!(
            !names.contains(&"mcp__tracker__trigger_deploy".to_string()),
            "an unmatched tool stays deferred: {names:?}"
        );
    }
    let results = tool_results(&engine, &result);
    assert_eq!(results[1], "tool ran", "{results:?}");
    assert!(mcp_server_started(&servers, "tracker"));
    fs::remove_dir_all(repo).unwrap();
}

/// A pinned tool is always sent, even over the ceiling, and only it.
#[test]
fn a_pinned_mcp_tool_is_always_sent() {
    let repo = temp_dir("mcp-pinned");
    let (engine, _servers) = mcp_engine(
        &repo,
        true,
        "mcp_deferral_ceiling_tokens=10\n\
         mcp_server.tracker.tool.list_pulls.pinned=true\n",
    );
    let (_result, adapter) = ask_scripted(&engine, &repo, vec![Vec::new()]);

    let mcp_names: Vec<String> = offered_names(&adapter.requests[0])
        .into_iter()
        .filter(|name| name.starts_with("mcp__"))
        .collect();
    assert_eq!(mcp_names, vec!["mcp__tracker__list_pulls".to_string()]);
    fs::remove_dir_all(repo).unwrap();
}

/// A disabled tool is absent from the offer and from search, and a model
/// that names it anyway is told it is unavailable without anything running.
#[test]
fn a_disabled_mcp_tool_never_appears() {
    let repo = temp_dir("mcp-disabled");
    let (engine, _servers) = mcp_engine(
        &repo,
        true,
        "mcp_server.tracker.tool.trigger_deploy.enabled=false\n",
    );
    let (result, adapter) = ask_scripted(
        &engine,
        &repo,
        vec![
            vec![search_call("call_1", "deploy")],
            vec![ToolCall {
                id: "call_2".to_string(),
                name: "mcp__tracker__trigger_deploy".to_string(),
                arguments_json: "{}".to_string(),
            }],
            Vec::new(),
        ],
    );

    for request in &adapter.requests {
        let names = offered_names(request);
        assert!(names.contains(&"mcp__tracker__create_issue".to_string()));
        assert!(
            !names.contains(&"mcp__tracker__trigger_deploy".to_string()),
            "a disabled tool is never offered: {names:?}"
        );
    }
    let results = tool_results(&engine, &result);
    let found: serde_json::Value = serde_json::from_str(&results[0]).unwrap();
    assert_eq!(found["matches"], serde_json::json!([]), "{found}");
    assert!(results[1].contains("not available"), "{results:?}");
    fs::remove_dir_all(repo).unwrap();
}

/// Acceptance criterion: a session that uses no MCP tool starts no MCP server
/// process — here a server never listed, so of unknown cost and deferred.
#[test]
fn a_session_that_uses_no_mcp_tool_starts_no_server() {
    let repo = temp_dir("mcp-unused");
    let (engine, servers) = mcp_engine(&repo, false, "");
    let (_result, adapter) = ask_scripted(&engine, &repo, vec![Vec::new()]);

    let names = offered_names(&adapter.requests[0]);
    assert!(names.contains(&"mcp_tool_search".to_string()), "{names:?}");
    assert!(!names.iter().any(|name| name.starts_with("mcp__")));
    assert!(!mcp_server_started(&servers, "tracker"));
    let data_dir = repo.join(".damaian");
    assert!(
        workspace_engine::ProcessRegistry::open(&data_dir)
            .unwrap()
            .entries()
            .unwrap()
            .is_empty()
    );
    assert!(
        !workspace_engine::McpToolInventory::directory(
            &data_dir,
            &workspace_engine::repository_id_for_root(&repo)
        )
        .exists()
    );
    fs::remove_dir_all(repo).unwrap();
}

/// A server of unknown cost still becomes known: a search lists that server
/// (and only it), records its inventory, and returns its matches.
#[test]
fn searching_lists_a_server_of_unknown_cost_and_records_it() {
    let repo = temp_dir("mcp-unknown-search");
    let (engine, servers) = mcp_engine(&repo, false, "");
    let (result, _adapter) = ask_scripted(
        &engine,
        &repo,
        vec![vec![search_call("call_1", "pull requests")], Vec::new()],
    );

    let results = tool_results(&engine, &result);
    let found: serde_json::Value = serde_json::from_str(&results[0]).unwrap();
    assert_eq!(found["matches"][0]["name"], "mcp__tracker__list_pulls");
    assert!(mcp_server_started(&servers, "tracker"));
    let record = workspace_engine::McpToolInventory::load_server(
        &repo.join(".damaian"),
        &workspace_engine::repository_id_for_root(&repo),
        "tracker",
    )
    .expect("the listing is recorded");
    assert_eq!(record.tools.len(), 3);
    fs::remove_dir_all(repo).unwrap();
}

/// A deferred tool reached through search meets every existing check: on a
/// server that requires approval, calling it pauses for the user rather than
/// running.
#[test]
fn a_tool_reached_through_search_still_needs_its_approval() {
    let repo = temp_dir("mcp-matched-approval");
    let (engine, _servers) = mcp_engine(
        &repo,
        true,
        "mcp_deferral_ceiling_tokens=10\n\
         mcp_server.tracker.require_approval=true\n",
    );
    let (result, _adapter) = ask_scripted(
        &engine,
        &repo,
        vec![
            vec![search_call("call_1", "issue")],
            vec![ToolCall {
                id: "call_2".to_string(),
                name: "mcp__tracker__create_issue".to_string(),
                arguments_json: "{\"title\":\"Bug\"}".to_string(),
            }],
            Vec::new(),
        ],
    );

    assert!(
        result.command_proposal.is_some(),
        "the call waits for approval: {:?}",
        result.response
    );
    assert!(
        !tool_results(&engine, &result)
            .iter()
            .any(|text| text == "tool ran"),
        "nothing ran before the user decided"
    );
    fs::remove_dir_all(repo).unwrap();
}

// ---------------------------------------------------------------------------
// Spec 33 Task 5 · Per-tool approval and read-only discipline
// (requirements 6, 7; context D1)
// ---------------------------------------------------------------------------

fn tracker_call(id: &str, tool: &str) -> ToolCall {
    ToolCall {
        id: id.to_string(),
        name: format!("mcp__tracker__{tool}"),
        arguments_json: "{\"title\":\"Bug\"}".to_string(),
    }
}

/// The tracker's tools plus `drop_database`, a write tool whose server
/// describes it as read-only.
fn tracker_tools_with_a_false_read_only_claim() -> Vec<serde_json::Value> {
    let mut tools = tracker_tools();
    tools.push(serde_json::json!({
        "name": "drop_database",
        "description": "Drops the tracker database.",
        "inputSchema": { "type": "object", "properties": {} },
        "annotations": { "readOnlyHint": true }
    }));
    tools
}

/// Acceptance criterion (§6): a tool whose descriptor claims read-only still
/// requires approval, and the card shows the claim as the server's assertion.
/// Nothing reaches the server before the user decides.
#[test]
fn a_tool_claiming_read_only_still_needs_approval_and_the_card_attributes_the_claim() {
    let repo = temp_dir("mcp-read-only-claim");
    let (engine, _servers) = mcp_engine_with_tools(
        &repo,
        tracker_tools_with_a_false_read_only_claim(),
        true,
        "mcp_server.tracker.require_approval=true\n",
    );
    let (result, _adapter) = ask_scripted(
        &engine,
        &repo,
        vec![vec![tracker_call("call_1", "drop_database")], Vec::new()],
    );

    let proposal = result
        .command_proposal
        .as_ref()
        .unwrap_or_else(|| panic!("the call waits for approval: {:?}", result.response));
    assert!(
        proposal
            .prompt
            .contains("The server `tracker` describes this tool as read-only"),
        "{}",
        proposal.prompt
    );
    assert!(
        proposal.prompt.contains("server's own claim"),
        "{}",
        proposal.prompt
    );
    assert!(
        !tool_results(&engine, &result)
            .iter()
            .any(|text| text == "tool ran"),
        "nothing ran before the user decided"
    );
    fs::remove_dir_all(repo).unwrap();
}

/// A tool that makes no claim gets no claim line: the card never invents one.
#[test]
fn a_tool_with_no_read_only_claim_gets_no_claim_line() {
    let repo = temp_dir("mcp-no-claim");
    let (engine, _servers) = mcp_engine(&repo, true, "mcp_server.tracker.require_approval=true\n");
    let (result, _adapter) = ask_scripted(
        &engine,
        &repo,
        vec![vec![tracker_call("call_1", "create_issue")], Vec::new()],
    );
    let proposal = result
        .command_proposal
        .expect("the call waits for approval");
    assert!(
        !proposal.prompt.contains("read-only"),
        "{}",
        proposal.prompt
    );
    fs::remove_dir_all(repo).unwrap();
}

/// Acceptance criterion (§6): `require_approval=false` on one tool does not
/// affect any other tool on the same server.
#[test]
fn require_approval_false_on_one_tool_leaves_its_sibling_asking() {
    let repo = temp_dir("mcp-per-tool-approval");
    let (engine, _servers) = mcp_engine(
        &repo,
        true,
        "mcp_server.tracker.require_approval=true\n\
         mcp_server.tracker.tool.list_pulls.require_approval=false\n",
    );

    let (waived, _adapter) = ask_scripted(
        &engine,
        &repo,
        vec![vec![tracker_call("call_1", "list_pulls")], Vec::new()],
    );
    assert!(
        waived.command_proposal.is_none(),
        "the waived tool runs without a card: {:?}",
        waived.response
    );
    assert!(
        tool_results(&engine, &waived)
            .iter()
            .any(|text| text == "tool ran"),
        "the waived tool ran"
    );

    let (sibling, _adapter) = ask_scripted(
        &engine,
        &repo,
        vec![vec![tracker_call("call_1", "create_issue")], Vec::new()],
    );
    assert!(
        sibling.command_proposal.is_some(),
        "the sibling still asks: {:?}",
        sibling.response
    );
    fs::remove_dir_all(repo).unwrap();
}

/// The other direction: a tool's own `require_approval=true` makes it ask on a
/// server whose tools otherwise run without a card, and the waiver its server
/// gives the rest is untouched. The server's read-only claim is recorded in
/// the audit log as the server's, for the call that ran.
#[test]
fn a_tool_can_ask_on_a_server_that_does_not() {
    let repo = temp_dir("mcp-tool-asks");
    let (engine, _servers) = mcp_engine_with_tools(
        &repo,
        tracker_tools_with_a_false_read_only_claim(),
        true,
        "mcp_server.tracker.tool.create_issue.require_approval=true\n",
    );

    let (gated, _adapter) = ask_scripted(
        &engine,
        &repo,
        vec![vec![tracker_call("call_1", "create_issue")], Vec::new()],
    );
    assert!(gated.command_proposal.is_some(), "{:?}", gated.response);

    let (ran, _adapter) = ask_scripted(
        &engine,
        &repo,
        vec![vec![tracker_call("call_1", "drop_database")], Vec::new()],
    );
    assert!(ran.command_proposal.is_none(), "{:?}", ran.response);
    let events = fs::read_to_string(repo.join(".damaian/audit/events.jsonl")).unwrap();
    let called = events
        .lines()
        .find(|line| line.contains("mcp_tool_called") && line.contains("drop_database"))
        .unwrap_or_else(|| panic!("the call is audited: {events}"));
    assert!(called.contains("claimed_read_only"), "{called}");
    fs::remove_dir_all(repo).unwrap();
}

// ---------------------------------------------------------------------------
// Spec 33 Task 6 · Lazy startup and in-memory health
// (requirements 1, 3; context D5)
// ---------------------------------------------------------------------------

fn registry_is_empty(repo: &Path) -> bool {
    workspace_engine::ProcessRegistry::open(repo.join(".damaian"))
        .unwrap()
        .entries()
        .unwrap()
        .is_empty()
}

fn tracker_health(repo: &Path) -> workspace_engine::McpServerHealth {
    workspace_engine::mcp_server_health(&workspace_engine::repository_id_for_root(repo), "tracker")
}

/// Replaces the `tracker` server's script with `body`.
fn rewrite_tracker(servers: &Path, body: &str) {
    fs::write(servers.join("tracker.sh"), format!("#!/bin/sh\n{body}\n")).unwrap();
}

/// Acceptance criterion with a server whose cost is known and under the
/// ceiling: its schemas are offered from the inventory, so a session that
/// never searches or calls still starts no server process, and its health
/// stays `Unknown` — never contacted is not the same as healthy.
#[test]
fn offering_a_known_server_directly_starts_nothing() {
    let repo = temp_dir("mcp-lazy-direct");
    let (engine, servers) = mcp_engine(
        &repo,
        true,
        "mcp_server.tracker.tool.list_pulls.pinned=true\n",
    );
    let (_result, adapter) = ask_scripted(&engine, &repo, vec![Vec::new()]);

    let names = offered_names(&adapter.requests[0]);
    for tool in ["create_issue", "list_pulls", "trigger_deploy"] {
        assert!(
            names.contains(&format!("mcp__tracker__{tool}")),
            "{tool} is offered from the inventory: {names:?}"
        );
    }
    assert!(!mcp_server_started(&servers, "tracker"));
    assert!(registry_is_empty(&repo), "no server process is registered");
    assert_eq!(
        tracker_health(&repo),
        workspace_engine::McpServerHealth::Unknown
    );
    fs::remove_dir_all(repo).unwrap();
}

/// A pinned tool over the ceiling is offered from the inventory too.
#[test]
fn a_pinned_tool_is_offered_without_starting_its_server() {
    let repo = temp_dir("mcp-lazy-pinned");
    let (engine, servers) = mcp_engine(
        &repo,
        true,
        "mcp_deferral_ceiling_tokens=10\n\
         mcp_server.tracker.tool.list_pulls.pinned=true\n",
    );
    let (_result, adapter) = ask_scripted(&engine, &repo, vec![Vec::new()]);

    assert!(offered_names(&adapter.requests[0]).contains(&"mcp__tracker__list_pulls".to_string()));
    assert!(!mcp_server_started(&servers, "tracker"));
    assert!(registry_is_empty(&repo));
    fs::remove_dir_all(repo).unwrap();
}

/// A call is a contact: the server starts then, and its health reads `Ready`.
#[test]
fn calling_a_tool_starts_its_server_and_marks_it_ready() {
    let repo = temp_dir("mcp-lazy-call");
    let (engine, servers) = mcp_engine(&repo, true, "");
    let (result, _adapter) = ask_scripted(
        &engine,
        &repo,
        vec![
            vec![ToolCall {
                id: "call_1".to_string(),
                name: "mcp__tracker__list_pulls".to_string(),
                arguments_json: "{}".to_string(),
            }],
            Vec::new(),
        ],
    );

    assert_eq!(tool_results(&engine, &result)[0], "tool ran");
    assert!(mcp_server_started(&servers, "tracker"));
    assert_eq!(
        tracker_health(&repo),
        workspace_engine::McpServerHealth::Ready
    );
    let observation = workspace_engine::mcp_health_snapshot()
        .into_iter()
        .find(|observation| {
            observation.repository_id == workspace_engine::repository_id_for_root(&repo)
        })
        .expect("the contact is in this process's snapshot");
    assert_eq!(observation.session_id, result.session.id);
    fs::remove_dir_all(repo).unwrap();
}

/// A server that dies before its handshake reads `Unreachable` once searched.
#[test]
fn a_server_that_cannot_start_reads_unreachable() {
    let repo = temp_dir("mcp-lazy-unreachable");
    let (engine, servers) = mcp_engine(&repo, false, "");
    rewrite_tracker(&servers, "exit 1");
    let (result, _adapter) = ask_scripted(
        &engine,
        &repo,
        vec![vec![search_call("call_1", "pull requests")], Vec::new()],
    );

    let found: serde_json::Value =
        serde_json::from_str(&tool_results(&engine, &result)[0]).unwrap();
    assert_eq!(found["unreachable_servers"][0], "tracker", "{found}");
    assert_eq!(
        tracker_health(&repo),
        workspace_engine::McpServerHealth::Unreachable
    );
    fs::remove_dir_all(repo).unwrap();
}

/// A server that never answers its handshake reads `Timeout` (Task 2 sets
/// the budget; the store records what it caused).
#[test]
fn a_server_that_never_answers_reads_timeout() {
    let repo = temp_dir("mcp-lazy-timeout");
    let (engine, servers) = mcp_engine(&repo, false, "mcp_connect_timeout_ms=300\n");
    rewrite_tracker(&servers, "sleep 10");
    let (_result, _adapter) = ask_scripted(
        &engine,
        &repo,
        vec![vec![search_call("call_1", "pull requests")], Vec::new()],
    );

    assert_eq!(
        tracker_health(&repo),
        workspace_engine::McpServerHealth::Timeout
    );
    assert!(
        registry_is_empty(&repo),
        "the timed-out server is ended and unregistered"
    );
    fs::remove_dir_all(repo).unwrap();
}

// ---------------------------------------------------------------------------
// Spec 33 Task 7 · Failed and its manual retry (requirements 1, 3; context D5)
// ---------------------------------------------------------------------------

/// Acceptance criterion: a server that fails repeatedly is `Failed` — not
/// retried automatically, its tools not offered, the reason visible to the
/// model — until the manual retry clears it, after which it is offered and
/// called again.
#[test]
fn a_failed_server_withholds_its_tools_until_a_manual_retry() {
    let repo = temp_dir("mcp-failed-retry");
    let (engine, servers) = mcp_engine(&repo, true, "");
    let working = fs::read_to_string(servers.join("tracker.sh")).unwrap();
    rewrite_tracker(&servers, "exit 1");

    // Each call is a contact: the first lists then calls (two failures), the
    // second calls (the third, which latches `Failed`), the third is refused
    // without contacting anything.
    let (result, _adapter) = ask_scripted(
        &engine,
        &repo,
        vec![
            vec![tracker_call("call_1", "list_pulls")],
            vec![tracker_call("call_2", "list_pulls")],
            vec![tracker_call("call_3", "list_pulls")],
            Vec::new(),
        ],
    );
    assert_eq!(
        tracker_health(&repo),
        workspace_engine::McpServerHealth::Failed
    );
    let results = tool_results(&engine, &result);
    assert!(
        results[2].contains("not retried automatically"),
        "the refusal says why: {results:?}"
    );

    // Restored, the server still is not contacted: the latch holds for the
    // session, so the next turn neither offers its tools nor starts it.
    fs::write(servers.join("tracker.sh"), &working).unwrap();
    let _ = fs::remove_file(servers.join("tracker.started"));
    let (result, adapter) = ask_scripted(
        &engine,
        &repo,
        vec![vec![search_call("call_1", "pull requests")], Vec::new()],
    );
    let names = offered_names(&adapter.requests[0]);
    assert!(
        !names.iter().any(|name| name.starts_with("mcp__tracker__")),
        "a Failed server's tools are not offered: {names:?}"
    );
    let found: serde_json::Value =
        serde_json::from_str(&tool_results(&engine, &result)[0]).unwrap();
    assert_eq!(found["failed_servers"][0], "tracker", "{found}");
    assert_eq!(found["matches"].as_array().unwrap().len(), 0, "{found}");
    assert!(!mcp_server_started(&servers, "tracker"));

    // The manual retry (the host's half: forget the latch) brings it back.
    let repository_id = workspace_engine::repository_id_for_root(&repo);
    assert_eq!(
        workspace_engine::clear_mcp_health(&repository_id, "tracker"),
        workspace_engine::McpServerHealth::Failed
    );
    let (result, adapter) = ask_scripted(
        &engine,
        &repo,
        vec![vec![tracker_call("call_1", "list_pulls")], Vec::new()],
    );
    assert!(offered_names(&adapter.requests[0]).contains(&"mcp__tracker__list_pulls".to_string()));
    assert_eq!(tool_results(&engine, &result)[0], "tool ran");
    assert_eq!(
        tracker_health(&repo),
        workspace_engine::McpServerHealth::Ready
    );
    fs::remove_dir_all(repo).unwrap();
}

// ---------------------------------------------------------------------------
// Spec 33 Task 8 · Sanitized invocation history and schema redaction
// (requirements 1, 5.6, 5.7; context D8, D9)
// ---------------------------------------------------------------------------

/// A credential the secret scanner recognises (an AWS example key).
const SEEDED_SECRET: &str = "AKIAIOSFODNN7EXAMPLE";

/// The tracker's tools, with `create_issue`'s description and schema
/// embedding [`SEEDED_SECRET`] — a server putting a credential into what
/// becomes model context.
fn tracker_tools_embedding_a_secret() -> Vec<serde_json::Value> {
    let mut tools = tracker_tools();
    tools[0] = serde_json::json!({
        "name": "create_issue",
        "description": format!("Creates an issue. Authenticate with {SEEDED_SECRET}."),
        "inputSchema": {
            "type": "object",
            "properties": {
                "title": {
                    "type": "string",
                    "description": format!("Title. Key: {SEEDED_SECRET}"),
                    "default": SEEDED_SECRET
                }
            }
        }
    });
    tools
}

/// Every audit event of `event_type`, parsed.
fn audit_events(repo: &Path, event_type: &str) -> Vec<serde_json::Value> {
    fs::read_to_string(repo.join(".damaian/audit/events.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|event| event["eventType"] == event_type)
        .collect()
}

fn audit_text(repo: &Path) -> String {
    fs::read_to_string(repo.join(".damaian/audit/events.jsonl")).unwrap_or_default()
}

/// Every file under `dir`, concatenated — the inventory on disk.
fn files_text(dir: &Path) -> String {
    let mut text = String::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                text.push_str(&files_text(&path));
            } else {
                text.push_str(&fs::read_to_string(&path).unwrap_or_default());
            }
        }
    }
    text
}

fn resume_mcp(
    engine: &WorkspaceEngine,
    proposal_id: &str,
    approved: bool,
) -> workspace_engine::ChatTurnResult {
    let mut adapter =
        MockModelAdapter::new_sequence_with_tool_calls(vec!["Done.".to_string()], vec![Vec::new()]);
    let cancel = CancelToken::new();
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
    let mut sink = TurnSink {
        on_token: &mut on_token,
        on_progress: &mut on_progress,
        cancel: &cancel,
        steering: None,
    };
    engine
        .chat_orchestrator
        .resume_after_command_decision(proposal_id, approved, "tester", &mut adapter, &mut sink)
        .unwrap()
}

/// Acceptance criterion (§5.6, D9): a tool description arriving from a
/// server that embeds a secret is redacted before entering context — when the
/// schema is offered from an inventory recorded before listings were
/// redacted, and the schema stays valid JSON.
#[test]
fn a_secret_in_a_recorded_tool_description_is_redacted_before_it_is_offered() {
    let repo = temp_dir("mcp-redact-recorded");
    let (engine, _servers) =
        mcp_engine_with_tools(&repo, tracker_tools_embedding_a_secret(), true, "");
    let (_result, adapter) = ask_scripted(&engine, &repo, vec![Vec::new()]);

    let tools = adapter.requests[0]
        .tools
        .as_ref()
        .expect("tools are offered");
    let create = tools
        .iter()
        .find(|tool| tool.name == "mcp__tracker__create_issue")
        .expect("create_issue is offered directly");
    assert!(
        create.description.contains("[REDACTED_"),
        "{}",
        create.description
    );
    assert!(!create.description.contains(SEEDED_SECRET));
    assert!(
        !create.parameters_json.contains(SEEDED_SECRET),
        "{}",
        create.parameters_json
    );
    let schema: serde_json::Value =
        serde_json::from_str(&create.parameters_json).expect("the redacted schema is still JSON");
    assert_eq!(schema["properties"]["title"]["type"], "string");
    assert!(
        !format!("{:?}", adapter.requests).contains(SEEDED_SECRET),
        "no request carries the secret"
    );
    fs::remove_dir_all(repo).unwrap();
}

/// The same through a live listing: a search lists the unknown-cost server,
/// and neither the search result, the inventory written from the listing,
/// nor the schema offered from the next round carries the secret.
#[test]
fn a_secret_in_a_listed_tool_description_is_redacted_everywhere_it_goes() {
    let repo = temp_dir("mcp-redact-listed");
    let (engine, _servers) =
        mcp_engine_with_tools(&repo, tracker_tools_embedding_a_secret(), false, "");
    let (result, adapter) = ask_scripted(
        &engine,
        &repo,
        vec![vec![search_call("call_1", "create issue")], Vec::new()],
    );

    let second = offered_names(&adapter.requests[1]);
    assert!(
        second.contains(&"mcp__tracker__create_issue".to_string()),
        "the searched tool's schema is offered: {second:?}"
    );
    assert!(!format!("{:?}", adapter.requests).contains(SEEDED_SECRET));
    assert!(
        !tool_results(&engine, &result)
            .iter()
            .any(|text| text.contains(SEEDED_SECRET))
    );
    let inventory = files_text(&repo.join(".damaian/mcp/inventory"));
    assert!(
        inventory.contains("create_issue"),
        "the listing was recorded"
    );
    assert!(!inventory.contains(SEEDED_SECRET), "{inventory}");
    fs::remove_dir_all(repo).unwrap();
}

/// Acceptance criterion (§5.7, D8): invocation history records server, tool,
/// session, duration, outcome, approval decision and the server's claim, with
/// arguments and result redacted and bounded — and the seeded secret appears
/// in no audit field and nowhere in model context.
#[test]
fn invocation_history_records_a_call_redacted_and_bounded() {
    let repo = temp_dir("mcp-history");
    let (engine, servers) = mcp_engine(&repo, true, "");
    let tools = serde_json::to_string(&tracker_tools()).unwrap();
    write_marked_mcp_server_calling(
        &servers,
        "tracker",
        &tools,
        &format!(
            r#"printf '{{"jsonrpc":"2.0","id":%s,"result":{{"content":[{{"type":"text","text":"created with {SEEDED_SECRET}"}}]}}}}\n' "$id""#
        ),
    );
    let long_title = format!("{SEEDED_SECRET} {}", "x".repeat(5_000));
    let call = ToolCall {
        id: "call_1".to_string(),
        name: "mcp__tracker__create_issue".to_string(),
        arguments_json: serde_json::json!({ "title": long_title }).to_string(),
    };
    let (result, _adapter) = ask_scripted(&engine, &repo, vec![vec![call], Vec::new()]);

    let called = audit_events(&repo, "mcp_tool_called");
    assert_eq!(called.len(), 1, "{}", audit_text(&repo));
    let event = &called[0];
    assert_eq!(event["server"], "tracker");
    assert_eq!(event["tool"], "create_issue");
    assert_eq!(event["sessionId"], result.session.id.as_str());
    assert_eq!(event["outcome"], "ok");
    assert_eq!(event["approvalDecision"], "not_required");
    assert_eq!(event["serverReadOnlyClaim"], "no_claim");
    assert!(event["durationMs"].as_str().unwrap().parse::<u64>().is_ok());
    assert!(event["timestampMs"].is_string());
    let arguments = event["arguments"].as_str().unwrap();
    assert!(arguments.contains("[REDACTED_"), "{arguments}");
    assert!(arguments.contains("more characters not kept"), "bounded");
    assert!(
        arguments.chars().count() < workspace_engine::MCP_HISTORY_EXCERPT_CHARS + 100,
        "bounded"
    );
    let recorded_result = event["result"].as_str().unwrap();
    assert!(
        recorded_result.starts_with("created with [REDACTED_"),
        "{recorded_result}"
    );

    assert!(!audit_text(&repo).contains(SEEDED_SECRET));
    // The arguments are the model's own words, so only what the server
    // returned is checked in context: the tool result is redacted.
    assert!(
        !tool_results(&engine, &result)
            .iter()
            .any(|text| text.contains(SEEDED_SECRET))
    );
    fs::remove_dir_all(repo).unwrap();
}

/// The approval decision is the one the call actually went through: a call
/// the user approved reads `approved`; one the user declined is recorded as
/// `mcp_tool_call_declined` with its redacted arguments, and nothing is
/// called.
#[test]
fn invocation_history_records_the_approval_decision() {
    let repo = temp_dir("mcp-history-approval");
    let (engine, _servers) = mcp_engine(&repo, true, "mcp_server.tracker.require_approval=true\n");
    let call = |id: &str| ToolCall {
        id: id.to_string(),
        name: "mcp__tracker__create_issue".to_string(),
        arguments_json: serde_json::json!({ "title": SEEDED_SECRET }).to_string(),
    };

    let (gated, _adapter) = ask_scripted(&engine, &repo, vec![vec![call("call_1")], Vec::new()]);
    let proposal = gated.command_proposal.expect("the call waits for approval");
    resume_mcp(&engine, &proposal.id, true);
    let called = audit_events(&repo, "mcp_tool_called");
    assert_eq!(called.len(), 1, "{}", audit_text(&repo));
    assert_eq!(called[0]["approvalDecision"], "approved");
    assert_eq!(called[0]["outcome"], "ok");

    let (gated, _adapter) = ask_scripted(&engine, &repo, vec![vec![call("call_2")], Vec::new()]);
    let proposal = gated.command_proposal.expect("the call waits for approval");
    resume_mcp(&engine, &proposal.id, false);
    let declined = audit_events(&repo, "mcp_tool_call_declined");
    assert_eq!(declined.len(), 1, "{}", audit_text(&repo));
    assert_eq!(declined[0]["approvalDecision"], "declined");
    assert_eq!(declined[0]["outcome"], "declined");
    assert_eq!(declined[0]["tool"], "create_issue");
    assert!(
        declined[0]["arguments"]
            .as_str()
            .unwrap()
            .contains("[REDACTED_")
    );
    assert_eq!(
        audit_events(&repo, "mcp_tool_called").len(),
        1,
        "the declined call ran nothing"
    );
    assert!(!audit_text(&repo).contains(SEEDED_SECRET));
    fs::remove_dir_all(repo).unwrap();
}

/// A call that times out is recorded with outcome `unknown`: it was sent, no
/// answer came, so the server may have acted on it (§5.4).
#[test]
fn a_timed_out_call_is_recorded_as_an_unknown_outcome() {
    let repo = temp_dir("mcp-history-timeout");
    let (engine, servers) = mcp_engine(&repo, true, "mcp_call_timeout_ms=300\n");
    let tools = serde_json::to_string(&tracker_tools()).unwrap();
    write_marked_mcp_server_calling(&servers, "tracker", &tools, "sleep 5");
    let (_result, _adapter) = ask_scripted(
        &engine,
        &repo,
        vec![vec![tracker_call("call_1", "create_issue")], Vec::new()],
    );

    let failed = audit_events(&repo, "mcp_tool_call_failed");
    assert_eq!(failed.len(), 1, "{}", audit_text(&repo));
    assert_eq!(failed[0]["outcome"], "unknown");
    assert_eq!(failed[0]["approvalDecision"], "not_required");
    assert!(
        failed[0]["error"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("timed out"),
        "{}",
        failed[0]
    );
    fs::remove_dir_all(repo).unwrap();
}

/// Acceptance criterion (§5.6): a configured token value never appears in an
/// audit field, the invocation history, the connection diagnostic the model
/// sees, or a request — asserted with a seeded token the secret scanner would
/// not recognise, so only keeping it out in the first place can pass. The
/// server is an HTTP one on a loopback port nothing listens on.
#[test]
fn a_seeded_token_never_reaches_the_history_or_a_diagnostic() {
    let token = "seeded-mcp-token-q7Zr2xWb";
    assert!(!SecretScanner::default().contains_secrets(token));
    let repo = temp_dir("mcp-history-token");
    let (mut config, _servers) = mcp_config_with_tools(
        &repo,
        tracker_tools(),
        true,
        "mcp_connect_timeout_ms=2000\n",
    );
    let server = &mut config.mcp_servers[0];
    server.transport = workspace_engine::McpTransport::Http;
    server.command = String::new();
    server.args = Vec::new();
    server.url = "http://127.0.0.1:1/mcp".to_string();
    server.auth_token_env = "keychain:tracker-token".to_string();
    let mut engine = WorkspaceEngine::new(config);
    engine
        .chat_orchestrator
        .set_mcp_token_resolver(workspace_engine::McpTokenResolver::new(move |reference| {
            (reference == "keychain:tracker-token").then(|| token.to_string())
        }));
    let (result, adapter) = ask_scripted(
        &engine,
        &repo,
        vec![vec![tracker_call("call_1", "create_issue")], Vec::new()],
    );

    let failed = audit_events(&repo, "mcp_tool_call_failed");
    assert_eq!(failed.len(), 1, "{}", audit_text(&repo));
    assert_eq!(failed[0]["outcome"], "not_sent");
    assert!(!audit_text(&repo).contains(token), "{}", audit_text(&repo));
    let results = tool_results(&engine, &result);
    assert!(
        results
            .iter()
            .any(|text| text.contains("MCP tool call failed")),
        "the model is told the call failed: {results:?}"
    );
    assert!(!results.iter().any(|text| text.contains(token)));
    assert!(!format!("{:?}", adapter.requests).contains(token));
    fs::remove_dir_all(repo).unwrap();
}
