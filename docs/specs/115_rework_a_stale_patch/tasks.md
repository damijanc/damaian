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
| 2 · The shell answers `patch_stale` and starts the rework | Not started | — |
| 3 · The card shows the change and the rework | Not started | — |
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

- [ ] `handle_apply_patch`: a `PatchStale` answers 409 with the JSON of req 4;
      run the secret pre-check only after the stale check (it reads the stored
      patch, so it must not hide a stale one behind a secrets prompt).
- [ ] A rework request, built in the engine like `/api/findings-repair` builds
      its prompt: the stale patch's summary and diff and each stale file's
      change and `changedBy`, asking for a new proposal that keeps the intent
      and the other change. Expose it as `POST /api/patch-rework {repo,
      patch_id}` → `{ prompt, sessionId, notice }`, a session-work route
      resolved to the patch's session (`route_class`, spec 110), so a busy
      lane answers 409 `session_working`.
- [ ] Mode: a session in Ask or Plan answers `{ prompt: null, reason }`.
- [ ] Tests: acceptance 4–5; a busy lane gives 409; Ask mode gives a reason.
- [ ] Deterministic eval tier.

## Task 3 · The card shows the change and the rework (req 5, 7, 8, 9)

- [ ] `runApply`: on `code === "patch_stale"`, draw a stale notice in the card
      (each file, its `changedBy`, the change diff collapsed), mark the card
      settled as **Changed since — reworked**, settle the pending decision, and
      request `/api/patch-rework`; send its prompt as a turn with
      `sendChatPrompt({ prompt, restorePrompt: false, agentic: true })`, shown
      as Damaian's message (`notice`), not the user's.
- [ ] `prompt: null` or a 409 or a failed turn: the notice says why and offers
      **Rework now**, which repeats the request.
- [ ] A reloaded session draws a superseded patch as a settled record with the
      stale notice (from the `patch_superseded` event), never with Apply.
- [ ] Test: acceptance 6, and the reload shape.

## Task 4 · Documentation, real-UI check and close-out

- [ ] Drive acceptance 7 on the inspection harness (two sessions, one file).
- [ ] `USER_GUIDE.md` (patch card: what happens when the files changed) and
      `TROUBLESHOOTING.md` (the old raw message, `patch_superseded` in the
      log).
- [ ] Close-out per AGENTS.md *When a spec becomes Done*: Status, README row,
      this table and header, `Depends on:` references, What to build next,
      and the `CHANGELOG.md` Unreleased line.
