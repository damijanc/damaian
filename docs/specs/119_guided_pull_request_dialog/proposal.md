# Feature Spec: Guided Pull Request Dialog

Status: Not started (specified 2026-12-24 as a folder spec; five tasks in [tasks.md](tasks.md))
Order: 119 of 119
Plan: none. Written from the usability problems the owner's rehearsal of
[#37](../37_pull_request_creation/proposal.md) found (its §7, *Problems found*).
The cause of each problem and the decisions are in [context.md](context.md).
Depends on: [#37](../37_pull_request_creation/proposal.md) (the dialog, the
records and the recovery check this spec reshapes) — built (Done 2026-12-09);
[#33](../33_mcp_management_and_deferred_discovery/proposal.md) (MCP health, the
tool inventory and the settings panel) — built (Done 2026-11-30).
**Nothing here is unbuilt, but every task edits `app.js`**, so each waits for
that file (tasks.md, *Order*). Everything else named below is a
cross-reference, not a prerequisite.

## 1. Motivation

Spec 37's rehearsal created real pull requests through both transports, and
every safety property held. Using it was another matter. The owner found that:

- clicking **Create pull request** could look like it did nothing, because the
  refusal was written at the bottom of a scrolled page, or because nothing
  said that work was under way;
- the control the refusal asked for (the secret override) was not there;
- plain-text actions did not look clickable, and a finished dialog still
  offered **Cancel**;
- a recovery card that had already been answered came back after every restart.

"If a user can't use Damaian, its features do not matter" (owner, 2026-11-10).
This spec makes the same flow usable. It does not change what is sent, when an
approval is needed, or what an approval covers.

## 2. Requirements

### The dialog

1. **One step at a time.** The dialog shows one step: **Target**, **Push**,
   **Pull request**, **Done**. A step list under the title shows which are
   done, which is current and which are still to come. It is a status display,
   not navigation.
2. **A fixed footer owns the action.** The footer never scrolls. It holds, in
   this order: the message line (requirement 4), one secondary button, and at
   most one filled button, which is the current step's only action.
3. **Every action says it is working.** From the click until the answer, the
   filled button is disabled and reads what is happening ("Preparing…",
   "Pushing…", "Creating…"), and the message line says the same in a sentence.
   While a request runs, the dialog cannot be closed by any route: button, ×
   or Escape.
4. **A refusal or error appears beside the button that caused it**, in the
   footer's message line, whatever the scroll position. It is announced to
   assistive technology. It clears when the user retries or changes step.
5. **The way out is named for what it does.** The secondary button is
   **Cancel** until **Push** is clicked and **Close** from then on, because
   closing no longer undoes anything. On **Done** it is the only button.
6. **The push step reads as a list.** Remote, refs and upstream are labelled
   lines; commits are their own list under "Commits (N)". Git's report keeps
   its line breaks.
7. **The body can be read and edited.** The Body box opens at its first line
   and is at least 14 lines tall where the window allows.
8. **The Done step shows only the result:** the pull request, its link and the
   transport that reported it. No editable field from an earlier step remains.
9. **A secret in edited text can be removed or overridden.** When the engine
   refuses with `pull_request_secrets_require_override`, the footer shows the
   refusal and the override tick, whether or not the composed draft had a
   finding. **Create pull request** stays disabled until the text changes or
   the override is ticked.
10. **The override covers only the text the user can see.** Any edit to the
    title or body clears the tick.
11. **A failed push or creation can be checked from the dialog.** A record that
    was tried is spent, so the same click could only be refused. The action
    becomes **Check and prepare again**, which runs the ordinary preparation:
    - for a push, it reads the remote. If the commit is there after all, the
      dialog moves on; if not, pushing needs a new click;
    - for a creation, it searches first. An existing pull request is shown on
      **Done**; if there is none, the user's edited title and body are kept, and
      creating needs a new click.

### The cards

12. **The model's card acknowledges the click.** **Review push and pull
    request…** is disabled and reads "Preparing…" until the dialog opens or
    the error is shown.
13. **A clear recovery answer settles the task.** When the check on an
    interrupted push or creation finds a definite answer, the task is closed
    with it, and the conversation gets one durable status row saying what was
    found:

    | Check | Outcome | Task becomes |
    |---|---|---|
    | Push | `landed` | complete |
    | Push | `not_landed` | failed |
    | Pull request | `adopted` | complete |
    | Pull request | `none_found` | failed |
    | Pull request | `never_sent` (new, §5.4) | failed |
    | Push | `other_ref_state`, `check_failed` | stays open |
    | Pull request | `several`, `search_failed` | stays open |

    A settled card is replaced by the row and never returns after a restart.
14. **An unclear answer stays on the card.** The result is kept when the card
    is redrawn in the same run, with the time of the check. The card still
    offers the check again, **Mark failed** and **Abandon**.
15. **The check is the card's visible action.** It is the filled button; **Mark
    failed** and **Abandon** are in the ⋮ menu, as they already are on a card
    that offers **Resume**. While it runs it reads "Checking…".

### MCP settings

16. **Settings knows what delivery learned.** When the pull-request transport
    lists an MCP server's tools, the listing updates the tool inventory, so the
    tools can be switched without clicking **Check** first. The server's health
    is not touched (§5.5); a server with known tools and no health reads "Tools
    listed; not checked since Damaian started", not "Not contacted yet".
17. **Only the chosen transport's fields are shown** in the server form.
18. **Changing one tool keeps the user's place** in a long tool list: both the
    scroll position and the focused control.

### The style guide

19. **The guided dialog is a documented pattern.** `docs/UI_STYLE_GUIDE.md`
    gains a *Dialogs* section with the guided dialog's rules, and
    `docs/ui-style-guide.html` shows it live in each footer state. Both change
    in the same commit as the component, as the guide requires.

## 3. Non-goals

- Any change to approvals. The push and the publication stay separate, typed,
  one-shot approvals of an exact record. Nothing here offers *Allow always* or a
  session grant, and nothing retries a remote write.
- Offering **Create PR…** before a session exists. It stays hidden, as
  **Commit…** does (spec 91), and the user guide says to send a message first.
- Moving the commit, branch or worker dialogs to the guided pattern. The CSS
  classes are named so they could; doing it is separate work.
- Scanning the text in the window as the user types. The engine's scan on
  approval stays the only authority.
- Free navigation between steps. The dialog returns to Target in two cases
  only: **Back** before the push, and a base the engine refuses (§5.1).
- Reviewing, editing or merging pull requests.

## 4. Approaches considered

| | Approach | Trade-off |
|---|---|---|
| A | Patch each problem inside today's page | Smallest change, but the shared cause stays: one long page with its errors at the end |
| **B** | **A guided dialog: one step at a time, a fixed footer** | More `app.js` work; fixes the shared cause |
| C | Push and creation as cards in the conversation | Largest change, and a long body is awkward to edit in a card |

The owner chose B on 2026-12-24.

## 5. Design

### 5.1 The dialog

```text
Create pull request                                 ×
feature into main via GitHub CLI (gh)
✓ Target   ✓ Push   ● Pull request   ○ Done
-----------------------------------------------------
Title  [ Add retry limit                            ]
Body   [ ## Summary                                 ]
       [ …                                          ]
-----------------------------------------------------
The title or body contains what looks like a secret
(aws_access_key). Nothing was sent; remove it, or
confirm it is safe to publish.
[ ] I understand, publish this text
                       [Close]  [Create pull request]
```

`showCreatePrDialog` keeps its name, its arguments and its requests. It gains
one piece of state, the current step, and one function that draws the step
list, the visible section and the footer from it. No handler shows or hides a
section or a button by itself.

| Step | Filled button | Secondary | Moves on when |
|---|---|---|---|
| Target | **Review push…** | Cancel | the push is prepared; to **Pull request** when the remote already has the commit |
| Push | **Push** | Cancel, plus a quiet **Back** to Target | the push landed and the draft is prepared |
| Pull request | **Create pull request** | Close once Push was clicked, else Cancel | the pull request is created |
| Done | none | Close | — |

- **Already pushed.** The Push step is marked done with "nothing to push" and
  is not shown. If **Push** was never clicked, the secondary stays **Cancel**.
- **Back** from Push discards the prepared push in the window; **Review push…**
  prepares a new one. The old record is never applied.
- **A push that was refused or failed** stays on Push with the message in the
  footer and the action **Check and prepare again**. **Back** is gone once
  **Push** was clicked. Today's text about a recovery card is removed: an
  ordinary failure closes its marker, so no card appears.
- **The push landed but the draft failed.** The dialog moves to **Pull
  request** with the refusal in the footer, and the action reads **Prepare
  again**.
- **The base is refused** (`pull_request_unknown_base`,
  `pull_request_invalid_base`, `pull_request_head_is_base`, or `needs_base`).
  The push preparation checks only that the base is a valid name, so a mistyped
  base shows up here, after the push. The dialog returns to Target with the
  message and the base field focused. **Review push…** then finds the commit
  already on the remote and goes straight on; nothing is pushed again.
- **An existing open pull request** (at opening, or found while preparing) goes
  to **Done**, which names it and says that nothing was created. When the
  creation itself is refused with `pull_request_exists`, the dialog runs the
  preparation at once, because the refusal carries only text and the
  preparation returns the pull request with its checked link. It is a search
  that sends nothing, and no draft is written when it finds one.
- **`canStart` false** shows Target with the reason in the footer and no filled
  button.
- **From the model's card** the dialog opens at Target and prepares the push at
  once when the base is known, as today.

Each step change moves focus to the step's first field, or to its heading when
it has none, and scrolls the body to the top. The message line is a live region
(`role="status"`, and `role="alert"` for a refusal). An open confirmation on top
of the dialog takes Escape first; Escape must not close both.

### 5.2 Style

Generic classes, so that another dialog can use them later: `.dialog-steps`
(with `data-state="done|current|todo"` per item and `aria-current="step"`),
`.dialog-footer` and `.dialog-footer-message` (`data-tone="busy|error"`). The
filled button is `.app-dialog-confirm`; the secondary is a bordered
`.app-dialog-btn`, so it reads as a button. State is never carried by colour
alone: the step list uses a glyph and visually hidden text.

`.app-dialog-input` sets `height: 36px`, which also applies to a `textarea` and
overrides its `rows`. The rule is limited to single-line controls.

### 5.3 The secret override

The window reads `error.payload.code`. On
`pull_request_secrets_require_override` it shows the override tick and keeps
**Create pull request** disabled until the title or body changes or the tick is
set. Editing either field clears the tick and hides it again; the engine scans
the next attempt anyway. The request's `allow_secrets` is the tick's value at
the click, so an override always goes out with the text it was given for. The
audit event `pull_request_secret_override` is unchanged.

### 5.4 Settling a clear recovery answer

`/api/recovery-decision` with `inspect_push` or `inspect_pull_request` runs the
same read as today. When the outcome is one of the five definite ones, the
engine then settles the task: it writes the status of requirement 13, appends
one message with a new kind, `delivery_check`, holding the inspection's
redacted message, and records `task_recovery_decision` with
`decision=inspection_settled` and the outcome. The response gains
`"settled": true|false`, and a settled task leaves the sweep's snapshot.

- The task is re-classified on the server and the outcome comes from the
  engine's inspection. Nothing in the form can name an outcome.
- **`never_sent` is new.** A crash after the action marker is written and
  before the record is saved as `applying` leaves the record `prepared`.
  `inspect_pull_request` answers that with an error today, so the card could
  never settle. The record is saved as `applying` before the request leaves, so
  `prepared` proves that nothing was sent. The inspection returns `never_sent`
  without searching, and the record becomes `not_created`. The same window for
  a push already reads as `not_landed`.
- Settling approves nothing and sends nothing. After `none_found` or
  `not_landed`, trying again needs a new preparation and a new approval, as
  spec 37 §5.5 says.
- If the message or the status cannot be written, the response is an error and
  the card stays. The status is written last, so a crash between the two leaves
  a card that can be checked again, never a task closed without its row. A
  repeated check may then leave two rows, which is harmless.
- `delivery_check` joins `STATUS_ROW_KINDS`. Like `pull_request_outcome`, it is
  not an engine notice, so the next turn's model reads the outcome.

This replaces one rule of spec 37: that a check never settles the card. Task 1
adds a dated note to spec 37 §5.5.

### 5.5 What delivery tells the settings

`McpPullRequestTransport::open` connects with `McpClient` directly, so it skips
the health and inventory writes `McpRuntime` makes. After a successful
`list_tools` it records the listing in the inventory, under the repository's
id. It records no health, in either direction. The repo bar asks for the
delivery status in the background, and:

- three recorded failures latch a server as **Failed**, which stops its tools
  being offered. A background read must not cause that;
- a recorded `Ready` clears the latch, which spec 33 leaves to the user's
  retry. It would also show **Ready** in Settings while a session host still
  holds the latch and withholds the tools.

The dialog already reports its own transport's failure.

### 5.6 The settings panel

- `.mcp-stdio-fields` and `.mcp-http-fields` set `display: grid`, which
  overrides the browser's `[hidden]` rule. An explicit `[hidden]` rule fixes
  it, as elsewhere in `style.css`.
- `renderMcpServerList` replaces the whole list. It keeps the scroll position
  of the settings page and of each open tool list, and returns focus to the
  same tool's same control. `setMcpToolSetting` disables the control before it
  saves, which can already drop the focus, so the place is noted before that.

## 6. Acceptance criteria

1. Driven in the running app, against the harness's local bare remote and fake
   `gh`: from **Create PR…** to **Done**, only one step is visible at a time,
   the footer stays in view at 1280×800 and 900×600, and each action shows its
   working text.
2. With a fake AWS key typed into the body, **Create pull request** shows the
   refusal and the override in the footer without scrolling; nothing is sent.
   Ticking it enables the button; typing one more character clears it.
3. During a slowed creation, the button reads "Creating…", and ×, Escape and
   the secondary button do nothing.
4. After a creation that fails, **Check and prepare again** finds an existing
   pull request, or returns to the editor with the user's edits intact. After a
   push that fails, it offers a new push, or moves on when the commit is on the
   remote. A mistyped base can be corrected without a second push.
5. After **Push** was clicked, no control in the dialog reads **Cancel**.
6. Engine and shell tests: each of the nine outcomes in requirement 13 leaves
   the task in the stated state; a settled task is absent from a new sweep of
   the same data directory; an unclear one is present.
7. A shell test: no form field can change the outcome or settle a task whose
   interrupted action is something else.
8. A settled check shows one status row in the conversation, live and after a
   reload, and the card is gone.
9. An engine test: opening the MCP transport against the fake server updates
   the inventory and leaves health unchanged, including a server latched as
   Failed; a failing one changes neither, however often it is repeated.
10. In settings: only the chosen transport's fields are visible, and unticking
    a tool near the end of a 40-tool list keeps the scroll position and focus.
11. The existing approval tests still pass: the push and the publication each
    send their exact prepared record with their own `approval` value.
12. The style guide has its *Dialogs* section and the live page shows the
    busy, error, override and done footers.

## 7. Implementation Notes

To be completed during implementation. Record:

- Why the recovery lookup ran three times on reopening during spec 37's
  rehearsal (its problem 6). The cause is not established; Task 1 looks for it
  before changing the card.
- The dialog's measured footer and body heights, before and after.
