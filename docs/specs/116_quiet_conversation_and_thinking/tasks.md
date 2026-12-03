# Spec 116 tasks

**Started:** 2026-12-02 — **Done:** 2026-12-03

Implementation plan for [`proposal.md`](proposal.md). The evidence, the code
survey and the decisions are in [`context.md`](context.md).

## Global constraints

- One task, one session (AGENTS.md).
- **Security boundaries hold.** Stored reasoning is model output leaving the
  model, so it goes through `SecretScanner` before it is written, and export
  scans it again. Stored thinking is never read into any model request,
  compaction, summary or memory.
- **The model's view is unchanged.** `is_engine_notice` keeps its explicit
  list, and new kinds never join it. Within-turn reasoning replay
  (`round_reasoning`, spec 47 §7) is untouched. Tasks 1 and 2 each prove it
  with a byte-identical request test.
- **The engine owns its words.** No engine sentence is reworded, and
  renderers never match engine text to decide a kind.
- **Additive formats only.** The new event and the `kind` values are
  optional. Old logs read as before, replay never invents them, and no log
  is rewritten.
- **Order:** Tasks 1 and 2 edit `chat/` modules, so they run in order and
  never beside another spec's `chat.rs` / `chat/` task (the README's pairing
  rule). Tasks 3–5 edit `app.js` and `style.css`, so they run in order and
  never beside another spec's task in those files. Task 3 needs Task 1, and
  Task 5 needs Task 2. Task 4 needs neither and may run before them.
- **Checks:** scoped checks per task. The workspace gate stays with CI.
- **UI changes** are checked in the running app with
  `serves_the_ui_for_manual_inspection`, on its own port
  (`DAMAIAN_UI_INSPECTION_PORT`, never 4765) and its own data directory, and
  stopped by PID. A real session may be copied *from* the user's data
  directory into the harness's throwaway one, as context §Evidence did.
  Never write to the user's data directory.

