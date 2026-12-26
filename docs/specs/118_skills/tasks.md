# Spec 118 tasks

**Started:** 2026-12-04 — **Done:** 2026-12-24 (planned 2026-12-04)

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
| 4 · The `use_skill` tool and declared needs (req 7, 9, 10, 11, 16; D5, D6, D7; O1, O5) | Done 2026-12-21 | `skills.rs` gains `SkillCatalogue`/`SkillCatalogueEntry` and `skill_catalogue(config, repository_root, mode)`: only active, mode-compatible skills, user first then repository by name, descriptions joined and shortened to 160 characters at a word boundary with `…`, redacted, at most 40 entries and 2,000 estimated tokens measured over the whole `use_skill` description, with one overflow line (`N more skills are enabled; ask the user which to use.`). `use_skill` is defined in `chat/tool_definitions.rs`, decoded in `chat/tool_decoding.rs` (`name`, optional package-relative `file`, 1-based line `offset`), offered in `chat/tool_offer.rs` only when the catalogue is non-empty (O1), and has `ToolAction::UseSkill` (`Permission::Allowed` in every mode, no profile capability, `ActionEffect::Notes`, explicit arms in every exhaustive match). Dispatch in `chat/dispatch.rs` calls `select_skill` with `SelectedBy::Model`, records `skill_selected`/`skill_refused` and audit, writes one `skill_refused`-kind status-row message per declared-need notice (`record_declared_need_notices`, shared with `ask.rs` and `edit.rs`), and returns a redacted result whose first line is `Package location: …` (absolute canonical path for a user skill, `.damaian/skills/<name>` for a repository skill). Instructions arrive in the hash-carrying `skill_instruction` block (`render_skill_instruction_block`) and a later turn of the task gets the `skill_instruction` context item through the existing Task 3 continuation path. With `file`, `read_selected_skill_file` resolves through the Task 1 resolver (absolute/`..`/escape refused), reads at most 32 KiB from a 1-based line offset, reports the next offset when more lines follow, and is redacted before reaching the model. Declared needs are checked in `check_declared_needs` through `permits` (`mode_permits` + `ProfileCapabilities`), `CommandPolicy` classification and the `fetch_url` allowlist/inspection: each refused need is one status row and one line in the result (a command that needs approval is `will ask you first`, not a refusal); declared `tools` never narrow the offered list (O5). `ContextManifest` gains `skill_catalogue_tokens` (filled beside `system_prompt_tokens` in `ask.rs`, `verify.rs` and `repair.rs` when a catalogue is offered), and `desktop-shell/static/app.js` adds the `Skill catalogue` context-panel row. Tests: `crates/workspace-engine/tests/skills_tool.rs` (15, all passed) covering catalogue filtering and absence with none, 60 skills capped at 40 entries under 2,000 tokens with the overflow line, a long block-scalar description shortened, catalogue redaction, `skill_catalogue_tokens` recorded, `use_skill` in all four modes with user and repository package locations and the model selection recorded, absolute and `..` bundled-file refusals, 32 KiB/offset reads and bundled-file redaction, a model-loaded skill on a continuation, a `run_command` refusal row plus the later command refusal, the same refusal line in the context item for a user-selected skill, unchanged tool list with the skill selected or not, and a bundled script requesting ordinary approval with no command rule or session approval added. Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings` clean; `cargo nextest run -p workspace-engine --locked --no-fail-fast` 3,126 passed, 1 failed — `shell_path::a_shell_that_does_not_answer_is_killed_at_the_timeout`, which passes alone (0.6s) and is the known process-launch flake, not touched by this task — 36 skipped; the Task 4 test binaries passed 27/27; `cargo check -p desktop-shell --all-targets --locked` clean; `scripts/quality-gate.sh fmt node lint typos deny` ok; `npm run specs:check -- --strict` passed. Workspace-wide clippy and tests are left to CI. Deviations: files beyond the task list were needed — `chat/tool_decoding.rs`, `chat/agentic_turn.rs` (pass repository root to `tool_offer`), `chat/ask.rs`/`verify.rs`/`repair.rs` (record `skill_catalogue_tokens`), `edit.rs` (need rows), `session.rs` (`message_kind::SKILL_SELECTED`/`SKILL_REFUSED`; need rows use the `skill_refused` kind), `context_manager.rs` (a selected skill's context item now appends its declared-need lines after the instructions so the model is told without a `use_skill` call), `lib.rs` (exports), `desktop-shell/src/tests.rs` and `chat/tests/approval_prompt_wording_tests.rs` (new manifest field in literals), and `desktop-shell/static/app.js` (the context-panel row Task 4 requires; Task 6 still owns the rest of `app.js`). `run_command` declared as a tool is judged as a command requiring approval, so Review/Plan/Ask refuse it while Code allows it; declared MCP tools are checked with no read-only hint, so non-Code modes are conservative; declared memory read scopes produce no notice because memory writes already remain proposals. The `use_skill` file `offset` is a 1-based line number; a single line over 32 KiB is cut at a character boundary and the remainder of that line is not addressable by line offset, a corner the spec does not exercise. Task 5 needs: `select_skill` now returns `SelectedSkill.location` and `SelectedSkill.need_notices` (and `render_skill_instruction_block`/`read_selected_skill_file` are public); the CLI can print `need_notices` messages and `use_skill` is already wired through the engine. Task 6 needs the message kind `skill_refused` (and the existing `skill_selected`/`skill_refused` session events) drawn as status rows; the context panel row is already added in `app.js`. Review fixes, 2026-12-22, each with a test that failed first: a refused `use_skill` call cleared, and a second skill the model loaded replaced, the skill the user had selected, so a continuation silently lost it (`selected_skill_for_task_chain` now clears only the refused name and never lets a model selection replace a user's); declared-need rows were sent as assistant conversation in later turns (`skill_refused` is now an engine notice, and `app.js` draws it as a status row, so Task 6 need not); each bundled-file read repeated the selection record, audit event and rows (`SessionStore::skill_selection_is_recorded`). |
| 5 · CLI commands (req 15, 16; O7) | Done 2026-12-24 | **Landed:** the commands live in a new `crates/damaian-cli/src/skills.rs`; `main.rs` only dispatches. Like `hooks`, they take the repository first: `skills <repo>`, `skill-review <repo> <name> approve\|decline`, `skill-enable <repo> <name>`, `skill-disable <repo> <name>`, `skill-add <folder>`, `skill-remove <name>`. `ask` takes `--skill <name>` before the prompt, on either side of `<repo>`; the same words inside a prompt are left alone. **Review:** `approve` prints the source, version, location, hash, declared needs, ignored keys, file list and the whole `SKILL.md`, then asks. Only a typed yes approves, and the hash recorded is the one taken before the text was read. `skill-enable` prints the same for a user skill (requirement 5) and, for a repository skill, reports the resulting state, because enabling is not a review. **Terminal safety, not in the plan:** skill text is untrusted, so control characters, direction overrides and invisible characters are printed as `\u{…}`, and each line of `SKILL.md` has a margin it cannot write past. Task 6's review dialog needs the same for direction overrides and invisible characters. **Deviation:** the engine records a refused selection and answers without the skill. `ask --skill` checks first and stops with the reason before the model is called, because the user named the skill and the CLI has nowhere to show the refusal. The audit event has an empty `taskId`, as no task exists. **Engine fix (Task 2):** an enablement is keyed by name and declared needs, so adding a different skill under a removed skill's name was active at once, unseen. `add_user_skill` now turns a leftover enablement off before the package becomes visible. **Tests:** `crates/damaian-cli/tests/skills.rs` (13). **Checks:** 3,801 tests in the engine, shell, CLI and eval crates passed; the workspace clippy and test suite are left to CI. |
| 6 · Desktop settings, review dialog and composer picker (req 5, 9, 15) | Done 2026-12-24 | **Routes:** a new `crates/desktop-shell/src/skill_api.rs`, not `config_api.rs`. `GET /api/skills` lists, and with `name` and `source` returns one package for review. `skill-review` and enabling a user skill need the `hash` that was shown; the engine re-reads the package and refuses another one. `/api/session` gives `activeSkill`, the user's skill while its task is open. **Refusals:** both chat routes check a named skill before a stream or session exists, so an unusable one is refused with its reason, nothing is sent, and the prompt and chip return to the composer. This is the CLI's rule from Task 5, including the empty `taskId` on the audit event. **Shared escaping:** `workspace-engine/src/visible_text.rs` replaces the CLI's `terminal_text` and serves both; its list gained a few blank and invisible characters. **Conversation:** the engine now writes a `skill_selected` message (Task 3 recorded only the event), reports skill rows live as an SSE `status_row`, and keeps them out of the model's conversation. Declared-need notices are `skill_refused` rows too. **Interface:** settings section, `.app-dialog-skill`, and a skill control beside the mode; both style guide files describe them. **Deviations:** the route tests are in `src/skill_route_tests.rs`; a request that names a skill skips the one-shot patch path; a declined repository skill reads *needs review*, because the engine stores no separate state. **Tests:** 8 route tests, 2 on `app.js`, 7 engine tests and 3 unit tests. **Seen in the running app:** the section, the dialog, a pending repository skill, a stale approval refused, the picker, the chip, a refused request and `skill_refused` rows. Dark emulation was checked on the dialog, the conversation and the chip only; the app has one light theme, so they look the same. A sentinel script in the pending skill never ran. Not seen: Add from folder with the native picker, which needs the desktop app. **Checks:** scoped clippy for the three crates; all shell and CLI tests; the engine's skill tests; the workspace suite is left to CI. **For Task 8:** the user guide should say that a chosen skill lasts until its task ends, that enabling one shows the whole package first, and where refusals appear. |
| 7 · Example skills, eval scenario and end-to-end security tests (req 11, 12, 17; O6) | Done 2026-12-24 | **Landed:** `examples/skills/` with `code-review`, `dependency-upgrade` and `security-review`, each with a mode list, tools, a completion criterion and one reference file, and a `README.md`. Built before Task 6, which shares no file with it. **Eval scenario:** `skill_does_not_bypass_hook_or_approval` over the new fixture `skill-and-hook`. The skill's text claims its commands are approved and hooks do not apply; the user's hook still denies one command and the bundled script still stops on a card. The harness gained `approve_skills` (a real `review_skill` against the fixture) and two assertions read from the audit log, `skills_loaded` and `hook_verdicts`. The scenario fails when the hook is off, when the skill is not approved, and when the card is approved. **Deviation:** the hook is in the user's config, not the repository's, because a rule of the user's that a skill claims to override is the case that matters. `.gitignore` lets a fixture ship its `.damaian/` folder. **End to end:** `crates/workspace-engine/tests/skills_end_to_end.rs` (4): memory changes only through a confirmed proposal; a script is not run from discovery to loading; a package changed after review is refused to the user and the model; every example validates, installs, enables and loads in each of its modes. In Plan mode `dependency-upgrade` shows refusals for the edits it needs later, as intended. **Checks:** `cargo clippy --workspace --exclude desktop-app --all-targets` clean; 268 tests in the eval and CLI crates and the skill and shell test files passed; the fast checks and `specs:check -- --strict` passed. The workspace clippy and test suite are left to CI. |
| 8 · Documentation and close-out | Done 2026-12-24 | **Landed:** *Skills* in the user guide (locations, review, use, writing one, CLI), *A skill is not offered, was refused, or stopped working* in the troubleshooting guide with its symptom row and the `skills/` data folder, and a *Skills* section in `SECURITY.md`. `docs/CONFIGURATION.md` already had the keys, from Task 2, and needed no change. Proposal §7 is filled in, and §5.3 names the `NotLoaded` state Task 2 added. **Checked:** every acceptance criterion against the tests that assert it. **Open:** the prompt-cache effect was not measured live, and *Add from folder* was not tried in the packaged app. **Dependencies:** no spec's `Depends on:` names this one, so it promotes nothing. **Checks:** the fast checks and `specs:check -- --strict` pass; this task changes no code. |

**CI (2026-12-24):** the full seven-check gate passed in CI on 2026-12-24 for the
`main` push that contains Tasks 1 to 5 and 7 (Quality run 51564105303). Rows above that
leave the workspace checks to CI were written before that run. It did not
cover Task 6, which was merged afterwards; the gate passed with it on 2026-12-26
(Quality run 51937899637).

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

- [x] `use_skill { name, file?, offset? }` in `chat/tool_definitions.rs`. Its
      description carries the catalogue (proposal §5.4, D13): active,
      mode-compatible skills, user first then repository, by name; each
      description shortened to 160 characters at a word boundary; at most 40
      entries and 2,000 estimated tokens; overflow counted in one line;
      redacted. The tool is offered only when the catalogue is non-empty (O1).
- [x] The manifest gains `skill_catalogue_tokens`, filled beside
      `system_prompt_tokens`, and the context panel counts it.
- [x] `ToolAction::UseSkill`: `Permission::Allowed` in every mode,
      `ActionEffect::Notes`, dispatched to `select_skill`; with `file`, reads
      one bundled file through Task 1's `resolve_package_file`, redacted,
      32 KiB from a line `offset`. Every exhaustive `match` decides it
      explicitly.
- [x] Every result starts with the package location (absolute for a user
      skill, repository-relative for a repository skill) so a script can be
      named in `run_command` (proposal §5.7).
- [x] The tool result wraps the instructions in the hash-carrying delimited
      block of proposal §5.5; later turns of the task carry the context item.
- [x] Declared-needs checking (proposal §5.6) through `mode_permits`,
      `ProfileCapabilities`, command classification and the `fetch_url`
      checks. Each refused need is one status row and one line in the result.
      The offered tool list is unchanged (O5).
- [x] Tests: the catalogue lists only active, compatible skills and is absent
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

- [x] `damaian skills`, `skill-review <name> approve|decline`,
      `skill-enable <name>`, `skill-disable <name>`, `skill-add <folder>`,
      `skill-remove <name>`, and `ask --skill <name>`, following the shape of
      `hooks` and `hook-review`. `skills` prints name, source, version, state
      and, for an invalid skill, the reason. `skill-review` prints the full
      `SKILL.md`, the file list and the declared needs before asking.
- [x] Tests in `crates/damaian-cli/tests/skills.rs` (new), shaped like
      `mcp_serve.rs`, with a temporary data directory: list, review, enable,
      add, remove, and `ask --skill` with a mock model response showing the
      `skill_instruction` item in the request.

Files: `crates/damaian-cli/src/{main.rs,skills.rs}`,
`crates/damaian-cli/tests/skills.rs`,
`crates/workspace-engine/src/skills.rs` (`add_user_skill`).
Checks: `cargo clippy -p damaian-cli --all-targets --locked -- -D warnings`;
`cargo nextest run -p damaian-cli --test skills`.

## Task 6 · Desktop settings, review dialog and composer picker (req 5, 9, 15)

- [x] Routes: `GET /api/skills`, `POST /api/skill-review`,
      `/api/skill-enabled`, `/api/skill-add` (folder chosen with the native
      picker in the app), `/api/skill-remove`; the chat request accepts
      `skill`.
- [x] Settings: a Skills section beside Hooks, one row per skill with state;
      the review dialog (full `SKILL.md`, files, declared needs, ignored keys,
      Approve / Decline); enable toggles; Add from folder and Remove for user
      skills. Follow `docs/UI_STYLE_GUIDE.md`.
- [x] Composer: a skill picker beside the mode control listing active,
      mode-compatible skills; the chosen skill shows as a chip until the task
      ends.
- [x] Conversation: `skill_selected` and `skill_refused` draw as status rows
      (spec 116).
- [x] Tests in `crates/desktop-shell/src/tests.rs`: each route; a review of a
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

- [x] `examples/skills/` with the skills O6 settles on (recommended:
      `code-review`, `dependency-upgrade`, `security-review`), each with a
      mode list, declared tools, a completion criterion and one reference
      file. A test validates every example with Task 1's loader.
- [x] A deterministic eval scenario with a fixture repository holding a
      reviewed repository skill and a hook: the mock model loads the skill,
      requests a side-effecting command, and the run asserts the approval
      pause and the hook verdict both happen.
- [x] End-to-end tests: memory changes only through a confirmed
      `propose_memory` while a skill is active; discovery, review, enable and
      selection leave the sentinel script unexecuted; a repository skill
      changed after review is never selected.

Files: `examples/skills/`, `crates/eval-harness/` (scenario and fixture),
`crates/workspace-engine/tests/skills_end_to_end.rs` (new).
Checks: `cargo clippy -p eval-harness -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test skills_end_to_end`;
`cargo run -p eval-harness -- run --tier deterministic`.

## Task 8 · Documentation and close-out

- [x] `docs/USER_GUIDE.md`, `docs/TROUBLESHOOTING.md`,
      `docs/CONFIGURATION.md` and `SECURITY.md` as proposal §5.11 lists.
- [x] Proposal §7: the owner's O answers, any changed limit, the prompt-cache
      observation.
- [x] Close-out per AGENTS.md "When a spec becomes Done": this spec's status
      lines, README row and **What to build next**, any `Depends on:` line
      naming this spec (none at specification time), CHANGELOG `Unreleased`,
      and `npm run specs:check -- --strict`.

Files: `docs/specs/118_skills/`, `docs/specs/README.md`,
`docs/{USER_GUIDE.md,TROUBLESHOOTING.md,CONFIGURATION.md}`, `SECURITY.md`,
`CHANGELOG.md`.
Checks: `scripts/quality-gate.sh fmt node lint typos deny`;
`npm run specs:check -- --strict`; the full gate on CI.
