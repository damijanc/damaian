//! What the page gets of an open terminal, and how a page that was loaded
//! again gets it back (spec 123 requirement 7).
//!
//! The shell and the command in it outlive the page. So the app, not the page,
//! knows which terminal is open, and keeps enough of its output to draw it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use crate::terminal;
use crate::terminal_runs::{self, RunEvent};

/// Bounds what is kept of a terminal's output. About what the page keeps too:
/// 5,000 lines of 100 characters.
const KEPT_BYTES: usize = 512 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageEvent {
    /// What the terminal has shown so far, in the size it was written for.
    Replay {
        cols: u16,
        rows: u16,
        data: Vec<u8>,
    },
    Output(Vec<u8>),
    Run(RunEvent),
    Exit {
        code: i32,
    },
}

pub type PageSender = Box<dyn Fn(PageEvent) + Send>;

/// The terminal a new page took over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reattached {
    pub id: String,
    /// The folder it was opened in.
    pub cwd: PathBuf,
    pub busy: bool,
}

/// The page that shows one terminal, and what the next page would need.
struct PageLink(Mutex<LinkState>);

struct LinkState {
    page: PageSender,
    /// The end of the output, from the start of a line.
    shown: Vec<u8>,
    busy: bool,
    /// The last lines of the command **Play** started, while it runs.
    running: Option<RunEvent>,
}

impl PageLink {
    fn new(page: PageSender) -> Self {
        Self(Mutex::new(LinkState {
            page,
            shown: Vec::new(),
            busy: false,
            running: None,
        }))
    }

    fn state(&self) -> MutexGuard<'_, LinkState> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn send(&self, event: PageEvent) {
        let mut state = self.state();
        match &event {
            PageEvent::Output(data) => state.keep(data),
            PageEvent::Run(RunEvent::Busy { busy }) => state.busy = *busy,
            PageEvent::Run(event @ RunEvent::Output { .. }) => state.running = Some(event.clone()),
            PageEvent::Run(RunEvent::Ended { .. }) => state.running = None,
            PageEvent::Replay { .. } | PageEvent::Exit { .. } => {}
        }
        // Under the lock, so that a new page misses nothing and gets nothing twice.
        (state.page)(event);
    }

    /// Gives the terminal to another page. Returns whether it is busy.
    fn hand_over(&self, (cols, rows): (u16, u16), page: PageSender) -> bool {
        let mut state = self.state();
        page(PageEvent::Replay {
            cols,
            rows,
            data: state.shown.clone(),
        });
        if let Some(running) = &state.running {
            page(PageEvent::Run(running.clone()));
        }
        state.page = page;
        state.busy
    }
}

impl LinkState {
    fn keep(&mut self, data: &[u8]) {
        self.shown.extend_from_slice(data);
        let Some(over) = self.shown.len().checked_sub(KEPT_BYTES) else {
            return;
        };
        if over == 0 {
            return;
        }
        // The byte before the cut counts, because it may end a line itself.
        let line = self.shown[over - 1..]
            .iter()
            .position(|byte| *byte == b'\n');
        let cut = line
            .map(|at| over + at)
            .filter(|cut| *cut < self.shown.len())
            .unwrap_or(over);
        self.shown.drain(..cut);
    }
}

struct OpenPage {
    id: String,
    cwd: PathBuf,
    link: Arc<PageLink>,
}

/// The open terminals, the newest last.
fn open_pages() -> MutexGuard<'static, Vec<OpenPage>> {
    static OPEN: Mutex<Vec<OpenPage>> = Mutex::new(Vec::new());
    OPEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Opens a terminal, sends everything about it to `page`, and returns its id.
pub fn open(
    cwd: &Path,
    cols: u16,
    rows: u16,
    data_dir: &Path,
    page: PageSender,
) -> Result<String, String> {
    let id = terminal::open(cwd, cols, rows, data_dir)?;
    let output = terminal::take_output(&id)?;
    let link = Arc::new(PageLink::new(page));

    let run_events = Arc::clone(&link);
    terminal_runs::attach(
        &id,
        Arc::new(move |event| run_events.send(PageEvent::Run(event))),
    );
    open_pages().push(OpenPage {
        id: id.clone(),
        cwd: cwd.to_path_buf(),
        link: Arc::clone(&link),
    });

    // Forward the output until the shell exits, then reap the session and
    // report the exit code.
    let ended_id = id.clone();
    thread::spawn(move || {
        for chunk in output {
            link.send(PageEvent::Output(chunk));
        }
        let code = terminal::close(&ended_id).unwrap_or(-1);
        terminal_runs::detach(&ended_id);
        open_pages().retain(|open| open.id != ended_id);
        link.send(PageEvent::Exit { code });
    });
    Ok(id)
}

/// The terminal a chat request's snapshot comes from (spec 126 D9): the
/// newest open one, the same terminal a freshly loaded page is given. `None`
/// when no terminal is open.
pub fn current_terminal_id() -> Option<String> {
    let pages = open_pages();
    // One that was just closed may still be listed, but has no size.
    pages
        .iter()
        .rev()
        .find(|open| terminal::size(&open.id).is_ok())
        .map(|open| open.id.clone())
}

