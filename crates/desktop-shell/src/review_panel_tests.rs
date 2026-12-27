//! Spec 120 Tasks 2 to 5 (`docs/specs/120_patch_review_panel/proposal.md`
//! requirements 1-19): the review panel, the lines of decided patches
//! and the question a rejection asks. As for the other assertions about `app.js`, these read its source; the behaviour itself was driven on
//! the inspection harness (the task's progress row).

use super::tests::app_js_function;
use std::fs;
use std::path::Path;
use workspace_engine::{
    CancelToken, Config, MockModelAdapter, ModelAdapter, ModelRequest, ModelRun, ToolCall,
};

/// The model name that selects [`InspectionModel`] on the inspection harness.
pub(super) const INSPECTION_MODEL: &str = "patch-review-inspection";

/// Answers a chat turn whose prompt names a scenario ("scenario: long") with
/// that patch, or with a command to approve ("scenario: command"), so the
/// harness can raise a live one: a decision waiting when the server starts is
/// reattached as a recovery card instead.
struct InspectionModel;

/// `chat_model_adapter`'s test hook.
pub(super) fn inspection_adapter_for(config: &Config) -> Option<Box<dyn ModelAdapter>> {
    (config.model_name == INSPECTION_MODEL).then(|| Box::new(InspectionModel) as _)
}

fn numbered(lines: usize, edit: impl Fn(usize) -> Option<String>) -> String {
    (1..=lines)
        .map(|n| edit(n).unwrap_or_else(|| format!("// line {n}")) + "\n")
        .collect()
}

/// The files the scenarios change.
pub(super) fn write_inspection_files(repo: &Path) {
    fs::create_dir_all(repo.join("panel")).unwrap();
    for name in ["client.rs", "server.rs", "config.rs"] {
        fs::write(repo.join("panel").join(name), numbered(300, |_| None)).unwrap();
    }
}

fn scenario_files(prompt: &str) -> Vec<(&'static str, String)> {
    let changed = |n: usize| {
        n.is_multiple_of(3)
            .then(|| format!("fn changed_{n}() {{}}"))
    };
    // Three separate hunks.
    let hunks = |n: usize| {
        [10, 100, 200]
            .contains(&n)
            .then(|| format!("fn changed_{n}() {{}}"))
    };
    if prompt.starts_with("scenario: long") {
        vec![
            ("panel/client.rs", numbered(300, hunks)),
            ("panel/server.rs", numbered(300, changed)),
            ("panel/config.rs", numbered(300, changed)),
        ]
    } else if prompt.starts_with("scenario: secret") {
        // Assembled here so this file holds nothing that looks like a key.
        let key = format!("const KEY: &str = \"{}{}\";", "AKIA", "QWERTYUIOPASDFGH");
        vec![(
            "panel/config.rs",
            numbered(300, |n| (n == 5).then(|| key.clone())),
        )]
    } else if prompt.starts_with("scenario: two") {
        vec![
            ("panel/client.rs", numbered(300, hunks)),
            (
                "panel/server.rs",
                numbered(300, |n| (n == 50).then(|| "fn served() {}".to_string())),
            ),
        ]
    } else {
        Vec::new()
    }
}

impl ModelAdapter for InspectionModel {
    fn stream_response(
        &mut self,
        request: &ModelRequest,
        cancel: &CancelToken,
        on_token: &mut dyn FnMut(&str),
        on_wait: &mut dyn FnMut(u64),
    ) -> workspace_engine::Result<ModelRun> {
        let prompt = request
            .messages
            .last()
            .filter(|message| message.role != "tool")
            .and_then(|_| request.messages.iter().rfind(|m| m.role == "user"))
            .and_then(|message| {
                message
                    .content
                    .rfind("scenario: ")
                    .map(|at| &message.content[at..])
            })
            // The last one named: a prompt also carries the turns before it.
            .unwrap_or_default();
        let files = scenario_files(prompt);
        let (answer, calls) = if prompt.starts_with("scenario: command") {
            let call = ToolCall {
                id: "call_inspection".to_string(),
                name: "run_command".to_string(),
                arguments_json: r#"{"command":"touch panel/made.txt","reason":"Write a marker."}"#
                    .to_string(),
            };
            (String::new(), vec![call])
        } else if files.is_empty() {
            ("Done.".to_string(), Vec::new())
        } else {
            let files: Vec<_> = files
                .into_iter()
                .map(|(path, content)| serde_json::json!({ "path": path, "content": content }))
                .collect();
            let arguments = serde_json::json!({
                "summary": "Retry uploads on 503 and make the limit a setting",
                "files": files,
            });
            let call = ToolCall {
                id: "call_inspection".to_string(),
                name: "propose_patch".to_string(),
                arguments_json: arguments.to_string(),
            };
            (String::new(), vec![call])
        };
        MockModelAdapter::new_sequence_with_tool_calls(vec![answer], vec![calls])
            .stream_response(request, cancel, on_token, on_wait)
    }
}

