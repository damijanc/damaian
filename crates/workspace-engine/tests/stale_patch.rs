//! A stored patch whose files changed after its preview, per
//! `docs/specs/115_rework_a_stale_patch/proposal.md` requirements 1–3 and 6
//! and acceptance criteria 1–3.
//!
//! The hash check is unchanged; these tests pin what follows a refusal: every
//! stale file is reported with what changed it, nothing is written, and the
//! patch is superseded rather than left pending.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use workspace_engine::{
    ChangedBy, ClientError, Config, MockModelAdapter, StalePatch, WorkspaceEngine,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_repo(name: &str) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock should work")
        .as_nanos();
    let repo = std::env::temp_dir().join(format!(
        "damaian-stale-patch-{name}-{now}-{}",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&repo).expect("repository should be created");
    repo
}

fn engine_for(repo: &Path) -> WorkspaceEngine {
    WorkspaceEngine::new(Config {
        data_dir: repo.join(".damaian"),
        // Throwaway repository: a watcher would only cost FSEvents registration.
        enable_index_watcher: false,
        ..Config::default()
    })
}

fn write(repo: &Path, relative_path: &str, content: &str) {
    let path = repo.join(relative_path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn read(repo: &Path, relative_path: &str) -> String {
    fs::read_to_string(repo.join(relative_path)).unwrap()
}

/// Proposes an edit through the orchestrator, so the patch has a session and a
/// task the way a real card's patch does.
fn propose(
    engine: &WorkspaceEngine,
    repo: &Path,
    prompt: &str,
    files: &[(&str, &str)],
) -> workspace_engine::EditProposalResult {
    let mut response = format!("DAMAIAN_EDIT_V1\nSUMMARY: {prompt}\n");
    for (path, content) in files {
        response.push_str(&format!(
            "FILE: {path}\nSTATUS: modified\nCONTENT:\n{content}END_FILE\n"
        ));
    }
    response.push_str("END_PATCH\n");
    let mut adapter = MockModelAdapter::new(&response);
    let proposal = engine
        .edit_orchestrator
        .propose_edit(repo, prompt, &[], None, &mut adapter)
        .expect("the edit should be proposed");
    // The stale check attributes changes strictly after a patch's creation
    // millisecond; keep the next step out of this one.
    std::thread::sleep(Duration::from_millis(3));
    proposal
}

fn apply_stale(engine: &WorkspaceEngine, repo: &Path, patch_id: &str) -> StalePatch {
    match engine
        .edit_orchestrator
        .apply_stored_patch(repo, patch_id, None, None, "tester", false)
    {
        Err(ClientError::PatchStale(report)) => *report,
        other => panic!("expected a stale-patch refusal, got {other:?}"),
    }
}

#[test]
fn one_changed_file_is_reported_with_its_change_and_nothing_is_written() {
    let repo = temp_repo("one-file");
    write(&repo, "src/game.js", "let speed = 1;\n");
    write(&repo, "src/main.js", "start();\nlet paused = false;\n");
    let engine = engine_for(&repo);
    let review = propose(
        &engine,
        &repo,
        "Review the game",
        &[
            ("src/game.js", "let speed = 2;\n"),
            ("src/main.js", "start();\nlet paused = true;\n"),
        ],
    );
    let pause = propose(
        &engine,
        &repo,
        "Add a pause key",
        &[(
            "src/main.js",
            "start();\nlet paused = false;\nbindPause();\n",
        )],
    );
    engine
        .edit_orchestrator
        .apply_stored_patch(&repo, &pause.patch.id, None, None, "tester", false)
        .expect("the first patch applies");

    let report = apply_stale(&engine, &repo, &review.patch.id);

    assert_eq!(report.patch_id, review.patch.id);
    assert_eq!(report.files.len(), 1, "only main.js changed: {report:?}");
    let stale = &report.files[0];
    assert_eq!(stale.path, "src/main.js");
    let diff = stale
        .change_diff
        .as_deref()
        .expect("the base is rebuildable");
    assert!(diff.contains("+bindPause();"), "the change since: {diff}");
    match &stale.changed_by {
        ChangedBy::Patch {
            patch_id,
            session_id,
            session_title,
            ..
        } => {
            assert_eq!(patch_id, &pause.patch.id);
            assert_eq!(session_id, &pause.session.id);
            assert_eq!(session_title, &pause.session.title);
        }
        other => panic!("the pause patch made the change, got {other:?}"),
    }
    // Neither file is written: game.js is still current, but half a patch is
    // what requirement 2 rules out.
    assert_eq!(read(&repo, "src/game.js"), "let speed = 1;\n");
    assert_eq!(
        read(&repo, "src/main.js"),
        "start();\nlet paused = false;\nbindPause();\n"
    );
    // Superseded, not rejected.
    let stored = engine.patch_store.load(&review.patch.id).unwrap();
    assert_eq!(stored.status, "superseded");
    let superseded = engine
        .session_store
        .read_patch_superseded(&review.session.id)
        .unwrap();
    assert_eq!(superseded.len(), 1);
    assert_eq!(superseded[0].patch_id, review.patch.id);
    assert_eq!(superseded[0].task_id, review.task.id);
    assert_eq!(superseded[0].paths, vec!["src/main.js".to_string()]);
    assert_eq!(superseded[0].files, report.files);
    assert!(
        engine
            .session_store
            .read_all_patch_file_decisions(&review.session.id)
            .unwrap()
            .is_empty(),
        "a superseded patch is not the user's decision"
    );

    // A second click reports again without a second record.
    let again = apply_stale(&engine, &repo, &review.patch.id);
    assert_eq!(again.files.len(), 1);
    assert_eq!(
        engine
            .session_store
            .read_patch_superseded(&review.session.id)
            .unwrap()
            .len(),
        1
    );
    fs::remove_dir_all(repo).ok();
}

#[test]
fn every_changed_file_is_reported_not_only_the_first() {
    let repo = temp_repo("both-files");
    write(&repo, "src/a.js", "a = 1;\n");
    write(&repo, "src/b.js", "b = 1;\n");
    let engine = engine_for(&repo);
    let proposal = propose(
        &engine,
        &repo,
        "Bump both",
        &[("src/a.js", "a = 2;\n"), ("src/b.js", "b = 2;\n")],
    );
    write(&repo, "src/a.js", "a = 9;\n");
    write(&repo, "src/b.js", "b = 9;\n");

    let report = apply_stale(&engine, &repo, &proposal.patch.id);

    let paths = report
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect::<Vec<_>>();
    assert_eq!(paths, vec!["src/a.js", "src/b.js"]);
    assert_eq!(read(&repo, "src/a.js"), "a = 9;\n");
    assert_eq!(read(&repo, "src/b.js"), "b = 9;\n");
    fs::remove_dir_all(repo).ok();
}

#[test]
fn a_change_outside_damaian_says_so_and_an_unrebuildable_base_has_no_diff() {
    let repo = temp_repo("outside");
    write(&repo, "src/a.js", "a = 1;\n");
    write(&repo, "src/b.js", "b = 1;\n");
    let engine = engine_for(&repo);
    let proposal = propose(
        &engine,
        &repo,
        "Bump both",
        &[("src/a.js", "a = 2;\n"), ("src/b.js", "b = 2;\n")],
    );
    // b.js's stored hunks no longer undo to its base — as when the scanner
    // redacted the old side.
    let mut stored = engine.patch_store.load(&proposal.patch.id).unwrap();
    let b = stored
        .files
        .iter_mut()
        .find(|file| file.path == "src/b.js")
        .unwrap();
    for hunk in &mut b.hunks {
        for line in &mut hunk.lines {
            if line.tag == "delete" {
                line.text = "[REDACTED]".to_string();
            }
        }
    }
    engine.patch_store.save(&stored).unwrap();
    write(&repo, "src/a.js", "a = 1;\nedited = true;\n");
    write(&repo, "src/b.js", "b = 3;\n");

    let report = apply_stale(&engine, &repo, &proposal.patch.id);

    let a = report.files.iter().find(|f| f.path == "src/a.js").unwrap();
    assert_eq!(a.changed_by, ChangedBy::Outside);
    assert!(
        a.change_diff
            .as_deref()
            .is_some_and(|diff| diff.contains("+edited = true;")),
        "{a:?}"
    );
    let b = report.files.iter().find(|f| f.path == "src/b.js").unwrap();
    assert_eq!(b.changed_by, ChangedBy::Outside);
    assert_eq!(b.change_diff, None, "a guessed base would invent a change");
    fs::remove_dir_all(repo).ok();
}

#[test]
fn a_superseded_patch_is_not_reattached_after_a_restart() {
    let repo = temp_repo("reattach");
    write(&repo, "src/a.js", "a = 1;\n");
    let engine = engine_for(&repo);
    let proposal = propose(&engine, &repo, "Bump a", &[("src/a.js", "a = 2;\n")]);
    let data_dir = repo.join(".damaian");
    let reattach = |engine: &WorkspaceEngine| {
        workspace_engine::reattach_pending_approvals(
            &engine.session_store,
            &engine.audit_log,
            &workspace_engine::CommandStore::new(&data_dir),
            &workspace_engine::PatchStore::new(&data_dir),
            &workspace_engine::PausedTurns::new(&data_dir),
            &proposal.session.id,
        )
        .unwrap()
    };
    write(&repo, "src/a.js", "a = 5;\n");
    apply_stale(&engine, &repo, &proposal.patch.id);

    let reattached = reattach(&engine_for(&repo));

    assert!(
        reattached.is_empty(),
        "a superseded patch offers no Apply: {reattached:?}"
    );
    fs::remove_dir_all(repo).ok();
}

#[test]
fn a_stale_apply_adds_nothing_to_the_turn_checkpoint() {
    let repo = temp_repo("checkpoint");
    write(&repo, "src/a.js", "a = 1;\n");
    let engine = engine_for(&repo);
    let proposal = propose(&engine, &repo, "Bump a", &[("src/a.js", "a = 2;\n")]);
    write(&repo, "src/a.js", "a = 5;\n");

    apply_stale(&engine, &repo, &proposal.patch.id);

    // The checkpoint is what commit preparation reads Damaian's own changes
    // from (spec 35); a superseded patch's paths must not appear there.
    if let Some(manifest) = engine
        .checkpoint_store
        .read_checkpoint_for_task(&proposal.session.repository_id, &proposal.task.id)
        .unwrap()
    {
        assert!(
            manifest.files.iter().all(|file| file.path != "src/a.js"),
            "{:?}",
            manifest.files
        );
    }
    fs::remove_dir_all(repo).ok();
}

#[test]
fn the_secret_preview_reports_a_stale_patch_before_any_secrets_prompt() {
    let repo = temp_repo("preview");
    write(&repo, "src/a.js", "a = 1;\n");
    let engine = engine_for(&repo);
    let proposal = propose(&engine, &repo, "Bump a", &[("src/a.js", "a = 2;\n")]);
    write(&repo, "src/a.js", "a = 5;\n");

    let error = engine
        .edit_orchestrator
        .preview_stored_patch_secrets(&repo, &proposal.patch.id, None, None)
        .expect_err("a stale patch is refused before the secret scan");

    assert_eq!(error.code(), "patch_stale");
    assert_eq!(
        engine.patch_store.load(&proposal.patch.id).unwrap().status,
        "superseded"
    );
    fs::remove_dir_all(repo).ok();
}

#[test]
fn reapplying_a_file_this_patch_already_wrote_supersedes_nothing() {
    let repo = temp_repo("reapply");
    write(&repo, "src/a.js", "a = 1;\n");
    write(&repo, "src/b.js", "b = 1;\n");
    let engine = engine_for(&repo);
    let proposal = propose(
        &engine,
        &repo,
        "Bump both",
        &[("src/a.js", "a = 2;\n"), ("src/b.js", "b = 2;\n")],
    );
    let only = |path: &str| vec![path.to_string()];
    engine
        .edit_orchestrator
        .apply_stored_patch(
            &repo,
            &proposal.patch.id,
            Some(&only("src/a.js")),
            None,
            "tester",
            false,
        )
        .expect("a.js applies");

    let again = engine.edit_orchestrator.apply_stored_patch(
        &repo,
        &proposal.patch.id,
        Some(&only("src/a.js")),
        None,
        "tester",
        false,
    );

    assert!(
        matches!(again, Err(ClientError::PatchConflict(_))),
        "{again:?}"
    );
    assert_eq!(
        engine.patch_store.load(&proposal.patch.id).unwrap().status,
        "pending"
    );
    engine
        .edit_orchestrator
        .apply_stored_patch(
            &repo,
            &proposal.patch.id,
            Some(&only("src/b.js")),
            None,
            "tester",
            false,
        )
        .expect("the patch's other file can still be applied");
    assert_eq!(read(&repo, "src/b.js"), "b = 2;\n");
    fs::remove_dir_all(repo).ok();
}
