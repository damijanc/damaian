//! What the terminal remembers about the commands that ran in it (spec 126).
//!
//! The shell reports each command's text when it starts. [`RecentLog`] keeps
//! the last few commands and the output's end in memory only. A terminal
//! forgets its list when it ends.

use std::collections::VecDeque;
use std::fmt;
use std::path::PathBuf;

use crate::terminal_marks::OutputTail;

/// How many finished commands are kept beside the one that still runs.
pub const FINISHED_COMMANDS_KEPT: usize = 5;

/// One command of the terminal, as much as the app keeps in memory.
///
/// The command text and the output may hold secrets; neither is ever written
/// to disk or to a log, and [`fmt::Debug`] leaves both out.
#[derive(Clone, PartialEq, Eq)]
pub struct RecentCommand {
    /// The command as the shell reported it, cut to the integration's limit.
    /// Empty when an older start mark carried no text.
    pub command: String,
    /// The shell cut the command at its limit.
    pub command_truncated: bool,
    /// Where the shell was when the command started.
    pub folder: Option<PathBuf>,
    pub started_at_ms: u128,
    /// `None` while the command still runs.
    pub ended_at_ms: Option<u128>,
    pub exit_code: Option<i32>,
    /// The end of the output, with terminal escapes removed. Empty for a
    /// full-screen program.
    pub output: String,
    /// The program used the alternate screen; its output was not kept.
    pub full_screen: bool,
}

impl RecentCommand {
    pub fn is_running(&self) -> bool {
        self.ended_at_ms.is_none()
    }
}

impl fmt::Debug for RecentCommand {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RecentCommand")
            .field("command", &"<hidden>")
            .field("command_truncated", &self.command_truncated)
            .field("folder", &self.folder)
            .field("started_at_ms", &self.started_at_ms)
            .field("ended_at_ms", &self.ended_at_ms)
            .field("exit_code", &self.exit_code)
            .field("output", &"<hidden>")
            .field("full_screen", &self.full_screen)
            .finish()
    }
}

/// Why there is nothing to read from a terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoRecentCommands {
    NoTerminal,
    NoCommandYet,
    UnmarkedShell,
}

/// The terminal's last commands, or why there are none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecentCommands {
    /// Oldest first, with the command that still runs last.
    Available(Vec<RecentCommand>),
    Unavailable(NoRecentCommands),
}

pub(crate) struct RecentLog {
    finished: VecDeque<RecentCommand>,
    running: Option<RunningCommand>,
}

struct RunningCommand {
    command: String,
    command_truncated: bool,
    folder: Option<PathBuf>,
    started_at_ms: u128,
    output: OutputTail,
    alternate: AlternateScreen,
    full_screen: bool,
}

