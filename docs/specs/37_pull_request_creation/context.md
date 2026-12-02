# Spec 37 context: survey, decisions and open questions

Background for [proposal.md](proposal.md). It records what the code offered on
2026-12-02, when spec 37 was planned as a folder spec, and the owner's
decisions. Line numbers are as of that date; search for the names if they have
moved.

## Survey: what exists today

### Git

- `GitService` (`crates/workspace-engine/src/git_service.rs`, ≈:391): `status`,
  `changes`, `summary`, `branch_info`, `diff`/`diff_in`, `merge_base`,
  `log_in`, `head_commit`, `origin_url`. `BranchInfo` (≈:222) has `upstream`,
  `ahead`, `behind`, resolved from `@{upstream}`. `parse_github_remote` (≈:280)
  accepts github.com https and ssh forms only and returns
  `GitHubRepo { owner, name }`; `GitSummary.github` is filled from
  `remote get-url origin`.
- **No `push`, `ls-remote` or set-upstream code exists.** `git push` appears
  only in command classification and tests.
- Reads run through `read_git(root)` (`git --no-optional-locks -c
  core.fsmonitor=false … -C <root>`). Mutations run through
  `checkpoint::run_user_git` (`checkpoint.rs` ≈:1172), commits through
  `commit.rs`'s own `git(root, index)`. **None of these has a timeout or
  redacts output.** Only `CommandRunner` (`command_runner.rs` ≈:221,
  `CommandRunOptions` ≈:87) does both; commit hooks already use it. A push can
  wait on the network and a credential prompt, so it belongs there (D10).
- `origin/HEAD` is read in one place, `BranchEngine::default_branch_rev`
  (`branch.rs` ≈:1770), which falls back to `main`, `master`, then the merge
  base. That fallback is exactly what requirement 5 forbids for a base (D6).

### Commit and branch delivery (specs 35, 36)

- `CommitEngine` (`commit.rs` ≈:402): `prepare` saves a `CommitRecord` under
  `<data_dir>/commits/`; `commit(root, &CommitRequest, &CancelToken)` checks
  Code mode and `allow_git_commits`, creates a synthetic task, brackets the
  write with `start_action(task, "commit", prepare_id, true)` /
  `finish_action`, and audits `commit_created`. Secret override:
  `commit_secrets_require_override` and `commit_secret_override` (≈:779-810),
  for blob content only. `CommitEngine::verification` (≈:1699) reduces a
  `VerificationReport` to `CommitVerification` — the template for the PR's
  validation section.
- `BranchEngine` (`branch.rs` ≈:493) and `GitMutation` (≈:220, one variant per
  act, no catch-all). `BranchRecord` (≈:307) stores `start_point`,
  `resolved_start_sha` and `expected_head` under `<data_dir>/branches/<id>.json`.
  **Nothing looks a record up by branch name**; D6 adds that read.
- Routes (`crates/desktop-shell/src/git_api.rs`, registered in `routes.rs`
  ≈:181-188): `/api/commit-status`, `/api/commit-preparation`, `/api/commit`
  (needs `approval: "commit"`), `/api/commit-message`, `/api/branch-info`,
  `/api/branch-suggestion`, `/api/branch-prepare`, `/api/branch`. Spec 36's
  apply route takes the prepared mutation back as JSON so the approval names
  what was reviewed.
- `suggest_commit_message` (`git_service.rs` ≈:1420) is a heuristic, not a
  model call. There is no model-drafting precedent on the git paths; D4's
  drafting call is new.

### Command policy and approvals

- `network_keyword` (`command_policy.rs` ≈:3012) lists `git push`, so a
  model-typed push is High risk with `ApprovalCause::Network`. Session approval
  refuses any `Network` cause; *Allow always* is eligible for `git push`.
  Built-in blocks (`command_rules.rs` ≈:572) do not include force push.
- `gh` is in neither `network_keyword` nor `may_use_network`; it is an unknown
  program (`ApprovalCause::Unknown`), so it already asks, but it is not
  excluded by `CommandAccess::Local` and could get a session approval (D9).
- Pending decisions: `PendingDecisionKind` (`task_control.rs` ≈:349) — Question,
  Patch, Checks, Command, RoundBudget, Plan, Fallback, ContextReview, Fetch —
  with one pending decision per session (`pending_decisions.rs`, spec 113).

### Durable task state (spec 17)

