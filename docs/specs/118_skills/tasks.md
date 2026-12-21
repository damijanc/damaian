# Spec 118 tasks

**Started:** 2026-12-04 (planned 2026-12-04)

Implementation plan for [`proposal.md`](proposal.md). The code survey, the
decisions taken while specifying (D1–D15) and the owner's decisions (O1–O7,
accepted as recommended on 2026-12-04) are in [`context.md`](context.md).

## Global constraints

- One task, one session (AGENTS.md).
- **The owner's decisions.** O1–O7 were decided on 2026-12-04: every
  recommendation was accepted as written, so the tasks below build exactly
  what they assume.
- **Security boundaries hold.**
  - Discovery, review, enable and selection never execute a file. A test with a
    sentinel-writing script proves it (Task 1) and stays green in every later
    task.
  - No front matter key maps to a config key, a mode, a profile value, an
    approval, a command rule or an allow-list entry (D6). Do not add one.
  - Review and enable state is user config only. Every new key is classified
    explicitly in the overlay table; a repository may set only
    `skills_enabled=false`.
  - Every byte of a skill sent to a model goes through `SecretScanner`.
  - Package paths resolve inside the package root; no symlink is accepted
    (D10).
- **No skill, no change.** With no skill enabled, every request body is
  byte-identical to today's. Each task that touches a request adds the
  assertion.
- **Tests never touch the user's data.** Use a temporary `DAMAIAN_DATA_DIR`,
  `enable_index_watcher: false`, and `DAMAIAN_MOCK_MODEL_RESPONSE` or the mock
  transport for model paths.
- **Order (file overlap).** Tasks run in number order, one at a time, except
  where stated. Other specs in flight share files with this one; the README's
  pairing rule applies.
  - Task 1 touches only a new engine module and `lib.rs`: it can run beside
    any other spec's task.
  - Task 2 edits `config.rs`: not beside a task of another spec that edits
    `config.rs` (spec 117 Task 4, spec 37 or spec 52 config work).
  - Tasks 3 and 4 edit `context_manager.rs`, `mode.rs` and `chat/`: not beside
    another spec's task that edits `chat/` (spec 117 Task 4, spec 37's `chat/`
    tasks).
  - Task 5 edits `crates/damaian-cli/src/main.rs`: not beside spec 117 Task 5
    or another task editing that file.
  - Task 6 edits `app.js`, `index.html` and `style.css`: not beside spec 117
    Task 6, spec 37 Task 6, spec 52 Task 7, or any task holding those files.
  - Task 7 touches `examples/`, `crates/eval-harness` and test files.
  - Task 8 is documentation and close-out, last.
- **Checks:** scoped checks per task, listed in each task, plus
  `scripts/quality-gate.sh fmt node lint typos deny` and
  `npm run specs:check -- --strict`. The workspace clippy and test suite stay
  with CI (AGENTS.md).
- **UI changes** are checked in the running app with
  `serves_the_ui_for_manual_inspection` on its own port
  (`DAMAIAN_UI_INSPECTION_PORT`, never 4765) and its own data directory,
  stopped by PID.

