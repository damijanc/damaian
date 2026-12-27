# Spec 121 tasks

**Planned:** 2026-12-24
**Started:** 2026-12-24 — **Done:** 2026-12-27

Implementation plan for [`proposal.md`](proposal.md). What exists today and the
decisions (O1–O4, D1–D11) are in [`context.md`](context.md).

## Global constraints

- One task, one session (AGENTS.md).
- **Spec 118's rules do not change.** A copy is an ordinary user skill. No new
  skill source, state, precedence or permission.
- **Nothing shipped runs.** Listing, showing, adding, replacing and revealing a
  skill never execute a file.
- **No popular skill turned on → byte-identical requests.**
- **No path from the window.** Routes take a skill name and the hashes that were
  shown.
- Text from a package enters the DOM through `textContent`.
- **Tests use their own data directory,** never the user's.
- **Order.** 1, then 2 and 3 in either order, then 4, then 5. Tasks 1–3 do not
  touch `app.js`, the shell or `config.rs`. Task 4 edits `app.js`, `index.html`,
  `style.css`, `routes.rs` and the shell's `lib.rs`, so it never runs beside #54 Task 7, #117 Task 6 or
  any task of #119 or #120.
- **Checks:** the scoped checks listed in each task, plus
  `scripts/quality-gate.sh fmt node lint typos deny`,
  `cargo clippy -p <crate> --all-targets --locked -- -D warnings` for each crate
  touched, and `npm run specs:check -- --strict`. The workspace clippy and test
  suite stay with CI (AGENTS.md).

## Progress