- `TaskStatus::UnknownExternalOutcome` (`session.rs` ≈:529).
  `SessionStore::start_action(task, action, reference, side_effecting)`
  (≈:3592) and `finish_action` (≈:3663). `recovery::classify_session`
  (`recovery.rs` ≈:68) turns a dangling side-effecting marker into an unknown
  outcome; `resume_allowed` (≈:1143) is false for it.
- `action_subject` (`recovery.rs` ≈:1047) has no arm for `commit` or the
  `git_branch_*` actions; they fall through verbatim. The shell's
  `describe` (`desktop-shell/src/recovery.rs` ≈:612) has a commit block
  (≈:665-701) that loads the record and reports `landed`; the UI draws it in
  `createRecoveryCard` (`app.js` ≈:8670, ≈:8867-8881).

### Profiles, modes, trust

- `ProfileCapabilities` (`profile.rs` ≈:171): `allow_file_edits`,
  `command_access`, `allow_browser_diagnostics`, `allow_mutating_mcp_tools`,
  `allow_git_commits`, `allow_git_branches`, `mcp_enabled`. Built-in profile
  overlays at `profile.rs` ≈:113-140. **No remote-write capability.**
- Capability booleans are restrict-only from repository and profile scope
  (`config.rs` ≈:1960-2010). MCP server definition fields, `auth_token_env`
  included, are refused from profile and repository (`profile.rs` ≈:599-625).

### MCP (specs 06, 33)

- `McpServerConfig` (`config.rs` ≈:866) and `McpToolConfig` (≈:907, `enabled`,
  `require_approval`, `pinned`). Model-initiated calls go through
  `chat/dispatch.rs` (≈:990-1075), which pauses on approval and resumes in
  `chat/command_resume.rs`; marker `mcp_call`, side-effecting.
- `McpClient::connect(config, auth_token, registry, session_id, timeout)`
  (`mcp.rs` ≈:279) and `call_tool` (≈:324) are public; the shell's
  `browser_diagnostics.rs` (≈:89-117) calls a tool without the model. Tokens:
  `McpTokenResolver` (`chat/types.rs` ≈:340), shell implementation in
  `config_api.rs` ≈:631.
- **No GitHub-specific MCP code exists.**

### Verification evidence (specs 21, 23)

- `VerificationReport` (`verification.rs` ≈:1910): `passed`, `failed`,
  `skipped`, `stale`, `deferred`, `deferred_to_completion`,
  `unverified_steps`, `due`, `outcome`; built by `VerificationReport::build`.
  `SessionStore::read_verification_events` (`session.rs` ≈:4566).
- `PlanStep::is_unverified` (`plan.rs` ≈:265).
- The proposal's old name `stale_after_partial_acceptance` is `stale` in code.

### Secrets and audit

- `SecretScanner::scan` / `redact` / `contains_secrets`
  (`secret_scanner.rs` ≈:27-65). `AuditLog::record` (`audit.rs` ≈:49) redacts
  every field.

### UI

- `repoActionProviders` (`app.js` ≈:1558) with the `// #37` placeholder
  (≈:1560); `commitAction`, `renderRepoAction`; `openCommitDialog` /
  `showCommitDialog` (≈:1624-1676) with the secret-override checkbox;
  `openBranchDialog` (≈:2090).

### Tests

- A local bare remote is made inline in
  `workspace-engine/tests/branch_delivery.rs` (≈:116-127); no shared helper.
- Mock MCP servers are shell scripts written by helpers
  (`tests/agent_tools.rs` ≈:1714, `desktop-shell/src/tests.rs` ≈:10653).
- No eval-harness scenario covers commits, branches, delivery or MCP.

## Decisions

The owner decided D1–D4 on 2026-12-02. D2 and D4 are the recommended options;
D1 and D3 are the owner's choice over the recommendation (MCP only; user only).
D5–D16 are design choices made in writing the spec; each follows from an
answer, an existing rule or a precedent.

- **D1. Transport: MCP first, `gh` as fallback.** (Recommended was MCP only;
  alternatives were `gh` only, or MCP with `gh` fallback.) The roadmap asks
  that a non-MCP path record why: most GitHub users are already signed in to
  `gh`, and requiring an MCP server plus a personal access token before the
  first PR is a setup cost the owner chose not to impose. `gh` is not a
  bespoke API client: Damaian runs it as a command, never reads its token,
  and adds no credential path of its own.
- **D2. Damaian pushes, with its own approval.** As spec 37 always said.
  (Alternative: the user pushes and Damaian only creates the PR.)