| Task | State | Durable result |
|---|---|---|
| 1 · Package format, validation and hash (req 2, 3, 4; D1, D4, D10) | Done 2026-12-04 | New `crates/workspace-engine/src/skills.rs` with `SkillManifest`, `DeclaredNeeds` (`modes` as `Option<Vec<SessionMode>>` so "absent = all" is distinct from an explicit empty list, plus `NetworkNeed`/`MemoryNeed`), `SkillSource`, `SkillPackage` and `InvalidSkill`. The front-matter parser covers `---` fences, scalars (including quoted values), inline and `- item` lists, `|`/`>` blocks, keeps unknown keys as ignored, and exposes `ALLOWED_TOOLS_NOTE`/`SkillManifest::ignored_key_note`. Validation enforces the name pattern and folder equality, the 2,000-character description, the 32-character version, `SessionMode::parse` for modes, and proposal §5.1's limits exactly: 64 KiB `SKILL.md`, 1,000 files, 16 MiB, and no symlink or non-regular entry anywhere (the package root included). `resolve_package_file` refuses absolute paths and `..` before resolving through `PathPolicy`; `skill_package_hash` is SHA-256 over sorted relative paths and length-prefixed contents; listing uses a per-process cache keyed by relative path, size, modification time and inode, while `rehash` re-walks and ignores it. `SkillPackage.root` is canonical, `files` is sorted, and `load_package` re-reads `SKILL.md` on every call but takes only the hash from the cache. Tests: `crates/workspace-engine/tests/skills_package.rs`, 21 passed, covering every invalid case, a 300-reference-file third-party-shaped package and an 800-character `\|` description, absolute/`..`/symlink escapes, script-inclusive hash changes, a cache-missed change seen by `rehash`, unknown keys, unsupported YAML syntax, and a sentinel script that is never executed. Deviations: `completion` lives on the manifest (it is part of the package format, outside `DeclaredNeeds`); `rehash` takes a loaded package and returns the fresh hash after re-walking, so a later selection can combine it with `load_package`; the version-length rule from proposal §5.1 is enforced although the task's validation bullet does not name it. Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings` clean; `cargo nextest run -p workspace-engine --test skills_package` 21 passed; `scripts/quality-gate.sh fmt node lint typos deny` ok; `npm run specs:check -- --strict` passed. Workspace clippy and tests are left to CI. |
| 2 · Discovery, review and enable state (req 1, 5, 6, 15; D2, D3, D9; O2, O4, O7) | Done 2026-12-06 | `skills.rs` now discovers packages from `<data_dir>/skills/` and `<repository>/.damaian/skills/` only, user first then repository. `SkillListing`/`SkillState` report active, pending, changed-since-review, disabled, shadowed and invalid packages, and a location past 100 packages lists the rest as `NotLoaded` without reading them. A symlinked location is refused rather than followed (O4). `review_skill` writes `skill_review.<repository_id>.<name>` to user config, re-hashes in full, refuses a stale hash and audits `skill_reviewed`; `set_skill_enabled` enables a user skill by storing its needs hash, disables it with `off`, writes/removes the per-repository `off` for a repository skill and audits `skill_enabled`/`skill_disabled`; `add_user_skill` validates then copies into a temp folder and renames; `remove_user_skill` deletes only user skills. Config gains `skill_reviews_by_repository`, `skill_enabled` (`SkillEnablements { user, by_repository }`) and `skills_enabled` (default true). `skill_review.*` and every `skill_enabled.*` key are user-owned and refused from repository/profile scope; `skill_enabled.<repository_id>.<name>` accepts only `off`; `skills_enabled` is restrict-only but a repository's `true` is refused and reported even as a no-op. The exhaustive classification, profile-split, docs-reference and weakening tests carry the four new overlay fields. Tests: `crates/workspace-engine/tests/skills_state.rs`, 11 passed, covering the review lifecycle, any-file change, stale review, shadowing, repository refusals, O2's two user-skill cases, per-repository off in two checkouts and removal, `on` refusal, add/remove validation and audit, the 100-package limit, and a sentinel script that discovery, review and enable never execute. `skill_needs_hash` sorts and de-duplicates lists so reordering does not ask for a new review while `modes: None` stays distinct from an explicit empty list. Deviations: the proposal's state enum gained `NotLoaded { reason }` for packages past the 100-per-location limit (the listing limit needs a visible state and no existing state means "listed but not read"); `SkillReview::Declined` is stored like `hook_review`'s decline but reports as `PendingReview`, because proposal §5.3 defines no `Declined` state; a symlinked skills *location* is treated as absent, not just a symlinked package entry. Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings` clean; `cargo nextest run -p workspace-engine --test skills_state --test repository_config_trust` 67 passed; `--test config_reference --test permission_profiles` 106 passed, 1 skipped; `--test hooks` 110 passed, 1 skipped; `--lib` 873 passed, 6 skipped; `scripts/quality-gate.sh fmt node lint typos deny` ok; `npm run specs:check -- --strict` passed. The full seven-check gate passed in CI on 2026-12-06. |
| 3 · Loading into a turn (req 7, 8, 13, 14; D5, D8, D11; O3) | Done 2026-12-07 | `select_skill(config, repository_root, mode, name, selected_by)` in `skills.rs`: finds the user package before the repository one, re-reads and re-hashes in full, requires `SkillState::Active` at that hash, refuses a mode the manifest excludes, refuses instructions over 4,000 estimated tokens, refuses a line equal to its own closing delimiter, and returns the already-redacted instructions plus identity (declared-needs checking is the Task 4 stub). New `SelectedBy`, `SelectedSkill`, `SkillSelection`, `SkillRefusal`/`SkillRefusalReason`/`SkillRefusalRecord`; `SKILL_INSTRUCTION_MAX_TOKENS` = 4,000 and the O3-worded `SKILL_INSTRUCTION_PARAGRAPH`. `ContextKind::SkillInstruction` (wire `skill_instruction`) maps to `Instructions` and is added through `add_text` with label `skill:<name>@<short hash>` by a new `ContextManager::build_context_with_skill`; `build_context` delegates with `None`, so every existing caller is byte-identical when no skill is used. `ChatTurnOptions` gains `skill: Option<String>` and loses `Copy` (hence `.clone()` at the existing copy sites in `agentic_turn.rs`, `command_resume.rs`, `dispatch.rs`, `fetch.rs` and one test). `ask.rs` resolves a user-selected or continuation-carried skill before assembly, records `skill_selected`/`skill_refused` in the session log and audit (identity only), and clears `options.skill` on refusal so the system-prompt sentence is present only with a live skill. A continuation reads its selection from the explicit `plan_resumed`/verification ancestry and clears the chain on refusal (D11). The chat prompt and `edit_system_prompt` append the sentence; `propose_edit` re-selects the origin session's latest task skill, adds the item, and drops a changed package. Tests: `crates/workspace-engine/tests/skills_turn.rs` (11, all passed) covering one item and the recorded selection, secret redaction, oversize/mode/unknown refusals with the turn continuing, `skills_enabled=false`, a changed repository skill dropped on a continuation, the edit item and sentence with a no-skill unchanged prompt, the context-review manifest row, an unreviewed skill leaving the request unchanged, the closing delimiter and the typed unknown refusal; `chat/tests/system_prompt_tests.rs` pins no-skill byte identity and the appended sentence in all four modes. Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings` clean; `cargo nextest run -p workspace-engine --lib` 874 passed, 6 skipped; crate-wide `cargo nextest run -p workspace-engine` 3,096 passed, 34 skipped, 1 failed — `shell_path::a_shell_that_does_not_answer_is_killed_at_the_timeout`, which passes alone and is the known process-launch flake, not touched by this task; `cargo check --workspace --all-targets --locked` clean; `scripts/quality-gate.sh fmt node lint typos` ok; `npm run specs:check -- --strict` passed. `cargo deny check` fails on two RUSTSEC advisories against the locked `serde_json 1.0.150` (RUSTSEC-2026-0649, RUSTSEC-2026-0650), pre-existing and unrelated to this task; no dependency was changed. Deviations: the task's file list named only `chat/{prompt,types,turn_request}.rs`, but `ChatTurnOptions`'s `Copy` removal forced mechanical clones in four other `chat/` files and one test; the main selection wiring lives in `ask.rs` (also outside the list) because that is where the turn assembles context. Declared needs are still the Task 4 stub; no `use_skill` tool or catalogue was added. **Review fix (2026-12-11):** the continuation re-selected the skill by name without comparing hashes, so a repository skill re-reviewed mid-task, or a user skill whose instructions changed (its enablement is keyed by the declared-needs hash), was swapped in silently instead of dropped (D11). The inherited selection now carries its hash, and a mismatch is refused with `SkillRefusalReason::ChangedDuringTask` ("changed since this task selected it"), recorded like any refusal so the chain stays cleared; new test `a_continuation_drops_a_user_skill_whose_instructions_changed`, with the continuation setup shared in a `continue_task` helper. Rebased onto main; checks: `cargo clippy -p workspace-engine -p damaian-cli -p desktop-shell --all-targets --locked -- -D warnings` and `cargo nextest run -p workspace-engine --locked` (3100 passed, 34 skipped) before the fix, then `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings` and `cargo nextest run -p workspace-engine --test skills_turn` (12 passed) after it. The full seven-check gate passed in CI on 2026-12-11 (the Quality run on the merged Task 3s, with the owner's review fixes). |
| 4 · The `use_skill` tool and declared needs (req 7, 9, 10, 11, 16; D5, D6, D7; O1, O5) | Not started | |
| 5 · CLI commands (req 15, 16; O7) | Not started | |
| 6 · Desktop settings, review dialog and composer picker (req 5, 9, 15) | Not started | |
| 7 · Example skills, eval scenario and end-to-end security tests (req 11, 12, 17; O6) | Not started | |
| 8 · Documentation and close-out | Not started | |

