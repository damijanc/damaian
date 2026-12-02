//! Spec 110 D4: state shared by the shell and one session host per working
//! session, each its own process, all on one data directory.
//!
//! One test per shared item, each with two sessions in two projects and two
//! sessions in one project working at once. Threads stand in for the
//! processes: every guarantee here rests on `flock`, `O_APPEND` single writes
//! or `rename`, which behave the same between two threads holding their own
//! descriptors as between two processes. Threads start together at a
//! barrier; nothing waits on a sleep. The paused-turn store's test is in the
//! crate (`chat/tests/paused_turn_session_tests.rs`), the vector index's in
//! `vector_index.rs` and the language-server hub's in `tests/symbol_index.rs`,
//! where their private types and fixtures are.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;

use workspace_engine::{
    AuditLog, ClientError, CommandPolicy, Config, ConfigOverlay, IndexCache, PatchEngine,
    PathPolicy, ProcessKind, ProcessRegistry, ProjectIndexer, ProposedChange, RepositoryMapStore,
    SecretScanner, SessionStore, SymbolIndexStore,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "damaian-shared-state-{name}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Two projects with a few files each, and the data directory they share.
struct Fixture {
    data_dir: PathBuf,
    projects: [PathBuf; 2],
}

impl Fixture {
    fn new(name: &str) -> Self {
        let root = scratch(name);
        let projects = ["project-a", "project-b"].map(|project| {
            let dir = root.join(project);
            for (path, content) in [
                ("src/lib.rs", "pub fn alpha() {}\n"),
                ("src/beta.rs", "pub fn beta() -> u32 { 1 }\n"),
                ("Cargo.toml", "[package]\nname = \"fixture\"\n"),
            ] {
                let path = dir.join(path);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, content).unwrap();
            }
            fs::canonicalize(dir).unwrap()
        });
        Self {
            data_dir: root.join("data"),
            projects,
        }
    }

    fn config(&self) -> Config {
        Config {
            data_dir: self.data_dir.clone(),
            enable_index_watcher: false,
            ..Config::default()
        }
    }

    fn audit(&self) -> AuditLog {
        AuditLog::new(&self.data_dir, true, SecretScanner::new(Vec::new()))
    }

    /// The four working sessions: two in each project, as (project, label).
    fn sessions(&self) -> Vec<(PathBuf, String)> {
        let mut sessions = Vec::new();
        for (index, project) in self.projects.iter().enumerate() {
            for which in 1..=2 {
                sessions.push((project.clone(), format!("p{index}s{which}")));
            }
        }
        sessions
    }
}

/// Runs `work` once per item on its own thread, all released together.
fn at_once<T: Send + 'static, R: Send + 'static>(
    items: Vec<T>,
    work: impl Fn(T) -> R + Send + Sync + 'static,
) -> Vec<R> {
    let barrier = Arc::new(Barrier::new(items.len()));
    let work = Arc::new(work);
    let handles: Vec<_> = items
        .into_iter()
        .map(|item| {
            let (barrier, work) = (Arc::clone(&barrier), Arc::clone(&work));
            thread::spawn(move || {
                barrier.wait();
                work(item)
            })
        })
        .collect();
    handles.into_iter().map(|h| h.join().unwrap()).collect()
}

/// Session logs: four hosts append to their own sessions while the shell
/// appends to the same sessions (a rename, an archive), each through its own
/// `SessionStore`. Already safe before spec 110: appends hold the session's
/// `flock` sidecar, take `seq` from its counter and write each transaction in
/// one `write`; readers parse each line and drop a torn one.
#[test]
fn session_logs_keep_every_event_whole_and_numbered_once() {
    let fixture = Fixture::new("session-logs");
    let store = SessionStore::new(&fixture.data_dir);
    let sessions: Vec<_> = fixture
        .sessions()
        .into_iter()
        .map(|(project, label)| {
            let repository = workspace_engine::repository_id_for_root(&project);
            store.create_session(&repository, &label).unwrap().id
        })
        .collect();
    const APPENDS: usize = 40;
    // A host and the shell per session, and a reader of every session.
    let mut work = Vec::new();
    for id in &sessions {
        work.push(("host", id.clone()));
        work.push(("shell", id.clone()));
    }
    work.push(("reader", String::new()));
    let data_dir = fixture.data_dir.clone();
    let all = sessions.clone();
    at_once(work, move |(role, id)| {
        let store = SessionStore::new(&data_dir);
        match role {
            "host" => {
                for n in 0..APPENDS {
                    let text = format!("{id} message {n} {}", "x".repeat(2000));
                    store.append_message(&id, None, "assistant", &text).unwrap();
                }
            }
            "shell" => {
                for n in 0..APPENDS / 4 {
                    store
                        .rename_session(&id, &format!("{id} title {n}"))
                        .unwrap();
                }
            }
            _ => {
                for _ in 0..APPENDS {
                    for id in &all {
                        // Every message read back is one this test wrote.
                        for (_, message) in store.read_messages_with_seq(id).unwrap() {
                            assert!(message.content.starts_with(id.as_str()));
                        }
                    }
                }
            }
        }
    });
    for id in &sessions {
        let messages = store.read_messages_with_seq(id).unwrap();
        assert_eq!(messages.len(), APPENDS, "{id}");
        let seqs: BTreeSet<u64> = messages.iter().map(|(seq, _)| *seq).collect();
        assert_eq!(seqs.len(), APPENDS, "{id}: a seq was handed out twice");
        assert_eq!(store.unreadable_event_count(id).unwrap(), 0, "{id}");
        let title = store.read_session(id).unwrap().unwrap().title;
        assert_eq!(title, format!("{id} title {}", APPENDS / 4 - 1));
    }
}

