//! Real PTY-backed terminal sessions.
//!
//! Each session owns a login shell running on its own pseudo-terminal, so the
//! shell's own line editor drives history (up/down), reverse search (Ctrl+R)
//! and tab completion exactly as it would in a standalone terminal. Output is
//! streamed to the frontend over the existing SSE transport and keystrokes are
//! written back to the pty master.

use std::collections::HashMap;
use std::env;
use std::ffi::OsString;
use std::fs::{self, DirBuilder};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use workspace_engine::hash::now_millis;
use workspace_engine::{ProcessKind, ProcessRegistry, RegistrationHandle};

use crate::terminal_marks::{MarkReader, ShellChunk, ShellMark};
use crate::terminal_recent::{NoRecentCommands, RecentCommands, RecentLog};

/// Largest keystroke/output payload we will move in a single message. Guards
/// against a pathological client flooding the pty.
const MAX_INPUT_BYTES: usize = 1 << 20;

const ZSH_INTEGRATION: &str = include_str!("terminal_integration.zsh");
/// Hands the user's own `ZDOTDIR` to the integration, which removes it again.
const USER_ZDOTDIR: &str = "DAMAIAN_USER_ZDOTDIR";

struct PtySession {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    /// Output channel, taken by the streaming endpoint on first connect.
    receiver: Option<Receiver<Vec<u8>>>,
    /// Whether the shell was started with the integration that marks commands.
    reports_commands: bool,
    reports: Arc<Mutex<ShellReports>>,
    /// Removes this session's registry entry when the session is dropped.
    /// Declared last so it goes after the child has been killed.
    _registration: RegistrationHandle,
}

/// What the shell is doing, as far as its marks tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellActivity {
    /// Its first prompt is still to come.
    Starting,
    Idle,
    Running,
}

/// What a terminal is doing, for the caller that wants to type a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalStatus {
    pub reports_commands: bool,
    pub activity: ShellActivity,
    /// Where the shell is. `None` until it has said so.
    pub folder: Option<PathBuf>,
    /// Something was typed since the last Return.
    pub has_typed_text: bool,
    /// Ctrl-C was typed since the last Return.
    pub interrupted: bool,
}

/// What the output of a session has told so far, and what was typed into it.
/// Shared with its reader thread.
struct ShellReports {
    activity: ShellActivity,
    folder: Option<PathBuf>,
    has_typed_text: bool,
    interrupted: bool,
    /// `None` once the output has ended, so that nobody waits for more.
    watchers: Option<Vec<Sender<ShellChunk>>>,
    integration: Option<IntegrationFolder>,
    recent: RecentLog,
    /// The shell's output has ended, so its commands are gone.
    ended: bool,
}

impl ShellReports {
    fn record(&mut self, chunk: &ShellChunk) {
        match chunk {
            ShellChunk::Mark(ShellMark::CommandStarted) => {
                self.activity = ShellActivity::Running;
                self.recent
                    .command_started(self.folder.clone(), now_millis());
            }
            ShellChunk::Mark(ShellMark::CommandText { text, truncated }) => {
                self.recent.command_text(text, *truncated);
            }
            ShellChunk::Mark(ShellMark::Folder(folder)) => self.folder = Some(folder.clone()),
            ShellChunk::Mark(ShellMark::CommandEnded { exit_code }) => {
                self.activity = ShellActivity::Idle;
                // zsh has read its files by the first prompt. Removing the
                // folder now also covers quitting, which drops no session.
                self.integration = None;
                self.recent.command_ended(*exit_code, now_millis());
            }
            ShellChunk::Text(bytes) => self.recent.output(bytes),
        }
        if let Some(watchers) = &mut self.watchers {
            watchers.retain(|watcher| watcher.send(chunk.clone()).is_ok());
        }
    }

    fn record_input(&mut self, data: &[u8]) {
        for byte in data {
            match byte {
                b'\r' | b'\n' => {
                    self.has_typed_text = false;
                    self.interrupted = false;
                }
                // Ctrl-C also drops the line typed so far.
                0x03 => {
                    self.has_typed_text = false;
                    self.interrupted = true;
                }
                _ => self.has_typed_text = true,
            }
        }
    }
}

fn lock_reports(reports: &Mutex<ShellReports>) -> MutexGuard<'_, ShellReports> {
    reports
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The private folder that holds the integration as zsh's `.zshenv`.
struct IntegrationFolder(PathBuf);

