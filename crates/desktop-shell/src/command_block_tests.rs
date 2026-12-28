//! Spec 123 Task 4 (`docs/specs/123_run_commands_from_chat/proposal.md`
//! requirements 1, 2, 6-11, 13 and 14): the command block in the conversation.
//! As for the other assertions about `app.js`, these read its source, for the
//! parts that hold a promise; the states themselves were driven on the
//! inspection harness, whose session is seeded here.

use super::tests::app_js_function;
use std::path::Path;
use workspace_engine::{ChatCommandRun, ChatCommandState, WorkspaceEngine};

/// Everything that draws a block or runs its command.
const BLOCK_FUNCTIONS: [&str; 8] = [
    "attachCommandBlocks",
    "offerCommandRuns",
    "createCommandBlock",
    "showCommandOutput",
    "commandRunText",
    "runChatCommand",
    "handleCommandRunEvent",
    "askAboutCommandRun",
];

fn count(needle: &str) -> usize {
    super::APP_JS.matches(needle).count()
}

/// Requirement 14: an approval card and an activity row never get a button.
/// Blocks come from an assistant message's own text, before anything else is
/// added to its body.
#[test]
fn only_an_answers_own_code_blocks_get_buttons() {
    assert_eq!(
        count("attachCommandBlocks("),
        3,
        "the function, a finished answer and a resumed one"
    );
    let attach = app_js_function("attachCommandBlocks");
    assert!(
        attach.contains(r#"if (!target.message?.classList.contains("assistant")) return;"#),
        "{attach}"
    );
    assert!(
        attach.contains(r#"target.body.querySelectorAll("pre > code")"#),
        "{attach}"
    );
    assert!(
        attach.contains(r#"code.className === "language-worker-prompt""#),
        "a worker prompt keeps its own actions: {attach}"
    );
    assert!(
        attach.contains(r#"code.className === "language-run-command""#),
        "exactly this mark: {attach}"
    );
    let finalize = app_js_function("finalizeChatMessage");
    let html = finalize.find("target.body.innerHTML = payload.html;");
    assert!(html < finalize.find("attachCommandBlocks("), "{finalize}");
    assert_eq!(count(r#""Run in terminal""#), 1);
}

/// Requirement 1: no buttons while an answer streams, nor on a block that a
/// stopped answer left open. Half a command must not be runnable.
#[test]
fn a_block_gets_buttons_only_once_it_is_complete() {
    assert!(!app_js_function("updateChatMessage").contains("attachCommandBlocks"));
    let attach = app_js_function("attachCommandBlocks");
    assert!(
        attach.contains("endsInsideCodeBlock(content) ? codes.at(-1) : null"),
        "{attach}"
    );
}

/// The answer after an approval, a question or a check is streamed too, and is
/// the usual place for "now push it". It does not pass `finalizeChatMessage`.
#[test]
fn an_answer_after_a_decision_gets_its_command_blocks_without_a_reload() {
    let resumed = super::APP_JS
        .match_indices("The answer's Thinking row, live (spec 116 req. 5).")
        .map(|(at, _)| &super::APP_JS[..at])
        .filter(|before| {
            let last_lines = before.lines().rev().take(4).collect::<String>();
            !last_lines.contains("finalizeChatMessage(")
        })
        .collect::<Vec<_>>();
    assert_eq!(resumed.len(), 8);
    for before in resumed {
        let line = before.lines().rev().nth(1).unwrap_or_default();
        assert!(line.contains("finishResumedAnswer("), "{line}");
    }
}

/// The global constraint: output is untrusted text.
#[test]
fn command_output_enters_the_page_as_text_only() {
    let show = app_js_function("showCommandOutput");
    assert!(show.contains("output.textContent = text;"), "{show}");
    for name in BLOCK_FUNCTIONS {
        let body = app_js_function(name);
        for markup in ["innerHTML", "insertAdjacentHTML", "renderMarkdown"] {
            assert!(!body.contains(markup), "{name} uses {markup}");
        }
    }
}

/// The page asks the engine and shows its answer. It neither reads the command
/// nor words a reason.
#[test]
fn the_page_holds_no_rule_about_which_command_may_run() {
    let offer = app_js_function("offerCommandRuns");
    assert!(offer.contains(r#""/api/chat-commands""#), "{offer}");
    for name in BLOCK_FUNCTIONS {
        let body = app_js_function(name);
        for rule in [
            "command.includes",
            "command.startsWith",
            "command.match",
            "command.trim",
            ".test(command",
            "Blocked",
            "credential",
        ] {
            assert!(!body.contains(rule), "{name} decides by itself: {rule}");
        }
    }
}

/// Only a click starts a command: not the model, not a reload.
#[test]
fn a_command_starts_in_one_place_and_only_from_the_play_button() {
    assert_eq!(count(r#""terminal_run""#), 1);
    assert!(app_js_function("runChatCommand").contains(r#""terminal_run""#));
    assert_eq!(count("runChatCommand("), 2, "the function and the button");
    let block = app_js_function("createCommandBlock");
    let click = block
        .split_once(r#"play.addEventListener("click", () => {"#)
        .map(|(_, rest)| &rest[..rest.find("});").unwrap()])
        .expect("the play button's click");
    assert!(click.contains("runChatCommand("), "{click}");
}

/// Requirement 13.
#[test]
fn without_the_desktop_app_a_block_only_copies() {
    let attach = app_js_function("attachCommandBlocks");
    assert!(attach.contains("canRunChatCommands()"), "{attach}");
    let can = app_js_function("canRunChatCommands");
    assert!(can.contains("__TAURI__"), "{can}");
}

/// Requirement 9: the page sends a sentence. The engine adds the run.
#[test]
fn asking_about_a_run_sends_no_output() {
    let ask = app_js_function("askAboutCommandRun");
    assert!(ask.contains("sendChatPrompt({ prompt,"), "{ask}");
    assert!(!ask.contains("output"), "{ask}");
    assert_eq!(count(r#""Look at why this failed.""#), 1);
    assert_eq!(count(r#""Look at this result.""#), 1);
}

/// Requirements 6 and 7: a run starts a hidden terminal, and only the user's
/// own button opens the panel.
#[test]
fn a_run_does_not_open_the_panel() {
    for name in ["runChatCommand", "startTerminal", "handleCommandRunEvent"] {
        assert!(!app_js_function(name).contains("setTerminalOpen"), "{name}");
    }
    let create = app_js_function("createTerminalInstance");
    assert!(
        create.contains("cols: 80") && create.contains("rows: 24"),
        "{create}"
    );
    assert!(
        !create.contains("term.open("),
        "drawn when the panel first opens: {create}"
    );
}

/// In a window up to 1100px wide the page itself scrolls, and the panel sits
/// below the whole conversation.
#[test]
fn show_terminal_brings_the_panel_into_view() {
    let block = app_js_function("createCommandBlock");
    let open = block.find("setTerminalOpen(true)").expect("opens it");
    let shown = block.find(r#"$("terminal-panel").scrollIntoView("#);
    assert!(shown > Some(open), "{block}");
}

/// Requirement 10, and requirement 8 for a session of another project.
#[test]
fn a_busy_terminal_is_only_replaced_when_the_user_says_so() {
    let click = super::APP_JS
        .split_once(r#"$("terminal-new-btn").addEventListener("click""#)
        .map(|(_, rest)| &rest[..rest.find("\n});").unwrap()])
        .expect("the + button's click");
    let asks = click.find("terminalBusy &&").expect("it asks first");
    assert!(click[asks..].contains("confirmDialog("), "{click}");
    assert!(Some(asks) < click.find("restartTerminal()"), "{click}");

    let switch = app_js_function("applyRepositoryState");
    let kept = switch.find("if (!terminalBusy && !commandStarting)");
    assert!(kept.is_some(), "{switch}");
    assert!(kept < switch.find("restartTerminal()"), "{switch}");
    assert!(kept < switch.find("closeTerminalSession()"), "{switch}");
}

/// Requirement 11: the runs are known before the messages are drawn. The end of
/// a run stopped with its terminal comes after that terminal was replaced.
#[test]
fn stored_and_late_results_reach_their_block() {
    let load = app_js_function("loadSession");
    let known = load.find("rememberCommandRuns(currentSessionId, payload.chatCommandRuns");
    assert!(known.is_some(), "{load}");
    assert!(known < load.find("renderMessages("), "{load}");

    let start = app_js_function("startTerminalSession");
    let event = start.find("handleCommandRunEvent(message)");
    assert!(event.is_some(), "{start}");
    assert!(event < start.find("if (seq !== termSessionSeq"), "{start}");
}

/// A session whose answers show the block in every state, for
/// `serves_the_ui_for_manual_inspection`. Returns its id.
pub(super) fn command_block_session(
    engine: &WorkspaceEngine,
    repository_id: &str,
    repo: &Path,
) -> String {
    let store = &engine.session_store;
    let session = store
        .create_session(repository_id, "Commands to run")
        .unwrap();
    let task = store
        .create_task(&session.id, "what is left to do?", "mock", "mock")
        .unwrap();
    let say = |role: &str, text: &str| {
        store
            .append_message(&session.id, Some(&task.id), role, text)
            .unwrap();
    };
    say("user", "What is left to do?");
    let commands = [
        "git push",
        "git merge feature",
        "npm test",
        "make deploy",
        "make lint",
        "npm start",
    ];
    let marked = commands
        .map(|command| format!("```run-command\n{command}\n```\n"))
        .join("\n");
    say(
        "assistant",
        &format!(
            "Run the example:\n\n```run-command\nfor i in {{1..10}}; do echo \"test $i\"; done\n```\n\n\
             These ran before, except the first:\n\n{marked}\n\
             A long one:\n\n```run-command\ncargo nextest run --workspace --locked --no-fail-fast \
             && cargo clippy --workspace --all-targets --locked -- -D warnings && npm run lint:web\n```\n\n\
             These have no Play:\n\n```run-command\ngit reset --hard\n```\n\n\
             ```run-command\ngit checkout <name>\n```\n\n```run-command\ngit add .\ngit push\n```\n\n\
             To undo a commit:\n\n```bash\ngit revert HEAD\n```\n\n\
             ```worker-prompt\nTidy the tests\n```\n"
        ),
    );
    let run = |command: &str, state, exit_code, seconds: u128, output: &str| ChatCommandRun {
        run_id: format!("run-{}", command.replace(' ', "-")),
        task_id: task.id.clone(),
        command: command.to_string(),
        folder: repo.to_string_lossy().to_string(),
        state,
        exit_code,
        started_at_ms: 1_000,
        ended_at_ms: (state != ChatCommandState::Unknown).then_some(1_000 + seconds * 1_000),
        output: output.to_string(),
        files_changed: command == "npm test",
    };
    let lines = (1..=40).map(|n| format!("test {n}\n")).collect::<String>();
    for run in [
        run(
            "git merge feature",
            ChatCommandState::Passed,
            Some(0),
            20,
            &lines,
        ),
        run(
            "npm test",
            ChatCommandState::Failed,
            Some(1),
            47 * 60,
            "1 failed: <b>upload</b> retries once\n",
        ),
        run("make deploy", ChatCommandState::Stopped, None, 72, ""),
        run("make lint", ChatCommandState::Passed, Some(0), 0, ""),
        run("npm start", ChatCommandState::Unknown, None, 0, ""),
    ] {
        store
            .append_chat_command_run(&session.id, &run, &engine.scanner)
            .unwrap();
    }
    session.id
}