| Task | State | Durable result |
|---|---|---|
| 1 · Store thinking (req 1–3, 5–7, D6, D7) | Done 2026-12-02 | `model_thinking_recorded` (`taskId`, `messageId`, `round`, `text`, `chars`, `truncated`) is appended after the round's first message (action summary, request, undecodable summary, answer), redacted then capped at `MAX_STORED_THINKING_CHARS` = 32,000. `chars` is the post-redaction length before the cap, so a cut row can state what it was cut from. `ChatMessage.thinking` is attached on read; `/api/session` and the `done` payload carry it; `ChatTurnResult.thinking` carries the final answer's (or pause request's) record for Task 3. Search excludes it; export shows it as "#### Thinking" and scans it again. Tests: four records on a three-round+answer turn, redaction, 40k cap, byte-identical next request and compaction with/without records, rewind removes it, old log reads `None`, export/search. Local checks: `scripts/quality-gate.sh fmt node lint typos deny`, scoped clippy for both crates, and `npm run specs:check` passed; the workspace gate is left to CI. `workspace-engine` 2,904/2,906 in one full run, with two unrelated timing flakes (`shell_path` timeout, `symbol_index` LSP timeout) that passed individually; `desktop-shell` 400/400. The full seven-check gate passed in CI on 2026-12-02 (Quality run 46884085898). |
| 2 · Tag engine status lines (req 12, 14–16, D5) | Done 2026-12-02 | `session::message_kind` holds the eight constants, documented on `ChatMessage::kind`. Pauses that end through `RoundStop` or the plan review carry the kind in a new `TurnProposals.response_kind` (`Option<&'static str>`), and `finish_turn`'s ordinary append writes it with `append_message_with_kind`: `approval_request` (`dispatch.rs` command pause), `patch_prepared` (`handle_propose_patch`), `question_paused` (`ask_user`) and `plan_proposal` (`agentic_turn.rs` plan review). A repair stall that replaces the response with its report sets `verification_report`. `verification_turn_result` gained a required `kind` argument: `checks_need_approval` (check and build-check card), `baseline_offer` (failure baseline) and `verification_report` (the three report sites in `verify.rs`/`repair.rs`, including the uncertain-repair question). `continue_after_plan_review` tags every plan decision written as a user message (both approvals and the decline, plus the asked-for-changes text, which goes through the same append) as `plan_decision`. Words and roles are unchanged, `is_engine_notice` is unchanged, and `/api/session` already serialised `kind`, so no shell change was needed. The CLI prints `result.response`, which is unchanged. **Deviations:** (1) A *blocked* command (`Blocked by local policy … Damaian will not run it`) stays untagged: it is a refusal, not an approval request. (2) Fetch, MCP-call and browser-diagnostic approval lines are not in requirement 12, so they stay untagged. (3) The pre-reminder branch of `finish_turn` (a true completion after a plan reminder) still appends untagged, because it only ever writes a model answer. No existing test pinned these messages' `kind` as `None`, so none needed updating. **Tests:** new `foundation::status_line_kinds_do_not_change_the_next_request` and `compaction::a_compaction_request_is_byte_identical_with_and_without_status_kinds` (all eight kinds, tagged vs stripped). Kind assertions were added to `foundation::chat_dispatches_propose_patch_tool_call_and_returns_reviewable_patch` (`patch_prepared`), `foundation::chat_resumes_after_command_approval_and_answers_using_the_result` (`approval_request`; summary and answer stay `None`), `clarification`'s `paused_on_question` helper (`question_paused`), `plan_turn::a_declined_plan_stops_the_work_it_was_holding_back` (`plan_proposal`, decline `plan_decision` with role `user`, prompt and answer untagged), `plan_turn::approving_the_plan_lets_the_patch_through` (approval `plan_decision`, then `patch_prepared`) and `repair_baseline::a_baseline_that_needs_approval_asks_once_with_why_and_then_classifies` (`checks_need_approval` → `baseline_offer` → `verification_report`). **Local checks:** `scripts/quality-gate.sh fmt node lint typos deny` (deny run outside the sandbox, which makes its advisory lock read-only), `cargo clippy -p workspace-engine -p desktop-shell -p damaian-cli --all-targets --locked -- -D warnings`, and `npm run specs:check -- --strict` passed. `cargo nextest run -p workspace-engine -p desktop-shell -p damaian-cli --locked`: 3,311/3,325 in the sandbox. The 14 failures were 13 `desktop-shell` worker tests, which cannot bind a Unix socket in the sandbox, and the FSEvents watcher test. All 50 tests matching that filter passed outside the sandbox. Deterministic eval tier: 66 pass, 0 fail. The workspace gate is left to CI. **For Task 5:** the kinds arrive on `/api/session` messages as `kind`. A paused turn's last assistant message is the tagged line (`question_paused`, `approval_request`, `patch_prepared`, `plan_proposal`, `checks_need_approval`, `baseline_offer`), so req 14's trailers attach to a status row. `approval_request` rows are still absorbed by spec 68's `approvalRequestFor`, which does not look at `kind`. The live `done` payload has no kind: `response` is the same text, and the tagged message appears on the next draw. `plan_decision` has role `user`; `git_api.rs`'s commit-draft lookup (`role == "user" && kind.is_none()`) now skips it, as context §Survey intended. |
| 3 · Show thinking (req 4, 5, 7) | Done 2026-12-02 | `app.js`: `renderThinkingRow(thinking)` returns null when there is no `thinking.text` (old logs, providers without reasoning, req 7), else a `.thinking-row` whose `createDisclosure` trigger (`.thinking-trigger`) reads `Thinking (${formatCharCount(chars)} chars)` (the original count) over a `.thinking-detail` holding `.thinking-text` (`textContent`, never Markdown) and, when `truncated`, `.thinking-cut` "Cut at 32,000 of N characters." (`STORED_THINKING_CAP` mirrors the engine's `MAX_STORED_THINKING_CHARS`). `prependThinkingRow(body, thinking)` puts it at the top of a body. **Activity:** `renderActivityGroup` appends the absorbed approval request's thinking, then the action's, as siblings of `.activity-step` just before the step, so the `Activity (N steps)` count is unchanged. **Ungrouped:** `renderMessages` prepends it for system-line kinds and non-assistant bubbles at once, for assistant bubbles in `finalizeChatMessage(…).then(…)` (finalize replaces the body), and puts it before the card in a question article. **Live:** each of the ten turn `done` handlers that ends in a fresh bubble (`sendChatPrompt`, the ask stream, `runVerificationStream`, and the question, fetch, fallback, context-review, round-budget, plan and other resume streams) calls `prependThinkingRow(<bubble>.body, payload.thinking)` right before `appendProposals`, after any finalize/update. The reattach path (`appendProposals({ message: bubble \|\| log, body }, live, …)`) is deliberately not given one: it redraws cards on a reloaded bubble that already has its row. `style.css`: `.thinking-row`, `.thinking-trigger` (500 weight), `.thinking-detail` (left rule like `.activity-request`, `[hidden]` → none), `.thinking-text` (muted 12px, `pre-wrap`), `.thinking-cut` (italic); no own scroll box (D8). `docs/ui-style-guide.html`: one card under Conversation activity — an Activity (2 steps) with a collapsed and an expanded Thinking row, and an answer with a cut row. `tests.rs`: `thinking_session` seed in `serves_the_ui_for_manual_inspection` (rows on actions 1 and 2, the second cut 32,000 of 40,000, none on action 3, one on the answer; text with `**…**` and `<b>`). No engine files changed. **Tests:** `cargo nextest run -p desktop-shell --locked` 400 passed, 28 skipped (run outside the sandbox; inside it the worker-supervisor tests fail with `PermissionDenied`, unrelated); `cargo clippy -p desktop-shell --all-targets --locked -- -D warnings`; `scripts/quality-gate.sh fmt node lint typos deny` (deny outside the sandbox, which blocks its advisory-db lock); `npm run specs:check -- --strict`. The workspace gate is left to CI. **Live check:** the harness on port 4933 with its own isolated data dir, stopped by PID. Reload of the seeded session: `Activity (3 steps)`, detail order row · step · row · step · step, labels `Thinking (158 chars)` / `Thinking (40.0k chars)` / `Thinking (69 chars)`, all collapsed; the cut row ends "Cut at 32,000 of 40,000 characters." with 32,000 characters of text; `**…**` and `<b>` shown literally; the answer's body starts with its row. The live `done` path was driven by replacing `streamRequest` in the page with a stub that sends a token and a `done` carrying `thinking` into the real `sendChatPrompt`: the row (`Thinking (1.2k chars)`) is the answer body's first child after finalize, with the Markdown answer rendered below it. No real model call was made. The style guide was served over a throwaway static server (the pane's `data:` preview cannot resolve its relative stylesheet) and its specimen rendered. **Deviations:** none from the task. **For Task 5:** `renderStatusRow` must call `prependThinkingRow(body, message.thinking)` after any Markdown render that replaces its body, since a request, `question_paused` or `plan_proposal` row can be a round's first message; a long row's collapsed detail should still show the Thinking row first. |
| 4 · Tool result previews (req 8–11, D2, D8) | Done 2026-12-02 | `app.js` `renderResultBlock(text, { tailLines })` builds one `.activity-result` block: a `<pre class="activity-step-result">` with `textContent`, and for stored text over 13 lines (a single trailing newline is not counted as a line) the first 10 lines, a `… N more lines …` marker, and the last 3 lines when `tailLines` is 3, plus a `btn-sm btn-quiet activity-result-expand` **Show all N lines**. The trigger replaces the preview with the whole stored text and removes itself; every stored byte, including the final newline, is shown. A stream ending in `\n[truncated]` gets `.activity-result-note` "Output was cut before the model saw it; the rest was not kept.": hidden behind a preview until expansion, shown at once when the stored text already fits (no button). Used for #67's generic `<pre>` (`renderActivityGroup`) and for each spec 68 stdout/stderr stream (`renderCommandStep`, `tailLines: RESULT_PREVIEW_TAIL_LINES`); `data-stream` was unused and is gone. `style.css`: `.activity-step-result` lost `max-height: 240px` and `overflow: auto`, so the Activity detail's 420 px cap is the only scroll; new `.activity-result` (grid), `.activity-result-expand`, `.activity-result-note` (warn). `docs/ui-style-guide.html`: the Activity note no longer says results scroll at 240 px, and two new specimens show a 20-line truncated command stream previewed and expanded. No Rust files changed. **Tests:** `cargo nextest run -p desktop-shell --locked` 398 passed, 28 skipped (including `static_assets_use_one_button_scale_and_drawn_icons`); `cargo clippy -p desktop-shell --all-targets --locked -- -D warnings`; `scripts/quality-gate.sh fmt node lint typos deny`; `npm run specs:check`. **Live check:** `serves_the_ui_for_manual_inspection` on port 4921 with its own data dir, two real sessions from the owner's data directory copied read-only into the harness data dir with only `repositoryId` rewritten. Session A: 54 result blocks, long generic reads previewed (e.g. 230 lines → 10 + `… 220 more lines …`, **Show all 230 lines**); after expansion 230 lines, no marker/button, computed `max-height: none`, `overflow: visible`. Session B: four command previews (e.g. 37 lines → 10 + `… 24 more lines …` + 3, **Show all 37 lines**), expanded in place. Neither real session had a `[truncated]` stream, so that branch and the short truncated case were driven by calling `renderResultBlock` in the page: preview note hidden, expanded note shown, stored `[truncated]` line kept. Style-guide specimens rendered in the browser. No deviations from the task. **For Task 5:** `.activity-result`/`.activity-result-expand`/`.activity-result-note` are reusable by any result surface; the helper is top-level and takes only text, so status rows can call it if a result ever appears there. **For Task 3:** Thinking rows are separate and not affected; result blocks are always drawn inside the Activity step that owns them. The full seven-check gate passed in CI on 2026-12-02 (Quality run 46884085898). |
| 5 · Status rows (req 13, 14, 16) | Done 2026-12-02 | `app.js`: `STATUS_ROW_KINDS` (the eight engine kinds), `isStatusRow(message)` and `renderStatusRow(message)`. `renderMessages` routes a tagged message there right after the plan-reminder/memory-refusal branch, by `kind` only. The row is `.message.status` with a visually hidden "Status" label and a `.message-body`; an assistant-role row also keeps `assistant`, because reload reattachment (paused-turn cards, superseded patches, worker approvals) looks up a task's last `.message.assistant`. `plan_decision` (role `user`) gets neither `user` nor "You", and no rewind check runs for it. Text of at most 3 lines (after trimming, a final newline not counted) and 300 characters is drawn whole with the client `renderMarkdown`, synchronously; longer text gets a `createDisclosure` trigger (`.status-trigger`) holding its first non-empty line, over a collapsed `.status-detail` with the whole text as Markdown. The Thinking row is prepended to the body (short) or to the top of the detail (long). The answer's trailers (stop row, plan panel, diagnostics, turn notes, context link, usage) moved into one `attachTurnTrailers(bubble, message, finalized)` closure inside `renderMessages`, used by both the answer path (same order as before) and a status row that ends its turn. Grouping is untouched: `approvalRequestFor` still runs before rendering, so an approved request folds into its step, and a declined one becomes a status row instead of a bubble. `style.css`: `.message.status` (no border or background, muted 13px, 0 4px padding), `.message.status .status-trigger` (400 weight, scoped so it beats `.disclosure`, declared later), `.status-detail` (left rule, `[hidden]` → none). `docs/ui-style-guide.html`: one Conversation activity card with a short row, a collapsed long `plan_decision` row and an expanded `plan_proposal` row. `tests.rs`: `status_rows_are_chosen_by_the_engines_kinds_and_never_by_text` (the client list equals `session::message_kind`'s eight constants in order, and the renderer contains no engine sentence) and a `status_rows_session` harness seed: three turns using `append_message_with_kind` with the engine's own wording, all eight kinds, an approved command, thinking on the short `patch_prepared` row and the long `plan_proposal` row, usage on each turn and a plan on the `question_paused` turn. No engine files changed. **Tests:** `cargo nextest run -p desktop-shell --locked` 401 passed, 28 skipped (outside the sandbox, which blocks the worker tests' Unix sockets); `cargo clippy -p desktop-shell --all-targets --locked -- -D warnings`; `scripts/quality-gate.sh fmt node lint typos deny` (deny outside the sandbox); `npm run specs:check -- --strict`. The workspace gate is left to CI. **Live check:** `serves_the_ui_for_manual_inspection` on port 4937 with its own throwaway data dir, stopped by PID. Seeded session: 7 status rows plus the `approval_request` folded into `Activity (1 step)` (its "Approval request" sub-row inside the `$ cargo test …` step); `plan_proposal` and `verification_report` long and collapsed, their trigger the first line, the Thinking row first in the plan's detail; `patch_prepared` short with its Thinking row on top; `plan_decision` labelled Status, class `message status`; the turn indicator (usage) under `patch_prepared`, `verification_report` and `question_paused`, and the plan panel under `question_paused`. Computed body style: 0 border, transparent background, 13px muted; trigger weight 400 after a fix (it first computed 600). One old real session from the owner's data dir (`session_18ebda8c2b286d88_35d8_2`, a snake-game feature with 7 untagged "I've prepared a patch" lines) was copied read-only with only `repositoryId` rewritten: 30 rows, 0 status rows, every patch line still a `message assistant` bubble. The style-guide specimen was checked over a throwaway static server. **Deviations:** (1) No real session yet carries the tags (Task 2 landed today), so the eight kinds were checked on the seeded session, written through the engine's own append API, not on a model-driven new session. (2) Live, a status line still streams into an ordinary bubble and becomes a row on the next draw (session switch, reload, rewind): the `done` payload has no kind (Task 2's note), and adding one needs an engine field on `ChatTurnResult` plus `json.rs`, outside this task's files. (3) Short rows use the client `renderMarkdown` as the task says, not `/api/render-markdown`, so a path in a status row is not a clickable file reference. **For Task 6:** document status rows in USER_GUIDE (short whole, long collapsed, old sessions keep bubbles) and the live-until-redraw behaviour of deviation 2; consider recording deviation 2 in OBSERVATIONS if the owner wants live rows. |
| 6 · Documentation and close-out (req 17) | Done 2026-12-03 | Every name below was checked against the source (`session.rs` `message_kind`, `MessageThinking`, `MAX_STORED_THINKING_CHARS`, `append_model_thinking`, the export code, `json.rs` `thinking_json`, `app.js`'s row and preview strings). `docs/USER_GUIDE.md`: the spec 81 sentence "the reasoning itself is never shown" now says the text appears as a Thinking row once its message is drawn; *Intermediate steps and the answer* gains three paragraphs (Thinking rows: placement, plain text, not counted as steps, redacted, 32,000-character cap and its "Cut at" line, never sent back, not searched, exported, none for old sessions or non-reasoning providers; long result previews: 13-line threshold, 10 + 3 lines, **Show all N lines**, one scroll, the `[truncated]` note and the 8,000/4,000 model copy; status rows: the eight lines, 3 lines/300 chars shown whole, longer collapsed to the first line, `plan_decision` not **You** nor a rewind point, trailers on a turn-ending row, live-until-redraw, old sessions keep bubbles); *Search and Export* says search skips thinking and export carries it under **Thinking**. `docs/TROUBLESHOOTING.md`: `model_thinking_recorded` added to the session-log event list; a new *Thinking rows and status rows* section (payload fields, redact-then-cap, where it is attached and read, export, rewind, a `jq` listing; why a Thinking row is missing; the eight `kind` values in a table with the `jq` that lists them, `is_engine_notice` unchanged; why an engine line is still a bubble, including Task 2's deliberately untagged lines; what a cut result means), and a symptom-index row. `SECURITY.md` *Secret Handling*: stored reasoning crosses the scanner before it is written and again on export, and never returns to a model. Spec 81 §2 req 3 and §3 point at this spec. Spec 37's `Depends on:` no longer says its tasks wait on #116. README *What to build next* moves #116 to Done and names #37 as the ready, planned next item; the CHANGELOG `Unreleased` **Next** row held only this spec's line, so the row was removed and nothing promoted (the owner's call). **Not done here:** OBSERVATIONS 53's disposition lives in the local-only `docs/PLAN/` of the main checkout, which this worktree session may not edit; the owner should append "Spec 116 Done 2026-12-03" to its **Promoted** cell. No code changed, so no clippy or tests ran. **Local checks:** `scripts/quality-gate.sh fmt node lint typos deny` passed (deny outside the sandbox), and `npm run specs:check -- --strict` passed (112 specs agree). The full seven-check gate passed in CI on 2026-12-03 (Quality run 46925905463). |

## Task 1 · Store thinking (req 1–3, 5–7, D6, D7)

- [x] `model_thinking_recorded` session event: `taskId`, `messageId`,
      `round`, `text`, `chars` (the original count), and `truncated`. Write it
      right after the first message the round appends: the action summary,
      the request, the undecodable-call summary or the answer. A round that
      appends nothing records nothing.
- [x] The text is `scanner.redact(reasoning)`, then capped at 32,000
      characters (an engine constant).
- [x] Session reads attach the record to its message as `thinking` (`text`,
      `chars`, `truncated`), in `/api/session` JSON. The turn result and the
      `done` payload carry the final answer's thinking.
- [x] `search_sessions` does not match it; add a test. Spec 53's export
      includes it under its message, labelled "Thinking", through the
      scanner.
- [x] Tests:
      - a three-round turn with an answer (mock reasoning) records four
        events on the right messages;
      - a reasoning with a detectable secret is stored redacted;
      - a 40,000-character reasoning is cut, with `truncated` and the
        original count;
      - the next turn's request and a compaction are byte-identical with and
        without the records;
      - a rewind before the message removes its thinking;
      - an old log reads with no `thinking`.

Files: `crates/workspace-engine/src/{session.rs,chat/agentic_turn.rs,chat/types.rs}`,
`crates/desktop-shell/src/json.rs`, the export code from spec 53, and tests.
Checks: `cargo clippy -p workspace-engine -p desktop-shell --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --lib` plus the session and chat
integration tests this touches; `cargo nextest run -p desktop-shell`.

## Task 2 · Tag engine status lines (req 12, 14–16, D5)

- [x] Call `append_message_with_kind` at each site in context §Survey with
      the kind requirement 12 names. Roles and text are unchanged. Find the
      plan-decline text beside the two approval texts in `plan_flow.rs`, and
      tag it `plan_decision` too.
- [x] Document the new values on `ChatMessage::kind`.
- [x] Leave `is_engine_notice` unchanged. A test asserts that a turn's next
      request and its compaction are byte-identical with the tags and with
      them stripped.
- [x] Update every test that pins one of these messages' `kind` as `None`.
- [x] The CLI prints the same text.

Files: `crates/workspace-engine/src/{session.rs,chat/formatting.rs,chat/mod.rs,chat/plan_flow.rs,chat/verify.rs,baseline.rs}`
and wherever the command approval pause appends its request. Tests.
Checks: `cargo clippy -p workspace-engine -p desktop-shell -p damaian-cli --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --lib` with the plan, verification and
baseline integration tests; the deterministic eval tier.

## Task 3 · Show thinking (req 4, 5, 7)

- [x] `renderActivityGroup`: a collapsed `Thinking (2.1k chars)` row
      (`createDisclosure`, `formatCharCount`) before the step whose action
      message carries `thinking`. The detail is `textContent` in a
      pre-wrapped block. A cut text ends with a line saying it was cut at
      32,000 of N characters. The step count is unchanged.
- [x] An ungrouped message with `thinking` (answer, request, status row) gets
      the same row at the top of its body.
- [x] Draw the final answer's Thinking row from the `done` payload, without a
      reload.
- [x] Style-guide specimen: Thinking, collapsed and expanded.
- [x] Live check on the harness: seed a turn with thinking on two actions and
      the answer.

Files: `crates/desktop-shell/static/{app.js,style.css}`, `docs/ui-style-guide.html`,
and the harness seed in `crates/desktop-shell/src/tests.rs`.
Checks: `scripts/quality-gate.sh node lint`; `cargo nextest run -p desktop-shell`.

## Task 4 · Tool result previews (req 8–11, D2, D8)

- [x] One helper builds a result block: lines over 13 become the first 10, a
      `… N more lines …` marker, and **Show all N lines** (a button). A
      command stream also keeps its last 3 lines. Text goes in through
      `textContent`.
- [x] Use it for #67's generic `<pre>` and for each of spec 68's stdout and
      stderr streams.
- [x] Expanded results show every stored line. Drop
      `.activity-step-result`'s `max-height`, so the Activity detail is the
      only scroll.
- [x] A stored stream ending in `\n[truncated]` expands to say: "Output was
      cut before the model saw it; the rest was not kept."
- [x] Style-guide specimen: a long command result, previewed and expanded.
- [x] Live check on a copied real session with long results.

Files: `crates/desktop-shell/static/{app.js,style.css}`, `docs/ui-style-guide.html`.
Checks: `scripts/quality-gate.sh node lint`.

## Task 5 · Status rows (req 13, 14, 16)

- [x] `renderMessages`: a message whose `kind` is one of requirement 12's
      eight renders through one `renderStatusRow` (`.message.status`):
      - text of at most 3 lines and 300 characters is shown whole, through
        the client Markdown renderer, as assistant text is today;
      - longer text shows its first line as a `createDisclosure` trigger,
        with the whole text as the detail.
- [x] A `plan_decision` row has no **You** label and is not a rewind anchor
      (as `plan_reminder` is not, spec 66 D10).
- [x] When the row is its turn's last assistant message, usage, the plan
      panel, the stop row and Continue task attach to it as they do to an
      answer.
- [x] Spec 68's `approvalRequestFor` absorption still folds an approved
      request into its step.
- [x] Style-guide specimen: the short and long rows.
- [x] Live check in a new session that produces each kind: the eight rows,
      and an old copied session unchanged.

Files: `crates/desktop-shell/static/{app.js,style.css}`, `docs/ui-style-guide.html`,
and the harness seed.
Checks: `scripts/quality-gate.sh node lint`; `cargo nextest run -p desktop-shell`.

## Task 6 · Documentation and close-out (req 17)

- [x] `docs/USER_GUIDE.md`: Thinking rows (what they are, that they are
      redacted and never sent back, not searched, exported); result previews
      and what "cut before the model saw it" means; status rows.
- [x] `docs/TROUBLESHOOTING.md`: where thinking lives in the session log
      (`model_thinking_recorded`); why old sessions show no thinking and keep
      their bubbles.
- [x] `SECURITY.md`: stored reasoning crosses the secret scanner and never
      returns to a model.
- [x] Spec 81 §3: point its reasoning-text non-goal at this spec.
- [x] Close out: this spec's Status, its README row, **What to build
      next**, the CHANGELOG `Unreleased` line, `npm run specs:check -- --strict`,
      and OBSERVATIONS 53's disposition (local-only, so left to the owner; see
      the Task 6 row).

Checks: `scripts/quality-gate.sh fmt node lint typos deny`.