impl IntegrationFolder {
    fn create(data_dir: &Path, id: &str, nonce: &str) -> io::Result<Self> {
        // Absolute, because the shell starts in another folder.
        let parent = std::path::absolute(data_dir)?.join("terminal");
        fs::create_dir_all(&parent)?;
        let path = parent.join(id);
        DirBuilder::new().mode(0o700).create(&path)?;
        let folder = Self(path);
        fs::write(
            folder.0.join(".zshenv"),
            ZSH_INTEGRATION.replace("@NONCE@", nonce),
        )?;
        Ok(folder)
    }
}

impl Drop for IntegrationFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sessions() -> &'static Mutex<HashMap<String, PtySession>> {
    static SESSIONS: OnceLock<Mutex<HashMap<String, PtySession>>> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn new_session_id() -> String {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).expect("secure random terminal id generation failed");
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn lock() -> MutexGuard<'static, HashMap<String, PtySession>> {
    sessions()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Spawn a login shell on a fresh pty in `cwd` and return its session id.
pub fn open(cwd: &Path, cols: u16, rows: u16, data_dir: &Path) -> Result<String, String> {
    open_with_environment(cwd, cols, rows, data_dir, &env::vars().collect())
}

/// [`open`] with the environment given, so that a test can start a shell with
/// a `HOME` of its own.
pub(crate) fn open_with_environment(
    cwd: &Path,
    cols: u16,
    rows: u16,
    data_dir: &Path,
    environment: &HashMap<String, String>,
) -> Result<String, String> {
    let size = PtySize {
        rows: rows.max(1),
        cols: cols.max(1),
        pixel_width: 0,
        pixel_height: 0,
    };
    let pair = native_pty_system()
        .openpty(size)
        .map_err(|error| format!("failed to open pty: {error}"))?;

    let shell = environment.get("SHELL").map_or("/bin/zsh", String::as_str);
    let mut cmd = CommandBuilder::new(shell);
    cmd.arg("-l");
    cmd.cwd(cwd);
    // Inherit the user's environment so PATH and friends are present, then
    // advertise a capable terminal so the shell emits colour/cursor sequences.
    for (key, value) in environment {
        cmd.env(key, value);
    }
    cmd.env("TERM", "xterm-256color");

    let id = new_session_id();
    let nonce = new_session_id();
    // A terminal that cannot report its commands is still a terminal, so a
    // failure to write the file only leaves the reporting out.
    let integration = is_zsh(shell)
        .then(|| IntegrationFolder::create(data_dir, &id, &nonce).ok())
        .flatten();
    if let Some(folder) = &integration {
        cmd.env_remove(USER_ZDOTDIR);
        if let Some(own) = environment.get("ZDOTDIR") {
            cmd.env(USER_ZDOTDIR, own);
        }
        cmd.env("ZDOTDIR", &folder.0);
    }

    let child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|error| format!("failed to start shell: {error}"))?;
    // Recorded before the session is usable, so a crash cannot leave a login
    // shell running that nothing knows about. No `process_group` call here:
    // `portable_pty` already puts the child in its own session via `setsid` so
    // it can own the terminal, which makes its group id its own pid.
    let registration = {
        let pid = child
            .process_id()
            .ok_or_else(|| "the pty shell reported no pid".to_string())?;
        let registry = ProcessRegistry::open(data_dir).map_err(|error| error.to_string())?;
        registry
            .register(ProcessKind::Terminal, "", pid)
            .map_err(|error| error.to_string())?
    };

    // Dropping the slave ensures the master sees EOF once the shell exits.
    drop(pair.slave);

    let reader = pair
        .master
        .try_clone_reader()
        .map_err(|error| format!("failed to read from pty: {error}"))?;
    let writer = pair
        .master
        .take_writer()
        .map_err(|error| format!("failed to write to pty: {error}"))?;

    let (sender, receiver) = channel::<Vec<u8>>();
    let reports_commands = integration.is_some();
    let reports = Arc::new(Mutex::new(ShellReports {
        activity: ShellActivity::Starting,
        folder: None,
        has_typed_text: false,
        interrupted: false,
        watchers: Some(Vec::new()),
        integration,
        recent: RecentLog::new(),
        ended: false,
    }));
    let marks = reports_commands.then(|| MarkReader::new(&nonce));
    spawn_reader(reader, sender, marks, Arc::clone(&reports));

    lock().insert(
        id.clone(),
        PtySession {
            master: pair.master,
            writer,
            child,
            receiver: Some(receiver),
            reports_commands,
            reports,
            _registration: registration,
        },
    );
    Ok(id)
}