impl RecentLog {
    pub(crate) fn new() -> Self {
        Self {
            finished: VecDeque::with_capacity(FINISHED_COMMANDS_KEPT),
            running: None,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.finished.clear();
        self.running = None;
    }

    pub(crate) fn command_started(&mut self, folder: Option<PathBuf>, now: u128) {
        self.running = Some(RunningCommand {
            command: String::new(),
            command_truncated: false,
            folder,
            started_at_ms: now,
            output: OutputTail::default(),
            alternate: AlternateScreen::default(),
            full_screen: false,
        });
    }

    pub(crate) fn command_text(&mut self, text: &str, truncated: bool) {
        if let Some(running) = &mut self.running {
            running.command.clear();
            running.command.push_str(text);
            running.command_truncated = truncated;
        }
    }

    pub(crate) fn output(&mut self, bytes: &[u8]) {
        let Some(running) = &mut self.running else {
            return;
        };
        if running.full_screen {
            return;
        }
        if running.alternate.feed(bytes) {
            running.full_screen = true;
            running.output = OutputTail::default();
            return;
        }
        running.output.push(bytes);
    }

    pub(crate) fn command_ended(&mut self, exit_code: i32, now: u128) {
        let Some(running) = self.running.take() else {
            return;
        };
        let output = if running.full_screen {
            String::new()
        } else {
            running.output.text()
        };
        let command = RecentCommand {
            command: running.command,
            command_truncated: running.command_truncated,
            folder: running.folder,
            started_at_ms: running.started_at_ms,
            ended_at_ms: Some(now),
            exit_code: Some(exit_code),
            output,
            full_screen: running.full_screen,
        };
        if self.finished.len() == FINISHED_COMMANDS_KEPT {
            self.finished.pop_front();
        }
        self.finished.push_back(command);
    }

    pub(crate) fn snapshot(&self) -> RecentCommands {
        let mut list: Vec<RecentCommand> = self.finished.iter().cloned().collect();
        if let Some(running) = &self.running {
            list.push(RecentCommand {
                command: running.command.clone(),
                command_truncated: running.command_truncated,
                folder: running.folder.clone(),
                started_at_ms: running.started_at_ms,
                ended_at_ms: None,
                exit_code: None,
                output: if running.full_screen {
                    String::new()
                } else {
                    running.output.text()
                },
                full_screen: running.full_screen,
            });
        }
        if list.is_empty() {
            RecentCommands::Unavailable(NoRecentCommands::NoCommandYet)
        } else {
            RecentCommands::Available(list)
        }
    }
}

/// Recognises the alternate screen sequence, including one split across reads.
#[derive(Default)]
struct AlternateScreen {
    state: AlternateState,
    number: u32,
    digits: u8,
    saw_alternate: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum AlternateState {
    #[default]
    Ground,
    Escape,
    Bracket,
    Private,
}

impl AlternateScreen {
    fn feed(&mut self, bytes: &[u8]) -> bool {
        for &byte in bytes {
            match self.state {
                AlternateState::Ground => {
                    if byte == 0x1b {
                        self.state = AlternateState::Escape;
                    }
                }
                AlternateState::Escape => match byte {
                    b'[' => self.state = AlternateState::Bracket,
                    0x1b => {}
                    _ => self.state = AlternateState::Ground,
                },
                AlternateState::Bracket => match byte {
                    b'?' => {
                        self.state = AlternateState::Private;
                        self.reset();
                    }
                    0x1b => self.state = AlternateState::Escape,
                    _ => self.state = AlternateState::Ground,
                },
                AlternateState::Private => match byte {
                    b'0'..=b'9' => {
                        if self.digits < 6 {
                            self.number = self
                                .number
                                .saturating_mul(10)
                                .saturating_add(u32::from(byte - b'0'));
                            self.digits += 1;
                        } else {
                            self.number = u32::MAX;
                        }
                    }
                    b';' => {
                        self.note_mode();
                        self.number = 0;
                        self.digits = 0;
                    }
                    b'h' => {
                        self.note_mode();
                        let found = self.saw_alternate;
                        self.state = AlternateState::Ground;
                        self.reset();
                        if found {
                            return true;
                        }
                    }
                    0x1b => {
                        self.state = AlternateState::Escape;
                        self.reset();
                    }
                    _ => {
                        self.state = AlternateState::Ground;
                        self.reset();
                    }
                },
            }
        }
        false
    }

    fn note_mode(&mut self) {
        if self.digits > 0 && matches!(self.number, 47 | 1047 | 1049) {
            self.saw_alternate = true;
        }
    }