/// `name`'s body inside `outer`, for the functions a review closes over.
fn inner<'a>(outer: &'a str, name: &str) -> &'a str {
    let start = outer
        .find(&format!("function {name}("))
        .unwrap_or_else(|| panic!("no inner function {name}"));
    let rest = &outer[start..];
    &rest[..rest.find("\n  }\n").expect("the function ends")]
}

/// Requirement 6: opening the panel moves no focus and selects nothing. Only
/// the user's own Show and Open may, and a panel that replaces another keeps
/// the focus that was already inside.
#[test]
fn opening_the_panel_by_itself_never_moves_the_focus() {
    let present = app_js_function("presentPatchReview");
    assert!(!present.contains("focus("), "{present}");
    let show = app_js_function("showPatchReview");
    assert_eq!(show.matches("focus(").count(), 1, "{show}");
    assert!(show.contains("if (hadFocus) $(\"review-panel\").focus("));
    let append = app_js_function("appendProposals");
    assert!(
        append.contains("pendingCard === reviewToOpen.line) presentPatchReview(reviewToOpen);"),
        "only the patch the session waits on opens by itself: {append}"
    );
}

/// Global constraint: hiding, closing or replacing the panel decides nothing.
#[test]
fn hiding_the_panel_decides_nothing() {
    for name in [
        "hidePatchReview",
        "showPatchReview",
        "leavePatchReview",
        "wireReviewPanel",
    ] {
        let body = app_js_function(name);
        for forbidden in ["api(", "settlePendingDecision", "onResolved"] {
            assert!(!body.contains(forbidden), "{name} has {forbidden}: {body}");
        }
    }
}

/// Requirement 8: the panel never shows one session's patch in another, and
/// the Workers board hides it.
#[test]
fn the_panel_belongs_to_its_session() {
    let load = app_js_function("loadSession");
    let leave = load
        .find("leavePatchReview(sessionId);")
        .expect("loading a session leaves the other's review");
    assert!(leave < load.find("await ").unwrap(), "before any wait");
    assert!(app_js_function("clearChat").contains("leavePatchReview(null);"));
    assert!(app_js_function("openWorkersBoard").contains("leavePatchReview(null);"));
    let present = app_js_function("presentPatchReview");
    assert!(
        present.contains("workersBoardOpen || review.sessionId !== currentSessionId"),
        "{present}"
    );
}

/// Requirement 4: a single hunk's tick reaches the footer, and an apply sends
/// the selection as it was at the click.
#[test]
fn the_counts_follow_single_hunks_and_an_apply_sends_the_ticks() {
    assert!(app_js_function("renderHunks").contains("onToggle(hunk);"));
    let review = app_js_function("createPatchReview");
    assert!(inner(review, "renderFile").contains("renderHunks(file, onHunk, hunkBoxes)"));
    assert!(inner(review, "selectionChanged").contains("updateCounts();"));
    assert!(inner(review, "applySelected").contains("runApply(snapshotSelection(paths))"));
    // A tick after a secret warning withdraws it: "Apply anyway" must not send
    // a selection that is no longer the one shown.
    assert!(inner(review, "selectionChanged").contains("state.secrets = null;"));
}

/// §5.2: an applied file stays in the review, with the hunks that were sent.
#[test]
fn an_applied_file_stays_in_the_review() {
    let review = app_js_function("createPatchReview");
    let mark = inner(review, "markFiles");
    assert!(mark.contains("file.state = nextState;"), "{mark}");
    assert!(mark.contains("sent.includes(hunk.id)"), "{mark}");
    assert!(!review.contains("state.files = "), "{review}");
    // A redraw leaves the conversation where the user scrolled it.
    assert!(!review.contains("chat-log"), "{review}");
}