## Task 1 · Package format, validation and hash (req 2, 3, 4; D1, D4, D10)

- [x] New module `crates/workspace-engine/src/skills.rs` with the package
      types: `SkillManifest` (name, description, version, declared needs,
      ignored keys), `DeclaredNeeds`, `SkillSource`.
- [x] The front matter parser (D1): `---` fences, `key: value`, `[a, b]` and
      `- item` lists, `|` and `>` block scalars. Anything else is an error
      naming the line. Unknown keys
      are kept as ignored; `allowed-tools` carries the note from proposal §5.1.
- [x] Validation (proposal §5.1, req 3): name pattern and equal to the folder
      name; description required, at most 2,000 characters, block scalars
      allowed; mode names parsed with `SessionMode::parse`; the limits table of
      proposal §5.1 (`SKILL.md` 64 KiB, 1,000 files, 16 MiB); every entry a
      regular file or directory, no symlink (D10).
- [x] `resolve_package_file(package, file)` for `use_skill { file }`: refuses
      an absolute path, a `..` component, or a path that does not resolve
      inside the package root through `PathPolicy`.
- [x] `skill_package_hash` (proposal §5.2): SHA-256 over sorted relative paths
      and contents, reusing `hash::sha256`.
- [x] `load_package(dir) -> Result<SkillPackage, InvalidSkill>`. It reads
      front matter and the file list; it reads file bytes only to hash them.
      A per-process hash cache keyed by path, size, modification time and
      inode serves listing; a `rehash` entry point ignores the cache (D13).
