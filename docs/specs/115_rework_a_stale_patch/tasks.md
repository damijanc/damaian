# Spec 115 tasks

**Started:** 2026-11-28

Implementation plan for [`proposal.md`](proposal.md). The evidence and the code
survey are in its §1.

## Global constraints

- One task, one session (AGENTS.md).
- **Patch safety is unchanged.** The hash check stays exactly as strict; this
  spec only changes what follows a refusal. No code path may write a file whose
  hash does not match its patch's base.
- **An apply on a stale patch approves nothing new.** The rework's patch is
  applied only by its own Apply.
- Repository configuration may not change any of this.
- Run scoped checks (AGENTS.md *Quality gate*); the workspace clippy and tests
  are left to CI. Run the deterministic eval tier after Task 1 and Task 2: they
  touch patch behavior and a model-driven flow.

## Progress

| Task | State | Durable result |
|---|---|---|
| 1 · The engine reports a stale patch | Done 2026-11-28 | `ClientError::PatchStale(Box<StalePatch>)` (code `patch_stale`; `Display` keeps the old "Target file changed after patch generation: <paths>" text) with `StalePatch { patch_id, files: Vec<StaleFile { path, change_diff, changed_by }> }`, all `serde` camelCase, exported from the crate root. `PatchEngine::find_stale` checks every selected file (restricted-path check first, so a stale `.env` is never diffed) and `prepare_files` refuses on any stale one before computing content; the hash comparison is the same equality. Base rebuilt by `rebuild_base` (undo hunks on `new_content`, trailing-newline variant, accepted only on `base_hash`); a file absent at preview diffs from empty; the diff is redacted. `ChangedBy` is `Patch { patchId, sessionId, sessionTitle, atMs }`, `Outside`, or **`Unknown` when the audit log is disabled** (deviation: "outside Damaian" would be a guess then). `EditOrchestrator::supersede_if_stale` attributes from `AuditLog::read_events("file_modified")`, newest first, strictly after `created_at_ms`, and accepts an event only when its patch's session is this repository's or it wrote the file's current hash (the audit log is shared across repositories). It runs in `apply_stored_patch` after the protected/mode refusals and **before** hooks, marker and checkpoint (so no stale path enters the checkpoint commit preparation reads), and in `preview_stored_patch_secrets` (so the shell's secret pre-check never hides a stale patch). First refusal saves status `superseded` (`edit::PATCH_SUPERSEDED`), audits `patch_superseded`, appends session event `patch_superseded { taskId, patchId, paths, files }` (`SessionStore::append_patch_superseded` / `read_patch_superseded`; `files` carries each `StaleFile` so Task 3 can redraw the notice on reload). A repeat click re-reports without a second record; a superseded patch whose files match again is refused with `PatchConflict`. A file this patch already applied (the session log's applied decision, with its recorded hash still on disk) is not counted as stale: re-selecting it is refused with `PatchConflict("Patch file already applied: …")` and supersedes nothing, so the patch's other files stay decidable file by file (found by `verification_loop::a_decision_survives_a_repeated_apply_and_does_not_duplicate_the_due`). `recovery::patch_already_decided` returns true for a superseded patch, so neither reattach nor the pending-decision facts offer it. `ChangedBy::Patch.at_ms` is `u64`: serde cannot read a `u128` back inside an internally tagged enum. Tests: new `tests/stale_patch.rs` (7: acceptance 1–3, no reattach, nothing added to the checkpoint, preview reports stale, re-applying an own file supersedes nothing); `foundation.rs` and eval-harness `harness.rs` updated from `PatchConflict` to `PatchStale`. Scoped checks passed locally 2026-11-28: `scripts/quality-gate.sh fmt node lint typos deny`, clippy `-p workspace-engine -p eval-harness --all-targets`, `nextest -p workspace-engine` (2874 passed, 33 skipped), eval-harness `--test harness` (112 passed), deterministic eval tier (67 scenarios pass), `npm run specs:check`. Workspace clippy and tests left to CI. |
| 2 · The shell answers `patch_stale` and starts the rework | Done 2026-11-28 | **`/api/apply-patch`** maps `ClientError::PatchStale` from both the secret pre-check (`preview_stored_patch_secrets`, which supersedes first) and `apply_stored_patch` to **HTTP 409** `{"error": <the old "Target file changed after patch generation: …" text>, "code": "patch_stale", "patchId", "staleFiles": [{"path", "changeDiff": string\|null, "changedBy": {"kind": "patch", "patchId", "sessionId", "sessionTitle", "atMs"} \| {"kind": "outside"} \| {"kind": "unknown"}}]}` (`edit_api.rs` `apply_refusal`); every other failure keeps its old shape (HTTP 500 `{"error"}`), including `PatchConflict("Patch file already applied: …")` and `"Patch … was superseded …"`. **`POST /api/patch-rework {repo, patch_id}`** (`Route::PatchRework`, `handle_patch_rework`) answers 200 `{"patchId", "sessionId", "prompt": string\|null, "reason": string\|null, "notice", "staleFiles": [same shape as above]}`; `prompt` is `null` and `reason` is the mode/profile refusal text (e.g. "Refused: Ask mode does not allow this. Switch to Code mode to allow it.") when the session's mode or the profile does not allow a patch — wider than the spec's "Ask or Plan": Review and a profile limit refuse too, since a rework there could not end in a patch. Errors (500 `{"error"}`): a patch that is not `superseded` ("… is not superseded …"), a patch with no session, a session of another repository. The prompt is built in the engine (`workspace_engine::patch_rework`: `PatchRework`, `render_rework_prompt`, `rework_notice`; `EditOrchestrator::patch_rework`), like `/api/findings-repair`: the stale patch's summary and `patch_diff_text`, each stale file's change and who made it, asking for a new proposal against the current files that keeps the intent and the other change and says it needs its own approval; scanned by the secret scanner once more as a whole. The stale files are read **again** at request time (`EditOrchestrator::stale_report`, factored out of `supersede_if_stale`), so **Rework now** after a further change describes it; if nothing is stale any more, the files from the session's `patch_superseded` event are used. `sessionId` is the chat session (`origin_session_id`, else `session_id`), the one the window sends the turn to. **Route class:** session work, resolved in `route_class` to the patch's own session (`patch_session`) **before** any `session_id` the window sends, so a busy lane answers 409 `session_working`; it holds the lane only while the prompt is built, the turn itself is the window's `/api/ask-stream`. It **runs in the session's host** (the default for session work, spec 110 Task 1b): it reads only the patch store and session log, which the host reads as well as the shell, so it is not one of the shell-only exceptions. Work label "Reworking a patch". Approves, applies and records nothing. **For Task 3:** on a 409 with `code === "patch_stale"`, draw the notice from `staleFiles`, settle the card, then POST `/api/patch-rework` with `repo` and `patch_id` only; send `prompt` to `sessionId` as an agentic turn shown as `notice`; `prompt: null` → show `reason` and **Rework now**; 409 `session_working` → show its `error` and **Rework now**. Superseded Ask-mode note: with `block_generated_secrets` off, an apply in Ask mode is refused by the mode check before the stale check, so it is not superseded (the pre-check is what supersedes first); the default config runs the pre-check. Tests: new `desktop-shell/src/stale_patch_tests.rs` (4: acceptance 4 stale 409 + nothing written + current patch unchanged, acceptance 5 prompt carries the stale diff and the change, the patch's lane wins over the window's session and a busy lane gives 409, Ask mode gives a reason), `patch_rework.rs` unit tests (2), routes table test updated. Scoped checks passed locally 2026-11-28: `scripts/quality-gate.sh fmt node lint typos deny`, clippy `-p workspace-engine -p desktop-shell --all-targets --locked`, `nextest -p desktop-shell` (386 passed, 28 skipped), `nextest -p workspace-engine` (2876 passed, 33 skipped), deterministic eval tier (all 66 listed scenarios pass), `npm run specs:check`. Workspace clippy and tests left to CI. |
| 3 · The card shows the change and the rework | Done 2026-11-30 | **Live card** (`app.js` `createPatchPreview`): `runApply`'s catch branches on `error.status === 409 && error.payload?.code === "patch_stale"` before the toast and calls `showStale(staleFiles)`, which marks every pending file `superseded` (checkboxes off), sets `state.superseded` (the header meta then reads **Changed since — reworked** and the card is `.settled.superseded`), inserts the notice above the diff list, calls `settlePendingDecision(wrapper)`, removes the Apply/Reject row (`actions.remove()`, after the settle so the composer slot stops observing it) and starts `requestRework()` once. The notice is `createStaleNotice(staleFiles)` (top level, shared with reload): each file's path, `describeStaleChange(changedBy)` ("changed by the patch you applied in <sessionTitle> at HH:MM" via `toLocaleTimeString`, "changed by a patch Damaian applied at HH:MM" when the title is empty, "changed outside Damaian", "changed; by what is unknown (the audit log is off)"), and the change diff behind a **Show the change** disclosure (`renderColoredDiff`), or "The change cannot be shown." when `changeDiff` is null; a status line and an actions row below it. `requestRework()` (guarded by `reworking`, so one click starts at most one) POSTs `/api/patch-rework` with `repo` and `patch_id` only, then `sendChatPrompt({ prompt, restorePrompt: false, agentic: true, notice })`. **`sendChatPrompt` gained a `notice` option**: the turn opens with an assistant bubble carrying the notice (class `notice`) instead of the prompt as a user bubble. `prompt: null` shows `reason`; any refusal (409 `session_working` included) shows the route's `error`; a turn that returns false (failed, stopped, or another turn already running) shows "The rework did not finish."; each offers **Rework now**, which repeats the request. A `sessionId` other than the one on screen is not sent to ("Open this patch's session to rework it." + Rework now). **Reload:** `/api/session` gained `supersededPatches` (`session_api.rs`, `read_patch_superseded` serialized as is: `taskId`, `patchId`, `paths`, `files` of `StaleFile`); `loadSession` calls `renderSupersededPatches`, which appends `createSupersededPatchRecord(record)` (a `.patch-preview.settled.superseded` header with the meta **Changed since — reworked** and the stale notice, no buttons, no Rework now) after the bubble whose `data-task-id` is the event's `taskId`, else at the end of the log. CSS `.patch-stale-notice` mirrors the secret notice. **Found, for Task 4:** (1) the engine writes `patch_superseded` to `patch.session_id`. For an agentic turn's patch (`chat/dispatch.rs`) that is the chat session, so reload works; a one-shot `/api/propose-edit` patch has a session of its own (its `origin_session_id` is the chat), so its record is not redrawn in the chat on reload. That path is unused with native tools (spec 72), and `patch_file_decided` has the same limitation. (2) The rework prompt is stored as the turn's user message, so a reloaded session shows the full prompt as the user's text; only the live view shows the notice. Fixing that needs the shell to persist the display text. Record both in `OBSERVATIONS.md` if they are not fixed in Task 4. Tests: `app_js_shows_a_stale_patch_and_starts_its_rework` (acceptance 6) and `app_js_redraws_a_superseded_patch_as_a_settled_record` in `tests.rs`; `stale_patch_tests::a_reloaded_session_carries_its_superseded_patches` (the `/api/session` payload) — **found in review:** a one-shot proposal (a provider without native tools, `/api/propose-edit`) lives in an edit session beside the chat it was asked from, so `supersede_if_stale` now appends `patch_superseded` to the patch's `origin_session_id` too when it differs, and the test reloads both sessions; `get_for_test` and `percent_encode_for_test` are now `pub(super)`. Scoped checks passed locally 2026-11-30: `scripts/quality-gate.sh fmt node lint typos deny`, `cargo clippy -p desktop-shell --all-targets --locked -- -D warnings`, `cargo nextest run -p desktop-shell --locked` (389 passed, 28 skipped), `npm run specs:check`. Workspace clippy and tests left to CI. Not driven in the real UI (Task 4, acceptance 7). |
| 4 · Documentation, real-UI check and close-out | Not started | — |

## Task 1 · The engine reports a stale patch (req 1, 2, 3, 6)

- [x] `PatchEngine::apply` checks every selected file before writing any and
      collects all stale ones; with any stale, it writes nothing and returns a
      typed result (a new `ClientError::PatchStale` carrying a `StalePatch {
      patch_id, files: Vec<StaleFile { path, change_diff: Option<String>,
      changed_by: ChangedBy }> }`, or an equivalent the error's `code()` maps
      to `patch_stale`).
- [x] Rebuild a file's base by undoing its hunks on `new_content`; accept it
      only when its sha256 equals `base_hash`. Diff base → current with the
      engine's existing diff helper.
- [x] `ChangedBy`: the latest `file_modified` audit event for the path after
      the patch's `created_at_ms` (patch id, its session id and title, time),
      else `Outside`.
- [x] Mark the patch `superseded` and append `patch_superseded { patch_id,
      task_id, paths }` to its session's log; recovery never reattaches a
      superseded patch, and commit preparation does not offer its files.
- [x] Tests: acceptance 1–3, plus "a superseded patch is not reattached".
- [x] Deterministic eval tier.

## Task 2 · The shell answers `patch_stale` and starts the rework (req 4, 7, 9, 10)

- [x] `handle_apply_patch`: a `PatchStale` answers 409 with the JSON of req 4;
      run the secret pre-check only after the stale check (it reads the stored
      patch, so it must not hide a stale one behind a secrets prompt).
- [x] A rework request, built in the engine like `/api/findings-repair` builds
      its prompt: the stale patch's summary and diff and each stale file's
      change and `changedBy`, asking for a new proposal that keeps the intent
      and the other change. Expose it as `POST /api/patch-rework {repo,
      patch_id}` → `{ prompt, sessionId, notice }`, a session-work route
      resolved to the patch's session (`route_class`, spec 110), so a busy
      lane answers 409 `session_working`.
- [x] Mode: a session in Ask or Plan answers `{ prompt: null, reason }`.
- [x] Tests: acceptance 4–5; a busy lane gives 409; Ask mode gives a reason.
- [x] Deterministic eval tier.

## Task 3 · The card shows the change and the rework (req 5, 7, 8, 9)

- [x] `runApply`: on `code === "patch_stale"`, draw a stale notice in the card
      (each file, its `changedBy`, the change diff collapsed), mark the card
      settled as **Changed since — reworked**, settle the pending decision, and
      request `/api/patch-rework`; send its prompt as a turn with
      `sendChatPrompt({ prompt, restorePrompt: false, agentic: true })`, shown
      as Damaian's message (`notice`), not the user's.
- [x] `prompt: null` or a 409 or a failed turn: the notice says why and offers
      **Rework now**, which repeats the request.
- [x] A reloaded session draws a superseded patch as a settled record with the
      stale notice (from the `patch_superseded` event), never with Apply.
- [x] Test: acceptance 6, and the reload shape.

## Task 4 · Documentation, real-UI check and close-out

- [ ] Drive acceptance 7 on the inspection harness (two sessions, one file).
- [ ] `USER_GUIDE.md` (patch card: what happens when the files changed) and
      `TROUBLESHOOTING.md` (the old raw message, `patch_superseded` in the
      log).
- [ ] Close-out per AGENTS.md *When a spec becomes Done*: Status, README row,
      this table and header, `Depends on:` references, What to build next,
      and the `CHANGELOG.md` Unreleased line.
