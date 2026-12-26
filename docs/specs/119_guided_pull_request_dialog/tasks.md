# Spec 119 tasks

**Planned:** 2026-12-24

Implementation plan for [`proposal.md`](proposal.md). The cause of each problem
and the decisions (O1–O2, D1–D11) are in [`context.md`](context.md).

## Global constraints

- One task, one session (AGENTS.md).
- **Approvals do not change.** The push and the publication are separate, typed
  and one-shot, and each sends back its exact prepared record. No *Allow
  always*, no session grant, no automatic retry of a remote write. The tests
  that assert this stay green unedited:
  `the_delivery_dialog_keeps_push_and_publication_approvals_separate`,
  `the_pull_request_card_opens_the_dialog_and_approves_nothing_itself`,
  `a_push_needs_approval_push_and_nothing_else` and
  `a_pull_request_needs_approval_pull_request_and_neither_record_stands_in`.
- **The engine decides.** The window never sends an outcome, and never decides
  that a text is free of secrets.
- **No real GitHub in tests or in agents' checks.** Use the bare remote, the
  fake `gh` and the fake MCP server. Agents never push.
- **Order.** Tasks run in number order, one at a time. All five edit `app.js`,
  so none runs beside #54 Task 7, #117 Task 6 or #118 Task 6, or any other task
  holding `app.js`, `style.css` or `index.html`.
- **The style guide moves with the component.** A task that adds or changes a
  component updates `docs/UI_STYLE_GUIDE.md` and `docs/ui-style-guide.html` in
  the same change.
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
| 1 · A clear recovery answer settles the task (req 13, 14, 15) | Not started | |
| 2 · The guided dialog's frame (req 1–5, 19) | Not started | |
| 3 · The steps' contents and the model's card (req 6–12) | Not started | |
| 4 · MCP settings (req 16–18) | Not started | |
| 5 · Full walk, documentation and close-out | Not started | |

## Task 1 · A clear recovery answer settles the task (req 13, 14, 15)

Files: `workspace-engine/src/{recovery,session}.rs`,
`workspace-engine/src/delivery/pull_request.rs`,
`desktop-shell/src/{recovery,tests}.rs`, `static/{app.js,style.css}`.

- [ ] Before changing anything, reproduce spec 37's problem 6 on the harness:
      why did the lookup run more than once on reopening? Record the cause, or
      that it does not reproduce, in proposal §7.
- [ ] Engine: `inspect_pull_request` returns the outcome `never_sent` for a
      `prepared` record, without searching, and saves it as `not_created`.
- [ ] Engine: a function in `recovery.rs` beside `mark_failed` that takes the
      re-classified `RecoveredTask`, the definite outcome (an enum with the five
      values, so an unclear one cannot be passed) and the redacted message. It
      appends the `delivery_check` message, audits `task_recovery_decision` with
      `inspection_settled` and the outcome, then writes the status.
- [ ] `message_kind::DELIVERY_CHECK`, documented on `ChatMessage.kind`; confirm
      that `is_engine_notice` leaves it out.
- [ ] Shell: `apply_decision` maps the inspection's outcome, settles a definite
      one, calls `forget`, and adds `"settled"` to the response. An outcome it
      does not know is unclear.
- [ ] Card: `STATUS_ROW_KINDS` gains `delivery_check`. A settled answer removes
      the task from `recoveredTasks`, removes the card and reloads the session
      so the row is drawn from the log. An unclear one is kept on the task
      object with its time, and `createRecoveryCard` draws it again.
- [ ] Card: the check is `.btn-sm .btn-primary` and reads "Checking…" while it
      runs; **Mark failed** moves to the ⋮ menu when a check is offered.
- [ ] Tests: acceptance 6 and 7; the message is written before the status;
      rewrite `the_recovery_card_inspects_a_delivery_without_settling_it` for
      the new rule, keeping its assertions about the detail panel, and
      `an_interrupted_push_is_described_and_inspected_without_settling`
      (`desktop-shell/src/recovery.rs`), which expects the task to stay open
      after `not_landed`.
- [ ] The harness makes a new data directory and new fixtures on every start
      (`isolated_data_dir`). Add a way to start it again on an earlier run's
      directory without seeding.
- [ ] Drive acceptance 8 on the harness, including a reload and a restart on
      the same data directory.
- [ ] Docs: a dated note in spec 37 §5.5; `USER_GUIDE.md` *If Damaian stops
      halfway*; `TROUBLESHOOTING.md` ("A check does not settle the card"); the
      style guide's recovery card.

Checks: `cargo nextest run -p workspace-engine --test crash_recovery --test
pull_request_delivery`; `cargo nextest run -p desktop-shell recovery`.