/// Requirement 5 and design O4: after a secret warning no button is filled.
#[test]
fn a_secret_warning_leaves_no_filled_button() {
    let review = app_js_function("createPatchReview");
    let footer = inner(review, "renderFooter");
    let branch = &footer[footer.find("} else if (state.secrets) {").unwrap()..];
    let branch = &branch[..branch.find("} else {").unwrap()];
    assert!(
        branch.contains("\"Cancel\", \"btn-sm btn-quiet\""),
        "{branch}"
    );
    assert!(branch.contains("\"Apply anyway\", \"btn-sm\""), "{branch}");
    assert!(!branch.contains("btn-primary"), "{branch}");
    assert!(branch.contains("allowSecrets: true"), "{branch}");
}

/// §5.6: a verification starts only when the engine says one is due, and the
/// one-shot source never starts one.
#[test]
fn a_verification_starts_only_when_it_is_due() {
    let append = app_js_function("appendProposals");
    assert!(
        append.contains("return verificationDue ? verifyReviewedPatch("),
        "{append}"
    );
    let review = app_js_function("createPatchReview");
    assert_eq!(
        review
            .matches("reportResolvedIfSettled(result.verificationDue)")
            .count(),
        2,
        "apply and reject both pass the engine's answer on"
    );
    let one_shot = app_js_function("proposePatchFromChat");
    assert!(
        !one_shot.contains("startVerification") && !one_shot.contains("verifyReviewedPatch"),
        "{one_shot}"
    );
    // A rejected patch leaves nothing to verify, in a worker's session either.
    let worker = app_js_function("renderWorkerApproval");
    assert!(
        worker.contains("verificationDue ? verifyWorker(view) : null"),
        "{worker}"
    );
}

/// Requirement 15: the open panel is the waiting patch's home, and Show opens
/// it and takes the focus.
#[test]
fn the_composer_slot_points_to_the_panel() {
    let entry = app_js_function("composerStatusEntry");
    assert!(entry.contains("decision && !reviewShown &&"), "{entry}");
    let focus = app_js_function("focusPendingDecision");
    let show = focus.find("showPatchReview(review);").expect("Show opens");
    let take = focus.find("$(\"review-panel\").focus(").expect("focuses");
    assert!(show < take, "{focus}");
}

/// Requirement 9 and §5.1: the width is the user's, the conversation keeps
/// 420px, and every rule that sets `display` has its `[hidden]` rule.
#[test]
fn the_panel_has_a_width_a_narrow_form_and_hides() {
    let css = super::STYLE_CSS;
    assert!(css.contains("clamp(380px, var(--review-panel-width, 540px)"));
    for rule in [
        ".review-panel[hidden]",
        ".review-panel-footer[hidden]",
        ".review-line[hidden]",
    ] {
        assert!(css.contains(rule), "{rule}");
    }
    let narrow = &css[css.find("@media (max-width: 1100px)").unwrap()..];
    let narrow = &narrow[..narrow.find("@media (max-width: 760px)").unwrap()];
    assert!(narrow.contains("width: min(620px, 100%);"), "{narrow}");
    let wire = app_js_function("wireReviewPanel");
    for needle in [
        "localStorage.getItem(reviewPanelWidthStorageKey)",
        "setPointerCapture(event.pointerId)",
        "\"ArrowLeft\"",
        "\"dblclick\"",
    ] {
        assert!(wire.contains(needle), "wireReviewPanel lacks {needle}");
    }
}

/// Beside the open panel the composer has 396px: the model, effort and send
/// controls wrap as one piece, or the model id is squeezed to "g..".
#[test]
fn the_composer_row_wraps_beside_the_panel() {
    let group = super::INDEX_HTML
        .split("class=\"composer-send-group\"")
        .nth(1)
        .expect("the group");
    let send = group.find("id=\"ask-btn\"").expect("send is in the group");
    assert!(group[..send].contains("id=\"chat-model-menu\""));
    let row = super::STYLE_CSS
        .split("\n.composer-actions {")
        .nth(1)
        .and_then(|rest| rest.split('}').next())
        .expect("the row's rule");
    assert!(row.contains("flex-wrap: wrap"), "{row}");
}

