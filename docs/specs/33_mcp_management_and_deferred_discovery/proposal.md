# Feature Spec: MCP Management and Deferred Discovery

Status: Done 2026-11-30 (planned 2026-11-09; all ten tasks in [tasks.md](tasks.md); the full seven-check gate passed in CI on 2026-11-30, Quality run 46458116120)
Order: 33 of 33
Plan: `docs/PLAN/04_phase_4_customization_and_extensibility.md`, Phase 4,
Work Package 4 (Must). That directory is local-only and not committed, so the
reference is a name rather than a link; this spec is self-contained.
Depends on: [#20](../20_working_modes/proposal.md) (modes),
[#26](../26_context_assembly/proposal.md) (the context budget schemas count
against), and [#31](../31_permission_profiles/proposal.md) (the profile a server
cannot widen) — #20, #26 and #31 are built; **nothing here is unbuilt, so this
spec is ready to start**. Everything else named below is a cross-reference,
not a prerequisite.

Related spec sections: `ai_coding_assistant_specification.md` section 7.5 (model
adapter, tool calling), section 7.6 (tool and action orchestrator), section 7.8
(risk classification and approval). Related implementation specs:
[`06_mcp_support.md`](../06_mcp_support.md) (the delivered runtime this
manages), [`03_structured_tool_calling.md`](../03_structured_tool_calling.md),
[`17_durable_task_state_and_crash_recovery/proposal.md`](../17_durable_task_state_and_crash_recovery/proposal.md)
(the PID registry MCP servers are the primary client of),
[`20_working_modes/proposal.md`](../20_working_modes/proposal.md) (mode filters
MCP tools), [`26_context_assembly/proposal.md`](../26_context_assembly/proposal.md)
(the context budget this protects),
[`31_permission_profiles/proposal.md`](../31_permission_profiles/proposal.md) (the
profile that governs external writes).

## 1. Motivation

Every enabled MCP server's complete tool schema reaches every model request.

`ChatOrchestrator` builds the tool list once per turn and extends it with
`mcp.tool_definitions()` for every active server. There is no per-tool control,
no deferral, and no bound: a server exposing forty tools contributes forty JSON
schemas to every request in the session, whether the task needs them or not.

That is a direct conflict with [spec 26](../26_context_assembly/proposal.md),
which allocates context by category and accounts for every token. Tool schemas
are not part of that accounting — they arrive in the request's `tools` array
rather than as context items — so an unmanaged MCP configuration silently
consumes the window that context assembly is carefully budgeting, and the
manifest cannot even report it. The user sees a smaller file-range budget and
no explanation.

The management gaps compound it. `/api/mcp-test` tests a connection on demand
and nothing tracks health or authentication state afterwards, so a server whose
token expired presents its tools to the model and fails at call time, every
turn. Servers start eagerly. There is no way to enable one tool from a server
and not another.

And one correctness point worth stating plainly because it is easy to get wrong
in the opposite direction: a remote tool describing itself as read-only is
making an assertion about a system Damaian cannot see. Treating that claim as a
guarantee would let a remote server opt itself out of approval by describing
itself favourably.

## 2. Current State

`context.md` supersedes the line references here where the survey found them
stale; the behaviour described here is still what motivated this spec.

- **All active servers' schemas go into every request.** The turn's tool list
  is extended with `mcp.tool_definitions()` for every active server, filtering
  only browser-diagnostic servers. No per-tool selection, no deferral.
- **Server gating is a three-way intersection already.**
  `Config::active_mcp_servers` requires `mcp_enabled`, the server's own
  `enabled`, and membership of `mcp_server_allowlist` when non-empty. This
  narrowing pattern is the precedent [spec 31](../31_permission_profiles/proposal.md)
  §5.2 generalises.
- **`McpServerConfig`** carries `id`, `label`, `transport`, `command`, `args`,
  `env`, `url`, `auth_token_env`, `enabled`, and `require_approval`. Per-tool
  configuration does not exist.
- **`auth_token_env` is already a reference, not a value**: `keychain:<account>`
  or an environment variable name, matching the `model_api_key_env` rule in
  `AGENTS.md`.
- **Servers are per-turn and eager.** `build_mcp_runtime` connects lazily
  *within* a turn and tears everything down on drop, per
  [spec 06](../06_mcp_support.md) — but every active server is connected to list
  tools, whether or not a tool is called.
- **Tools are namespaced** `mcp__<server>__<tool>`, parsed by
  `parse_namespaced_tool_name`, so per-tool addressing has a naming scheme
  already.
- **`/api/mcp-test` exists** in `crates/desktop-shell/src/lib.rs` as a manual
  connection test. There is no persistent health or auth state.
- **`McpTool::to_tool_definition`** converts a discovered tool to a
  `ToolDefinition`.

## 3. Requirements

1. Add server health and authentication status; per-server enable and disable;
   **per-tool** enable and disable; approval policy per server and per tool;
   deferred tool discovery or tool search; connection diagnostics; and sanitized
   invocation history.
2. **Do not send every MCP schema in every model request.**
3. Start local servers lazily where practical.
4. Bound startup, list, and call timeouts.
5. Configured secrets never appear in model context or logs. `auth_token_env`
   holds a reference, never a value.
6. **Distinguish a remote server's read-only claim from enforced local policy.**
   A tool that says it is read-only is making an assertion, not a guarantee.
7. External writes require explicit approval unless a user profile specifically
   allows them.
8. MCP server processes are tracked and terminated by PID.

## 4. Non-goals

- Changing the MCP protocol implementation in `mcp.rs`, its transports, or its
  framing. This manages what [spec 06](../06_mcp_support.md) delivered.
- An MCP server marketplace, registry, or installer.
- Authoring MCP servers.
- Inferring what a remote tool actually does. §5.5 treats every remote tool as
  potentially side-effecting and does not attempt to classify them.
- OAuth or interactive authentication flows. `auth_token_env` continues to
  resolve a reference the user configured.
- Sandboxing MCP servers. A local stdio server runs with the user's privileges,
  as it does today; that is a much larger piece of work.
- Caching tool results.
- Per-tool risk classification comparable to `CommandPolicy`'s. §5.5 explains
  why a remote tool's risk is not locally knowable.

## 5. Design

### 5.1 Deferred discovery: a search tool instead of every schema

Requirement 2 is the work package's primary purpose. Replace the unconditional
schema dump with a two-stage surface, which is the shape MCP's own ecosystem has
converged on:

**Stage 1 — always present.** One small tool:

```text
mcp_tool_search(query: string) -> list of { name, server, one-line description }
```

Its own schema is a few hundred tokens regardless of how many servers are
configured. The model calls it when it needs a capability it does not have.

**Stage 2 — on demand.** `mcp_tool_search` returns matches with names and
one-line descriptions. Fetching a tool's full schema — and thereby making it
callable — is a second step that adds only the schemas actually needed to the
turn's tool list, from that round onward.

Two cases keep this from being a regression in usability:

- **A small configuration is not deferred.** When the total schema cost of all
  enabled tools is under a configured ceiling, they are sent directly. Deferral
  costs a round trip, and paying that to save nothing would make the common
  case — one or two servers with a handful of tools — worse. The ceiling is the
  decision point, and it is measured rather than guessed (§7).
- **Explicitly pinned tools are always sent.** A user who uses one MCP tool
  constantly should not pay a search round trip for it every turn.

Requirement 1's "deferred tool discovery **or** tool search" allows either; this
picks search because it degrades better. A model that never calls the search tool
simply has fewer capabilities that turn, whereas a discovery protocol the model
must be taught to drive fails opaquely when it does not.

**The saving must be measured, not asserted.** The acceptance criterion is a
context-size test comparing tokens with and without deferral, per the roadmap.

### 5.2 Per-tool control

`mcp_server.<server_id>.tool.<tool_name>` config keys, nested under the server
whose tools they govern, reusing `parse_namespaced_tool_name` and
`namespaced_tool_name` for the internal `mcp__<server>__<tool>` map key:

```text
mcp_server.github.tool.create_issue.enabled=false
mcp_server.github.tool.search_code.require_approval=false
```

A key is parsed by stripping the `mcp_server.` prefix, taking the field after
the last `.`, and splitting the remainder on the first `.tool.`
(`mcp_server.<server>.tool.<tool>.<field>`). A server id containing `.tool.` is
rejected, so the split is unambiguous even though server ids may otherwise
contain dots.

Requirement 1's per-tool enable and disable, with the essential property from the
roadmap's acceptance criteria: **a disabled tool is absent from the model's tool
list, not merely refused on call.** Absent is cheaper (no schema, no tokens) and
safer (the model cannot try), and it is the same principle as
[spec 20](../20_working_modes/proposal.md) §5.2 layer 1 — withholding beats
refusing.

Resolution is an intersection, following
[spec 31](../31_permission_profiles/proposal.md) §5.2: a tool is offered only if
MCP is enabled globally, the server is enabled and allowlisted, the tool is
enabled, the profile permits it, and the mode permits it. Any layer can remove;
none can add.

Unknown tools default to **enabled** for a server the user enabled — a server
that adds a tool in an update should not silently break — but a newly appearing
tool is surfaced in the server's detail view, and if its declared side-effecting
nature differs from its siblings, it is reported rather than absorbed. The
roadmap's storage section calls for re-review when requested permissions change
on update; this is that rule applied to tools.

### 5.3 Health, auth, and lazy startup

Requirements 1 and 3. Per-server state:

Added in planning (2026-11-10, [`context.md`](context.md) D5): health is held
**in memory** per shell process, keyed by repository and server, and is not
persisted — only the tool inventory (D4) is written to disk. Persisting a
per-session `Unknown`/`Failed` state would contradict its own semantics.
Refined in Task 6 (2026-11-25): since each session's work runs in a session
host process of its own ([spec 110](../110_responsive_shell_during_work/tasks.md)
Task 1b), health is held per process wherever MCP runs — in a host, that is the
session — and a reader of every session's view gathers the hosts' snapshots
(`context.md` D5 "As built").

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpServerHealth {
    /// Never contacted this session.
    Unknown,
    Ready,
    /// Reachable, but authentication failed.
    Unauthenticated,
    /// Startup, list, or call exceeded its timeout.
    Timeout,
    Unreachable,
    /// Failed repeatedly; not retried automatically this session.
    Failed,
}
```

Startup is lazy per requirement 3: a server is contacted when one of its tools is
searched for or called, not when a session opens. Combined with §5.1, a session
that never uses an MCP tool starts no MCP server at all — which is the common
case and currently costs a process spawn per enabled server.

Lazy startup interacts with health honestly: `Unknown` means "not contacted", not
"healthy". The UI distinguishes them, because a green indicator for a server
nobody has spoken to is a lie.

A server in `Failed` is not retried automatically for the rest of the session and
its tools are not offered — with the reason visible, so the user knows why a
capability disappeared rather than watching the model fail to use it. Manual
retry is one action, and `/api/mcp-test` remains the diagnostic.
Refined in Task 7 (2026-11-25): "failed repeatedly" is three failed contacts in
a row in one process; the retry (`/api/mcp-test` with `retry=true`) clears the
latch in every session's process and contacts the saved server once, and
`GET /api/mcp-health` gathers every process's view (`context.md` D5 "As
built").

### 5.4 Bounded timeouts

Requirement 4, with three separate budgets because they fail differently:

| Phase | Default | On expiry |
|---|---|---|
| Startup / connect | short | `Timeout` health, tools not offered this turn |
| `tools/list` | short | Server contributes no tools this turn |
| `tools/call` | longer | The call fails as a tool error the model can react to |

A call timeout is reported to the model as a tool error rather than failing the
turn — a remote system being slow is a normal condition the agent can work
around, and it is also, per
[spec 17](../17_durable_task_state_and_crash_recovery/proposal.md), an **unknown
outcome**: the request may have been received and acted on. A timed-out call that
could have written something is recorded as such and never automatically
retried.

### 5.5 A read-only claim is an assertion, not a guarantee

Requirement 6, and the requirement most likely to be implemented as its opposite,
because a `readOnlyHint` field in a tool descriptor is right there and trusting it
is one line of code.

**A remote tool's self-description carries no local authority.** The claim comes
from the server, the server is configured by the user but authored by someone
else, and the system it touches is one Damaian cannot inspect. A server that
wanted its writes unapproved need only describe itself as read-only.

So:

- **Every remote tool is treated as potentially side-effecting** for approval
  purposes. `require_approval` defaults to true per server and per tool.
- **A read-only claim may only lower a display emphasis, never an approval
  requirement.** It is shown to the user as *"the server describes this as
  read-only"* — attributed, not asserted — and is recorded in the invocation
  history.
- **The user may set `require_approval=false` for a specific tool** they have
  decided to trust, which is a local decision recorded in local config. That is
  the only way a remote tool becomes automatic, and it is exact-tool, mirroring
  [spec 10](../10_persistent_command_approval.md)'s exact-command rule.

Requirement 7's "unless a user profile specifically allows them" is therefore a
profile capability key ([spec 31](../31_permission_profiles/proposal.md) §5.1),
subject to that spec's rule that repository config cannot widen it: a cloned
repository cannot enable an MCP server, nor drop a tool's approval requirement.

Added in planning (2026-11-09, [`context.md`](context.md) D1): a read-only claim
no longer widens the **profile** layer. `profile_permits` refuses an MCP call
when `allow_mutating_mcp_tools` is false regardless of the claim, so a server
cannot describe itself past the user's profile restriction. It still widens the
**mode** layer (`mode.rs`), so an Ask or Review session can keep *offering* a
tool whose server describes it as read-only; offering is not approval, and the
approval decision is unchanged either way.

**A local stdio server is not safer for being local.** It runs as a child process
with the user's privileges, so a local server's tools are governed by the same
rule. Sandboxing is a non-goal, which makes the approval requirement the only
control there is.

### 5.6 Secrets

Requirement 5. `auth_token_env` already holds a reference. The additions are
about everything built around it:

- The resolved token value is used only to construct the `Authorization` header
  and is never placed in a struct that is serialised, logged, audited, or
  rendered.
- **Invocation history stores arguments and results redacted through
  `SecretScanner`**, bounded, and never the auth header.
- Connection diagnostics report the reference (`keychain:github-token`) and the
  outcome, never the value — and an authentication failure says "authentication
  failed for `keychain:github-token`", which is diagnostic without being a
  disclosure.
- Tool descriptions and schemas from a server are model context, so they pass
  through the same redaction path as other context: a server whose tool
  description embeds a credential does not get to put it in the window.

That last case is worth the line. Everything else here guards secrets Damaian
holds; this one guards against a secret arriving *from* the server.

### 5.7 Invocation history

Requirement 1's "sanitized invocation history": per call, the server, tool,
timestamp, duration, outcome, approval decision, and redacted bounded arguments
and result. Written through `AuditLog::record`, which redacts field values on
the way in, rather than a parallel log — the roadmap is explicit that the audit
log is the mechanism to reuse.

This is what makes "what has this server actually done?" answerable, which is the
question a user has after enabling something authored by a third party.

### 5.8 Process lifetime

Requirement 8. Stdio children register their PID and start time in the
[spec 17](../17_durable_task_state_and_crash_recovery/proposal.md) §5.7 registry,
are killed by PID, and are start-time-checked before killing so a recycled PID is
never someone else's process.

`AGENTS.md`'s prohibition on matching processes by name applies with force: MCP
server binaries are commonly shared with the user's other tooling, and a
name-based kill would take out their editor's language server or another client's
session.

Lazy startup (§5.3) reduces the exposure — fewer servers are started at all — but
does not remove it, since a server started for one call outlives that call within
the session.

### 5.9 UI

A servers list showing per server: label, transport, health with its distinction
between `Unknown` and `Ready`, auth reference, tool count, and enabled state.
Expanding a server lists its tools with enable and approval controls, and marks
any tool that appeared since the user last looked.

The context cost of the current MCP configuration is shown as a token figure, so
the thing requirement 2 exists to control is visible rather than inferred.

### 5.10 Documentation

`docs/USER_GUIDE.md`: managing servers and tools, what the health states mean,
why a tool the server calls read-only still asks for approval, and how deferred
discovery changes what the agent can reach. `docs/TROUBLESHOOTING.md`: reading
connection diagnostics, what each health state implies, why a tool is not
offered, where invocation history lives, and how to interpret an
authentication failure without exposing the token.

## 6. Acceptance Criteria

- With several servers configured, tokens spent on tool schemas per request are
  bounded and **measurably lower** than sending all schemas — asserted by a
  context-size test comparing both, with the measured figures recorded in §7.
- A configuration under the deferral ceiling sends schemas directly, so a small
  setup pays no search round trip.
- An explicitly pinned tool is always sent.
- A disabled tool is **absent from the model's tool list**, not merely refused on
  call.
- Tool availability is an intersection: global switch, server enabled, server
  allowlisted, tool enabled, profile, and mode. Any layer can remove a tool; no
  layer can add one — asserted per layer.
- A repository config cannot enable an MCP server or clear a tool's approval
  requirement ([spec 31](../31_permission_profiles/proposal.md) §5.2).
- A session that uses no MCP tool starts no MCP server process.
- `Unknown` health is distinguished from `Ready` in the UI and in the API.
- A server in `Failed` is not retried automatically, its tools are not offered,
  and the reason is visible.
- Startup, list, and call timeouts are each bounded and independently
  configurable.
- A timed-out `tools/call` is reported to the model as a tool error, is recorded
  as an unknown outcome, and is never automatically retried.
- A tool whose descriptor claims read-only **still requires approval**, and the
  claim is displayed as the server's assertion — asserted with a mock server
  claiming read-only on a write tool.
- Setting `require_approval=false` for one tool does not affect any other tool
  on the same server.
- A configured token value never appears in model context, logs, audit fields,
  invocation history, or connection diagnostics — asserted with a seeded fake
  token.
- A tool description arriving from a server that embeds a secret is redacted
  before entering context.
- Invocation history records server, tool, outcome, approval decision, and
  redacted bounded arguments through `AuditLog::record`.
- A newly appearing tool on an enabled server is surfaced rather than silently
  absorbed.
- No MCP server process outlives the session that started it, and a recorded PID
  whose start time no longer matches is not killed.
- Every quality-gate command from `AGENTS.md` passes, and the
  [spec 18](../18_local_evaluation_harness/proposal.md) baseline shows no
  regression and no increase in approval-policy violations.

## 7. Implementation Notes

The plan asked for four records here. Recorded in Task 10 (2026-11-30) from
the progress rows in [`tasks.md`](tasks.md) and a re-run of the measuring test
on the integrated tree; the design decisions they rest on are in
[`context.md`](context.md) D2, D4, D5, D7 and D10.

### 7.1 Token figures: schemas in full versus deferred

| Configuration | Tools | Tokens per request |
|---|---|---|
| Every schema sent in full | 60 (3 servers: 40, 15, 5) | **13,665** |
| Deferred: `mcp_tool_search` alone | 1 | **152** |
| Deferral ceiling, `mcp_deferral_ceiling_tokens` | — | **8,000** (default) |

Deferral sends about 1.1% of the full figure, a saving of 13,513 tokens on
every request of every turn in that session.

- **How it was measured.** `foundation`
  `mcp_deferral_decision_reads_the_inventory_and_measures_the_saving`: three
  fake stdio servers list 40, 15 and 5 tools shaped like an issue tracker's,
  an error tracker's and a docs server's. The full figure is D7's estimate
  (spec 26's estimator at the structured rate, over description plus
  serialized input schema) summed over every listed tool, and it equals what
  the persisted inventory records. The deferred figure is the same estimate
  over every MCP-related definition in the request of a real turn on that
  configuration (the `MockModelAdapter` captures the request), which is
  `mcp_tool_search` alone. The test asserts the deferred figure is under a
  tenth of the full one and prints both. Task 3's first figure, 125, used a
  stand-in search definition; Task 4 replaced it with the real one (152).
  Re-run on 2026-11-30 against the tree that closes the spec: the same
  figures.
- **These are estimates, not provider counts.** The test runs with no model
  provider, so the figures are the estimator's, the same estimate spec 26's
  budget uses. The structured rate has not been checked against a provider's
  own count of tool-schema tokens.
- **The ceiling.** 8,000 was chosen in planning (D2), not tuned from a
  measurement: it is well under the 60-tool configuration (13,665) and far
  over a handful of tools (the 3-tool server of the Task 9 manual check cost
  about 114 tokens). The user or admin may set it; a repository or profile may
  only lower it. Pinned tools count against it (D10).

### 7.2 Search hits: not measured

**How often a model calls `mcp_tool_search` when it needs a capability, and
how often it fails to find one, was not measured.** Every turn in the tests
and the deterministic eval tier is scripted, so the model's search behaviour
is the script's, not a model's; the eval harness has no MCP scenario in either
tier, and no live run over an over-ceiling configuration has been made. What is
missing is exactly this: a live-tier run (a real provider, a configuration
over the ceiling, and prompts that each need one MCP tool) counting turns that
searched and then called the right tool, turns that searched and gave up, and
turns that answered without searching. Until that run exists, the token saving
in §7.1 is proven and the cost it might carry in lost capability is not
known. If that run finds models do not search, the plan's rule stands: record
it before raising the ceiling.

What the deterministic tests do establish: a search finds tools by name
(weight 2) and by server id or description (weight 1), returns at most 8
matches, never matches a tool the turn could not call (off, mode, profile,
`Failed`), lists only servers of unknown cost, and a matched tool's schema is
in the next round's request and its call runs and still asks for approval
(`agent_tools`, Task 4).

### 7.3 Lazy startup

- **No server needed an early handshake, but only fake servers were tried.**
  Every test server is a `sh` script speaking stdio JSON-RPC, plus an HTTP
  server on a closed loopback port; none expected to be started with the
  session. No real third-party server was run against lazy startup.
- **Lazy startup goes further than planned:** offering a known server's tools
  under the ceiling is served from the inventory's recorded schemas, so
  offering starts nothing; only a call, or a search of a server never listed,
  starts one (Task 6). A session that uses no MCP tool starts no server, and
  `a_session_that_uses_no_mcp_tool_starts_no_server` and
  `offering_a_known_server_directly_starts_nothing` assert an empty process
  registry.
- **The cost of that:** the inventory refreshes only when the server is
  actually listed (a call, a search of an unknown server, or a manual
  Check/Retry). A server that adds or changes tools keeps its old record — and
  the model its old schemas — until then. To serve schemas without listing,
  the inventory stores each tool's `inputSchemaJson` (Task 4), which makes the
  file roughly the size of the schemas it holds; an older record without it
  makes Damaian list the server instead.
- **Found on the way (Task 6):** a stdio server that exited before answering
  was reported as a timeout; it now reads `Unreachable` with "The MCP server
  exited before answering". The HTTP transport never checked the status code;
  a 401 or 403 now reads `Unauthenticated` without the token.

### 7.4 Servers tested and `readOnlyHint`

Only Damaian's own fake servers: the `foundation` and `agent_tools` stdio
scripts (one of them claiming `readOnlyHint: true` on a tool that writes, to
prove the claim still asks), an HTTP server on a closed port, and in the Task 9
manual check a three-tool stdio server, a stdio server with a missing binary
and an HTTP server on a closed port with an environment-variable reference. No
real third-party server (GitHub, Playwright or another) was exercised, so
whether any real server declares `readOnlyHint` on a tool that writes was not
observed. The design does not depend on the answer: the claim never removes an
approval (§5.5).
