//! The state of a decided patch, per
//! `docs/specs/120_patch_review_panel/proposal.md` requirement 13 and
//! acceptance criterion 8.
//!
//! The fold itself is tested beside `SessionStore`; these tests drive the real
//! apply, reject, rollback and stale paths and read the states back from the
//! session's log, as a reloaded window does.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use workspace_engine::{
    ClientError, Config, EditProposalResult, MockModelAdapter, PatchFileState, SessionPatch,
    WorkspaceEngine,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_repo(name: &str) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock should work")
        .as_nanos();
    let repo = std::env::temp_dir().join(format!(
        "damaian-patch-review-{name}-{now}-{}",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&repo).expect("repository should be created");
    repo
}

fn engine_with(repo: &Path, audit_enabled: bool) -> WorkspaceEngine {
    WorkspaceEngine::new(Config {
        data_dir: repo.join(".damaian"),
        enable_index_watcher: false,
        audit_enabled,
        ..Config::default()
    })
}

fn propose(
    engine: &WorkspaceEngine,
    repo: &Path,
    origin: Option<&str>,
    files: &[(&str, &str)],
) -> EditProposalResult {
    let mut response = "DAMAIAN_EDIT_V1\nSUMMARY: Tune the game\n".to_string();
    for (path, content) in files {
        response.push_str(&format!(
            "FILE: {path}\nSTATUS: modified\nCONTENT:\n{content}END_FILE\n"
        ));
    }
    response.push_str("END_PATCH\n");
    engine
        .edit_orchestrator
        .propose_edit(
            repo,
            "Tune the game",
            &[],
            origin,
            &mut MockModelAdapter::new(&response),
        )
        .expect("the edit should be proposed")
}

fn apply(engine: &WorkspaceEngine, repo: &Path, patch_id: &str, paths: Option<&[String]>) {
    engine
        .edit_orchestrator
        .apply_stored_patch(repo, patch_id, paths, None, "tester", false)
        .expect("the patch should apply");
}

fn only_patch(engine: &WorkspaceEngine, session_id: &str) -> SessionPatch {
    let mut patches = engine
        .edit_orchestrator
        .session_patches(session_id)
        .expect("the session's patches should read");
    assert_eq!(patches.len(), 1, "{patches:?}");
    patches.remove(0)
}

fn states(patch: &SessionPatch) -> Vec<(&str, PatchFileState)> {
    patch
        .files
        .iter()
        .map(|file| (file.path.as_str(), file.state))
        .collect()
}

/// Two hunks far enough apart to be accepted one by one.
fn two_hunk_file(first: &str, last: &str) -> String {
    let middle = (0..20)
        .map(|line| format!("line {line}\n"))
        .collect::<String>();
    format!("{first}\n{middle}{last}\n")
}

#[test]
fn a_session_patch_has_its_title_and_counts_only_the_applied_hunks() {
    let repo = temp_repo("counts");
    fs::write(repo.join("a.js"), two_hunk_file("one", "two")).unwrap();
    fs::write(repo.join("b.js"), "b\n").unwrap();
    let engine = engine_with(&repo, true);
    let proposal = propose(
        &engine,
        &repo,
        None,
        &[
            ("a.js", &two_hunk_file("one\nadded", "TWO")),
            ("b.js", "B\n"),
        ],
    );
    assert!(
        engine
            .edit_orchestrator
            .session_patches(&proposal.session.id)
            .unwrap()
            .is_empty(),
        "a patch nothing was decided about is the pending card's to draw"
    );
    let selection = [("a.js".to_string(), vec!["hunk_0".to_string()])].into();
    engine
        .edit_orchestrator
        .apply_stored_patch(
            &repo,
            &proposal.patch.id,
            Some(&["a.js".to_string()]),
            Some(&selection),
            "tester",
            false,
        )
        .unwrap();

    let patch = only_patch(&engine, &proposal.session.id);
    assert_eq!(patch.patch_id, proposal.patch.id);
    assert_eq!(patch.task_id, proposal.task.id);
    assert_eq!(patch.title.as_deref(), Some("Tune the game"));
    assert_eq!(
        states(&patch),
        [
            ("a.js", PatchFileState::Applied),
            ("b.js", PatchFileState::Pending)
        ]
    );
    assert_eq!(patch.files[0].accepted_hunks, ["hunk_0"]);
    assert_eq!(
        (patch.files[0].additions, patch.files[0].deletions),
        (Some(1), Some(0)),
        "hunk_1 was left out"
    );
    assert_eq!(
        (patch.files[1].additions, patch.files[1].deletions),
        (Some(1), Some(1))
    );
    fs::remove_dir_all(repo).ok();
}