    fn reset(&mut self) {
        self.number = 0;
        self.digits = 0;
        self.saw_alternate = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal;
    use crate::terminal_marks::{OUTPUT_TAIL_BYTES, ShellChunk, ShellMark};
    use std::collections::HashMap;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::Receiver;
    use std::time::{Duration, Instant};

    const KEY: &str = "sk-abcdefghijklmnopqrstuvwx1234";

    fn available(log: &RecentLog) -> Vec<RecentCommand> {
        match log.snapshot() {
            RecentCommands::Available(list) => list,
            other => panic!("expected commands, got {other:?}"),
        }
    }

    fn run(log: &mut RecentLog, command: &str, folder: &str, output: &str, exit: i32) {
        log.command_started(Some(PathBuf::from(folder)), 1);
        log.command_text(command, false);
        log.output(output.as_bytes());
        log.command_ended(exit, 2);
    }

    #[test]
    fn a_finished_command_keeps_what_it_was_and_what_it_printed() {
        let mut log = RecentLog::new();
        assert_eq!(
            log.snapshot(),
            RecentCommands::Unavailable(NoRecentCommands::NoCommandYet)
        );
        log.command_started(Some(PathBuf::from("/work")), 10);
        assert_eq!(log.snapshot().available_len(), 1, "running");
        log.command_text("make test", false);
        log.output(b"hi\r\n");
        log.command_ended(3, 20);
        let list = available(&log);
        assert_eq!(list.len(), 1);
        let command = &list[0];
        assert_eq!(command.command, "make test");
        assert!(!command.command_truncated);
        assert_eq!(command.folder, Some(PathBuf::from("/work")));
        assert_eq!(
            (
                command.started_at_ms,
                command.ended_at_ms,
                command.exit_code
            ),
            (10, Some(20), Some(3))
        );
        assert_eq!(command.output, "hi\n");
        assert!(!command.full_screen);
        assert!(!command.is_running());
    }

    #[test]
    fn a_running_command_is_read_as_far_as_it_got() {
        let mut log = RecentLog::new();
        log.command_started(Some(PathBuf::from("/work")), 10);
        log.command_text("sleep 9", false);
        log.output(b"part\r\n");
        let list = available(&log);
        assert_eq!(list.len(), 1);
        assert!(list[0].is_running());
        assert_eq!(
            (
                list[0].started_at_ms,
                list[0].ended_at_ms,
                list[0].exit_code
            ),
            (10, None, None)
        );
        assert_eq!(list[0].output, "part\n");
        log.output(b"more\r\n");
        assert_eq!(available(&log)[0].output, "part\nmore\n");
        log.command_ended(0, 20);
        assert!(!available(&log)[0].is_running());
    }

    #[test]
    fn a_start_without_text_still_counts_as_a_command() {
        let mut log = RecentLog::new();
        log.command_ended(0, 1);
        assert_eq!(
            log.snapshot(),
            RecentCommands::Unavailable(NoRecentCommands::NoCommandYet)
        );
        log.command_started(None, 1);
        let list = available(&log);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].command, "");
        assert!(!list[0].command_truncated);
        assert_eq!(list[0].folder, None);
        log.command_ended(0, 2);
        assert_eq!(available(&log)[0].exit_code, Some(0));
    }

    #[test]
    fn a_cut_command_says_so() {
        let mut log = RecentLog::new();
        log.command_started(None, 1);
        log.command_text("echo cut", true);
        log.command_ended(0, 2);
        let command = &available(&log)[0];
        assert_eq!(command.command, "echo cut");
        assert!(command.command_truncated);
    }

    #[test]
    fn only_the_last_five_finished_commands_and_the_running_one_are_kept() {
        let mut log = RecentLog::new();
        for number in 0..7 {
            run(&mut log, &format!("cmd {number}"), "/work", "", 0);
        }
        log.command_started(Some(PathBuf::from("/work")), 100);
        log.command_text("running", false);
        let list = available(&log);
        let commands: Vec<&str> = list.iter().map(|c| c.command.as_str()).collect();
        assert_eq!(
            commands,
            ["cmd 2", "cmd 3", "cmd 4", "cmd 5", "cmd 6", "running"]
        );
        assert!(list.last().unwrap().is_running());
        log.command_ended(0, 101);
        let list = available(&log);
        let commands: Vec<&str> = list.iter().map(|c| c.command.as_str()).collect();
        assert_eq!(commands, ["cmd 3", "cmd 4", "cmd 5", "cmd 6", "running"]);
    }

