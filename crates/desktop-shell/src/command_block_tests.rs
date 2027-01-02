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
        "the function, the final step of every answer and a reloaded verification report"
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
/// the usual place for "now push it". It takes the same final step as any other
/// answer, so it also gets its colours and **Start worker**. What is added to
/// the body afterwards must wait for that step, which replaces the body.
#[test]
fn an_answer_after_a_decision_takes_the_same_final_step() {
    let resumed = super::APP_JS
        .match_indices("The answer's Thinking row, live (spec 116 req. 5).")
        .map(|(at, _)| super::APP_JS[..at].lines().rev().nth(1).unwrap_or_default())
        .filter(|line| !line.contains("await finalizeChatMessage("))
        .collect::<Vec<_>>();
    assert_eq!(resumed.len(), 8);
    for line in resumed {
        assert!(line.contains("await finishResumedAnswer("), "{line}");
    }

    let finish = app_js_function("finishResumedAnswer");
    let task = finish.find("target.message.dataset.taskId = payload.taskId");
    let last = finish.find("await finalizeChatMessage(target, text, {");
    assert!(task.is_some() && task < last, "{finish}");
    // The user may have moved on: the answer keeps its own session and project.
    assert!(
        finish.contains("sessionId: payload.sessionId || currentSessionId")
            && finish.contains("chatRepo: answerRepo"),
        "{finish}"
    );
}

/// Found on a real project: the whole report stood as one run of text above its
/// own card. The user's command (spec 122 requirement 14) stays.
#[test]
fn a_report_is_not_shown_twice() {
    let finish = app_js_function("finishResumedAnswer");
    assert!(
        finish.contains("withoutReportCopy(content, payload.verificationReport)"),
        "{finish}"
    );
    let shorten = app_js_function("withoutReportCopy");
    assert!(
        shorten.contains("${verdict.headline}\\n${verdict.detail}\\n"),
        "it finds the copy by the engine's own words: {shorten}"
    );
    assert!(shorten.contains("```run-command"), "{shorten}");
}

