# Feature Spec: Patch Review Panel

Status: Done 2026-12-27 (specified and started 2026-12-24 as a folder spec; all six tasks in [tasks.md](tasks.md); the full seven-check gate passed on 2026-12-27)
Order: 120 of 120
Plan: none. Requested by the owner on 2026-12-24: the review cards clutter the
conversation. What the code does today and the decisions are in
[context.md](context.md); the approved design is [design.html](design.html).
Depends on: [#112](../112_status_in_one_place/proposal.md) (the composer status
slot), [#113](../113_one_pending_decision/proposal.md) (one pending decision per
session) and [#115](../115_rework_a_stale_patch/proposal.md) (stale patches) —
all built.

## 1. Motivation

A patch is reviewed inside the conversation today. Its whole diff sits between
the messages, a long one pushes **Apply** and **Reject** out of view, and the
conversation is hard to follow afterwards. Once a file is applied its diff
disappears from the card, so the user cannot look back at what they approved,
and the card's **Rollback** button never appears.

The owner asked for the approach other coding agents take: review the code
beside the conversation.

## 2. Requirements

### The panel

1. **Code changes are reviewed in a side panel.** A patch waiting for review
   opens in a panel to the right of the conversation. Commands, checks, plans,
   fetches, questions, context reviews and the round-limit and fallback offers
   stay in the conversation, unchanged. Pull requests keep their dialog
   (spec 119).
2. **One patch at a time.** The panel shows one patch. The session waits on one
   decision at a time (spec 113), so there is no queue.
3. **The choices do not change.** Files and single hunks can be ticked or
   unticked. **Apply** writes the ticked hunks of the ticked files; **Reject**
   rejects the ticked files. A file left unticked stays pending. The code itself
   is read-only.
4. **The footer owns the action.** It never scrolls. It holds what is ticked
   ("2 files · 3 of 4 changes"), **Reject** (quiet) and **Apply 2 files**
   (filled, at the right edge). The counts and the label follow every tick,
   down to a single hunk. While an apply or reject runs, both buttons are
   disabled and the footer says what is happening.
5. **What stops an apply is said in the footer,** above the buttons: a possible
   secret (**Cancel** and **Apply anyway**, neither filled), a file that changed
   since the patch was made (spec 115's notice, its rework status and **Rework
   now**), or any other error. The repair-scope review (spec 102) is shown in
   full at the top of the panel's body, before the first file.
6. **It opens by itself and never takes over.** It opens when a patch starts
   waiting in the session on screen. Opening does not move the focus and
   preselects nothing. **✕** hides it; hiding decides nothing, and the ticks are
   kept until the session is reloaded.
7. **It closes when the patch is settled:** every file applied or rejected.
   After a stale apply it stays open until the user hides it or the reworked
   patch replaces it. If a hook reported on the apply, it stays open too, so the
   warning is seen.
8. **It belongs to its session.** Leaving the session, or opening the workers
   board, hides it. Coming back shows it again if the patch still waits.
9. **The width is the user's.** The left edge can be dragged, moved with the
   arrow keys and reset with a double click, and the width is remembered. The
   conversation keeps at least 420px. Below 1100px the panel covers part of the
   conversation instead of standing beside it.

### The conversation

10. **A patch is one line in the conversation,** at every stage:

    | State | Line | Button |
    |---|---|---|
    | waiting | ● Review the patch · 2 files · +9 −2 | **Open** (while the panel is hidden) |
    | partly decided | ● Review the patch · 1 file · +2 −0 (what is still undecided) | **Open** (while the panel is hidden) |
    | applied | ✓ Applied 2 files · +9 −2 | **View** |
    | mixed | ✓ Applied 1 file, rejected 1 file · +7 −2 | **View** |
    | rejected | ✕ Rejected 2 files | **View** |
    | rolled back | ↩ Rolled back 2 files | **View** |
    | stale | ! Files changed since this patch · reworked | **View** |

    An applied line counts only the applied hunks. A line for a partly rolled
    back patch names each part ("Applied 1 file, rolled back 1 file"). A patch
    that stopped waiting before every file was decided, because a newer decision
    replaced it (spec 113), names those files as "not decided" and offers only
    **View**.
11. **A decided patch can be looked at again.** **View** opens it in the same
    panel, read-only: each file with its state, and hunks that were left out
    greyed and marked "not applied". There is no footer.
12. **Rollback works.** Each applied file has **Rollback** in that view, through
    the existing route and its conflict check. The file then reads "rolled
    back", and the line says so.
13. **It survives a reload and a restart.** The lines, the states, the hunks
    that were left out and any rollback come back from the session's log.
14. **No Git status message after an apply or a rollback.** The repo bar above
    the prompt box already shows the changed files and is still refreshed.

### Pointers and other sources

15. **The composer slot points to the panel,** except in a worker's session, whose
    prompt box belongs to the worker (#99 requirement 2). It names the waiting
    patch only when neither the open panel nor the line is in view. **Show** opens the
    panel and focuses it. The prompt box stays locked while the patch waits, as
    today.
16. **Every patch uses it:** a live turn's, a worker session's, one reattached
    after a crash, and one from the one-shot edit request. When Damaian first
    suggests a worker for the change (spec 107), the panel opens after that
    question is answered.

### Rejecting

17. **Reject asks what should change.** When it would reject the whole patch,
    with nothing of it applied, **Reject** opens a field in the footer, "What
    should change?", with **Reject only**, **Send** (filled, enabled once there is text) and a way
    back. Nothing is rejected until one of the first two is clicked. This is how
    declining a plan works (spec 108 D6).
18. **Send starts a new attempt.** The ticked files are rejected, and Damaian
    starts one turn that tells the assistant which files were rejected and what
    the user wants instead. The conversation shows the user's text. A patch that
    comes back is a new one with its own review.
19. **Reject only is today's reject.** It asks nothing more and starts nothing.
    **Reject** also acts at once when unticked files would still wait, and when
    part of the patch was applied: then the checks of the applied part start, as
    today, and the user writes what they want next in the prompt box. Rejecting
    a patch never shows an error because there was nothing to verify.

### The style guide

20. **The panel and the line are documented components.** `docs/UI_STYLE_GUIDE.md`
    gains a *Review panel* section with the rules of [design.html](design.html)
    §5. `docs/ui-style-guide.html` shows the panel, the lines and the footer's
    states with the shipping classes, replacing its *Patch header* section. Both
    change with the component.

## 3. Non-goals

- **Editing code in the panel.** Owner, 2026-12-24: read-only for now. Edited
  text would need its own secret, protected-path and hash checks before it could
  be written; that is a spec of its own.
- Changing hunk selection, or what **Apply** and **Reject** cover.
- A list of all changes in the session, or a Git diff viewer. The panel could
  grow into one later.
- Moving any other card. The rest of the conversation's cards keep their form.
- Re-applying a file after a rollback, or re-running checks because of one.
- Comments on lines.

## 4. Approaches considered

| | Approach | Trade-off |
|---|---|---|
| **1** | **A panel for the patch that waits; one line in the conversation** | Reuses the review and its routes; the smallest change that clears the conversation |
| 2 | A panel listing every change of the session | Good for a last look before a commit, but far larger, and it mixes "decide now" with "look back" |
| 3 | A full-window review | Most room for the diff, but it hides the conversation the user may need to decide |

The owner chose 1 on 2026-12-24 and approved the design the same day.

## 5. Design

### 5.1 Layout

`#review-panel` is a third column of `.app`, present only while it is open:
`300px minmax(420px, 1fr) var(--review-panel-width, 540px)`. The width is
clamped to 380px at least and to what leaves the conversation its 420px at most;
at the 1100px breakpoint that is exactly 380px. Below it, where the page itself
scrolls, the panel is `position: fixed` at the right edge, full height,
`min(620px, 100%)` wide.

Dragging follows `wireTerminalResize`: pointer capture, arrow keys, a double
click to reset, and `localStorage` as a convenience that may fail.

The panel's body is the only vertical scroller, so `.diff-view` loses its
`max-height` there. A hunk's long lines still scroll sideways.

### 5.2 One review, shown in two places

`createPatchPreview` splits in two, and its requests stay as they are:

- a **review**, which holds the state (files, ticks, decisions, secret notice,
  stale notice) and draws the panel's header, body and footer;
- its **line**, which is drawn from the same state.

The review is built once per patch and outlives the panel being hidden. The
panel shows one review and does not decide anything.

An applied file stays in the state, marked `applied`, with its hunks' ticks as
they were sent. Today it is removed, which is why its diff and **Rollback** are
lost.

### 5.3 The pending decision

The line takes the card's place in `setPendingDecision`: it is the element at the
end of the conversation, inside the `.pending-decision` frame. A decided line
stays where it is, as decided cards do.

The slot's *home* is the panel while it is open and the line otherwise.
`homeIsInView` measures against `#chat-log`, so the panel needs its own answer:
open means in view.

`appendProposals`, `renderWorkerApproval`, `createReattachedApprovalCard` and
`proposePatchFromChat` each create the review and place its line. The reattached
card keeps its heading and note and holds the line where the diff was.

### 5.4 What a reload needs

The session log already holds every decision: `patch_file_decided` has the
paths, whether they were applied, and the accepted hunk ids; `patch_superseded`
has the stale report. A rollback is only in the audit log, which can be switched
off, so it gains a session event, `patch_rolled_back`, with the task, the patch
and the paths that were restored or deleted.

- `/api/session` gains `patches`: one entry per patch with at least one of those
  events, in log order, with its task, title, per-file state and counts. The
  line is drawn from it, after the last bubble of its task, as
  `renderSupersededPatches` places its records today. It holds no diffs.
- `GET /api/patch-review?repo=…&patch_id=…` returns the stored patch in the
  existing patch payload, plus each file's state and accepted hunks. It is read
  when the user clicks **View**. It refuses a patch whose session belongs to
  another repository, as `/api/patch-rework` does, and changes nothing.

The engine folds the events into states; the window prints them. A file's last
event wins. `patch_superseded` names only the stale files, so it marks **every**
file without an earlier decision as superseded, not only those. A file with no
event is `pending` while the patch is the session's pending decision and
`undecided` otherwise. An empty `accepted_hunks` entry means "not recorded", never "none",
and is shown as applied without marking any hunk. The events hold no title or line
counts, so a patch that can no longer be read keeps a shorter line ("Applied
2 files"), and **View** says why it cannot be shown.

A patch that is still partly pending is the session's pending decision and is
drawn from `/api/pending-card`. That payload gains the same per-file states, so
files already decided are not offered again. Two sources bypass that route and
need the states too: a reattached card's payload is built once at launch and
kept (`SWEEP` in `recovery.rs`), so the states are read when the card is asked
for; a worker's card comes from its progress feed, so the window takes the
states from `patches`.

### 5.5 Rollback

The route, its lock and its conflict check are unchanged. Restoring is refused
when the file changed after the apply; the panel then shows the reason beside
that file. `patch_rolled_back` is written after the files are restored. If that
write fails, the response carries a warning and the restored files stand.

A rollback changes no verification result, plan step or commit preparation
record. Commit preparation leaves out a file that equals the last commit again.
One that still differs is listed unselected, as a file edited after Damaian's
change, which is what it does for any such file today.

### 5.6 Reject with changes

**When a verification starts.** Today the window asks for one after every
settled patch, and the engine answers a wholly rejected patch with "No
verification is due in this session", which is shown as a failed request. The
answers of `/api/apply-patch` and `/api/reject-patch-files` gain
`verificationDue`: true when the session's due verification is this patch's. The
window starts one only then. For a wholly rejected patch it is true only when
the patch was a repair, and that run closes the attempt without running a check.

**The request.** `/api/patch-rework` gains an optional `changes` field. Without
it the route is unchanged. With it, the patch must have every file rejected and
must not be superseded. The engine builds the request, as it does for a stale
patch: the patch's intent, the rejected files with their diffs, and the user's
text. The whole request is redacted before it is returned. The answer carries
`prompt`, `notice` ("You rejected 2 files and asked for: …"), `sessionId` and
`reason`, as today, and the window sends the prompt as one turn with that notice.

The order after **Send** is:

1. Reject the files. If that fails, nothing else happens and the text stays.
2. Settle the card as its source does today: a live patch starts its
   verification when `verificationDue` says so, a reattached one closes its old
   task, a one-shot one only settles.
3. Send the turn.

If the turn cannot start (the mode forbids patches, the session is busy), the
rejection stands, the panel says why and keeps the text with **Send again**.

The text authorises nothing: it is a request, and the new patch needs its own
**Apply**. In a worker's session **Reject** does not ask, as declining a worker's
plan does not; the user writes to the worker in its prompt box.

## 6. Acceptance criteria

1. In the running app at 1280×820, a patch of three files and over 400 diff
   lines opens in the panel; the conversation gains one line; **Apply** and
   **Reject** stay in view while the diff scrolls; the focus has not moved.
2. Unticking one hunk changes the footer's counts at once. Applying writes
   exactly the ticked hunks.
3. **✕** hides the panel and the patch still waits; **Open** brings it back with
   the same ticks.
4. A patch with a fake AWS key shows the warning in the footer without
   scrolling, with no filled button; **Cancel** writes nothing.
5. A stale patch shows its notice in the footer, starts one rework, and the new
   patch replaces it in the panel.
6. After an apply with one hunk left out, **View** shows that hunk greyed and
   marked, live, after a reload, and after a restart on the same data directory.
7. **Rollback** restores one file, the line says so, and both survive a reload.
   A file edited since is refused, with the reason beside it.
8. Engine tests cover the fold: applied, rejected, mixed, partly pending, rolled
   back, superseded with an unticked file, undecided, and an old event without
   accepted hunks.
9. A route test: a patch of another repository's session is refused, and
   reading a patch writes nothing.
10. A command approval looks and works as before.
11. A worker's patch and a patch reattached after a restart are reviewed in the
    panel, and settling each does what it does today (verification; closing the
    task).
12. Switching sessions hides the panel and never shows one session's patch in
    another.
13. At 900×700 the panel covers part of the conversation and can be hidden and
    opened. The width set by dragging is kept after a restart.
14. Applying or rolling back adds no Git status message, and the repo bar's
    count changes.
15. Both style guide files document the panel, and the live page uses only
    shipping classes.

16. Rejecting both files of a patch with "use a fixed delay" starts one turn,
    whose request names both files and that text; the patch that comes back opens
    in the panel. **Reject only** starts no turn and shows
    no error. Going back rejects nothing. With one file applied, **Reject** does not
    ask, and the applied file's checks start.
17. A fake AWS key typed as the change does not reach the model.
18. In Ask mode the rejection stands, the reason is shown and the text is kept.

## 7. Implementation Notes

What each task built, tested and decided is in [tasks.md](tasks.md),
*Progress*. The Task 6 row has the result of every acceptance criterion.

**Providers without native tools (2026-12-27).** There, only the one-shot route
(`/api/propose-edit`) can return a patch. The new attempt of §5.6 and a stale
patch's rework therefore take that route too. Before, they started an ordinary
turn that could answer only with text.

**Keyboard (2026-12-27).** The panel's body is a tab stop, so a long diff can be
scrolled without a mouse, also in **View**, where the body may hold no other
control.

**Known limits:**

- A stale line reads "· reworked" as soon as the patch is stale, as requirement
  10 says, even when the rework did not start. The panel gives the reason and
  offers **Rework now**.
- A one-shot patch has no line after its conversation is loaded again, and its
  **Send** or rework leaves no notice there. The patch and its request are in the
  route's own session.
- When a worker finishes a job, its conversation is drawn again, and the focus
  that was on the patch's **View** is lost.