/// The audit log: every process appends to one `audit/events.jsonl`. Fixed
/// by spec 110 Task 2: `writeln!` wrote an event and its newline in two
/// `write` calls, so another process's event could land between them and two
/// events shared a line, which no reader can parse.
#[test]
fn audit_events_from_many_processes_stay_one_per_line() {
    let fixture = Fixture::new("audit");
    const EVENTS: usize = 150;
    let data_dir = fixture.data_dir.clone();
    at_once(fixture.sessions(), move |(project, session)| {
        let audit = AuditLog::new(&data_dir, true, SecretScanner::new(Vec::new()));
        for n in 0..EVENTS {
            audit
                .record(
                    "shared_state_test",
                    &[
                        ("sessionId", session.clone()),
                        ("project", project.display().to_string()),
                        ("n", n.to_string()),
                    ],
                )
                .unwrap();
        }
    });
    let content = fs::read_to_string(fixture.data_dir.join("audit").join("events.jsonl")).unwrap();
    let mut per_session: BTreeMap<String, usize> = BTreeMap::new();
    for line in content.lines() {
        let event: serde_json::Value =
            serde_json::from_str(line).unwrap_or_else(|_| panic!("not one event: {line}"));
        *per_session
            .entry(event["sessionId"].as_str().unwrap().to_string())
            .or_default() += 1;
    }
    assert_eq!(per_session.len(), 4);
    assert!(
        per_session.values().all(|count| *count == EVENTS),
        "{per_session:?}"
    );
    assert_eq!(
        fixture.audit().read_events("shared_state_test").len(),
        4 * EVENTS
    );
}

