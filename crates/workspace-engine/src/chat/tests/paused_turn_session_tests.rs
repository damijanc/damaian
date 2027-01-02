use super::PausedTurns;
use std::fs;

/// Spec 110: the shell resolves a resume request's session from the paused
/// turn before running anything; an unknown id resolves to nothing.
#[test]
fn a_paused_turn_names_its_session_and_an_unknown_id_names_none() {
    let data_dir = std::env::temp_dir().join(format!(
        "damaian-paused-session-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let pending = data_dir.join("chat").join("pending");
    fs::create_dir_all(&pending).unwrap();
    fs::write(
        pending.join("proposal_1.json"),
        r#"{"session":{"id":"session_abc","title":"t"},"proposal_id":"proposal_1"}"#,
    )
    .unwrap();
    let paused = PausedTurns::new(&data_dir);
    assert_eq!(
        paused.session_id("proposal_1").as_deref(),
        Some("session_abc")
    );
    assert_eq!(paused.session_id("proposal_missing"), None);
    let _ = fs::remove_dir_all(&data_dir);
}

/// Spec 110 D4: a paused turn is read whole and taken once, whatever reads or
/// takes it. The shell and one host per working session share
/// `chat/pending/`. Four sessions, two per project, each pause. First, each
/// turn's host rewrites it (a review edit) while the shell's router reads its
/// session, which must never come back empty from a half-written file. Then
/// two threads take each turn at a barrier, as two processes would (`rename`
/// is the same call either way); read-then-remove let both resume it.
#[test]
fn each_paused_turn_is_read_whole_and_taken_exactly_once() {
    use std::sync::{Arc, Barrier};

    let data_dir = std::env::temp_dir().join(format!(
        "damaian-paused-race-{}-{}",
        std::process::id(),
        crate::hash::create_id("t")
    ));
    let sessions = [
        ("project_a", "session_a1"),
        ("project_a", "session_a2"),
        ("project_b", "session_b1"),
        ("project_b", "session_b2"),
    ];
    for round in 0..25 {
        let store = super::PendingCommandStore::new(&data_dir);
        let turns: Vec<_> = sessions
            .iter()
            .map(|(project, session)| {
                let turn = paused_turn(&format!("proposal_{session}_{round}"), project, session);
                store.save(&turn).unwrap();
                turn
            })
            .collect();
        let rewrite = Arc::new(Barrier::new(turns.len() * 2));
        let take = Arc::new(Barrier::new(turns.len() * 2));
        let mut readers = Vec::new();
        let mut takers = Vec::new();
        for turn in &turns {
            let (dir, rewritten, barrier) = (data_dir.clone(), turn.clone(), Arc::clone(&rewrite));
            readers.push(std::thread::spawn(move || {
                let store = super::PendingCommandStore::new(&dir);
                barrier.wait();
                for _ in 0..50 {
                    store.save(&rewritten).unwrap();
                }
            }));
            let (dir, read, barrier) = (data_dir.clone(), turn.clone(), Arc::clone(&rewrite));
            readers.push(std::thread::spawn(move || {
                let paused = PausedTurns::new(&dir);
                barrier.wait();
                for _ in 0..200 {
                    assert_eq!(
                        paused.session_id(&read.proposal_id).as_deref(),
                        Some(read.session.id.as_str())
                    );
                }
            }));
        }
        for reader in readers {
            reader.join().unwrap();
        }
        for turn in &turns {
            for _ in 0..2 {
                let (dir, id, barrier) = (
                    data_dir.clone(),
                    turn.proposal_id.clone(),
                    Arc::clone(&take),
                );
                takers.push(std::thread::spawn(move || {
                    let store = super::PendingCommandStore::new(&dir);
                    barrier.wait();
                    store.take(&id).map(|taken| taken.session.id)
                }));
            }
        }
        let results: Vec<_> = takers.into_iter().map(|h| h.join().unwrap()).collect();
        for (index, turn) in turns.iter().enumerate() {
            let pair = &results[index * 2..index * 2 + 2];
            let taken: Vec<_> = pair.iter().filter_map(|r| r.as_ref().ok()).collect();
            assert_eq!(taken, vec![&turn.session.id], "round {round}: {pair:?}");
            assert!(!store.has(&turn.proposal_id));
        }
    }
    // Nothing was left behind under a claim or temporary name.
    let left: Vec<_> = fs::read_dir(data_dir.join("chat").join("pending"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert!(left.is_empty(), "{left:?}");
    let _ = fs::remove_dir_all(&data_dir);
}

fn paused_turn(proposal_id: &str, repository_id: &str, session_id: &str) -> super::PendingChatTurn {
    use crate::session::{Session, Task, TaskStatus};
    super::PendingChatTurn {
        proposal_id: proposal_id.to_string(),
        session: Session {
            id: session_id.to_string(),
            repository_id: repository_id.to_string(),
            title: "title".to_string(),
            created_at_ms: 0,
            updated_at_ms: 0,
            summary: String::new(),
            origin: "user".to_string(),
            archived: false,
        },
        task: Task {
            id: format!("task_{proposal_id}"),
            session_id: session_id.to_string(),
            status: TaskStatus::WaitingForApproval,
            user_prompt: "prompt".to_string(),
            model_provider: "mock".to_string(),
            model_name: "mock".to_string(),
            created_at_ms: 0,
            completed_at_ms: None,
        },
        repository_root: "/tmp".to_string(),
        context_files: Vec::new(),
        round: 0,
        exploration_rounds: 0,
        turn_notes: String::new(),
        turn_notes_carried: false,
        calls: Vec::new(),
        completed_tool_rounds: Vec::new(),
        step_evidence: Vec::new(),
        plan_reminder_sent: false,
        messages: Vec::new(),
        matched_tool_call: None,
        last_content: String::new(),
        turn_options: super::ChatTurnOptions::default(),
        reasoning_content: None,
        round_calls_fed_back: false,
        mcp_call: None,
        web_diagnostic_call: None,
        plan_review: None,
        provider_fallback: None,
        round_budget: None,
        segment: None,
        question: None,
        check_batch: None,
        failure_baseline: None,
        fetch_call: None,
        context_review: None,
        terminal_read: None,
    }
}
