//! Runs a command the user pressed **Play** on in the open terminal, and
//! watches it until it ends (spec 123).
//!
//! The page only names the session and the command. Whether it may run, and in
//! which folder, is decided here at the click. The end comes from the shell's
//! own marks (`terminal_marks.rs`), never from the text.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use workspace_engine::hash::{create_id, now_millis};
use workspace_engine::session_approval::RepositoryState;
pub use workspace_engine::{ChatCommandRun, ChatCommandState};
use workspace_engine::{
    Playable, SecretScanner, SetupStore, WorkspaceEngine, playable, record_setup_run,
    runnable_command, stored_run,
};

use crate::config_api::engine_for_repo;
use crate::desktop_api::validate_working_folder;
use crate::json::session_in_repository;
use crate::terminal::{self, ShellActivity, TerminalStatus};
use crate::terminal_marks::{OutputTail, ShellChunk, ShellMark};

pub const BUSY: &str = "The terminal is busy";

/// Bound in the zsh integration: puts half-typed text aside until the next
/// prompt, and takes the line that follows literally. Twice, because putting
/// aside a command of several lines gives a new prompt, which ends the second.
const PUSH_INPUT: &str = "\x1b[9001~\x1b[9001~";
/// Printed by zsh's line editor when it starts to read (bracketed paste).
const LINE_EDITOR_READY: &[u8] = b"\x1b[?2004h";
const LIVE_LINES: usize = 10;
/// Bounds [`LIVE_LINES`] very long lines.
const LIVE_CHARS: usize = 4_000;

/// What the page is told beside the terminal's output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunEvent {
    /// Whether a run or something the user started occupies the terminal.
    Busy { busy: bool },
    /// The last lines of a running command, with secrets removed.
    Output { run_id: String, text: String },
    /// The run as it was stored, with secrets removed.
    Ended { run: ChatCommandRun },
}

pub type RunEvents = Arc<dyn Fn(RunEvent) + Send + Sync>;

/// The click on **Play**, as the page reports it.
#[derive(Clone, Debug)]
pub struct RunRequest {
    pub session_id: String,
    pub task_id: String,
    pub repo: String,
    pub command: String,
}

/// What a run needs of a terminal, so that a test can script the shell.
trait RunTerminal: Send + Sync {
    fn status(&self) -> Result<TerminalStatus, String>;
    fn watch(&self) -> Result<Receiver<ShellChunk>, String>;
    fn write(&self, data: &[u8]) -> Result<(), String>;
}

struct OpenTerminal(String);

impl RunTerminal for OpenTerminal {
    fn status(&self) -> Result<TerminalStatus, String> {
        terminal::status(&self.0)
    }

    fn watch(&self) -> Result<Receiver<ShellChunk>, String> {
        terminal::watch(&self.0)
    }

    fn write(&self, data: &[u8]) -> Result<(), String> {
        terminal::write_input(&self.0, data)
    }
}

#[derive(Clone, Copy)]
struct Limits {
    /// How long a click waits for a new shell.
    first_prompt: Duration,
    /// How long the line editor may take to start after a prompt. A command
    /// typed before that still runs, but shows up twice.
    line_editor: Duration,
    /// How long a typed command may take to start.
    start: Duration,
    /// The same once a prompt came instead of the start.
    start_after_prompt: Duration,
    /// The shortest time between two live updates.
    live: Duration,
    /// How long a shell that does not report may take to change its folder.
    folder_change: Duration,
    /// How long such a shell counts as busy after a command was typed. Before
    /// the program has started it still looks free.
    unseen_start: Duration,
}

const fn limits_in_the_app() -> Limits {
    Limits {
        first_prompt: Duration::from_secs(10),
        line_editor: Duration::from_millis(500),
        start: Duration::from_secs(10),
        start_after_prompt: Duration::from_secs(5),
        live: Duration::from_millis(200),
        folder_change: Duration::from_secs(5),
        unseen_start: Duration::from_millis(500),
    }
}

/// How often the page learns about a shell that does not report.
const UNSEEN_POLL: Duration = Duration::from_millis(500);

/// How long quitting waits for the runs it stopped to be recorded.
const STOP_LIMIT: Duration = Duration::from_secs(3);

/// Damaian is quitting, so what ends now is recorded without a look at Git.
static STOPPING: AtomicBool = AtomicBool::new(false);

type Attached = HashMap<String, Arc<TerminalRuns>>;

fn attached() -> MutexGuard<'static, Attached> {
    static ATTACHED: OnceLock<Mutex<Attached>> = OnceLock::new();
    ATTACHED
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Lets commands run in the open terminal `id`. `events` gets what the page
/// should know, starting with whether the terminal is busy.
pub fn attach(id: &str, events: RunEvents) {
    let runs = TerminalRuns::new(
        Arc::new(OpenTerminal(id.to_string())),
        events,
        limits_in_the_app(),
    );
    attached().insert(id.to_string(), runs);
}

/// Forgets a terminal that has ended.
pub fn detach(id: &str) {
    attached().remove(id);
}

/// Runs a command in the terminal `id` and returns the run's id. It can take
/// as long as a new shell needs for its first prompt.
pub fn start(id: &str, request: &RunRequest) -> Result<String, String> {
    let runs = attached().get(id).cloned();
    runs.ok_or_else(|| "terminal session not found".to_string())?
        .start(request)
}

/// Whether a command runs in any terminal, started by **Play** or by hand.
/// What closing Damaian would stop.
pub fn terminal_busy() -> bool {
    let all: Vec<_> = attached().values().cloned().collect();
    all.iter().any(|runs| runs.has_command())
}

/// Ends every terminal with the command in it, and waits until the runs are
/// recorded as stopped. For quitting.
pub fn stop_all() {
    STOPPING.store(true, Ordering::Relaxed);
    let all: Vec<_> = attached().drain().collect();
    let closing: Vec<_> = all
        .iter()
        .map(|(id, _)| {
            let id = id.clone();
            thread::spawn(move || terminal::close(&id))
        })
        .collect();
    for terminal in closing {
        let _ = terminal.join();
    }
    let deadline = Instant::now() + STOP_LIMIT;
    while all.iter().any(|(_, runs)| runs.is_reserved()) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
}

/// The runs of one terminal, one at a time.
struct TerminalRuns {
    terminal: Arc<dyn RunTerminal>,
    events: RunEvents,
    limits: Limits,
    state: Mutex<RunsState>,
}

#[derive(Default)]
struct RunsState {
    /// From the click until the end is recorded.
    reserved: bool,
    last_busy: Option<bool>,
}

/// Holds the terminal for one run.
struct Reservation(Arc<TerminalRuns>);

impl Drop for Reservation {
    fn drop(&mut self) {
        self.0.state().reserved = false;
        self.0.publish_busy();
    }
}

/// How a typed command ended.
enum End {
    Code(i32),
    /// A prompt came without the command having started.
    NotAccepted(i32),
    /// Neither a start nor a prompt: the shell waits for the rest of it.
    Incomplete,
    /// The shell is gone.
    Gone,
}

/// The result of a run, before it is recorded.
struct Outcome {
    state: ChatCommandState,
    exit_code: Option<i32>,
    output: String,
    /// The command itself was typed, not only the folder change before it.
    typed: bool,
}

impl Outcome {
    fn not_run(state: ChatCommandState, reason: &str) -> Self {
        Self {
            state,
            exit_code: None,
            output: reason.to_string(),
            typed: false,
        }
    }
}

impl TerminalRuns {
    fn new(terminal: Arc<dyn RunTerminal>, events: RunEvents, limits: Limits) -> Arc<Self> {
        let runs = Arc::new(Self {
            terminal,
            events,
            limits,
            state: Mutex::default(),
        });
        // Before the first look, so that no change is missed.
        let chunks = runs.terminal.watch();
        runs.publish_busy();
        if let Ok(chunks) = chunks {
            let watched = Arc::clone(&runs);
            thread::spawn(move || watched.watch_busy(&chunks));
        }
        runs
    }