- **D3. The user and the model may start the flow.** (Recommended was user
  only, to keep `chat/` out of this spec while spec 116 holds it.) The model's
  tool prepares and stops; it never approves (D15).
- **D4. The model drafts title and summary; the engine writes the evidence
  sections; issue references are typed; no screenshot or artifact picker in
  v1.** (Alternatives: engine only; a picker as well.)
- **D5. Records and routes like specs 35 and 36.** Each act is a prepared
  record under `<data_dir>/delivery/`, applied once by an HTTP route with an
  explicit approval value and the record sent back. No paused chat turn
  carries an approval, so "questions are not approvals" holds by
  construction.
- **D6. Base evidence.** A new lookup finds the newest spec 36 branch record
  that created the head branch; `git symbolic-ref refs/remotes/origin/HEAD`
  is the only remote-default evidence. `default_branch_rev`'s fallbacks are
  never used for a base. Disagreement or no evidence asks.
- **D7. A new capability, `allow_remote_writes`.** It covers both push and PR
  creation (one boundary: writing to someone else's server). Default on, so
  the Full profile allows it; off in ReadOnly, SafeLocal (whose
  `CommandAccess::Local` already means "no network") and OfflinePrivate.
  Restrict-only from repository and profile scope, with an explicit overlay
  classification (no wildcard).
- **D8. Transport selection.** `pull_request_mcp_server = "<server id>"` in
  user config (Forbidden from repository config and profiles) selects MCP,
  using tools `create_pull_request` and `list_pull_requests`. Without it,
  `gh` is used when found and signed in. The choice is recorded in the PR
  record and never changes for that record.
- **D9. Tighten `gh` for the model.** `gh` joins `network_keyword` and
  `may_use_network`, so a model-typed `gh pr create` is `Network`: excluded
  under `CommandAccess::Local` and never session-approved. This tightens the
  policy; nothing is widened. Without it, D1's fallback would make `gh` a
  second, less-guarded route to the same remote write.
- **D10. Push through `CommandRunner`.** It is the only runner with a timeout,
  truncation and redaction. `GIT_TERMINAL_PROMPT=0` makes a missing
  credential fail rather than hang. The argv is built from the record; no
  force form can be expressed (§5.4).
- **D11. Recovery follows spec 35's commit pattern.** Actions `git_push` and
  `pull_request_create` on a synthetic task, `action_subject` arms, shell
  `describe` blocks, and recovery-card branches. Resolution reads (ls-remote;
  duplicate search) are offered, never run automatically; a retry is a new
  approval.
- **D12. github.com, same repository only.** `parse_github_remote` already
  limits recognition to github.com; `gh pr list --head` cannot filter by
  owner, so cross-fork heads would make the duplicate search ambiguous.
- **D13. Body secret scan with an audited override.** New: no outgoing text
  is scanned today besides blob content. The override mirrors the commit
  dialog's checkbox and audit event.
- **D14. One approval for the publication, not two.** The engine's MCP call
  happens only from the approved `CreatePullRequest` record, so spec 33's
  per-tool approval is not asked again for that call. Model-initiated calls
  to the same tools (if the model has them) keep spec 33's approval.
- **D15. The model's tool is terminal.** `propose_pull_request` (Code mode,
  `allow_remote_writes` on) takes `title`, `summary`, optional `base`,
  `issues` and `draft`; it builds the preparations and records a new
  `PendingDecisionKind::PullRequest`, so the turn ends on the PR card like a
  patch proposal. The turn is not resumed when the user approves; the
  outcome is in the session for the next turn.
- **D16. `stale`, not `stale_after_partial_acceptance`.** The code's name wins.

## Open questions

- **Q1. Should a model-typed force push be blocked outright?** Today
  `git push --force` through `run_command` is approvable and *Allow always*
  is eligible for `git push`. This spec refuses force only in what it builds
  (§5.4). Blocking it in command rules is a separate tightening; it belongs in
  OBSERVATIONS or a small follow-up spec, not here.
- **Q2. Is GitHub's MCP server enough?** Whether its `list_pull_requests`
  filters by head and base well enough for §5.5, and whether any tool reports
  branch protection, is checked in Task 3 against the real server's schema and
  recorded in §7 of the proposal.
- **Q3. The rehearsal needs a throwaway GitHub repository** the owner
  provides. Agents never push; the owner runs the rehearsal or approves each
  step in the app.