/// The process registry: each host registers its own children while the
/// shell asks whether a session's host is alive. Already safe (spec 46, spec
/// 57): an entry is written under a temporary name and linked into place
/// whole, named by the process it records, removed by its own handle, and a
/// reader skips a file removed under it. A child per session stands in for a
/// host: `cat` reading a pipe, which ends when the pipe closes, so nothing is
/// signalled.
#[test]
fn registry_entries_of_concurrent_hosts_are_whole_and_their_own() {
    let fixture = Fixture::new("registry");
    let mut children: Vec<_> = fixture
        .sessions()
        .iter()
        .map(|_| {
            std::process::Command::new("/bin/cat")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    let work: Vec<_> = fixture
        .sessions()
        .into_iter()
        .zip(&children)
        .map(|((_, session), child)| (Some((session, child.id())), None))
        .chain(fixture.sessions().into_iter().map(|(_, s)| (None, Some(s))))
        .collect();
    let data_dir = fixture.data_dir.clone();
    ProcessRegistry::open(&data_dir).unwrap();
    let handles = at_once(work, move |(host, reader)| {
        let registry = ProcessRegistry::open(&data_dir).unwrap();
        if let Some((session, pid)) = host {
            // Registered under a placeholder, then bound to its session, as a
            // new session's first message does.
            let handle = registry
                .register(ProcessKind::SessionHost, &format!("pending_{session}"), pid)
                .unwrap();
            handle.reassign(&session).unwrap();
            assert!(
                workspace_engine::process_registry::live_session_host_registered(
                    &data_dir, &session
                )
                .unwrap()
            );
            return Some(handle);
        }
        for _ in 0..100 {
            for (path, entry) in registry.entries().unwrap() {
                assert!(entry.is_some(), "a reader saw a half-written {path:?}");
            }
            let _ = workspace_engine::process_registry::live_session_host_registered(
                &data_dir,
                reader.as_deref().unwrap(),
            );
        }
        None
    });
    let registry = ProcessRegistry::open(&fixture.data_dir).unwrap();
    let entries: Vec<_> = registry
        .entries()
        .unwrap()
        .into_iter()
        .map(|(_, entry)| entry.expect("whole"))
        .collect();
    assert_eq!(entries.len(), 4);
    for ((_, session), child) in fixture.sessions().iter().zip(&children) {
        let entry = entries.iter().find(|e| &e.session_id == session).unwrap();
        assert_eq!(entry.pid, child.id(), "{session}");
    }
    drop(handles);
    assert!(registry.entries().unwrap().is_empty());
    for child in &mut children {
        drop(child.stdin.take());
        child.wait().unwrap();
    }
}

/// The index cache: per process, so two hosts each build their own and share
/// nothing on disk; within one process a mutex per repository serialises a
/// rebuild. Already safe. The test runs the in-process side: four sessions'
/// turns asking for their project's index at once each get the whole index.
#[test]
fn the_index_cache_answers_concurrent_sessions_with_whole_indexes() {
    let fixture = Fixture::new("index-cache");
    let config = fixture.config();
    let sizes = at_once(fixture.sessions(), move |(project, _)| {
        let indexer = ProjectIndexer::new(
            config.clone(),
            SecretScanner::new(Vec::new()),
            AuditLog::disabled(SecretScanner::new(Vec::new())),
        );
        (0..5)
            .map(|_| {
                IndexCache::get_or_build(&indexer, &project)
                    .unwrap()
                    .files
                    .len()
            })
            .collect::<Vec<_>>()
    });
    assert!(sizes.iter().flatten().all(|files| *files == 3), "{sizes:?}");
}

/// The repository map and symbol index stores: one file per repository in the
/// data directory, rebuilt by whichever host finds it stale. Already safe:
/// both are written to a unique temporary name and renamed into place, so a
/// reader in another process sees the old file or the new one, and two
/// rebuilds of one repository write the same content; the last rename wins.
/// A rebuild after an edit can lose a concurrent cache addition (a language
/// server's symbols or relations); every read checks file hashes, so that
/// costs a refetch, never a wrong answer.
#[test]
fn repository_map_and_symbol_stores_are_never_read_half_written() {
    let fixture = Fixture::new("map-store");
    let config = fixture.config();
    let data_dir = fixture.data_dir.clone();
    let mut work: Vec<_> = fixture
        .sessions()
        .into_iter()
        .map(|(p, _)| (p, true))
        .collect();
    work.extend(fixture.projects.iter().map(|p| (p.clone(), false)));
    at_once(work, move |(project, writer)| {
        let scanner = SecretScanner::new(Vec::new());
        let audit = AuditLog::disabled(scanner.clone());
        let indexer = ProjectIndexer::new(config.clone(), scanner, audit.clone());
        let index = indexer.index_repository(&project).unwrap();
        let policy = CommandPolicy::new(config.clone());
        let maps = RepositoryMapStore::new(&data_dir, audit.clone());
        let symbols = SymbolIndexStore::new(&data_dir, audit);
        for n in 0..20 {
            if writer {
                // A stored map whose fingerprint differs forces a rebuild and
                // a rewrite each time, as a host does after an edit.
                if n % 2 == 0 {
                    fs::remove_file(RepositoryMapStore::path(&data_dir, &index.repository_id)).ok();
                }
                let (map, _) = maps.load_or_build(&index, &policy).unwrap();
                symbols
                    .load_or_build(&index, &map, &PathPolicy::new(&config))
                    .unwrap();
            } else {
                // A reader never gets an unreadable map: missing, or whole.
                workspace_engine::repository_map::load_stored_map(&data_dir, &index.repository_id)
                    .unwrap();
                let path = SymbolIndexStore::path(&data_dir, &index.repository_id);
                if let Ok(bytes) = fs::read(&path) {
                    serde_json::from_slice::<serde_json::Value>(&bytes)
                        .unwrap_or_else(|_| panic!("half-written {path:?}"));
                }
            }
        }
    });
    for project in &fixture.projects {
        let repository = workspace_engine::repository_id_for_root(project);
        let map = workspace_engine::repository_map::load_stored_map(&fixture.data_dir, &repository)
            .unwrap()
            .expect("stored");
        assert_eq!(map.repository_id, repository);
    }
    let temporaries: Vec<_> = ["repository-map", "symbol-index"]
        .iter()
        .flat_map(|dir| {
            fs::read_dir(fixture.data_dir.join(dir))
                .into_iter()
                .flatten()
        })
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .filter(|name| name.ends_with(".tmp"))
        .collect();
    assert!(temporaries.is_empty(), "{temporaries:?}");
}

/// Config writes: the shell saves (a settings change) while hosts load the
/// same file to start a turn. Last write wins, as before; fixed by spec 110
/// Task 2 so that a load never sees a truncated file, which would read as
/// defaults: a save now replaces the file whole. One global file and one
/// repository file per project.
#[test]
fn a_config_load_never_sees_a_half_saved_file() {
    let fixture = Fixture::new("config");
    let files: Vec<PathBuf> = std::iter::once(fixture.data_dir.join("config.conf"))
        .chain(
            fixture
                .projects
                .iter()
                .map(|project| project.join(".damaian").join("config.conf")),
        )
        .collect();
    let padding = "m".repeat(20_000);
    for file in &files {
        save_model(file, &format!("first-{padding}"));
    }
    let mut work = Vec::new();
    for file in &files {
        work.push((file.clone(), true));
        for _ in 0..2 {
            work.push((file.clone(), false));
        }
    }
    at_once(work, move |(file, writer)| {
        for n in 0..60 {
            if writer {
                save_model(&file, &format!("save{n}-{padding}"));
            } else {
                let overlay = ConfigOverlay::load(&file).unwrap();
                let model = overlay.model_name.unwrap_or_default();
                assert!(
                    model.ends_with(&padding),
                    "{file:?} loaded {} bytes",
                    model.len()
                );
            }
        }
    });
}

fn save_model(file: &Path, model: &str) {
    let overlay = ConfigOverlay {
        model_name: Some(model.to_string()),
        ..ConfigOverlay::default()
    };
    overlay.save(file).unwrap();
}

/// Two sessions in one checkout apply patches to the same file, proposed from
/// the same content. Fixed by spec 110 Task 2: each apply checked the base
/// hash and then wrote, so two hosts could both pass the check and the second
/// write silently undid the first. A per-checkout lock in the data directory
/// now spans check and write, so exactly one applies and the other is refused
/// as stale. Sessions in different projects do not wait on each other.
#[test]
fn two_patches_to_one_file_in_one_checkout_never_both_apply() {
    let fixture = Fixture::new("patches");
    let config = fixture.config();
    for round in 0..15 {
        let engine = patch_engine(&config);
        // Every session proposes from the file as it is now.
        let work: Vec<_> = fixture
            .sessions()
            .into_iter()
            .map(|(project, session)| {
                let patch = engine
                    .create_patch(
                        &project,
                        &[ProposedChange {
                            path: "src/lib.rs".to_string(),
                            new_content: format!("pub fn {session}_{round}() {{}}\n"),
                            status: None,
                            allow_restricted: false,
                        }],
                        None,
                        &session,
                    )
                    .unwrap();
                (project, session, patch)
            })
            .collect();
        let config = config.clone();
        let outcomes = at_once(work, move |(project, session, patch)| {
            let engine = patch_engine(&config);
            let outcome = engine.apply_patch(&project, &patch, None, None, &session, false);
            (project, session, outcome)
        });
        for project in &fixture.projects {
            let mine: Vec<_> = outcomes.iter().filter(|(p, _, _)| p == project).collect();
            let applied: Vec<_> = mine.iter().filter(|(_, _, o)| o.is_ok()).collect();
            assert_eq!(applied.len(), 1, "round {round}: {mine:?}");
            for (_, _, outcome) in &mine {
                if let Err(error) = outcome {
                    // Spec 115's stale report, naming the patch that won.
                    assert!(matches!(error, ClientError::PatchStale(_)), "{error:?}");
                }
            }
            let winner = &applied[0].1;
            assert_eq!(
                fs::read_to_string(project.join("src/lib.rs")).unwrap(),
                format!("pub fn {winner}_{round}() {{}}\n")
            );
        }
    }
}

fn patch_engine(config: &Config) -> PatchEngine {
    let scanner = SecretScanner::new(Vec::new());
    PatchEngine::new(
        config.clone(),
        AuditLog::new(&config.data_dir, true, scanner.clone()),
        scanner,
        PathPolicy::new(config),
    )
}
