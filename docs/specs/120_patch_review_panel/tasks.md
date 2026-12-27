# Spec 120 tasks

**Started:** 2026-12-24 (planned 2026-12-24) — **Done:** 2026-12-27

Implementation plan for [`proposal.md`](proposal.md). Today's code and the
decisions (O1–O5, D1–D10) are in [`context.md`](context.md); the approved look is
[`design.html`](design.html).

## Global constraints

- One task, one session (AGENTS.md).
- **What an approval covers does not change.** `/api/apply-patch`,
  `/api/reject-patch-files`, `/api/patch-rework` and `/api/rollback-patch` keep
  their requests, checks and refusals; only `/api/patch-rework` gains the
  optional `changes` of Task 4. The hash check, the secret scan, the
  protected paths, the hooks and the working mode are not touched. An apply
  sends exactly what is ticked at the click.
- **Hiding, closing or replacing the panel decides nothing.**
- **The engine reports states; the window prints them.**
- Model- and file-authored text enters the DOM through `textContent`.
- **Order.** Tasks run in number order, one at a time. Task 1 does not touch
  `app.js` and may run while another task holds it, but not beside #54 Task 6 or
  any other task holding `session.rs`, `edit.rs` or the shell's routes. Tasks
  2–6 never run beside #54 Task 7, #117 Task 6, #118 Task 6 or any task of
  #119, nor any other task holding `app.js`, `style.css` or `index.html`.
- **The style guide moves with the component,** in the same change.
- **Checks:** the scoped checks listed in each task, plus
  `scripts/quality-gate.sh fmt node lint typos deny`,
  `cargo clippy -p <crate> --all-targets --locked -- -D warnings` for each crate
  touched, and `npm run specs:check -- --strict`. The workspace clippy and test
  suite stay with CI (AGENTS.md).
- **UI changes** are checked in the running app with
  `serves_the_ui_for_manual_inspection` on its own port
  (`DAMAIAN_UI_INSPECTION_PORT`, never 4765) and its own data directory,
  stopped by PID. Never write to the user's data directory.

## Progress