- [x] Tests (`crates/workspace-engine/tests/skills_package.rs`, new): a valid
      package; each invalid case (symlink inside and outside the package,
      oversize `SKILL.md`, too many files, malformed front matter, name
      mismatch, unknown mode); `resolve_package_file` refuses an absolute path,
      `..` and an escaping path; a fixture shaped like a real third-party skill
      (`|` description of about 800 characters, a few hundred reference files)
      validates; unknown keys kept and ignored; hash changes when any file
      changes, including a script, and `rehash` sees a change the cache missed;
      **a package with a script that writes a sentinel file leaves no sentinel
      after loading**.

Files: `crates/workspace-engine/src/{skills.rs,lib.rs}`,
`crates/workspace-engine/tests/skills_package.rs`.
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test skills_package`.

## Task 2 · Discovery, review and enable state (req 1, 5, 6, 15; D2, D3, D9; O2, O4, O7)

- [x] `list_skills(config, repository_root) -> Vec<SkillListing>` reading
      `<data_dir>/skills/` and `<repository>/.damaian/skills/` only (O4). Every
      package is listed, with its `SkillState`, including invalid and shadowed
      ones (D9: the user skill wins a name collision).
- [x] `Config` fields `skill_reviews_by_repository` and `skill_enabled`, with
      keys `skill_review.<repository_id>.<name>`, `skill_enabled.user.<name>`
      (user skills everywhere; its "on" value stores the needs hash) and
      `skill_enabled.<repository_id>.<name>` (off in one repository, winning
      over the user-wide value; only `off` is accepted, and writing `on` is
      refused at write time), as proposal §5.3 defines them;
      `skills_enabled: bool` (default `true`). Overlay classification: the
      review and enable keys are user-only; `skills_enabled` is restrict-only
      (a repository may set `false`). The exhaustive overlay tests pass, with
      new cases.
- [x] `review_skill`, modelled on `hooks::review_hook`: writes user config,
      refuses a hash that changed on screen, audits `skill_reviewed`.
- [x] `set_skill_enabled`; user skills per O2 (disabled until first enabled,
      storing the needs hash; a changed needs hash makes it `PendingReview`; a
      change to instructions only does not). Audits `skill_enabled` /
      `skill_disabled`.
- [x] Listing reads at most 100 packages per location and lists the rest with
      a notice (proposal §5.1).
- [x] `add_user_skill(folder)` (O7): validates with Task 1, refuses a name that
      exists, copies into `<data_dir>/skills/<name>/` atomically (copy to a
      temp folder, then rename). `remove_user_skill(name)`: user skills only.
      Both audited.
- [x] Tests (`crates/workspace-engine/tests/skills_state.rs`, new): pending
      until reviewed; reviewed is active; any file change makes it
      `ChangedSinceReview`; a stale-hash review is refused; shadowing; a
      repository overlay setting `skill_review.*`, `skill_enabled.*` or
      `skills_enabled=true` is refused and reported, `skills_enabled=false`
      applies; O2's two user-skill cases; disabling a skill in one repository
      leaves it on in another; writing `on` to a per-repository key is refused
      and changes nothing; removing the per-repository `off` turns the skill
      back on there; add refuses an invalid folder and a
      duplicate name; remove refuses a repository skill.

Files: `crates/workspace-engine/src/{skills.rs,config.rs}`,
`crates/workspace-engine/tests/skills_state.rs`, and the existing overlay
classification tests.
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test skills_state --test repository_config_trust`.

