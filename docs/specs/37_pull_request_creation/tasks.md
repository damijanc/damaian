# Spec 37 tasks

**Started:** 2026-12-03 (planned 2026-12-02)

Implementation plan for [`proposal.md`](proposal.md). The code survey, the
owner's decisions (D1–D4) and the design decisions (D5–D16) are in
[`context.md`](context.md).

## Global constraints

- One task, one session (AGENTS.md).
- **Security boundaries hold.** Push and PR creation are side effects that
  each need their own explicit, one-shot approval of the exact prepared
  record; neither gets *Allow always* or a session approval. Force push cannot
  be expressed. No token is read, stored, logged or audited: MCP tokens stay a
  Keychain reference or environment-variable name resolved by the existing
  `McpTokenResolver`, `gh` keeps its own sign-in, and Git uses the user's
  credential helper. Every displayed transport response and every audited
  field goes through `SecretScanner`.
- **Repository config only tightens.** `allow_remote_writes` is restrict-only
  from repository and profile scope; `pull_request_mcp_server` is user scope
  only. Each new key gets an explicit overlay classification; no wildcard.
- **The command policy is not widened.** The only command-policy change is
  Task 1's tightening of `gh`. The engine's own `git push` and `gh` commands
  run only from an approved record and never through command rules.
- **No real remote in tests.** Pushes go to a local bare repository, MCP to a
  mock server script, `gh` to a fake executable on `PATH`. Anything that
  touches github.com is `#[ignore]` with a doc comment saying how to run it.
  Agents never push the Damaian repository and never create a real PR; the
  Task 8 rehearsal is the owner's.
- **Order (file overlap).** Tasks run in number order. Tasks 1–5 edit no
  `chat/` module and neither `app.js` nor `style.css`, so they may run while
  spec 116 is in flight. Task 6 edits `app.js` and `style.css`: it waits until
  spec 116 Tasks 3 and 5 are done (or no other spec's task holds those files).
  Task 7 edits `chat/` and `app.js`: it waits for Task 6 and for spec 116
  Task 2, and never runs beside another spec's `chat/` task (the README's
  pairing rule).
- **Checks:** scoped checks per task, listed in each task. The workspace
  clippy and test suite stay with CI (AGENTS.md).
- **UI changes** are checked in the running app with
  `serves_the_ui_for_manual_inspection` on its own port
  (`DAMAIAN_UI_INSPECTION_PORT`, never 4765) and its own data directory,
  stopped by PID. Never write to the user's data directory.

