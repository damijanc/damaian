# Spec 120 context: today's code and the decisions

Background for [proposal.md](proposal.md), as the code stood on 2026-12-24.
Names rather than line numbers are given; search for them.

## How a patch is reviewed today

- `createPatchPreview` (`app.js`) draws the header, the notices and the diffs
  and sends the requests. It has four callers: `appendProposals` (a live turn,
  and a reload through `/api/pending-card`), `renderWorkerApproval`,
  `createReattachedApprovalCard` and `proposePatchFromChat`.
- `setPendingDecision` puts the pending card at the end of `#chat-log`, in a
  `.pending-decision` frame. A decided card stays there.
- `markFiles(paths, "applied")` **removes** the applied files from
  `state.files`. The branch that draws **Rollback** needs a file whose state is
  `applied`, so it is never reached (*read from the code, not reproduced*).
- `renderHunks` changes `hunk.selected` without telling the header, so the
  header's counts follow files but not hunks.
- `render()` scrolls `#chat-log` to its end on every redraw.
- After a reload, a decided patch leaves only its `patch_prepared` status row.
  A stale one is redrawn by `createSupersededPatchRecord`, which has no title
  and no diff, and not in a worker's session.
- `appendGitStatusAfterChange` refreshes the repo bar **and** appends a system
  message with the Git status. Only the patch card calls it.

## What the engine already keeps

- The stored patch keeps every file's diff and hunks. Neither apply nor reject
  rewrites it; a stale apply saves it as `superseded`.
- `PatchFileDecision` (`patch_file_decided` in the session log) keeps the paths,
  `applied`, the applied hashes and the accepted hunk ids.
- `rollback_stored_patch` writes audit events only.
- `file.status` in a patch is `added`, `modified` or `deleted`. It is never the
  review's state.

## Tests that pin today's shape

In `desktop-shell/src/tests.rs`:
`app_js_settles_a_patch_card_with_no_pending_file`,
`app_js_shows_a_stale_patch_and_starts_its_rework`,
`app_js_settles_a_reattached_patch_when_it_is_superseded_or_resolved`,
`app_js_redraws_a_superseded_patch_as_a_settled_record`,
`app_js_places_every_pending_decision_kind_above_the_composer` and
`the_patch_card_renders_only_engine_repair_scope_facts` read the text of
`createPatchPreview` or its callers. Each states a rule that still holds; move
the assertion to the function that now carries it rather than dropping it.

## Decisions

Owner, 2026-12-24:

- **O1.** Code changes are reviewed in a side panel; **commands stay as they
  are**.
- **O2.** One patch at a time, with today's per-hunk choices.
- **O3.** The panel is read-only for now.
- **O4.** The design in [design.html](design.html) is approved: button order, no
  filled button after a secret warning, greyed left-out hunks, no Git status
  message. The panel goes into the style guide.
- **O5.** Rejecting asks what should change. The answer is optional.

Taken while specifying, told to the owner:

- **D1.** Plans, checks, fetches and questions stay in the conversation: none of
  them is a code review.
- **D2.** Pull requests keep spec 119's dialog.

Taken while writing, for the owner to check:

- **D3.** After an apply on which a hook reported, the panel stays open, so the
  warning is not lost with it.
- **D4.** Rollback is one file at a time, as the route and the card were built.
- **D5.** A rollback is recorded in the session log, so that the line stays true
  after a reload even with the audit log off.
- **D6.** Lines after a reload are placed after their task's last bubble, not at
  the exact moment of the decision. That is how stale patches are placed today.
- **D7.** The question is asked only when the whole patch is rejected. After a
  partial apply the applied part's checks are due; postponing them behind a new
  turn would need a durable hold through every pause that turn can make.
- **D8.** A worker's patch is rejected without the question, like its plan.
- **D9.** The assistant is told what was rejected. Today it learns of a rejection
  only once the conversation is compacted, when the summary lists it under
  *Approvals* (*read from the code*).
- **D10.** The error shown today after rejecting a whole patch is fixed here
  (proposal §5.6), because **Reject only** would show it every time (*read from
  the code, not reproduced*).

## Known limits

A patch from the one-shot edit request (used only with a model that has no
native tools) belongs to an edit session of its own. Its decisions are written
there, so its line is not redrawn in the conversation after a reload, as its
card is not today. Only a stale one is, from the event copied to the chat's log.

A rewind that restores files but keeps the conversation leaves the line saying
"Applied": the line records the decision. **Rollback** is then refused, because
the file is no longer as Damaian wrote it.

## Note on the design file

`design.html` is a mock-up with made-up data. It loads the shipping stylesheet
and carries the proposed styles itself. Task 2 moves them to `style.css`; the
file then stays as the record of what was approved.
