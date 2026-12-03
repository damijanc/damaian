# Feature Spec: A Quiet Conversation — Thinking, Bounded Results and Status Rows

Status: Done 2026-12-03 (specified and started 2026-12-02; all 6 tasks in [tasks.md](tasks.md); the full seven-check gate passed in CI on 2026-12-03, Quality run 46925905463)
Order: 116 of 116
Plan: none. Written from OBSERVATIONS 53 (2026-10-26, "the conversation is a
flat stream of full-size bubbles"), whose last note says spec 67 built the
collapsed Activity, the collapsed plan steps and the repair preview, and left
two items open: the thinking surface and a per-result full-output disclosure.
A reload of two real sessions on 2026-12-02 found a third, larger source of
clutter that the observation did not name. The evidence, the code survey and
the owner's decisions are in [context.md](context.md).
Depends on: [#67](../67_conversation_activity_and_plan_hierarchy.md) (the
Activity disclosure this extends), [#68](../68_ui_chrome_and_command_activity/proposal.md)
(command steps, their per-stream output and the absorbed approval request),
[#81](../81_thinking_phase_while_the_model_reasons.md) (the live **Thinking**
phase, whose non-goal deferred showing the text to a storage and redaction
decision), [#53](../53_session_search_and_export/proposal.md) (session search
and export, which this spec extends to thinking) and
[#114](../114_verification_verdict_first/proposal.md) (the verification
report whose stored text this collapses). All are built, so this spec is
ready to start.

## 1. Motivation

Spec 67 made a turn's intermediate work one collapsed **Activity**. Three
things still make the conversation hard to read (see
[context.md](context.md) §Evidence):

- **Engine status lines render as answers.** On reload, every message the
  engine writes when it pauses or reports is drawn as a full assistant bubble.
  A spec 33 Task 2 session redraws as 62 rows, and 33 of them are assistant
  bubbles. Among them: "These checks need your approval before verification
  can continue." ×6, "A check failed. Run it on the files as they were…" ×4,
  "I've prepared a patch (`patch_…`)…" ×5, "I need an answer from you before
  continuing." ×2, three verification reports flattened into one paragraph of
  label/value pairs (290–825 px tall), the plan text twice (253 and 289 px),
  and the engine's "The user reviewed the plan and approved it…" drawn as a
  **You** bubble. In a second session, a 130-message turn redraws as 29 rows,
  and 12 of them are a "patch prepared" line and a "No check ran" report,
  repeated for each of six patches.
- **A tool result scrolls inside a scroll.** The stored result is what the
  model saw. A command keeps stdout to 8,000 characters and stderr to 4,000,
  and a read keeps at most 400 lines. It renders as a 240 px scrolling `<pre>`
  inside the Activity's 420 px scrolling detail. One Activity in the spec 33
  session holds 8,208 px of content in its 420 px box, and single results run
  to 7,039 px in their 240 px boxes. Nothing tells the reader how long a
  result is or whether the model saw all of it.
- **The model's thinking is invisible.** DeepSeek and OpenRouter return
  reasoning on every round. The engine replays it to the provider within the
  turn and then discards it. Since spec 81, the user sees only "Thinking ·
  1.2k chars" while it streams, and never why the model did what it did.

## 2. Requirements

### Thinking

1. A model round's reasoning is stored with the session: once, against the
   first message that round writes (its first action summary, its request,
   or its answer). A round that writes no message (stopped or failed
   mid-stream) stores none.
2. Stored reasoning has gone through the secret scanner first, and is then
   capped at 32,000 characters per round. The record keeps the original
   character count and whether the text was cut.
3. Stored reasoning never reaches a model. It is not added to any later
   request, compaction, summary or memory. Within a turn, replay to the
   provider stays exactly as it is today, from memory.
4. A round's thinking renders as a collapsed **Thinking (2.1k chars)** row:
   - inside the Activity, before that round's first step;
   - otherwise, at the top of the message it belongs to.

   The text is plain, never Markdown. Thinking rows do not count as Activity
   steps.
5. The final answer's thinking is in the turn's `done` payload, so the answer
   shows its Thinking row without a reload.
6. Session search does not match thinking. Session export (Markdown and JSON)
   includes it under its message, labelled, redacted again on the way out.
7. Old sessions and providers that return no reasoning render exactly as
   today. There is no setting.

### Tool results

8. A tool result longer than its preview shows only the preview:
   - the first 10 lines;
   - for a command, per stream, also the last 3 lines;
   - a "… N more lines …" marker between them;
   - a **Show all N lines** control.
9. **Show all** expands the stored result in place. The result has no scroll
   box of its own; the Activity's own cap (spec 67 requirement 3) is the only
   scroll. A collapsed preview is never remembered across redraws.
10. When the stored text was cut before the model saw it (it ends in the
    engine's `[truncated]` marker), the expanded result says so plainly. The
    rest was never kept, and the line says that too.
11. The stored text is unchanged. The preview is presentation only.

### Status rows

12. The engine tags these messages with a `ChatMessage.kind` where it writes
    them:

    | Message | Kind |
    | --- | --- |
    | The patch-prepared line | `patch_prepared` |
    | The two "needs your approval before verification" lines | `checks_need_approval` |
    | The baseline offer | `baseline_offer` |
    | The question-paused line | `question_paused` |
    | A command approval request ("Asks first: …") | `approval_request` |
    | "Before going further, here is the plan:" | `plan_proposal` |
    | The plan approval and decline text written as a user message | `plan_decision` |
    | The verification report text | `verification_report` |

    Words and roles are unchanged.
13. A tagged message renders as a quiet one-line status row, not an
    answer bubble.
    - Text of at most 3 lines and 300 characters is shown whole.
    - Longer text shows its first line as a collapsed disclosure, with the
      whole text as the detail.
    - A `plan_decision` row is never labelled **You** and is never a rewind
      anchor.
14. A tagged message that is its turn's last assistant message still carries
    the turn's trailers: usage, plan panel, stop row and Continue task.
15. Tagging changes nothing the model sees. `is_engine_notice` and every
    request, compaction and replay path stay byte-identical. Spec 68's
    approval-request absorption keeps working.
16. Untagged messages, including every message in old logs, render as today.
    There is no matching on text.

### Everywhere

17. `npm run lint:web` passes. The style guide gains Thinking, result
    preview and status-row specimens. Every changed surface is checked in the
    running app on a real session's copy.

## 3. Non-goals

- **Live reasoning text.** The indicator keeps spec 81's character count
  while the model thinks. The text appears once its message is drawn.
- **Storing more command output than the model saw.** Full output beyond
  the 8,000/4,000-character model copy is not kept. The owner chose not to
  add a stored artifact (context D3).
- **A setting for keeping thinking.** It is data from the model, like an
  answer, stored redacted (context D4).
- **Redrawing the live verification card on reload.** The reloaded report is
  a collapsed status row of its stored text. Rebuilding spec 114's card from
  events belongs with spec 114's open reattachment finding.
- **Rewording any engine message.** The engine's words stay. This spec only
  changes how they are drawn.
- **Rewriting old logs**, or recognising untagged engine sentences in them.
- **Thinking on calls outside an agentic round.** Compaction summaries, the
  commit draft and patch generation are unchanged, as in spec 81.

## 4. Acceptance criteria

- A DeepSeek turn with three tool rounds and an answer stores four thinking
  records, all redacted and attached to the right messages. Its Activity shows
  three Thinking rows before their steps, and the answer shows one, live and
  after reload.
- A reasoning text that contains a secret the scanner detects is stored and
  shown redacted. Text longer than 32,000 characters is cut, and the record
  says `truncated` with the original count.
- The next turn's request and a compaction of that session are byte-identical
  with and without the thinking records.
- Session search for a word that appears only in thinking finds nothing.
  Export includes the thinking, labelled and redacted.
- A 230-line command result shows 10 + 3 lines, the "… 217 more lines …"
  marker and **Show all 230 lines**. Expanding shows every stored line, with
  no inner scroll box. A result ending in `[truncated]` says that it was cut
  before the model saw it.
- In a new session, each of the eight tagged kinds renders as a status row,
  and none as an answer bubble. A paused turn's `question_paused` row still
  carries usage and the plan panel. A `plan_decision` row is not **You** and
  is not a rewind anchor.
- An approved command still folds its `approval_request` into its Activity
  step (spec 68).
- The two real sessions from context §Evidence, copied into a throwaway data
  directory, render their messages as they did before this spec. Old logs
  carry no tags and no thinking. Only their tool results change, to previews.
- `npm run lint:web` is clean, and the style-guide specimens render.
