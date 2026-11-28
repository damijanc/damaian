# Spec 115 tasks

**Started:** not started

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
| 1 · The engine reports a stale patch | Not started | — |
| 2 · The shell answers `patch_stale` and starts the rework | Not started | — |
| 3 · The card shows the change and the rework | Not started | — |
| 4 · Documentation, real-UI check and close-out | Not started | — |

## Task 1 · The engine reports a stale patch (req 1, 2, 3, 6)

- [ ] `PatchEngine::apply` checks every selected file before writing any and
      collects all stale ones; with any stale, it writes nothing and returns a
      typed result (a new `ClientError::PatchStale` carrying a `StalePatch {
      patch_id, files: Vec<StaleFile { path, change_diff: Option<String>,
      changed_by: ChangedBy }> }`, or an equivalent the error's `code()` maps
      to `patch_stale`).
- [ ] Rebuild a file's base by undoing its hunks on `new_content`; accept it
      only when its sha256 equals `base_hash`. Diff base → current with the
      engine's existing diff helper.
- [ ] `ChangedBy`: the latest `file_modified` audit event for the path after
      the patch's `created_at_ms` (patch id, its session id and title, time),
      else `Outside`.
- [ ] Mark the patch `superseded` and append `patch_superseded { patch_id,
      task_id, paths }` to its session's log; recovery never reattaches a
      superseded patch, and commit preparation does not offer its files.
- [ ] Tests: acceptance 1–3, plus "a superseded patch is not reattached".
- [ ] Deterministic eval tier.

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
