# Feature Spec: Pull-Request Creation

Status: Done 2026-12-09 (planned 2026-12-02 as a folder spec, started 2026-12-03; all eight tasks in [tasks.md](tasks.md); the owner's GitHub rehearsal ran 2026-12-07 to 2026-12-09, results in §7)
Order: 37 of 37
Plan: `docs/PLAN/05_phase_5_delivery_workflows.md`, Phase 5, Work
Package 4 (Must). That directory is local-only and not committed, so the
reference is a name rather than a link; this spec is self-contained. The code
survey and the owner's decisions are in [context.md](context.md).
Depends on: [#33](../33_mcp_management_and_deferred_discovery/proposal.md) (the MCP client
it publishes through) — built (Done 2026-11-30); [#35](../35_commit_preparation/proposal.md) (commit
preparation) — built (Done 2026-10-26); [#36](../36_branch_and_worktree_delivery/proposal.md) (branch
delivery) — built (Done 2026-10-28). All three were built before this spec
started. Its tasks shared files with
[#116](../116_quiet_conversation_and_thinking/proposal.md) (`chat/`, `app.js`,
`style.css`), which was Done (2026-12-03) before those tasks ran. Everything else
named below is a cross-reference, not a prerequisite.
Related spec sections: `ai_coding_assistant_specification.md` section 7.4
(command approval), section 7.8 (risk classification and approval), section 7.10
(secret detection). Related implementation specs:
[`58_header_repo_bar_and_menus/proposal.md`](../58_header_repo_bar_and_menus/proposal.md)
(its §3.5 contextual-action slot is where *Create PR* appears in the desktop app),
[`06_mcp_support.md`](../06_mcp_support.md) (the transport this prefers over a
bespoke API client),
[`17_durable_task_state_and_crash_recovery/proposal.md`](../17_durable_task_state_and_crash_recovery/proposal.md)
(`unknown_external_outcome` — the central mechanism here),
[`23_verification_loop/proposal.md`](../23_verification_loop/proposal.md) (the check evidence the PR
body quotes), [`21_task_plan_progress_and_budget/proposal.md`](../21_task_plan_progress_and_budget/proposal.md)
(unverified plan steps), [`31_permission_profiles/proposal.md`](../31_permission_profiles/proposal.md),
[`33_mcp_management_and_deferred_discovery/proposal.md`](../33_mcp_management_and_deferred_discovery/proposal.md)
(per-tool approval, and the rule that a remote read-only claim is an assertion),
[`34_repository_config_trust_boundary.md`](../34_repository_config_trust_boundary.md),
[`35_commit_preparation/proposal.md`](../35_commit_preparation/proposal.md),
[`36_branch_and_worktree_delivery/proposal.md`](../36_branch_and_worktree_delivery/proposal.md),
[`113_one_pending_decision/proposal.md`](../113_one_pending_decision/proposal.md).
See also [`SECURITY.md`](../../../SECURITY.md).

## 1. Motivation

This is the first thing Damaian does that other people can see.

Everything up to here is local and recoverable. A bad patch is rewound
([spec 16](../16_session_checkpoints_and_rewind.md)), a bad commit is amended, a bad
branch is deleted. A push writes to a shared remote, and a pull request notifies
reviewers, triggers CI, and appears in a feed. Neither can be undone in the sense
that matters — you can delete a PR, but the notification already went out.

Two failure modes drive the design, and both are about the boundary rather than
the feature.

**A single approval covering both push and publication is wrong.** They are
different acts with different audiences: pushing a branch is visible to whoever
looks, publishing a PR actively asks people to look. A user who approves "send
this" while thinking about the first has not agreed to the second. The roadmap
requires two approvals in order, and this spec makes them structurally distinct.

**An interrupted external write is not a failure — it is an unknown.** If the
process dies after the PR request is sent and before the response arrives, the PR
may exist. Retrying creates a duplicate; assuming failure loses the work;
assuming success reports a URL that may not exist.
[Spec 17](../17_durable_task_state_and_crash_recovery/proposal.md) built
`unknown_external_outcome` for exactly this, and a PR creation is its clearest
case.

There is also a question of what to build. There is no remote API client of any
kind in the product. The roadmap says prefer MCP
([spec 06](../06_mcp_support.md)), which already has per-server configuration,
approval policy, audit, and — with
[spec 33](../33_mcp_management_and_deferred_discovery/proposal.md) — per-tool control.
The owner chose MCP first with the GitHub CLI (`gh`) as a fallback for a user
who has no GitHub MCP server configured (context D1). Neither is a bespoke
client, and Damaian never holds `gh`'s token.

## 2. Current State

Summarised; context.md §Survey has the file references.

- **No remote write exists.** There is no `push`, `ls-remote` or upstream
  setup in the engine or the shell. Remote reads exist: `BranchInfo` carries
  `upstream`, `ahead` and `behind`, and `parse_github_remote` recognises
  github.com remotes as `GitHubRepo { owner, name }`.
- **Commits and branches have an approval shape to copy.** Spec 35's
  `CommitEngine` and spec 36's `BranchEngine` prepare a record under the data
  directory, the UI shows it, and a direct HTTP route applies exactly that
  record with an explicit approval. `GitMutation` has one variant per act.
  Neither uses a paused chat turn.
- **`git push` typed by the model is a High-risk `Network` command today**:
  approval is required, session approval is refused, but *Allow always* is
  eligible. `gh` is not classified as a network command at all; it is an
  unknown program and asks for approval.
- **MCP tools can be called without the model.** `McpClient::connect` and
  `call_tool` are public, and the shell's browser diagnostics already call a
  tool directly; the engine has no such path yet. Tokens are resolved through
  `McpTokenResolver` (Keychain reference or environment variable).
- **No profile capability covers remote writes.** `ProfileCapabilities` has
  `allow_git_commits` and `allow_git_branches`, both restrict-only from
  repository config.
- **Spec 17 markers are ready.** `start_action(.., side_effecting: true)` on a
  synthetic task, an `action_subject` arm and a shell-side `describe` block are
  how commits register; `resume_allowed` is false for unknown outcomes.
- **Verification evidence is structured.** `VerificationReport` has `passed`,
  `failed`, `skipped`, `stale`, `deferred` and `unverified_steps`, and
  `CommitEngine::verification` already reduces it for a commit. The name
  `stale_after_partial_acceptance` used in earlier drafts of this spec is
  `stale` in code (spec 23 context).
- **No outgoing text is secret-scanned today except blob content.** Commit
  messages are not scanned, so the PR body scan is new.
- **The UI has the slot.** `repoActionProviders` in `app.js` carries a
  `#37` placeholder for *Create PR*.

## 3. Requirements

### Flow and approvals

1. **Two approvals, in order.** Pushing the head branch and creating the pull
   request are two typed acts (§5.1). Each needs its own one-shot approval of
   the exact prepared record; neither offers *Allow always* or *Approve for
   this session*; a granted push approval cannot satisfy the PR step.
2. The flow, each step visible: verify repository and remote → show commits
   and diff → show the exact push and target ref → **push approval** → show the
   final PR payload, editable → **publication approval** → create → show the
   PR's identity and initial status. When the head is already on the remote at
   the local commit, the push step reports that and is skipped.
3. *Create PR* is offered only after the push it depends on has completed, and
   only when no open PR for the same head and base exists (§5.5). An existing
   one is shown instead.
4. **The user or the model may start it** (context D3). The user starts it from
   the header's contextual action, shown when the current branch is ahead of
   its base. The model starts it with a Code-mode tool that prepares the draft
   and ends the turn on the PR card. The model never approves either step, and
   an answer to a question is never an approval.

### Targets

5. **Never infer a destructive or protected target branch.** The base is taken
   only from §5.3's evidence; otherwise the user is asked. `origin/HEAD` alone,
   or `main` because it is common, is inferring.
6. The head is the current branch. A detached `HEAD`, a head equal to the base,
   or a head equal to the remote's default branch is refused before any card.
7. **Force push is refused, not gated** (§5.4). A non-fast-forward push fails
   with a diverged-branch explanation.
8. Only github.com remotes whose head and base live in the same repository are
   supported in v1 (context D12).

### Transport

9. PR creation and the duplicate search go through the configured GitHub MCP
   server's tools when one is set; otherwise through `gh` when it is installed
   and signed in; otherwise PR creation reports that and stops, and a completed
   push stays (§5.2). The transport is chosen when the PR is prepared and
   recorded with it; recovery uses the same one.
10. The transport's response is untrusted data: redacted before display, its
    URL shown as a link only when it is a github.com pull URL for the
    recorded repository, and the identity recorded as *reported by* the tool.

### Recovery

11. An interrupted push or PR creation is `unknown_external_outcome` and is
    never retried automatically. A push is resolved by comparing
    `git ls-remote` with the recorded OID. A PR creation is resolved by a
    duplicate search **before** any retry: one match is adopted, none allows a
    retry with a **fresh** approval, more than one is reported and nothing
    happens. If the search cannot run, the task stays unknown and offers
    inspection.

### Content

12. The draft has a title and summary written by the model, sections the engine
    writes from recorded data (changes by area, validation evidence, known
    limitations), and issue references the user types. Everything is editable
    before the publication approval, and the edited text is what is sent.
13. Validation evidence comes from actual check runs only: passing means ran
    and exited zero; checks that did not run are listed with their reason;
    `stale` results are stated; unverified plan steps go under known
    limitations.
14. The composed body is secret-scanned before the publication approval. A
    finding requires an explicit, audited override.

### Policy

15. Code mode only. A new capability `allow_remote_writes` must be on; it is
    restrict-only from repository config and profiles, and off in the
    ReadOnly, SafeLocal and OfflinePrivate profiles. Repository config cannot
    name the MCP server or turn either approval off.
16. `gh` typed by the model becomes a `Network` command (context D9). This
    **tightens** the command policy; no allow-list is widened.
17. Every step is audited — remote, refs, OIDs, base, head, title, body size,
    transport, decisions and outcome — never a token and never the body text.

### Documentation

18. `docs/USER_GUIDE.md`, `docs/TROUBLESHOOTING.md` and `SECURITY.md` describe
    the flow, the recovery paths and the new boundary (§5.8).

## 4. Non-goals

- Merging a pull request, automatically or otherwise.
- Reviewing or commenting on pull requests — Phase 5 WP5, Should-tier.
- Issue-to-code — Phase 5 WP3, Should-tier.
- A bespoke GitHub, GitLab, or Bitbucket API client. MCP is preferred and `gh`
  is the owner's chosen fallback (context D1).
- GitLab, Bitbucket, GitHub Enterprise hosts and cross-fork pull requests.
- Attaching screenshots or artifacts (context D4). Issue references are typed.
- Force-pushing. §5.4 refuses it outright rather than gating it.
- Creating or configuring remotes, or managing credentials. Damaian uses a remote,
  the user's Git credentials, and either a token reference the user configured
  for MCP or the user's own `gh` sign-in.
- CI status monitoring after creation.
- Draft-PR-specific workflows beyond setting the draft flag if the user asks.
- Editing or updating an existing pull request.
- Changing how a `git push` the model types through `run_command` is handled,
  beyond what requirement 16 says (context Q1).

## 5. Design

### 5.1 Push and publication are different actions with different types

Requirement 1 is enforced by the shape of the approval, not by asking twice:

```rust
/// One variant per externally visible act. No variant covers both, so a
/// granted approval cannot satisfy the other step.
pub enum ExternalWrite {
    PushBranch {
        remote: String,
        local_ref: String,
        remote_ref: String,
        local_oid: String,
        commits: Vec<String>,
        set_upstream: bool,
    },
    CreatePullRequest {
        transport: PullRequestTransportKind, // Mcp { server } | Gh
        repository: GitHubRepo,
        base: String,
        head: String,
        head_oid: String,
        title: String,
        body_sha256: String,
        body_bytes: usize,
        draft: bool,
    },
}
```

There is no `force` field: §5.4 has nothing to approve. Each act is prepared as
a record under `<data_dir>/delivery/<id>.json`, like spec 35 and 36 records. The
apply route takes the prepared record back and an explicit approval value
(`"push"` or `"pull_request"`); a record is applied once. The PR record also
names the push record it depends on, and its apply refuses unless that push
finished `pushed` (or was skipped because the remote already had the commit) and
the remote head still equals `head_oid`.

### 5.2 Transport: MCP, then `gh`

PR creation and the duplicate search go through a `PullRequestTransport` with
three operations: find PRs by head and base, create one, and report whether a
branch is protected when the transport can tell.

- **MCP** when user config names a server with `pull_request_mcp_server`. Its
  `create_pull_request` and `list_pull_requests` tools (the names GitHub's own
  MCP server uses) must both be enabled under spec 33. The engine connects
  with `McpClient` and the existing token resolver, so the token stays a
  reference resolved into an `Authorization` header. Damaian builds the payload,
  shows it in full and passes it; it does not trust a tool's description or
  `readOnlyHint` (spec 33 §5.5).
- **`gh`** when no MCP server is named, `gh` is on the shell's `PATH`, and
  `gh auth status` succeeds. Commands are built by the engine as argv — `gh pr
  create --repo <o>/<r> --base <b> --head <h> --title <t> --body-file -`
  (`--draft` when asked), and `gh pr list --repo <o>/<r> --head <h> --base <b>
  --state all --json number,url,state,isDraft` — and run through
  `CommandRunner` with its timeout, truncation and redaction, with
  `GH_PROMPT_DISABLED=1` and no TTY. Damaian never reads, stores or logs `gh`'s
  token.
- **Neither:** PR creation reports how to configure one and stops. A completed
  push is not rolled back.

The transport is recorded in the PR record when it is prepared and never
switches afterwards, so recovery searches where the write went.

**Push is local Git.** `git -C <root> push --porcelain <remote>
refs/heads/<b>:refs/heads/<b>` (plus `--set-upstream` when the branch has
none), run through `CommandRunner` with `GIT_TERMINAL_PROMPT=0` so a missing
credential fails instead of waiting for input. The user's own Git credentials
do the rest.

### 5.3 The base branch is asked for, not guessed

The base is resolved only from unambiguous evidence:

| Evidence | Use |
|---|---|
| The user stated it (dialog choice, or the model's tool argument the user then sees and can change) | Use it |
| A spec 36 branch record created this head branch | Offer its start point's branch, pre-selected, still confirmable |
| `refs/remotes/origin/HEAD` is set **and** no other evidence disagrees | Offer it, pre-selected |
| Anything else, including the two above disagreeing | **Ask.** No default |

Only `git symbolic-ref refs/remotes/origin/HEAD` counts as the remote's default.
Spec 36's `default_branch_rev` falls back to `main`, `master` and the merge base;
this spec must not use it for the base. An unset `origin/HEAD` with no branch
record produces a question.

**Protected-branch information narrows, never widens.** The head may never be
the base or the remote's default branch (requirement 6). Where the transport
reports that the head ref is protected, the push is refused before a card is
offered. A protected base is shown as protected and the PR is still creatable.

### 5.4 Force push is refused, not gated

No command this spec builds contains `--force`, `--force-with-lease`, `-f`, or a
`+` refspec, and `ExternalWrite::PushBranch` cannot express one.

A force push destroys commits on a shared remote that other people may already
have, and the card for "push `damaian/fix-retry` to `origin`" looks the same
whether it fast-forwards or discards someone else's work. An approval the user
cannot evaluate is not consent.

The preparation compares the remote ref (`git ls-remote`) with the local
branch. If the remote has commits the local branch lacks, it refuses with what
diverged and how to resolve it (pull or rebase, then try again). A rejected push
at apply time (the remote moved in between) reports the same. A user who needs a
force push does it in their own terminal.

### 5.5 The unknown-outcome window

Both writes are bracketed by spec 17 action markers with `sideEffecting: true`
on a synthetic task, as commits are: actions `git_push` and
`pull_request_create`, each with an `action_subject` sentence and a shell-side
`describe` block.

**Push.** The record holds remote, refs and the local OID. Recovery offers
"Check whether it landed" first: `git ls-remote <remote> <ref>` compared with
the OID gives `landed`, `not_landed` or `other_ref_state`. Nothing re-pushes
without a new preparation and approval.

**PR creation.** Before preparing, and again on recovery before any retry, the
transport searches for PRs with the same head and base:

| Found | Action |
|---|---|
| Before preparing: an open PR | Show it; nothing to create |
| On recovery: exactly one | It succeeded. Adopt its identity, no retry |
| On recovery: none | It did not create one. Retry is allowed **and needs a fresh approval** |
| More than one | Report all of them and stop. Do not guess |

The approval the dead attempt consumed is not reused. If the search cannot run
(server unreachable, `gh` signed out), the task stays `unknown_external_outcome`
and the card says how to check by hand. "Check whether the PR already exists"
is a precondition, not a best effort.

### 5.6 The PR body, and not overstating it

The draft is composed in fixed sections:

1. **Summary** — the model's text. A user-started PR gets it from one model
   call over the commit messages and a redacted diff stat
   (`DAMAIAN_MOCK_MODEL_RESPONSE` covers it in tests); when no model is
   available, the first commit subject and the commit list are used and the
   dialog says so. A model-started PR uses the tool's `title` and `summary`.
2. **Changes by area** — engine-written from the diff stat against the base,
   grouped by top-level directory.
3. **Validation** — engine-written from the session's latest
   `VerificationReport` for the changes in these commits: passed (ran and
   exited zero), failed, not run with the reason (`declined_by_user`,
   `no_running_target`, no detected check), and `stale` stated as "passed
   before later changes; does not cover what is in this PR". No report → "No
   checks were run by Damaian for these changes."
4. **Known limitations** — unverified plan steps (spec 21), one line each.
5. **Issues** — what the user typed, verbatim.

The whole body is shown and editable before the publication approval, and the
edited text is what is sent; the approval binds its SHA-256. The scanner runs on
the composed text, not a redacted preview: a finding blocks the approval until
the user ticks an override, which is audited as `pull_request_secret_override`.
A PR body is rendered, emailed and indexed, so it is more exposed than a commit.

### 5.7 Approval and policy

- Code mode only ([spec 20](../20_working_modes/proposal.md)).
- `allow_remote_writes` (context D7) must be on. A cloned repository cannot
  enable pushing (spec 34).
- `pull_request_mcp_server` is user-scope; repository config and profiles
  cannot set it. The MCP tools' approval cannot be cleared by repository
  config. The publication approval is this spec's own; the MCP call it makes is
  the approved act, so it is not asked a second time.
- `gh` typed by the model is classified `Network` (requirement 16), so it is
  excluded under `CommandAccess::Local` and cannot get a session approval. The
  engine's own `gh` and `git push` commands are not model commands: they run
  only from an approved `ExternalWrite` record and do not pass through command
  rules.
- Audit events: `git_push_prepared`, `git_push_refused`, `git_pushed`,
  `git_push_failed`, `pull_request_prepared`, `pull_request_refused`,
  `pull_request_secret_override`, `pull_request_created`,
  `pull_request_create_failed`, `pull_request_search`.

### 5.8 Documentation

`docs/USER_GUIDE.md`: the two approvals and why they are separate, setting up
the GitHub MCP server or `gh`, why Damaian asks for the base branch, why force
push is refused, what the validation section does and does not claim.
`docs/TROUBLESHOOTING.md`: a non-fast-forward rejection, a push waiting for
credentials, resolving an unknown push or PR creation by hand, the duplicate
search finding more than one PR, and where these appear in the audit log.
`SECURITY.md`: remote writes as a boundary beside the command, path, secret and
key boundaries.

## 6. Acceptance Criteria

1. Push and PR creation each need their own approval, in that order; a push
   approval cannot satisfy the PR step (type level and test). Neither offers
   *Allow always* or a session approval.
2. *Create PR* is not offered until the push it depends on finished, and an
   existing open PR for the head and base is shown instead of a new one.
3. An ambiguous base produces a question: fixtures with `origin/HEAD` unset and
   no branch record, and with a branch record and `origin/HEAD` that disagree.
4. A head equal to the base or the remote default, a detached head, and (where
   the transport reports it) a protected head ref are refused before a card.
5. No constructed command contains `--force`, `--force-with-lease`, `-f` or a
   `+` refspec; a diverged remote branch is refused with an explanation.
6. An interrupted push is `unknown_external_outcome`, and its resolution
   compares `git ls-remote` with the recorded OID instead of re-pushing.
7. An interrupted PR creation is `unknown_external_outcome`, searches before
   any retry, adopts a single match, needs a fresh approval when none is found,
   and stops when more than one is found; when the search cannot run, it stays
   unknown and offers inspection.
8. The validation section matches the recorded results exactly; checks that did
   not run carry their reason; `stale` is stated; unverified steps are under
   known limitations.
9. The body is editable before the publication approval and the edited text is
   sent; a seeded fake secret blocks the approval until an audited override.
10. The response is untrusted: the identity is recorded as reported, the text is
    redacted, and a URL outside the recorded repository is not linked.
11. With the MCP server named, MCP is used; without it and with `gh` signed in,
    `gh` is used; with neither, PR creation stops with guidance and the push
    stays.
12. The model's tool prepares a draft and ends the turn on the card; it cannot
    push or publish, and it is absent outside Code mode or without
    `allow_remote_writes`.
13. Refused in Ask, Plan and Review modes and when `allow_remote_writes` is off;
    repository config cannot turn it on or name the MCP server.
14. A model-typed `gh` command is classified `Network`.
15. No token value appears in any audit field, log or displayed output.
16. No pull request is merged by this work package.
17. No test contacts a real remote: pushes use a local bare repository, MCP a
    mock server, and `gh` a fake executable on `PATH`.
18. Scoped checks pass locally per task, the seven-check gate passes in CI, and
    the [spec 18](../18_local_evaluation_harness/proposal.md) deterministic tier
    shows no increase in approval-policy violations.

## 7. Implementation Notes

To be completed during implementation. Record:

- Which MCP server was used, whether its `list_pull_requests` search was enough
  for §5.5, and whether it reports branch protection. **If no MCP server
  offered a usable search, say so prominently.**
- How `gh` was found on the app's `PATH` and how `gh auth status` behaved signed
  out.
- How often the base-branch question fired versus being answered from evidence.
  If it asks on nearly every PR, add evidence sources; never add a default.
- The rehearsal on a throwaway GitHub repository, through both transports,
  before the first real PR.

### Task 3: the transports (2026-12-04)

**GitHub's MCP server is enough for the duplicate search (context Q2).**
Checked against `github/github-mcp-server`'s published README and source
(`pkg/github/pullrequests.go`, `minimal_types.go`) on 2026-12-04, not against a
running server:

- `list_pull_requests` takes `owner`, `repo`, `state`, `head` ("user/org and
  branch", i.e. `owner:branch`) and `base`, and returns a JSON array of
  `MinimalPullRequest` with `number`, `state`, `draft` and `html_url`. With
  `state: all`, `head: <owner>:<branch>` and `base` that is exactly §5.5's
  search. It pages (`perPage` default 30, max 100); Damaian sends no paging
  arguments, which is enough for one head and base.
- `create_pull_request` takes `owner`, `repo`, `title`, `body`, `head`, `base`,
  `draft` and answers `{"id": "<database id>", "url": "<html url>"}` — no
  number and no state. The number is read from the URL, and only when the URL
  is a pull URL of the recorded repository.
- **No tool reports protection for one branch.** `list_branches` returns
  `protected` per branch but pages through every branch of the repository, so
  the MCP transport's `head_protected` answers "cannot tell" (`None`). Only
  `gh` (`gh api repos/<o>/<r>/branches/<b>`) reports it.

**`gh` is found through the shell, not looked up by Damaian.** It runs through
`CommandRunner`, so it is found on the same `PATH` as any command (spec 69's
interactive-shell `PATH` when that setting is on). `gh auth status
--hostname=github.com` decides selection: exit 0 selects `gh`, the shell's 127
means not installed, any other exit means signed out (`gh` exits 1 and says
"You are not logged into any GitHub hosts"). Measured against a fake `gh`;
the real one's signed-out behaviour is for the Task 8 rehearsal to confirm.

### Task 8: what the code answers (2026-12-06)

**The MCP search is usable, from the published schema only.** Task 3's reading
of `github/github-mcp-server` stands: `list_pull_requests` with `state: all`,
`head: <owner>:<branch>` and `base` is §5.5's search, so no fallback was
needed. It has not been checked against a running server; the rehearsal's MCP
run below is the first time it will be. No MCP tool reports one branch's
protection, so with the MCP transport the protected-head refusal never fires
(`head_protected` is `None`, which is "unknown", never a refusal).

**How `gh` is found.** Damaian does not look `gh` up itself. Every `gh` call,
including `gh auth status --hostname=github.com`, runs through
`CommandRunner`, which starts the configured shell with `-lc`. When
`command_path_from_interactive_shell` is on (the default, spec 69), the
command runs with the `PATH` the user's interactive Terminal shell has,
resolved once per process and audited as `shell_path_resolved`. So an app
opened from Finder finds a Homebrew `gh` (`/opt/homebrew/bin/gh`) whenever
Terminal does. Selection reads only the exit status: 0 selects `gh`, 127 (the
shell's "command not found") is "not installed", anything else is "signed
out". The real `gh` signed out is still for the rehearsal to observe (step G5
below); tests and the eval use a fake `gh` or a path that does not exist.

**How often the base question fires** cannot be measured from code; the
rehearsal records it per pull request. From the code: the question fires only
when the user named no base, no applied spec 36 branch record created the
head, and `refs/remotes/<remote>/HEAD` is unset or disagrees with that
record. Since Git 2.48, `git fetch` creates `refs/remotes/origin/HEAD` by
itself, so a recent clone that has fetched usually has the evidence. If the
rehearsal finds it asking on most pull requests, add evidence sources; never
add a default.

### Owner's rehearsal checklist (Task 8)

Agents never push and never create a real pull request, so this is the
owner's. It covers one pull request through each transport, an interrupted
creation resolved by the duplicate search, and the model-started card, which
Task 7 could not check in the running app. Write the results into
**Rehearsal results** below.

**Before you start.**

- P1. Create a throwaway GitHub repository you own, for example
  `<you>/damaian-rehearsal`, private, with a README so `main` exists. Clone it
  to a scratch folder. In the clone, run
  `git remote set-head origin --auto` and check
  `git symbolic-ref refs/remotes/origin/HEAD` prints
  `refs/remotes/origin/main`.
- P2. Use the Damaian build that has Tasks 1–7. Select the **Full** profile for
  the clone (or any profile whose `allow_remote_writes` is on), and put the
  session in **Code** mode. **Settings** should show `allow_remote_writes=true`.
- P3. Note the time. Every audit event after it belongs to the rehearsal.
- P4. Never put a real secret in a title or body. Use the fake
  `AKIAIOSFODNN7EXAMPLE` only where a step says so, and never publish it.

**G. Through `gh`.** No `pull_request_mcp_server` in user config. `gh auth
status --hostname=github.com` in Terminal says you are signed in.

- G1. In the clone: `git switch -c rehearsal/gh-1`, change one file, commit.
  Open the clone in Damaian and open a session in Code mode.
  Expect: the repo bar shows **Create PR…**; **Settings** reads
  "Pull requests: GitHub CLI (gh) — …".
- G2. **Create PR…** → Target. Record whether the base was pre-selected and
  which evidence the dialog named, or whether it asked. Leave draft ticked.
- G3. **Review push…** → check the remote, refs and the one commit. **Push**.
  Expect: the payload editor opens. In Terminal,
  `git ls-remote origin refs/heads/rehearsal/gh-1` equals `git rev-parse HEAD`.
- G4. In the editor: record the summary source (model or fallback note) and
  the Validation section's text. Paste `AKIAIOSFODNN7EXAMPLE` into the body:
  expect a secret finding and **Create pull request** blocked until the
  override is ticked. **Remove the key and do not tick the override.** Add a
  line `rehearsal edit marker` to the body. **Create pull request**.
  Expect: a number, a link, "Reported by GitHub CLI (gh)". On github.com the
  pull request is a draft, and its body is exactly the edited text, marker
  included.
- G5. Signed-out `gh`, without signing out: run
  `GH_CONFIG_DIR="$(mktemp -d)" gh auth status --hostname=github.com; echo "exit=$?"`.
  Record the exit code and the first line. Expect a non-zero exit other than
  127, which Damaian reads as "signed out".
- G6. Close and reopen the session (or return to the window). Expect: the bar
  reads **Open PR #N** for the pull request from G4.

**I. Interrupted creation, resolved by the duplicate search (`gh`).**

- I1. `git switch -c rehearsal/gh-interrupt main`, change one file, commit.
  **Create PR…**, push, and reach the payload editor.
- I2. Click **Create pull request**, and at once force-quit Damaian
  (⌥⌘⎋ → Damaian → **Force Quit**, or Activity Monitor). Do not use `pkill`.
- I3. Reopen Damaian and the session. Expect: a recovery card for "A pull
  request creation" with an unknown outcome, offering
  **Check whether the pull request exists**. Nothing is retried.
- I4. On github.com, note whether a pull request for `rehearsal/gh-interrupt`
  exists. Then click **Check whether the pull request exists**.
  Expect **adopted** (one found, its number shown) if it exists, or
  **none_found** if the quit came before `gh` sent it. Record which.
- I5. If **none_found**: **Create PR…** again. Expect a new push check (the
  remote already has the commit, so the push step is skipped) and a new
  publication approval; create it. If **adopted**: confirm the number matches
  github.com.
- I6. Settle the card with **Mark failed** or **Abandon**. Expect no second
  pull request for the same branch on github.com.

**M. Through a GitHub MCP server.**

- M1. Create a fine-grained personal access token limited to the throwaway
  repository, with Pull requests read and write and Contents read. Add
  GitHub's MCP server under **Settings › MCP Servers** (remote HTTP with the
  token in **Auth Token**, stored in Keychain, or the local `github-mcp-server
  stdio` with the token in its environment). Check that `create_pull_request`
  and `list_pull_requests` are offered. Set
  `pull_request_mcp_server=<server id>` in user config.
  Expect: **Settings** reads "Pull requests: MCP server <id> — …".
- M2. `git switch -c rehearsal/mcp-1 main`, change one file, commit. Repeat
  G2–G4 (skip the secret paste). Expect "Reported by MCP server <id>", and a
  number read from the returned URL.
- M3. Reopen the session. Expect **Open PR #N**: this is the
  `list_pull_requests` search working against the real server. Record whether
  it found the pull request.
- M4. Turn off the server's `list_pull_requests` tool and open
  **Create PR…** on a new branch with a commit. Expect: no transport, a
  message naming the missing tool, and **no** fallback to `gh` even though
  `gh` is signed in. Push may still be offered; do not create. Turn the tool
  back on.
- M5. Optional: repeat I1–I6 on the MCP transport.

**C. The model-started card (Task 7).**

- C1. `git switch -c rehearsal/model-1 main`, change one file, commit. In a
  Code-mode session, ask "Open a pull request for this branch".
  Expect: the turn ends on a card naming the branch and commits, saying
  nothing has been pushed or published.
- C2. **Review push and pull request…**. Expect: the dialog opens with the
  assistant's title, summary, base and issues filled in. Push and create (or
  stop after the push). Expect the card to show the outcome, and the next turn
  to know it.
- C3. On another branch, let the model propose again and choose
  **Close without a pull request**. Expect the task cancelled and nothing on
  github.com.

**After.** Run the audit query from TROUBLESHOOTING ("A push or pull request
was refused, or its outcome is unknown") and check that no line holds a token
or a body. Then close the pull requests, delete the `rehearsal/*` branches on
GitHub, unset `pull_request_mcp_server`, revoke the token and delete the
repository.

**What to record**, per pull request (G4, I, M2, C2):

| Item | Record |
|---|---|
| Transport | `gh` or MCP server id, and the Settings note |
| Base | pre-selected with which evidence, or asked |
| Push | landed (`ls-remote` = local `HEAD`), or skipped as already pushed |
| Summary | model or fallback |
| Published body | identical to the edited text: yes or no |
| Result | number, link shown, "Reported by …" |
| Open PR #N afterwards | yes or no |
| Problems | anything unexpected, with the time |

Also record: G5's exit code and message; I4's outcome and whether a duplicate
appeared; M4's message; whether any audit line held a token or body text;
whether the MCP server's `list_pull_requests` was enough (if not, say so
prominently, as above).

### Rehearsal results

**Done (owner, 2026-12-07 to 2026-12-09)**, Damaian 0.88.0 and, from the
blocker fix on, a local build of the working tree, on the private throwaway
repository `damijanc/damaian-rehearsal`, Full profile, Code mode. Every
checklist item passed. The base question never fired: `origin/HEAD` named
`main` in every run, so the base was pre-selected. The MCP server's
`list_pull_requests` was enough for the duplicate search (M2) and for
**Open PR #N** (M3). Problems 0–18 below were found on the way; 0, 17 and 18
are fixed (17 in command approval and 18 in spec 60's git reads, both outside
this spec's design), and the rest are usability work for a follow-up.

| Item | G4 (`rehearsal/gh-1`, #1) | G4 repeat (`rehearsal/gh-2`, #2) |
|---|---|---|
| Transport | `gh`; the dialog names "GitHub CLI (gh)" | same |
| Base | `main`, pre-selected: "`origin/HEAD` points at it"; not asked | same |
| Push | landed: `ls-remote` = local `HEAD` | landed |
| Summary | model ("written from the commit messages and a redacted diff stat") | model |
| Published body | the unedited draft (no edit was made); has `## Validation`: "No checks were run by Damaian for these changes." | identical to the edited text, marker included, key removed |
| Result | `#1`, link, "Reported by GitHub CLI (gh)", draft | `#2`, same |
| Open PR #N afterwards | yes, **Open PR #1** on `rehearsal/gh-1`; switching to `rehearsal/gh-2` replaced it with **Create PR…** | — |

Secret check (G4): with `AKIAIOSFODNN7EXAMPLE` pasted into the body, the
engine refused each click with `pull_request_secrets_require_override`
("… (aws_access_key). Nothing was sent; …"); nothing reached GitHub, and the
audit log holds neither the key nor the body text (only its size and hash).

Interrupted creation (I, `rehearsal/gh-interrupt`, 2026-12-08): a force-quit by
hand cannot land inside `gh`'s ~2 s creation, so for the run the owner put a
temporary `~/.local/bin/gh` ahead of Homebrew's that slept 30 s before
`gh pr create` only and passed everything else through, and restarted Damaian.

- A first attempt (2026-12-07) quit too early: the record stayed `prepared`
  with no create event, and the reopen showed no card, which is correct.
- I2/I3: `gh pr create` was proposed, Damaian was force-quit about 10 s into the
  pause, and the reopen showed the "After a crash" card "A pull request
  creation was in progress and its outcome is unknown", with *Check whether the
  pull request exists* and *Mark failed*; the record was `applying` and
  nothing was re-run on its own. The paused `gh` died with Damaian, so nothing
  reached GitHub.
- I4: *Check whether the pull request exists* ran `gh pr list --head`, logged
  `pull_request_search none_found`, moved the record to `not_created`, and
  said "No pull request from `rehearsal/gh-interrupt` into `main` was found, so
  it was not created. Creating it needs a new preparation and your approval
  again." No duplicate appeared.
- I5: the retry through *Create PR…* skipped the push ("The remote already has
  this commit") and created draft `#3`, the only pull request on that branch.

MCP transport (M, `rehearsal/mcp-1`, 2026-12-09), GitHub's remote MCP server
`https://api.githubcopilot.com/mcp` as server `github`, a fine-grained token
for this repository only (Pull requests read/write, Contents read) as a
Keychain reference, and `pull_request_mcp_server=github`:

- M2: the dialog read "via MCP server github" and "Transport: MCP server
  github"; the push went through `git` as before; the duplicate search found
  none, a second search ran just before creating, and draft `#4` was created,
  "Reported by MCP server github". Clicking *Create pull request* was the only
  approval: no separate tool-call prompt appeared although the server has
  `require_approval=true`.
- M3: after a restart the bar showed **Open PR #4** on `rehearsal/mcp-1`.
  `delivery_status` gets this from the transport's live `find`, here the
  server's `list_pull_requests`; that read writes no audit event by design
  (`delivery/status.rs`), so the audit log shows no search for it.
- M4: with `list_pull_requests` unticked under the server's tools
  (`mcp_server.github.tool.list_pull_requests.enabled=false`), *Create PR…* on
  `rehearsal/mcp-2` read "with no pull-request transport", "Transport: No
  transport", and "No pull-request transport: The MCP server `github` has
  `list_pull_requests` turned off. Pull requests need both
  `create_pull_request` and `list_pull_requests`. The push below still works."
  It did not fall back to `gh`, although `gh` was signed in; *Review push…*
  was still offered. Nothing was created.

Model-started (C, 2026-12-09, `deepseek-v4-flash`):

- C1 (`rehearsal/model-1`): asked to open a pull request, the model called
  `propose_pull_request`, and the "Pull request proposed" card showed the
  title, `rehearsal/model-1 → origin`, base `main` and "1 commit to push",
  with "Nothing has been pushed or published"; the bar's *Create PR…* stayed
  alongside it.
- C2: *Review push and pull request…* opened the same dialog as *Create PR…*
  with the model's title and its `## Summary` / `## Changes by area` /
  `## Validation` body; the push and the creation were separate approvals, and
  draft `#5` was created through MCP server `github`. The model's next turn
  knew the result was `#5` (and asked to run `gh pr view 5`, which hit
  problem 0).
- C3 (`rehearsal/model-2`): after correcting the model past problem 18,
  *Close without a pull request* settled the proposal `closed` and cancelled
  the task; the card read "Closed. No pull request was created from this
  card." Nothing was pushed (`ls-remote` has no `rehearsal/model-2`), no
  pull request exists for the branch, and the audit log has
  `git_push_prepared`, `pull_request_proposed` and
  `pull_request_proposal_settled closed` with no `git_pushed` or
  `pull_request_created`. The push record stays `prepared`, never applied.

After the runs (2026-12-09): `audit/events.jsonl` has no `github_pat_`,
`ghp_`, `gho_` or `ghs_` token and no body text (neither `## Changes by area`,
the Validation sentence nor the pasted test key); the pull request events
carry the body only as `bodyBytes` and `bodySha256`.

**Problems found:**

0. **Blocker, a regression in 0.88.0:** approving or rejecting any command
   proposal fails with "Can't find variable: closeApprovalMenu", and the turn
   cannot continue. The change that added *Create PR* to `app.js` lost `function closeApprovalMenu() { approvalMenu.close(); }`, but the
   command card (`resolveCommandProposal`) and the host-read card (`decide`)
   still call it. Found in C2, when the model's next turn asked to run
   `gh pr view 5 …`. Neither `node --check` nor the web lint reports an
   undeclared function, so the gate passed. **Fixed 2026-12-09**: the function is back beside
   `toggleApprovalMenu`, and `biome.json` turns on
   `correctness.noUndeclaredVariables` as an error, which flags both calls in
   the broken `app.js`, so `npm run lint:web` now fails on this kind of loss.
   Confirmed in a rebuilt app the same day: *Approve* on the waiting
   `gh pr view 5` card ran the command with no error (but see problem 17).

1. *Create PR…* appears only once the session exists: in a new session with
   no message sent there is no session id, so the bar shows nothing
   (`createPrAction` returns early). The checklist's "open a session" needs
   "and send one message".
2. An edited body is not scanned in the dialog: `secretFindings` come from the
   composed draft only, so a pasted secret shows no warning and *Create pull
   request* stays enabled.
3. The server's refusal is invisible: it is written to `.delivery-error` at the
   very bottom of the scrolling dialog, so clicking *Create pull request*
   appears to do nothing until the user scrolls.
4. The override cannot be reached for an edit: the checkbox is shown only when
   the composed draft needed it, so the refusal's "or confirm it is safe to
   publish" has no control. Safe (nothing is sent), but the checklist's
   "blocked until the override is ticked" does not hold.
5. Cosmetic: the push card lists the commit as a sibling bullet of
   "Commits (1):" rather than under it; git's push output is joined onto one
   line; the finished dialog still offers *Cancel* and an editable draft box
   (changing it after creation changed nothing on GitHub).
6. The recovery check's result is lost on the first click: the lookup runs and
   the record becomes `not_created`, but the session refresh about 3 s later
   redraws the card without the message; a second click runs the lookup again
   and only then does the message stay. On reopen the same lookup ran three
   times before anything was clicked.
7. The recovery card stays actionable once resolved: with the record
   `not_created` it still offers *Check whether the pull request exists* and
   *Mark failed* instead of closing or showing only the result.
8. While *Create pull request* is working there is no sign of it: the button
   is disabled with no spinner or "Creating…" text, and the dialog does not
   scroll to its progress or result, so it looks broken (worse with a slow
   transport; the same placement as problem 3).
9. Actions do not look clickable: *Review push…* and *Push* are plain text,
   unlike the green *Create pull request*, and so are the recovery card's
   *Inspect*, *Check whether the pull request exists* and *Mark failed*; a
   user may not know they can click them.
10. Once the pull request exists the only control left is *Cancel*, which
    reads as undoing it; a finished dialog should offer *Close* (extends the
    remark in problem 5).
11. A resolved recovery card comes back after a restart: the `gh-interrupt`
    record is `not_created`, yet on the next start the task was recovered
    again as `unknown_external_outcome` and the same "outcome is unknown"
    card reappeared, with nothing to say it was already checked.
12. Settings does not see the delivery transport's use of a server: after `#4`
    was created and found through `github`, **Settings › MCP Servers** still
    read "tools not listed yet" and "Not contacted yet" until *Check* was
    clicked, so the per-tool switches (needed for M4) were not reachable.
13. The server form shows *Command*, *Arguments* and *Environment* while the
    transport is *Remote (HTTP)*, where they do not apply.
14. Unticking a tool's *Offered* box re-renders the tool list scrolled back to
    the top, so the user loses their place in a long list (46 tools here).
15. The model-started card's *Review push and pull request…* shows no progress
    after the click: the dialog takes a moment to prepare and nothing
    acknowledges the click meanwhile, so it looks broken (the same gap as
    problem 8, on the card).
16. The *Body* box opens scrolled to its end: in C2 it showed only
    `## Validation`, so the model's `## Summary` and `## Changes by area`
    above it looked missing until the box was scrolled up. The box is three
    lines tall for a body of a dozen; it should open at the top, and be taller.
17. **An approved command proposal can run twice.** The `gh pr view 5` card
    stayed approvable after its first *Approve*, and a second click ran the
    same stored proposal again: two `stored_command_executed` events for one
    `proposalId`, the first within the task, the second with no `taskId`.
    `run_proposal` (`validation.rs`) loads and runs a stored proposal without
    checking whether it already ran, so the server does not refuse a repeat.
    Harmless for a read; a command with side effects would run twice. Not
    specific to pull requests (the same path runs every approved command
    card); the card half is problem 7's. **Fixed 2026-12-09:** `run_proposal` first claims the
    proposal (`CommandStore::claim_run`, a `create_new` marker in
    `commands/executed/`), so a repeat is refused with "has already run";
    and the reattached card leaves the sweep's list as soon as it is
    answered, so the reload no longer redraws it (spec 45 §5 records it).
    Confirmed by the owner in the 0.89.0 build on 2026-12-11: a reattached
    card approved once ran its command once, and after a restart it showed
    as answered with no *Approve*.
18. **`read_git_log` says "No commits." on a branch that has some** (spec 60,
    not this work package, but it derails C3). In a session on the main
    checkout with `rehearsal/model-2` one commit ahead of `main`, the model's
    `read_git_log` returned "No commits." twice, and the worktree listing
    compared against `rehearsal/model-2`. `log_in` (`git_service.rs`)
    defaults its base to the main worktree's branch, which in the main
    checkout is the current branch itself, so it reads the empty
    `<branch>..HEAD`. The model concluded the repository had no commits at
    all and asked whether to commit `README.md` instead of proposing the
    pull request. The default base should be the repository's base branch
    (`origin/HEAD`, as *Create PR…* already picks), and an empty range should
    name it ("No commits in `main..HEAD`"). **Fixed 2026-12-09** that way:
    `list_worktrees` and `read_git_log` default to `origin/HEAD`'s target,
    then `main`, then `master` (spec 36 D11's order), and the main worktree's
    branch only when it is not the current one; spec 60 §5.2 records it.

**Checked by an agent, 2026-12-07** (local and read-only, nothing pushed or
published):

- G5: `GH_CONFIG_DIR="$(mktemp -d)" gh auth status --hostname=github.com`
  with `gh` 2.106.0 exits **1** and prints "You are not logged into any GitHub
  hosts. To log in, run: gh auth login". 1 is neither 0 nor 127, so Damaian
  reads it as "signed out", as §7 *How `gh` is found* expects.
- `gh` discovery: `gh` is `/opt/homebrew/bin/gh`, and `zsh -lc 'command -v gh'`
  finds it, so the login shell's `PATH` reaches it; with the real
  configuration `gh auth status --hostname=github.com` exits 0 (signed in).