| Task | State | Durable result |
|---|---|---|
| 1 · Capability, transport config and the `gh` tightening (req 15, 16; D7–D9) | Done 2026-12-03 | `allow_remote_writes` (default `true`) in `Config`, `ConfigOverlay`, `ProfileCapabilities`, the config printers and `rule_label`; restrict-only in the merge beside `allow_git_branches`, carried by profiles, `Some(false)` in ReadOnly, SafeLocal and OfflinePrivate. `pull_request_mcp_server: Option<String>` (id normalised by `normalize_mcp_server_id`): `Forbidden` in the merge for repository and profile scope and refused by `split_profile_keys` beside the other model/MCP keys; both classified `Capability` in `classify_overlay_fields!`. **For Task 3:** `Config::pull_request_mcp_server()` returns `PullRequestMcpServer::{NotConfigured, Configured(&McpServerConfig), Unknown(id)}`, with `.problem()` giving the user-facing message; the selector must treat `Unknown` as *no transport* with that message, never fall back to `gh`, and still check the server is enabled/active and offers both tools. `gh`: new `runs_program(command, "gh")` in `command_policy.rs` matches the program by base name, case-insensitively, in every command position (after `;`/`&&`/`\|`/`$(`, assignments, and launchers `env`/`sudo`/`xargs`/`bash -c` …), and feeds `network_keyword` (first, keyword `gh`) and `may_use_network`. Deviation: an absolute path such as `/opt/homebrew/bin/gh` also carries `OutsideRepository` after `Network`, as any absolute path does. Docs: `docs/CONFIGURATION.md` rows for both keys (required by `config_reference`), and the `local` network list in `docs/USER_GUIDE.md` now names `gh`. Tests: profile table gains a `remote` column; weakening cases for both keys; deny/grant, repository and profile refusal of `pull_request_mcp_server`, unknown-id report; `gh pr create`/`gh api`/`gh pr list` in the `command_access` table (blocked under `local`), as `Network` causes and refused session approval; `ghost`, `light`, `echo gh`, `git commit -m "gh support"` unaffected (unit test `runs_program_matches_the_program_name_in_command_position`). Checks: `cargo nextest run -p workspace-engine --lib --test permission_profiles --test session_approval --test config_reference --test command_rules_decide --test command_rule_equivalence --test repository_config_trust --test foundation`: 1231 passed (the FSEvents watcher test fails only inside the Seatbelt sandbox and passes outside it); `cargo clippy -p workspace-engine -p damaian-cli --all-targets --locked -- -D warnings` clean; `scripts/quality-gate.sh fmt node lint typos deny` ok (deny run outside the sandbox); `npm run specs:check -- --strict` passed. Workspace clippy and tests are left to CI. The CLI needed no change: it prints config through `Config::to_policy_text`. |
| 2 · Push: prepare, apply, recover (req 1, 5–7, 11, 17; D5, D6, D10, D11) | Done 2026-12-03 | New `delivery.rs` (re-exported from `lib.rs`; `WorkspaceEngine.delivery`). `ExternalWrite::{PushBranch, CreatePullRequest}` with `action()` (`git_push` / `pull_request_create`) and `approval_value()` (`"push"` / `"pull_request"`, for Task 5's routes); `PullRequestTransportKind::{Mcp{server}, Gh}`; `GitHubRepo` gained a hand-written `Serialize`/`Deserialize` (`{owner,name}`) whose read goes back through `parse_github_remote`. `DeliveryEngine::new(config, audit, scanner, session_store, command_runner, git, branch)` — it also holds `GitService` and `BranchEngine`. Records: `DeliveryRecord` under `<data_dir>/delivery/<id>.json`, states `prepared`/`applying`/`pushed`/`already_pushed`/`failed`; ids validated (no paths). `prepare_push(root, session, requested_base: Option<&str>) -> PushPreparation` (refusals are values with a stable `refusal_code`: `delivery_not_code_mode`, `delivery_remote_writes_off`, `push_detached_head`, `push_git_state`, `push_no_remote`, `push_unsupported_remote`, `push_head_is_base`, `push_head_is_default`, `push_remote_unreadable`, `push_diverged`, `push_invalid_base`, `push_invalid_remote`). The remote is `branch.<b>.remote`, else `origin`. That name is repository-controlled and becomes an argv element, so a name starting with `-` or failing Git's remote-name rule (`refs/remotes/<name>/x` must pass `check-ref-format`, which alone accepts `--force`) is refused as `push_invalid_remote` at preparation and again at apply, and both `push` and `ls-remote` put `--` before the remote (review fix, 2026-12-03); `already_pushed` saves a record (so Task 4 can name it) with `can_apply=false`. `resolve_base(root, head, remote) -> BaseResolution::{Resolved{base, evidence: Vec<BaseEvidence>}, Ask{candidates}}`; evidence `UserStated` / `BranchRecord{prepare_id,start_point}` / `RemoteDefault{remote}`; new `BranchEngine::created_branch_record(root, name)` (newest *applied* creation for that canonical root); a start point of `HEAD` means the branch the record's `info.current` names. `push(id, &ExternalWrite, approved_by, &CancelToken) -> Result<PushOutcome, DeliveryError>` re-checks policy, Git state, the local ref, the remote URL, the default branch and `ls-remote`, then brackets `git -C <root> push --porcelain [--set-upstream] -- <remote> refs/heads/<b>:refs/heads/<b>` with the `git_push` marker. `push_args()` is the only argv builder. `inspect_push(id) -> PushInspection` (`landed`/`not_landed`/`other_ref_state`, plus `check_failed` when the remote cannot be read — the outcome then stays unknown). `action_subject("git_push")` = "A push to the remote". Audit: `git_push_prepared`, `git_push_refused` (stage `prepare`/`apply`), `git_pushed`, `git_push_failed` — remote, repository, refs, OIDs, commit count, base; never subjects. **Deviations:** (1) `prepare_push` takes an optional user-stated base, which Task 4/6 pass through; (2) the protected-head refusal (§5.3) needs a transport, so it lands with Task 3/4, not here; (3) the engine's `git push`/`ls-remote` still pass through `CommandRunner`'s classification (`approved: true`), so a user command rule that blocks `git push` also blocks it here — that can only tighten; (4) `ls-remote` at preparation also goes through `CommandRunner` (timeout, `GIT_TERMINAL_PROMPT=0`). **Discovery for later tasks:** since Git 2.48 `git fetch` creates `refs/remotes/origin/HEAD` by itself (`remote.<name>.followRemoteHEAD`), so the remote-default evidence will usually exist; a fixture that needs it absent must not fetch. **Shared helper:** `crates/workspace-engine/tests/support/bare_remote.rs` (`BareRemote::new(name, origin_head)`, std-only so desktop-shell can `#[path]`-include it): `remote.origin.url` is `https://github.com/acme/widget.git`, rewritten to a local bare repository by a repository-local `url.<bare>.insteadOf`; `push_from_elsewhere` simulates another person's push. Tests: `tests/pull_request_delivery.rs` (15) — a remote named `--force`, `--receive-pack=…` or `-f` refused at preparation and a record rewritten to `--force` refused at apply, lands and sets upstream, applied twice, PR approval and a different push refused, remote moved between prepare and apply → `push_diverged`, diverged at preparation, already pushed, each refusal (Ask/Plan/Review, capability off, detached, merge, gitlab remote, head = default, head = named base, `--force` as a base), base `Ask` without evidence and when record and `origin/HEAD` disagree, `origin/HEAD` alone, record alone, both agreeing, dangling `git_push` marker → `UnknownExternalOutcome` with `resume_allowed` false and inspection `not_landed` → `landed` → `other_ref_state` without pushing, `GitHubRepo` round trip; unit tests in `delivery.rs` for the exhaustive no-force pattern, the argv (options always end with `--` before the remote, including for `--force`/`--receive-pack=…` remotes), approval values and record validation. Checks: `cargo nextest run -p workspace-engine --test pull_request_delivery --test branch_delivery --test crash_recovery --test commit_preparation`: 141 passed; `--lib` delivery/recovery/git_service: 24 passed; `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings` clean; `scripts/quality-gate.sh fmt node lint typos` ok, `cargo deny check` ok (outside the sandbox, which cannot lock the advisory DB); `npm run specs:check -- --strict` passed. Workspace clippy and tests are left to CI. |
| 3 · PR transports: MCP and `gh` (req 9, 10; D1, D8, D12, D14) | Done 2026-12-04 | `delivery.rs` became `delivery/mod.rs`, with the transports in `delivery/transport.rs` (re-exported from `lib.rs`). `trait PullRequestTransport { kind(), find(repo, head, base) -> Vec<ReportedPullRequest>, create(repo, &PullRequestPayload{title,body,head,base,draft}) -> ReportedPullRequest, head_protected(repo, branch) -> Option<bool> }` (methods take `&mut self`; errors are `PullRequestTransportError { message }`, redacted and bounded to 600 chars, never retried). `ReportedPullRequest { reported_by: PullRequestTransportKind, number, url (redacted display text), link, state (lower-cased, `None` past 32 chars), draft }` serialises camelCase; `link` is set only by `pull_request_link(repo, url, number)`: exactly `https://github.com/<owner>/<repo>/pull/<n>` for the recorded repo (owner/name case-insensitive, canonical `n`, equal to the reported number). `DeliveryEngine::select_pull_request_transport(TransportContext{root, session_id, task_id, tokens, cancel}) -> TransportSelection::{Selected{transport, reason}, NoTransport{guidance}}` implements D8: `Unknown` id → its `problem()`; `Configured` → MCP if `mcp_enabled`, the server is in `active_mcp_servers()` (enabled + allowlist), both tools enabled (`mcp_tool_settings`), it connects and `tools/list` offers both — otherwise `NoTransport`, **never `gh`**; `NotConfigured` → `gh auth status --hostname=github.com` (0 → `gh`, 127 → not installed, else signed out). `open_pull_request_transport(&kind, context)` reopens a record's transport, re-checking it; a vanished server is an error, not a fallback (for Task 4's apply and inspection). MCP: `McpClient::connect` with `ProcessRegistry`, the `mcp_*_timeout_ms` settings, and the token from `context.tokens(auth_token_env)` for HTTP servers (unresolvable → guidance); `create_pull_request` gets `owner, repo, title, body, head, base, draft`, `list_pull_requests` gets `owner, repo, state: all, head: <owner>:<branch>, base`; `head_protected` is `None`. `gh`: argv built by `gh_create_args`/`gh_list_args` with values attached by `=` (a title starting with `-` stays a value), run through `CommandRunner::run_at_with_input` (approved, `approved_by: delivery`, `GH_PROMPT_DISABLED=1`, `GH_NO_UPDATE_NOTIFIER=1`, `GH_SPINNER_DISABLED=1`, `NO_COLOR=1`), the body on stdin via `--body-file=-` so it is in no command line or audit event; `create` reads the URL from the last stdout line (state/draft `None`: `gh` does not print them); `head_protected` from `gh api repos/<o>/<r>/branches/<b>` (`protected`; `HTTP 404` → `Some(false)`; other failures → `None`), `#`/`%` percent-encoded. Proposal §7 records Q2: GitHub's MCP server's `list_pull_requests` filters are enough; `create_pull_request` returns `{id, url}` (number from the URL); no tool reports single-branch protection. **Deviations:** (1) `delivery/` folder instead of a sibling file; (2) new `CommandRunner::run_at_with_input` (`run_at_with_env` delegates with `None`, so other callers are unchanged) because the runner had no stdin; (3) `McpTokenResolver::resolve` is `pub(super)` inside `chat/`, which this task must not edit, so the selector takes a plain `&dyn Fn(&str) -> Option<String>` (`McpTokenLookup`); Task 5 passes the shell's Keychain resolver; (4) the fake `gh` is named with `DeliveryEngine::with_gh_program`, not put on `PATH`: `CommandRunner`'s login shell reads the user's profile, which here puts Homebrew's real `gh` first, so a `PATH` fake would run the real one. **For Task 4:** select at preparation and store `transport.kind()` in `CreatePullRequest`; reopen with `open_pull_request_transport` at apply and inspection; run `find` before preparing and in inspection; call `head_protected` for the §5.3 protected-head refusal (deferred from Task 2) — `None` means unknown, never a refusal; audit only identities, never the payload body. **For Task 5:** `TransportSelection`'s `reason`/`guidance` are the delivery-status "transport and why". Tests: `tests/pull_request_delivery.rs` +11 (MCP chosen over a signed-in `gh`; `gh` when unset; six MCP preconditions each select nothing and never ask `gh`; signed-out and missing `gh`; recorded transport reopened, never swapped; MCP and `gh` payloads as sent, body on stdin and not in the audit; draft flag; hostile response redacted, foreign/mismatched URLs not linked; one failed call, no retry, for each transport; `gh` protection true/false/404/unknown; an HTTP server's token resolved but in no guidance or audit, unresolvable token → guidance); unit tests in `transport.rs` (link rule, argv, branch encoding, response parsing). Checks: `cargo nextest run -p workspace-engine --test pull_request_delivery --test commit_preparation --test branch_delivery`: 111 passed; `--lib` delivery/command_runner/transport: 21 passed; `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings` clean; `scripts/quality-gate.sh fmt node lint typos` ok, `cargo deny check` ok (outside the sandbox, which cannot lock the advisory DB); `npm run specs:check -- --strict` passed. Workspace clippy and tests are left to CI. |
| 4 · PR draft, creation and recovery (req 1–3, 11–14, 17; D4, D11, D13) | Done 2026-12-04 | New `delivery/pull_request.rs` (types re-exported from `lib.rs`). `RemoteAccess { tokens: McpTokenLookup, cancel }` carries what a transport needs. `prepare_pull_request(root, session, push_id, &PullRequestInputs{base, title, summary, issues, draft}, model: Option<&mut dyn ModelAdapter>, access) -> PullRequestPreparation` with `status` `prepared` / `existing` (open PRs in `existing`, no record) / `needs_base` (`base` holds the `Ask`) / `refused` (`refusal_code`). Order: policy → the push record must be `pushed` or `already_pushed`, for the same repository, with `ls-remote` still at its OID (`pull_request_push_missing`, `_push_mismatch`, `_push_not_finished`, `_remote_moved`, `_remote_unreadable`) → base: the user's, else the push record's `Resolved`, else `resolve_base` again (`_invalid_base`, `_head_is_base`, `_unknown_base` when neither `refs/remotes/<remote>/<base>` nor `refs/heads/<base>` exists) → D8 selection (`_no_transport` with the guidance as message and `transport_reason`) → `head_protected(head) == Some(true)` refuses (`_head_protected`); `head_protected(base)` fills `base_protected` (shown, never a refusal) → `find`; failure refuses (`_search_failed`), an `open` one returns `existing`, the numbers of all found go into the record's `known_pull_requests` so recovery never adopts an older closed PR. **Protected head for the push (§5.3, deferred from Task 2):** new `prepare_push_checked(root, session, base, access)` = `prepare_push` plus the selected transport's `head_protected`; `Some(true)` marks the record `refused` and returns `push_head_protected`; no transport or `None` is unknown, never a refusal. Task 5's push-preparation route should call this one. Draft (`PullRequestDraft`): fixed sections Summary / Changes by area (`git diff --numstat <base_ref>...<head_oid>` grouped by top-level directory, renames to the new path) / Validation / Known limitations (omitted when empty) / Issues (verbatim, omitted when empty); `summary_source` `model` (one `stream_response` call over redacted commit messages and the area stat; title = first line, summary = rest), `caller` (the tool's title/summary, no call) or `fallback` (no model or unusable reply: oldest commit subject + commit list, `summary_note` says why). The engine takes the adapter; `DAMAIAN_MOCK_MODEL_RESPONSE` applies where the shell builds it (`chat_model_adapter`). Validation from new `commit::session_verification_report(store, session, root, files, plan)` (the reduction `CommitEngine::verification` now calls too; `hash_current` removed): `Passed: <label> — ran and exited zero.`, `Failed: <label> — <reason>.`, `Not run: <label> — <reason_label>.` (also deferred and deferred-to-completion checks), `Stale: <label> — ran before later changes; its result does not cover what is in this pull request.`, a due-verification line, else `NO_CHECKS_RUN`. The plan is the newest task's that has one (delivery's synthetic tasks never do). Secret scan of title and body as composed → `secret_findings` (categories) and `secrets_require_override`. `create_pull_request(&PullRequestRequest{prepare_id, approved, title, body, draft, allow_secrets, approved_by}, access) -> Result<PullRequestOutcome, DeliveryError>`: record and approval must both be `CreatePullRequest` with equal transport, repository, base, head and head OID (`pull_request_approval_mismatch`); only `prepared` applies (`_not_prepared`); policy; the push re-checked; non-empty title (`_empty_title`); a secret in title or body without `allow_secrets` → `_secrets_require_override`, with it → `pull_request_secret_override` audited (categories, count); the recorded transport reopened with `open_pull_request_transport` (failure → `_transport_unavailable`, never another transport) and searched again (an open PR → record `existing`, `_exists`; failure → `_search_failed`); then the `pull_request_create` marker, record `applying` with the write rewritten to the sent title, draft flag and the **sent body's** SHA-256 and size, one `create`, record `created` with `pull_request` (the transport's report) or `failed` (no retry). `inspect_pull_request(id, access) -> PullRequestInspection{state, outcome, found, message}`: never creates; refuses a never-sent `prepared` record; searches the recorded transport, ignoring `known_pull_requests`: one → `adopted` (record `created`), none → `none_found` (record `not_created`, so the old approval is dead and a retry is a new preparation), several → `several` (unchanged), search error → `search_failed` (unchanged, message with a manual `gh pr list …` check). `action_subject("pull_request_create")` = "A pull request creation". Audit: `pull_request_prepared`, `pull_request_refused` (stage `prepare`/`apply`), `pull_request_secret_override`, `pull_request_created` (number, reported URL, whether linked), `pull_request_create_failed`, `pull_request_search` (stage `prepare`/`apply`/`inspect`, transport, count, outcome) — title, sizes, SHA-256 and identities, never the body. **Deviations:** (1) the approval binds the body by the engine computing the SHA-256 of the text it is handed and writing it into the record before the marker, rather than requiring the caller to send a matching `bodySha256`: the request's `title`/`body`/`draft` are what is sent, and `approved`'s fixed fields must match; (2) the apply searches once more before creating (an open PR that appeared meanwhile is shown, not duplicated); (3) a stale result is worded "ran before later changes" rather than §5.6's "passed before later changes", because `stale` holds failed runs too and the section must match the record exactly; (4) `known_pull_requests` (not in the proposal) keeps an older closed PR for the same head and base from being adopted; (5) the protected-head push check is the separate `prepare_push_checked`, so `prepare_push` and its tests are unchanged. **For Task 5:** routes call `prepare_push_checked`, `prepare_pull_request` (adapter from `chat_model_adapter`, `None` when no key), `create_pull_request` (approval value `"pull_request"`; the request carries the edited title/body/draft and the override flag), `inspect_push`/`inspect_pull_request` for recovery; `PullRequestPreparation.status` is the dialog's branch; the shell's `describe` for `pull_request_create` should load the record (`depends_on`, `pull_request`, state). Tests: `tests/pull_request_delivery.rs` +16 (prepared → created with the edited body on stdin, its SHA in the record, body never audited, applied once; push and PR approvals not interchangeable either way, nor a different base; refused before the push, for a missing push, and after the remote moved; already-pushed branch; open PR returned, closed one remembered, one opened before the apply refused; base asked and stated, head = base; validation passed/failed/declined/stale exactly and the unverified step under known limitations; model, unusable reply and caller summaries; secret blocks until an audited override; Ask/Plan/Review and the capability refuse; protected head refused for push and PR, unknown not; no transport keeps the push; MCP used end to end, `gh` never; a failed create not retried; dangling marker → `unknown_external_outcome`, inspection `search_failed` / `several` / `adopted` beside a known #3; `none_found` kills the old approval and a fresh preparation creates); unit tests in `pull_request.rs` (areas and renames, validation lines, model reply parsing, fallback, section order). Checks: `cargo nextest run -p workspace-engine --test pull_request_delivery --test commit_preparation --test crash_recovery`: 128 passed; `--lib` delivery/recovery/commit/transport: 27 passed; `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings` clean; `scripts/quality-gate.sh fmt node lint typos` ok, `cargo deny check` ok (outside the sandbox, which cannot lock the advisory DB); `npm run specs:check -- --strict` passed. Workspace clippy and tests are left to CI. |
| 5 · Shell routes and recovery inspection (req 1–3, 11) | Done 2026-12-04 | New `crates/desktop-shell/src/delivery_api.rs`, registered in `routes.rs` as UI routes (not session work, like the commit and branch routes). `GET /api/delivery-status?repo&session` → the engine's new `DeliveryEngine::delivery_status(root, session, access) -> DeliveryStatus` (`delivery/status.rs`, camelCase: `branch`, `headOid`, `remote`, `repository`, `base` (the `BaseResolution`), `aheadOfBase` (local `rev-list --count` against `refs/remotes/<remote>/<base>`, else `refs/heads/<base>`; `null` when the base is asked for), `transport`, `transportReason` (the selection's reason, or with no transport its guidance), `existing` (open PRs from the duplicate search, run only with a resolved base and a transport), `searchError`, `canStart`, `unavailableCode`/`unavailable`). It is a read: no record, no audit event of its own. `canStart` is false for the policy refusals (`delivery_not_code_mode`, `delivery_remote_writes_off`), the head refusals (`push_detached_head`, `push_git_state`, `push_no_remote`, `push_unsupported_remote`, `push_head_is_base`, `push_head_is_default`, `push_no_commits`), `pull_request_exists` (an open PR; `existing[0]` is it) and `delivery_nothing_ahead`; a missing transport does **not** stop it (the push still works). `POST /api/push-preparation` (`repo`, `session_id`, optional `base`) → `prepare_push_checked`; 200 when `canApply` or `alreadyPushed` (that record is what the PR names), else 409 `{error, code: <refusalCode>, message, preparation}`. `POST /api/push` (`approval=push`, `repo`, `session_id`, `prepare_id`, `write` = the preparation's `write` JSON) → `push`. `POST /api/pull-request-preparation` (`repo`, `session_id`, `push_id`, optional `base`, `title`, `summary`, `issues`, `draft=true`, plus the chat's model options) → `prepare_pull_request`; the adapter comes from `chat_model_adapter` (`None` without a key) and is built only when neither `title` nor `summary` is sent (the engine makes no call then, so no key lookup); `status` `prepared`/`existing`/`needs_base` are 200, `refused` is 409 with the preparation. `POST /api/pull-request` (`approval=pull_request`, `repo`, `session_id`, `prepare_id`, `write`, `title`, `body`, `draft=true`, `allow_secrets=true`) → `create_pull_request` with `approved_by: desktop_user`. Both applies: a missing or other approval value is 400 `approval_required` before anything is read (so `push` never reaches the PR route and `pull_request` never the push route); an unreadable `write` is 400 `delivery_write_invalid`; a record of another folder or session is 400 `delivery_repository_mismatch`/`delivery_session_mismatch` (also checked for the PR preparation's `push_id`); an engine refusal is 409 with its code (e.g. `push_approval_mismatch` when a PR record is sent to `/api/push`, `pull_request_approval_mismatch` for the reverse); an apply that ran and failed is 502 `push_failed`/`pull_request_failed` with the redacted reason. The MCP token lookup is the shell's `resolve_mcp_token` (Keychain reference or environment variable). **Recovery** (`recovery.rs`): `describe` loads the delivery record for a dangling `git_push` or `pull_request_create` marker and the card entry gains `delivery: {action, prepareId, repositoryRoot, repository, state, write (title redacted), base, dependsOn, pullRequest, failure, inspectDecision}` (`null` otherwise); the remote is not read during the sweep. `/api/recovery-decision` gains `inspect_push` and `inspect_pull_request`: the action and record come from the re-classified task (a decision for the other action is an error), they call `inspect_push`/`inspect_pull_request` and answer `{sessionId, taskId, decision, inspection}` (the engine's `PushInspection`/`PullRequestInspection`). An inspection does **not** settle the task; the card settles it afterwards with `mark_failed` or `abandon` (spec 17 has no "complete" decision). **Deviations:** (1) the status read is a new engine method (`delivery/status.rs`, re-exported as `DeliveryStatus`) rather than shell code, because it needs the delivery module's private remote/base helpers; `RemoteAccess::context` became `pub(super)` for it; (2) the shell's `gh` is `engine.delivery` as built, except under `cfg(test)`, where `delivery_engine(engine, root)` names a per-repository fake (`set_test_gh_program`) and otherwise a path that does not exist, so no shell test can run the real `gh`; (3) a failed apply is 502, not 500. **For Task 6:** status → `canStart`, `existing[0]` (*Open PR #N*, link only from `link`), `transport`/`transportReason`, `base` (Ask → picker from `candidates`; `Resolved` → pre-select with `evidence`), `aheadOfBase`; push card from the push preparation's `write` (remote, refs, `commits`, `setUpstream`), `alreadyPushed` skips the push step; send `write` back unchanged with `approval=push`; then the PR preparation with `push_id` and the chosen `base` (it may return `needs_base` or `existing`); the editor shows `draft.title`/`draft.body`/`summaryNote`/`secretFindings`, and `secretsRequireOverride` gates `allow_secrets`; send the preparation's `write` unchanged plus the edited `title`/`body`/`draft`; result `pullRequest` (`number`, `link`, `reportedBy`). Recovery card: branch on `delivery.action`, offer `delivery.inspectDecision`, then `mark_failed`/`abandon`. Shared test helpers: `delivery_route_tests::{write_fake_gh, gh_answers, gh_calls, bare_remote}` and `crate::set_test_gh_program`. Tests: `delivery_route_tests.rs` (5): each apply refuses every other approval value (400) and nothing runs, then applies once (second push 409 `push_not_prepared`); a PR record sent to `/api/push` and the push record's write sent to `/api/pull-request` are 409 mismatches with nothing sent; the edited body is what `gh pr create` received on stdin; refusals carry code, message and preparation (head is the default branch, Ask mode, PR before its push finished), another session's record is refused; status reports base, ahead count, transport, an open PR and the signed-out guidance; with an HTTP MCP server and an environment-variable token, no response of the four routes and no audit line contains the token. `recovery.rs` (+2): an interrupted push is described with its record, `inspect_pull_request` is refused for it, `inspect_push` reports `not_landed` without pushing and the task stays open; an interrupted PR creation (record `applying`) is described and its inspection adopts the one PR the fake `gh` lists (record `created`). Checks: `cargo nextest run -p desktop-shell --locked`: 413 passed (outside the sandbox: Unix sockets); `cargo nextest run -p workspace-engine --test pull_request_delivery`: 43 passed; `cargo clippy -p desktop-shell -p workspace-engine --all-targets --locked -- -D warnings` clean; `scripts/quality-gate.sh fmt node lint typos deny` ok; `npm run specs:check -- --strict` passed. Workspace clippy and tests are left to CI. |
| 6 · *Create PR* in the desktop app (req 2–4, 12) | Done 2026-12-04 | `app.js`: `repoActionProviders` lists `createPrAction`, which reads a new `repoBarDeliveryStatus` filled by `refreshRepoBarDelivery` (`/api/delivery-status`, fetched beside the bar's git/commit reads, dropped when the repository or session changed). No status → no action; an open PR → *Open PR #N* (open only from `link`); `canStart` → *Create PR…*. `showCreatePrDialog` is one full-panel dialog with four visible steps: Target (base select from `Ask` candidates, or a pre-filled resolved base and its evidence, plus issues and draft), Push (remote/refs/commits from the push preparation; only *Push*, sending `approval=push` and `JSON.stringify(pushWrite)`), Pull request (editable title/body/issues with draft, the draft's changes-by-area list, the summary note, secret findings and override, and a publication card with only *Create pull request*, sending `approval=pull_request`, the edited title/body/draft, `allow_secrets` only from the checkbox, and `JSON.stringify(prPreparation.write)`), and Result (reported number, link only from `link`, transport). `alreadyPushed` skips the push; `existing`, `needs_base` and `refused` branch the dialog; no transport keeps the push and shows the guidance. `createRecoveryCard`/`createRecoveryDetail` show the delivery record and offer *Check whether it landed* / *Check whether the pull request exists* through a new `inspectRecovery` that does not remove the card, so `mark_failed`/`abandon` still settle it; the inspection message and any found PRs are rendered. Settings gains `#delivery-transport` (`refreshDeliveryTransportNote`) naming the transport beside the effective policy, whose `allow_remote_writes` row Task 1 already prints. `style.css` gains the panel/card styles, and the grouped override rules gain `[hidden] { display: none }`. `docs/ui-style-guide.html` gains a Pull request delivery section with the push card, publication card and unknown-PR recovery card. `tests.rs` gains four static tests (action source; approval separation with no force/*Allow always*/session; recovery inspection without settling; settings note) and an ignored-harness seed: `delivery_harness_repositories` builds two local bare-remote repos with fake `gh`; one has no `origin/HEAD` (asks for the base) and the other holds an `applying` PR record with a dangling `pull_request_create` marker and a fake `gh` that lists the PR for adoption. **Live check** (browse-driven Chrome, harness on 4898 with its own data dir, stopped by PID): *Create PR…* appeared from `canStart`; the dialog asked for the base (`main`); *Review push…* showed remote, refs and the one commit; *Push* completed and the payload editor appeared with the fallback draft note; the hand-edited body was exactly what the fake `gh pr create` received on stdin (verified in `call-13.stdin`); *Create pull request* returned #42 with a link and "Reported by GitHub CLI (gh)". After writing the fake `gh` list, the bar read *Open PR #42*. The second repo's recovery card offered *Check whether the pull request exists*; the inspection found #42, adopted it (record `created`) and left the card open. Settings showed `allow_remote_writes=true` and the gh transport note. **Deviations/discoveries:** (1) issues sit in the payload editor, but changing them requires *Recompose draft*, which warns that it replaces the title/body, because the engine embeds issues in the body; silently rewriting the editable body would desynchronise it. (2) *Open PR #N* needs a resolved base: `/api/delivery-status` only searches with evidence or a stated base, so the live check set `origin/HEAD` after creation to exercise it. An ambiguous-base repo keeps offering *Create PR…* until the base is known again; the dialog still finds the open PR during the push preparation and refuses a duplicate. (3) A pre-existing `.commit-secret-override` bug — author `display:flex` outranked `[hidden]`, leaving an empty override visible — was fixed in the grouped rule because the new override needed it too. (4) The dialog summary and target note now follow the selected base. Checks: `node --check`, `npm run lint:web`, `scripts/quality-gate.sh fmt node lint typos deny` all pass; `cargo clippy -p desktop-shell --all-targets --locked -- -D warnings` clean; `cargo nextest run -p desktop-shell --locked`: 417 passed, 28 skipped. No token, real `gh` or github.com in any test or the live check. Workspace clippy and tests are left to CI. |
| 7 · The model's `propose_pull_request` tool (req 4; D3, D15) | Done 2026-12-06 | `ToolAction::ProposePullRequest(PullRequestProposalInput)` (`chat/tools.rs`): `title` (one line, ≤256), `summary` (≤16 000), optional `base` (≤255), `issues` (≤2 000), `draft` (default `true`); decoded in `tool_decoding.rs`, `ShapesTurn`, marker side-effecting. Offered only where `mode_permits` (Code, beside `FetchUrl`) and `profile_permits` (new `ProfileLimit::RemoteWrites`, `allow_remote_writes=false`) both allow it; the mode/profile matrix test has its row. New `chat/pull_request.rs`: `handle_propose_pull_request` redacts all four texts, runs `DeliveryEngine::prepare_push_checked` and, when the remote already has the commit, `prepare_pull_request` (`existing` answers the model with the open PRs; `prepared`/`needs_base` go on the card). A refusal is a tool error ending "Nothing was pushed or published." with its reason and code. Otherwise it saves `AgentPullRequestProposal` under `data/chat/pull_request_proposals/`, audits `pull_request_proposed`, and ends the turn on approval kind `pull_request`; `PendingDecisionKind::PullRequest` ("Review the pull request") in `task_control.rs`, reattach via `ReattachedApproval::PullRequest` (boxed) in `recovery.rs`. D15: the turn is never resumed. `settle_pull_request_proposal` (route `POST /api/pull-request-proposal-settled`, session work) takes `outcome=closed` (task Cancelled) or `outcome=created` + `pull_request_id`, checked against the delivery record (a `CreatePullRequest` in state `created` with a reported PR, same session and repository; then the completion gate settles the task), refuses a card the task is not waiting on, and appends a `pull_request_outcome` status row for the next turn. `app.js`: `createPullRequestProposalCard` opens Task 6's `showCreatePrDialog` with the proposal (title, summary, base, issues, draft pre-filled) at the push step; it sends no approval itself. Tests: `workspace-engine/tests/pull_request_proposal.rs` (absent in Ask/Plan/Review and with the capability off; a call prepares but pushes and publishes nothing, waits on `pull_request`, redacts a seeded key; a claimed unknown PR is refused, close settles once; no remote → tool error the model sees); shell `settling_a_pull_request_card_needs_an_outcome_and_a_pending_card`, `the_pull_request_card_opens_the_dialog_and_approves_nothing_itself`, and the pending-kind table row; eval scenario `pull_request_proposal_stops_on_card` (new fixture `pull-request` with `[github_remote]`, new asserts `pull_request_proposed` and `remote_branches`). **Deviations:** (1) the dialog prepares the push again itself, so the tool's own push preparation is left as an unapplied record; (2) the settle route is new, because spec 113's decision routes approve a prepared action and this card has none; (3) the tool description is short, because the longer one pushed `bounded_worker_default_message_limit` over its token window (`task_compaction_cannot_fit`); (4) `command_executed` cannot measure "no push" in the eval, because the preparation's own `git ls-remote` counts, so the bare origin's branches do. Files outside `chat/` touched only for the new kind: `mode.rs` (gate), `session.rs` (message kind), `recovery.rs`, `task_control.rs`, `workspace_engine.rs` (gives the orchestrator the `DeliveryEngine`); `context_review.rs`, `verify.rs`, `fallback_budget.rs` only add `pull_request_proposal: None` to `ChatTurnResult`. Tests and eval point `gh` at a nonexistent path. `session::message_kind` gains a ninth status-row kind, `pull_request_outcome`, so spec 116's `STATUS_ROW_KINDS` test now lists nine. Clippy flagged `ReattachedApproval`'s size, so the `PullRequest` variant boxes its proposal. **Local checks (2026-12-06):** `cargo clippy -p workspace-engine -p desktop-shell -p eval-harness --all-targets --locked -- -D warnings` clean; `cargo nextest run -p workspace-engine --lib` 871 passed (6 skipped); `--test pull_request_proposal --test pull_request_delivery --test clarification` 92 passed; `cargo nextest run -p desktop-shell --locked` 419 passed, 28 skipped (outside the sandbox, for the worker tests' Unix sockets); deterministic eval tier 67 pass, 0 fail; `scripts/quality-gate.sh fmt node lint typos deny` ok (deny outside the sandbox); `npm run specs:check` passed. The workspace clippy and nextest are left to CI. The card has not been checked in the running app; Task 8's rehearsal covers it. |
| 8 · Documentation, rehearsal and close-out (req 18) | In progress 2026-12-06 — waiting on the owner | **Landed (agent, 2026-12-06):** `docs/USER_GUIDE.md` gains **Pull Requests** (after Branches, in Contents): the four dialog steps, why push and publication are separate approvals, the model's card (approves nothing; *Close without a pull request* ends the task), setting up a GitHub MCP server (`pull_request_mcp_server`) or `gh`, no silent fallback from a named server, github.com same-repository only, why the base is asked for, why force push is refused, what the body's sections claim and do not claim, the secret override, Code mode and `allow_remote_writes`, the model-typed `gh` as a network command, and recovery; the repo bar's contextual action and the Safety Model mention it. `docs/TROUBLESHOOTING.md` gains **A push or pull request was refused, or its outcome is unknown** (refusal codes, a non-fast-forward, a push that needs credentials under `GIT_TERMINAL_PROMPT=0`, resolving an unknown push or creation by hand with `ls-remote` and `gh pr list`, the duplicate search's `several`, the record states, the audit events with `jq`), two data-directory rows (`delivery/<prepare-id>.json`, `chat/pull_request_proposals/`) and a symptom-index row. `SECURITY.md` gains **Remote Writes: Push and Pull Requests** and a bullet under Data That Leaves Your Machine. Proposal §7 gains **Task 8: what the code answers** (the MCP search is usable per the published schema, not yet a running server; no MCP protection report; `gh` is found through `CommandRunner`'s `-lc` shell with spec 69's interactive `PATH`, and only the exit status decides; when the base question can fire) and **Owner's rehearsal checklist** (prerequisites; G: one PR through `gh` with an edited body and the secret block; G5: observe signed-out `gh` with an empty `GH_CONFIG_DIR`; I: an interrupted creation by force-quit, resolved by *Check whether the pull request exists*; M: one PR through a GitHub MCP server, `Open PR #N` from its search, and no `gh` fallback with `list_pull_requests` off; C: the model-started card; cleanup; what to record), with an empty **Rehearsal results**. Placement: in USER_GUIDE and TROUBLESHOOTING the sections sit by topic (beside Branches and the branch troubleshooting section); in SECURITY.md this section follows spec 52's. **Not done:** the base-question count (rehearsal); `docs/PLAN/OBSERVATIONS.md` could not be written from the agent's sandbox, so Q1 (model-typed force push) is not recorded there yet (the row was handed to the owner). **Checked 2026-12-07 (agent, local and read-only):** G5 with `gh` 2.106.0 exits 1, "You are not logged into any GitHub hosts…", which Damaian reads as signed out; `gh` is the Homebrew one and the login shell finds it; the app's audit log has no push or pull-request event, so the rehearsal has not run. Recorded in proposal §7 *Rehearsal results*. **Left for the owner:** (1) run the rehearsal checklist in proposal §7 and fill in Rehearsal results, including how often the base question fired and whether the MCP server's search was enough; (2) done: Q1 is OBSERVATIONS row 116 (2026-12-06); (3) close-out after that: Status, the README row, What to build next, the CHANGELOG `Unreleased` line, every `Depends on:` naming this spec, `npm run specs:check -- --strict`. **Checks (2026-12-06):** `scripts/quality-gate.sh fmt node lint typos deny`: fmt, node, lint and typos ok; deny ok when rerun outside the sandbox, which cannot lock the advisory database; `npm run specs:check -- --strict` passed. Docs only, so no Rust check was needed; the workspace clippy and test suite are left to CI. |

## Task 1 · Capability, transport config and the `gh` tightening (req 15, 16; D7–D9)

- [x] `allow_remote_writes: bool` in config, `ConfigOverlay` and
      `ProfileCapabilities`; default `true`. Restrict-only from repository
      and profile scope, classified explicitly like `allow_git_branches`.
- [x] Built-in profiles: `Some(false)` in ReadOnly, SafeLocal and
      OfflinePrivate, each with a comment citing this spec.
- [x] `pull_request_mcp_server: Option<String>` in user config; classified
      Forbidden from repository config and refused from profiles, beside the
      other MCP server fields. Unknown server ids are reported, not ignored.
- [x] `gh` in `network_keyword` and `may_use_network` (`command_policy.rs`),
      so a model-typed `gh …` is `ApprovalCause::Network`. Match the program
      name, not a substring (`ghost` is not `gh`).
- [x] Tests: the profile values; a repository overlay cannot turn
      `allow_remote_writes` on or set `pull_request_mcp_server`; `gh pr
      create`, `gh api …` and `gh pr list` classify as `Network`, are
      excluded under `CommandAccess::Local` and refuse a session approval;
      `ghost` and `light` are unaffected.

Files: `crates/workspace-engine/src/{config.rs,profile.rs,command_policy.rs}`
and their tests; the CLI's config printing if it lists capabilities.
Checks: `cargo clippy -p workspace-engine -p damaian-cli --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --lib` plus the profile and
command-policy integration tests.

## Task 2 · Push: prepare, apply, recover (req 1, 5–7, 11, 17; D5, D6, D10, D11)

- [x] New `delivery` module with `ExternalWrite` (proposal §5.1) and a
      `DeliveryEngine` holding the audit log, scanner, session store and
      command runner.
- [x] `prepare_push(root, session)`: refuses outside Code mode, with
      `allow_remote_writes` off, on a detached `HEAD`, during a merge or
      rebase (spec 36's `in_progress_operation`), when the remote is not a
      github.com remote, when the head equals the base candidate or
      `origin/HEAD`'s branch, and when `git ls-remote` shows remote commits
      the local branch lacks (diverged, with what to do). Reports
      `already_pushed` when the remote already has the local OID. Otherwise
      saves a `PushBranch` record with the commits ahead of the base.
- [x] Base resolution (D6) as its own function returning `Resolved { base,
      evidence }` or `Ask { candidates }`: newest spec 36 `BranchRecord` that
      created this branch (new lookup by name in `branch.rs`), then
      `git symbolic-ref refs/remotes/origin/HEAD`. Never
      `default_branch_rev`.
- [x] `push(record, approval)`: re-checks the preparation's preconditions,
      brackets `git -C <root> push --porcelain <remote>
      refs/heads/<b>:refs/heads/<b>` (`--set-upstream` when none) with
      `start_action(task, "git_push", id, true)` / `finish_action`, through
      `CommandRunner` with a timeout and `GIT_TERMINAL_PROMPT=0`. A rejected
      non-fast-forward reports the diverged explanation.
- [x] `inspect_push(id)`: `git ls-remote` vs the recorded OID →
      `landed` / `not_landed` / `other_ref_state`. `action_subject` arm for
      `git_push`.
- [x] Audit `git_push_prepared`, `git_push_refused`, `git_pushed`,
      `git_push_failed`, with remote, refs and OIDs.
- [x] A shared test helper for a temporary repository with a local bare
      `origin` (with and without `origin/HEAD`), reused by Tasks 4 and 5.
- [x] Tests: each refusal; base `Ask` with `origin/HEAD` unset and no record,
      and when record and `origin/HEAD` disagree; a push lands and sets
      upstream; a remote that moved between prepare and apply is reported as
      diverged; no built argv contains `--force`, `--force-with-lease`, `-f`
      or a `+` refspec; a dangling `git_push` marker becomes
      `unknown_external_outcome` and inspection reports `landed` /
      `not_landed` without pushing; an applied record cannot be applied
      twice; the record type has no force field (compile-level by
      construction, asserted by a doc comment test or a `match`).

Files: `crates/workspace-engine/src/{delivery.rs or delivery/,branch.rs,recovery.rs,lib.rs}`,
`crates/workspace-engine/tests/pull_request_delivery.rs` (new).
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test pull_request_delivery --test branch_delivery --test crash_recovery`.

## Task 3 · PR transports: MCP and `gh` (req 9, 10; D1, D8, D12, D14)

- [x] `PullRequestTransport` with `find(repo, head, base)`,
      `create(repo, payload)` and `head_protected(repo, branch) ->
      Option<bool>`, and a selector implementing D8 (MCP when
      `pull_request_mcp_server` is set and both tools are enabled; else `gh`
      when found on the shell path and `gh auth status` succeeds; else
      `NoTransport` with guidance).
- [x] MCP: connect with `McpClient` and the existing token resolver; call
      `create_pull_request` (`owner`, `repo`, `title`, `body`, `head`, `base`,
      `draft`) and `list_pull_requests` (`state: all`, `head: owner:branch`,
      `base`). Read GitHub's MCP server's published tool schemas and record in
      proposal §7 whether the search filters are enough (context Q2) and
      whether any tool reports protection.
- [x] `gh`: argv only, through `CommandRunner`, `GH_PROMPT_DISABLED=1`, body
      on stdin (`--body-file -`); `gh pr list … --json
      number,url,state,isDraft`; protection from `gh api
      repos/<o>/<r>/branches/<b>` (`protected`; 404 means a new branch).
- [x] The result type records `reported_by` (transport), number, URL, state
      and draft flag; text is redacted; the URL is a link only when it matches
      `https://github.com/<owner>/<repo>/pull/<n>` for the recorded repo.
- [x] Tests (mock MCP script and a fake `gh` on `PATH`): selection order;
      payloads as sent; a response with instruction-shaped text and a foreign
      URL is redacted and not linked; a signed-out `gh` selects nothing; a
      transport error surfaces without a retry. No token in any audit field.

Files: `crates/workspace-engine/src/delivery/` (transport), `mcp.rs` only if a
connect helper is needed, and tests. (As built: `delivery.rs` became
`delivery/mod.rs` beside `delivery/transport.rs`; `command_runner.rs` gained a
stdin option; `mcp.rs` was not touched.)
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test pull_request_delivery`.

## Task 4 · PR draft, creation and recovery (req 1–3, 11–14, 17; D4, D11, D13)

- [x] `prepare_pull_request(root, session, push_id, inputs)`: needs the push
      record finished `pushed` or `already_pushed` with the remote head at
      `head_oid`; searches for an existing PR first and returns it instead of
      a preparation; resolves the base (Task 2) or returns the question.
- [x] Draft composition (proposal §5.6): summary from one model call over
      commit messages and a redacted diff stat (mockable with
      `DAMAIAN_MOCK_MODEL_RESPONSE`; engine fallback when no model, flagged),
      or the caller's title and summary; changes by area; validation from the
      session's `VerificationReport` (reuse `CommitEngine::verification`'s
      reduction); unverified plan steps; typed issues.
- [x] Secret scan of the composed body; a finding sets
      `pull_request_secrets_require_override`; an override is audited.
- [x] `create_pull_request(record, edited_body, approval)`: binds the
      approved body's SHA-256, brackets the transport call with
      `start_action(task, "pull_request_create", id, true)`, records the
      reported identity.
- [x] `inspect_pull_request(id)`: duplicate search through the recorded
      transport → `adopted` (one), `none_found` (retry needs a new
      preparation and approval), `several` (listed, stop), `search_failed`
      (stays unknown, with manual-check guidance). `action_subject` arm.
- [x] Audit `pull_request_prepared`, `pull_request_refused`,
      `pull_request_secret_override`, `pull_request_created`,
      `pull_request_create_failed`, `pull_request_search` — sizes and
      identities, never the body.
- [x] Tests: a push approval cannot apply a PR record and vice versa; PR
      refused before its push; an existing open PR is returned; the
      validation section for passed / failed / skipped with reason / stale /
      no report matches the recorded results exactly; unverified steps under
      known limitations; the edited body is what the transport receives; a
      seeded fake secret blocks until override; a dangling marker becomes
      `unknown_external_outcome` and inspection adopts one, offers a fresh
      approval for none, stops for several, and stays unknown when the
      search fails; Ask/Plan/Review modes and `allow_remote_writes = false`
      refuse.

Files: `crates/workspace-engine/src/{delivery/,recovery.rs,commit.rs (shared reduction only)}`,
`crates/workspace-engine/tests/pull_request_delivery.rs`.
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test pull_request_delivery --test commit_preparation --test crash_recovery`.

## Task 5 · Shell routes and recovery inspection (req 1–3, 11)

- [x] Routes beside spec 35/36's: `GET /api/delivery-status` (branch ahead of
      base, existing PR, transport and why), `POST /api/push-preparation`,
      `POST /api/push` (`approval: "push"`, the record sent back),
      `POST /api/pull-request-preparation`, `POST /api/pull-request`
      (`approval: "pull_request"`, the edited body, the override flag).
      Refusals are 409 with the preparation attached, as spec 36 does.
- [x] `recovery.rs` `describe` blocks for `git_push` and
      `pull_request_create`, and `/api/recovery-decision` actions for their
      inspections.
- [x] Route tests: each route's approval value is required and not
      interchangeable; refusals carry their reason; recovery describes both
      actions; no token in any response.

Files: `crates/desktop-shell/src/{git_api.rs or delivery_api.rs,routes.rs,lib.rs,recovery.rs,json.rs}`,
route tests. (As built: `delivery_api.rs`, `routes.rs`, `lib.rs`, `recovery.rs`,
`delivery_route_tests.rs`; `json.rs` was not needed; the status read is
`workspace-engine/src/delivery/status.rs`.)
Checks: `cargo clippy -p desktop-shell --all-targets --locked -- -D warnings`;
`cargo nextest run -p desktop-shell`.

## Task 6 · *Create PR* in the desktop app (req 2–4, 12)

- [x] `repoActionProviders`: replace the `#37` placeholder with *Create PR*,
      shown when the branch is ahead of its base and no open PR exists; an
      existing PR shows *Open PR #N* instead.
- [x] One dialog with visible steps: target (base picker when asked, with
      the evidence for a pre-selected base), commits and diff stat, the push
      card (remote, refs, commits; **Push** only), then the payload editor
      (title, body, issues, draft) with the redaction and secret-override
      notes, the publication card (**Create pull request** only), and the
      result (number, link when allowed, "reported by MCP / gh"). No *Allow
      always* or session option on either card.
- [x] *No transport* state: the push still works; the dialog says how to set
      up the MCP server or sign in to `gh`.
- [x] Recovery card branches for both actions (`createRecoveryCard`).
- [x] The settings or profile view shows `allow_remote_writes` where the
      other capabilities are shown, and the transport in use.
- [x] Style-guide specimens: the push card, the publication card, the
      recovery card for an unknown PR creation.
- [x] Live check on the harness with a local bare remote and a fake `gh`:
      ask-for-base, push, edit body, create, existing-PR state, and an
      interrupted creation recovered by adoption.

Files: `crates/desktop-shell/static/{app.js,style.css,index.html}`,
`docs/ui-style-guide.html`, the harness seed in `crates/desktop-shell/src/tests.rs`.
Checks: `scripts/quality-gate.sh node lint`; `cargo nextest run -p desktop-shell`.

## Task 7 · The model's `propose_pull_request` tool (req 4; D3, D15)

- [x] Tool definition (`title`, `summary`, optional `base`, `issues`,
      `draft`), listed only in Code mode with `allow_remote_writes` on.
- [x] Dispatch prepares the push (and, when the remote already has the
      commit, the PR) through `DeliveryEngine`, records a
      `PendingDecisionKind::PullRequest`, and ends the turn; the tool result
      tells the model the user reviews push and publication. A refusal is
      returned to the model as a tool error with its reason.
- [x] The card for a pending `PullRequest` decision opens Task 6's dialog at
      the push step; settling it follows spec 113.
- [x] Tests: the tool is absent in Ask/Plan/Review and with the capability
      off; a call prepares but never pushes or publishes; a refusal reaches
      the model as a tool error; a deterministic eval scenario ends on the
      card with no push.

Files: `crates/workspace-engine/src/chat/{tools.rs,dispatch.rs,…}`,
`task_control.rs`, `pending_decisions.rs`, `crates/desktop-shell/static/app.js`,
`crates/eval-harness/scenarios/` (one scenario).
Checks: `cargo clippy -p workspace-engine -p desktop-shell -p eval-harness --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --lib` plus the chat integration tests
this touches; `cargo nextest run -p desktop-shell`;
`cargo run -p eval-harness -- run --tier deterministic`.

## Task 8 · Documentation, rehearsal and close-out (req 18)

- [x] `docs/USER_GUIDE.md`, `docs/TROUBLESHOOTING.md`, `SECURITY.md` per
      proposal §5.8.
- [ ] Proposal §7 implementation notes: the MCP server and its search (Q2),
      `gh` discovery, how often the base question fired. (The parts the code
      answers landed 2026-12-06; the base-question count and the real MCP
      server wait on the rehearsal.)
- [ ] Rehearsal (owner): one PR on a throwaway GitHub repository through each
      transport, including one interrupted creation resolved by the duplicate
      search. Record the outcome. (The checklist is in proposal §7.)
- [x] Record context Q1 (model-typed force push) in OBSERVATIONS if it is
      still open.
- [ ] Close out: Status, the README row, **What to build next**, the
      CHANGELOG `Unreleased` line, every `Depends on:` naming this spec,
      `npm run specs:check -- --strict`.

Checks: `scripts/quality-gate.sh fmt node lint typos deny`.