/// Requirement 10: one function writes the line's states and texts, for the
/// live review and for a reloaded session.
#[test]
fn one_function_writes_every_patch_line() {
    let line = app_js_function("createPatchLine");
    assert!(line.contains("describePatchLine(files)"), "{line}");
    assert!(app_js_function("createPatchReview").contains("patchLine.sync("));
    assert!(app_js_function("renderPatchLines").contains("line.sync(patch.files);"));
    assert_eq!(super::APP_JS.matches("describePatchLine(").count(), 2);

    let describe = app_js_function("describePatchLine");
    for needle in [
        "`Review the patch · ${count(waiting)}${changes(waiting)}`",
        "`applied ${count(applied)}`",
        "`rejected ${count(rejected)}`",
        "`rolled back ${count(rolledBack)}`",
        "`${count(undecided)} not decided`",
        "text: `${words}${changes(applied)}`",
        "[\"rolled_back\", \"↩\"]",
    ] {
        assert!(describe.contains(needle), "{needle} in {describe}");
    }
    // A patch that can no longer be read has no counts: a shorter line.
    assert!(describe.contains("file.additions == null"), "{describe}");
}

/// Requirement 13: a redraw of the conversation (a verification that found no
/// check to run ends in one) draws the decided lines again, and keeps the
/// review this window settled, whose hook warning is not in the log.
#[test]
fn a_redraw_keeps_the_decided_lines() {
    let load = app_js_function("loadSession");
    let messages = load.find("renderMessages(").unwrap();
    let lines = load.find("renderPatchLines(").expect("lines are drawn");
    assert!(messages < lines, "the bubbles they follow come first");
    let render = app_js_function("renderPatchLines");
    let known = render.find("settledPatchReview(patch.patchId)").unwrap();
    let pending = render.find("file.state === \"pending\"").unwrap();
    assert!(known < pending, "{render}");
    // Another session's reviews are forgotten with it.
    assert!(app_js_function("leavePatchReview").contains("patchReviewsById.delete(patchId);"));
}

/// Requirement 11: View shows the live review when there is one, asks the
/// engine otherwise, and sends nothing that decides.
#[test]
fn view_reads_a_patch_only_when_the_window_has_none() {
    let open = app_js_function("openPatchLine");
    let live = open.find("patchReviewsByLine.get(element)").unwrap();
    let read = open.find("/api/patch-review?").expect("reads the patch");
    assert!(live < read, "{open}");
    assert!(open.contains("{ viewedLine: line }"), "{open}");
    assert!(open.contains("!element.isConnected"), "{open}");
    assert!(!open.contains("form("), "{open}");
    // Changes left out are marked in an applied and in a rolled back file.
    assert!(
        app_js_function("renderHunks")
            .contains("[\"applied\", \"rolled_back\"].includes(file.state) && !hunk.selected")
    );
}

/// Requirement 10: a newer decision leaves the rest of the patch undecided.
#[test]
fn a_replaced_patch_no_longer_waits() {
    let set = app_js_function("setPendingDecision");
    assert!(
        set.contains(
            "if (decision && replaced && replaced.patchId !== decision.cardId) replaced.stopWaiting();"
        ),
        "{set}"
    );
    let review = app_js_function("createPatchReview");
    assert!(inner(review, "stopWaiting").contains("file.state = \"undecided\";"));
}

/// Requirement 12: Rollback is one file of a decided patch, through the
/// existing route, and what it answers is shown beside that file.
#[test]
fn rollback_is_per_file_and_a_refusal_stays_beside_it() {
    let review = app_js_function("createPatchReview");
    let file = inner(review, "renderFile");
    assert!(
        file.contains("file.state === \"applied\" && isSettled() && patchRepo"),
        "{file}"
    );
    assert!(file.contains("notice(file.rollbackNote.title)"), "{file}");
    let rollback = inner(review, "rollbackFile");
    for needle in [
        "\"/api/rollback-patch\"",
        "paths: file.path",
        "file.state = \"rolled_back\";",
        "message: error.message",
    ] {
        assert!(rollback.contains(needle), "{needle} in {rollback}");
    }
    // A worker's files are in its own checkout.
    assert!(app_js_function("loadSession").contains("patchRepoFor(currentSessionId)"));
}

