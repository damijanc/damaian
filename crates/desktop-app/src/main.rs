#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::env;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use desktop_shell::terminal_page::{self, PageEvent, PageSender};
use desktop_shell::terminal_runs::{self, ChatCommandRun, RunEvent, RunRequest};
use desktop_shell::{ShellOptions, run_server_with_ready};
use serde::Serialize;
use tauri::ipc::Channel;
use tauri::menu::{AboutMetadata, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{Manager, Runtime, Url};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

const SHELL_HOST: &str = "127.0.0.1";
const PREFERRED_SHELL_PORT: u16 = 4765;
const SETTINGS_MENU_ID: &str = "damaian-settings";
const CHECK_FOR_UPDATES_MENU_ID: &str = "damaian-check-for-updates";
const QUIT_MENU_ID: &str = "damaian-quit";

/// Set by the release workflow. A build with no channel is a local developer
/// build, which is a preview by definition. `option_env!` is evaluated at
/// compile time, so the launch environment cannot change what a build reports.
const RELEASE_CHANNEL: &str = match option_env!("DAMAIAN_RELEASE_CHANNEL") {
    Some(channel) => channel,
    None => "preview",
};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DesktopBootstrap {
    api_token: String,
    default_repo: Option<String>,
}

fn main() {
    // A worker is this same executable re-entered (spec 57 §5.2). It never
    // opens a window or starts the shell, so it branches before Tauri.
    let args: Vec<String> = env::args().collect();
    if args.get(1).map(String::as_str) == Some(desktop_shell::WORKER_FLAG) {
        std::process::exit(desktop_shell::run_worker_from_args(args));
    }
    // A session host likewise (spec 110 D1a): one session's work, no window.
    if args.get(1).map(String::as_str) == Some(desktop_shell::SESSION_HOST_FLAG) {
        std::process::exit(desktop_shell::run_session_host_from_args(args));
    }
    // Before any host starts, because hosts and workers learn it from this
    // process. This app has the terminal a chat command runs in (spec 123).
    desktop_shell::enable_chat_commands();
    if let Ok(exe) = env::current_exe() {
        desktop_shell::enable_session_hosts(exe);
    }
    let shell_port = shell_port().unwrap_or_else(|error| {
        eprintln!("{error}");
        std::process::exit(1);
    });
    let shell_options = ShellOptions::new(shell_port, repo_from_args_or_env());
    let bootstrap = DesktopBootstrap {
        api_token: shell_options.api_token.clone(),
        default_repo: shell_options.default_repo.clone(),
    };

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(bootstrap)
        .menu(build_app_menu)
        .on_menu_event(|app, event| {
            if event.id() == SETTINGS_MENU_ID {
                open_settings(app);
            }
            if event.id() == CHECK_FOR_UPDATES_MENU_ID {
                check_for_updates(app);
            }
            if event.id() == QUIT_MENU_ID {
                quit(app);
            }
        })
        .on_window_event(|window, event| {
            // The only window, so closing it quits.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event
                && terminal_runs::terminal_busy()
            {
                api.prevent_close();
                quit(window.app_handle());
            }
        })
        .setup(move |app| {
            // A data directory written by a layout this build cannot read is a
            // startup error the user has to see. Carrying on would serve an
            // empty projects list, which reads as data loss and invites
            // deleting the directory — the one recovery that loses the
            // sessions. `blocking_show` must not run on the main thread, hence
            // the thread. See docs/specs/15_install_and_update_verification.md.
            if let Err(error) = desktop_shell::verify_data_dir_schema() {
                eprintln!("Damaian cannot use its data directory: {error}");
                let handle = app.handle().clone();
                thread::spawn(move || {
                    handle
                        .dialog()
                        .message(&error)
                        .kind(MessageDialogKind::Error)
                        .title("Damaian cannot use its data directory")
                        .blocking_show();
                    handle.exit(1);
                });
                return Ok(());
            }

            let options = shell_options.clone();
            let (ready_tx, ready_rx) = mpsc::channel();
            // The shell serves requests on this thread, so it gets the main
            // thread's stack rather than a spawned thread's 2 MiB default.
            let spawned = desktop_shell::spawn_with_shell_stack("damaian-shell", move || {
                let startup_tx = ready_tx.clone();
                if let Err(error) = run_server_with_ready(options, move |port| {
                    let _ = startup_tx.send(Ok(port));
                }) {
                    let _ = ready_tx.send(Err(error.clone()));
                    eprintln!("Damaian shell server stopped: {error}");
                }
            });
            if let Err(error) = spawned {
                // The closure, and `ready_tx` with it, is dropped, so
                // `ready_rx` below reports the shell never became ready.
                eprintln!("Damaian could not start its shell thread: {error}");
            }

            match ready_rx.recv_timeout(Duration::from_secs(2)) {
                Ok(Ok(port)) => {
                    let shell_url = format!("http://{SHELL_HOST}:{port}/");
                    if let Some(window) = app.get_webview_window("main") {
                        match Url::parse(&shell_url) {
                            Ok(url) => {
                                if let Err(error) = window.navigate(url) {
                                    eprintln!("Damaian shell navigation failed: {error}");
                                }
                            }
                            Err(error) => eprintln!("Damaian shell URL is invalid: {error}"),
                        }
                    } else {
                        eprintln!("Damaian main window was not available for shell navigation");
                    }
                }
                Ok(Err(error)) => eprintln!("Damaian shell did not start: {error}"),
                Err(error) => eprintln!("Damaian shell did not report readiness: {error}"),
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            damaian_desktop_bootstrap,
            terminal_open,
            terminal_reattach,
            terminal_write,
            terminal_resize,
            terminal_close,
            terminal_run
        ])
        .build(tauri::generate_context!())
        .expect("error while building Damaian desktop app")
        .run(|_app, event| {
            // A normal quit (spec 57 §5.3 step 4, spec 110 D6). A crash or
            // `SIGKILL` never gets here; each host's lifeline covers that.
            // Every way to quit ends here, also one that could not ask first.
            if let tauri::RunEvent::Exit = event {
                terminal_runs::stop_all();
                desktop_shell::shutdown_all_hosts();
            }
        });
}

#[tauri::command]
fn damaian_desktop_bootstrap(bootstrap: tauri::State<'_, DesktopBootstrap>) -> DesktopBootstrap {
    bootstrap.inner().clone()
}

/// Streamed pty output/lifecycle messages pushed to the webview over an IPC
/// channel — the low-latency path that replaced HTTP-per-keystroke.
#[derive(Clone, Serialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum TerminalEvent {
    Output { data: String },
    Replay { cols: u16, rows: u16, data: String },
    Exit { code: i32 },
    Busy { busy: bool },
    RunOutput { run_id: String, text: String },
    RunEnded { run: ChatCommandRun },
}

impl From<RunEvent> for TerminalEvent {
    fn from(event: RunEvent) -> Self {
        match event {
            RunEvent::Busy { busy } => Self::Busy { busy },
            RunEvent::Output { run_id, text } => Self::RunOutput { run_id, text },
            RunEvent::Ended { run } => Self::RunEnded { run },
        }
    }
}

impl From<PageEvent> for TerminalEvent {
    fn from(event: PageEvent) -> Self {
        let encoded = |data: Vec<u8>| desktop_shell::base64_encode(&data);
        match event {
            PageEvent::Replay { cols, rows, data } => Self::Replay {
                cols,
                rows,
                data: encoded(data),
            },
            PageEvent::Output(data) => Self::Output {
                data: encoded(data),
            },
            PageEvent::Run(event) => event.into(),
            PageEvent::Exit { code } => Self::Exit { code },
        }
    }
}

fn page_sender(channel: Channel<TerminalEvent>) -> PageSender {
    Box::new(move |event| {
        let _ = channel.send(event.into());
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TerminalOpened {
    id: String,
    cwd: String,
}

#[tauri::command]
fn terminal_open(
    repo: String,
    cols: u16,
    rows: u16,
    on_output: Channel<TerminalEvent>,
) -> Result<TerminalOpened, String> {
    let cwd = desktop_shell::terminal_cwd_for_repo(&repo)?;
    let data_dir = desktop_shell::effective_data_dir()?;
    let id = terminal_page::open(&cwd, cols, rows, &data_dir, page_sender(on_output))?;
    Ok(TerminalOpened {
        id,
        cwd: cwd.to_string_lossy().to_string(),
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TerminalReattached {
    id: String,
    cwd: String,
    busy: bool,
}

/// The open terminal, for a page that was loaded again.
#[tauri::command]
fn terminal_reattach(on_output: Channel<TerminalEvent>) -> Option<TerminalReattached> {
    let open = terminal_page::reattach(page_sender(on_output))?;
    Some(TerminalReattached {
        id: open.id,
        cwd: open.cwd.to_string_lossy().to_string(),
        busy: open.busy,
    })
}

#[tauri::command]
fn terminal_write(id: String, data: String) -> Result<(), String> {
    desktop_shell::terminal::write_input(&id, data.as_bytes())
}

#[tauri::command]
fn terminal_resize(id: String, cols: u16, rows: u16) -> Result<(), String> {
    desktop_shell::terminal::resize(&id, cols, rows)
}

/// Not on the main thread, because a program may take a moment to stop.
#[tauri::command(async)]
fn terminal_close(id: String) {
    desktop_shell::terminal::close(&id);
}

/// The click on **Play** (spec 123). Returns the run's id. Not on the main
/// thread, because a new shell may need seconds for its first prompt.
#[tauri::command(async)]
fn terminal_run(
    id: String,
    session_id: String,
    task_id: String,
    repo: String,
    command: String,
) -> Result<String, String> {
    terminal_runs::start(
        &id,
        &RunRequest {
            session_id,
            task_id,
            repo,
            command,
        },
    )
}

#[derive(Debug, PartialEq, Eq)]
enum QuitStep {
    Quit,
    Ask,
    /// The question is already open.
    Wait,
}

fn quit_step(command_runs: bool, asking: &AtomicBool) -> QuitStep {
    if !command_runs {
        QuitStep::Quit
    } else if asking.swap(true, Ordering::Relaxed) {
        QuitStep::Wait
    } else {
        QuitStep::Ask
    }
}

/// Quits, and asks first while a command runs in the terminal. What runs is
/// stopped on `RunEvent::Exit`.
fn quit<R: Runtime>(app: &tauri::AppHandle<R>) {
    static ASKING: AtomicBool = AtomicBool::new(false);
    match quit_step(terminal_runs::terminal_busy(), &ASKING) {
        QuitStep::Quit => app.exit(0),
        QuitStep::Wait => {}
        QuitStep::Ask => {
            let handle = app.clone();
            app.dialog()
                .message("A command is still running. Quit and stop it?")
                .title("Quit Damaian?")
                .kind(MessageDialogKind::Warning)
                .buttons(MessageDialogButtons::OkCancelCustom(
                    "Quit".to_string(),
                    "Cancel".to_string(),
                ))
                .show(move |confirmed| {
                    ASKING.store(false, Ordering::Relaxed);
                    if confirmed {
                        handle.exit(0);
                    }
                });
        }
    }
}

fn build_app_menu<R: Runtime>(app: &tauri::AppHandle<R>) -> tauri::Result<Menu<R>> {
    #[cfg(target_os = "macos")]
    {
        build_macos_menu(app)
    }

    #[cfg(not(target_os = "macos"))]
    {
        Menu::default(app)
    }
}

#[cfg(target_os = "macos")]
fn build_macos_menu<R: Runtime>(app: &tauri::AppHandle<R>) -> tauri::Result<Menu<R>> {
    let app_name = app.package_info().name.clone();
    let about_metadata = AboutMetadata {
        name: Some(app_name.clone()),
        version: Some(app.package_info().version.to_string()),
        // macOS renders this as "Version <version> (<short_version>)", which is
        // where the channel becomes visible to the user.
        short_version: Some(RELEASE_CHANNEL.to_string()),
        ..Default::default()
    };

    let about = PredefinedMenuItem::about(app, None, Some(about_metadata))?;
    let check_for_updates = MenuItem::with_id(
        app,
        CHECK_FOR_UPDATES_MENU_ID,
        "Check for Updates...",
        true,
        None::<&str>,
    )?;
    let settings = MenuItem::with_id(
        app,
        SETTINGS_MENU_ID,
        "Settings...",
        true,
        Some("CmdOrCtrl+,"),
    )?;
    let services = PredefinedMenuItem::services(app, None)?;
    let hide = PredefinedMenuItem::hide(app, None)?;
    let hide_others = PredefinedMenuItem::hide_others(app, None)?;
    let show_all = PredefinedMenuItem::show_all(app, None)?;
    // Not the system's item: that one ends the app through `terminate:`, which
    // reaches `RunEvent::Exit` but never `ExitRequested`, so it cannot ask.
    let quit = MenuItem::with_id(
        app,
        QUIT_MENU_ID,
        format!("Quit {app_name}"),
        true,
        Some("CmdOrCtrl+Q"),
    )?;
    let app_menu = Submenu::with_items(
        app,
        app_name,
        true,
        &[
            &about,
            &PredefinedMenuItem::separator(app)?,
            &check_for_updates,
            &PredefinedMenuItem::separator(app)?,
            &settings,
            &PredefinedMenuItem::separator(app)?,
            &services,
            &PredefinedMenuItem::separator(app)?,
            &hide,
            &hide_others,
            &show_all,
            &PredefinedMenuItem::separator(app)?,
            &quit,
        ],
    )?;

    let close_window = PredefinedMenuItem::close_window(app, None)?;
    let file_menu = Submenu::with_items(app, "File", true, &[&close_window])?;

    let undo = PredefinedMenuItem::undo(app, None)?;
    let redo = PredefinedMenuItem::redo(app, None)?;
    let cut = PredefinedMenuItem::cut(app, None)?;
    let copy = PredefinedMenuItem::copy(app, None)?;
    let paste = PredefinedMenuItem::paste(app, None)?;
    let select_all = PredefinedMenuItem::select_all(app, None)?;
    let edit_menu = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &undo,
            &redo,
            &PredefinedMenuItem::separator(app)?,
            &cut,
            &copy,
            &paste,
            &PredefinedMenuItem::separator(app)?,
            &select_all,
        ],
    )?;

    let fullscreen = PredefinedMenuItem::fullscreen(app, None)?;
    let view_menu = Submenu::with_items(app, "View", true, &[&fullscreen])?;

    let minimize = PredefinedMenuItem::minimize(app, None)?;
    let maximize = PredefinedMenuItem::maximize(app, None)?;
    let close_window = PredefinedMenuItem::close_window(app, None)?;
    let bring_all_to_front = PredefinedMenuItem::bring_all_to_front(app, None)?;
    let window_menu = Submenu::with_items(
        app,
        "Window",
        true,
        &[
            &minimize,
            &maximize,
            &PredefinedMenuItem::separator(app)?,
            &close_window,
            &PredefinedMenuItem::separator(app)?,
            &bring_all_to_front,
        ],
    )?;

    Menu::with_items(
        app,
        &[&app_menu, &file_menu, &edit_menu, &view_menu, &window_menu],
    )
}

fn open_settings<R: Runtime>(app: &tauri::AppHandle<R>) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.eval("window.dispatchEvent(new Event('damaian-open-settings'))");
        let _ = window.set_focus();
    }
}

fn check_for_updates<R: Runtime>(app: &tauri::AppHandle<R>) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.eval("window.dispatchEvent(new Event('damaian-check-for-updates'))");
        let _ = window.set_focus();
    }
}

fn shell_port() -> Result<u16, String> {
    shell_port_for_status(TcpStream::connect((SHELL_HOST, PREFERRED_SHELL_PORT)).is_ok())
}

fn shell_port_for_status(preferred_port_in_use: bool) -> Result<u16, String> {
    if preferred_port_in_use {
        Err(format!(
            "Damaian desktop shell refuses to start because {SHELL_HOST}:{PREFERRED_SHELL_PORT} is already in use. The Tauri capability is scoped to that exact origin; stop the conflicting process and restart Damaian."
        ))
    } else {
        Ok(PREFERRED_SHELL_PORT)
    }
}

fn repo_from_args_or_env() -> Option<String> {
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--repo" {
            return args.next();
        }
    }
    env::var("DAMAIAN_REPO")
        .ok()
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_port_uses_preferred_port_when_available() {
        assert_eq!(shell_port_for_status(false), Ok(PREFERRED_SHELL_PORT));
    }

    #[test]
    fn shell_port_refuses_fallback_when_preferred_port_is_busy() {
        let error = shell_port_for_status(true).expect_err("busy port should refuse startup");

        assert!(error.contains("already in use"));
        assert!(error.contains("4765"));
    }

    /// A command missing from one of these is refused at run time only.
    #[test]
    fn every_desktop_command_is_declared_allowed_and_documented() {
        let source = include_str!("main.rs");
        let handler = source
            .split_once("tauri::generate_handler![")
            .and_then(|(_, rest)| rest.split_once(']'))
            .map(|(commands, _)| commands)
            .expect("the handler's list");
        let commands: Vec<&str> = handler.split(',').map(str::trim).collect();
        assert!(commands.contains(&"terminal_run"), "{commands:?}");
        let capability: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/default.json")).unwrap();
        for command in commands.into_iter().filter(|command| !command.is_empty()) {
            assert!(
                include_str!("../build.rs").contains(&format!("\"{command}\"")),
                "{command} is not in build.rs"
            );
            let permission = format!("allow-{}", command.replace('_', "-"));
            assert!(
                capability["permissions"]
                    .as_array()
                    .unwrap()
                    .contains(&permission.as_str().into()),
                "{permission} is not in the capability"
            );
            if command.starts_with("terminal_") {
                assert!(
                    include_str!("../../../SECURITY.md").contains(&format!("`{command}`")),
                    "{command} is not in SECURITY.md"
                );
            }
        }
    }

    #[test]
    fn the_page_gets_run_events_under_the_names_it_expects() {
        let json = |event| serde_json::to_value(TerminalEvent::from(event)).unwrap();
        assert_eq!(
            json(RunEvent::Busy { busy: true }),
            serde_json::json!({"type": "busy", "busy": true})
        );
        assert_eq!(
            json(RunEvent::Output {
                run_id: "run-1".to_string(),
                text: "hi".to_string(),
            }),
            serde_json::json!({"type": "runOutput", "runId": "run-1", "text": "hi"})
        );
        assert_eq!(
            serde_json::to_value(TerminalEvent::from(PageEvent::Replay {
                cols: 80,
                rows: 24,
                data: b"hi".to_vec(),
            }))
            .unwrap(),
            serde_json::json!({"type": "replay", "cols": 80, "rows": 24, "data": "aGk="})
        );
        let ended = json(RunEvent::Ended {
            run: ChatCommandRun {
                run_id: "run-1".to_string(),
                task_id: "task-1".to_string(),
                command: "make".to_string(),
                folder: "/work".to_string(),
                state: desktop_shell::terminal_runs::ChatCommandState::Passed,
                exit_code: Some(0),
                started_at_ms: 1_000,
                ended_at_ms: Some(3_000),
                output: "ok".to_string(),
                files_changed: false,
            },
        });
        assert_eq!(ended["type"], "runEnded");
        assert_eq!(ended["run"]["runId"], "run-1");
        assert_eq!(ended["run"]["state"], "passed");
        assert_eq!(ended["run"]["endedAtMs"], 3_000);
    }

    /// Every host learns it from the process that starts it, so it has to be
    /// said before the first one, and never by a worker or host itself.
    #[test]
    fn the_app_says_it_can_run_chat_commands_before_any_host_starts() {
        let source = include_str!("main.rs");
        let call = ["desktop_shell::enable_", "chat_commands();"].concat();
        let at = source.find(&call).expect("the app says so");
        let host_branch = source.find("run_session_host_from_args(args)").unwrap();
        let builder = source.find("tauri::Builder::default()").unwrap();
        assert!(host_branch < at && at < builder);
    }

    /// The system's own Quit item ends the app through `terminate:`, which
    /// never reaches `ExitRequested`, so nothing could ask first.
    #[test]
    fn the_quit_item_is_damaians_own() {
        let source = include_str!("main.rs");
        let system_item = ["PredefinedMenuItem", "::quit("].concat();
        assert!(!source.contains(&system_item));
        assert!(source.contains("event.id() == QUIT_MENU_ID"));
    }

    #[test]
    fn quitting_asks_only_while_a_command_runs_and_only_once() {
        let asking = AtomicBool::new(false);
        assert_eq!(quit_step(false, &asking), QuitStep::Quit);
        assert_eq!(quit_step(true, &asking), QuitStep::Ask);
        assert_eq!(quit_step(true, &asking), QuitStep::Wait);
        // The command ended while the question was open.
        assert_eq!(quit_step(false, &asking), QuitStep::Quit);
        asking.store(false, Ordering::Relaxed);
        assert_eq!(quit_step(true, &asking), QuitStep::Ask);
    }
}
