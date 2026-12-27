# Feature Spec: Rework a Patch Whose Files Changed

Status: Done 2026-11-30 (specified and started 2026-11-28; all four tasks in
[tasks.md](tasks.md); the full seven-check gate passed in CI on 2026-11-30, Quality run 46448647670)
Order: 115 of 115
Plan: none. Written from the owner's use of Damaian on a Snake game repository
on 2026-11-28.
Depends on: [#107](../107_visible_waiting_and_working/proposal.md) (the patch
card is the session's pending decision),
[#110](../110_responsive_shell_during_work/proposal.md) (a session's work runs
in its own lane and host) and
[#113](../113_one_pending_decision/proposal.md) (one pending decision per
session) — all built where this spec needs them.

## 1. Motivation

Two sessions of one project each proposed a patch on 2026-11-27, and neither
was applied that day:

- "Review how the snake game…": `backend/static/js/game.js` and
  `backend/static/js/main.js`;
- "Add a pause and difficulty…": `backend/static/js/main.js` alone.

On 2026-11-28 the owner applied the first. When he then pressed **Apply** on
the second, the apply was refused with the engine's raw message, "Target file
changed after patch generation: backend/static/js/main.js", shown as a toast.
The card stayed as it was, Apply refused again on every click, and the
composer stayed locked ("Apply or reject the patch first"). The only way out
was to press **Reject** and then explain to the assistant, by hand, what to do
again. The owner read this as "I can't approve any more".

The refusal itself is right and stays: patch application verifies each file's
hash so an approved patch never overwrites changes made after its preview
(AGENTS.md, *Patch safety*). What is missing is what happens next. The owner
described the logical sequence:

> user approves, we figure out that the file has changed, Damaian informs the
> user that the file has changed, looks into what has changed and comes up with
> a new proposal

That is this spec.

### What the code does today

- `PatchEngine::apply` (`crates/workspace-engine/src/patch_engine.rs`) compares
  each selected file's current hash with the stored `base_hash` and returns
  `ClientError::PatchConflict("Target file changed after patch generation:
  <path>")` at the **first** mismatch. Other stale files in the same patch are
  not reported.
- `handle_apply_patch` (`crates/desktop-shell/src/edit_api.rs`) turns every
  error into its text (`map_err(|error| error.to_string())`), so the window
  cannot tell a stale patch from any other failure.
- The card's `runApply` (`app.js`, `createPatchPreview`) toasts the message and
  redraws; the patch stays `pending` and the card stays the pending decision.
- A stored patch keeps, per file, `base_hash`, `new_content`, `diff` and
  `hunks`, but not the base content. The base can be rebuilt by undoing the
  hunks on `new_content`, and checked against `base_hash`.
- The audit log records `file_modified` (with `patchId`) for every file a patch
  writes, so the change that made a patch stale can often be named.

## 2. Requirements

1. **Never write a stale file.** The hash check is unchanged. A stale file is
   never written, whatever the user clicked.
2. **All or nothing per click.** If any selected file is stale, nothing in that
   apply is written, including the selected files that are still current. A
   patch's files usually depend on each other; applying half of one against a
   changed neighbour is the failure this spec exists to avoid.
3. **Report every stale file, and what changed.** The engine reports each
   selected file whose hash no longer matches, not only the first. For each it
   reports, where it can:
   - the change since the patch was made, as a unified diff from the patch's
     base to the current content (base rebuilt by undoing the hunks on
     `new_content` and accepted only when it hashes to `base_hash`);
   - who changed it: the latest `file_modified` audit event for that path after
     the patch was created, naming the patch and its session, or "outside
     Damaian" when there is none (an editor, a command, `git`). When the audit
     log is disabled Damaian cannot tell, and says so ("unknown") rather than
     claiming "outside Damaian". The audit log is shared by every repository,
     so an event counts only when its patch's session is this repository's or
     it wrote exactly the file's current content.
   A file whose base cannot be rebuilt, or that was deleted or created since,
   is still reported, with what is known.
4. **A typed refusal.** `/api/apply-patch` answers a stale patch with HTTP 409
   and `{"error": "...", "code": "patch_stale", "patchId", "staleFiles":
   [{"path", "changedBy", "changeDiff"}]}`. Every other failure keeps its
   current shape. The secret-scan pre-check runs only for a patch that is not
   stale.
5. **The card says so.** On `patch_stale` the card shows, in place of the
   toast: which files changed since the patch was made, by what ("by the patch
   you applied in *Review how the snake…* at 09:16", or "outside Damaian"), and
   that Damaian is reworking the change against the current files. The stale
   patch's Apply and Reject go away; the card becomes a record, marked
   **Changed since — reworked**.
6. **The patch is superseded, not rejected.** The stale patch gets a new status
   `superseded` and the session log a `patch_superseded` event naming the stale
   files. It is not the user's rejection (`patch_file_decided` stays the user's
   record), it never reattaches after a restart, and it is not a commit
   candidate (spec 35).
7. **Damaian reworks it at once.** The same click starts one turn in the
   patch's own session (its lane and host, spec 110) whose request carries:
   the stale patch's summary and its diff (the intent), and for each stale file
   the change since and who made it. It asks for a new proposal that keeps the
   intent and keeps the other change. The turn is shown in the conversation as
   Damaian's own message ("`main.js` changed after this patch was made. Reworking
   it against the current file."), not as text the user typed — live and
   after a reload. The request itself is stored as the turn's request, for the
   model and the audit; the window sends the notice with the turn, and the
   engine records it beside the task as a `turn_notice` session event, which
   `/api/session` returns as `turnNotices` (added 2026-12-02). In a worker's
   session the notice goes with the worker's `message` command (#57 §5.2) and is
   shown and recorded the same way (added 2026-12-27).
8. **The new proposal needs its own approval.** The rework ends like any
   turn, normally in a new patch card. The click on the stale patch's Apply
   approves nothing new: the new patch is applied only by its own Apply
   (AGENTS.md: questions are not approvals; one approval per proposal).
9. **When the rework cannot start.** If the session is in a mode that does
   not allow a patch (Ask, Plan, Review) or the permission profile refuses
   one, or its lane is busy (409 `session_working`), the stale patch is still
   superseded and the card says why the rework did not start and offers
   **Rework now** (retried by the user) — never a silent nothing. If the
   rework turn fails, the card keeps its stale notice and offers **Rework
   now** again.
10. **Bounded.** One click starts at most one rework. A rework whose own patch
    turns out stale when applied goes through this flow again on that click;
    nothing loops without a click.

**Changed on 2026-12-27 by [#120](../120_patch_review_panel/proposal.md):** the stale
notice, the reason a rework did not start and **Rework now** (requirements 5
and 9) are at the bottom of the review panel, not on a card. The
record in the conversation is one line, "Files changed since this patch ·
reworked", and its **View** opens the patch with the notice. When a provider has
no native tools, the rework goes through the one-shot route, because an ordinary
turn cannot propose a patch there.

## 3. Non-goals

- Merging the two changes without the model (a three-way merge in the engine).
  The model reads the current file and writes a fresh proposal; a merge engine
  can come later if reworks prove slow or wrong.
- Warning before a patch is proposed that another session's pending patch
  touches the same file. That is shared state across sessions (spec 110
  Task 2).
- Changing what a rollback does when a file changed after the apply
  (`Target file changed since the patch was applied, refusing rollback`).
- Worker patches. A worker applies its own patches inside its worktree; this
  spec covers the patch card in a conversation.

## 4. Acceptance criteria

1. Engine test: a patch of two files where one changed after the preview →
   apply returns the stale report for that file only, with the change diff
   and the patch that changed it; neither file is written; the patch's status
   is `superseded` and the session log has `patch_superseded`.
2. Engine test: both files changed → both are reported (not only the first).
3. Engine test: a file changed outside Damaian → `changedBy` says so; a file
   whose base cannot be rebuilt is reported without a diff.
4. Shell test: `/api/apply-patch` on a stale patch answers 409 `patch_stale`
   with `staleFiles`; on a current patch the response is unchanged.
5. Shell test: the rework request runs in the patch's session lane and its
   prompt carries the stale patch's diff and each stale file's change.
6. UI test (source shape, as the other `app_js_` tests): on `patch_stale` the
   card shows the stale notice, settles the pending decision and starts the
   rework; it does not toast the raw error.
7. Driven in the real UI with two sessions of one project editing one file:
   applying the first and then the second shows the notice, a rework turn
   runs in the second session, and its new patch applies cleanly with its own
   Apply. Ask mode and a busy lane show **Rework now**.
8. The deterministic eval tier still passes.