fn is_zsh(shell: &str) -> bool {
    Path::new(shell)
        .file_name()
        .is_some_and(|name| name == "zsh")
}

fn spawn_reader(
    mut reader: Box<dyn Read + Send>,
    sender: Sender<Vec<u8>>,
    mut marks: Option<MarkReader>,
    reports: Arc<Mutex<ShellReports>>,
) {
    thread::spawn(move || {
        let mut buffer = [0_u8; 8192];
        // Records each chunk before the page gets it. False when the page is gone.
        let forward = |chunk: ShellChunk| {
            lock_reports(&reports).record(&chunk);
            match chunk {
                ShellChunk::Text(text) => sender.send(text).is_ok(),
                ShellChunk::Mark(_) => true,
            }
        };
        'output: while let Ok(count) = reader.read(&mut buffer) {
            if count == 0 {
                break;
            }
            let chunks = match &mut marks {
                Some(marks) => marks.push(&buffer[..count]),
                None => vec![ShellChunk::Text(buffer[..count].to_vec())],
            };
            for chunk in chunks {
                if !forward(chunk) {
                    break 'output;
                }
            }
        }
        let rest = marks.map(MarkReader::finish).unwrap_or_default();
        if !rest.is_empty() {
            forward(ShellChunk::Text(rest));
        }
        let mut reports = lock_reports(&reports);
        reports.ended = true;
        reports.recent.clear();
        reports.watchers = None;
        // Dropping `sender` closes the channel and unblocks the stream loop.
    });
}

/// Hand the output channel to the streaming endpoint. Only the first caller
/// for a given session succeeds.
pub fn take_output(id: &str) -> Result<Receiver<Vec<u8>>, String> {
    let mut guard = lock();
    let session = guard
        .get_mut(id)
        .ok_or_else(|| "terminal session not found".to_string())?;
    session
        .receiver
        .take()
        .ok_or_else(|| "terminal session is already being streamed".to_string())
}

/// Forward keystrokes to the shell.
pub fn write_input(id: &str, data: &[u8]) -> Result<(), String> {
    if data.len() > MAX_INPUT_BYTES {
        return Err("terminal input too large".to_string());
    }
    let mut guard = lock();
    let session = guard
        .get_mut(id)
        .ok_or_else(|| "terminal session not found".to_string())?;
    lock_reports(&session.reports).record_input(data);
    session
        .writer
        .write_all(data)
        .and_then(|_| session.writer.flush())
        .map_err(|error| format!("failed to write to terminal: {error}"))
}

/// Resize the pty when the xterm viewport changes.
pub fn resize(id: &str, cols: u16, rows: u16) -> Result<(), String> {
    let guard = lock();
    let session = guard
        .get(id)
        .ok_or_else(|| "terminal session not found".to_string())?;
    session
        .master
        .resize(PtySize {
            rows: rows.max(1),
            cols: cols.max(1),
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|error| format!("failed to resize terminal: {error}"))
}

/// The width and height of a session, in characters.
pub fn size(id: &str) -> Result<(u16, u16), String> {
    let guard = lock();
    let session = guard
        .get(id)
        .ok_or_else(|| "terminal session not found".to_string())?;
    let size = session
        .master
        .get_size()
        .map_err(|error| format!("failed to read the terminal's size: {error}"))?;
    Ok((size.cols, size.rows))
}

/// How long the programs of a stopped command get to end by themselves.
const STOP_GRACE: Duration = Duration::from_secs(2);

/// Kill the shell and the command that runs in it, drop the session and return
/// the shell's exit code (best effort). It can take as long as [`STOP_GRACE`].
pub fn close(id: &str) -> Option<i32> {
    let mut session = lock().remove(id)?;
    let shell = session.child.process_id();
    let command = session
        .master
        .process_group_leader()
        .filter(|leader| *leader > 1 && u32::try_from(*leader).ok() != shell);
    // The shell first, or a loop in it would start its next program.
    let _ = session.child.kill();
    let code = session
        .child
        .wait()
        .ok()
        .map(|status| status.exit_code() as i32);
    if let Some(command) = command {
        stop_group(command);
    }
    let mut reports = lock_reports(&session.reports);
    // Here and not with the reader thread, which runs on while a
    // background process keeps the terminal open.
    reports.integration = None;
    reports.ended = true;
    reports.recent.clear();
    reports.watchers = None;
    Some(code.unwrap_or(-1))
}

/// Ends a process group. The shell's own end has already sent it `SIGHUP`,
/// which a program may ignore.
fn stop_group(group: libc::pid_t) {
    let deadline = Instant::now() + STOP_GRACE;
    let mut signal = libc::SIGTERM;
    // SAFETY: `kill` takes two integers by value and touches no memory. It
    // fails once the group has no process left.
    while unsafe { libc::kill(-group, signal) } == 0 {
        if signal == libc::SIGKILL {
            return;
        }
        signal = if Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
            0
        } else {
            libc::SIGKILL
        };
    }
}