/// The final step asks the server to render. A stream that ended before it
/// would let a card's `finally` report the turn as failed.
#[test]
fn a_stream_ends_only_after_its_answer_is_finished() {
    let process = app_js_function("processSseEvent");
    assert!(
        process.contains(r#"if (event === "done") await handlers.done(payload);"#),
        "{process}"
    );
    let stream = app_js_function("streamTurnRequest");
    assert_eq!(stream.matches("await processSseEvent(").count(), 2);
    assert!(stream.contains("await handlers.done(payload);"), "{stream}");
    assert_eq!(
        count("processSseEvent("),
        3,
        "the function and its two waits"
    );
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
    let kept = switch.find("if (!sameProject && !terminalBusy && !commandStarting)");
    assert!(kept.is_some(), "{switch}");
    assert!(kept < switch.find("restartTerminal()"), "{switch}");
    assert!(kept < switch.find("closeTerminalSession()"), "{switch}");
}

/// Spec 126: the commands the user can ask about end with the terminal, so
/// another session of the same project must not replace it.
#[test]
fn another_session_of_the_same_project_keeps_the_terminal() {
    let switch = app_js_function("applyRepositoryState");
    assert!(
        switch.contains("sameProject = Boolean(termId) && termRepo === projectPath"),
        "{switch}"
    );
    // A page that was loaded again learns the project from the terminal itself.
    let start = app_js_function("startTerminalSession");
    let open = start.find("termId = payload.id;").expect("keeps the id");
    assert!(
        start[open..].contains(
            r#"termRepo = reattach ? normalizeProjectPath(payload.cwd || "") : openedFor"#
        ),
        "{start}"
    );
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

/// Requirement 7: the shell and its command outlive the page, so a page that
/// was loaded again takes the open terminal over instead of losing it.
#[test]
fn a_reloaded_page_takes_the_open_terminal_over() {
    assert_eq!(
        count("beforeunload"),
        0,
        "a reload must not stop the command that runs"
    );
    let bootstrap = app_js_function("startBootstrap");
    let taken = bootstrap.find("await reattachTerminal()");
    assert!(taken.is_some(), "{bootstrap}");
    assert!(
        taken < bootstrap.find("setRepository("),
        "opening the project closes a terminal that is not known as busy: {bootstrap}"
    );
    let session = app_js_function("startTerminalSession");
    assert!(
        session.contains(r#"invoke("terminal_reattach""#),
        "{session}"
    );
}

/// The start-up code can run twice in one page. A second takeover, or a new
/// terminal asked for meanwhile, would close the one that is handed over.
#[test]
fn the_open_terminal_is_taken_over_once_and_before_a_new_one_starts() {
    let takeover = app_js_function("reattachTerminal");
    assert!(
        takeover.contains("terminalReattached ??= "),
        "one promise for the whole page: {takeover}"
    );
    assert_eq!(count("reattach: true"), 1);
    let start = app_js_function("startTerminal");
    let waits = start.find("await reattachTerminal()");
    assert!(waits.is_some(), "{start}");
    assert!(waits < start.find("startTerminalSession()"), "{start}");
}

/// The terminal answers some control sequences as if the user had typed it.
/// Those answers were given when the output was new.
#[test]
fn a_replay_types_nothing_into_the_running_command() {
    let create = app_js_function("createTerminalInstance");
    assert!(
        create.contains("if (!termReplaying) sendTerminalInput(data)"),
        "{create}"
    );
}

/// The replayed lines of a run arrive before its session is loaded, which
/// knows the command they belong to.
#[test]
fn a_run_known_only_by_its_output_is_completed_from_the_session() {
    let remember = app_js_function("rememberCommandRuns");
    assert!(
        remember.contains("{ ...run, sessionId, ...(known?.live ? known : {}) }"),
        "{remember}"
    );
    assert!(
        remember.contains("if (run.sessionId && run.sessionId !== sessionId"),
        "{remember}"
    );
}

/// Spec 126 Task 2: a run seen running before a reload still continues when the
/// reloaded session says it passed, and an old passed run opened in a session
/// does not start a turn.
#[test]
fn a_run_that_ended_across_a_reload_is_continued_once() {
    let app = super::APP_JS;
    assert!(
        app.contains(r#"const RUNNING_COMMAND_RUNS_KEY = "damaian:runningCommandRuns";"#),
        "the running ids are kept in sessionStorage"
    );
    let remember = app_js_function("rememberedRunningRuns");
    assert!(
        remember.contains("sessionStorage.getItem(RUNNING_COMMAND_RUNS_KEY)"),
        "{remember}"
    );
    let remember_run = app_js_function("rememberRunningRun");
    assert!(
        remember_run.contains("sessionStorage.setItem(RUNNING_COMMAND_RUNS_KEY"),
        "{remember_run}"
    );

    let track = app_js_function("trackCommandRunEnd");
    assert!(
        track.contains("known?.state === \"running\" || rememberedRunningRuns().has(entry.runId)"),
        "a run remembered as running is one this tab watched: {track}"
    );
    assert!(
        track.contains("if (entry.state === \"passed\" && wasRunning && !entry.carried)"),
        "only a passed run that was running and was not carried continues: {track}"
    );
    assert!(
        track.contains("void maybeContinueAfterRun(entry.runId)"),
        "{track}"
    );
    let remember_runs = app_js_function("rememberCommandRuns");
    assert!(
        remember_runs.contains("trackCommandRunEnd(entry, known)"),
        "{remember_runs}"
    );
    let stored = app_js_function("mergeStoredCommandRuns");
    assert!(
        stored.contains("trackCommandRunEnd(entry, known)"),
        "{stored}"
    );
    let start = app_js_function("runChatCommand");
    assert!(
        start.contains("rememberRunningRun(runId, entry.state === \"running\")"),
        "{start}"
    );
    let event = app_js_function("handleCommandRunEvent");
    assert!(
        event.contains("rememberRunningRun(runId, entry.state === \"running\")"),
        "{event}"
    );

    // A session the user is not looking at is followed too, in its own folder.
    let follow = app_js_function("followStoredCommandRuns");
    assert!(!follow.contains("currentSessionId"), "{follow}");
    let read = app_js_function("readStoredCommandRuns");
    assert!(
        read.contains("waiting.set(run.sessionId, run.repo)"),
        "{read}"
    );
    assert!(
        read.contains("mergeStoredCommandRuns(sessionId, runs, runRepo)"),
        "{read}"
    );
}

/// Spec 126 Task 2: after a reload the button comes from the session's answer
/// (passed, not carried, not being continued now), not from a guess at the
/// switch.
#[test]
fn a_passed_result_without_a_continuation_keeps_its_result_button() {
    let decide = app_js_function("commandRunLookResultShown");
    assert!(
        decide.contains("if (run?.state !== \"passed\") return false;"),
        "{decide}"
    );
    assert!(
        decide.contains(
            "if (continuation === \"starting\" || continuation === \"started\") return false;"
        ),
        "{decide}"
    );
    assert!(decide.contains("return run.carried !== true;"), "{decide}");
    assert!(
        !decide.contains("continuationPolicy"),
        "the switch is not guessed: {decide}"
    );

    let block = app_js_function("createCommandBlock");
    assert!(
        block.contains(r#"lookResult.textContent = "Look at this result";"#),
        "{block}"
    );
    assert!(
        block.contains("lookResult.hidden = !commandRunLookResultShown(run);"),
        "{block}"
    );
    assert!(!block.contains("More about this result"), "{block}");
    assert_eq!(count(r#""Look at this result.""#), 1);
    assert!(!super::APP_JS.contains("commandRunMenu"));

    let continue_run = app_js_function("maybeContinueAfterRun");
    assert!(
        continue_run.contains(
            "if (run?.state !== \"passed\" || run.carried === true || commandRunContinuations.has(runId))"
        ),
        "{continue_run}"
    );
    assert!(
        continue_run.contains("if (!policy.enabled || !sessionIdleForContinuation(run.sessionId))"),
        "{continue_run}"
    );
    assert!(
        continue_run.contains("if (started) run.carried = true;"),
        "{continue_run}"
    );

    let idle = app_js_function("sessionIdleForContinuation");
    for needed in [
        "windowTurnFor(sessionId)",
        "runningTurnStream(sessionId)",
        "runningActionFor(sessionId)",
        "workingSessionsById.has(sessionId)",
        "sessionId === currentSessionId && pendingDecision",
        "session.state === \"needs_you\"",
    ] {
        assert!(idle.contains(needed), "{needed}: {idle}");
    }
}

/// Spec 126 Task 2: a continuation that does not start leaves no line, no
/// failed bubble and no error, and keeps the composer's text, images and
/// focus.
#[test]
fn a_continuation_that_does_not_start_leaves_nothing_behind() {
    let start = app_js_function("startCommandContinuation");
    assert!(
        super::APP_JS.contains(&format!(
            r#"const CONTINUED_AFTER_COMMAND_NOTICE = "{}";"#,
            workspace_engine::CONTINUED_AFTER_COMMAND_NOTICE
        )),
        "the line is the engine's notice"
    );
    let removed = start
        .find("if (!started) {")
        .expect("a turn that did not start is cleaned up");
    let tail = &start[removed..];
    assert!(tail.contains("indicator.finish(\"failed\");"), "{start}");
    assert!(tail.contains("noticeBubble?.message.remove();"), "{start}");
    assert!(
        tail.contains("assistantMessage.message.remove();"),
        "{start}"
    );
    assert!(tail.contains("return false;"), "{start}");
    assert!(
        start
            .find("renderChatMessageError(assistantMessage, error)")
            .is_some(),
        "a started turn reports its own failure"
    );
    assert!(
        start
            .find("renderChatMessageError(assistantMessage, error)")
            .unwrap()
            > removed,
        "a turn that did not start reports no error: {start}"
    );
    assert!(start.contains("continue_run: run.runId,"), "{start}");
    assert!(!start.contains("prompt:"), "no prompt is sent: {start}");
    assert!(start.contains("nothingToContinue() {"), "{start}");

    for untouched in [
        r#"$("chat-prompt")"#,
        "autoGrowPrompt",
        "composerImageDraft",
        "restorePrompt",
        ".focus(",
        "currentSessionId =",
    ] {
        assert!(!start.contains(untouched), "{untouched}: {start}");
    }
    assert!(start.contains("sessionId === currentSessionId"), "{start}");
    assert!(start.contains("turn.adoptSession(sessionId)"), "{start}");
    assert!(
        start.contains("indicator.action.adoptSession(sessionId)"),
        "{start}"
    );
    assert!(
        start.contains("createChatMessage(\"assistant\", \"\")"),
        "{start}"
    );

    let sse = app_js_function("processSseEvent");
    assert!(sse.contains("event === \"nothing_to_continue\""), "{sse}");
}

/// Spec 126 Task 2: the switch is in Settings › Commands and saves its key.
#[test]
fn the_continuation_switch_is_in_settings_commands() {
    let html = super::INDEX_HTML;
    let page = html
        .find(r#"id="settings-page-commands""#)
        .expect("commands page");
    let input = html
        .find(r#"id="continue-after-played-command-input""#)
        .expect("the switch exists");
    let next_page = html
        .find(r#"id="settings-page-shortcuts""#)
        .expect("the page after commands");
    assert!(
        page < input && input < next_page,
        "the switch belongs to Commands"
    );
    assert!(html[page..next_page].contains("Continue when a command I ran has passed"));

    let app = super::APP_JS;
    let listener = app
        .split_once(r#"$("continue-after-played-command-input").addEventListener("change""#)
        .map(|(_, rest)| &rest[..rest.find("\n});").unwrap()])
        .expect("the switch has a change listener");
    assert!(
        listener.contains(r#"key: "continue_after_played_command""#),
        "{listener}"
    );
    let policy = app_js_function("readContinuationPolicy");
    assert!(
        policy.contains(r#"entry.key === "continue_after_played_command""#),
        "{policy}"
    );
    let refresh = app_js_function("refreshContinueAfterPlayedCommand");
    assert!(
        refresh.contains("continuationPolicy = policy;"),
        "{refresh}"
    );
    assert!(
        refresh.contains("input.checked = policy.enabled;"),
        "{refresh}"
    );
    let config = app_js_function("loadConfigFile");
    assert!(
        config.contains("void refreshContinueAfterPlayedCommand();"),
        "{config}"
    );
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