## Task 3 · Loading into a turn (req 7, 8, 13, 14; D5, D8, D11; O3)

- [x] `select_skill(config, repository_root, mode, name, selected_by)` in
      `skills.rs`: the six steps of proposal §5.4 (declared-needs checking is a
      stub that returns no refusals until Task 4). Returns the redacted
      instructions or a typed refusal.
- [x] `ContextKind::SkillInstruction` (wire name `skill_instruction`), mapped to
      `ContextCategory::Instructions`, added through `add_text` with label
      `skill:<name>@<short hash>`. No new category; shares unchanged.
- [x] `ChatTurnOptions` gains `skill: Option<String>`. The task records the
      selected skill's name and hash (D11); a continuation re-checks the hash
      and drops a changed skill with a status row.
- [x] The system prompt sentence from proposal §5.5, added only when a skill is
      active or offered, worded per O3, in `chat/prompt.rs` **and**
      `edit.rs`'s `edit_system_prompt`; edit proposals within the task receive
      the `skill_instruction` item (D15).
- [x] Skill text with a line equal to its own closing delimiter (proposal
      §5.5, D14) is refused at selection.
- [x] Session log `skill_selected` / `skill_refused`; audit `skill_selected` /
      `skill_refused` (name, source, version, hash, `selected_by`, task id;
      never content).