/// Whether a command runs in the terminal, or its first prompt is still to come.
pub fn is_busy(id: &str) -> Result<bool, String> {
    Ok(status(id)?.activity != ShellActivity::Idle)
}

/// What the terminal is doing and where.
///
/// A shell that does not report its commands is running one while another
/// process group than its own has the terminal. That misses what the shell does
/// itself, such as a loop of builtins. Its folder comes from the system.
pub fn status(id: &str) -> Result<TerminalStatus, String> {
    let guard = lock();
    let session = guard
        .get(id)
        .ok_or_else(|| "terminal session not found".to_string())?;
    let mut status = {
        let reports = lock_reports(&session.reports);
        TerminalStatus {
            reports_commands: session.reports_commands,
            activity: reports.activity,
            folder: reports.folder.clone(),
            has_typed_text: reports.has_typed_text,
            interrupted: reports.interrupted,
        }
    };
    if !session.reports_commands {
        let shell = session.child.process_id();
        let foreground = session
            .master
            .process_group_leader()
            .and_then(|leader| u32::try_from(leader).ok());
        status.activity = if foreground.is_some() && foreground == shell {
            ShellActivity::Idle
        } else {
            ShellActivity::Running
        };
        status.folder = shell.and_then(process_folder);
    }
    Ok(status)
}

/// The current folder of a process.
fn process_folder(pid: u32) -> Option<PathBuf> {
    // SAFETY: a struct of integers and byte arrays, for which zero is valid.
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    // SAFETY: `info` is exactly `size` bytes long, so `proc_pidinfo` cannot
    // write past it. A short write means there is nothing to report.
    let written = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            std::ptr::from_mut(&mut info).cast::<libc::c_void>(),
            size,
        )
    };
    if written != size {
        return None;
    }
    let path: Vec<u8> = info
        .pvi_cdir
        .vip_path
        .iter()
        .flatten()
        .take_while(|byte| **byte != 0)
        .map(|byte| *byte as u8)
        .collect();
    (!path.is_empty()).then(|| PathBuf::from(OsString::from_vec(path)))
}

/// The terminal's last five finished commands and the one that still runs, or
/// why there are none. Held in memory only and gone once the terminal ends.
pub fn recent_commands(id: &str) -> RecentCommands {
    let guard = lock();
    let Some(session) = guard.get(id) else {
        return RecentCommands::Unavailable(NoRecentCommands::NoTerminal);
    };
    let reports = lock_reports(&session.reports);
    if reports.ended {
        return RecentCommands::Unavailable(NoRecentCommands::NoTerminal);
    }
    if !session.reports_commands {
        return RecentCommands::Unavailable(NoRecentCommands::UnmarkedShell);
    }
    reports.recent.snapshot()
}

/// Whether the shell marks where its commands start and end. Known from the
/// start, before the first mark.
pub fn reports_commands(id: &str) -> Result<bool, String> {
    let guard = lock();
    guard
        .get(id)
        .map(|session| session.reports_commands)
        .ok_or_else(|| "terminal session not found".to_string())
}

