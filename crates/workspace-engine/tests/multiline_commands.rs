//! A multi-line command is stored, shown, approved and run whole.
//!
//! A model asked through the `DAMAIAN_COMMAND_V1` text envelope for
//! `cat > README.md <<'EOF'`, a body and `EOF`; the envelope parser kept only
//! the `COMMAND:` line, so the approval card, the audit log and the shell all
//! saw the opener alone and the file was truncated to empty. Spec 20's
//! approval guarantee is that the card shows exactly what will run.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use workspace_engine::{
    CancelToken, Config, MockModelAdapter, ModelAdapter, TurnProgress, TurnSink, WorkspaceEngine,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_repo(name: &str) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock should work")
        .as_nanos();
    let repo = std::env::temp_dir().join(format!(
        "damaian-multiline-{name}-{now}-{}-{}",
        std::process::id(),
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

fn sink_parts() -> (CancelToken, impl FnMut(&str), impl FnMut(TurnProgress)) {
    (
        CancelToken::new(),
        |_token: &str| {},
        |_event: TurnProgress| {},
    )
}

fn ask(
    engine: &WorkspaceEngine,
    repo: &Path,
    prompt: &str,
    adapter: &mut dyn ModelAdapter,
) -> workspace_engine::ChatTurnResult {
    let (cancel, mut on_token, mut on_progress) = sink_parts();
    let mut sink = TurnSink {
        on_token: &mut on_token,
        on_progress: &mut on_progress,
        cancel: &cancel,
        steering: None,
    };
    engine
        .chat_orchestrator
        .ask_with_session(repo, prompt, &[], None, adapter, &mut sink)
        .expect("the turn should run")
}

fn approve(
    engine: &WorkspaceEngine,
    proposal_id: &str,
    adapter: &mut dyn ModelAdapter,
) -> workspace_engine::ChatTurnResult {
    let (cancel, mut on_token, mut on_progress) = sink_parts();
    let mut sink = TurnSink {
        on_token: &mut on_token,
        on_progress: &mut on_progress,
        cancel: &cancel,
        steering: None,
    };
    engine
        .chat_orchestrator
        .resume_after_command_decision(proposal_id, true, "tester", adapter, &mut sink)
        .expect("the approved command should resume the turn")
}

/// The `command` field of every audit event of `kind`.
fn audited_commands(repo: &Path, kind: &str) -> Vec<String> {
    let log = fs::read_to_string(repo.join(".damaian/audit/events.jsonl"))
        .expect("the audit log should exist");
    log.lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|event| event.get("eventType").and_then(|value| value.as_str()) == Some(kind))
        .filter_map(|event| {
            event
                .get("command")
                .and_then(|value| value.as_str())
                .map(str::to_string)
        })
        .collect()
}

const HEREDOC: &str = "cat > README.md <<'EOF'\n# Fixture\n\n  Indented line.\nEOF";

#[test]
fn a_heredoc_in_the_text_envelope_is_proposed_approved_and_run_whole() {
    let repo = temp_repo("heredoc");
    fs::write(repo.join("README.md"), "old\n").unwrap();
    let engine = engine_for(&repo);
    let mut adapter = MockModelAdapter::new(format!(
        "DAMAIAN_COMMAND_V1\nCOMMAND: {HEREDOC}\nREASON: Write the README.\nEND_COMMAND\n"
    ));

    let paused = ask(&engine, &repo, "Write a README.", &mut adapter);
    let proposal = paused
        .command_proposal
        .expect("a heredoc needs approval, so the turn should pause on it");
    assert_eq!(proposal.command, HEREDOC);
    assert!(proposal.requires_approval);
    assert!(
        paused.response.contains("Indented line."),
        "the approval prompt should show the whole command: {}",
        paused.response
    );

    let mut after = MockModelAdapter::new("Done.");
    approve(&engine, &proposal.id, &mut after);

    assert_eq!(
        fs::read_to_string(repo.join("README.md")).unwrap(),
        "# Fixture\n\n  Indented line.\n"
    );
    for kind in [
        "command_proposal_stored",
        "command_proposed",
        "command_executed",
    ] {
        let commands = audited_commands(&repo, kind);
        assert_eq!(commands, vec![HEREDOC.to_string()], "{kind}");
    }

    fs::remove_dir_all(repo).unwrap();
}

/// Now that later lines reach the policy, a read-only first line must not
/// carry them past it: a newline is shell control, and the read-only check
/// judges every line.
#[test]
fn a_read_only_first_line_does_not_let_a_later_line_run_unasked() {
    let repo = temp_repo("second-line");
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(repo.join("src/keep.rs"), "fn main() {}\n").unwrap();
    let engine = engine_for(&repo);
    let mut adapter = MockModelAdapter::new(
        "DAMAIAN_COMMAND_V1\nCOMMAND: ls\nrm -rf src\nREASON: Look around.\nEND_COMMAND\n",
    );

    let paused = ask(&engine, &repo, "What is here?", &mut adapter);
    let proposal = paused
        .command_proposal
        .expect("the second line needs approval, so the turn should pause");
    assert_eq!(proposal.command, "ls\nrm -rf src");
    assert!(proposal.requires_approval);
    assert!(repo.join("src/keep.rs").exists());
    assert!(audited_commands(&repo, "command_executed").is_empty());

    fs::remove_dir_all(repo).unwrap();
}