    fn state(&self) -> MutexGuard<'_, RunsState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn is_reserved(&self) -> bool {
        self.state().reserved
    }

    fn activity(&self) -> Option<ShellActivity> {
        self.terminal.status().ok().map(|status| status.activity)
    }

    fn has_command(&self) -> bool {
        self.is_reserved() || self.activity() == Some(ShellActivity::Running)
    }

    /// Tells the page when the terminal becomes busy or free, and only then.
    fn publish_busy(&self) {
        let mut state = self.state();
        let busy = state.reserved
            || self
                .activity()
                .is_some_and(|activity| activity != ShellActivity::Idle);
        if state.last_busy != Some(busy) {
            state.last_busy = Some(busy);
            // Under the lock, so that two changes cannot arrive swapped.
            (self.events)(RunEvent::Busy { busy });
        }
    }

    fn watch_busy(&self, chunks: &Receiver<ShellChunk>) {
        let reports = self
            .terminal
            .status()
            .is_ok_and(|status| status.reports_commands);
        loop {
            let next = if reports {
                chunks.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                chunks.recv_timeout(UNSEEN_POLL)
            };
            match next {
                Ok(ShellChunk::Text(_) | ShellChunk::Mark(ShellMark::CommandText { .. }))
                    if reports => {}
                Err(RecvTimeoutError::Disconnected) => break,
                Ok(_) | Err(RecvTimeoutError::Timeout) => self.publish_busy(),
            }
        }
        self.publish_busy();
    }

    fn reserve(self: &Arc<Self>) -> Result<Reservation, String> {
        {
            let mut state = self.state();
            if state.reserved {
                return Err(BUSY.to_string());
            }
            state.reserved = true;
        }
        self.publish_busy();
        Ok(Reservation(Arc::clone(self)))
    }

    fn start(self: &Arc<Self>, request: &RunRequest) -> Result<String, String> {
        let command = request.command.as_str();
        let engine = engine_for_repo(&request.repo)?;
        let session_folder = session_folder(&engine, &request.repo, &request.session_id)?;
        let change_folder = format!("cd {}", quoted(&session_folder)?);
        refuse_unplayable(&engine, command, &session_folder)?;

        let reservation = self.reserve()?;
        // Before the first look at the shell, so that no mark is missed.
        let chunks = self.terminal.watch()?;
        self.wait_for_first_prompt(&chunks)?;
        let status = self.terminal.status()?;
        if status.activity != ShellActivity::Idle {
            return Err(BUSY.to_string());
        }
        if !status.reports_commands {
            if status.has_typed_text {
                return Err("Something is already typed in the terminal".to_string());
            }
            // The integration switches this off in zsh. Elsewhere the shell
            // could run something else than what the user saw.
            if command.contains('!') {
                return Err(
                    "This shell may replace the ! with an earlier command, so copy it instead"
                        .to_string(),
                );
            }
        }
        // Also from a folder inside it: a command is written for the session's
        // folder and must not depend on where the terminal happens to be.
        let is_there = status
            .folder
            .and_then(|folder| folder.canonicalize().ok())
            .is_some_and(|folder| folder == session_folder);
        let (change_folder, line) = if is_there {
            (None, command.to_string())
        } else if is_one_and_list(command) {
            (None, format!("{change_folder} && {command}"))
        } else {
            (Some(change_folder), command.to_string())
        };

        let run = ChatCommandRun {
            run_id: create_id("run"),
            task_id: request.task_id.clone(),
            command: command.to_string(),
            folder: session_folder.to_string_lossy().to_string(),
            state: ChatCommandState::Running,
            exit_code: None,
            started_at_ms: now_millis(),
            ended_at_ms: None,
            output: String::new(),
            files_changed: false,
        };
        engine
            .session_store
            .append_chat_command_run(&request.session_id, &run, &engine.scanner)
            .map_err(|error| error.to_string())?;

        let run_id = run.run_id.clone();
        let session_id = request.session_id.clone();
        thread::spawn(move || {
            let runs = Arc::clone(&reservation.0);
            let before = capture(&engine, &session_folder);
            let outcome = if status.reports_commands {
                runs.run_watched(
                    &chunks,
                    change_folder.as_deref(),
                    &line,
                    &run.run_id,
                    engine.scanner.clone(),
                )
            } else {
                runs.run_unseen(change_folder.as_deref(), &session_folder, &line)
            };
            let seen_end = outcome.state != ChatCommandState::Unknown;
            let ended_at_ms = seen_end.then(now_millis);
            let files_changed = seen_end
                && before.is_some_and(|before| {
                    !STOPPING.load(Ordering::Relaxed)
                        && capture(&engine, &session_folder)
                            .is_some_and(|after| !before.changed_since(&after).is_empty())
                });
            let typed = outcome.typed;
            let run = ChatCommandRun {
                state: outcome.state,
                exit_code: outcome.exit_code,
                output: outcome.output,
                ended_at_ms,
                files_changed,
                ..run
            };
            // Fails for a session deleted meanwhile, which keeps nothing.
            if let Err(error) =
                engine
                    .session_store
                    .append_chat_command_run(&session_id, &run, &engine.scanner)
            {
                eprintln!("The end of a command was not stored: {error}");
            }
            let run = stored_run(&run, &engine.scanner);
            if typed {
                record_in_audit_log(&engine, &session_id, &run);
            }
            record_setup_terminal_run(&engine, &session_id, &run);
            (runs.events)(RunEvent::Ended { run });
            drop(reservation);
        });
        Ok(run_id)
    }

    /// A shell reports its folder right after its first prompt's end mark, so
    /// one without a folder has not come that far.
    fn wait_for_first_prompt(&self, chunks: &Receiver<ShellChunk>) -> Result<(), String> {
        let status = self.terminal.status()?;
        if !status.reports_commands || status.folder.is_some() {
            return Ok(());
        }
        let deadline = Instant::now() + self.limits.first_prompt;
        loop {
            match chunks.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(ShellChunk::Mark(ShellMark::Folder(_))) => break,
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {
                    return Err("The terminal is not ready. Open it to see why".to_string());
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("The terminal has ended".to_string());
                }
            }
        }
        self.wait_for_line_editor(chunks);
        Ok(())
    }

    fn wait_for_line_editor(&self, chunks: &Receiver<ShellChunk>) {
        let deadline = Instant::now() + self.limits.line_editor;
        let mut seen = Vec::new();
        while let Ok(chunk) =
            chunks.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            if let ShellChunk::Text(text) = chunk {
                seen.extend(text);
                if seen
                    .windows(LINE_EDITOR_READY.len())
                    .any(|window| window == LINE_EDITOR_READY)
                {
                    return;
                }
            }
        }
    }

    /// Types one line, unless the user was faster.
    fn type_line(&self, chunks: Option<&Receiver<ShellChunk>>, line: &str) -> Result<(), Outcome> {
        // What came before belongs to somebody else's command.
        let push = match chunks {
            Some(chunks) => {
                chunks.try_iter().for_each(drop);
                PUSH_INPUT
            }
            None => "",
        };
        let stopped = |reason| Outcome::not_run(ChatCommandState::Stopped, reason);
        let Ok(status) = self.terminal.status() else {
            return Err(stopped("The terminal was closed before the command ran."));
        };
        if status.activity != ShellActivity::Idle
            || (!status.reports_commands && status.has_typed_text)
        {
            return Err(stopped(
                "The terminal was used before the command could run.",
            ));
        }
        self.terminal
            .write(format!("{push}{line}\r").as_bytes())
            .map_err(|error| Outcome::not_run(ChatCommandState::Stopped, &error))
    }

    fn run_watched(
        &self,
        chunks: &Receiver<ShellChunk>,
        change_folder: Option<&str>,
        line: &str,
        run_id: &str,
        scanner: SecretScanner,
    ) -> Outcome {
        if let Some(change_folder) = change_folder {
            if let Err(outcome) = self.type_line(Some(chunks), change_folder) {
                return outcome;
            }
            let mut tail = OutputTail::default();
            match self.follow(chunks, |text, _| {
                if let Some(text) = text {
                    tail.push(text);
                }
                None
            }) {
                End::Code(0) => self.wait_for_line_editor(chunks),
                end => return self.outcome(end, tail.text(), false),
            }
        }
        if let Err(outcome) = self.type_line(Some(chunks), line) {
            return outcome;
        }
        let mut live = LiveOutput::new(scanner, self.limits.live);
        let end = self.follow(chunks, |text, now| {
            if let Some(text) = text {
                live.push(text, now);
            }
            if let Some(text) = live.due(now) {
                (self.events)(RunEvent::Output {
                    run_id: run_id.to_string(),
                    text,
                });
            }
            live.next_look()
        });
        self.outcome(end, live.tail.text(), true)
    }

    /// Waits for the command that was just typed. `look` gets its output, and
    /// says how soon it wants to be asked again without any.
    fn follow(
        &self,
        chunks: &Receiver<ShellChunk>,
        mut look: impl FnMut(Option<&[u8]>, Instant) -> Option<Duration>,
    ) -> End {
        /// Any long time. The next chunk ends the wait.
        const NO_LIMIT: Duration = Duration::from_secs(60 * 60);
        let mut started = false;
        let mut prompt = None;
        let mut deadline = Instant::now() + self.limits.start;
        let mut next_look = None;
        loop {
            let wait = if started {
                next_look.unwrap_or(NO_LIMIT)
            } else {
                deadline.saturating_duration_since(Instant::now())
            };
            let mut output = None;
            match chunks.recv_timeout(wait) {
                Ok(ShellChunk::Text(text)) => output = started.then_some(text),
                Ok(ShellChunk::Mark(ShellMark::CommandStarted)) => started = true,
                Ok(ShellChunk::Mark(ShellMark::CommandEnded { exit_code })) => {
                    if started {
                        return End::Code(exit_code);
                    }
                    // Not this command's end: the user's own ended just
                    // before, or the shell gave up on this one.
                    prompt = Some(exit_code);
                    deadline = Instant::now() + self.limits.start_after_prompt;
                }
                Ok(ShellChunk::Mark(ShellMark::Folder(_) | ShellMark::CommandText { .. })) => {}
                Err(RecvTimeoutError::Disconnected) => return End::Gone,
                Err(RecvTimeoutError::Timeout) if !started => {
                    return prompt.map_or(End::Incomplete, End::NotAccepted);
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            if started {
                next_look = look(output.as_deref(), Instant::now());
            }
        }
    }

    fn outcome(&self, end: End, output: String, typed: bool) -> Outcome {
        const INTERRUPTED: i32 = 128 + libc::SIGINT;
        let by_code = |exit_code| {
            let interrupted = self
                .terminal
                .status()
                .is_ok_and(|status| status.interrupted);
            match exit_code {
                0 => (ChatCommandState::Passed, Some(0)),
                INTERRUPTED => (ChatCommandState::Stopped, None),
                _ if interrupted => (ChatCommandState::Stopped, None),
                _ => (ChatCommandState::Failed, Some(exit_code)),
            }
        };
        let ((state, exit_code), output) = match end {
            End::Code(exit_code) => (by_code(exit_code), output),
            End::Gone => ((ChatCommandState::Stopped, None), output),
            End::NotAccepted(exit_code) => {
                let result = match by_code(exit_code) {
                    (ChatCommandState::Passed, _) => (ChatCommandState::Stopped, None),
                    result => result,
                };
                let reason = "The shell did not accept this command.";
                (result, reason.to_string())
            }
            End::Incomplete => {
                // Takes back what is typed, or the user's next line joins it.
                let _ = self.terminal.write(b"\x03");
                let reason = "The shell waited for more input: the command is not complete.";
                ((ChatCommandState::Failed, None), reason.to_string())
            }
        };
        Outcome {
            state,
            exit_code,
            output,
            typed,
        }
    }

    /// For a shell that does not report: its folder is the only thing Damaian
    /// can see.
    fn run_unseen(&self, change_folder: Option<&str>, folder: &Path, command: &str) -> Outcome {
        if let Some(change_folder) = change_folder {
            if let Err(outcome) = self.type_line(None, change_folder) {
                return outcome;
            }
            let deadline = Instant::now() + self.limits.folder_change;
            while !self.terminal.status().is_ok_and(|status| {
                status.activity == ShellActivity::Idle
                    && status
                        .folder
                        .and_then(|now| now.canonicalize().ok())
                        .is_some_and(|now| now == folder)
            }) {
                if Instant::now() >= deadline {
                    return Outcome::not_run(
                        ChatCommandState::Failed,
                        "The terminal could not change to the project's folder.",
                    );
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
        if let Err(outcome) = self.type_line(None, command) {
            return outcome;
        }
        thread::sleep(self.limits.unseen_start);
        Outcome {
            state: ChatCommandState::Unknown,
            exit_code: None,
            output: String::new(),
            typed: true,
        }
    }
}

/// The last lines of a running command, as the page may see them.
struct LiveOutput {
    tail: OutputTail,
    scanner: SecretScanner,
    interval: Duration,
    /// Output came that the page has not seen in full.
    pending: bool,
    last_output: Option<Instant>,
    last_shown: Option<Instant>,
    shown: String,
}

impl LiveOutput {
    fn new(scanner: SecretScanner, interval: Duration) -> Self {
        Self {
            tail: OutputTail::default(),
            scanner,
            interval,
            pending: false,
            last_output: None,
            last_shown: None,
            shown: String::new(),
        }
    }

    fn push(&mut self, output: &[u8], now: Instant) {
        self.tail.push(output);
        self.pending = true;
        self.last_output = Some(now);
    }

    fn next_look(&self) -> Option<Duration> {
        self.pending.then_some(self.interval / 2)
    }

    /// The text to show now, if there is a new one and it is time.
    fn due(&mut self, now: Instant) -> Option<String> {
        let elapsed = |since: Option<Instant>| {
            since.is_none_or(|since| now.duration_since(since) >= self.interval)
        };
        if !self.pending || !elapsed(self.last_shown) {
            return None;
        }
        let complete = elapsed(self.last_output);
        let text = self.tail.text();
        let mut text = without_open_private_key(&text);
        if !complete {
            // The last word may be the first half of a secret, which the
            // scanner does not recognise. It follows when no more comes.
            text = &text[..text.rfind(char::is_whitespace).map_or(0, |end| end + 1)];
        }
        self.pending = !complete;
        let text = last_lines(&self.scanner.redact(text).text);
        if text == self.shown {
            return None;
        }
        self.last_shown = Some(now);
        self.shown.clone_from(&text);
        Some(text)
    }
}

/// `text` up to a private key that has no end yet. The scanner knows a key only
/// by its last line.
fn without_open_private_key(text: &str) -> &str {
    let Some(start) = text.rfind("-----BEGIN ") else {
        return text;
    };
    let key = &text[start..];
    let is_private = key.lines().next().is_some_and(|line| {
        // A header that is itself cut off could still become one.
        line.contains("PRIVATE KEY") || !key.contains('\n')
    });
    if is_private && !key.contains("-----END ") {
        &text[..start]
    } else {
        text
    }
}

fn last_lines(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let text = lines[lines.len().saturating_sub(LIVE_LINES)..].join("\n");
    let excess = text.chars().count().saturating_sub(LIVE_CHARS);
    text.chars().skip(excess).collect()
}

/// Where the session works: a worker's own checkout, or the project. The page
/// names the project, and it counts only when the session belongs to it.
fn session_folder(
    engine: &WorkspaceEngine,
    repo: &str,
    session_id: &str,
) -> Result<PathBuf, String> {
    session_in_repository(engine, repo, session_id)?;
    let worker = engine
        .session_store
        .worker_record(session_id)
        .map_err(|error| error.to_string())?;
    match worker {
        Some(worker) => validate_working_folder(&worker.worktree_path.to_string_lossy()),
        None => validate_working_folder(repo),
    }
}

/// Whether `cd … && command` runs nothing of `command` when the `cd` fails. In
/// `cd … && a; b` and `cd … && a || b`, `b` would still run, in the wrong
/// folder. Looks at characters only, so a quoted `;` also counts.
fn is_one_and_list(command: &str) -> bool {
    let rest = command
        .replace("&&", "")
        .replace(">&", "")
        .replace("&>", "");
    !rest.contains([';', '&']) && !rest.contains("||")
}

fn refuse_unplayable(engine: &WorkspaceEngine, command: &str, folder: &Path) -> Result<(), String> {
    match playable(&engine.command_policy, &engine.scanner, command, folder) {
        Playable::Yes => Ok(()),
        Playable::No { reason } => {
            Err(reason.unwrap_or_else(|| "This text cannot be run as one command".to_string()))
        }
    }
}

/// `folder` as one word of a shell command.
fn quoted(folder: &Path) -> Result<String, String> {
    folder
        .to_str()
        .filter(|folder| !folder.chars().any(char::is_control))
        .map(|folder| format!("'{}'", folder.replace('\'', r"'\''")))
        .ok_or_else(|| "The project's folder has a name that cannot be typed".to_string())
}

fn capture(engine: &WorkspaceEngine, folder: &Path) -> Option<RepositoryState> {
    RepositoryState::capture(folder, Some(&engine.config.data_dir))
}

/// Spec 122 requirement 28: an offered setup check run from the conversation
/// keeps its duration and result for later checks. A run during which files
/// changed says nothing about the new code, so it records nothing.
fn record_setup_terminal_run(engine: &WorkspaceEngine, session_id: &str, run: &ChatCommandRun) {
    use workspace_engine::{ChatCommandState, SetupPart};
    if run.files_changed
        || !matches!(
            run.state,
            ChatCommandState::Passed | ChatCommandState::Failed
        )
    {
        return;
    }
    let Some(ended) = run.ended_at_ms else {
        return;
    };
    let store = SetupStore::new(&engine.config.data_dir, engine.scanner.clone());
    let Ok(setups) = engine.session_store.setups_in_force(session_id, &store) else {
        return;
    };
    let known = setups.iter().find_map(|setup| {
        setup.commands.iter().find(|command| {
            command.part == SetupPart::Check
                && runnable_command(&command.directory, &command.command) == run.command
        })
    });
    let Some(command) = known else {
        return;
    };
    let check =
        workspace_engine::CheckId::new(command.directory.as_str(), command.command.as_str());
    let passed = run.state == ChatCommandState::Passed;
    let took = ended.saturating_sub(run.started_at_ms);
    let limit_ms = u128::try_from(engine.config.quick_check_secs)
        .unwrap_or(u128::MAX)
        .saturating_mul(1_000);
    // A full run that failed at once, for example because its containers are
    // stopped, does not show that the suite is quick.
    let full_ms = (passed || took > limit_ms).then(|| u64::try_from(took).unwrap_or(u64::MAX));
    if let Err(error) = record_setup_run(
        &store,
        &engine.session_store,
        session_id,
        &check,
        passed,
        full_ms,
    ) {
        eprintln!("The result of a setup check run in the terminal was not stored: {error}");
    }
}

/// `run` as it was stored, so without secrets.
fn record_in_audit_log(engine: &WorkspaceEngine, session_id: &str, run: &ChatCommandRun) {
    const SUMMARY_CHARS: usize = 2_000;
    let folder = Path::new(&run.folder);
    let risk = engine
        .command_policy
        .classify_at(&run.command, folder, folder)
        .risk;
    let termination = match run.state {
        ChatCommandState::Passed | ChatCommandState::Failed => "exited",
        ChatCommandState::Stopped => "cancelled",
        ChatCommandState::Running | ChatCommandState::Unknown => "unknown",
    };
    let excess = run.output.chars().count().saturating_sub(SUMMARY_CHARS);
    let recorded = engine.audit_log.record(
        "command_executed",
        &[
            ("actor", "desktop_user".to_string()),
            ("sessionId", session_id.to_string()),
            ("taskId", run.task_id.clone()),
            ("runId", run.run_id.clone()),
            ("command", run.command.clone()),
            ("workingDirectory", run.folder.clone()),
            ("risk", risk.as_str().to_string()),
            ("approvedBy", "desktop_user".to_string()),
            ("exitCode", run.exit_code.unwrap_or(-1).to_string()),
            ("termination", termination.to_string()),
            ("purpose", "chat_block".to_string()),
            ("stdoutSummary", run.output.chars().skip(excess).collect()),
        ],
    );
    if let Err(error) = recorded {
        eprintln!("A command the user ran is not in the audit log: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{isolated_data_dir, temp_shell_repo};
    use std::fs;
    use std::sync::mpsc::{Sender, channel};
    use std::time::Instant;
    use workspace_engine::repository_id_for_root;

    const KEY: &str = "sk-abcdefghijklmnopqrstuvwx1234";
    const PUSH: &str = PUSH_INPUT;
    const EDITOR: &str = "$ \x1b[?2004h";
    const LIMITS: Limits = Limits {
        first_prompt: Duration::from_millis(300),
        line_editor: Duration::from_millis(100),
        start: Duration::from_millis(400),
        start_after_prompt: Duration::from_millis(200),
        live: Duration::from_millis(50),
        folder_change: Duration::from_millis(400),
        unseen_start: Duration::from_millis(20),
    };

    type Script = Box<dyn Fn(&str) -> Vec<ShellChunk> + Send + Sync>;

    /// A shell that answers each line typed into it as its script says.
    struct FakeShell {
        status: Mutex<TerminalStatus>,
        watchers: Mutex<Option<Vec<Sender<ShellChunk>>>>,
        typed: Mutex<Vec<String>>,
        script: Script,
    }

    impl FakeShell {
        fn emit(&self, chunk: ShellChunk) {
            {
                let mut status = self.status.lock().unwrap();
                match &chunk {
                    ShellChunk::Mark(ShellMark::CommandStarted) => {
                        status.activity = ShellActivity::Running;
                    }
                    ShellChunk::Mark(ShellMark::CommandEnded { .. }) => {
                        status.activity = ShellActivity::Idle;
                    }
                    ShellChunk::Mark(ShellMark::Folder(folder)) => {
                        status.folder = Some(folder.clone());
                    }
                    ShellChunk::Mark(ShellMark::CommandText { .. }) => {}
                    ShellChunk::Text(_) => {}
                }
            }
            if let Some(watchers) = &mut *self.watchers.lock().unwrap() {
                watchers.retain(|watcher| watcher.send(chunk.clone()).is_ok());
            }
        }

        fn emit_all(&self, chunks: Vec<ShellChunk>) {
            for chunk in chunks {
                self.emit(chunk);
            }
        }

        fn close(&self) {
            *self.watchers.lock().unwrap() = None;
        }

        fn typed(&self) -> Vec<String> {
            self.typed.lock().unwrap().clone()
        }
    }

    impl RunTerminal for FakeShell {
        fn status(&self) -> Result<TerminalStatus, String> {
            Ok(self.status.lock().unwrap().clone())
        }

        fn watch(&self) -> Result<Receiver<ShellChunk>, String> {
            let (sender, receiver) = channel();
            if let Some(watchers) = &mut *self.watchers.lock().unwrap() {
                watchers.push(sender);
            }
            Ok(receiver)
        }

        fn write(&self, data: &[u8]) -> Result<(), String> {
            let text = String::from_utf8(data.to_vec()).unwrap();
            self.typed.lock().unwrap().push(text.clone());
            let line = text.trim_start_matches(PUSH).trim_end_matches('\r');
            self.emit_all((self.script)(line));
            Ok(())
        }
    }

    fn text(value: &str) -> ShellChunk {
        ShellChunk::Text(value.as_bytes().to_vec())
    }

    fn started() -> ShellChunk {
        ShellChunk::Mark(ShellMark::CommandStarted)
    }

    fn ended(exit_code: i32) -> ShellChunk {
        ShellChunk::Mark(ShellMark::CommandEnded { exit_code })
    }

    fn folder(path: &Path) -> ShellChunk {
        ShellChunk::Mark(ShellMark::Folder(path.to_path_buf()))
    }

    /// One command from its echo to the next prompt.
    fn whole(output: &str, exit_code: i32, at: &Path) -> Vec<ShellChunk> {
        vec![
            text("$ typed\r\n"),
            started(),
            text(output),
            ended(exit_code),
            folder(at),
            text(EDITOR),
        ]
    }

    struct Fixture {
        repo: PathBuf,
        session: String,
        shell: Arc<FakeShell>,
        runs: Arc<TerminalRuns>,
        events: Receiver<RunEvent>,
    }

    impl Fixture {
        /// A session, and an idle shell in its folder.
        fn new(
            name: &str,
            script: impl Fn(&str) -> Vec<ShellChunk> + Send + Sync + 'static,
        ) -> Self {
            let repo = temp_shell_repo(name).canonicalize().unwrap();
            Self::in_folder(repo, script)
        }

        fn in_folder(
            repo: PathBuf,
            script: impl Fn(&str) -> Vec<ShellChunk> + Send + Sync + 'static,
        ) -> Self {
            isolated_data_dir();
            let engine = crate::config_api::engine_for_repo(&repo.to_string_lossy()).unwrap();
            let session = engine
                .session_store
                .create_session(&repository_id_for_root(&repo), "runs")
                .unwrap()
                .id;
            let shell = Arc::new(FakeShell {
                status: Mutex::new(TerminalStatus {
                    reports_commands: true,
                    activity: ShellActivity::Idle,
                    folder: Some(repo.clone()),
                    has_typed_text: false,
                    interrupted: false,
                }),
                watchers: Mutex::new(Some(Vec::new())),
                typed: Mutex::new(Vec::new()),
                script: Box::new(script),
            });
            let (sender, events) = channel();
            let sender = Mutex::new(sender);
            let runs = TerminalRuns::new(
                Arc::clone(&shell) as Arc<dyn RunTerminal>,
                Arc::new(move |event| {
                    let _ = sender.lock().unwrap().send(event);
                }),
                LIMITS,
            );
            Self {
                repo,
                session,
                shell,
                runs,
                events,
            }
        }

        fn set(&self, change: impl FnOnce(&mut TerminalStatus)) {
            change(&mut self.shell.status.lock().unwrap());
        }

        fn start(&self, command: &str) -> Result<String, String> {
            self.runs.start(&RunRequest {
                session_id: self.session.clone(),
                task_id: "task-1".to_string(),
                repo: self.repo.to_string_lossy().to_string(),
                command: command.to_string(),
            })
        }

        /// The end of the run, and the live texts before it.
        fn until_end(&self) -> (ChatCommandRun, Vec<String>) {
            let mut texts = Vec::new();
            loop {
                match self
                    .events
                    .recv_timeout(Duration::from_secs(20))
                    .expect("the run ends")
                {
                    RunEvent::Ended { run } => return (run, texts),
                    RunEvent::Output { text, .. } => texts.push(text),
                    RunEvent::Busy { .. } => {}
                }
            }
        }

        fn run(&self, command: &str) -> ChatCommandRun {
            let id = self.start(command).expect("the run starts");
            let (run, _) = self.until_end();
            assert_eq!(run.run_id, id);
            assert_eq!(self.stored(), vec![run.clone()], "stored as it was shown");
            run
        }

        fn stored(&self) -> Vec<ChatCommandRun> {
            crate::config_api::engine_for_repo(&self.repo.to_string_lossy())
                .unwrap()
                .session_store
                .read_chat_command_runs(&self.session)
                .unwrap()
        }

        fn assert_refused(&self, command: &str, message: &str) {
            let error = self.start(command).expect_err("the start is refused");
            assert!(error.contains(message), "{error}");
            assert!(self.shell.typed().is_empty(), "{:?}", self.shell.typed());
            assert!(self.stored().is_empty());
        }

        /// Waits for a line to be typed.
        fn wait_for_typed(&self, count: usize) {
            let deadline = Instant::now() + Duration::from_secs(20);
            while self.shell.typed().len() < count {
                assert!(Instant::now() < deadline, "{:?}", self.shell.typed());
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    fn git(repo: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    #[test]
    fn a_run_that_ends_with_zero_passed_and_keeps_its_output() {
        let fixture = Fixture::new("run-passed", |_| whole("hi\r\n", 0, Path::new("/x")));
        let run = fixture.run("echo hi");
        assert_eq!(run.state, ChatCommandState::Passed);
        assert_eq!(run.exit_code, Some(0));
        assert_eq!(run.output, "hi\n");
        assert_eq!(run.command, "echo hi");
        assert_eq!(run.task_id, "task-1");
        assert_eq!(run.folder, fixture.repo.to_string_lossy());
        assert!(run.ended_at_ms.unwrap() >= run.started_at_ms);
        assert_eq!(fixture.shell.typed(), [format!("{PUSH}echo hi\r")]);
    }

    #[test]
    fn a_run_that_ends_with_three_failed() {
        let fixture = Fixture::new("run-failed", |_| whole("no\r\n", 3, Path::new("/x")));
        let run = fixture.run("make test");
        assert_eq!(run.state, ChatCommandState::Failed);
        assert_eq!(run.exit_code, Some(3));
        assert_eq!(run.output, "no\n");
    }

    #[test]
    fn a_run_is_stored_as_running_until_the_shell_is_gone() {
        let fixture = Fixture::new("run-gone", |_| vec![started(), text("half\r\n")]);
        let id = fixture.start("make test").unwrap();
        fixture.wait_for_typed(1);
        let stored = fixture.stored();
        assert_eq!(stored[0].run_id, id);
        assert_eq!(stored[0].state, ChatCommandState::Running);

        fixture.shell.close();
        let (run, _) = fixture.until_end();
        assert_eq!(run.state, ChatCommandState::Stopped);
        assert_eq!(run.exit_code, None);
        assert_eq!(run.output, "half\n");
        assert_eq!(fixture.stored(), [run]);
    }

    /// Ctrl-C in the terminal. Many programs then end with a code of their own.
    #[test]
    fn a_run_the_user_interrupts_is_stopped_not_failed() {
        for (exit_code, interrupted, state) in [
            (130, false, ChatCommandState::Stopped),
            (2, true, ChatCommandState::Stopped),
            (0, true, ChatCommandState::Passed),
        ] {
            let fixture = Fixture::new("run-interrupted", |_| vec![started()]);
            fixture.start("make test").unwrap();
            fixture.wait_for_typed(1);
            fixture.set(|status| status.interrupted = interrupted);
            fixture.shell.emit(ended(exit_code));
            assert_eq!(fixture.until_end().0.state, state, "{exit_code}");
        }
    }

    #[test]
    fn a_second_start_while_the_first_is_pending_is_refused() {
        let fixture = Fixture::new("run-second", |_| Vec::new());
        fixture.start("make one").unwrap();
        // The first is not visible in the shell yet.
        assert_eq!(fixture.start("make two").unwrap_err(), BUSY);
        fixture.wait_for_typed(1);
        fixture.shell.emit_all(whole("", 0, &fixture.repo));
        assert_eq!(fixture.until_end().0.command, "make one");
        assert_eq!(fixture.shell.typed(), [format!("{PUSH}make one\r")]);
    }

    #[test]
    fn a_start_while_the_user_runs_something_is_refused() {
        let fixture = Fixture::new("run-busy", |_| Vec::new());
        fixture.shell.emit(started());
        fixture.assert_refused("make test", BUSY);
    }

    #[test]
    fn a_start_before_the_first_prompt_waits_for_it() {
        let fixture = Fixture::new("run-early", |_| whole("", 0, Path::new("/x")));
        fixture.set(|status| {
            status.activity = ShellActivity::Starting;
            status.folder = None;
        });
        let shell = Arc::clone(&fixture.shell);
        let repo = fixture.repo.clone();
        let prompt = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            assert!(shell.typed().is_empty(), "typed before the prompt");
            shell.emit_all(vec![ended(0), folder(&repo), text(EDITOR)]);
        });
        assert_eq!(fixture.run("true").state, ChatCommandState::Passed);
        prompt.join().unwrap();
        assert_eq!(fixture.shell.typed().len(), 1, "no folder change");
    }

    #[test]
    fn a_shell_that_never_shows_a_prompt_is_not_waited_for_longer_than_the_limit() {
        let fixture = Fixture::new("run-no-prompt", |_| Vec::new());
        fixture.set(|status| {
            status.activity = ShellActivity::Starting;
            status.folder = None;
        });
        let begin = Instant::now();
        fixture.assert_refused("make test", "not ready");
        assert!(begin.elapsed() >= LIMITS.first_prompt);
        assert_eq!(limits_in_the_app().first_prompt, Duration::from_secs(10));
        // And the terminal is free again for a later try.
        fixture.set(|status| {
            status.activity = ShellActivity::Idle;
            status.folder = Some(fixture.repo.clone());
        });
        assert!(fixture.start("true").is_ok());
    }

    #[test]
    fn a_terminal_elsewhere_changes_to_the_sessions_folder_first() {
        let repo = temp_shell_repo("run it's here").canonicalize().unwrap();
        let there = repo.clone();
        let fixture = Fixture::in_folder(repo.clone(), move |_| whole("", 0, &there));
        fixture.set(|status| status.folder = Some(PathBuf::from("/usr")));
        let run = fixture.run("git push");
        assert_eq!(run.state, ChatCommandState::Passed);
        assert_eq!(run.folder, repo.to_string_lossy());
        let quoted = repo.to_string_lossy().replace('\'', r"'\''");
        assert_eq!(run.command, "git push", "stored as the user saw it");
        assert_eq!(
            fixture.shell.typed(),
            [format!("{PUSH}cd '{quoted}' && git push\r")]
        );
    }

    #[test]
    fn a_failed_folder_change_ends_the_run_without_the_command() {
        let fixture = Fixture::new("run-cd-fails", |_| {
            whole("cd: permission denied\r\n", 1, Path::new("/usr"))
        });
        fixture.set(|status| status.folder = Some(PathBuf::from("/usr")));
        let run = fixture.run("make clean; rm out");
        assert_eq!(run.state, ChatCommandState::Failed);
        assert_eq!(run.output, "cd: permission denied\n");
        assert_eq!(fixture.shell.typed().len(), 1);
    }

    #[test]
    fn a_terminal_in_a_folder_inside_the_sessions_changes_to_the_sessions_folder_too() {
        let fixture = Fixture::new("run-inside", |_| whole("", 0, Path::new("/x")));
        let inside = fixture.repo.join("src/deep");
        std::fs::create_dir_all(&inside).unwrap();
        fixture.set(|status| status.folder = Some(inside));
        assert_eq!(fixture.run("true").folder, fixture.repo.to_string_lossy());
        let cd = format!("cd '{}'", fixture.repo.display());
        assert_eq!(fixture.shell.typed(), [format!("{PUSH}{cd} && true\r")]);
    }

    #[test]
    fn a_command_joins_the_folder_change_only_when_all_of_it_needs_the_folder() {
        for command in [
            "git push",
            "git add . && git push",
            "make test 2>&1 | tail -5",
            "make &> log",
            "(cd backend && make test)",
        ] {
            assert!(is_one_and_list(command), "{command}");
        }
        for command in [
            "make clean; rm -rf out",
            "make test || make clean",
            "make serve &",
            "for i in 1 2; do echo $i; done",
        ] {
            assert!(!is_one_and_list(command), "{command}");
        }
    }

    #[test]
    fn a_run_uses_the_folder_of_its_own_session_only() {
        let fixture = Fixture::new("run-own", |_| Vec::new());
        let other = temp_shell_repo("run-other").canonicalize().unwrap();
        let request = RunRequest {
            session_id: fixture.session.clone(),
            task_id: String::new(),
            repo: other.to_string_lossy().to_string(),
            command: "git push".to_string(),
        };
        let error = fixture.runs.start(&request).unwrap_err();
        assert!(error.contains("another repository"), "{error}");
        assert!(fixture.shell.typed().is_empty());
    }

    #[test]
    fn a_worker_sessions_run_uses_the_workers_checkout() {
        let fixture = Fixture::new("run-worker", |_| whole("", 0, Path::new("/x")));
        let store = crate::config_api::engine_for_repo(&fixture.repo.to_string_lossy())
            .unwrap()
            .session_store;
        let checkout = fixture.repo.join("checkout");
        std::fs::create_dir_all(&checkout).unwrap();
        store
            .record_worker_spawned(
                &fixture.session,
                &workspace_engine::WorkerRecord {
                    parent_session_id: None,
                    parent_task_id: None,
                    inherited_protected_paths: Vec::new(),
                    source_repository: fixture.repo.clone(),
                    worktree_path: checkout.clone(),
                    branch: "work".to_string(),
                    base_commit: String::new(),
                    included_uncommitted: false,
                    git_commands: Vec::new(),
                },
            )
            .unwrap();
        assert_eq!(fixture.run("git push").folder, checkout.to_string_lossy());
        assert!(fixture.shell.typed()[0].contains("/checkout'"));
    }

    #[test]
    fn the_engine_decides_again_at_the_click() {
        let fixture = Fixture::new("run-policy", |_| Vec::new());
        fixture.assert_refused("git reset --hard", "Blocked");
        fixture.assert_refused(&format!("echo {KEY}"), "credential");
        fixture.assert_refused("git push\nrm -rf x", "cannot be run");
        // A command that needs approval may run: the click approves it.
        assert!(fixture.start("git push").is_ok());
    }

    /// The user's own command may end, or an empty line give a new prompt,
    /// just before this one starts.
    #[test]
    fn an_end_without_a_start_does_not_end_the_run() {
        let fixture = Fixture::new("run-stray-end", |_| vec![ended(1), text("old\r\n")]);
        fixture.start("make test").unwrap();
        fixture.wait_for_typed(1);
        fixture.shell.emit_all(whole("new\r\n", 0, &fixture.repo));
        fixture.shell.emit_all(whole("later\r\n", 5, &fixture.repo));
        let (run, _) = fixture.until_end();
        assert_eq!(run.state, ChatCommandState::Passed);
        assert_eq!(run.output, "new\n");
    }

    /// A text the shell cannot read, such as `for do`, only gives a new prompt.
    /// Waiting on would take the user's next command for this one.
    #[test]
    fn a_command_the_shell_refuses_ends_the_run_and_the_next_command_is_not_read() {
        let fixture = Fixture::new("run-refused", |_| vec![ended(1), text(EDITOR)]);
        let run = fixture.run("for do");
        assert_eq!(run.state, ChatCommandState::Failed);
        assert_eq!(run.output, "The shell did not accept this command.");
        fixture
            .shell
            .emit_all(whole("private\r\n", 0, &fixture.repo));
        assert_eq!(fixture.stored(), [run]);
    }

    #[test]
    fn a_command_that_is_not_complete_is_taken_back() {
        let fixture = Fixture::new("run-incomplete", |_| vec![text("quote> ")]);
        let run = fixture.run("echo 'open");
        assert_eq!(run.state, ChatCommandState::Failed);
        assert!(
            run.output.contains("waited for more input"),
            "{}",
            run.output
        );
        assert_eq!(
            fixture.shell.typed(),
            [format!("{PUSH}echo 'open\r"), "\x03".into()]
        );
    }

    #[test]
    fn a_shell_that_does_not_report_gets_the_command_only_when_it_is_free() {
        let fixture = Fixture::new("run-unseen", |_| Vec::new());
        fixture.set(|status| {
            status.reports_commands = false;
            status.has_typed_text = true;
        });
        fixture.assert_refused("make test", "typed");
        fixture.set(|status| {
            status.has_typed_text = false;
            status.activity = ShellActivity::Running;
        });
        fixture.assert_refused("make test", BUSY);
        fixture.set(|status| status.activity = ShellActivity::Idle);
        fixture.assert_refused("echo hi!!", "!");

        let run = fixture.run("make test");
        assert_eq!(run.state, ChatCommandState::Unknown);
        assert_eq!((run.exit_code, run.ended_at_ms), (None, None));
        assert_eq!(fixture.shell.typed(), ["make test\r"], "no push sequence");
    }

    #[test]
    fn a_shell_that_does_not_report_still_changes_folder_first() {
        let fixture = Fixture::new("run-unseen-cd", |_| Vec::new());
        fixture.set(|status| {
            status.reports_commands = false;
            status.folder = Some(PathBuf::from("/usr"));
        });
        fixture.start("make a; make b").unwrap();
        fixture.wait_for_typed(1);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(fixture.shell.typed().len(), 1, "typed before the change");
        fixture.set(|status| status.folder = Some(fixture.repo.clone()));
        assert_eq!(fixture.until_end().0.state, ChatCommandState::Unknown);
        assert_eq!(fixture.shell.typed().len(), 2);

        fixture.set(|status| status.folder = Some(PathBuf::from("/usr")));
        std::thread::sleep(LIMITS.unseen_start * 3);
        fixture.start("make a; make b").unwrap();
        assert_eq!(fixture.until_end().0.state, ChatCommandState::Failed);
        assert_eq!(fixture.shell.typed().len(), 3, "only the folder change");

        std::thread::sleep(LIMITS.unseen_start * 3);
        fixture.start("make test").unwrap();
        assert_eq!(fixture.until_end().0.state, ChatCommandState::Unknown);
        assert!(fixture.shell.typed()[3].ends_with("' && make test\r"));
    }

    #[test]
    fn a_run_says_when_files_changed_while_it_ran() {
        for (command, changed) in [("write", true), ("read", false)] {
            let repo = temp_shell_repo("run-files").canonicalize().unwrap();
            std::fs::write(repo.join("a.txt"), "one\n").unwrap();
            git(&repo, &["init", "-q"]);
            git(&repo, &["add", "."]);
            git(&repo, &["commit", "-qm", "one"]);
            // Changed before the run, so not by it.
            std::fs::write(repo.join("a.txt"), "two\n").unwrap();
            let there = repo.clone();
            let fixture = Fixture::in_folder(repo, move |line| {
                if line == "write" {
                    std::fs::write(there.join("a.txt"), "three\n").unwrap();
                }
                whole("", 0, &there)
            });
            assert_eq!(fixture.run(command).files_changed, changed, "{command}");
        }
    }

    #[test]
    fn a_run_outside_a_checkout_says_nothing_about_files() {
        let repo = temp_shell_repo("run-no-git").canonicalize().unwrap();
        let there = repo.clone();
        let fixture = Fixture::in_folder(repo, move |_| {
            std::fs::write(there.join("new.txt"), "new\n").unwrap();
            whole("", 0, &there)
        });
        assert!(!fixture.run("write").files_changed);
    }

    #[test]
    fn a_secret_reaches_neither_the_page_nor_the_audit_log() {
        let fixture = Fixture::new("run-secret", |_| vec![started()]);
        let id = fixture.start("deploy --now").unwrap();
        fixture.wait_for_typed(1);
        let (first, second) = KEY.split_at(12);
        fixture.shell.emit(text(&format!("key is {first}")));
        fixture.shell.emit(text(&format!("{second}\r\ndone\r\n")));
        std::thread::sleep(LIMITS.live * 4);
        fixture.shell.emit(ended(1));
        let (run, texts) = fixture.until_end();

        assert!(!texts.is_empty());
        for shown in texts.iter().chain([&run.output]) {
            assert!(!shown.contains(first), "{shown}");
        }
        assert!(run.output.contains("REDACTED"), "{}", run.output);
        let engine = crate::config_api::engine_for_repo(&fixture.repo.to_string_lossy()).unwrap();
        let event = engine
            .audit_log
            .read_events("command_executed")
            .into_iter()
            .find(|event| event.get("runId") == Some(&id))
            .expect("an audit entry");
        assert!(!format!("{event:?}").contains(first), "{event:?}");
    }

    #[test]
    fn half_a_secret_is_not_shown_while_the_rest_may_come() {
        let mut live = LiveOutput::new(SecretScanner::default(), LIMITS.live);
        let begin = Instant::now();
        let (first, second) = KEY.split_at(12);
        live.push(format!("key is {first}").as_bytes(), begin);
        assert_eq!(live.due(begin).as_deref(), Some("key is "));
        let later = begin + LIMITS.live;
        live.push(second.as_bytes(), later);
        assert_eq!(live.due(later), None);
        let shown = live.due(later + LIMITS.live).unwrap();
        assert!(shown.starts_with("key is [REDACTED"), "{shown}");
        assert_eq!(live.next_look(), None, "nothing left to show");
    }

    /// The scanner knows a private key only by its last line.
    #[test]
    fn a_private_key_is_held_back_until_it_can_be_recognised() {
        let fixture = Fixture::new("run-private-key", |_| vec![started()]);
        fixture.start("cat key").unwrap();
        fixture.wait_for_typed(1);
        fixture
            .shell
            .emit(text("before\r\n-----BEGIN PRIVATE KEY-----\r\nMIIabc\r\n"));
        std::thread::sleep(LIMITS.live * 4);
        fixture
            .shell
            .emit(text("MIIdef\r\n-----END PRIVATE KEY-----\r\nafter\r\n"));
        std::thread::sleep(LIMITS.live * 4);
        fixture.shell.emit(ended(0));
        let (_, texts) = fixture.until_end();
        assert_eq!(texts[0], "before");
        assert!(
            texts.iter().all(|shown| !shown.contains("MII")),
            "{texts:?}"
        );
        assert!(texts.last().unwrap().ends_with("after"), "{texts:?}");
    }

    #[test]
    fn a_run_ends_with_secrets_removed_even_when_its_session_is_gone() {
        let fixture = Fixture::new("run-deleted", |_| vec![started()]);
        fixture.start("deploy").unwrap();
        fixture.wait_for_typed(1);
        crate::config_api::engine_for_repo(&fixture.repo.to_string_lossy())
            .unwrap()
            .session_store
            .delete_session(&fixture.session)
            .unwrap();
        fixture.shell.emit(text(&format!("{KEY}\r\n")));
        fixture.shell.emit(ended(0));
        let (run, _) = fixture.until_end();
        assert_eq!(run.state, ChatCommandState::Passed);
        assert!(!run.output.contains(KEY));
    }

    #[test]
    fn the_live_output_is_the_last_ten_lines_and_not_sent_for_every_read() {
        let fixture = Fixture::new("run-live", |_| vec![started()]);
        fixture.start("make test").unwrap();
        fixture.wait_for_typed(1);
        let begin = Instant::now();
        for number in 1..=300 {
            fixture.shell.emit(text(&format!("line {number}\r\n")));
            std::thread::sleep(Duration::from_millis(1));
        }
        // An unfinished line, such as a question, is shown once it stays.
        fixture.shell.emit(text("Continue? [y/n]"));
        std::thread::sleep(LIMITS.live * 4);
        let allowed = begin.elapsed().as_millis() / LIMITS.live.as_millis() + 1;
        fixture.shell.emit(ended(0));
        let (_, texts) = fixture.until_end();
        assert!(
            texts.len() > 1 && texts.len() as u128 <= allowed,
            "{}",
            texts.len()
        );
        assert!(texts.iter().all(|shown| shown.lines().count() <= 10));
        let last = texts.last().unwrap();
        assert!(last.starts_with("line 292\n"), "{last}");
        assert!(last.ends_with("line 300\nContinue? [y/n]"), "{last}");
        assert_eq!(limits_in_the_app().live, Duration::from_millis(200));
    }

    #[test]
    fn a_run_is_in_the_audit_log_as_approved_by_the_user() {
        let fixture = Fixture::new("run-audit", |_| whole("no\r\n", 3, Path::new("/x")));
        let run = fixture.run("git push");
        let engine = crate::config_api::engine_for_repo(&fixture.repo.to_string_lossy()).unwrap();
        let events = engine.audit_log.read_events("command_executed");
        let events: Vec<_> = events
            .iter()
            .filter(|event| event.get("runId") == Some(&run.run_id))
            .collect();
        assert_eq!(events.len(), 1);
        for (field, value) in [
            ("purpose", "chat_block"),
            ("approvedBy", "desktop_user"),
            ("actor", "desktop_user"),
            ("command", "git push"),
            ("workingDirectory", &run.folder),
            ("exitCode", "3"),
            ("termination", "exited"),
            ("sessionId", &fixture.session),
            ("taskId", "task-1"),
        ] {
            assert_eq!(
                events[0].get(field).map(String::as_str),
                Some(value),
                "{field}"
            );
        }
    }

    #[test]
    fn the_page_is_told_when_the_terminal_becomes_busy_and_free() {
        let fixture = Fixture::new("run-busy-events", |_| Vec::new());
        let next_busy = || {
            loop {
                let event = fixture.events.recv_timeout(Duration::from_secs(20));
                if let RunEvent::Busy { busy } = event.unwrap() {
                    return busy;
                }
            }
        };
        assert!(!next_busy());
        assert!(!fixture.runs.has_command());
        // Something the user started.
        fixture.shell.emit(started());
        assert!(next_busy());
        assert!(fixture.runs.has_command());
        fixture.shell.emit(ended(0));
        assert!(!next_busy());

        fixture.start("make test").unwrap();
        assert!(next_busy());
        assert!(fixture.runs.has_command());
        fixture.wait_for_typed(1);
        fixture.shell.emit_all(whole("", 0, &fixture.repo));
        assert!(!next_busy(), "one change each, not one for each step");
        assert!(!fixture.runs.has_command());
        assert!(
            fixture.events.try_recv().is_err(),
            "the end comes before the terminal is free"
        );
    }

    /// Quitting asks about a command, not about a shell that is only slow.
    #[test]
    fn a_shell_without_a_prompt_is_busy_but_has_no_command() {
        let fixture = Fixture::new("run-starting", |_| Vec::new());
        fixture.set(|status| status.activity = ShellActivity::Starting);
        assert!(!fixture.runs.has_command());
    }

    #[test]
    fn a_folder_that_cannot_be_typed_is_refused() {
        assert_eq!(quoted(Path::new("/a b/it's")).unwrap(), r"'/a b/it'\''s'");
        assert!(quoted(Path::new("/a\rrm -rf x")).is_err());
        assert!(quoted(Path::new("/a\nb")).is_err());
    }

    #[test]
    fn a_setup_check_run_from_the_conversation_keeps_its_duration_only_without_changes() {
        use workspace_engine::{
            CheckId, CheckKind, CommandOrigin, ProjectSetup, SetupCommand, SetupPart,
        };

        let repo = temp_shell_repo("run-setup").canonicalize().unwrap();
        let data_dir = isolated_data_dir();
        let repository_id = repository_id_for_root(&repo);
        let store = SetupStore::new(data_dir, SecretScanner::new(Vec::new()));
        store
            .save(
                &repository_id,
                &ProjectSetup {
                    subproject: String::new(),
                    commands: vec![SetupCommand {
                        part: SetupPart::Check,
                        kind: Some(CheckKind::Tests),
                        command: "npm test".to_string(),
                        directory: String::new(),
                        covers: Vec::new(),
                        runs_in: workspace_engine::RunsIn::Mac,
                        sources: vec!["package.json".to_string()],
                        origin: CommandOrigin::Declared,
                    }],
                    ..ProjectSetup::default()
                },
            )
            .unwrap();
        let there = repo.clone();
        let fixture = Fixture::in_folder(repo, move |_| whole("", 0, &there));
        // A run with no file change records that the check passed and how long it took.
        fixture.run("npm test");
        let check = CheckId::new("", "npm test");
        let known = store.history(&repository_id, &check).unwrap();
        assert!(known.passed_once, "{known:?}");
        assert!(known.last_full_ms.is_some(), "{known:?}");

        // A run during which files changed counts for nothing.
        let repo = temp_shell_repo("run-setup-changed").canonicalize().unwrap();
        fs::write(repo.join("package.json"), "{}\n").unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "one"]);
        let there = repo.clone();
        let fixture = Fixture::in_folder(repo, move |_| {
            fs::write(there.join("a.txt"), "changed\n").unwrap();
            whole("", 0, &there)
        });
        let store = SetupStore::new(data_dir, SecretScanner::new(Vec::new()));
        store
            .save(
                &repository_id_for_root(&fixture.repo),
                &ProjectSetup {
                    subproject: String::new(),
                    commands: vec![SetupCommand {
                        part: SetupPart::Check,
                        kind: Some(CheckKind::Tests),
                        command: "npm test".to_string(),
                        directory: String::new(),
                        covers: Vec::new(),
                        runs_in: workspace_engine::RunsIn::Mac,
                        sources: Vec::new(),
                        origin: CommandOrigin::Declared,
                    }],
                    ..ProjectSetup::default()
                },
            )
            .unwrap();
        let run = fixture.run("npm test");
        assert!(run.files_changed, "{run:?}");
        assert_eq!(
            store
                .history(&repository_id_for_root(&fixture.repo), &check)
                .unwrap(),
            workspace_engine::CommandHistory::default()
        );
    }

    #[test]
    fn a_suite_longer_than_damaian_s_time_limit_is_recorded_as_passed_the_same_way() {
        let repo = temp_shell_repo("run-long-setup").canonicalize().unwrap();
        let data_dir = isolated_data_dir();
        let repository_id = repository_id_for_root(&repo);
        let store = SetupStore::new(data_dir, SecretScanner::new(Vec::new()));
        store
            .save(
                &repository_id,
                &workspace_engine::ProjectSetup {
                    subproject: String::new(),
                    commands: vec![workspace_engine::SetupCommand {
                        part: workspace_engine::SetupPart::Check,
                        kind: Some(workspace_engine::CheckKind::Tests),
                        command: "npm test".to_string(),
                        directory: String::new(),
                        covers: Vec::new(),
                        runs_in: workspace_engine::RunsIn::Mac,
                        sources: Vec::new(),
                        origin: workspace_engine::CommandOrigin::Declared,
                    }],
                    ..workspace_engine::ProjectSetup::default()
                },
            )
            .unwrap();
        let engine = crate::config_api::engine_for_repo(&repo.to_string_lossy()).unwrap();
        let session = engine
            .session_store
            .create_session(&repository_id, "long")
            .unwrap()
            .id;
        let run = ChatCommandRun {
            run_id: "run-long".to_string(),
            task_id: "task".to_string(),
            command: "npm test".to_string(),
            folder: repo.to_string_lossy().to_string(),
            state: ChatCommandState::Passed,
            exit_code: Some(0),
            started_at_ms: 1_000,
            ended_at_ms: Some(2_500),
            output: String::new(),
            files_changed: false,
        };
        record_setup_terminal_run(&engine, &session, &run);
        let known = store
            .history(
                &repository_id,
                &workspace_engine::CheckId::new("", "npm test"),
            )
            .unwrap();
        assert!(known.passed_once, "{known:?}");
        assert_eq!(known.last_full_ms, Some(1_500));
    }
}