    #[test]
    fn a_command_with_much_output_keeps_only_its_end() {
        let mut log = RecentLog::new();
        log.command_started(None, 1);
        log.command_text("yes", false);
        let mut number = 0;
        let mut pushed = 0;
        while pushed < 5 * 1024 * 1024 {
            let line = format!("line {number:08}\r\n");
            log.output(line.as_bytes());
            pushed += line.len();
            number += 1;
        }
        let running = &available(&log)[0];
        assert!(running.output.len() <= OUTPUT_TAIL_BYTES);
        assert!(
            running
                .output
                .ends_with(&format!("line {:08}\n", number - 1))
        );
        log.command_ended(0, 2);
        let done = &available(&log)[0];
        assert!(done.output.len() <= OUTPUT_TAIL_BYTES);
        assert!(done.output.ends_with(&format!("line {:08}\n", number - 1)));
    }

    #[test]
    fn a_full_screen_program_is_marked_and_its_output_is_dropped() {
        for sequence in ["\x1b[?1049h", "\x1b[?1047h", "\x1b[?47h"] {
            for cut in 0..=sequence.len() {
                let mut log = RecentLog::new();
                log.command_started(None, 1);
                log.command_text("vim file", false);
                log.output(b"before\r\n");
                let (first, second) = sequence.as_bytes().split_at(cut);
                log.output(first);
                log.output(second);
                log.output(b"screen text\r\n");
                log.command_ended(0, 2);
                let command = &available(&log)[0];
                assert!(command.full_screen, "{sequence:?} cut at {cut}");
                assert_eq!(command.output, "", "{sequence:?} cut at {cut}");
            }
        }
        let mut log = RecentLog::new();
        log.command_started(None, 1);
        log.output(b"before\r\n\x1b[?25hvisible\r\n");
        log.command_ended(0, 2);
        let command = &available(&log)[0];
        assert!(!command.full_screen);
        assert!(command.output.contains("visible"), "{}", command.output);
    }

    #[test]
    fn clearing_forgets_everything() {
        let mut log = RecentLog::new();
        run(&mut log, "echo one", "/work", "one\r\n", 0);
        log.command_started(None, 3);
        log.command_text("sleep 9", false);
        log.clear();
        assert_eq!(
            log.snapshot(),
            RecentCommands::Unavailable(NoRecentCommands::NoCommandYet)
        );
        log.command_ended(0, 4);
        assert_eq!(
            log.snapshot(),
            RecentCommands::Unavailable(NoRecentCommands::NoCommandYet)
        );
    }

    #[test]
    fn debug_output_never_shows_the_command_or_its_output() {
        let mut log = RecentLog::new();
        run(
            &mut log,
            &format!("echo {KEY}"),
            "/work",
            &format!("{KEY}\r\n"),
            0,
        );
        let command = &available(&log)[0];
        for shown in [format!("{command:?}"), format!("{:?}", log.snapshot())] {
            assert!(!shown.contains(KEY), "{shown}");
        }
    }

    trait AvailableLen {
        fn available_len(&self) -> usize;
    }

    impl AvailableLen for RecentCommands {
        fn available_len(&self) -> usize {
            match self {
                RecentCommands::Available(list) => list.len(),
                RecentCommands::Unavailable(_) => 0,
            }
        }
    }

    struct RealShell {
        root: PathBuf,
        home: PathBuf,
        id: String,
        _screen: Receiver<Vec<u8>>,
        chunks: Receiver<ShellChunk>,
    }

    impl RealShell {
        fn open(shell: &str, files: &[(&str, &str)]) -> Self {
            static NUMBER: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "terminal-recent-{}-{}",
                std::process::id(),
                NUMBER.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(root.join("home")).unwrap();
            let root = root.canonicalize().unwrap();
            let home = root.join("home");
            for (name, content) in files {
                let path = home.join(name);
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent).unwrap();
                }
                fs::write(path, content).unwrap();
            }
            let environment = HashMap::from([
                ("SHELL".to_string(), shell.to_string()),
                ("HOME".to_string(), home.display().to_string()),
                ("PATH".to_string(), "/usr/bin:/bin".to_string()),
                ("LANG".to_string(), "en_US.UTF-8".to_string()),
            ]);
            let id =
                terminal::open_with_environment(&home, 80, 24, &root.join("data"), &environment)
                    .expect("open shell");
            let screen = terminal::take_output(&id).unwrap();
            let chunks = terminal::watch(&id).unwrap();
            Self {
                root,
                home,
                id,
                _screen: screen,
                chunks,
            }
        }