| Task | State | Durable result |
|---|---|---|
| 1 · The state of a decided patch (req 13) | Done 2026-12-24 (CI passed 2026-12-27) | **Landed (engine):** the `patch_rolled_back` session event (`PatchRolledBack`), written by `rollback_stored_patch` right after the files are restored and before the audit event; a failed write is one entry in the result's `warnings`. `SessionStore::read_patch_events` reads a session's patch events and pending patches in one pass, and `PatchEvents::file_states` folds them. `EditOrchestrator::session_patches` builds `patches`, and `verification_due_for_patch` answers `verificationDue`. **Landed (shell):** `patches` on `/api/session` (`patchId`, `taskId`, `title` and, per file, `path`, `state`, `acceptedHunks`, `additions`, `deletions`; the applied hunks only are counted; title and counts are `null` when the stored patch cannot be read). `GET /api/patch-review` (a UI route): the patch payload with `state` and `acceptedHunks` on each file, and `staleFiles`. The same two fields on the patch payload of `/api/pending-card` and of `/api/recovery`'s reattached cards, read from the log on each request (`patch_payload_with_states`). `verificationDue` on the answers of `/api/apply-patch` (false when a possible secret blocked it) and `/api/reject-patch-files`. **For Tasks 2 and 3:** an empty `acceptedHunks` means "not recorded", never "none"; a patch nothing was decided about is not in `patches`, the pending card draws it; a live turn's, a worker's and `/api/propose-edit`'s payload carry no `state`, so a missing one means pending; `verificationDue` is also true for a one-shot patch, about its own edit session, so its source still decides whether to start one; `/api/patch-review` answers a refusal as a 500 with `error`, like the other patch routes. **Deviations:** `staleFiles` is not in the plan: Task 3 removes `supersededPatches` and still shows the stale notice in **View**. A one-shot patch's states come from its own edit session, because the chat's log holds only the copied `patch_superseded` and would call an applied file superseded. `lib.rs` (route dispatch) was needed beside the listed files. **Expected overlap:** built beside #118 Task 6, before it was on `main`, on the owner's decision (2026-12-24); both edit the shell's `lib.rs`, `routes.rs` and `session_api.rs`, and `docs/specs/README.md`, so whichever lands second resolves small conflicts there. **Limit, unchanged:** a rollback of several files that is refused at a later one has already restored the earlier ones and records none of them, in the session or in the audit log's summary event; Task 3 rolls back one file at a time, so the window does not meet it. **Tests:** 6 fold tests in `session.rs`, 8 in `workspace-engine/tests/patch_review.rs`, 8 route tests in the new `desktop-shell/src/patch_review_tests.rs` and 1 in `recovery.rs`. **Checks:** `cargo nextest run -p workspace-engine` 3,236 of 3,237 and `-p desktop-shell` 432 of 445 passed in the agent sandbox; the 14 failures (a file-watcher test and 13 worker socket tests) need what the sandbox blocks, and pass outside it. `cargo clippy` for both crates clean; `scripts/quality-gate.sh fmt node lint typos deny` and `npm run specs:check -- --strict` passed. The full seven-check gate passed on 2026-12-26, and in CI on 2026-12-27. |
| 2 · The panel for a waiting patch (req 1–9, 15, 20) | Done 2026-12-26 (CI passed 2026-12-27) | **Landed:** `createPatchReview` builds one review per patch: its state, the parts the panel shows (`heading`, `content`, `footer`) and its `line`. `#review-panel` shows one review at a time (`showPatchReview`, `hidePatchReview`, `presentPatchReview`, `leavePatchReview`); it is a third column above 1100px and covers part of the conversation below. An applied file stays in the state, counts follow single hunks, and a missing `state` means pending. The secret, stale, hook and error notices are in the footer. A verification starts only when `verificationDue` is true. The composer slot counts an open panel as the patch's home, and **Show** opens it. **Kept reviewable until Task 5:** `createPatchPreview` is now a small adapter that places the same review inside the conversation (`.patch-preview`: heading, footer, diffs) for the worker, reattached and one-shot patches, so every check is the same code; the one-shot source still never starts a verification. **Decisions the plan left open:** a file's tick moves all its hunks, and a file with no ticked hunk is not ticked; changing a tick withdraws a secret warning or an error, so **Apply anyway** sends only what was flagged; a failed request is shown in the footer, not as a toast; a hook's warning keeps the panel open; a hidden patch stays hidden over a reload of its session and opens again after the user was elsewhere; a patch settled after the user left its session gets the existing verification offer card on their return; the conversation's side gutters are 22px while the panel is open. **Deviations:** the worker suggestion before a patch already opens the panel after **Continue here** or a started worker, because live turns need it (listed in Task 5; by code and test only, not driven). The review's **Rollback** button was unreachable (an applied file left the list) and is gone; Task 3 builds it. `.conversation` got an explicit `minmax(0, 1fr)` column, because at 420px the header's ⋮ was cut off. **For Task 3:** the decided line is interim (`Patch decided · 1 applied · 1 rejected`; `data-state` `applied`, `rejected` or `stale`; **Open** only while a stale or hook notice is left to read). `renderHunks` already marks a hunk left out of an applied file, from `acceptedHunks`. The superseded records of a reload and their `.patch-preview-header` styles, `.diff-rollback`, and the Git status message are untouched. Loading a session builds its review anew, so ticks survive hiding but not leaving the session. **For Task 5:** `verifyWorker` still runs whatever `verificationDue` says, as before. **Harness:** a test-only model, `patch-review-inspection`, raises live decisions for the prompts `scenario: long`, `two`, `secret` and `command` (`review_panel_tests.rs`). **Driven on the harness:** acceptance 1–5, 10, 12 and 13, also the pointer drag, arrow keys and reset of the width, its return after a reload and a server restart, and the Workers board hiding the panel. Limits: in 1 the focus was on a sidebar button, because the composer's lock disables its field, as before; in 10 the command's *Always allow* menu was not used; the hook warning and the refused apply were stubbed answers. A worker's patch and the one-shot route were not driven; the reattached one was rejected inline. **Tests:** 9 new source tests in `desktop-shell/src/review_panel_tests.rs`; the pinned ones in `tests.rs` moved to the functions that carry the behaviour now. **Checks:** `cargo nextest run -p desktop-shell`: 441 of 454 passed in the agent sandbox; the other 13 are worker socket tests it blocks, and pass outside it (82 of 82 `worker` tests). `cargo clippy -p desktop-shell` clean; `scripts/quality-gate.sh fmt node lint typos deny` and `npm run specs:check -- --strict` passed. The full seven-check gate passed on 2026-12-26, and in CI on 2026-12-27. |
| 3 · Decided patches: lines, View and Rollback (req 10–14) | Done 2026-12-26 (CI passed 2026-12-27) | **Landed:** `describePatchLine` writes every state and text of a line, from the live review and from the session's `patches`; `createPatchLine` is the line itself and `openPatchLine` its **Open**/**View**. `renderPatchLines` (in `loadSession`, worker sessions too) puts each line after the last bubble of its task. **View** shows the review this window still has, else builds one from `/api/patch-review` (`viewedLine`: read-only, the stale notice above the files, no footer). **Rollback** is on each applied file once the whole patch is decided; a refusal or a warning is a notice in that file's card. `refreshRepoBarAfterChange` replaces `appendGitStatusAfterChange` and adds nothing to the conversation. Gone: `createSupersededPatchRecord`, `renderSupersededPatches`, `supersededPatches` (also from `/api/session`, whose only reader was the window), the Git status text functions and the unused `.patch-preview-header`, `.patch-preview-heading` and `.diff-rollback` styles. **A redraw keeps the review:** `patchReviewsById` remembers the open session's reviews, so a redraw puts the same settled line back, with a hook's warning or a rework's status that no log holds, and an open panel stays open. It is emptied on leaving the session. **Decisions the plan left open:** a partly applied patch that went stale reads "Applied 1 file, the rest changed since · reworked"; a patch replaced by a newer decision becomes `undecided` in the window (`stopWaiting`), and one nobody decided anything about has no line after a reload, because `patches` does not list it; a patch that cannot be read is said in a toast, as **View** has nothing to open; a worker's rollback writes to the worker's checkout, and is not offered when that is unknown. **Deviations:** `session_api.rs` and `stale_patch_tests.rs` were needed beside the listed files, and the style guide's two files changed with the component. **For Task 5:** the inline reviews (`.patch-preview`) now offer **Rollback** too, once settled, and are not in the redraw's memory (`card !== line`); `renderWorkerApproval` can still draw a settled worker patch as waiting, beside its line. **For Task 6:** `USER_GUIDE.md`, *File Changes*, still says a Git status summary follows an apply. **Driven on the harness (1280×820):** acceptance 6, 7 and 14. One hunk left out, greyed live, after a page reload and after a restart; one file rolled back, with the file and the repo bar checked; a file edited since refused beside it, with the focus kept; viewing an older patch while another waits; a partly applied patch that went stale; a redraw through the "busy elsewhere" path with a decided review open; a stored patch damaged on purpose. For the restart, a temporary test (not kept) served the same data directory from a new process, since the harness cannot start on an earlier run's directory. **Not driven:** a worker session's lines and rollback, a replaced patch, a rollback with a warning, and a real hook's warning over a redraw; these are by code and source test only. **Tests:** 6 new source tests in `review_panel_tests.rs`; the pinned ones in `tests.rs` and the route test in `stale_patch_tests.rs` moved to what carries the behaviour now. **Checks:** `cargo nextest run -p desktop-shell`: all 470 passed, 388 in the agent sandbox and the 82 `worker` tests outside it. With clippy and a second test run beside them, four `responsive_tests` missed their one-second limit; alone they pass. `cargo clippy -p desktop-shell` clean; `scripts/quality-gate.sh fmt node lint typos deny` and `npm run specs:check -- --strict` passed. The full seven-check gate passed on 2026-12-26, and in CI on 2026-12-27. |
| 4 · Reject asks what should change (req 17–19) | Done 2026-12-26 (CI passed 2026-12-27) | **Landed (engine and route):** `EditOrchestrator::rejected_patch_rework` answers `/api/patch-rework` when `changes` is sent: the patch's intent, the rejected files with their diffs and, last, the user's text. Refused unless every file is rejected; a pending or applied file, a superseded patch and an empty text are each refused. The request and the `notice` are both redacted, because the notice goes back with the turn and is kept in the session. Without `changes` the stale rework runs its own path; only its session lookup and mode check moved into shared helpers. **Landed (window):** `rejectSelected` opens the question or rejects at once (`rejectsWholePatch`); `runReject`, `sendChanges` and `requestChanges` are the order of §5.6; `state.changes` holds what could not be sent. **Decisions the plan left open:** files rejected earlier count, so rejecting the last waiting files of a patch with nothing applied asks too; unticking a file while the question is open closes it and keeps the text; Cmd or Ctrl+Enter sends, as in the plan's question; the panel closes when the turn begins and comes back if that turn fails; a turn the user stops counts as sent; the text of a rejected patch survives leaving the session, but not a page reload; text typed before anything was rejected goes with the ticks when the session is left. The field uses the interface font, not the design's inherited monospace. **Deviations:** the request is built in `patch_rework.rs`, beside the stale one. `onResolved` now returns what it started, so Send waits for a repair's verification or a reattached patch's close-out, which hold the session's lane; an apply's toast and repo bar no longer wait behind it. A turn sent with a `notice` no longer empties the prompt box, which also protects a draft during a stale rework. **For Task 5:** an inline review (`.patch-preview`) has the question too, but its footer has no **Hide**, and a redraw drops text that could not be sent. **For Task 6:** after a reload, the rejected patch's turn reads "Stopped by you" once the new patch waits: rejecting leaves that task waiting, and the next decision closes it (spec 113). That is older than this task. `USER_GUIDE.md` does not mention the question yet. **Driven on the harness (1280×820):** acceptance 16 and 18: the question and its focus, **Back**, **Reject only** (one request, no turn, no error), **Send** (one turn naming both files and the text; the new patch opened in the panel), an unticked file, a partly applied patch (rejected at once, its verification started), Ask mode, leaving and returning, **Send again** with a draft in the prompt box; a failed rejection and a turn that could not start, both with stubbed answers; the notice after the session was loaded again; the question at 900×700. **Not driven:** a worker's session, a reattached and a one-shot patch, a rejected repair's verification before the turn, and a busy session; these are by code and source test, or by the route's existing lane test. **Tests:** 3 route tests in `stale_patch_tests.rs` (acceptance 17 with a model that records what it is sent, 18, and the refusals), 1 in `patch_rework.rs`, 2 source tests in `review_panel_tests.rs`. **Checks:** `cargo nextest run -p desktop-shell`, outside the agent sandbox: all 475 passed (one unrelated branch route test was reported as leaky). `cargo nextest run -p workspace-engine edit patch`: all 168 passed. `cargo clippy` for both crates clean; `scripts/quality-gate.sh fmt node lint typos deny` and `npm run specs:check -- --strict` passed. The full seven-check gate passed on 2026-12-26, and in CI on 2026-12-27. |
| 5 · Workers, recovery and the other sources (req 16) | Done 2026-12-27 (full gate passed 2026-12-27) | **Landed:** every source builds one `createPatchReview`, puts its `line` in the conversation and opens the panel; `createPatchPreview`, `.patch-preview` and the review's `data-decision-controls` are gone. `renderWorkerApproval` puts a worker's line at the end of its conversation. The progress feed never learns what was decided, so `workerPatchWaits` asks the window's review, a reattached card and the session's `patches`, and `withDecidedStates` gives a partly decided patch its file states. When the worker moves on, `retireWorkerApproval` keeps the line as the record. A worker is asked to verify only when `verificationDue` says so. `openWorkerSessionAt` with `review: true` opens and focuses the panel, also after ✕. A reattached patch has its line in its recovery card. `patchRepoFor` is the one place that says which checkout a session's patch belongs to. **Found while driving and fixed:** **View** on a worker's line was refused, because it asked with the source checkout; a reattached worker patch could have used the source checkout too; a dead worker's patch would have been offered twice after a restart, by its feed and by its recovery card; a stale worker patch said "Reworked" although the worker had taken nothing: it now says "The worker did not take the rework." and offers **Rework now**; a line inside a suggestion or recovery card had two accent edges. **Decisions the plan left open:** a dead worker's patch is shown by its recovery card, because that one closes its task. A one-shot patch whose conversation the user left is not drawn in the one on screen; a toast points to the session the route records it in. **Harness:** `serves_the_ui_for_manual_inspection` starts again on an earlier run's directory with `DAMAIAN_UI_INSPECTION_DATA_DIR` (#119 Task 1 plans the same and can use it), and can start real workers; its comment says what they need. **Limits:** a one-shot patch has no line after its conversation is loaded again; it is in the route's own session, as before. In that conversation its stale rework and **Send** say to open the patch's session. **Older defect, fixed 2026-12-27:** a worker whose patch was rejected whole, or was stale, kept its task `waiting_for_approval` and gave no prompt box. `TaskControlService::worker_control` no longer counts a patch with nothing left to decide as a decision (#99 requirement 2), so the worker reads **Patch closed** and takes a message. `requestRework` reads the worker's control again before it sends (`readWorkerControl`), because the view's last poll can still say "Needs your decision". Driven on the harness with real workers: a partial rejection stayed locked, a whole one opened the prompt box and its message ran, a stale patch's rework came back as a new patch, and an applied patch still went to its verification first. **Fixed 2026-12-27:** a worker's rework showed its whole request as the user's message, not as Damaian's notice (#115 requirement 7), because the worker's `message` command carried only text. It now takes an optional `notice`, so the window shows Damaian's line live and after a reload. Driven on the harness with a real worker: the stale patch's rework showed the notice in both, and a typed message stayed the user's. Its scoped checks passed locally. **For Task 6:** a stale line says "· reworked" even when the rework did not start. Reattached commands and checks of a worker still use the source checkout. `USER_GUIDE.md` and `TROUBLESHOOTING.md` are unchanged. **Driven on the harness (1280×820), acceptance 11, with real workers:** a worker's patch opened without moving the focus, was hidden, reopened by **Review**, applied without one hunk (only its worktree changed), left and returned to, rejected for the rest, verified, viewed and rolled back after a reload; a whole rejection asked nothing and sent no verification; a stale one. After restarts: a partly applied patch offered only its waiting file; a dead worker's patch had one card and was applied in its worktree; both closed their approval; a stale one was reworked. The worker suggestion with both answers. The one-shot route against a local model server: opened, hidden and shown, rejected, and left while it ran. **Not driven:** **Send** and a stale patch for the one-shot route, a generated secret in a worker's patch, a reattached patch rejected with **Send**, other window sizes and the keyboard alone. **Tests:** 7 source tests added in `review_panel_tests.rs` and one extended; 6 in `tests.rs` follow the moved code. **Checks:** `cargo nextest run -p desktop-shell`, outside the agent sandbox: all 488 passed; `cargo clippy -p desktop-shell --all-targets --locked -- -D warnings`, `scripts/quality-gate.sh fmt node lint typos deny` and `npm run specs:check -- --strict` passed. The full seven-check gate passed on 2026-12-27. |
| 6 · Full walk, documentation and close-out | Done 2026-12-27 (full gate passed 2026-12-27) | **How it was walked:** one build of `serves_the_ui_for_manual_inspection` on its own port and data directory, restarted on the same directory for the restart criteria. The model was the harness's test-only `patch-review-inspection`; for the one-shot route it was a local stand-in server. Workers were real processes. Everything ran at 1280×820. The secret warning, the Reject question with **Send**, a stale patch, and hiding and opening were repeated at 900×700. **Acceptance: all eighteen are met.** 1: three files, 406 changed lines, one line in the conversation, the footer in view, the focus not moved. 2, 3 and 4: by keyboard; the file on disk held exactly the ticked hunks, and **Cancel** wrote nothing. 5: one notice, one rework, and the new patch in the panel. 6: live, after a reload and after a restart. 7: one file restored, kept after a reload and a restart; an edited file refused with the reason beside it. 8: the fold tests in `session.rs`. 9: `patch_review_tests.rs`. 10: a command approved in the conversation, and it ran. 11: a worker's patch and reattached ones; a settled worker patch was verified, a settled reattached one closed its task. 12: also with the Workers board open. 13: the panel covers 620px at 900×700; the width was kept after a restart. 14: no message, and the repo bar went from +202 −202 to +201 −200. 15: read in both style guide files. 16: by keyboard, with **Back**, **Send**, **Reject only** and one file already applied. 17: `stale_patch_tests.rs`. 18: Ask mode; the text was kept, and **Send again** worked after switching to Code. **Driven here for the first time:** **Send** and a stale patch on the one-shot route; a generated secret in a worker's patch (**Cancel**, then **Apply anyway**, then its verification); a reattached patch rejected with **Send**; a rejected repair, whose verification closed before the new turn; a session that was busy in another window; and the keyboard alone for worker, reattached and one-shot patches. **Fixed:** (1) with a provider without native tools, **Send** and a stale rework started a turn that could not return a patch; they now use the one-shot route. (2) The panel's body could not take the keyboard focus, so a diff could not be scrolled by keyboard where it holds no other control. Each has a source test in `review_panel_tests.rs`. **Correction to Task 5:** in its conversation a one-shot patch's **Send** and rework do start. **Kept:** a stale line says "· reworked" even when the rework did not start, because requirement 10 says so; the panel says what happened. **Not verified:** real scrolling by keyboard (the browser tool cannot simulate it) and the panel in the app's own webview. **Outside this spec, not changed:** a turn whose patch was rejected, applied or stale reads **Stopped by you** after a reload (older, #113); after a **Rollback**, a stale notice says "changed outside Damaian", because #115 looks only at applies; a settled recovery card keeps its "Still waiting for you" text; a repair equal to the files on disk was shown as an empty patch instead of **Repair stalled**; the prompt box says "Apply or reject the patch first" while the worker suggestion is what waits; reattached commands and checks of a worker use the source checkout. **Documentation:** `USER_GUIDE.md`, `TROUBLESHOOTING.md`, both style guide files, and dated notes in #107, #112 and #115. **Checks:** `cargo nextest run -p desktop-shell`: 494 of 507 passed in the agent sandbox, which refuses the worker socket; the other 13 passed outside it. `cargo nextest run -p workspace-engine` filtered to `patch` (134) and `--lib session` (68), `cargo clippy -p desktop-shell --all-targets --locked -- -D warnings`, `scripts/quality-gate.sh fmt node lint typos deny` and `npm run specs:check -- --strict` passed. The full seven-check gate passed on 2026-12-27, with the fixes made after Task 5. |

## Task 1 · The state of a decided patch (req 13)

Files: `workspace-engine/src/{session,edit}.rs`,
`desktop-shell/src/{edit_api,session_api,json,recovery,routes}.rs`.

- [x] Session event `patch_rolled_back` (task, patch, paths), written by
      `rollback_stored_patch` after the files are restored. A failed write is a
      warning on the result, not an error.
- [x] One engine function that folds `patch_file_decided`, `patch_superseded`
      and `patch_rolled_back` into each patch's per-file state (`pending`,
      `applied`, `rejected`, `rolled_back`, `superseded`, `undecided`) and accepted
      hunks.
      The last event of a file wins.