| Task | State | Durable result |
|---|---|---|
| 1 · Shipped packages in the engine (req 3–8, 11, 12) | Done 2026-12-24 | `popular_skills.rs`, with `code-review` as the first package. `build.rs` packs every file under `popular_skills/`, hidden ones left out, so Tasks 2 and 3 add a folder and one entry in `ORIGINS`; a test fails if either is missing. `add_user_skill` and `add_popular_skill` publish through `publish_user_skill`. For Task 4: `add_popular_skill` leaves the copy off, so the route follows it with `enable_shown_user_skill` and the same hash; `newer_popular_version` gives the dialog its file lists, `edited` and both hashes. Shipped packages are checked and hashed once per process. Deviation: `replace_with_popular_skill` also refuses a copy without a record. Local checks: clippy for `workspace-engine` clean, 113 skill tests in three crates pass; three deliberate faults (enablement not renewed, `.DS_Store` counted, late edit not checked) were each caught. Workspace clippy and tests are left to CI |
| 2 · The two Superpowers skills and `write-a-skill` (req 13–15) | Done 2026-12-26 | Adapted from Superpowers 7.1.0, downloaded for this with the owner's OK; it differs from 7.0.2 only in a few lines of `systematic-debugging`. Both keep their method and gain a section "Working in Damaian": the test and the code are two patches, because the user reviews each; "delete it" never means the user's code; diagnostic output is a temporary patch. All three work in Code mode only, because the other modes refuse the edits they need. `write-a-skill` was tested through a turn: its own example is proposed with `propose_patch`, applied, listed as needing review and approved. The acceptance 7 test covers every shipped package, so Task 3 is checked by it as soon as it adds one; it also wants each reference file named in `SKILL.md`. Local checks: clippy for `workspace-engine` clean, 92 engine skill tests pass. No skill was tried with a live model yet (Task 5) |
| 3 · `web-guidance` (req 13–15) | Done 2026-12-26 | 209 guides of Modern Web Guidance 1.0.5, downloaded with the owner's OK, imported by `scripts/import-web-guides.mjs`; 76 of them are changed and say so. The script writes nothing if a reference is unknown, leads to a left-out topic or has a new form (tried with all three). **The licence differs from what this spec said:** the guides are CC BY 4.0, only the project's code is Apache-2.0, so `LICENSE` states both and the table says `CC-BY-4.0, code Apache-2.0`. A test reads every guide to the end in parts and compares it with the file. It found that the secret filter would hide two sample tokens in `js`; the script renames them and the filter is unchanged. `SKILL.md` is 8 KB, about 2,000 tokens. The package is 2,129,234 bytes, the other four together about 51 KB. **For Task 4:** the size of the programs is measured there, because the linker drops the packages until the shell and the command line use them. Local checks: clippy for `workspace-engine` clean, 94 engine skill tests pass. Not tried with a live model yet (Task 5) |
| 4 · Settings, dialog, routes and command line (req 1, 2, 5–12, 16) | Done 2026-12-26 | **Routes:** `source=popular` on `/api/skills`, and `skill-popular-add`, `-replace`, `-keep` and `skill-reveal` in `skill_api.rs`. A user skill's row also carries `fromPopular`, which decides the question on **Remove**; the engine's `PopularSkillListing` gained `copied` for it, and `user_skill_folder` finds the folder to reveal. **Interface:** today's dialog with two more purposes; a newer version has **Cancel** (focused), **Keep mine** and **Use new version**. After a change focus goes to the skill's row, and after **Remove** to its row under **Popular skills**. **Command line:** `skills` lists the popular ones last; `skill-add --popular <name>` adds one, off. **Looked at** in the running app: turning on by keyboard, the 212 files of `web-guidance`, an edited copy with a newer version, keep, replace, remove, a repository skill of the same name, a narrow window. There is no dark theme, so the plan's "both themes" did not apply. **Show in Finder** was tested with a replaced launcher only, and **Add from folder** still needs the packaged app. **Size:** release builds are now 20,254,544 bytes for `damaian` (+2.29 MB) and 26,600,720 for `damaian-desktop-shell` (+2.52 MB), against the sizes from before Task 1; the packages are 2.18 MB of that, and the shell also gained the first part of #120. Local checks: clippy for the three crates is clean; the full seven-check gate passed on 2026-12-26 |
| 5 · Live runs, documentation and close-out | Done 2026-12-27 | All five skills were used on a real task with a live model ([results](#live-runs-2026-12-27)). **The runs found a defect of spec 118:** a chosen skill was lost after the first applied patch; fixed in the engine with three tests. Two skill texts were corrected. User guide, troubleshooting and security pages updated. Not tried in the packaged app: **Show in Finder** and **Add from folder**. The full seven-check gate passed on 2026-12-27 |

**CI (2026-12-26):** the full seven-check gate passed in CI for the `main` push that
contains Tasks 1 to 3 (Quality run 51937899637). Rows above that leave the workspace
checks to CI were written before that run.

**CI (2026-12-27):** the full seven-check gate passed in CI for the `main` push that
contains all five tasks and the fix for #118 (Quality run 52079003593).

## Task 1 · Shipped packages in the engine (req 3–8, 11, 12)

Files: `workspace-engine/src/{popular_skills,skills,lib}.rs`,
`workspace-engine/popular_skills/`, `examples/skills/`,
`workspace-engine/tests/skills_end_to_end.rs`.

- [x] Move `code-review` from `examples/skills/` to `popular_skills/`, unchanged.
      Correct what refers to it: the examples' README, the tests, and in
      `docs/USER_GUIDE.md` "Three working examples" and the `skill-add` command.
- [x] The table of proposal §5.1, and a test that fails when a file in
      `popular_skills/` is not in it.
- [x] One hash function for a folder and a shipped package.
- [x] `list_popular_skills`, `read_popular_skill`, `add_popular_skill`,
      `replace_with_popular_skill` and keeping one's own version (§5.2). Split
      `add_user_skill` so both ways of adding publish through the same code.
- [x] `.popular.json` (§5.3), written with a temporary file and a rename.
- [x] Tests: acceptance 1–6 in the engine, with a second made-up shipped version
      for acceptance 5, one with the same needs and one with others. One general
      test validates every shipped package, so Tasks 2 and 3 are covered as soon
      as they add one.

Checks:
`cargo nextest run -p workspace-engine -p damaian-cli -p desktop-shell -E 'binary(/skill/) + test(/skill/)'`
(a plain `skill` filter misses tests in the skill test files that do not have the
word in their name).

## Task 2 · The two Superpowers skills and `write-a-skill` (req 13–15)

Files: `workspace-engine/popular_skills/{test-driven-development,systematic-debugging,write-a-skill}/`,
the table.

- [x] Ask the owner first: download the latest Superpowers release, or use the
      copy of 7.0.2 that is on their Mac (they know where). Record the version in
      `SOURCE.md`, and read what changed since the version this spec looked at.
- [x] Adapt both as proposal §4 says, with `modes`, `tools` and `completion` in
      the front matter that fit Damaian. Each keeps its method and loses only what
      does not apply here. List the changes in `SOURCE.md`.
- [x] Write `write-a-skill`: the questions, the package format, the limits, a good
      description (the model sees the first 160 characters), and where the draft
      goes. Check with a test that a patch creating
      `.damaian/skills/<name>/SKILL.md` applies and that the skill is then listed
      as needing review.
- [x] Tests: acceptance 7 for these three.

Checks: `cargo nextest run -p workspace-engine skill`.

## Task 3 · `web-guidance` (req 13–15)

Files: `scripts/import-web-guides.mjs`,
`workspace-engine/popular_skills/web-guidance/`, the table, `_typos.toml`.

- [x] The import script: takes the folder of an unpacked release, leaves out the
      two topics, rewrites the `npx … retrieve` references to files in the
      package, puts the "changed by Damaian" notice in each changed file, and
      prints the guide list by topic. A reference it cannot resolve is an error,
      except to a topic that was left out, whose sentence it reports for a person
      to fix.
- [x] `SKILL.md`, written by hand: when to use it, the guide list, how to read a
      long guide in parts, how to treat browser support, and what to say about the
      guides that were used. Under 4,000 tokens.
- [x] `LICENSE` and `SOURCE.md`; ask the owner about the source as in
      Task 2 (the copy on their Mac is 1.0.1).
- [x] Exclude the guides from `typos`, with the reason. They are somebody else's
      text.
- [x] Record what the package adds to `damaian` and `damaian-desktop-shell`.
      Done in Task 4: neither program contains the packages until it uses them.
- [x] Tests: acceptance 7 for this package, and reading its longest guide to the
      end in parts.

Checks: `cargo nextest run -p workspace-engine skill`; `npm run lint:web`.

## Task 4 · Settings, dialog, routes and command line (req 1, 2, 5–12, 16)

Files: `desktop-shell/src/{skill_api,routes,lib,skill_route_tests}.rs`,
`desktop-shell/static/{app.js,index.html,style.css}`,
`damaian-cli/src/{skills,main}.rs`, `docs/UI_STYLE_GUIDE.md`.

- [x] The routes of proposal §5.4, each requiring the API token like the others.
- [x] The two lists, **Turn on…**, **Show in Finder**, the newer-version line and
      its dialog, and the changed question on **Remove**.
- [x] After turning one on, focus goes to its row in **Your skills**, and the
      message says that it is on and can be edited.
- [x] `damaian skills` and `skill-add --popular`.
- [x] Tests: the routes for acceptance 1, 4, 5, 6 and 8, with the Finder launch
      behind a function a test can replace, and the CLI commands.
- [x] Look at it in the running app with `serves_the_ui_for_manual_inspection` on
      its own port (`DAMAIAN_UI_INSPECTION_PORT`, never 4765) and its own data
      directory, stopped by PID: a narrow window, keyboard only, the
      long file list of `web-guidance`. (There is no dark theme to look at.)
- [x] Record what the packages add to `damaian` and `damaian-desktop-shell`
      (acceptance 10): before, release builds of 17,964,672 and 24,083,056 bytes.

Checks: `cargo nextest run -p desktop-shell skill`;
`cargo nextest run -p damaian-cli skill`.

## Task 5 · Live runs, documentation and close-out

- [x] One real task per skill with a live model, run by the owner or with their
      OK (it uses their key), in a scratch repository and its own data directory.
      For `web-guidance`, note which guides the model read. Record the results
      here and fix the texts where the model did not follow them.
- [x] `docs/USER_GUIDE.md` "Skills": the popular list, making one your own, newer
      versions, and "Damaian reads no other folder, and downloads no skills",
      which stays true. `docs/TROUBLESHOOTING.md`: what to do when an edited copy
      no longer loads. `SECURITY.md` "Skills": what ships and that it is off.
- [x] `CHANGELOG.md`: remove the Unreleased item.
- [x] Status line, README row, "What to build next", header dates and this table.
- [x] Record the gate result for Tasks 4 and 5: the full seven-check gate passed on
      2026-12-27.

### Live runs (2026-12-27)

DeepSeek `deepseek-v4-flash`, with the owner's OK and key, through the shell's own
routes in scratch repositories with their own data directory. All five were turned
on. Patches were applied as proposed; only read-only and test commands were
approved.

| Skill | Task | Files read from the skill | Result |
|---|---|---|---|
| `code-review` | Review a change with two planted bugs | `reference/checklist.md` | Followed. Found both (a price that became a fraction, an average over lines instead of units) and a division by zero on an empty cart, each with file, line, input and smallest fix; read the caller; said what has no test |
| `systematic-debugging` | A test that fails because another one changes shared defaults | none | Followed. Reproduced the failure first, named the cause (the defaults were changed in place) rather than the test order, one-line fix, tests run again and passing; pointed out the list that is still shared |
| `web-guidance` | Ask before deleting a note | `guides/ui-components/dialog.md`, `guides/ui-behaviors/prevent-page-scroll-under-modal-dialog.md` | Followed, once chosen by the model itself and once by the user: a native modal dialog, **Cancel** focused, no hand-made focus trap |
| `test-driven-development` | Show hours in a duration | `writing-good-tests.md` | Not followed at first, see below. After the fix, twice: the test alone, seen to fail, the code, seen to pass, task complete |
| `write-a-skill` | Turn changelog habits into a skill | none | Followed: two questions, one patch with a valid package that is listed as needing review, and how to turn it on |

What the runs changed:

- **A chosen skill was lost after the first applied patch.** The follow-ups Damaian
  starts itself, after an applied patch and for a repair, built their request
  without it, although spec 118 D11 says it lasts for the task. So the model wrote
  the code without running the test. Fixed in the engine:
  `select_skill_for_turn` is now shared by all three; three tests in
  `skills_turn.rs`.
- `test-driven-development` now says that a test and its code are one plan step.
  As a step of its own, a failing test never finishes, and the final check never ran.
- `write-a-skill` now ends the patch's summary with "Not used until you approve
  it", where the user reads it beside the buttons.