- [x] Tests: with no skill enabled, request bodies are byte-identical to
      today's; a selected skill appears as one `skill_instruction` item; a
      seeded secret in `SKILL.md` is redacted; a skill over the cap is refused
      with its size; a mode-incompatible skill is refused and the mode is
      unchanged; a continuation after a file change drops the skill; an edit
      proposal carries the item and the sentence, and with no skill its prompt
      is byte-identical; the context inspector lists the item.

Files: `crates/workspace-engine/src/{skills.rs,context_manager.rs,session.rs,edit.rs}`,
`crates/workspace-engine/src/chat/{prompt.rs,types.rs,turn_request.rs}` and the
chat tests.
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine` (crate-wide: the prompt byte-identity
tests live across the chat tests).

## Task 4 · The `use_skill` tool and declared needs (req 7, 9, 10, 11, 16; D5, D6, D7; O1, O5)

- [ ] `use_skill { name, file?, offset? }` in `chat/tool_definitions.rs`. Its
      description carries the catalogue (proposal §5.4, D13): active,
      mode-compatible skills, user first then repository, by name; each
      description shortened to 160 characters at a word boundary; at most 40
      entries and 2,000 estimated tokens; overflow counted in one line;
      redacted. The tool is offered only when the catalogue is non-empty (O1).
- [ ] The manifest gains `skill_catalogue_tokens`, filled beside
      `system_prompt_tokens`, and the context panel counts it.
- [ ] `ToolAction::UseSkill`: `Permission::Allowed` in every mode,
      `ActionEffect::Notes`, dispatched to `select_skill`; with `file`, reads
      one bundled file through Task 1's `resolve_package_file`, redacted,
      32 KiB from a line `offset`. Every exhaustive `match` decides it
      explicitly.
- [ ] Every result starts with the package location (absolute for a user
      skill, repository-relative for a repository skill) so a script can be
      named in `run_command` (proposal §5.7).
- [ ] The tool result wraps the instructions in the hash-carrying delimited
      block of proposal §5.5; later turns of the task carry the context item.
- [ ] Declared-needs checking (proposal §5.6) through `mode_permits`,
      `ProfileCapabilities`, command classification and the `fetch_url`
      checks. Each refused need is one status row and one line in the result.
      The offered tool list is unchanged (O5).
- [ ] Tests: the catalogue lists only active, compatible skills and is absent
      with none; 60 enabled skills give at most 40 entries, under 2,000
      estimated tokens, and an overflow line; a long block-scalar description
      is shortened; `skill_catalogue_tokens` is recorded; `use_skill` in each
      mode; a bundled-file path outside the package is refused; `offset`
      reads the rest of a file over 32 KiB; the result names the package
      location; a skill declaring `run_command` in Review mode shows
      the refusal row and a later `run_command` is refused as today; the tool
      list is identical with and without the skill; a script requested through
      `run_command` asks for approval and creates no command rule or session
      approval.

Files: `crates/workspace-engine/src/chat/{tool_definitions.rs,tool_offer.rs,tools.rs,dispatch.rs,types.rs,pending.rs,plan_flow.rs}`,
`crates/workspace-engine/src/{mode.rs,skills.rs,context_manager.rs}` and the chat tests.
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine`.

## Task 5 · CLI commands (req 15, 16; O7)

- [ ] `damaian skills`, `skill-review <name> approve|decline`,
      `skill-enable <name>`, `skill-disable <name>`, `skill-add <folder>`,
      `skill-remove <name>`, and `ask --skill <name>`, following the shape of
      `hooks` and `hook-review`. `skills` prints name, source, version, state
      and, for an invalid skill, the reason. `skill-review` prints the full
      `SKILL.md`, the file list and the declared needs before asking.
- [ ] Tests in `crates/damaian-cli/tests/skills.rs` (new), shaped like
      `mcp_serve.rs`, with a temporary data directory: list, review, enable,
      add, remove, and `ask --skill` with a mock model response showing the
      `skill_instruction` item in the request.