## Task 2 · The guided dialog's frame (req 1–5, 19)

Files: `static/{app.js,style.css}`, `desktop-shell/src/tests.rs`, the style
guide's two files.

- [ ] One `step` value and one draw function for the step list, the visible
      section, the footer buttons and the message line (proposal §5.1's table).
      Remove every other place that hides or shows a section or a button.
- [ ] The footer: message line, secondary button, one filled button. Move
      `Push` and `Create pull request` out of their cards into it; the card
      texts stay in the step.
- [ ] Working state per action, and no way to close while one runs. Escape goes
      to an open confirmation first.
- [ ] **Cancel** / **Close** by whether **Push** was clicked in this dialog.
- [ ] Paths (proposal §5.1): already pushed, **Back**, a refused base, a failed
      push, an existing pull request at opening, while preparing and at
      creation, `canStart` false, draft preparation failed after a push, and
      opening from the model's card.
- [ ] Focus and scroll on each step change; live regions; `aria-current`.
- [ ] Style guide: a *Dialogs* section covering when to use a guided dialog, the
      step list, the footer's order, one filled button, **Cancel** versus
      **Close**, the busy text and where errors go. In the HTML page, replace
      the two delivery cards with the dialog's footer in its busy, error,
      override and done states.
- [ ] Tests, in the style of the existing delivery tests: one draw function
      sets visibility, the footer is outside the scrolling body, and closing is
      refused while busy.
- [ ] Drive acceptance 1, 3 and 5 on the harness. The fake `gh` needs a way to
      answer slowly; add it to the harness, not to the product.

Checks: `cargo nextest run -p desktop-shell delivery`.

## Task 3 · The steps' contents and the model's card (req 6–12)

Files: `static/{app.js,style.css}`, `desktop-shell/src/tests.rs`.

- [ ] Push step: labelled lines, commits as their own list, Git's report with
      its line breaks.
- [ ] `.app-dialog-input`'s height applies to single-line controls only. Check
      every other `textarea` that has the class. Open the Body box at its first
      line.
- [ ] Done step: the result only.
- [ ] Secret override from `error.payload.code`; the tick cleared and hidden by
      an edit to the title or body.
- [ ] After a failed creation: **Check and prepare again**, keeping the edited
      title and body when the new draft arrives. A secret refusal is not a
      failed creation: its preparation is still usable.
- [ ] `createPullRequestProposalCard`: "Preparing…" and disabled until the
      dialog opens or the error is shown.
- [ ] Tests: a route test that a secret refusal leaves the same preparation
      usable, with the secret removed and with the override; `app.js` assertions
      for the override's two rules.
- [ ] Drive acceptance 2 and 4 on the harness, and the model's card.

Checks: `cargo nextest run -p desktop-shell delivery`;
`cargo nextest run -p desktop-shell pull_request`.

## Task 4 · MCP settings (req 16–18)

Files: `workspace-engine/src/delivery/transport.rs`,
`workspace-engine/tests/pull_request_delivery.rs`, `static/{app.js,style.css}`.

- [ ] After a successful `list_tools`, `McpPullRequestTransport::open` records
      the listing (`McpToolInventory::record_listing`) under
      `repository_id_for_root`. Like `refresh_inventory`, a failed write never
      fails the delivery. It records no health (D6), with a comment saying why.
- [ ] The health line for a server with known tools and `unknown` health.
- [ ] `[hidden]` rules for `.mcp-stdio-fields` and `.mcp-http-fields`.
- [ ] `renderMcpServerList` keeps the scroll positions and returns focus to the
      same control of the same tool; `setMcpToolSetting` notes the place before
      it disables the control.
- [ ] Tests: acceptance 9.
- [ ] Drive acceptance 10 with a server that lists at least 40 tools.

Checks: `cargo nextest run -p workspace-engine --test pull_request_delivery`.

## Task 5 · Full walk, documentation and close-out

- [ ] Walk all twelve acceptance criteria on the harness in one build, at both
      window sizes and by keyboard only. Record the results here.
- [ ] `USER_GUIDE.md` *Pull Requests*: the guided steps, the override, **Check
      and prepare again**, and that **Create PR…** appears once the session has
      a first message. `TROUBLESHOOTING.md`: the failed-creation paragraph.
- [ ] Mark the fixed problems in spec 37 §7 with a pointer to this spec.
- [ ] Close-out per AGENTS.md *When a spec becomes Done*: the status line, the
      README row and *What to build next*, this table and header, `Depends on:`
      references, and the `CHANGELOG.md` Unreleased line.
- [ ] Left to the owner, not a condition for Done: the next real pull request
      made with it, through `gh` or an MCP server.