- [x] `patches` on `/api/session`: patch, task, title, per-file state and
      counts, no diffs. Leave `supersededPatches` until Task 3 stops using it.
- [x] `GET /api/patch-review`, with `session_in_repository`.
- [x] Per-file states on the patch payload of `/api/pending-card`, and on a
      reattached card's payload when it is read, not when it was built.
- [x] `verificationDue` on the answers of `/api/apply-patch` and
      `/api/reject-patch-files` (proposal §5.6).
- [x] Tests: acceptance 8 and 9; a rollback with the audit log off is still in
      the session log; `/api/session` with a patch that can no longer be read.

Checks: `cargo nextest run -p workspace-engine session`;
`cargo nextest run -p desktop-shell patch`.

## Task 2 · The panel for a waiting patch (req 1–9, 15, 20)

Files: `static/{index.html,app.js,style.css}`, `desktop-shell/src/tests.rs`, the
style guide's two files.

- [x] `#review-panel` and its layout, width and narrow form (proposal §5.1).
      Every rule that sets `display` gets its `[hidden]` rule.
- [x] Split `createPatchPreview` into the review and its line (§5.2). Applied
      files stay in the state. The redraw no longer scrolls `#chat-log` and
      keeps the panel's scroll position and focus.
- [x] Header, body and footer as designed; counts that follow single hunks; the
      busy state; the secret, stale and error notices in the footer.