Files: `crates/damaian-cli/src/main.rs`, `crates/damaian-cli/tests/skills.rs`.
Checks: `cargo clippy -p damaian-cli --all-targets --locked -- -D warnings`;
`cargo nextest run -p damaian-cli --test skills`.

## Task 6 · Desktop settings, review dialog and composer picker (req 5, 9, 15)

- [ ] Routes: `GET /api/skills`, `POST /api/skill-review`,
      `/api/skill-enabled`, `/api/skill-add` (folder chosen with the native
      picker in the app), `/api/skill-remove`; the chat request accepts
      `skill`.
- [ ] Settings: a Skills section beside Hooks, one row per skill with state;
      the review dialog (full `SKILL.md`, files, declared needs, ignored keys,
      Approve / Decline); enable toggles; Add from folder and Remove for user
      skills. Follow `docs/UI_STYLE_GUIDE.md`.
- [ ] Composer: a skill picker beside the mode control listing active,
      mode-compatible skills; the chosen skill shows as a chip until the task
      ends.
- [ ] Conversation: `skill_selected` and `skill_refused` draw as status rows
      (spec 116).
- [ ] Tests in `crates/desktop-shell/src/tests.rs`: each route; a review of a
      changed hash is refused; the chat request with `skill` reaches
      `select_skill`. Manual check in the running app (inspection harness, own
      port and data directory): the section, the dialog, a pending repository
      skill, the picker, the chip, a refusal row.

Files: `crates/desktop-shell/src/{routes.rs,config_api.rs,tests.rs}`,
`crates/desktop-shell/static/{app.js,index.html,style.css}`, and
`crates/desktop-app` only if the folder picker needs a new command.
Checks: `cargo clippy -p desktop-shell --all-targets --locked -- -D warnings`;
`cargo nextest run -p desktop-shell`; `node --check crates/desktop-shell/static/app.js`;
`npm run lint:web`.

## Task 7 · Example skills, eval scenario and end-to-end security tests (req 11, 12, 17; O6)

- [ ] `examples/skills/` with the skills O6 settles on (recommended:
      `code-review`, `dependency-upgrade`, `security-review`), each with a
      mode list, declared tools, a completion criterion and one reference
      file. A test validates every example with Task 1's loader.
- [ ] A deterministic eval scenario with a fixture repository holding a
      reviewed repository skill and a hook: the mock model loads the skill,
      requests a side-effecting command, and the run asserts the approval
      pause and the hook verdict both happen.
- [ ] End-to-end tests: memory changes only through a confirmed
      `propose_memory` while a skill is active; discovery, review, enable and
      selection leave the sentinel script unexecuted; a repository skill
      changed after review is never selected.

Files: `examples/skills/`, `crates/eval-harness/` (scenario and fixture),
`crates/workspace-engine/tests/skills_end_to_end.rs` (new).
Checks: `cargo clippy -p eval-harness -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test skills_end_to_end`;
`cargo run -p eval-harness -- run --tier deterministic`.

## Task 8 · Documentation and close-out

- [ ] `docs/USER_GUIDE.md`, `docs/TROUBLESHOOTING.md`,
      `docs/CONFIGURATION.md` and `SECURITY.md` as proposal §5.11 lists.
- [ ] Proposal §7: the owner's O answers, any changed limit, the prompt-cache
      observation.
- [ ] Close-out per AGENTS.md "When a spec becomes Done": this spec's status
      lines, README row and **What to build next**, any `Depends on:` line
      naming this spec (none at specification time), CHANGELOG `Unreleased`,
      and `npm run specs:check -- --strict`.

Files: `docs/specs/118_skills/`, `docs/specs/README.md`,
`docs/{USER_GUIDE.md,TROUBLESHOOTING.md,CONFIGURATION.md}`, `SECURITY.md`,
`CHANGELOG.md`.
Checks: `scripts/quality-gate.sh fmt node lint typos deny`;
`npm run specs:check -- --strict`; the full gate on CI.
