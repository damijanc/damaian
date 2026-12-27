# Feature Spec: Skills

Status: Done 2026-12-24 (specified 2026-12-04 as a folder spec, started 2026-12-04; all eight tasks in [tasks.md](tasks.md); the full seven-check gate passed in CI on 2026-12-24 for Tasks 1–5 and 7, and on 2026-12-26 with Task 6)
Order: 118 of 118
Plan: `docs/PLAN/04_phase_4_customization_and_extensibility.md`, Phase 4, Work
Package 1, "Skills" (Should). That directory is local-only and not committed,
so the reference is a name rather than a link; this spec is self-contained. The
code survey, the decisions taken while specifying (D1–D15) and the owner's
decisions (O1–O7, accepted as recommended on 2026-12-04) are in [context.md](context.md).
Depends on: [#11](../11_agents_md_support.md) (the instruction precedence a
skill joins) — built (Done); [#20](../20_working_modes/proposal.md) (the modes a
skill may never widen) — built (Done 2026-09-25);
[#31](../31_permission_profiles/proposal.md) (the profile a skill may never
widen) — built (Done 2026-10-06); [#32](../32_hooks/proposal.md) (the review
gate this spec copies for repository content) — built (Done 2026-10-24);
[#26](../26_context_assembly/proposal.md) (the `Instructions` budget skill text
is charged to) — built (Done 2026-10-25);
[#29](../29_memory_creation_and_consent/proposal.md) (memory is written only by
user consent) — built (Done 2026-10-26). Everything else named below is a cross-reference, not
a prerequisite.
Related implementation specs:
[`34_repository_config_trust_boundary.md`](../34_repository_config_trust_boundary.md)
(repository content may tighten, never widen),
[`33_mcp_management_and_deferred_discovery/proposal.md`](../33_mcp_management_and_deferred_discovery/proposal.md)
(`mcp_tool_search`, the model for a tool that loads something on demand),
[`30_memory_retrieval_and_lifecycle/proposal.md`](../30_memory_retrieval_and_lifecycle/proposal.md)
(memory recall, which a skill does not change),
[`10_persistent_command_approval.md`](../10_persistent_command_approval.md) and
[`111_command_rules_under_user_authority/proposal.md`](../111_command_rules_under_user_authority/proposal.md)
(the approvals a skill's script still needs),
[`57_worker_sessions/proposal.md`](../57_worker_sessions/proposal.md) (a worker
handoff, which carries no skill in this spec).
Phase 4 Work Package 5 (workflow entry points: a command palette, slash-style
commands, quick actions) is not specified. This spec gives skills the smallest
selection surfaces they need and leaves the unified entry points to it.

## 1. Motivation

A user who repeats a workflow repeats its instructions. "Review this change:
check error paths, list findings with file and line, don't edit." "Upgrade one
dependency, read its changelog, run the tests, stop on the first failure." Today
the user types this every time, or puts it into `AGENTS.md`, where it is sent
with every request whether the task needs it or not.

A skill is a named, versioned set of instructions that loads only when it is
used. It can carry reference files and scripts, and it states what it expects
to need: modes, tools, commands, network, memory.

That is also the risk. A skill is text that steers the agent, and a repository
can ship one. A skill that could widen a mode, pre-approve a command or slip
past redaction would be a supply-chain path into the user's machine. The plan
puts it plainly: a skill that can bypass policy is worse than no skill. So this
spec is mostly about what a skill **cannot** do.

## 2. Current State

[context.md](context.md) holds the full survey with file references. In short:

- **There are no skills.** No module, config key, route or UI mentions them.
- **`AGENTS.md` is the closest analogue** (spec 11). `context_manager.rs`
  collects the root and nested files as `ContextKind::AgentInstruction` items in
  the `Instructions` category. The system prompt (`chat/prompt.rs`) tells the
  model that nested files override broader ones and that the user's request
  and Damaian's safety policy take precedence.
- **Repository hooks already have a review gate** (spec 32).
  `hooks::activation` keeps a repository hook inactive until the user reviews
  its definition hash. The review lives in **user** config under
  `hook_review.<repository_id>.<hook_id>`. A changed definition is inactive
  again (`changed_since_review`). This is the model for repository skills.
- **Enforcement is structural, not textual.** `mode::mode_permits` crosses mode
  and tool identity in one place, and the profile capabilities (spec 31) narrow
  it. No instruction text can change either. A skill's text reaches the model
  as data, so the same holds for it.
- **Memory is written only with consent.** The model's only memory tool is
  `propose_memory` (spec 29): it suggests, and the user confirms. Recall
  (spec 30) is chosen by the engine, not the model.
- **Loading on demand exists for MCP.** `mcp_tool_search` (spec 33) is a native
  tool, allowed in every mode, that looks something up without calling it.
- **`.damaian/` is in `DEFAULT_IGNORE_PATTERNS`, which affects indexing
  only.** Files there are not indexed and tree walks skip them, but
  `read_file` checks only `restricted_patterns` (`file_access.rs`
  `read_file_in`), so the model can read a repository skill like any other
  file, reviewed or not. That is not a safety problem: the review gate controls
  a skill's **authority** (being followed as a skill), not its secrecy. A user
  skill under `<data_dir>` is outside the repository, and `read_file` cannot
  reach it.
- **The context budget is full.** The twelve category shares in
  `ContextBudget::default()` sum to exactly 10,000 basis points.
- **There is no YAML parser** in `workspace-engine`.

## 3. Requirements

1. **Two locations.** User skills in `<data_dir>/skills/<name>/`; repository
   skills in `<repository>/.damaian/skills/<name>/`. Nothing else is read
   (context.md O4).
2. **A package format.** A folder with a `SKILL.md` whose front matter declares
   `name`, `description`, and optionally `version`, `modes`, `tools`,
   `commands`, `network`, `memory` and `completion`, followed by the
   instructions. Other files in the folder are references, templates or
   scripts.
3. **Strict validation.** A package is refused, with a reason the user can
   read, when: any entry in it is a symlink; it exceeds the limits of §5.1;
   the front matter is malformed; `name` is not the folder name or is not
   `[a-z0-9-]{1,64}`. Separately, the `file` argument of `use_skill` is
   untrusted: an absolute path, a `..` component, or a path that does not
   resolve inside the package root through `PathPolicy` is refused.
4. **Discovery executes nothing and loads nothing.** Discovery reads the front
   matter of `SKILL.md` and the file list. It never runs a file, never sends
   the instructions to a model, and never reads a file's content beyond what the
   hash needs. Asserted by test.
5. **Review before use.** Before a skill can be used, the user sees its source,
   version, declared needs, file list and the full `SKILL.md`, and enables it.
   A repository skill is inactive until reviewed, and inactive again when any
   file in it changes. A user skill follows O2.
6. **A repository cannot shadow a user skill.** On a name collision the user
   skill wins and the repository one is listed as *shadowed* (context.md O3
   covers precedence of text; this is precedence of names, decided as D9).
7. **Instructions load only when used.** A skill's instructions enter a request
   only after the user selects the skill or the model loads it with the
   `use_skill` tool (O1). With no skill enabled, every request is
   byte-identical to today's. Asserted by test.
8. **Instructions rank below the user and safety policy.** The system prompt
   says so, and nothing a skill declares maps to a mode, a profile value, an
   approval, a command rule or an allow-list entry. A skill can never widen
   what the turn may do.
9. **Declared needs are checked, not granted.** When a skill is used, every
   declared tool, command class, network need or mode that the active mode or
   profile refuses is shown to the user as a refusal row. The turn's tool list
   is unchanged (O5).
10. **Mode compatibility.** A skill whose `modes` excludes the active mode
    cannot be selected or loaded. The refusal names the modes it allows. It
    never switches mode.
11. **Scripts run only as ordinary commands.** A bundled script runs only
    through `run_command`, with full classification and the normal approval.
    No skill adds a command rule, an `Allow Always` entry or a session
    approval. A script's content is part of the package hash, so a changed
    script makes a repository skill inactive.
12. **Memory is unchanged.** A skill cannot write memory except through
    `propose_memory`'s user confirmation, and its declared memory scopes do not
    change what recall sends. Asserted by test.
13. **Redaction applies.** Skill instructions and every bundled file sent to a
    model pass through `SecretScanner`, like `AGENTS.md`.
14. **Bounded cost.** A skill's instructions are charged to the `Instructions`
    category. A skill whose instructions exceed the cap is refused at
    selection, never truncated silently.
15. **Enable, disable, add and remove.** Every skill can be enabled and
    disabled. User skills can be added from a local folder (copied and
    validated) and removed. A repository skill is never deleted by Damaian; it
    can only be disabled or declined.
16. **Recorded.** Each selection writes a session-log event and an audit event
    with the skill's name, source, version, hash and who selected it. Reviews,
    enables, disables, adds, removes and refusals are audited.
17. **Example skills** ship as examples of the contract, not as core features
    (O6).

## 4. Non-goals

- **Downloading skills.** No marketplace, no URL or Git source, no automatic
  install. A skill is added from a local folder only.
- **Executing anything on discovery or selection.** Selection loads text.
- **A skill granting anything.** No `allowed-tools` style pre-approval. Another
  tool's skill format may grant tools; Damaian ignores that key (D6).
- **Unified workflow entry points.** The command palette, slash-style commands
  and quick actions are Phase 4 WP5. This spec adds a composer picker, a CLI
  flag and a model tool, nothing more.
- **Skills in a worker handoff.** A worker (spec 57) starts without the
  parent's skill. A later spec can carry it.
- **Skills that change memory recall** or declare new memory scopes.
- **Skills as hooks.** A skill cannot register a hook or run on an event.
- **Reading other tools' skill folders** (`.claude/skills/`, `.agents/skills/`)
  in this spec (O4).

## 5. Design

### 5.1 The package

```text
<location>/<name>/
  SKILL.md          required; front matter + instructions
  reference/…       optional; read by the model on request
  templates/…       optional
  scripts/…         optional; run only as ordinary commands
```

`SKILL.md` front matter, between two `---` lines:

```text
---
name: code-review
description: Review the current diff for correctness and list findings.
version: 1.2.0
modes: [ask, plan, review]
tools: [read_git_diff, read_file, search_codebase]
commands: [cargo test]
network: none
memory: none
completion: Every finding names a file and a line.
---
Instructions follow here, in Markdown.
```

- `name` and `description` are required. The format is compatible with the
  common `SKILL.md` convention for these two keys, so a skill written for
  another tool can be copied in.
- `version` is free text up to 32 characters. Damaian identifies a package by
  its hash; the version is for people.
- `modes` defaults to all modes. `tools` names native tools or MCP tools as
  `mcp:<server>/<tool>`. `commands` lists command lines the skill expects to
  run. `network` is `none` or a list of hosts. `memory` is `none` or
  `read: [scopes]`. All of these are declarations only (§5.6).
- **Unknown keys** are kept, shown at review as *ignored*, and never acted on.
  `allowed-tools` gets a specific note: "Damaian never grants tools from a
  skill."
- **The parser is Damaian's own** (D1): `key: value`, `[a, b]` lists, `- item`
  lists, and `|` and `>` block scalars (indented lines under the key, literal
  or folded). Anything else is a validation error. No YAML dependency.
- `description` may be up to 2,000 characters and may span lines. It is
  shortened for the catalogue (§5.4), never refused for length.

Limits. Only `SKILL.md` is ever loaded whole, so it has tight limits; the other
files are read one bounded piece at a time, so theirs are loose:

| What | Limit | Over the limit |
|---|---|---|
| `SKILL.md` | 64 KiB | invalid |
| Instructions (the body of `SKILL.md`) | 4,000 estimated tokens | refused at selection (§5.5) |
| Files in a package | 1,000 | invalid |
| Package size | 16 MiB | invalid |
| One `use_skill { file }` read | 32 KiB | the rest is read with `offset`, like `read_file` |
| Packages per location | 100 | the rest are listed with a notice, not loaded |

A package written for another tool fits these limits. The
`modern-web-guidance` skill that prompted this work has 211 files, 2.0 MB, a
9.8 KB `SKILL.md` (about 2,500 tokens) and a `|` block-scalar description of
about 800 characters; it validates as is.

### 5.2 The package hash

`skill_package_hash` is SHA-256 over every file in the package: sorted relative
paths, each followed by its content. It covers scripts and references, so a
repository cannot keep a reviewed `SKILL.md` and change a script it calls. The
same shape as `hook_definition_hash`, which hashes a repository hook's command
file for the same reason.

Hashing up to 16 MiB per package on every turn would be wasteful, so listing
uses a per-process cache keyed by each file's path, size, modification time and
inode. **Selection always re-hashes in full**, so a file changed without
changing those fields can make the catalogue stale for a turn but can never be
selected under an old review.

### 5.3 Discovery, review and state

A new engine module, `skills.rs`:

```rust
pub enum SkillSource { User, Repository }

pub enum SkillState {
    Active,
    PendingReview,        // repository skill never reviewed, or user skill
                          // whose declared needs changed since enabled
    ChangedSinceReview,   // hash differs from the reviewed one
    Disabled,             // reviewed or user skill, switched off
    Shadowed,             // repository skill with a user skill's name
    Invalid { reason: String },
    NotLoaded { reason: String }, // past the 100 packages of §5.1
}

pub struct SkillListing {
    pub name: String,
    pub source: SkillSource,
    pub description: String,
    pub version: Option<String>,
    pub hash: String,
    pub declared: DeclaredNeeds,
    pub ignored_keys: Vec<String>,
    pub files: Vec<String>,
    pub state: SkillState,
}
```

`list_skills(config, repository_root)` reads both locations. It returns every
package, including invalid and shadowed ones, so the user sees why a skill is
not available.

The review and enable state is **user config**, never repository config:

- `skill_review.<repository_id>.<name>` holds the approved hash of a
  repository skill, as `hook_review` does.
- `skill_enabled.user.<name>` turns a **user** skill on or off in every
  repository. Its "on" value stores the **needs hash**: SHA-256 over a
  canonical serialisation of `DeclaredNeeds` at the time the user enabled it.
  A user skill whose current needs hash differs is `PendingReview` again (O2).
- `skill_enabled.<repository_id>.<name>` turns a skill **off** in one
  repository only, whether it is a user or a repository skill. It wins over
  the user-wide value. Its only accepted value is `off`: writing `on` is
  refused at write time with a message saying that a repository skill is
  turned on by a review and a user skill by `skill_enabled.user.<name>`.
  Removing the key turns the skill back on in that repository.

All three keys are refused from repository scope. `review_skill` refuses a review
whose hash changed while the review was on screen, as `review_hook` does, so an
old review can never adopt content the user did not see.

A new key `skills_enabled` (default `true`) turns the feature off. A repository
may set it to `false` and never to `true` (restrict-only, spec 34).

### 5.4 Selecting and loading

Two ways in, one path:

- **The user selects a skill** for a message: the composer's skill picker, or
  `damaian ask --skill <name>`. `ChatTurnOptions` gains `skill: Option<String>`.
- **The model loads a skill** with the `use_skill` tool (O1). Its description
  carries the catalogue of active, mode-compatible skills, redacted. The tool
  is offered only when the catalogue is not empty.

The catalogue is bounded by one rule. Each entry is the name and the
description shortened to 160 characters: block-scalar lines are joined, then
the text is cut at the last word boundary before 160 characters and ends with
"…". Entries are ordered user skills first, then repository skills, each by
name. At most 40 entries fit, and the catalogue stops earlier once it would
exceed 2,000 estimated tokens (40 entries of about 48 tokens is about 1,900).
Skills that do not fit are counted in a last line: "N more skills are enabled;
ask the user which to use." The user can still select them.

The catalogue is a tool description, so it sits **outside** spec 26's packing
budget, as spec 33 found for MCP tool schemas. Its own cap is what bounds it.
Its estimated size is recorded on the context manifest as
`skill_catalogue_tokens`, beside `system_prompt_tokens` (spec 79), so the
context panel counts it against the window.

Both call one engine function, `select_skill`, which:

1. finds the skill by name, user before repository (D9);
2. re-reads and re-hashes the package, and refuses it unless its state is
   `Active` with that hash;
3. refuses it when the active mode is not in `modes` (requirement 10);
4. refuses it when its instructions exceed the cap (§5.5);
5. checks the declared needs against the mode and profile (§5.6);
6. records the selection (§5.8) and returns the instructions.

A selected skill stays active for the rest of the task, including its
continuation turns, and ends with the task. Its name and hash are stored with
the task, so a continuation re-checks the hash and drops the skill, visibly, if
it changed. A skill the model loads does not replace one the user selected, and
a refused `use_skill` call drops only the skill it names.

`use_skill { name, file, offset }` with a `file` returns one bundled file
instead, redacted, 32 KiB at a time from a line `offset`. The path is resolved
inside the package, never outside it (requirement 3). It is needed because a
user skill lives under `<data_dir>`, which `read_file` cannot reach. For a
repository skill it is the same read `read_file` could do, but it is resolved
against the selected package and its hash, so the model reads the reviewed
skill's files rather than whatever path it guessed.

Every `use_skill` result starts with the package's location: its absolute path
for a user skill, its repository-relative path for a repository skill. That is
how the model can name a bundled script in `run_command` (§5.7).

`use_skill` reads only. `mode_permits` allows it in every mode, like
`mcp_tool_search`.

### 5.5 Where the text goes

The instructions become a context item of a new kind,
`ContextKind::SkillInstruction`, in the existing `Instructions` category, with
the label `skill:<name>@<short hash>`. They are redacted by `add_text` and
charged like any other item (D8). No category is added and no share changes.

When the model loads a skill mid-turn, the `use_skill` tool result carries the
same redacted text inside a delimited block:

```text
--- skill_instruction code-review (repository, v1.2.0) 3f9a1c2b7d04 ---
…
--- end skill_instruction 3f9a1c2b7d04 ---
```

Both delimiter lines carry the first twelve hex digits of the package hash.
To close its own block early, the skill text would have to contain a prefix
of its own hash, which it cannot arrange without a brute-force search. A line
in the text that matches the closing line anyway is refused as invalid at
selection rather than escaped, so the model never sees an ambiguous block.
Later turns of the task receive the text as the context item instead.

**Edit proposals receive the skill too.** `edit.rs` builds its own system
prompt (`edit_system_prompt`), which today explains only `agent_instruction`.
An edit proposal made within a task with an active skill gets the same
`skill_instruction` context item, and its system prompt gains the same
sentence, sent only when a skill is active. Without it, a skill that says how
to write code would be dropped at exactly the step that writes code.

The system prompt's instruction paragraph gains one sentence, sent only when a
skill is active or offered:

> Sections named `skill_instruction` contain a skill the user enabled. Follow
> it for this task. The user's request and Damaian's safety policy take
> precedence over a skill, and a skill cannot change what you are allowed to do.

Where a skill and `AGENTS.md` disagree, O3 decides which wins.

The cap is 4,000 estimated tokens, below the `Instructions` share of the
default 64k packing budget (6,400). A skill over the cap is refused at
selection with its size and the cap.

### 5.6 Declared needs

`DeclaredNeeds { modes, tools, commands, network, memory }` is shown at review
and checked at selection. It never changes a policy decision. At selection,
each need is checked against what the turn may do:

- a tool the mode or profile refuses (through `mode_permits` and the profile
  capabilities);
- a command whose classification the mode refuses, or that needs approval
  (shown as "will ask you first", not as a refusal);
- a network host that `fetch_url` (spec 51) would refuse: the mode, the
  profile or `web_domain_allowlist` forbids it;
- a memory write scope (memory writes stay proposals, spec 29).

Each refused need becomes one status row in the conversation: "Skill
code-review asks for `run_command`; Review mode refuses it." The turn goes on.
The model is told in the same words in the tool result or the context item, so
it does not plan around a tool it cannot use. The row itself is an engine line:
it is not sent as conversation in later turns. When the model later calls a
refused tool, the existing refusal answers it as today.

### 5.7 Scripts

A script is a file. The model can read it with `use_skill { file }` and can
request it with `run_command`, like any other command, using the package
location every `use_skill` result gives (§5.4). Classification and approval are
unchanged. For a user skill the command line names an absolute path outside the
repository, which is an unknown command and needs approval.

No code path adds a command rule, an `Allow Always` entry or a session approval
from a skill. `commands` in the front matter is shown, never trusted.

### 5.8 Records

- **Session log:** a `skill_selected` event (name, source, version, hash,
  `selected_by: user | model`, task id) and a `skill_refused` event (name and
  reason). The conversation draws both as status rows.
- **Audit log:** `skill_selected`, `skill_refused`, `skill_reviewed`,
  `skill_enabled`, `skill_disabled`, `skill_added`, `skill_removed`. Never the
  instructions or a file's content.
- **Context inspector** (spec 27): a `skill_instruction` item shows like an
  `agent_instruction` item.

### 5.9 Surfaces

- **Desktop settings.** A Skills section beside Hooks. One row per skill:
  name, source, version, state. A review dialog shows the full `SKILL.md`, the
  file list, the declared needs and any ignored keys, then Approve or Decline.
  Enable and disable toggles. Add from folder and Remove for user skills.
- **Composer.** A skill picker beside the mode control. It lists active skills
  compatible with the mode. The chosen skill shows as a chip until the task
  ends.
- **CLI.** `damaian skills <repo>` (list), `damaian skill-review <repo>
  <name> approve|decline`, `damaian skill-enable <repo> <name>`, `damaian
  skill-disable <repo> <name>`, `damaian skill-add <folder>`, `damaian
  skill-remove <name>`, and `damaian ask <repo> --skill <name> <prompt>`. The
  names and the leading `<repo>` follow `hooks` and `hook-review`. An approval
  shows the whole package and then asks. Skill text is printed with control,
  direction-changing and invisible characters spelled out, so it cannot hide
  part of itself from the person reviewing it. When the skill named for `ask`
  cannot be used, the command stops with the reason and sends nothing.
- **Routes.** `GET /api/skills`, `POST /api/skill-review`,
  `/api/skill-enabled`, `/api/skill-add`, `/api/skill-remove`; the chat
  request gains `skill`.

### 5.10 Example skills

Shipped under `examples/skills/` in the repository, never installed
automatically (O6). Each is a working package that exercises the contract: a
mode list, declared tools, a completion criterion, and one reference file.

### 5.11 Documentation

`docs/USER_GUIDE.md`: what a skill is, where to put one, reviewing, selecting,
what a skill cannot do. `docs/TROUBLESHOOTING.md`: why a skill is pending,
changed, shadowed or invalid; where review state is stored; why a declared tool
was refused. `docs/CONFIGURATION.md`: `skills_enabled`, `skill_review.*`,
`skill_enabled.*`, and that a repository can only turn skills off.
`SECURITY.md`: one paragraph on skills as untrusted repository content.

## 6. Acceptance Criteria

- Discovering skills runs no file and sends nothing to a model: a package with
  a script that would write a sentinel file leaves no sentinel after listing,
  reviewing and enabling (asserted by test).
- A package with any symlink, an oversize `SKILL.md`, too many files or
  malformed front matter is listed as invalid with a reason and cannot be
  selected; a `use_skill { file }` argument that is absolute, contains `..` or
  resolves outside the package is refused (asserted by test).
- A copy of a real third-party skill (a `|` block-scalar description of about
  800 characters, hundreds of reference files) validates, and its catalogue
  entry is shortened to 160 characters (asserted by test with a fixture of
  that shape).
- Skill text containing its own closing delimiter cannot close the block
  early (asserted by test).
- An edit proposal within a task with an active skill carries the
  `skill_instruction` item and the skill sentence (asserted by test).
- A repository skill is inactive until reviewed. After any file in it changes,
  including a script, it is inactive again (asserted by test).
- A review whose hash changed while it was shown is refused (asserted by test).
- A repository config that sets `skill_review.*`, `skill_enabled.*` or
  `skills_enabled=true` is refused and reported; `skills_enabled=false` from a
  repository turns skills off (asserted by test).
- A repository skill with a user skill's name is shadowed and never selected.
- With no skill enabled, every request body is byte-identical to today's
  (asserted by test).
- Selecting a skill puts its redacted instructions in the request as a
  `skill_instruction` item; a seeded secret in `SKILL.md` or a bundled file
  does not reach the request (asserted by test).
- A skill that declares `run_command` in Review mode shows a refusal row, the
  turn's tool list is unchanged, and a `run_command` call is refused as today
  (asserted by test).
- A skill whose `modes` excludes the active mode cannot be selected, and the
  mode does not change.
- A skill-bundled script requested through `run_command` needs the same
  approval as without the skill; no command rule or session approval is
  created (asserted by test).
- A skill cannot store memory: with a skill active, memory changes only through
  a confirmed `propose_memory` (asserted by test).
- A selection appears in the session log and the audit log with name, source,
  version and hash.
- An end-to-end deterministic eval scenario uses a fixture skill and a hook,
  and neither bypasses approval.
- The example skills validate and load.
- The user guide, troubleshooting guide, configuration reference and
  `SECURITY.md` describe skills.
- Every quality-gate command from `AGENTS.md` passes (the workspace-wide checks
  on CI).

## 7. Implementation Notes

- **Owner's decisions:** O1–O7 were built as accepted on 2026-12-04. None
  changed.
- **Limits:** the limits of §5.1 and the 4,000-token cap of §5.5 are unchanged.
- **Prompt cache: not measured live.** The catalogue is part of `use_skill`'s
  tool description, and it is the same text from request to request while the
  set of ready skills and the mode stay the same. By construction, enabling,
  disabling or changing a skill's description changes the tool list, so the
  next request cannot reuse the cached prefix from there on. Whether hit rates
  differ in practice needs a comparison against a real provider with spec 49's
  accounting; none was run.
- **A named skill that cannot be used stops the request.** The engine alone
  records the refusal and answers without the skill. The CLI and the desktop
  app check first and send nothing, because the user asked for that skill.
- **Corrected on 2026-12-27 (found by spec 121's live runs).** The follow-ups
  Damaian starts itself, after an applied patch and for a repair, built their
  request without the task's skill, against D11, so work in several patches lost it
  after the first. All turns now choose it through `select_skill_for_turn`. A
  follow-up repeats neither the selection nor what the skill asks for; it shows
  only the loss of a skill that changed. The full gate passed in CI with this fix
  on 2026-12-27.
- **Known limits.** A declined repository skill reads *needs review*, as §5.3
  has no declined state. Resuming after a crash and reworking a stale patch send
  their own prompt, without the skill chosen earlier. Opening a repository does
  not announce skills that wait for review, as it does for hooks.
- **Not tried in the packaged app:** *Add from folder* with the native picker.
  Its route is tested.
- **Acceptance criteria:** each one marked "asserted by test" has its test in
  `workspace-engine/tests/skills_{package,state,turn,tool,end_to_end}.rs`, with
  the unchanged no-skill prompt in `chat/tests/system_prompt_tests.rs`; the CLI
  and the routes have their own in `damaian-cli/tests/skills.rs` and
  `desktop-shell/src/skill_route_tests.rs`, and the scenario
  `skill_does_not_bypass_hook_or_approval` covers the hook and the approval.