/// Decision D5: the audit log can be switched off, so it cannot be the only
/// place that knows about a rollback.
#[test]
fn a_rollback_is_in_the_session_log_with_the_audit_log_off() {
    let repo = temp_repo("rollback");
    fs::write(repo.join("a.js"), "a\n").unwrap();
    fs::write(repo.join("b.js"), "b\n").unwrap();
    let engine = engine_with(&repo, false);
    let proposal = propose(&engine, &repo, None, &[("a.js", "A\n"), ("b.js", "B\n")]);
    apply(&engine, &repo, &proposal.patch.id, None);
    let result = engine
        .edit_orchestrator
        .rollback_stored_patch(
            &repo,
            &proposal.patch.id,
            Some(&["a.js".to_string()]),
            "tester",
        )
        .unwrap();
    assert!(result.warnings.is_empty(), "{:?}", result.warnings);
    assert!(!repo.join(".damaian/audit/events.jsonl").exists());

    // A second engine on the same data directory: a restart.
    let patch = only_patch(&engine_with(&repo, false), &proposal.session.id);
    assert_eq!(
        states(&patch),
        [
            ("a.js", PatchFileState::RolledBack),
            ("b.js", PatchFileState::Applied)
        ]
    );
    fs::remove_dir_all(repo).ok();
}

#[test]
fn a_refused_rollback_records_nothing() {
    let repo = temp_repo("refused");
    fs::write(repo.join("a.js"), "a\n").unwrap();
    let engine = engine_with(&repo, true);
    let proposal = propose(&engine, &repo, None, &[("a.js", "A\n")]);
    apply(&engine, &repo, &proposal.patch.id, None);
    fs::write(repo.join("a.js"), "mine\n").unwrap();
    let refused =
        engine
            .edit_orchestrator
            .rollback_stored_patch(&repo, &proposal.patch.id, None, "tester");
    assert!(matches!(refused, Err(ClientError::PatchConflict(_))));
    assert_eq!(
        states(&only_patch(&engine, &proposal.session.id)),
        [("a.js", PatchFileState::Applied)]
    );
    fs::remove_dir_all(repo).ok();
}

#[cfg(unix)]
#[test]
fn a_rollback_that_cannot_be_recorded_stands_and_warns() {
    use std::os::unix::fs::PermissionsExt;
    let repo = temp_repo("unrecorded");
    fs::write(repo.join("a.js"), "a\n").unwrap();
    let engine = engine_with(&repo, true);
    let proposal = propose(&engine, &repo, None, &[("a.js", "A\n")]);
    apply(&engine, &repo, &proposal.patch.id, None);
    let log = repo
        .join(".damaian/sessions")
        .join(format!("{}.jsonl", proposal.session.id));
    fs::set_permissions(&log, fs::Permissions::from_mode(0o444)).unwrap();

    let result = engine
        .edit_orchestrator
        .rollback_stored_patch(&repo, &proposal.patch.id, None, "tester")
        .expect("the files are restored, so the rollback succeeded");
    assert_eq!(result.restored_files, ["a.js"]);
    assert_eq!(result.warnings.len(), 1, "{:?}", result.warnings);
    assert!(
        result.warnings[0].contains("could not be recorded"),
        "{:?}",
        result.warnings
    );
    assert_eq!(fs::read_to_string(repo.join("a.js")).unwrap(), "a\n");
    fs::remove_dir_all(repo).ok();
}

#[test]
fn a_session_patch_that_can_no_longer_be_read_keeps_its_files_without_counts() {
    let repo = temp_repo("unreadable");
    fs::write(repo.join("a.js"), "a\n").unwrap();
    let engine = engine_with(&repo, true);
    let proposal = propose(&engine, &repo, None, &[("a.js", "A\n")]);
    apply(&engine, &repo, &proposal.patch.id, None);
    fs::remove_file(
        repo.join(".damaian/patches/pending")
            .join(format!("{}.dpatch", proposal.patch.id)),
    )
    .unwrap();

    let patch = only_patch(&engine, &proposal.session.id);
    assert_eq!(patch.title, None);
    assert_eq!(states(&patch), [("a.js", PatchFileState::Applied)]);
    assert_eq!(patch.files[0].additions, None);
    assert_eq!(patch.files[0].deletions, None);
    fs::remove_dir_all(repo).ok();
}