- [x] `appendProposals`: the line goes through `setPendingDecision`, and the
      panel opens for the session on screen.
- [x] Open, hide, close and session rules (req 6–8).
- [x] Start a verification only when `verificationDue` says so.
- [x] The composer slot (req 15): its home, **Show** and its title text.
- [x] Until Task 5, the worker, reattached and one-shot patches must stay
      reviewable. Say in the progress table how.
- [x] Style guide: the *Review panel* section and the live examples; correct
      §4's and §5's mentions of the patch preview.
- [x] Update the tests named in context.md.
- [x] Drive acceptance 1–5, 10, 12 and 13 on the harness.

Checks: `cargo nextest run -p desktop-shell app_js`;
`cargo nextest run -p desktop-shell patch`.

## Task 3 · Decided patches: lines, View and Rollback (req 10–14)

Files: `static/{app.js,style.css}`, `desktop-shell/src/tests.rs`.

- [x] The line's states and texts, from one function used live and on reload.
- [x] Draw the lines of `patches` in `loadSession`, for worker sessions too.
      Remove `createSupersededPatchRecord`, `renderSupersededPatches` and
      `supersededPatches`; **View** shows the stale notice instead.
- [x] **View**: read-only, from the live review when there is one, otherwise
      from `/api/patch-review`. While a patch waits, viewing an older one
      replaces it in the panel, and the waiting line offers **Open**.
