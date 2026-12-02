# Spec 116 context: evidence, survey and decisions

Background for [proposal.md](proposal.md). It records what the conversation
looked like on 2026-12-02, after specs 67 and 68, what the code does today,
and the owner's decisions.

## Evidence

Two real sessions from the owner's data directory were copied, read-only,
into the throwaway data directory of `serves_the_ui_for_manual_inspection`.
Only `repositoryId` was rewritten, to the harness repository's. They were
reloaded in the running UI on port 4917.

**Session A** (a snake-game review and fix, 2026-11-27/28): 130 messages
(2 user, 74 assistant, 54 tool), redrawn as 29 rows.

- 6 rows are Activity disclosures, so spec 67 works.
- 6 rows are "I've prepared a patch (`patch_…`) for N files. Review the diff
  and apply or reject it when ready." (102–217 px each, with the turn's usage
  and plan under them).
- 6 rows are a verification report's stored text: "No check ran: 1 check
  skipped…". The label/value block is flattened into one paragraph ("Checks
  passed none Checks failed none Checks skipped…").
- The plan text "Before going further, here is the plan: …" is one 235 px
  bubble.
- The engine's "The user reviewed the plan and approved it. The plan is
  now: … Continue with the current step. You were about to: …" is a 159 px
  **You** bubble.
- "I need an answer from you before continuing." is a full bubble directly
  under the question card that says the same thing.

**Session B** (spec 33 Task 2, MCP timeouts, 2026-11): redrawn as 62 rows. 15
are Activity disclosures and 33 are plain assistant bubbles:

| Bubble | Count | Height |
|---|---|---|
| "These checks need your approval before verification can continue." / "The build check needs…" | 6 + 2 | 55 px each |
| "A check failed. Run it on the files as they were before this task's changes…?" | 4 | 55 px |
| "I need an answer from you before continuing." | 2 | 55 px |
| "I've prepared a patch (`patch_…`)…" | 5 | 102–217 px |
| Verification report text ("Verification stopped because…", "Verification failed…", "No check ran…") | 4 | 290–825 px |
| "Before going further, here is the plan:" | 2 | 253, 289 px |
| "Asks first: …" with the command, not absorbed (declined or still pending) | 1 | 170 px |
| Genuine mid-turn model reports (verification investigations, status answers) | 5 | 408–1186 px |

Only the last group are answers in the user's sense. The rest are engine
status lines that the live UI shows as cards, or that the next card already
says.

**Tool results.** Across six of the largest real sessions, tool results had
these sizes:

| Sessions | Median | p90 | Largest |
|---|---|---|---|
| The two most recent (2026-11-27/28) | 1.4–1.6k chars | 6.7k chars | 7.9k chars |
| Older sessions | 1.9–3.7k chars | 7.7–14.9k chars | 20–34k chars |

Between 15% and 42% of results per session are over 100 lines.

In session B's first Activity, expanded, the detail is 420 px tall with 8,208
px of content, and its `<pre>` results have scroll heights of 2,368, 6,886,
7,039, 6,920 and 4,039 px in 240 px boxes.

**Thinking.** Nothing about reasoning is stored. The session log has no
event for it, and the UI shows only spec 81's live "Thinking · N chars".

## Survey: what exists today

### Reasoning

- `ModelRun::reasoning_content` (`model.rs`) is filled from DeepSeek's
  `reasoning_content` and OpenRouter's `reasoning` / `reasoning_details`.
- `run_agentic_turn` (`chat/agentic_turn.rs`) keeps it as `round_reasoning`
  and attaches it to the round's one in-memory assistant `ModelMessage`
  (`assistant_with_tool_calls`, `with_reasoning_content`). It is never
  appended to the session log. Spec 47 §7 explains why a round is one
  assistant message: DeepSeek rejects a request whose assistant message lost
  its reasoning.
- Within-turn compaction (`within_turn_compaction.rs`) keeps
  `reasoning_content` verbatim. Later turns rebuild history from the session
  log, which has no reasoning, so nothing crosses a turn today.
- Spec 81 streams only a character count (`TurnPhase::reasoning_chars`, the
  `thinking` phase, `reasoningChars` in `json.rs`). Its non-goal says showing
  the text needs "its own decision about redaction and storage, because
  reasoning is model output that has not crossed the secret scanner." This
  spec is that decision.

### Session messages and `kind`

- `ChatMessage.kind` (`session.rs`) is an optional extra field. Today it holds
  `plan_reminder`, `memory_refusal` and `protected_path_refusal`. Old logs
  read it as `None`.
- `compaction.rs` `is_engine_notice` lists the kinds that are not
  conversation: `plan_reminder` and `memory_refusal`, matched explicitly. New
  kinds do not join it, so tagging cannot change compaction or replay. This
  spec keeps that list unchanged.