/// The session's output and marks from now on, in order, beside what the page
/// gets. The channel closes when the shell's output ends.
pub fn watch(id: &str) -> Result<Receiver<ShellChunk>, String> {
    let guard = lock();
    let session = guard
        .get(id)
        .ok_or_else(|| "terminal session not found".to_string())?;
    let (sender, receiver) = channel();
    if let Some(watchers) = &mut lock_reports(&session.reports).watchers {
        watchers.push(sender);
    }
    Ok(receiver)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn the_integration_folder_is_private_and_removed() {
        let data_dir = env::temp_dir().join(format!("damaian-integration-{}", new_session_id()));
        let folder = IntegrationFolder::create(&data_dir, "session", "secret").unwrap();
        let path = data_dir.join("terminal/session");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let file = fs::read_to_string(path.join(".zshenv")).unwrap();
        assert!(file.contains("k=secret") && !file.contains("@NONCE@"));
        drop(folder);
        assert!(!path.exists());
        fs::remove_dir_all(&data_dir).unwrap();
    }

    fn reports() -> ShellReports {
        ShellReports {
            activity: ShellActivity::Starting,
            folder: None,
            has_typed_text: false,
            interrupted: false,
            watchers: None,
            integration: None,
            recent: RecentLog::new(),
            ended: false,
        }
    }

    #[test]
    fn a_terminal_remembers_what_its_shell_does_and_where() {
        let mut reports = reports();
        for (mark, activity) in [
            (
                ShellMark::CommandEnded { exit_code: 0 },
                ShellActivity::Idle,
            ),
            (ShellMark::Folder("/a".into()), ShellActivity::Idle),
            (ShellMark::CommandStarted, ShellActivity::Running),
            (
                ShellMark::CommandEnded { exit_code: 1 },
                ShellActivity::Idle,
            ),
        ] {
            reports.record(&ShellChunk::Mark(mark));
            assert_eq!(reports.activity, activity);
        }
        assert_eq!(reports.folder, Some(PathBuf::from("/a")));
    }

    #[test]
    fn a_terminal_keeps_its_last_commands_until_it_ends() {
        let mut reports = reports();
        reports.record(&ShellChunk::Mark(ShellMark::Folder("/a".into())));
        reports.record(&ShellChunk::Mark(ShellMark::CommandStarted));
        reports.record(&ShellChunk::Mark(ShellMark::CommandText {
            text: "echo hi".to_string(),
            truncated: false,
        }));
        reports.record(&ShellChunk::Text(b"hi\r\n".to_vec()));
        reports.record(&ShellChunk::Mark(ShellMark::CommandEnded { exit_code: 0 }));
        let RecentCommands::Available(list) = reports.recent.snapshot() else {
            panic!("a command");
        };
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].command, "echo hi");
        assert_eq!(list[0].folder, Some(PathBuf::from("/a")));
        assert_eq!(list[0].output, "hi\n");
        assert_eq!(list[0].exit_code, Some(0));
        reports.recent.clear();
        assert_eq!(
            reports.recent.snapshot(),
            RecentCommands::Unavailable(NoRecentCommands::NoCommandYet)
        );
        assert_eq!(
            recent_commands("no-such-terminal"),
            RecentCommands::Unavailable(NoRecentCommands::NoTerminal)
        );
    }

    #[test]
    fn a_terminal_knows_whether_something_is_half_typed() {
        let mut reports = reports();
        for (typed, half_typed, interrupted) in [
            ("ls", true, false),
            ("\r", false, false),
            ("ls\rcd", true, false),
            ("\x03", false, true),
            ("x", true, true),
            ("\r", false, false),
        ] {
            reports.record_input(typed.as_bytes());
            assert_eq!(
                (reports.has_typed_text, reports.interrupted),
                (half_typed, interrupted),
                "{typed:?}"
            );
        }
    }

    #[test]
    fn the_folder_of_a_process_is_known_to_the_system() {
        assert_eq!(
            process_folder(std::process::id()),
            Some(env::current_dir().unwrap().canonicalize().unwrap())
        );
        assert_eq!(process_folder(u32::MAX), None);
    }

    /// Starts two processes and ends them. Run it with
    /// `cargo nextest run -p desktop-shell stopping_a_group --run-ignored only`.
    #[test]
    #[ignore]
    fn stopping_a_group_ends_a_program_that_ignores_the_hangup() {
        use std::os::unix::process::CommandExt;
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "trap '' HUP; sleep 60 & wait"])
            .process_group(0)
            .spawn()
            .unwrap();
        let group = child.id() as libc::pid_t;
        let reaper = thread::spawn(move || child.wait());
        stop_group(group);
        assert!(!reaper.join().unwrap().unwrap().success());
        // SAFETY: signal 0 only asks whether the group exists.
        assert_ne!(unsafe { libc::kill(-group, 0) }, 0);
    }
}