- [x] **Rollback** per file; a refusal is shown beside that file.
- [x] `appendGitStatusAfterChange` only refreshes the repo bar; rename it to say
      so.
- [x] Drive acceptance 6, 7 and 14 on the harness, with a reload.

Checks: `cargo nextest run -p desktop-shell app_js`.

## Task 4 · Reject asks what should change (req 17–19)

Files: `workspace-engine/src/edit.rs`, `desktop-shell/src/edit_api.rs`,
`static/{app.js,style.css}`, `desktop-shell/src/{stale_patch_tests,tests}.rs`,
the style guide's two files.

- [x] `changes` on `/api/patch-rework` and its engine request (proposal §5.6).
      The stale rework's request and answer stay byte for byte the same.
- [x] The footer's question, with **Reject only**, **Send** and the way back.
      The field takes the focus, because the user asked for it.
- [x] The order of §5.6 and **Send again**; no question after a partial apply.
- [x] Style guide: the question in the footer.
- [x] Tests: acceptance 17 and 18; the route refuses a patch with a pending or an
      applied file.
- [x] Drive acceptance 16 on the harness.

Checks: `cargo nextest run -p desktop-shell patch`;
`cargo nextest run -p workspace-engine edit`.

## Task 5 · Workers, recovery and the other sources (req 16)