/// A one-shot proposal keeps its decisions in an edit session of its own and
/// copies only `patch_superseded` to the chat. Folding the chat's copy alone
/// would call the file the user applied superseded.
#[test]
fn a_stale_one_shot_patch_keeps_its_applied_file_in_the_chat_it_came_from() {
    let repo = temp_repo("one-shot");
    fs::write(repo.join("a.js"), "a\n").unwrap();
    fs::write(repo.join("b.js"), "b\n").unwrap();
    let engine = engine_with(&repo, true);
    let repository_id = workspace_engine::repository_id_for_root(&repo);
    let chat = engine
        .session_store
        .create_session(&repository_id, "Chat")
        .unwrap();
    let proposal = propose(
        &engine,
        &repo,
        Some(&chat.id),
        &[("a.js", "A\n"), ("b.js", "B\n")],
    );
    apply(
        &engine,
        &repo,
        &proposal.patch.id,
        Some(&["a.js".to_string()]),
    );
    fs::write(repo.join("b.js"), "changed\n").unwrap();
    let stale = engine.edit_orchestrator.apply_stored_patch(
        &repo,
        &proposal.patch.id,
        Some(&["b.js".to_string()]),
        None,
        "tester",
        false,
    );
    assert!(matches!(stale, Err(ClientError::PatchStale(_))));

    for session_id in [&chat.id, &proposal.session.id] {
        assert_eq!(
            states(&only_patch(&engine, session_id)),
            [
                ("a.js", PatchFileState::Applied),
                ("b.js", PatchFileState::Superseded)
            ]
        );
    }
    fs::remove_dir_all(repo).ok();
}

#[test]
fn a_verification_is_due_for_a_patch_only_once_it_is_settled_with_an_applied_file() {
    let repo = temp_repo("due");
    fs::write(repo.join("a.js"), "a\n").unwrap();
    fs::write(repo.join("b.js"), "b\n").unwrap();
    let engine = engine_with(&repo, true);
    let due = |patch_id: &str| {
        engine
            .edit_orchestrator
            .verification_due_for_patch(patch_id)
            .unwrap()
    };

    let mixed = propose(&engine, &repo, None, &[("a.js", "A\n"), ("b.js", "B\n")]);
    apply(&engine, &repo, &mixed.patch.id, Some(&["a.js".to_string()]));
    assert!(!due(&mixed.patch.id), "b.js is still undecided");
    engine
        .edit_orchestrator
        .reject_stored_patch_files(&mixed.patch.id, &["b.js".to_string()], "tester")
        .unwrap();
    assert!(due(&mixed.patch.id));

    let rejected = propose(&engine, &repo, None, &[("b.js", "B\n")]);
    engine
        .edit_orchestrator
        .reject_stored_patch_files(&rejected.patch.id, &["b.js".to_string()], "tester")
        .unwrap();
    assert!(!due(&rejected.patch.id), "nothing was applied to verify");
    fs::remove_dir_all(repo).ok();
}

/// The due verification of a session can belong to another patch: the answer
/// is about the patch that was asked for.
#[test]
fn a_due_verification_of_another_patch_in_the_session_is_not_this_ones() {
    let repo = temp_repo("due-other");
    fs::write(repo.join("a.js"), "a\n").unwrap();
    fs::write(repo.join("b.js"), "b\n").unwrap();
    let engine = engine_with(&repo, true);
    let applied = propose(&engine, &repo, None, &[("a.js", "A\n")]);
    let mut other = propose(&engine, &repo, None, &[("b.js", "B\n")]).patch;
    // Both patches in one session, as two turns of a chat leave them.
    other.session_id = applied.session.id.clone();
    engine.patch_store.save(&other).unwrap();
    apply(&engine, &repo, &applied.patch.id, None);
    engine
        .edit_orchestrator
        .reject_stored_patch_files(&other.id, &["b.js".to_string()], "tester")
        .unwrap();

    let orchestrator = &engine.edit_orchestrator;
    assert!(
        orchestrator
            .verification_due_for_patch(&applied.patch.id)
            .unwrap()
    );
    assert!(!orchestrator.verification_due_for_patch(&other.id).unwrap());
    fs::remove_dir_all(repo).ok();
}