        fn zsh(files: &[(&str, &str)]) -> Self {
            let shell = Self::open("/bin/zsh", files);
            assert_eq!(terminal::reports_commands(&shell.id), Ok(true));
            shell.wait_until_idle();
            shell.chunks.try_iter().for_each(drop);
            shell
        }

        fn wait_until_idle(&self) {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                if terminal::is_busy(&self.id) == Ok(false) {
                    return;
                }
                assert!(Instant::now() < deadline, "the shell stays busy");
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        fn finished(&self) -> Vec<RecentCommand> {
            match terminal::recent_commands(&self.id) {
                RecentCommands::Available(list) => list,
                RecentCommands::Unavailable(NoRecentCommands::NoCommandYet) => Vec::new(),
                other => panic!("unexpected recent commands: {other:?}"),
            }
        }

        fn wait_for_ends(&self, count: usize) {
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut seen = 0;
            while seen < count {
                let left = deadline.saturating_duration_since(Instant::now());
                if let ShellChunk::Mark(ShellMark::CommandEnded { .. }) =
                    self.chunks.recv_timeout(left).expect("a command end mark")
                {
                    seen += 1;
                }
            }
        }

        fn type_text(&self, text: &str) {
            terminal::write_input(&self.id, text.as_bytes()).unwrap();
        }

        fn run(&self, command: &str) -> RecentCommand {
            self.type_text(&format!("{command}\r"));
            self.wait_for_ends(1);
            self.finished()
                .into_iter()
                .rev()
                .find(|c| !c.is_running())
                .expect("the finished command")
        }

        fn exit_and_wait(&self) {
            self.type_text("exit\r");
            let deadline = Instant::now() + Duration::from_secs(20);
            while !matches!(
                terminal::recent_commands(&self.id),
                RecentCommands::Unavailable(NoRecentCommands::NoTerminal)
            ) {
                assert!(Instant::now() < deadline, "the shell does not end");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    impl Drop for RealShell {
        fn drop(&mut self) {
            terminal::close(&self.id);
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    const SHELL_RC: &str = "PS1='$ '\nsetopt HIST_IGNORE_SPACE\n";

    /// Starts a real zsh; see
    /// `cargo test -p desktop-shell --locked --lib terminal -- --ignored`.
    #[test]
    #[ignore = "starts a real login shell; see the doc comment"]
    fn terminal_zsh_reports_pasted_multiline_unicode_and_a_command_with_a_secret() {
        let shell = RealShell::zsh(&[(".zshrc", SHELL_RC)]);
        assert_eq!(
            terminal::recent_commands(&shell.id),
            RecentCommands::Unavailable(NoRecentCommands::NoCommandYet)
        );

        shell.type_text("echo one\necho two\necho three\r");
        shell.wait_for_ends(3);
        let list = shell.finished();
        let commands: Vec<&str> = list.iter().map(|c| c.command.as_str()).collect();
        assert_eq!(commands, ["echo one", "echo two", "echo three"]);
        let outputs: Vec<&str> = list.iter().map(|c| c.output.as_str()).collect();
        assert_eq!(outputs, ["one\n", "two\n", "three\n"]);
        for command in &list {
            assert_eq!(command.folder, Some(shell.home.clone()));
            assert_eq!(command.exit_code, Some(0));
            assert!(command.ended_at_ms.is_some());
        }

        // zsh itself has already expanded `!!` in the line it hands to preexec.
        let repeat = shell.run("!!");
        assert_eq!(
            (repeat.command.as_str(), repeat.output.as_str()),
            ("echo three", "three\n")
        );

        let multiline = shell.run("for i in 1 2; do\recho $i\rdone");
        assert_eq!(
            multiline.command.lines().collect::<Vec<_>>(),
            ["for i in 1 2; do", "echo $i", "done"]
        );
        assert_eq!(multiline.output, "1\n2\n");

        let spaced = shell.run(" echo spaced");
        assert_eq!(spaced.command, " echo spaced");
        assert_eq!(spaced.output, "spaced\n");

        let unicode = shell.run("echo 'héllo ünïcode'");
        assert_eq!(unicode.command, "echo 'héllo ünïcode'");
        assert_eq!(unicode.output, "héllo ünïcode\n");

        let secret = shell.run(&format!("print -r -- {KEY}"));
        assert_eq!(secret.command, format!("print -r -- {KEY}"));
        assert_eq!(secret.output, format!("{KEY}\n"));
        let shown = format!("{:?}", terminal::recent_commands(&shell.id));
        assert!(!shown.contains(KEY), "{shown}");
    }

    /// Starts a real zsh; see
    /// `cargo test -p desktop-shell --locked --lib terminal -- --ignored`.
    #[test]
    #[ignore = "starts a real login shell; see the doc comment"]
    fn terminal_zsh_leaves_the_users_history_file_alone() {
        let shell = RealShell::zsh(&[(".zshrc", SHELL_RC), (".zsh_history", "echo before\n")]);
        let kept = shell.run("echo kept");
        assert_eq!(kept.output, "kept\n");
        let spaced = shell.run(" echo hidden");
        assert_eq!(spaced.output, "hidden\n");
        shell.exit_and_wait();
        assert_eq!(
            terminal::recent_commands(&shell.id),
            RecentCommands::Unavailable(NoRecentCommands::NoTerminal)
        );
        let history = fs::read(shell.home.join(".zsh_history")).unwrap();
        let history = String::from_utf8_lossy(&history);
        assert!(history.contains("echo before"), "{history:?}");
        assert!(history.contains("echo kept"), "{history:?}");
        assert!(!history.contains("hidden"), "{history:?}");
        assert!(
            !history.contains('\x1b') && !history.contains("133;"),
            "{history:?}"
        );
    }

    /// Starts a real zsh; see
    /// `cargo test -p desktop-shell --locked --lib terminal -- --ignored`.
    #[test]
    #[ignore = "starts a real login shell; see the doc comment"]
    fn terminal_zsh_marks_a_full_screen_program_without_its_output() {
        let shell = RealShell::zsh(&[(".zshrc", SHELL_RC)]);
        let command = shell.run("printf '\\033[?1049hscreen\\033[?1049l'");
        assert!(command.full_screen);
        assert_eq!(command.output, "");
        let after = shell.run("echo after");
        assert!(!after.full_screen);
        assert_eq!(after.output, "after\n");
    }

    /// Starts a real zsh; see
    /// `cargo test -p desktop-shell --locked --lib terminal -- --ignored`.
    #[test]
    #[ignore = "starts a real login shell; see the doc comment"]
    fn terminal_zsh_cuts_a_long_command_before_escaping() {
        let shell = RealShell::zsh(&[(".zshrc", SHELL_RC)]);
        let begin = Instant::now();
        shell.type_text("_damaian_preexec \"$(head -c 100000 /dev/zero | tr '\\0' ' ')\"\r");
        shell.wait_for_ends(1);
        let list = shell.finished();
        let command = list
            .iter()
            .rev()
            .find(|c| !c.is_running())
            .expect("a finished command");
        assert!(command.command_truncated);
        assert_eq!(command.command.len(), 4096);
        assert!(command.command.chars().all(|c| c == ' '));
        assert!(begin.elapsed() < Duration::from_secs(20));
    }

    /// Starts a real zsh; see
    /// `cargo test -p desktop-shell --locked --lib terminal -- --ignored`.
    #[test]
    #[ignore = "starts a real login shell; see the doc comment"]
    fn terminal_zsh_tracing_stays_on_and_does_not_trace_every_byte() {
        let shell = RealShell::zsh(&[(".zshrc", SHELL_RC)]);
        shell.run("set -x");
        for _ in 0..2 {
            let traced = shell.run("echo a long enough command with spaces");
            assert!(traced.output.contains("echo a long"), "{}", traced.output);
            let lines = traced.output.lines().count();
            assert!(lines < 12, "{lines} lines: {}", traced.output);
        }
    }

    /// Starts a real zsh; see
    /// `cargo test -p desktop-shell --locked --lib terminal -- --ignored`.
    #[test]
    #[ignore = "starts a real login shell; see the doc comment"]
    fn terminal_ends_with_its_list_on_exit_and_on_close() {
        let exited = RealShell::zsh(&[(".zshrc", SHELL_RC)]);
        assert_eq!(exited.run("echo one").output, "one\n");
        exited.exit_and_wait();
        assert_eq!(
            terminal::recent_commands(&exited.id),
            RecentCommands::Unavailable(NoRecentCommands::NoTerminal)
        );

        let closed = RealShell::zsh(&[(".zshrc", SHELL_RC)]);
        assert_eq!(closed.run("echo two").output, "two\n");
        assert!(terminal::close(&closed.id).is_some());
        assert_eq!(
            terminal::recent_commands(&closed.id),
            RecentCommands::Unavailable(NoRecentCommands::NoTerminal)
        );
    }

    /// Starts a real zsh; see
    /// `cargo test -p desktop-shell --locked --lib terminal -- --ignored`.
    #[test]
    #[ignore = "starts a real login shell; see the doc comment"]
    fn terminal_play_run_is_in_the_list_once_with_its_typed_cd_prefix() {
        use crate::terminal_runs::{self, RunEvent, RunRequest};
        use std::sync::Arc;

        let shell = RealShell::zsh(&[(".zshrc", SHELL_RC)]);
        crate::tests::isolated_data_dir();
        let repo = shell.root.join("project");
        fs::create_dir_all(&repo).unwrap();
        let repo = repo.canonicalize().unwrap();
        let engine = crate::config_api::engine_for_repo(&repo.to_string_lossy()).unwrap();
        let session = engine
            .session_store
            .create_session(&workspace_engine::repository_id_for_root(&repo), "runs")
            .unwrap()
            .id;
        let (sender, events) = std::sync::mpsc::channel();
        terminal_runs::attach(
            &shell.id,
            Arc::new(move |event| {
                let _ = sender.send(event);
            }),
        );
        terminal_runs::start(
            &shell.id,
            &RunRequest {
                session_id: session,
                task_id: "task-1".to_string(),
                repo: repo.to_string_lossy().to_string(),
                command: "echo played".to_string(),
            },
        )
        .expect("the run starts");
        loop {
            match events.recv_timeout(Duration::from_secs(30)) {
                Ok(RunEvent::Ended { .. }) => break,
                Ok(_) => {}
                Err(error) => panic!("the Play run ends: {error}"),
            }
        }
        let list = shell.finished();
        let commands: Vec<&str> = list
            .iter()
            .map(|command| command.command.as_str())
            .collect();
        let quoted = repo.to_string_lossy().replace('\'', r"'\''");
        assert_eq!(
            commands,
            [format!("cd '{quoted}' && echo played")],
            "the typed cd prefix stays visible, and the run appears once"
        );
        assert_eq!(list[0].output, "played\n");
        assert_eq!(list[0].exit_code, Some(0));
        terminal_runs::detach(&shell.id);
    }

    /// Starts a real bash; see
    /// `cargo test -p desktop-shell --locked --lib terminal -- --ignored`.
    #[test]
    #[ignore = "starts a real login shell; see the doc comment"]
    fn terminal_bash_answers_that_it_does_not_mark_its_commands() {
        let shell = RealShell::open("/bin/bash", &[(".bash_profile", "PS1='$ '\n")]);
        assert_eq!(terminal::reports_commands(&shell.id), Ok(false));
        assert_eq!(
            terminal::recent_commands(&shell.id),
            RecentCommands::Unavailable(NoRecentCommands::UnmarkedShell)
        );
        assert_eq!(
            terminal::recent_commands("no-such-terminal"),
            RecentCommands::Unavailable(NoRecentCommands::NoTerminal)
        );
    }
}