Files: `static/app.js`, `desktop-shell/src/tests.rs`.

- [x] `renderWorkerApproval`: the line in the worker's conversation, the panel
      for its patch, `verifyWorker` when settled. A patch the log says is
      settled is not offered again, and a partly decided one takes its states
      from `patches`.
- [x] `openWorkerSessionAt` with `review: true` opens the panel for a patch.
- [x] `createReattachedApprovalCard`: the line inside the card; `onResolved` and
      `onSuperseded` as today.
- [x] `proposePatchFromChat`.
- [x] The worker suggestion before a patch: the panel opens after **Continue
      here** or after a worker started.
- [x] Remove what Task 2 left in place for these sources.
- [x] Drive acceptance 11 on the harness. A restart needs a harness that can
      start again on an earlier run's directory; #119 Task 1 plans the same, so
      reuse it if it exists.

Checks: `cargo nextest run -p desktop-shell app_js`;
`cargo nextest run -p desktop-shell worker`.

## Task 6 · Full walk, documentation and close-out

- [x] Walk all eighteen acceptance criteria on the harness in one build, at both
      window sizes and by keyboard only. Record the results here.
- [x] `USER_GUIDE.md`: *File Changes*, *When the files changed after the
      preview*, *When Damaian is waiting for you* and *Status rows*.
      `TROUBLESHOOTING.md`: every mention of the patch card.
- [x] Dated notes in the specs whose rules changed: 107 (where a decision is
      shown), 112 (the slot's home) and 115 (the stale record).
- [x] Close-out per AGENTS.md *When a spec becomes Done*: the status line, the
      README row and *What to build next*, this table and header, `Depends on:`
      references, and the `CHANGELOG.md` Unreleased line.