/// Gives the open terminal to a page that was just loaded. `None` when there
/// is none.
pub fn reattach(page: PageSender) -> Option<Reattached> {
    let pages = open_pages();
    // One that was just closed may still be listed, but has no size.
    let (open, size) = pages
        .iter()
        .rev()
        .find_map(|open| Some((open, terminal::size(&open.id).ok()?)))?;
    Some(Reattached {
        id: open.id.clone(),
        cwd: open.cwd.clone(),
        busy: open.link.hand_over(size, page),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal_runs::{ChatCommandRun, ChatCommandState};
    use std::sync::mpsc::{Receiver, channel};
    use std::time::{Duration, Instant};

    fn page() -> (PageSender, Receiver<PageEvent>) {
        let (sender, receiver) = channel();
        let send = move |event| {
            let _ = sender.send(event);
        };
        (Box::new(send), receiver)
    }

    fn all(page: &Receiver<PageEvent>) -> Vec<PageEvent> {
        page.try_iter().collect()
    }

    fn replayed(link: &PageLink) -> Vec<u8> {
        let (sender, page) = page();
        link.hand_over((80, 24), sender);
        match all(&page).into_iter().next() {
            Some(PageEvent::Replay { data, .. }) => data,
            other => panic!("the replay comes first: {other:?}"),
        }
    }

    fn live(text: &str) -> PageEvent {
        PageEvent::Run(RunEvent::Output {
            run_id: "run-1".to_string(),
            text: text.to_string(),
        })
    }

    fn ended() -> PageEvent {
        PageEvent::Run(RunEvent::Ended {
            run: ChatCommandRun {
                run_id: "run-1".to_string(),
                task_id: "task-1".to_string(),
                command: "make".to_string(),
                folder: "/work".to_string(),
                state: ChatCommandState::Passed,
                exit_code: Some(0),
                started_at_ms: 1,
                ended_at_ms: Some(2),
                output: String::new(),
                files_changed: false,
            },
        })
    }

    #[test]
    fn a_new_page_gets_what_was_shown_and_everything_after_it() {
        let (first, first_page) = page();
        let link = PageLink::new(first);
        link.send(PageEvent::Output(b"one\r\n".to_vec()));
        link.send(PageEvent::Output(b"two\r\n".to_vec()));
        all(&first_page);

        let (second, second_page) = page();
        link.hand_over((120, 40), second);
        link.send(PageEvent::Output(b"three\r\n".to_vec()));

        assert_eq!(
            all(&second_page),
            [
                PageEvent::Replay {
                    cols: 120,
                    rows: 40,
                    data: b"one\r\ntwo\r\n".to_vec(),
                },
                PageEvent::Output(b"three\r\n".to_vec()),
            ]
        );
        assert_eq!(all(&first_page), [], "the old page is gone");
    }

    #[test]
    fn a_new_page_learns_that_a_command_runs() {
        let link = PageLink::new(page().0);
        let busy = |busy| PageEvent::Run(RunEvent::Busy { busy });
        link.send(busy(true));
        assert!(link.hand_over((80, 24), page().0));
        link.send(busy(false));
        assert!(!link.hand_over((80, 24), page().0));
    }

    #[test]
    fn a_new_page_gets_the_last_lines_of_a_running_command_only() {
        let link = PageLink::new(page().0);
        link.send(live("1"));
        link.send(live("1\n2"));
        let (second, second_page) = page();
        link.hand_over((80, 24), second);
        assert_eq!(all(&second_page)[1..], [live("1\n2")]);

        link.send(ended());
        let (third, third_page) = page();
        link.hand_over((80, 24), third);
        assert_eq!(all(&third_page).len(), 1, "the session has the result");
    }

    /// A cut anywhere else could show half a character or half a colour code.
    #[test]
    fn what_is_kept_is_bounded_and_starts_with_a_whole_line() {
        let link = PageLink::new(page().0);
        let line = [vec![b'x'; 99], vec![b'\n']].concat();
        for _ in 0..KEPT_BYTES / 50 {
            link.send(PageEvent::Output(line.clone()));
        }
        let data = replayed(&link);
        assert!(data.len() <= KEPT_BYTES, "{}", data.len());
        assert!(data.len() > KEPT_BYTES / 2, "{}", data.len());
        assert_eq!(data.len() % line.len(), 0);

        // One line longer than the limit has no better place to cut.
        link.send(PageEvent::Output(vec![b'y'; KEPT_BYTES * 2]));
        assert_eq!(replayed(&link), vec![b'y'; KEPT_BYTES]);
    }

    /// Starts a real login shell, so it only runs by hand:
    /// `cargo test -p desktop-shell terminal_page -- --ignored`
    #[test]
    #[ignore = "starts a real login shell; see the doc comment"]
    fn a_real_terminal_goes_to_the_new_page_and_none_once_it_is_closed() {
        let folder = std::env::temp_dir().canonicalize().unwrap();
        let data_dir = folder.join(format!("damaian-page-{}", std::process::id()));
        let wait_for = |page: &Receiver<PageEvent>, what: &str| {
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut seen = Vec::new();
            while !String::from_utf8_lossy(&seen).contains(what) {
                let left = deadline.saturating_duration_since(Instant::now());
                match page.recv_timeout(left).expect("the text appears") {
                    PageEvent::Output(data) | PageEvent::Replay { data, .. } => seen.extend(data),
                    _ => {}
                }
            }
        };
        assert_eq!(reattach(page().0), None, "none is open");

        let (first, first_page) = page();
        let id = open(&folder, 100, 30, &data_dir, first).unwrap();
        terminal::write_input(&id, b"echo a$((40+2))b; read x; echo got-$x\r").unwrap();
        wait_for(&first_page, "a42b");

        let (second, second_page) = page();
        let taken = reattach(second).expect("the open terminal");
        assert_eq!((&taken.id, &taken.cwd, taken.busy), (&id, &folder, true));
        wait_for(&second_page, "a42b");
        terminal::write_input(&id, b"it\r").unwrap();
        wait_for(&second_page, "got-it");

        terminal::close(&id);
        assert_eq!(reattach(page().0), None, "a closed one is not offered");
        let _ = std::fs::remove_dir_all(&data_dir);
    }
}
