//! Real PTY-backed terminal sessions.
//!
//! Each session owns a login shell running on its own pseudo-terminal, so the
//! shell's own line editor drives history (up/down), reverse search (Ctrl+R)
//! and tab completion exactly as it would in a standalone terminal. Output is
//! streamed to the frontend over the existing SSE transport and keystrokes are
//! written back to the pty master.

use std::collections::HashMap;
use std::env;
use std::fs::{self, DirBuilder};
use std::io::{self, Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread;

use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use workspace_engine::{ProcessKind, ProcessRegistry, RegistrationHandle};

use crate::terminal_marks::{MarkReader, ShellChunk, ShellMark};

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

/// What the output of a session has told so far. Shared with its reader thread.
struct ShellReports {
    /// From a start mark to the end mark, and until the first prompt.
    busy: bool,
    /// `None` once the output has ended, so that nobody waits for more.
    watchers: Option<Vec<Sender<ShellChunk>>>,
    integration: Option<IntegrationFolder>,
}

impl ShellReports {
    fn record(&mut self, chunk: &ShellChunk) {
        match chunk {
            ShellChunk::Mark(ShellMark::CommandStarted) => self.busy = true,
            ShellChunk::Mark(ShellMark::CommandEnded { .. }) => {
                self.busy = false;
                // zsh has read its files by the first prompt. Removing the
                // folder now also covers quitting, which drops no session.
                self.integration = None;
            }
            _ => {}
        }
        if let Some(watchers) = &mut self.watchers {
            watchers.retain(|watcher| watcher.send(chunk.clone()).is_ok());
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
        busy: true,
        watchers: Some(Vec::new()),
        integration,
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
        lock_reports(&reports).watchers = None;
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

/// Kill the shell, drop the session and return its exit code (best effort).
pub fn close(id: &str) -> Option<i32> {
    let mut session = lock().remove(id)?;
    let _ = session.child.kill();
    let code = session
        .child
        .wait()
        .ok()
        .map(|status| status.exit_code() as i32);
    // Here and not with the reader thread, which runs on while a
    // background process keeps the terminal open.
    lock_reports(&session.reports).integration = None;
    Some(code.unwrap_or(-1))
}

/// Whether a command runs in the terminal, or its first prompt is still to come.
///
/// A shell that does not report its commands is busy while another process
/// group than its own has the terminal. That misses what the shell does itself,
/// such as a loop of builtins.
pub fn is_busy(id: &str) -> Result<bool, String> {
    let guard = lock();
    let session = guard
        .get(id)
        .ok_or_else(|| "terminal session not found".to_string())?;
    if session.reports_commands {
        return Ok(lock_reports(&session.reports).busy);
    }
    let shell = session.child.process_id();
    let foreground = session
        .master
        .process_group_leader()
        .and_then(|leader| u32::try_from(leader).ok());
    Ok(foreground.is_none() || foreground != shell)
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
}