- `git_api.rs` finds the user's request for the commit draft with `role ==
  "user" && kind.is_none()`. Tagging `plan_decision` makes it ineligible there,
  which is correct: it is not the user's request. In practice, the real
  prompt comes first anyway.
- The append sites of the eight status lines:
  - `chat/formatting.rs` (patch prepared);
  - `chat/mod.rs` (the two `…needs your approval before verification…`
    constants, the baseline question constant and `QUESTION_PAUSED_RESPONSE`);
  - `baseline.rs` (the baseline offer wording);
  - `command_policy.rs` (the `Asks first:` reasons, written by the command
    approval pause);
  - `chat/plan_flow.rs` (`Before going further, here is the plan:` and the two
    `The user reviewed the plan…` texts);
  - `chat/verify.rs` (`report.summary(…)` + `report.render()`).

  Each goes through `append_message`. Tagging means calling
  `append_message_with_kind` at the same site.

### Rendering (`app.js`)

- `renderMessages` groups consecutive assistant-summary/tool-result pairs into
  `renderActivityGroup`. The turn's last assistant is excluded
  (`endsTheTurn`), so usage, the plan panel and the stop row attach to it.
- Only `plan_reminder` and `memory_refusal` kinds render as system lines.
  Every other message goes to `appendChatMessage(role, content)`, which draws
  a full bubble.
- `renderCommandStep` (spec 68) parses `sandbox_command_context` text into a
  `$ command` row with stdout/stderr `<pre>`s. Other results get #67's title
  and one `<pre>`.
- `style.css`: `.activity-detail { max-height: 420px; overflow: auto }`,
  `.activity-step-result { max-height: 240px; overflow: auto }`.
- The live turn streams tokens into one assistant bubble and phase updates
  into the indicator. At `done`, the payload carries cards such as the
  `verificationReport`. The session list is refreshed, but the conversation
  is not redrawn, so the Activity appears on the next draw.

### Stored tool results

- Command results are `sandbox_command_context` (`chat/formatting.rs`):
  stdout through `truncate_for_prompt(…, 8_000)` and stderr through
  `truncate_for_prompt(…, 4_000)`. Both append `\n[truncated]` when they cut.
  `CommandRunner` holds up to `max_command_output_bytes` (1 MiB) per stream
  in memory, and nothing persists it.
- Reads are capped by `max_read_lines` (400).

### Search and export

- `search_sessions` (`session.rs`) scans `message_appended` content and task
  titles, redacting snippets. A thinking record in its own event is excluded
  without any change.
- Export (spec 53) runs `SecretScanner` over every message and included event.

## Decisions

The owner decided D1–D4 on 2026-12-02, each time choosing the recommended
option. D5–D8 are design choices made in writing the spec. Each follows from
those answers or from an existing rule.

- **D1. Store thinking, collapsed per round.** Redacted through the secret
  scanner, stored with the round's first message. It is shown as a collapsed
  Thinking row in that step of the Activity, or above the answer for the
  final round. It is never sent back across turns. (Alternatives: one
  Thinking disclosure per turn; live only and never stored; not shown at
  all.)
- **D2. Tool results: preview and expand the stored text.** The first lines,
  plus the last lines of a command stream, with **Show all N lines**.
  Expanding shows the stored result in place, without an inner scroll box,
  and says when the model got a cut copy. (Alternatives: also store the full
  command output beside the log; leave spec 67/68's scroll boxes.)
- **D3. No new stored output.** Following D2, full output beyond the model's
  copy is not kept. "Full output" means everything stored, which is
  everything the model saw.
- **D4. Thinking is stored, exported and not searched, with no setting.** It
  is data from the model, like an answer. Search would drown real hits in
  reasoning. (Alternatives: stored and searched; a "Keep model thinking"
  setting, on or off by default.)
- **D5. Status rows by `kind`, new sessions only.** The owner chose tagging
  at the append sites over also matching old engine sentences. Old sessions
  keep today's bubbles. Tagging is presentation only: `is_engine_notice`
  stays as it is, so the model's view is unchanged.
- **D6. Thinking is its own event, not a message.** It is a
  `model_thinking_recorded` event (`taskId`, `messageId`, `round`, `text`,
  `chars`, `truncated`) written right after the round's first message.
  `/api/session` and the `done` payload attach it to that message as
  `thinking`. A message would break spec 67's pair rule (an action summary
  immediately followed by its result) and `endsTheTurn`. It would also feed
  history replay and search. An event avoids all four, and a rewind drops it
  with its message because it comes later in the log.
- **D7. Redact, then cap.** The scanner runs on the whole reasoning first, so
  a cap can never leave half a secret unredacted. The cap is 32,000
  characters per round, which bounds a long turn's growth: 72 rounds at the
  cap add about 2.3 MB. It is a constant in the engine, not a config key.
- **D8. One scroll, not two.** Results lose their 240 px `max-height`. The
  preview bounds them, and the Activity's 420 px cap from spec 67 stays the
  only scroll. Spec 68's per-stream panels follow the same rule.