/// Requirements 17 and 19: Reject opens the question only when it would end
/// the whole patch with nothing applied, and never in a worker's session. The
/// question itself rejects nothing.
#[test]
fn rejecting_a_whole_patch_asks_first() {
    let review = app_js_function("createPatchReview");
    let reject = inner(review, "rejectSelected");
    let at_once = reject
        .find("if (inWorker || !rejectsWholePatch()) {")
        .expect("the cases that are not asked");
    let asks = reject.find("state.asking = true;").expect("the question");
    let focus = reject.find("changesInput.focus(").expect("takes the focus");
    assert!(at_once < asks && asks < focus, "{reject}");
    assert!(!reject[asks..].contains("runReject"), "{reject}");
    assert!(!reject.contains("api("), "{reject}");
    assert!(reject.contains("Boolean(workerView) || isWorkerSession(review.sessionId)"));
    assert!(
        inner(review, "rejectsWholePatch").contains(
            r#"file.state === "rejected" || (file.state === "pending" && file.selected)"#
        )
    );

    let footer = inner(review, "renderFooter");
    assert!(
        footer.contains("(backButton, selectionText, rejectOnlyButton, sendButton)"),
        "{footer}"
    );
    assert!(review.contains(r#"footerButton("Send", "btn-sm btn-primary""#));
    assert!(review.contains(r#"footerButton("Reject only", "btn-sm", () => void runReject())"#));
    assert!(inner(review, "updateCounts").contains("|| !changesInput.value.trim();"));
    // Unticking a file while it is open leaves a file waiting, so it closes.
    assert!(inner(review, "selectionChanged").contains("state.asking && !rejectsWholePatch()"));
    assert!(super::STYLE_CSS.contains(".review-panel-changes[hidden] {\n  display: none;"));
}

/// §5.6 and acceptance 18: reject, settle the card, then one turn. A failed
/// rejection ends it with the text kept; a turn that cannot start keeps the
/// text beside the reason.
#[test]
fn send_rejects_then_settles_then_starts_one_turn() {
    let review = app_js_function("createPatchReview");
    let run = inner(review, "runReject");
    let reject = run.find("\"/api/reject-patch-files\"").unwrap();
    let settle = run.find("await reportResolvedIfSettled(").unwrap();
    let failed = run.find("showError(").unwrap();
    let send = run.find("await sendChanges();").expect("then it sends");
    assert!(reject < settle && settle < failed && failed < send, "{run}");
    assert!(run[failed..send].contains("return;"), "{run}");
    // Waited for, because a repair's verification and a reattached patch's
    // close-out take the session's lane.
    assert!(inner(review, "reportResolvedIfSettled").contains("await onResolved"));
    assert!(app_js_function("verifyReviewedPatch").contains("await startVerification("));
    assert!(
        app_js_function("createReattachedApprovalCard")
            .contains(r#"return resolveReattachedApproval(approval, "resolved");"#)
    );

    let request = inner(review, "requestChanges");
    assert_eq!(request.matches("sendChatPrompt(").count(), 1, "{request}");
    for needle in [
        "form({ repo: patchRepo, patch_id: state.patchId, changes })",
        "if (!result.prompt) return result.reason",
        "result.sessionId !== currentSessionId",
        "prompt: result.prompt,",
        "notice: result.notice,",
        "return error.message",
    ] {
        assert!(request.contains(needle), "{needle} in {request}");
    }
    let sent = inner(review, "sendChanges");
    assert!(
        sent.contains("if (!message) changesInput.value = \"\";"),
        "only sent text is cleared: {sent}"
    );
    assert!(inner(review, "updateCounts").contains("\"Send again\""));
    // Leaving the session does not lose it, and a turn Damaian starts does not
    // empty the prompt box.
    assert!(app_js_function("leavePatchReview").contains("!review.hasUnsentChanges()"));
    assert!(app_js_function("sendChatPrompt").contains("if (!options.notice) {"));
}

/// Requirement 14: a change refreshes the repo bar and says nothing in the
/// conversation.
#[test]
fn a_change_adds_no_git_status_message() {
    let refresh = app_js_function("refreshRepoBarAfterChange");
    assert!(refresh.contains("applyRepoBarStatus("), "{refresh}");
    assert!(!refresh.contains("appendChatMessage"), "{refresh}");
    assert!(!super::APP_JS.contains("Git status: "));
    let review = app_js_function("createPatchReview");
    assert_eq!(
        review.matches("await refreshRepoBarAfterChange(").count(),
        2
    );
}

/// Requirement 16: the panel is the only review. No source places one inside
/// the conversation, and each opens the panel itself.
#[test]
fn every_patch_source_uses_the_panel() {
    assert!(!super::APP_JS.contains("createPatchPreview"));
    assert!(!super::APP_JS.contains("patch-preview"));
    assert!(!include_str!("../static/style.css").contains(".patch-preview"));
    for source in ["renderWorkerApproval", "proposePatchFromChat"] {
        let body = app_js_function(source);
        assert!(body.contains("createPatchReview("), "{source}");
        assert!(body.contains("presentPatchReview(review)"), "{source}");
    }
    // A reattached patch opens once its card is in place: framed as the
    // session's decision, or, in a worker's session, which has none, after
    // the cards.
    let card = app_js_function("createReattachedApprovalCard");
    assert!(card.contains("wrapper.append(review.line);"), "{card}");
    for placed in ["restorePendingDecision", "renderRecoveryPrompts"] {
        let body = app_js_function(placed);
        assert!(body.contains("presentPatchReview(review)"), "{placed}");
    }
}

/// A worker's checkout is its worktree: apply, reject, View and Rollback all
/// take it from the same place, and never fall back to the source checkout.
#[test]
fn a_workers_patch_is_decided_in_its_own_checkout() {
    let home = app_js_function("patchRepoFor");
    assert!(
        home.contains("if (!isWorkerSession(sessionId)) return repo();"),
        "{home}"
    );
    assert!(home.contains("?.worktree || \"\""), "{home}");
    assert!(
        app_js_function("createReattachedApprovalCard")
            .contains("patchRepoFor(approval.sessionId)")
    );
    assert!(
        app_js_function("openPatchLine")
            .contains("/api/patch-review?repo=${encodeURIComponent(patchRepo || repo())}")
    );
}

/// The progress feed never learns what was decided about a worker's patch, so
/// the window's review, the session's log and a reattached card are asked, and
/// a decided file is not offered again.
#[test]
fn a_decided_worker_patch_is_not_offered_again() {
    let shows = app_js_function("workerApprovalToShow");
    assert!(
        shows.contains("workerPatchWaits(approval.proposal.patchId)"),
        "{shows}"
    );
    let waits = app_js_function("workerPatchWaits");
    assert!(
        waits.contains("if (settledPatchReview(patchId)) return false;"),
        "{waits}"
    );
    assert!(waits.contains("reattachedApprovals.some("), "{waits}");
    assert!(waits.contains("file.state === \"pending\""), "{waits}");
    assert!(app_js_function("renderWorkerApproval").contains("withDecidedStates(proposal)"));
    assert!(
        app_js_function("createReattachedApprovalCard")
            .contains("withDecidedStates(approval.payload)")
    );
    // The states come from the session read, before any card is drawn from them.
    assert!(app_js_function("loadSession").contains("openSessionPatches = payload.patches || [];"));
}

/// What a worker waited on is over: its card goes, a patch's line stays as the
/// record. Nobody decided the rest, so nothing is sent for it.
#[test]
fn a_workers_line_stays_when_its_wait_is_over() {
    let retire = app_js_function("retireWorkerApproval");
    let kept = retire
        .find("if (!review.isWaiting()) return;")
        .expect("a settled line stays as it is");
    let undecided = retire.find("review.stopWaiting();").unwrap();
    assert!(kept < undecided, "{retire}");
    assert!(!retire.contains("api("), "{retire}");
}

/// Board and sidebar **Review**: the user asked, so the panel opens even after
/// ✕ and takes the focus.
#[test]
fn reviewing_a_workers_patch_opens_the_panel() {
    let open = app_js_function("openWorkerSessionAt");
    let show = open.find("showPatchReview(patch);").expect("it opens");
    let focus = open.find("$(\"review-panel\").focus(").unwrap();
    assert!(show < focus, "{open}");
}

/// The one-shot route has no lane, so the user can leave while it runs. Its
/// patch is then in a session of its own, not in the one on screen.
#[test]
fn a_one_shot_patch_is_not_shown_in_another_session() {
    let one_shot = app_js_function("proposePatchFromChat");
    let left = one_shot
        .find("if (sessionId !== currentSessionId) {")
        .expect("it checks the session on screen");
    let review = one_shot.find("createPatchReview(").unwrap();
    assert!(left < review, "{one_shot}");
}

/// A worker that takes no message leaves a stale patch's rework unsent, and
/// the panel must not say "Reworked".
#[test]
fn a_rework_a_worker_did_not_take_is_not_called_done() {
    assert!(
        app_js_function("sendChatPrompt")
            .contains("return sendWorkerComposer(promptOverride, options.notice);")
    );
    let review = app_js_function("createPatchReview");
    let rework = inner(review, "requestRework");
    assert!(
        rework.contains("workerView ? \"The worker did not take the rework.\""),
        "{rework}"
    );
}

/// Spec 115 requirement 7: a worker's rework opens with Damaian's notice, live
/// as after a reload, and only a `message` carries one. What the user types
/// passes no notice and stays their own message.
#[test]
fn a_workers_rework_shows_its_notice() {
    let send = app_js_function("sendWorkerComposer");
    assert!(
        send.contains("composer.action.wireCommand === \"message\" ? notice : \"\""),
        "{send}"
    );
    assert!(
        send.contains("if (shownNotice) fields.notice = shownNotice;"),
        "{send}"
    );
    assert!(
        send.contains("appendChatMessage(\"assistant\", shownNotice)"),
        "{send}"
    );
    assert!(send.contains("classList.add(\"notice\")"), "{send}");
    assert!(
        send.contains("appendChatMessage(\"user\", text || composer.action.label)"),
        "{send}"
    );
}

/// The refused apply has just closed the patch, and the worker view's last read
/// can be a second old and still say "Needs your decision", with no composer
/// (spec 99 requirement 2). The rework reads the control again before it sends,
/// and checks afterwards that the user is still in the patch's session.
#[test]
fn a_rework_reads_a_workers_control_again_before_it_is_sent() {
    let review = app_js_function("createPatchReview");
    let rework = inner(review, "requestRework");
    let at = |needle: &str| {
        rework
            .find(needle)
            .unwrap_or_else(|| panic!("{needle} is missing: {rework}"))
    };
    let read = at("if (workerView) await readWorkerControl(workerView);");
    assert!(at("\"/api/patch-rework\"") < read, "{rework}");
    assert!(
        read < at("result.sessionId !== currentSessionId"),
        "{rework}"
    );
    assert!(read < at("await sendChatPrompt({"), "{rework}");
    let control = app_js_function("readWorkerControl");
    assert!(control.contains("/api/worker-progress"), "{control}");
    assert!(
        control.contains("view.control = answer.control"),
        "{control}"
    );
}

/// Requirements 16 and 18: a provider without native tools returns a patch only
/// through the one-shot route, so the turn that follows Send, or a stale patch,
/// takes that route. Sent as an ordinary turn it could answer with text alone.
#[test]
fn a_new_attempt_without_native_tools_takes_the_one_shot_route() {
    let send = app_js_function("sendChatPrompt");
    let route = send.find("await proposePatchFromChat(").expect("the route");
    let guard = &send[send[..route].rfind("if (").unwrap()..route];
    assert!(
        guard.contains("changeRequestsUseOneShotPatch() &&"),
        "{guard}"
    );
    assert!(
        guard.contains("(options.notice || (!options.agentic && looksLikeEditRequest(prompt)))"),
        "{guard}"
    );
}

/// A rejected patch that is only looked at has no control inside its diffs, so
/// the scroll area itself takes the keyboard's focus.
#[test]
fn the_diffs_can_be_scrolled_from_the_keyboard() {
    let body = super::INDEX_HTML
        .split("id=\"review-panel-body\"")
        .nth(1)
        .and_then(|rest| rest.split('>').next())
        .expect("the panel's body");
    assert!(body.contains("tabindex=\"0\""), "{body}");
    assert!(body.contains("aria-label=\"Changes\""), "{body}");
    assert!(super::STYLE_CSS.contains(".review-panel-body:focus-visible,"));
}
