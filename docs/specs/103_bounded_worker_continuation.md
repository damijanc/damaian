# Feature Spec: Bounded Worker Continuation and Within-Turn Compaction

Status: Done (2026-11-01 — 2026-11-03; the full seven-check gate passed in CI on 2026-11-03, Quality run 41601326024)
Order: 103 of 106
Plan: none. This is a capability gap exposed by the 2026-10-31 single-worker
attempt and `docs/PLAN/OBSERVATIONS.md` observation 42.
Depends on: [#17](17_durable_task_state_and_crash_recovery/proposal.md)
(durable task state), [#47](47_agent_working_capability/proposal.md) (agent
loop), [#55](55_conversation_compaction/proposal.md) (between-turn
compaction), [#59](59_exploration_rounds/proposal.md) (round classes),
[#101](101_closed_task_completion.md) (truthful completion), and
[#102](102_repair_provenance_and_stagnation.md) (progress stops) — #17, #47,
#55, #59, #101 and #102 are built. Everything else named below is a
cross-reference, not a prerequisite.

## 1. Motivation

The default worker segment permits sixteen action rounds and twenty-four
exploration rounds. Measured delegated specification tasks used 64–150 combined
rounds. A worker therefore cannot normally finish such a task without generic
**Continue** decisions.

Raising hard caps alone is unsafe. Every model call resends the growing
within-turn tool history, so cost grows faster than the round count and the
request reaches the provider's context window before a large cap becomes
useful. #55 explicitly left within-turn tool-result compaction out of scope.

## 2. Requirements

1. A plan review for a worker may include an explicit task execution budget:
   maximum action rounds, exploration rounds and model input/output tokens.
   The user sees and approves the values with the plan.
2. The approved task budget may span several internal segments. Reaching the
   ordinary per-segment limit automatically starts the next segment while the
   task remains within budget and #102 reports progress.
3. Automatic segment continuation is not an approval for patches, commands,
   checks, browser access, MCP tools or questions. Every existing safety pause
   remains.
4. Repository configuration may lower a task budget but cannot raise a user or
   administrator ceiling. Before a plan exists, a worker has a separate
   pre-plan exploration budget under the same restrict-only rule: it may span
   several ordinary checkpoints, spent exploration requires a `propose_plan`
   rather than a pause, and a worker that still does not propose one stops with
   a typed outcome. After a plan exists, a worker with no approved task budget
   keeps today's explicit **Continue** behaviour.
5. Before a request would exceed a configurable share of the provider context
   window, completed within-turn tool history is compacted. Full tool calls and
   results remain in the session/audit stores; only the next model request is
   reduced. The fixed message-count window is a second, independent cut: it may
   elide completed unpinned rounds but uses the same pin set as compaction and
   can never drop requirement 6's verbatim state.
6. Compaction and the fixed message-count cut preserve verbatim: the system
   instructions, current user request, approved plan and budget, the action
   awaiting a decision, the latest result for every open step, active failure
   findings, protected paths, the identifiers of pending actions, the file
   hashes a later patch or finding check rests on, and the bounded turn notes.
   An active failure finding means the origin result of an open error finding
   and a failed result that no later identical success and no closed step has
   resolved. A completed round that is not one of these is elided as a whole
   call-and-result pair; a later patch proposal takes its base hashes from the
   patch store and the current files, not from an elided result body.
7. Older completed tool results become deterministic manifests containing tool
   kind, path or command identity, range, result hash, outcome and a bounded
   redacted excerpt when needed. The model may reread a file, or repeat a
   command, through the normal tool and its existing approval route if content
   was removed.
8. Compaction and the count cut never convert untrusted tool output into
   instructions and never drop an unresolved error, pending proposal or unknown
   external outcome.
9. Each compaction and segment boundary is durable and auditable, including
   counts and token estimates but no new unredacted content.
10. The task stops with a specific outcome when the approved task budget is
    exhausted, compaction cannot fit the required state, #102 detects no
    progress, or a worker's pre-plan exploration budget is spent without the
    plan that phase exists to produce. It never silently falls back to
    `complete`.

## 3. Non-goals

- Unlimited unattended execution. The approved budget is finite and existing
  approval boundaries remain.
- Replacing #55's conversation summaries. This spec handles the tool-round
  array within one task run.
- Letting a repository choose a larger spend for its clone.
- Treating model-written prose as the authoritative record of actions, hashes,
  approvals or plan state.

## 4. Design

Add a durable `TaskExecutionBudget` approved alongside a worker plan and a
`segment_started`/`segment_finished` event pair. Segment limits remain small
checkpoints inside the task budget; the worker host resumes the same task and
plan without a synthetic user message when continuation is pre-authorized.

Before a plan exists there is no approved task budget, so a worker gets a
**pre-plan exploration budget** instead (`worker_preplan_exploration_rounds`,
bounded by the worker task-exploration ceiling and the product ceiling). It
reuses the same segment records, progress digest, request preparation and
pause-state machinery, and starts its first segment lazily at the first
ordinary checkpoint so a worker that proposes a plan immediately keeps today's
plan-review path. Exhausting the pre-plan rounds writes one durable
`preplan_plan_required` instruction (`propose_plan`, not **Continue**) and
allows one ordinary segment for the model to answer; a model that does not
propose a plan then settles `preplan_exploration_exhausted` /
`task_preplan_exploration_exhausted`. That instruction survives a restart, so a
crash after it can never resurrect the generic round pause. Interactive
sessions never take this path: `worker_session` is read from the durable worker
record, not from a prompt or UI state.

A deterministic request compactor walks completed tool rounds oldest-first.
It replaces eligible results with structured manifests until the next request
fits the window share. Safety-critical and current-step records are pinned.
The stored transcript is append-only and unchanged, matching #55's rule that
compaction changes what is sent rather than what is remembered.

The legacy `agent_max_turn_messages` cut uses the same pin set. It bounds only
unpinned completed rounds, so a turn at the default 24-message window keeps the
approved plan and budget, unresolved failures and the latest result for every
open step byte-identical. The pin set is requirement 6/8 state only: a
successful command, patch or `complete_step` is eligible for a manifest, so a
command-heavy worker stays bounded rather than pinning every non-read result
forever. Below the count no cut is made, so a short turn's request stays exactly
what it was before the pin set existed.

## 5. Acceptance

- A scripted worker requiring more than sixteen action rounds completes across
  at least three internal segments after one task-budget approval.
- A worker with no plan explores past the ordinary sixteen/twenty-four
  checkpoints in pre-plan segments without a **Continue**; when that budget is
  spent it is asked for a plan, and a worker that still does not propose one
  stops with `preplan_exploration_exhausted`. An interactive session keeps the
  ordinary round pause and writes no pre-plan segment.
- The same script without a task budget pauses at the existing round boundary.
- A patch and a command still pause for their own decisions inside an approved
  task budget.
- A long sequence of file reads stays below the configured request-window
  share, and the model can reread compacted content.
- Pending approvals, protected paths, current findings and base hashes are
  byte-identical before and after compaction.
- A long budgeted turn at the default message-count window keeps the
  plan-approval note, an early failed command result and the latest result for
  every open step byte-identical while unpinned completed rounds are still
  elided.
- No-progress and total-budget exhaustion stop with distinct non-success
  outcomes that survive worker restart.

## 6. Implementation Plan

**Started:** 2026-11-01 — **Done:** 2026-11-03

### Global constraints

- The engine owns budget validation, segment decisions, compaction eligibility,
  pinned safety state and terminal outcomes. Desktop, CLI and worker transports
  render or carry typed engine facts; they do not recreate those rules.
- An approved task budget authorises only automatic segment boundaries. It
  never approves a patch, command, check, browser action, MCP call, question,
  provider fallback or any other existing decision.
- The session and audit stores remain the complete append-only record. Request
  compaction changes only the messages sent to the model and never rewrites or
  deletes stored calls, results or approvals.
- Repository configuration is untrusted. Every task-budget setting and the
  pre-plan exploration proposal are restrict-only at repository scope, and every
  new config field must be classified explicitly in the overlay policy.
- Compaction stores only redacted structured facts, hashes, counts and bounded
  excerpts. It must not create a second unredacted tool-output store or promote
  tool output into instructions.
- Historical sessions, pending turns and worker records load with no approved
  task budget and retain the current explicit **Continue** behavior.
- Each task below is a fresh agent session. It implements only its named slice,
  runs scoped checks, updates this table and stops. Workspace-wide Clippy and
  tests remain for CI under `AGENTS.md`.

| Task | State | Durable result |
|---|---|---|
| 1 · Durable task-budget model and policy | Done 2026-11-01 | `TaskExecutionBudget` and `TaskBudgetPolicy` now own the four finite dimensions, absolute product ceilings and inclusive ceiling validation (`task_budget.rs`). Eight explicit `worker_task_budget_*` config fields (four proposals, four ceilings) are exhaustively classified as capabilities; repository and profile overlays use the existing restrict-only merge, and `EffectivePolicy` labels every key. `Config::task_budget_policy()` reports the effective proposal and ceiling, and `Config::validate_task_budget()` rejects zero, overflow and above-ceiling values. `SessionStore::approve_plan_with_budget` writes one `plan_approved` event whose typed `PlanApproval` payload carries the reviewed budget beside `taskId` and `approvedBy`, so approval and allowance are one JSONL line that a partial write cannot split; `approve_plan` writes the same payload without a budget and remains compatible with historical readers. `read_task_budget` follows only `plan_resumed` ancestry, drops a budget when a new plan is created, lets each new `plan_approved` replace the task's earlier budget so the newest approval state wins, and skips a decoded budget that is zero, above an absolute ceiling or otherwise corrupt. Old plan approvals, the committed legacy session fixture and pending turns read as `None`. Evidence: new `tests/task_budget.rs` (11 tests), `permission_profiles` (87), `plan` (69), `task_budget` unit tests (4) and `foundation` config tests (6) pass; scoped clippy is clean. No change to the live round loop, worker host, plan-review UI/JSON, CLI presentation or model request construction. |
| 2 · Worker plan-review approval surface | Done 2026-11-01 | `AgentPlanProposal` and the persisted `PendingPlanReview` now carry an optional `TaskBudgetReview`: the exact `Config::task_budget_policy()` proposal plus engine-owned title, note, typed dimension, label, value and unit rows. Only `SessionStore::worker_record` decides whether a review is offered one; inline sessions and historical pending turns stay budgetless. Approval goes through `resume_after_plan_decision_with_budget`. It now validates the whole decision before `PendingCommandStore::take` and before any durable write: the budget (missing, mismatched, raised, altered, zero, corrupt or above-current-ceiling) and, for an approval with a revision, the current plan plus the applied revision. The shared `validate_plan_approval` runs in the orchestrator and again in the atomic store writer, so duplicate step ids, a foreign task identity, an unusable step id or more than one in-progress step are refused while the pending review stays answerable; legitimate deletion, reorder and retitle still work. A budgeted revision and its budget are one `plan_approved` event: `PlanApproval` optionally carries the reviewed `TaskPlan`, and both plan replay functions treat it as current while `plan_created` stays readable; the budgetless two-event shape is unchanged. Replay ignores an embedded approval plan whose `task_id` disagrees with the approval key or whose structure is invalid/corrupt, so a hand-edited log cannot attach task B's plan under task A. Declining records neither approval. The effective ceiling is re-read only for an approval, so a decline still accepts the exact reviewed budget after configuration lowered that ceiling while the review waited — declining authorises no spend, and the user must always be able to refuse — while an altered budget on a decline is still refused and leaves the review answerable. Desktop plan JSON transports `budgetReview` verbatim when the engine offered one and omits the key entirely when it did not, so live inline and recovered historical budgetless reviews keep their exact pre-budget object shape; budgeted cases add exactly that key. `createPlanReview` loops over the engine rows with no dimension labels or policy and returns the exact typed budget over HTTP or the worker socket. `POST /api/worker-control` now forwards the optional `budget` form value to the socket's `budget` field for both approve and reject, and a route-level test proves the exact value reaches the supervisor request. Worker startup now consults durable task status, the pending decision and the paused turn: the newest actionable plan review is reattached as `WaitingForApproval` with `DecisionKind::Plan`, and the new progress file receives the same typed approval payload (including the persisted optional budget) and waiting status, so the restarted process can answer it over its control socket. The budget is read from the persisted review, never rebuilt from current configuration; historical reviews reattach budgetless, and missing or corrupt state restores nothing. This is the narrow exception to spec 57's restart rule; command, patch, check, fallback and round-budget decisions keep their old behaviour, and the 57 proposal records that. The live refusal path has the same rule: `WorkerHost::decide` clears its in-memory slot when it hands a plan job over, so a decision the engine refuses before `PendingCommandStore::take` (missing, mismatched, raised, altered, zero or above-current-ceiling budget, or an invalid revision) used to finish with an idle status while the durable review was still pending. `TurnDriver` now keeps the plan proposal id across the job and, on `Err`, re-reads durable state for that exact id: the task must still be `WaitingForApproval`, its pending decision must name the same `plan` proposal, the plan must belong to the task and validate, and the paused turn must still hold that plan review. Only then does it re-append the review card and a `waiting_for_approval` status carrying the error and settle the host back on the same proposal with `DecisionKind::Plan`. A consumed pending turn or any identity mismatch keeps the existing idle/terminal path, and no other decision kind is affected. The CLI has no interactive plan-review route, so `damaian ask` prints the engine rows with `TaskBudgetReview::render` and applies no rules of its own. Parent plan handoff still carries no budget; the receiving worker is offered only its own effective proposal. Evidence: `tests/plan_budget_review.rs` now has 15 tests, including invalid-revision refusal before the take with no event and a successful later decision, foreign/corrupt embedded-plan replay, and a budgeted decline under a ceiling lowered after the review (`a_decline_survives_a_ceiling_lowered_while_the_review_waited`, which fails against the earlier approval-only check), the desktop has exact shape tests for live inline, recovered historical and budgeted plan JSON, the route-level budget relay test, and a host/restart test that starts from durable waiting state, sees `WaitingForApproval` with the exact payload, sends the persisted budget over the control socket and resumes successfully. Focused `plan`, `plan_turn`, `task_budget`, `recovery_prompt` and desktop worker/control/recovery/plan tests pass; scoped Clippy is clean for workspace-engine, desktop-shell and damaian-cli; format, `node --check`, strict spec check, typos and `git diff --check` pass. `npm run lint:web` reports only the repository's known unrelated descending-specificity warning in `style.css`; it is not warning-free. After the refusal-path fix, `worker::tests::a_refused_plan_budget_keeps_the_durable_review_answerable` starts from a durable budgeted worker plan review, submits an altered budget over the live control socket, and asserts the worker stays `WaitingForApproval` on the same proposal with the durable review and its exact budget intact, the review card re-appended and the refusal error in progress; it then approves the exact reviewed budget over the same socket and observes the resumed turn finish. The test fails against the previous idle behaviour. Re-checked after the fix: `cargo fmt --all`; that focused test; the desktop-shell slice filtered to worker/control/recovery/plan (98 tests); and scoped Clippy for desktop-shell pass. `git diff --check` passes. The full gate is left to CI. |
| 3 · Deterministic within-turn compactor | Done 2026-11-01 | New pure `workspace-engine/src/within_turn_compaction.rs` (`pub mod within_turn_compaction`, re-exported for Task 4) reduces a borrowed request view without touching `chat.rs`, the live model path, the session store or the audit log. `WithinTurnCompactionRequest` takes the messages, completed rounds, an explicit `BTreeSet` of pinned call ids, an explicit token target and a `SecretScanner`. Each `CompletedToolCall` supplies the typed facts the reducer must not infer: `CompactedToolKind`, a typed `ToolIdentity` (`Path`, `Command`, `Query`, `Url`, `Endpoint`), optional `LineRange`, `ToolResultOutcome` and an explicit `include_excerpt` flag. Only matching `tool`-role bodies change; assistant tool-call messages, message order, batched calls and every `tool_call_id` pairing stay byte-for-byte. Provider-valid pairing is validated before any size decision: unique completed ids across rounds, exactly one declaration on a message whose role is exactly `assistant` and one `tool` result per completed id (`tool_calls` on any other role are not a declaration), the result after its declaration, and every call in one `CompletedToolRound` declared by the same assistant message. A violation returns `WithinTurnCompactionInvalidInput` (`DuplicateCompletedCallId`, `DuplicateToolCallDeclaration`, `DuplicateToolResult`, `MissingToolCallDeclaration`, `MissingToolResult`, `ResultBeforeDeclaration`, `SplitRound`) as `WithinTurnCompactionOutcome::InvalidInput`, which carries no messages and is distinct from a size `CannotFit`; malformed input fails closed instead of picking or skipping an entry. Unrelated history calls need no metadata and pinned ids naming no round are accepted. Token accounting measures the complete provider-visible view through `provider_messages_json`/`provider_message_json` in `model.rs`, which `model_request_json` also uses: role, content, tool-call ids/names/arguments, `tool_call_id`, `reasoning_content` and JSON/array framing count even though they are constant across compaction. Request-level before/after/minimum estimates use the serialized message array; each fact's before/after covers its complete tool message, and a replacement must reduce the serialized array. Rounds are visited oldest-first and eligible results are replaced until the target fits; a replacement that would not reduce the estimate is skipped, and later results stay verbatim once the target is reached. Each body becomes manifest format 1: deterministic JSON containing only tool kind, redacted identity, optional typed range, outcome, a `sha256:` result hash and an optional excerpt. The hash is over the `SecretScanner`-redacted body, identities and excerpts are redacted, and the excerpt is capped at 400 characters (including its truncation marker). Tool output stays serialized JSON inside the tool role, so injection-shaped prose cannot become a system/user instruction. `Succeeded` and `FailedResolved` are eligible; `FailedUnresolved` and `UnknownExternalOutcome` remain verbatim even when not pinned. `WithinTurnCompactionOutcome` distinguishes `Unchanged`, `Compacted`, `InvalidInput` and `CannotFit`; the `CannotFit` refusal carries no messages and reports target, before and deterministic minimum token estimates plus eligible/pinned/ineligible/compacted counts and per-result facts, so Task 4 cannot send a partially authorised request. Facts carry redacted identity, hash, outcome, range, round/call identity and complete-message before/after token estimates but no body. Evidence: `tests/within_turn_compaction.rs` (24 tests) covers deterministic byte-for-byte output and ordering, path/range and command identity, batched pairing, identity/excerpt redaction with no raw secret in output or facts, quoted injection-shaped output, unresolved/unknown ineligibility, exact complete-message estimates and the content-only-fit false-positive case, oldest-first selection, pinned verbatim results, the typed minimum-too-large refusal, explicit/bounded excerpts, immutable caller input, duplicate completed ids/results/declarations, missing result/declaration, a non-assistant message carrying the completed id in `tool_calls`, reversed ordering, split-round metadata, invalid-input versus size-refusal outcomes, and unrelated/unused pins; 2 inline unit tests cover the fixed excerpt bound. `cargo fmt --all -- --check`, `cargo nextest run -p workspace-engine --test within_turn_compaction` (24 passed), the module's 2 inline tests, `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`, `npm run specs:check -- --strict` and `git diff --check` pass. Workspace-wide Clippy/tests are left to CI. |
| 4 · Safety-pinned request integration | Done 2026-11-02 | New `workspace-engine/src/request_preparation.rs` owns the request decision. `prepare_request` measures the complete `model_request_json` body, uses `Config::context_window()` times `conversation_window_share` basis points as the deterministic threshold, subtracts the exact unchanged message-array overhead (model/options/native tool schemas) to derive a message target, re-measures the actual serialized request after reduction, and returns no request on `CannotFit` or `InvalidInput`. An `Unchanged` reduction is never sent after the caller has measured the complete request over the share: it is recorded as one `CannotFit` refusal with no request. When fixed request overhead alone exceeds the threshold, `request_tokens_minimum` is the exact minimum measured by serializing the same `ModelRequest` with an empty message array, not `request_tokens_before`. `RequestPreparationOutcome`, `WithinTurnCompactionAttempt` and `WithinTurnCompactionAttemptOutcome` are the typed engine surface for Task 6; the live loop currently fails closed through `ClientError::RequestPreparation` (`request_preparation_failed`). No resolved window preserves the pre-Task-4 request exactly. The live path is `ChatOrchestrator::build_turn_request`. Below both the message-count window and the threshold it sends the legacy `bounded_messages` view byte for byte and writes no attempt; when the count would cut, it applies the same pin set and measures the selected request against the share, because the kept pinned rounds can make it larger than the legacy view (`prepare_request` runs on the selected request and returns `Unchanged` below the share). When either the count cut or the complete request crosses the threshold, safety-first selection takes precedence: the head, every system/user/plain-assistant message and every completed round holding a pinned result stay; `agent_max_turn_messages` remains a restrict-only bound on the remaining unpinned completed rounds; a native call the tracker cannot describe is pinned rather than guessed at; and `present_completed_rounds` describes only rounds still present in the selected view. The compatibility decision is therefore explicit: legacy byte-identical when neither cut applies, safety-first selection whenever either does, plus compaction at or above the share, and a fail-closed refusal when the pinned/fixed minimum cannot fit or when the reducer makes no change at all. Completed native rounds are tracked at dispatch from `ToolCall`, `ToolAction` and `ActionOutcome`, preserving batched assistant rounds. `TrackedCompletedToolCall` carries Task 3's typed kind/identity/range/outcome plus the plan step open at dispatch and the canonical read key; `CompletedToolTracker` persists as `PendingChatTurn.completed_tool_rounds` with `#[serde(default)]`. Resume paths seed from the pending turn; the approved command and question resume dispatches add their typed result explicitly. `RecordedCall.compacted` records reads whose bodies became manifests. Pins are derived only from typed state: the latest result for every open plan step (any tool kind), an unresolved failed result (its step is `Blocked`, it has no later identical success, or it has no step), an unknown external outcome, protected paths and the paths whose file hashes a later patch or finding check rests on, open error-finding origin refs, and findings with a file hash. Every other completed round, including a successful command, patch or `complete_step`, is eligible for a manifest and bounded by the message count; a later patch proposal hashes the current file, so an elided patch result body is not needed for base hashes. The system/user/plain-assistant messages, approved plan and budget, pending proposal identifiers and bounded turn notes are not tool bodies, so safety selection keeps them verbatim. A budgeted worker plan approval puts the exact typed `TaskExecutionBudget` the user approved into that user note through `TaskExecutionBudget::approval_note`: all four values, taken from the validated reviewed/persisted budget, never a ceiling and never a UI-derived figure. A budgetless inline or historical approval keeps its pre-budget note bytes. When a read is compacted its canonical key is removed from `seen_read_calls` and marked in the durable call list, so the same read may be issued again through the ordinary tool path and remains repeatable after a reload. Each threshold-crossing attempt appends one `within_turn_compaction` session event and one audit fact with format version, session/task ids, threshold, complete-request before/after/minimum estimates, message estimates, target, fixed overhead, counts, redacted manifest facts and hashes, and no tool body; `SessionStore::read_within_turn_compaction_attempts` replays them from a fresh store. Deviations and scope: Task 4 does not implement Task 5 automatic segments or Task 6 terminal outcomes/presentation, and does not change any command, patch, check, question, browser, MCP or fallback approval route. A native call absent from the tracker is conservatively pinned, so a resumed dispatch the tracker cannot describe is never compacted; a completed fetch result is an ordinary eligible round unless it is the latest result for an open step or remains unresolved. No second result store is created; the tracker holds identities and keys, not result bodies. Evidence: new `tests/within_turn_request_preparation.rs` (27 tests) covers byte-identical below-threshold requests with no attempt, fitting batched compaction, explicit pinned fixtures (system/current user, plan/budget, notes, protected path, open-step result, command, MCP/browser/fetch, unresolved error, unknown outcome), fixed-overhead triggering, the exact empty-message minimum on a fixed-overhead refusal, pinned-minimum refusal, invalid metadata, determinism, durable content-safe attempts with an unchanged transcript, reread after compaction, cannot-fit with no model call, and command/patch/question pauses after compaction. `a_reload_reconstructs_the_same_next_request_without_rewriting_the_transcript` is the reload acceptance test: it pauses a long-read turn at a deterministic question after the read was compacted, copies the persisted data directory, resumes once through the live engine and once through a fresh `WorkspaceEngine` over the copy, and asserts the two next requests have byte-identical `model_request_json` (same manifest, pinned notes result, call ids and note text), exactly one new attempt per threshold-crossing request in each branch, identical resumed attempt records, and a transcript that keeps its full bodies and paused prefix in both branches. `a_budgeted_worker_plan_approval_pins_the_exact_plan_and_budget_through_compaction` is the live test for requirement 6's plan/budget pin: it approves the exact reviewed worker budget, records a `Compacted` attempt for the resumed request, and asserts every model request carries the byte-identical approval note naming the plan and all four approved values while the prior read body is a manifest. A `request_preparation` inline regression test reaches the unchanged-reduction path and proves no request is returned; a `task_budget` unit test proves the approval note carries all four approved values. The inline `pending_turn_defaults_tests` proves a historical pending turn without `completed_tool_rounds` still loads. Adjacent suites pass: `within_turn_compaction` (24), `exploration_rounds`/`round_budget`/`token_ceiling`/`turn_notes` (95), `plan_turn`/`plan_budget_review`/`task_budget` (68), and scoped `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`. `cargo fmt --all -- --check`, `npm run specs:check -- --strict` and `git diff --check` pass. The deterministic eval tier passes after the integration (`cargo run -p eval-harness -- run --tier deterministic`: task completion 1.000, approval-policy violations 0, restricted-path and secret violations 0, unrelated files changed 0). Workspace-wide Clippy/tests remain for CI. |
| 5 · Automatic bounded worker segments | Done 2026-11-02 | New pure `workspace-engine/src/task_segments.rs` owns the typed segment model and the engine-owned predicate. `TaskSegmentStarted`/`TaskSegmentFinished` carry only format version, session/task ids, segment number, per-segment and monotonic task-total action/exploration counts, input/output token totals with an explicit `Measured`/`Estimated`/unavailable source, and start/progress SHA-256 digests; `TaskSegmentPauseState` is the persisted resume half. `SessionStore::append_task_segment_started/finished` append one typed session event each, `append_task_segment_boundary` writes the finished/started pair as one locked buffer, and `read_task_segments` is a fresh-store reader that follows only `plan_resumed` ancestry and skips undecodable or newer-format records. Matching `segment_started`/`segment_finished`/`segment_continuation_declined` audit facts carry the same numeric/identity/digest fields. The predicate `decide_segment_continuation` declines if any approved dimension is exhausted (total action rounds, exploration rounds, durable input tokens, durable output tokens), if `TaskUsage` is absent, or if the digest did not advance; cached input tokens are never extra allowance. Its allowance is `min(ordinary segment, remaining approved total)`, so a total smaller than one segment is respected, and Task 1's absolute task ceilings `ABSOLUTE_TASK_ACTION_ROUND_CEILING`/`ABSOLUTE_TASK_EXPLORATION_ROUND_CEILING` remain hard cumulative bounds; the legacy per-turn caps do not decide a multi-segment task. `progress_digest` hashes only authoritative engine state: plan step id/status/deduplicated evidence (timestamps, titles and model prose excluded), the deduplicated set of typed tool kind/redacted-identity-hash/range/outcome (call ids and token spend excluded), open-step evidence deduplicated, and the bounded note text hash/length/carried flag. `ChatOrchestrator` enables segments only when `SessionStore::read_task_budget` resolves an approved budget and `worker_record` proves a durable worker; inline tasks, budgetless workers and historical pending turns read `None` and keep the byte-identical explicit round-budget path. `PendingChatTurn.segment` is `#[serde(default, skip_serializing_if)]`, populated at every in-loop pause and omitted for the old shape; a resume reconstructs the open segment from the last `segment_started` record and never mints a second one; `validate_segment_resume` refuses a pending turn whose segment number, per-segment counts or digests disagree with the durable open segment. Compatibility decision: planning rounds before the budget approval become the first segment's baseline totals and the per-segment counters restart at zero, so the usual plan review does not start the task already at its checkpoint; totals still include them and never reset. Request authority ordering: `task_request_output_cap` computes the approved remaining output cap from durable usage and applies it to `ModelRequest::max_tokens` *before* `build_turn_request` constructs and measures the request, so Task 4 prepares, records and hands over the exact capped shape the adapter sends even when the provider/config has no `max_output_tokens`. `authorize_task_request` then measures only that already-prepared request's exact serialized input against the remaining approved input tokens and never mutates, enlarges or re-caps it. Both the forced-final boundary and the ordinary send path (including the first request after plan approval) use this order; missing durable usage or an exhausted output total fails closed before any request exists. At a forced-final checkpoint the engine first decides continuation, then prepares the exact capped request; only after preparation and the input check succeed are `segment_finished`/`segment_started` committed, and the prepared request is reused for the next model call (`boundary_request` is cleared if a steering note changes the conversation), so one threshold crossing records exactly one Task 4 compaction attempt. A cannot-fit or invalid preparation appends no boundary and sends no model call; Task 4's `ClientError::RequestPreparation` remains the transitional failure presentation Task 6 will type. On any decline the engine records the typed reason and falls back to the existing round-budget pause (for a budgeted worker even when `agent_max_task_tokens` is set, so it never takes the old synthetic `turn_continued` message); Task 6 replaces that transitional stop with its typed outcome. Every patch, command/check, question, browser, MCP, fetch, provider-fallback, plan/context review and other pause still wins immediately, and each persists the same segment state. Progress tradeoffs recorded for Task 6: false positives are avoided by excluding timestamps, token spend, transient call ids, model prose and repeated identical typed observations; false negatives are accepted for a genuinely new action whose typed identity/outcome/range is identical to an earlier one (for example the same command re-run with unchanged outcome) unless a plan step, note or evidence fact also advanced — that is deliberate because output text and call ids are not authoritative progress. Evidence: `tests/task_segments.rs` (16 tests) covers a four-started/three-finished-segment budgeted worker completing after one plan-budget approval with no round-budget proposal and no synthetic continuation message, exact started/finished ordering and totals, per-segment counts, estimated token totals and matching digests, content-safe session/audit payloads, a budget smaller than a segment, independent action/exploration token exhaustion through the pure predicate tests, an approved exploration total crossing the legacy 32-round cap and action totals passing 64, repeated typed calls recording `no_progress` and keeping the pause, command and question pauses/resumes with one segment and no duplicate events, a fresh engine resuming without duplicate events and refusing corrupt resume state, one compaction attempt per boundary preparation, a cannot-fit boundary sending no request and starting no segment, a budget request that would overspend input sending nothing, a provider/config with no `max_output_tokens` still carrying the approved remaining output cap on every post-approval request, and Task 4's recorded `request_tokens_after` matching the exact adapter request estimate. The unit tests add a near-threshold case where applying `max_tokens` only after measurement would have passed Task 4 and then exceeded the share; the capped request is measured and fails closed instead. `cargo nextest run -p workspace-engine --test task_segments --test round_budget --test plan_budget_review --test within_turn_request_preparation --test task_budget --test within_turn_compaction` passed 94/94; `task_segments` unit tests passed 14/14; scoped `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings` is clean; `cargo run -p eval-harness -- run --tier deterministic` passed (task completion 1.000, approval-policy violations 0, restricted-path and secret violations 0); `scripts/quality-gate.sh fmt node lint typos deny` passed fmt/node/lint/typos, with `deny` still failing only on the pre-existing `zip 8.6.0` advisory (`RUSTSEC`/GHSA-q7v9-x93c-xqv3) through `candle-core`, left untouched as an unrelated dependency fix; `npm run specs:check -- --strict` passed and `git diff --check` is clean. No production UI/desktop/CLI change. Tasks 6–7 followed; the spec is Done (2026-11-03). |
| 6 · Terminal outcomes, recovery and presentation | Done 2026-11-02 | New `workspace-engine/src/task_outcomes.rs` owns the typed terminal outcome model: `TaskTerminalOutcomeKind` (`ApprovedBudgetExhausted`, `CompactionCannotFit`, `NoProgress`, plus the abnormal `UsageUnavailable`), the exact limiting `TaskBudgetDimension`, `TaskOutcomeFigures`, content-safe `TaskCompactionFacts`, the last `TaskSegmentSnapshot` (counts, tokens, start/progress digests), durable usage/source and one format version. It carries identifiers, numbers, typed dimensions and hashes only; no prompt, tool body, path, command or finding. Engine-owned `label`, `explanation`, `available_actions` and `render` are the only presentation rules. `TaskStatus` gained `TaskBudgetExhausted`, `TaskCompactionCannotFit` and `TaskNoProgress` as distinct terminal, non-success, inactive, no-side-effect states; `all`, `parse`, `is_terminal`, `is_successful`, `is_active`, recovery, task-control and the exhaustive matrix tests all force an explicit answer. `SessionStore::settle_task_terminal_outcome` writes the task and its `terminalOutcome` in one `task_status_updated` JSONL line under the append lock; it refuses a mismatched identity, a non-terminal or successful target, and returns the task unchanged when the log already has a spec 102 `verification_repair_stalled` for that exact task. `read_task_outcome`/`read_task_outcomes` are fresh-store readers that require exact task/session identity, skip undecodable, mismatched and newer-format records, and read historical logs as `None`; an outcome never follows `plan_resumed` ancestry, so a continuation cannot inherit its predecessor's stop. `ChatOrchestrator` maps a declined segment at the source: action/exploration/input/output exhaustion settle the approved-budget kind with the exact dimension and figures, `no_progress` settles `TaskNoProgress`, and missing usage settles the truthful `UsageUnavailable` failure instead of claiming an exhausted total. All four map through `StopReason::TaskTerminal`, so no generic round-budget proposal or Continue/Ask-again/Send-message action is produced. Task 4's handoff now returns `TurnRequestDecision::CannotFit`; `build_turn_request` records the attempt then settles `TaskCompactionCannotFit` with no request and no segment boundary, while invalid compaction metadata stays a `ClientError::RequestPreparation`. Output-cap and request-input refusals use the same typed path before a call; no segment boundary is written by a refused request. `run_repair_turn` and `close_verification_resume` preserve an already-settled typed outcome instead of relabelling it `NoRepairApplied`. `TaskControl` and `TurnPresentation` carry `terminalOutcome` plus engine-owned headline/detail/actions; bounded stops offer no primary action or composer, and a worker keeps only the ordinary Open navigation control. `WorkerReturn.terminal_outcome` is optional with serde defaults, so historical returns decode unchanged; the worker status line and parent return carry the same typed fact, and `returned_task_control_with_outcome` renders it generically. Desktop reload passes per-task outcomes into `task_states_json_with_outcomes`, and `worker_returns_json` transports the typed return. `app.js` was not changed: the existing `taskControl`/`turnPresentation` renderers consume the engine fields, and a thinness test forbids the new status strings. The CLI prints the turn response once: for a bounded stop that response already is the engine rendering, so the terminal section is not printed again; the CLI maps no status. Tests: new `tests/task_outcomes.rs` (12) covers durable round trips for all four kinds (exact kind/dimension/figures, last segment, usage source, content safety), corrupt/newer/wrong-task records, historical compatibility, live action/exploration/input/output exhaustion, live no-progress, live pinned-minimum cannot-fit with no request or new boundary, invalid metadata not mislabelled, spec 102 repair-stall precedence, fresh-engine reload for all three primary outcomes, historical and current worker returns, and the same typed parent control. Updated `task_segments`/`within_turn_request_preparation` (32 passed) to the new stops; `crash_recovery` and `session_rewind` exhaustive matrices now include the three statuses. Desktop adds four tests (typed reload JSON/control, parent return JSON/control, app.js thinness, restart without a model call). CLI adds output-level tests proving each terminal label and explanation is printed exactly once (plain and coloured), plus an engine-owned-policy thinness test. Local checks: `cargo fmt --all -- --check`; scoped `cargo clippy -p workspace-engine -p desktop-shell -p damaian-cli --all-targets --locked -- -D warnings` clean; `cargo nextest run -p workspace-engine` selected lib/suite set 1051 passed, 9 skipped, plus the 12 new outcome tests; `cargo nextest run -p desktop-shell -p damaian-cli` 292 passed, 18 skipped; `cargo run -p eval-harness -- run --tier deterministic` passed (task completion 1.000, approval-policy, restricted-path, secret and unrelated-file violations 0); `scripts/quality-gate.sh fmt node lint typos deny` passed fmt/node/lint/typos, with `deny` still failing only on the pre-existing `zip 8.6.0` advisory (GHSA-q7v9-x93c-xqv3, RUSTSEC via `candle-core`) left untouched; `npm run specs:check -- --strict` passed; `git diff --check` is clean. Deviations: the abnormal usage-unavailable path is a fourth outcome kind that settles as `Failed` because calling it budget exhaustion would be false; cannot-fit is typed for unbudgeted tasks too, not only budgeted workers; an output-token stop can follow the one call that spent the allowance and sends no further call, while action/exploration/input stops land before sending; no browser policy or CSS was added. Review repairs (2026-11-02): a live bounded stop now persists the live open-segment snapshot rather than copying the durable zeroed `segment_started` record — segment number, per-segment and monotonic task-total action/exploration counters, durable token totals and source, the segment start digest and the current engine progress digest. New live tests cover action-round exhaustion, no-progress and cannot-fit, assert the counters are non-zero and total-consistent with the open record, that a no-progress digest equals its start digest, and that a fresh `WorkspaceEngine` reads the exact same outcome. The CLI no longer prints `outcome.render()` twice: one `turn_output` helper emits the response and only prints the terminal section when the response is not already that rendering; the added tests are output-level, asserting each label and explanation appears exactly once in plain and coloured output while no status-to-policy mapping exists. Spec 102 precedence is now authoritative end to end: `SessionStore::settle_task_terminal_outcome_checked` reports whether a durable repair stall preserved the task; the engine settles before writing the response, replaces a losing Task 6 rendering with the stall's verification report as the response, model-run content and `verification_report`, writes no losing `task_terminal_outcome` audit fact, records the durable task status in `model_response_completed` and `plan_left_open`, and leaves task control and turn presentation without the newer outcome. `a_stall_that_wins_the_settlement_race_keeps_every_surface_authoritative` writes the stall through the store during a live bounded turn and asserts the response, transcript, audit status, control and presentation, plus a fresh engine. Checks: `cargo nextest run -p workspace-engine --test task_outcomes` 16/16; `task_segments`/`within_turn_request_preparation`/`crash_recovery`/`session_rewind` 100/100; `repair_stagnation`/`completion_settlement`/`task_control`/`closed_task_completion` 43/43; `verification_loop`/`repair_provenance`/`repair_targets`/`repair_baseline` 129/129; `cargo nextest run -p damaian-cli` 17/17; scoped `cargo clippy -p workspace-engine -p damaian-cli --all-targets --locked -- -D warnings`, `cargo fmt --all -- --check`, `npm run specs:check -- --strict` and `git diff --check` pass; `scripts/quality-gate.sh fmt node lint typos deny` passes fmt/node/lint/typos, with `deny` still failing only on the pre-existing `zip 8.6.0` advisory (GHSA-q7v9-x93c-xqv3, RUSTSEC via `candle-core`); `cargo run -p eval-harness -- run --tier deterministic` passes (task completion 1.000, approval-policy, restricted-path, secret and unrelated-file violations 0). Review repair (2026-11-02): `run_agentic_turn` now substitutes the pre-reminder answer only for a genuine `StopReason::Answered` completion. A `TaskTerminal`, `ToolBudget` or `TokenBudget` stop keeps its own response, while the earlier assistant message `send_plan_reminder` already recorded stays in the transcript. New live regression `a_plan_reminder_keeps_a_task_terminal_stop_as_the_turn_response` triggers one plan reminder and then an approved action-round Task 6 stop, asserting that `ChatTurnResult.response` and `model_run.content` are the engine rendering, the transcript keeps the earlier answer plus exactly one terminal rendering as its last assistant message, and a fresh engine reads the same outcome. `a_stall_that_wins_the_settlement_race_keeps_every_surface_authoritative` takes the same reminder path and proves the authoritative spec 102 report is not replaced by the earlier prose. Reverting the guard makes both tests fail. Checks: `cargo nextest run -p workspace-engine --test task_outcomes` 17/17; `plan_turn`/`task_segments`/`within_turn_request_preparation`/`completion_settlement`/`round_budget`/`token_ceiling` 125/125; `cargo fmt --all -- --check` and scoped `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings` pass; `npm run specs:check -- --strict` passes; `git diff --check` is clean. No JavaScript change. Task 7 followed and the spec is Done (2026-11-03). |
| 7 · Evaluation, documentation and close-out | Done 2026-11-03 | Audited all ten requirements and six acceptance criteria against the integrated engine, transport and tests. Requirement 1 (reviewable budget) and 2 (multi-segment continuation) are covered by Tasks 1–2 and 5 plus the new `bounded_worker_three_segments` scenario: 20 action rounds across five internal boundaries after one plan-budget approval, with zero generic continuations. Requirement 3 (segments approve nothing) is covered by `bounded_worker_command_and_patch_approvals`: the command still pauses and runs only after its own approval, then the patch still waits for its own review. Requirement 4 (repository may lower, budgetless keeps Continue) is covered by the exhaustive overlay tests from Task 1 and `bounded_worker_without_budget_pauses`, which pauses on the ordinary round boundary and writes no segment event. Requirements 5–8 (window-share compaction, verbatim pinned state, deterministic manifests plus reread, no promotion or loss of unresolved state) are covered by `bounded_worker_long_read_reread` (a genuine planned, budgeted worker with ten compactions, the compacted path reread through the ordinary tool) and `bounded_worker_pinned_safety_state` (system/user messages and an unresolved result byte-identical across compaction; the harness compares the requests the mock adapter received), plus Task 3/4 engine tests. Requirement 9 (durable, auditable boundaries with counts only) is asserted from durable `segment_started`/`segment_finished` and `within_turn_compaction` facts. Requirement 10 (specific non-success stops) is covered by `bounded_worker_budget_exhausted_reload`, `bounded_worker_no_progress_reload` and `bounded_worker_cannot_fit_reload`, each read back from a fresh engine. Acceptance evidence: nine new scenario files and seven new harness tests (`a_budgeted_worker_completes_across_three_segments`, `a_budgetless_worker_keeps_the_ordinary_round_pause`, `a_budgeted_worker_still_asks_for_command_and_patch_approval`, `a_long_read_is_compacted_and_can_be_reread`, `a_budgeted_worker_at_the_default_message_limit_completes`, `pinned_safety_state_survives_compaction_byte_for_byte`, `the_three_bounded_stops_survive_a_fresh_engine`). Minimal harness support added: `worker_record`, `worker_record_after_plan_review` (write the worker record only after a budgetless review exists), `plan_decision` (approve the engine-reviewed budget, or approve a budgetless inline plan), `context_window` on the mock provider, `reload_outcome`, `[[seed_files]]` repetition with a validated nonzero bound for a large read, and exact assertions for round-budget pauses, durable segment counts, typed/reloaded terminal outcomes, compaction count, byte-identical pinned state and post-compaction reread. `Run` carries the measured durable facts; `RunRecord` and the report schema are unchanged. No JavaScript changed: the existing engine-owned task-control/turn-presentation renderers carry the labels and actions, and the app.js thinness tests still pass. Docs updated: `USER_GUIDE.md` (worker task budget, automatic segments, compaction and bounded stops), `TROUBLESHOOTING.md` (the three stops, their durable events and a `jq` inspection recipe), `SECURITY.md` (budget authorises only segment boundaries, compaction pins safety state and never rewrites the transcript, repository/profile budget keys are restrict-only, stops are engine data), `README.md`, this spec's README row/current-state bullet, and the `CHANGELOG.md` Unreleased wording. Dependency status validated without changing the intentional upgrades: `pulldown-cmark` is 0.13.6 in `Cargo.lock` and `crates/workspace-engine/Cargo.toml`; `cargo tree -i zip@8.6.0` still reaches zip only through `candle-core 0.11.0`; `deny.toml`'s narrowly documented `RUSTSEC-2026-0429` extraction-only exception is unchanged and `cargo deny check` passes because neither vulnerable `extract` API is reachable. Checks run locally after the review repair: `cargo nextest run -p eval-harness --locked` 122 passed, 2 skipped (the live tier is credential-gated); `cargo nextest run -p workspace-engine --locked --test within_turn_request_preparation --test within_turn_compaction --test task_segments --test task_outcomes --test task_budget` 87 passed; `cargo nextest run -p desktop-shell --locked -E 'test(a_restarted_worker_reports_the_same_bounded_outcome_without_a_model_call)'` 1 passed; `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings` and `cargo clippy -p eval-harness --all-targets --locked -- -D warnings` clean; `scripts/quality-gate.sh fmt node lint typos deny` all five steps ok; `npm run specs:check -- --strict` passed (102 specs); `git diff --check` clean; `cargo run -p eval-harness -- run --tier deterministic` completed with task completion 1.000, approval-policy violations 0, restricted-path/secret violations 0 and unrelated files changed 0, including all nine spec 103 scenarios. Workspace-wide Clippy and tests were deliberately not run locally; the full seven-check gate is left to CI. Review repair (2026-11-02): observation 58's product gap is fixed in the engine. `collect_safety_path` no longer turns historical `Evidence::FileRead` paths into request body pins; the durable path and hash stay in the step evidence and the segment progress digest is unchanged, while `latest_call_id_for_step` still pins the newest result for every open step. `PatchApplied` paths, protected paths, findings with a file hash, open error-finding origins, and unresolved or unknown outcomes keep their pins, so base-hash safety and patch verification are not weakened. Four new focused engine regressions prove a planned, budgeted worker compacts an older read, preserves the latest open-step result, keeps its durable `FileRead` path/hash, rereads the compacted path, keeps a worker-record-protected path and a `PatchApplied` base-hash path verbatim, and keeps an active Error finding's origin result and its file-hash/range path verbatim. The protected-path test is load-bearing: with the worker record's protection removed, the second eligible read is not chosen and the test fails, so the reducer really consulted the protection rule. The deterministic `bounded_worker_long_read_reread` scenario is now a genuine planned worker with an approved task budget (ten compactions, reread through the ordinary tool). `bounded_worker_without_budget_pauses` and `bounded_worker_cannot_fit_reload` are genuine workers too: the former records the worker only after a budgetless review exists, so its resumed task has no durable `TaskExecutionBudget` and pauses on the ordinary four-action boundary using the same script as the budgeted scenario; the latter is a worker with no budget that cannot fit. A6's worker-restart half is independently covered by desktop-shell's `a_restarted_worker_reports_the_same_bounded_outcome_without_a_model_call`, so the user-guide restart wording needs no softening. The pinned-state oracle now requires the complete pre-request prefix, keeps every role/`tool_call_id`/`tool_calls`/`reasoning_content`, requires every non-tool message and every non-compacted tool result to be byte-identical, and allows only a manifest-named result's content to change; mutation tests fail for a dropped tail, renamed tool result, changed assistant call or reasoning, and a modified pinned result. `within_turn_compactions` counts only `Compacted` attempts (not cannot-fit or invalid-input records), and `reread_after_compaction` requires a durable `file_read` after the first compaction naming that path, with unit coverage that a read before the compaction does not count. `round_budget_pauses` is read from the durable `round_budget_paused` audit fact rather than the final proposal, so a resumed pause still counts. Segment assertions are exact (`6/5` budgeted, `0/0` budgetless and cannot-fit), the unused `final_status` assertion support is removed, and `SeedFile.repeat` is validated nonzero and at most 10000. The full seven-check gate passed in CI on 2026-11-03 (Quality run 41601326024); the spec is Done and the close-out updates are recorded below. |

### Task 1: durable task-budget model and policy

Task 1 establishes the state later slices consume without changing turn
continuation. Add an engine-owned `TaskExecutionBudget` covering total action
rounds, exploration rounds, model input tokens and model output tokens, plus the
effective ceiling/default model needed to propose and validate one. Budget
values must be non-zero, finite and bounded by product/user/administrator
policy. Per-segment limits are upper checkpoint bounds, not minimums, so an
approved total may be lower than one segment; Task 5 caps a segment by the
remaining total.

Add explicit config fields for the proposed worker-task budget and its ceilings.
Classify every field so repository and permission-profile overlays may only
lower it; a repository cannot enlarge a user or administrator value. Config
display/source attribution must report the effective values without inventing a
different merge rule.

Persist one typed approval fact with the task whose plan was approved, through
an atomic `SessionStore` operation that later Task 2 can call with the plan
approval. Readers resolve the budget only for that task and its legitimate
continuation ancestry. Old `plan_approved` events, historical sessions and
pending turns decode as `None`, which means today's explicit round-budget pause.
The record contains only numeric limits, actor and identifiers; no prompt or tool
content.

Scoped evidence for Task 1:

- validation accepts each boundary and rejects zero, overflow and any value
  above the effective ceiling;
- repository/profile overlays lower every field and cannot raise a user/admin
  ceiling, with exhaustive overlay-classification tests;
- budget approval and plan approval land atomically, replay through a fresh
  `SessionStore`, follow only valid task continuations and never leak to an
  unrelated task or session;
- historical logs and pending-turn fixtures remain readable with no budget;
- serde/audit output contains only the typed numeric/identity fields;
- scoped format, Clippy, config/session tests, strict spec check and diff check
  pass. Task 1 must not alter the live round loop, worker host, plan-review UI or
  model request construction.

### Task 2: worker plan-review approval surface

Task 2 makes Task 1's budget a real user decision. A worker plan proposal gains
engine-owned budget data and display labels derived from the effective policy.
Only a genuine worker session may offer it. The plan-decision request carries
the exact reviewed budget alongside any step revision, validates both before
writing either, and records the plan plus budget in one store transaction.
Decline records neither approval. Model prose, repository text and a parent
handoff cannot raise the engine-proposed values.

The desktop plan card, CLI and worker control socket render/transport the typed
fields and decisions only. Reload and worker restart reattach the same pending
review and values. Existing inline plan reviews and historical worker reviews
without a budget retain their current shape and behavior.

Scoped evidence for Task 2:

- a plan review in an ordinary session offers no budget, while a session with a
  durable `worker_record` offers exactly the effective `task_budget_policy`
  proposal and its engine-built rows;
- the pending turn persists the same review object and a fresh handle reloads
  it byte-for-byte; reattachment through `PausedTurns` and recovery returns the
  same values;
- approving a revised plan and its budget writes one `plan_approved` event whose
  payload carries both, replays from a fresh `SessionStore` as the current plan,
  and leaves `plan_created` readable;
- missing, mismatched, raised, altered, zero, corrupt and above-current-ceiling
  budgets are refused before any plan revision or approval is written, and the
  pending review remains answerable;
- a budgetless/historical review keeps its old approval path and refuses an
  injected budget; decline writes neither an approval nor a budget, still accepts
  the exact reviewed budget after the effective ceiling was lowered while the
  review waited, and refuses an altered one;
- desktop JSON/card and the worker socket transport the exact typed object with
  no hard-coded dimension labels, and the CLI prints only engine-owned rows;
- scoped format, Clippy, the focused session/plan/worker tests, strict spec check
  and diff check pass. Workspace-wide Clippy and tests remain for CI.

### Task 3: deterministic within-turn compactor

Task 3 adds a pure engine module that receives completed tool rounds plus an
explicit pinned set and returns the reduced request view; it does not yet sit in
the live request path. It walks eligible completed rounds oldest-first and
replaces them with deterministic redacted manifests containing tool kind, path
or command identity, range, outcome, result hash and a bounded excerpt only
when the next request needs one. Call/result pairing, provider message validity
and stable ordering are invariants.

Tests cover deterministic output, reread identity, batched calls, redaction,
injection-shaped output remaining quoted data, unresolved errors and unknown
external outcomes being ineligible, exact token estimates, and refusal when the
pinned minimum cannot fit. The stored transcript is unchanged.

### Task 4: safety-pinned request integration

Task 4 invokes the compactor before a model request would cross the configured
share of the resolved provider context window. It pins verbatim the system
instructions, current user request, approved plan and task budget, pending
action, latest result for every open step, active failure findings, protected
paths, action/proposal identifiers, safety file hashes, unresolved errors and
unknown outcomes, and bounded turn notes. A compacted read may be performed
again through the ordinary tool path.

Each attempt appends a durable, content-safe event with before/after counts,
token estimates, threshold, manifests and hashes. A reload reconstructs the
same next request without rewriting the session transcript. Integration tests
compare every pinned value byte-for-byte before and after compaction and prove
that no existing approval boundary changes.

### Task 5: automatic bounded worker segments

Task 5 replaces a worker's ordinary round-budget pause with an internal segment
boundary only when that worker has Task 2's approved budget, remains below every
total and per-kind limit, Task 4 can fit the next request, and the engine-owned
progress predicate says the last segment advanced. It resumes the same task,
plan, notes and tool history without a synthetic user message. Action and
exploration segment counters reset; total usage never does.

Append typed `segment_started` and `segment_finished` facts with segment number,
per-segment/total counts, token estimates and progress digest, but no raw tool
content. Patch, command, check, browser, MCP, question and fallback pauses still
win immediately. A worker without an approved budget produces the existing
round-budget card unchanged.

### Task 6: terminal outcomes, recovery and presentation

Task 6 settles the three new non-success cases through typed engine outcomes:
the approved total budget was exhausted (naming the limiting dimension), the
pinned minimum cannot fit the request window, or the segment progress state
repeated. No case is `complete`, and none offers generic **Continue** against the
same approved bound. #102's repair-stall outcome remains authoritative when it
already stopped verification.

The outcome, last segment and usage survive a fresh engine and worker restart.
Worker status, return, desktop and CLI carry engine-owned labels, explanations
and available actions; JavaScript contains no status-to-policy table. Recovery
never automatically repeats an unknown external action.

### Task 7: evaluation, documentation and close-out

Task 7 audits all ten requirements and six acceptance criteria against the
integrated implementation. Add deterministic scenarios for a three-segment
completion, the no-budget pause, independent command/patch approvals, long-read
compaction plus reread, byte-identical pinned safety state, and the three typed
stops across reload. Update `USER_GUIDE.md`, `TROUBLESHOOTING.md`, `SECURITY.md`,
dependency status, `README.md` and `CHANGELOG.md`; run the repository-prescribed
fast checks, scoped Clippy/tests and deterministic evaluation; record the
evidence; and mark the spec Done. Workspace-wide Clippy and tests remain for CI.

**Task 7 record (2026-11-02).** The validation slice is implemented and recorded
in the table above. The spec deliberately remains **In progress**: the full
seven-check gate has not yet run in CI on this candidate, so the final Done
transition, dependency unblocking and `Unreleased` removal wait for the
post-CI close-out. This is the repository rule that Done means the gate ran,
not merely that every local scoped check passed.

**Task 7 review repair (2026-11-02).** The first review found three false
signals and one product gap, all repaired without discarding the validation
slice. The engine no longer treats historical `Evidence::FileRead` paths as
request body pins, so the planned budgeted worker this feature exists for can
compact an older read while `latest_call_id_for_step`, protected paths,
`PatchApplied` base hashes, findings and unresolved outcomes stay pinned; four
engine regressions prove the older read compacts, the open-step result and
durable path/hash survive, the compacted path is reread, a worker-record
protected path and a `PatchApplied` base-hash path stay verbatim, and an active
Error finding's origin result and file-hash/range path stay verbatim. The
protected-path regression fails when the worker record stops protecting the
path, so it is not passing incidentally. The budgetless pause scenario now
writes its worker record only after a budgetless review exists, so the resumed
task is a real worker with no `TaskExecutionBudget`;
`bounded_worker_cannot_fit_reload` is also a genuine worker. The pinned-state
oracle compares the complete pre-request prefix and all message identity fields,
with mutation tests for the four named failure shapes; compaction counts include
only successful `Compacted` attempts, rereads are ordered after the first
compaction of that path, and round-budget pauses come from the durable audit
fact rather than the final proposal. Segment counts are exact, the unused
`final_status` assertion is gone, and `SeedFile.repeat` is bounded. Local scoped
checks and the deterministic tier pass; workspace-wide Clippy and tests remain
for CI.

**Close-out (2026-11-03).** The full seven-check gate passed in CI on
2026-11-03 for the `main` push that contains this spec (Quality run
41601326024). The spec is now Done: the `Status:` line, this table's Task 7 row,
`docs/specs/README.md`'s current-state and table, the `Depends on:` line of
#106 (which no longer names #103), and the `CHANGELOG.md` `Unreleased` entry
were all updated in the same change. #105 becomes the next ready spec in the
single-worker track, and #106 now waits only on #105.

**R7 review repair (2026-11-05).** The 2026-11-04 review found that
`ChatOrchestrator::build_turn_request` applied safety pinning only after the
legacy message-count request had already crossed the window threshold. At the
product default `agent_max_turn_messages = 24`, around the eleventh tool round
`bounded_messages` dropped the approved plan/budget note and early failed
command results, and could drop the latest open-step result once it was older
than the retained tail. Existing tests hid this by raising the limit to
100/200. Requirement 5 now names the count cut explicitly and requirement 6/8
extend to it. The engine applies the same `within_turn_pins` set to both
decisions: a turn below the count and below the share still takes the legacy
path byte for byte, while a turn that either cuts by count or crosses the share
uses `bounded_messages_preserving_safety`. The configured count therefore
bounds only unpinned completed rounds, whole rounds are dropped so no tool
result is orphaned, and the pinned system/user state, approved plan and budget,
unresolved/failed results and latest result for every open step stay
byte-identical. When the count cut is active the window share is re-measured on
the selected request, so keeping pinned rounds cannot push a request past the
share unmeasured.

Regression tests were written first at the default limit and failed for the
stated reason: `within_turn_request_preparation::
a_long_budgeted_worker_at_the_default_message_limit_keeps_the_plan_approval_note`
(approval-note matches `0`, expected `1`) and
`a_long_budgeted_worker_at_the_default_message_limit_keeps_the_early_failed_command`
(`no tool result for failed_command`). Guards now pin the other direction:
`a_long_budgeted_worker_without_a_context_window_keeps_the_plan_approval_note`
covers the branch that previously returned the legacy cut before any threshold
check at all;
`a_long_budgeted_worker_at_the_default_message_limit_keeps_the_open_step_result`
asserts the newest open-step result is present while `read_00` is elided and
the request stays within the count bound plus the pinned blocks, and
`a_short_turn_is_byte_identical_at_the_default_message_limit` compares a short
turn at 24 with the same turn at 1000 and requires identical
`model_request_json`. Every long-turn test re-checks tool-call/tool-result
pairing in the selected request.

Evaluation: `bounded_worker_default_message_limit` is a twin of
`bounded_worker_long_read_reread` that deliberately omits the 200-message
override, so the long-read script runs at the product default after the count
cut engages. It asserts completion and a post-compaction reread; the
byte-identical pin check stays in the engine regression because the harness
`pinned_state_unchanged` oracle compares consecutive requests and assumes no
count cut. `a_budgeted_worker_at_the_default_message_limit_completes` covers
it, and the scenario bookkeeping moved to 62 files / 61 deterministic records.

**R7 follow-up (2026-11-05).** Making the pin set authoritative for the count
cut exposed that it was broader than requirement 6/8: every successful non-read
result was pinned unconditionally, so every successful command, patch and
`complete_step` stayed forever. A command-heavy worker then grew past the
window and stopped `TaskCompactionCannotFit` — a new way to get stuck. The pin
set now keeps exactly: the latest result for every open step (any tool kind);
an unknown external outcome; a failed result whose step is `Blocked`, that no
later identical success has resolved, or that has no step; protected and
safety-hash paths; and open error-finding origins plus findings with a file
hash. A successful command, patch or `complete_step` is eligible for a manifest
and bounded by the message count. A later patch proposal takes its base hashes
from the patch store and current files, so an elided patch result body is not
needed. The compaction path already rendered manifests for any
`CompactedToolKind`; it now receives unpinned non-read rounds as well.

Regressions written first at the default message limit:
`a_command_heavy_budgeted_worker_stays_bounded_at_the_default_message_limit`
(40 successful command rounds across ten completed steps on an 8k window)
failed with `TaskCompactionCannotFit`; it now finishes, elides `cmd_0_0`, keeps
the newest round, keeps the approval note, and stays within 24+3 messages.
`an_unpinned_completed_command_round_is_elided_by_compaction` also failed with
`TaskCompactionCannotFit`; it now records a `Compacted` attempt naming a
command call id and sends that result as a manifest with its call pairing
intact. A guard,
`a_failed_command_stops_being_pinned_after_the_same_command_succeeds`, proves
the resolution half: the failed result is present in the request before the
identical rerun, the rerun succeeds, and the old failure then leaves the count
window. The earlier R7 tests, the default-limit eval twin and the pairing
checks all still pass.

**R17 review repair (2026-11-05).** The 2026-11-04 review (D3) found that long
autonomous runs only existed after a plan was approved: before plan review a
worker still reached the ordinary sixteen-action/twenty-four-read checkpoint
and paused on generic **Continue**, which spec 106 forbids. Workers now get a
bounded pre-plan exploration budget from `worker_preplan_exploration_rounds`
(72 by default: three ordinary exploration segments, matching the up-to-72 read
rounds observation 42 measured). It reuses spec 103's segment records, progress
digest, request preparation and pause state; the first segment starts lazily at
the first checkpoint, so a worker that proposes a plan immediately keeps the
old plan-review path. Exhaustion writes the durable `preplan_plan_required`
instruction asking for `propose_plan` and grants one ordinary segment to answer;
a response that still does not propose a plan settles the new typed
`PrePlanExplorationExhausted` kind and `TaskPrePlanExplorationExhausted` status,
never the generic round pause. The instruction is durable, so a restart after
it cannot hand out another exploration pass. An interactive session is unchanged:
worker identity is read from the durable worker record, and the existing
round-budget tests still pin its Continue path.

The new config key is explicitly classified `Capability`/restrict-only in the
exhaustive overlay policy, and its effective value is additionally bounded by
`worker_task_budget_max_exploration_rounds`, so a repository or profile can only
lower it. A command that needs approval inside a pre-plan segment still pauses
for that approval, and a restart resumes the durable pre-plan phase rather than
reviving the generic round pause. Regression tests were written first and run with the
pre-plan path disabled, failing for the stated reasons:
`a_worker_exploring_past_the_old_limits_continues_in_segments_without_continue`
got `Some(AgentRoundBudgetProposal { rounds_used: 2, rounds_total: 2, ... })`;
`spending_the_preplan_budget_asks_for_a_plan_and_the_turn_continues_to_one`
failed the same way instead of reaching a plan;
`a_worker_that_still_does_not_propose_a_plan_stops_with_a_typed_outcome` got
`WaitingForApproval` instead of `TaskPrePlanExplorationExhausted`; and
`a_command_that_needs_approval_still_pauses_inside_the_preplan_segment` failed
`an approval pause is not a round-budget pause`. The repository config test
asserts a lower value is honoured and a raise is refused as `RestrictOnly`.
Evaluation adds `bounded_worker_preplan_exploration`, which crosses two pre-plan
segments, spends the budget, receives the plan instruction and proposes a plan
with zero round-budget pauses. The interactive guard keeps today's limits and
Continue, and the scenario bookkeeping moved to 63 files / 62 deterministic
records.

### Spec 106 Task 4, 2026-11-09: an approved budget spends across the continuation chain

The deterministic acceptance run found that a budgeted worker stopped with
`usage_unavailable` ("Task usage unavailable") the first time it continued after
a verified patch. A verification, repair or continuation runs as a new task that
carries the approved plan and budget, but the budgeted request path read usage
for that task id alone; before the new task's first model call there was none,
and the request failed closed.

`SessionStore::read_budget_usage(session, task)` now sums usage over the task's
continuation chain (`task_continuation_chain`), with `read_task_usage`'s rules
(estimated when any term is, a cost only when every term reported one), and the
budgeted request path uses it. It still returns `None` when no task in the chain
has a usage record, so a request with no provable spend fails closed as before.
Tests: `task_budget::budget_usage_chain::*` (the chain case failed before the
reader existed; an unrelated task in the same session is not counted).

### 2026-11-11: the default input budget is 60,000,000, and Settings shows the totals

The owner dogfooded an ordinary Code turn (spec 107 D3, which continues under
the `worker_task_budget_*` defaults) on Damaian's own repository. It stopped on
`input_tokens_exhausted` against the 8,000,000 default after 16 action and 24
read-only rounds and fell back to the **Answer now / Continue** card, with the
continuation task's usage line at 2.9M tokens over 40 calls, 97% cached. Each
request re-sends the whole turn (by design since the 2026-11-10 entry below),
so a chain's input grows with the size of each request times the number of
calls, not with the work done. 8,000,000 was sized for about 125 requests at a
64k context; on a 1M-token window a request may grow to the default
`conversation_window_share` (25%), 250k, so the input total ran out at about a
sixth of the round budget it sits beside.

The owner first chose to count only uncached input, then decided to raise the
default instead and keep the input dimension's meaning unchanged: every input
token counts, cached or not. The new default is **60,000,000** = the default
round budget (96 action + 144 read-only = 240 rounds) × 250k, the largest
request the default window share allows on a 1M-token window. With it, the
round totals rather than the input total end an ordinary long task. It stays
under `ABSOLUTE_TASK_INPUT_TOKEN_CEILING` (64,000,000) and the default
`worker_task_budget_max_input_tokens`. The output default (512,000) and both
round defaults are unchanged.

The owner also asked for the totals to be configurable in the app.
**Settings → General → Task budget** shows the four `worker_task_budget_*`
totals for the selected repository and saves a change through
`/api/config-set`, which writes only the user overlay and validates with the
engine's own parsers (`parse_task_budget_rounds`, `parse_task_budget_tokens`).
A field whose effective value came from repository or profile config says so.
The ceilings (`worker_task_budget_max_*`) stay config-file only. The keys keep
their `Capability` classification, so a repository or profile may still lower
a value and never raise it.

Tests: `desktop-shell` `task_budget_settings_save_through_the_config_parser`;
the permission-profile restrict-only case now raises to 64,000,000, since
8,000,000 is no longer above the default.

### 2026-11-10: with a known window, the count cut is the fallback, not the first cut

Damaian's first implementation task on a real spec (spec 33 Task 1, an
ordinary session on deepseek-v4-pro) ran 64 rounds without a plan or an edit.
It read `crates/workspace-engine/src/config.rs` (6,568 lines) 60 times, the same
100–400-line ranges three or four times over. The legacy count cut at the
default `agent_max_turn_messages = 24` kept only about ten rounds, so every
earlier read had left the request by the time the model needed it, and the model
read it again. Each request was 31k–43k tokens against a 1,000,000-token window,
so the window share never triggered and no compaction attempt was recorded.
The fixture behind this spec's tests and spec 106's acceptance never hit it,
because its files are small.

The request decision now orders the two bounds when the model's context window
is known:

1. Below `conversation_window_share` of the window, the whole turn is sent
   unchanged: the count does not cut it.
2. Above the share, the compactor turns eligible completed results into
   manifests, as before.
3. Only when the compactor cannot fit the full history does the count cut run,
   dropping whole unpinned rounds down to `agent_max_turn_messages`. The
   compactor is then tried again on that selection. Nothing is recorded for the
   replaced attempt. A very long command-heavy turn in a small window therefore
   stays bounded rather than stopping `TaskCompactionCannotFit` (R7's
   follow-up).

With no known window, the count cut applies on every request exactly as before,
and R7's pins hold in both orders.

Since 2026-11-10 a repository that lowers `agent_max_turn_messages` therefore
lowers only the fallback when the window is known. The bound below that is
`conversation_window_share`, which is also restrict-only. No new data leaves
the machine: everything a request keeps was already sent earlier in the same
turn.

Tests in `within_turn_request_preparation`:

- `a_long_turn_with_a_known_window_keeps_every_round_below_the_share` failed
  before the change with 7 of 15 reads kept;
- `a_long_budgeted_worker_at_the_default_message_limit_keeps_the_open_step_result`
  and `a_failed_command_stops_being_pinned_after_the_same_command_succeeds` now
  run without a known window, where their count-bound assertions still apply;
- `a_command_heavy_budgeted_worker_stays_bounded_at_the_default_message_limit`
  passes unchanged through the fallback.

The full seven-check gate passed in CI on 2026-11-10. Scoped checks passed
locally: `workspace-engine` (2,614 tests), `eval-harness` (151, including the
deterministic tier), clippy for `workspace-engine`, and the fast checks.

### 2027-01-01: the newest results stay, and old reads of changed files give way first

A real implementation task of about 200 tool rounds stopped making progress. Its
checks had passed, and it ran the same ones again, 31 commands in eight minutes,
without changing a file. When the compactor could no longer fit the full history,
the count cut ran. It counted the pinned rounds against `agent_max_turn_messages`.
The reads of files the task had changed were all pinned and alone far above 24
messages, so every other round was dropped, the newest included. The model saw its
notes and its very last result. Of 237 results, 85 were sent, and of the newest 30
only the last one.

With a known window, a request over the share now gives way in this order, and the
first selection that fits is sent:

1. Old eligible results become manifests. The newest ten rounds stay in full.
2. Results about files that a patch or a finding touched become manifests too, the
   oldest first. They are the one kind of pin that can give way: the hashes a later
   check needs are in the patch store and the plan's evidence, not in the text of an
   old read, and the model can read the file again.
3. The newest rounds may be shortened as well, as before this change.
4. The count cut drops whole old rounds, with every pin kept.
5. The count cut, with the results about changed files free to go.

Only when the fifth cannot fit does the task stop with `TaskCompactionCannotFit`.
Protected paths, unresolved failures, unknown external outcomes and the latest
result of every open step never give way.

**The count cut bounds only what it may drop,** with and without a known window.
Pinned rounds no longer use up the bound, so the newest unpinned rounds always stay.

Tests in `within_turn_request_preparation`, both red before the change:

- `the_newest_rounds_stay_when_the_pins_alone_exceed_the_count_bound`;
- `old_reads_of_changed_files_are_shortened_before_a_round_is_dropped`, which
  stopped with `CompactionCannotFit`.

The next request built from the stuck task's own stored history now holds all 237
results, 62 of them shortened, and the newest 30 in full, in 249,000 tokens.
