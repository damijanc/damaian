# Spec 122 tasks

**Planned:** 2026-12-27
**Started:** 2026-12-27 — **Done:** 2026-12-29

Implementation plan for [`proposal.md`](proposal.md), whose design the owner
approved on 2026-12-27. What exists today and the decisions D1–D21 are in
[`context.md`](context.md).

**Goal:** Damaian finds out how a project is installed, started and checked, runs
those checks, and reports each part of the project honestly.

**Approach:** the repository map learns subprojects. A collector reads declared
facts without a model. When a task first changes a subproject, a short step gives
the facts to the model, which proposes a setup through a tool. The engine verifies
each command's source and stores the setup. Verification and the completion gate
then read that setup through the declared floor that spec 109 built.

## Global constraints

- One task, one session (AGENTS.md). Agents do not commit or push unasked.
- **Nothing is tested before the first change.**
- **A setup authorises nothing.** Every command goes through the command policy,
  each time. No task widens an allow-list or lowers a risk class.
- **A single repository without a setup behaves as today:** its requests to the
  model stay byte-identical, except for what Task 2 corrects and the moment a
  setup is worked out.
- No subproject wording appears for a single repository, also with another one
  nested in it.
- Text from a repository (notes, sources, commands) is data in the prompt and
  enters the DOM through `textContent`.
- No value from a Compose or `.env` file reaches the facts, a setup or the audit
  log.
- The gate and recovery read only stored state. They never collect facts, call a
  model or store a command proposal.
- **Nothing half-built reaches a user.** The setup step stayed off, behind one
  constant that tests could turn on, until the end of Task 8. Before that it would
  cost a request that brings nothing, or report stopped containers as a failure.
- **Tests never start a real container.** A fixture puts a scripted `docker` in a
  folder of its own at the front of `PATH`.
- Never name the owner's own projects or workspaces.
- **Checks:** those named in each task, plus
  `scripts/quality-gate.sh fmt node lint typos deny`,
  `cargo clippy -p <crate> --all-targets --locked -- -D warnings` for each crate
  touched, and `npm run specs:check`. A task that changes prompts, tools or
  verification also runs
  `cargo run -p eval-harness -- run --tier deterministic`. The workspace checks
  stay with CI.

## Order

1 → 2 → 3 → 4 → 5 → 6 → 7 → 8 → 9 → 10 → 11. Tasks 2 and 3 can swap places. Each of
Tasks 1, 2 and 3 is useful without the later ones.

- Tasks 1 to 8 do not touch `app.js`. Tasks 9 and 10 do, so neither runs beside
  #54 Task 7, #117 Task 6, #120 Task 6, #123 Task 4 or any task of #119.
- Task 9 needs #123 Done, for the play button, and #120 Done, for the labels in the
  patch panel.
- Task 3 edits `chat/prompt.rs`, as #123 Task 2 does, so it starts after that one
  is merged.

## Planning decisions

The proposal left these open. They continue the numbering of `context.md`.

| # | Decision | Why |
|---|---|---|
| D22 | The setup is worked out **after the patch is applied and before its checks run**, in a short step of its own (`setup step`). It offers only tools that read, plus `propose_setup` and `select_tests` | The engine knows then which subprojects changed. It costs a request only when a setup is missing. A tool offered from the start would cost tokens in every session and could be ignored |
| D23 | The model names the related tests with a tool, `select_tests`. When it has not by the time the checks are due, the setup step asks once. After that the engine goes on without | The engine cannot guess which tests belong to a change in any language. Asking once keeps a model that ignores tools from blocking the task |
| D24 | The way to run some of the tests is a command with one placeholder, `<tests>`. The engine fills it in, with each value quoted | File names suit PHPUnit, pytest and Vitest. Cargo, Gradle and .NET take test names |
| D25 | A related run is an ordinary `CheckId` with the filled-in command | The gate, the evidence rules and the reports already work by `CheckId` |
| D26 | Running "only the failing tests" again repeats the related command unless the failing tests can be named (Cargo today). *Changed in Task 8: it always repeats the related command* | Parsers for other tools are part 4. The related command is already narrow. A runner that stops at its first failure has not run the others, so a pass of the failing tests alone would say too much |
| D27 | Saved setups are files in the data directory, not lines in `user.conf` | A setup is nested and changes with every new measurement. A file of its own is out of reach of repository configuration and profiles |

## Review focus

Conditions the spec implies and that are most likely to go wrong. Each has a test
in the task named.

1. One subproject's checks pass and another one's files were never checked (Task 1).
2. The user's own `ignore_patterns` leaves out `.git/` (Task 1).
3. A test name or file name with a space, a quote or `$(…)` (Task 6).
4. Damaian restarts between the setup step and the checks (Task 7).
5. A test's output names a changed file only through its path inside the container,
   such as `/app/src/Invoice.php` (Task 8).

## Progress

| Task | State | Durable result |
|---|---|---|
| 1 · Subprojects, and a report that says what was not checked (req 1, 2, 4, 13) | Done 2026-12-27 (CI passed 2026-12-28) | **Landed (map):** the walk reports every `.git` directory and never enters it (`WalkSkip::is_git_directory`), `RepositoryIndex::nested_repositories`, `RootEvidence::Repository`, `ProjectRoot::subproject`, `RepositoryMap::subprojects` and `subproject_for`; map schema version 2. Git is asked whether the opened folder is in a work tree only when a nested repository was found. **Landed (report):** `SubprojectState`, `SubprojectResult` and `VerificationReport::subprojects`; the verdict and the summary say "Checked in part: web passed, api was not checked", a failure names its subproject when more than one is listed, and the text has a **Subprojects** line. **Checks passed locally:** the task's four test groups and the other engine tests of the changed code; the deterministic eval tier; clippy for `workspace-engine` and `damaian-cli`; the fast checks; `specs:check`. The workspace checks are left to CI. **Deviations:** (1) `build` keeps its signature, because `desktop-shell` tests call it. `build_for_project` adds the map and the parent folder's name, and `settled_report` (`chat/verify.rs`) uses it for every report a verification ends with. (2) `SubprojectResult` also has `name`: the path, or the parent folder's name when `path` is `""`. (3) Files beyond the task's list: `chat/repair.rs` (the stalled report), `git_service.rs`, `lib.rs`, and one match arm each in `mcp_server/server_tools.rs` and `damaian-cli`. (4) The gate now reads a map stored by an older build (`load_stored_map`); refusing it would have failed every task that settles before the map is rebuilt. (5) A check the model ran itself on a plan step counts for its subproject, by the gate's own rule. **For later tasks:** a check counts only for the subproject its **directory** is in. One that runs in the parent folder, or in a sibling, is listed there, and the subproject it really tests reads "not checked"; Task 7 has to use a setup's `covers` here. A browser check belongs to no subproject. `NotChecked` also covers a check that could not start. The report card in `app.js` shows the headline but not the list (Task 9). A repository cloned while Damaian runs is found at the next full rescan, at most five minutes later. |
| 2 · Detection runs the right command (req 18, 27) | Done 2026-12-28 (CI passed 2026-12-28) | **Landed (detection):** `detect_in` takes a boundary, the opened folder or the subproject, and looks from the root up to it for the lock file and for `gradlew` or `mvnw`; `build.gradle.kts` is a manifest and `bower_components` a vendor directory. Map schema version 3. The map's fingerprint also covers lock files and wrappers the index skips, because `bun.lockb` is binary and a lock file can be too large. **Landed (network):** `PACKAGE_FETCHES` in `command_policy.rs`, read by `network_keyword` and `may_use_network`. It finds the subcommand after options too (`composer -d api install`). **Checks passed locally:** the engine's whole test suite, `desktop-shell` and `damaian-cli` (tests that need sockets or the file watcher were run again outside the sandbox); the deterministic eval tier; clippy for `workspace-engine`; the fast checks; `specs:check`. The workspace checks are left to CI. **Deviations:** (1) npm's own lock file counts as one, and wins over another in the same directory, so a project with both keeps today's command. (2) `npm i` without a package and `pip3`, yarn and npm forms with an option in between are marked too. (3) `is_project_check` gives the new commands the purpose "check" and the `after_check` hook, as `npm run test` has. The policy does not read it. Without it a project with a `pnpm-lock.yaml` would have lost both. This touched `command_purpose.rs`, `chat/turn_record.rs` and `chat/mod.rs`. (4) `pnpm`, `yarn` and `bun` `run format`, `fmt` and `build` are known writers, as npm's are, so they get no **Approve for this session**. **For later tasks:** `pnpm run test`, `./gradlew test` and the like are High and always ask, also when *Ask before test, build and lint commands* is off, because knowing them as checks in the policy would ask less than before. Before this task such a project ran `npm run test` or `gradle test`, which that setting covers. A `gradlew` without the executable bit fails with "permission denied" (Task 8). **Seen, not changed:** `bundle` alone, `composer i`, `go mod tidy`, `npx` and `php composer.phar install` also fetch packages and are not marked by name; they ask as unknown programs. `PROJECT_RULES` in `context_manager.rs` lists `build.gradle` but not `build.gradle.kts`. |
| 3 · Instructions across the project (req 3, 5, 29) | Done 2026-12-28 (CI passed 2026-12-28) | **Landed (context):** one `subproject_overview` item (`ContextKind::SubprojectOverview`, category `Instructions`) lists every subproject, marks those with an `AGENTS.md`, and quotes the opening of each file that is not already in the context whole. An opening is at most 1,200 characters, cut at a line after secrets are removed. When space is short all openings shrink together (600, 300, none) before anything else in the category is cut; the bare list is set aside so that it fits. If another instruction file did not fit its share, the openings wait until that file has had its chance at the unspent budget. A restricted `AGENTS.md`, also behind a link, is recorded as excluded, not read and not marked. **Landed (prompt):** `SUBPROJECTS_PARAGRAPH` in `chat/prompt.rs`, sent only when the context holds the list (`ContextPlan::lists_subprojects`), before the skill, play button and handoff paragraphs. **Landed (eval):** the scenario `subproject_order` and the fixture `several-repositories`. **Single repository:** a test compares the requests with and without nested repositories, and the request of that test was also byte-identical before and after this task. **Checks passed locally:** the whole suites of `workspace-engine`, `desktop-shell`, `damaian-cli` and `eval-harness` (tests that need sockets or the file watcher were run again outside the sandbox); the deterministic eval tier; clippy for `workspace-engine` and `eval-harness`; the fast checks; `specs:check`. The workspace checks are left to CI. **Deviations:** (1) `repository_map.rs` needed no change. (2) Files beyond the task's list: `chat/{ask,repair,verify}.rs` (the callers), and `fixture.rs` and `tests/harness.rs` of the eval harness. (3) A one-shot edit request gets the list but not the paragraph, which speaks of a plan and of reading files; that request can do neither. (4) A share of `0` for `instructions` turns off the list and the paragraph with it. **For later tasks:** `fixture.toml` takes `repositories = [...]`: the harness runs `git init` and one commit in each, and leaves the folder above them out of Git, because nested `.git` directories cannot be committed. It cannot be combined with `worktrees` or `github_remote`. In `several-repositories`, `backend` declares `make test`, which runs PHPUnit through its own `compose.yaml`, and needs the scripted `docker`; `web-client` passes `npm test` with Node alone and has no `AGENTS.md`. It has no misleading Compose file (acceptance 4) and no check named only in the parent's `AGENTS.md` (acceptance 13); the tasks that need them add them and raise the fixture's `version`. A new scenario also raises two counts in `tests/harness.rs`. **Seen, not changed:** `docs/TROUBLESHOOTING.md` does not name `subproject_overview` among the `kind` values nor in the order in which instructions are cut, and the Chat section of `docs/USER_GUIDE.md` describes `AGENTS.md` without several repositories; #123 was editing both, so Task 11 adds them. |
| 4 · Collecting the facts (req 7, 29) | Done 2026-12-28 (CI passed 2026-12-28) | **Landed:** `project_facts.rs` with `collect_facts` and `ProjectFacts::render_for_model`, exported from the crate and called by nothing yet. The search goes from the nearest folders to the deepest (at most `MAX_ROOT_DEPTH` below where it starts), so a limit loses the farthest files. It skips vendor directories, hidden folders, folders a `.gitignore` names, links to folders, and any folder with a `.git` of its own. Every file is judged by its name and by what a link leads to, as Task 3 does for `AGENTS.md`. Text is redacted before it is parsed and again before it is kept. Facts come in the order of the files, nearest first; when the rendered text must shrink, long commands lose their end first, then the facts of the farthest files go, and the text says so. **Tests:** 34 in `tests/project_facts.rs` and 6 in the module. With the link check, the restricted check and the redaction taken out, the three safety tests for them fail. Tried once on this repository. **Checks passed locally:** the task's own; clippy for `workspace-engine`; `cargo check` for `desktop-shell` and `damaian-cli`; the fast checks; `specs:check`. The workspace checks are left to CI. **Deviations:** (1) `LOCK_FILES` in `command_policy.rs` is now `pub(crate)`, so that there is one list of the lock files that choose a package manager. (2) The search does not use `tree_walk::walk`, which goes depth first and stops at the first unreadable folder. (3) A line over 10,000 bytes is left out, a `detail` is at most 1,000 characters and a `name` 200, and an unfinished private key takes the rest of its file with it. `cut` names each file concerned. (4) `cut` names ten files for each limit and counts the rest. (5) The 60 files include those known by name only, such as lock files. **For later tasks:** `name` is the job for a CI command, the heading above a documented command (the path when there is none), and the file name for a manifest, lock file or wrapper. `detail` is the package manager for a lock file, `./gradlew` for a wrapper, and for a Compose service its build folder as a path inside the opened folder (`.` is the opened folder itself, empty means none or not a plain path). A file no reader could follow is a `Manifest` fact with its file name, so `name` is never empty. A recipe and a `run:` block are one fact with several lines, without the leading `@` and `-` of `make`, so Task 5 has to compare line by line. Only commands in code blocks are collected: `make test` named in a sentence is not a fact, but `verify_sources` can still find it in the file. In a block without a language, a line of lower-case output can pass for a command. A CI step whose directory is an expression is left out and named in `cut`; only `script:` is read for GitLab, not `before_script:`. The targets a `make` target depends on are not in its fact. A name that is no subproject gives no facts and one entry in `cut`. **Seen, not changed:** `SecretScanner` slows down with the square of the length on some very long lines: a file with one 200 KB line of repeated `AKIA` took the index about 24 seconds in a debug build. It also takes everything between a `postgres://host:port` address and the next `@` for a password, over any number of lines, so `read_file` can hide harmless lines of a `Makefile`. |
| 5 · The setup, its sources and where it is kept (req 6, 9, 17, 22, 24) | Done 2026-12-28 (CI passed 2026-12-28) | **Landed (setup):** `project_setup.rs` with the setup, `verify_sources`, `recheck_sources` and `SetupStore`, called by nothing yet. A command is `Declared` when the file spells it out as a command of its own, or when it runs a script or target the file defines, in the directory that defines it. A piece of a longer command is not declared. In the prose of a document, whole words are enough. `Combined` is a service of a Compose file with a command declared elsewhere, a lock file with its manifest (`pnpm install`), or a chain whose parts each have a source. Only the sources that support a command stay with it, so a `Suggested` one has none. **Landed (store):** `setups/<repository_id>.json`, with a lock, a version of its own and the history of the saved commands. A file that cannot be read counts as no setup and is never written over. The version of the data directory stays 1, so an older Damaian still opens it. **Landed (session):** the events `project_setup_in_force`, `project_setup_declined` and `project_setup_run`. A rewind keeps them. **Landed (card):** `propose_setup_command` names the source and adds "Runs in Docker" as the last of the proposal's reasons. The policy alone decides whether it asks. **Tests:** 27 in `tests/project_setup.rs` and one in `tests/data_schema.rs`. Eight lines were taken out one at a time (among them the link, restricted file, credential and sibling checks), and each time a test failed. **Checks passed locally:** the task's own; the engine tests of `session`, `validation`, `compaction`, repository configuration and profiles; the `desktop-shell` and `damaian-cli` tests that list message kinds or the data version; clippy for `workspace-engine`; `cargo check` for `desktop-shell` and `damaian-cli`; the fast checks; `specs:check`. The workspace checks are left to CI. **Deviations:** (1) The line of requirement 22 is **not a `turn_notice`**. The page draws a turn notice in place of the user's own message, so after a reload the user's prompt would be gone. It is a status row instead, a message of the new kind `project_setup`, which the model is never sent (one line in `compaction.rs`). (2) `verify_sources` also takes the scanner and the path policy, as `collect_facts` does, so that the user's own secret patterns and restricted files count. (3) A restricted source is refused like one outside the folder. A source that does not exist makes a suggestion. (4) A command that sets a value its file does not spell out (`APP_ENV=x make test`, `exec -e A=b`) is a suggestion. (5) Added: `check_setup`, `changed_sources`, `save_setup`, `record_setup_run`, `remember_declared_setup`, `setup_declined` and `setup_history`. (6) At most 20 `covers` for a command, each with at most five wildcards, because matching more can take very long. **For later tasks:** *Task 6:* give `verify_sources` any origin, because it decides every one again; tell the model to name the lock file and the manifest for an install, and both files for a command in a container. `docker compose up -d` is a suggestion unless a file spells it out. `changed_sources` reads only the named files; collect facts only when it returns one. While `recheck_sources` dropped something, do not save its `setup`: only the saved one still knows which part is missing. After it returned a notice and dropped nothing, save it, or the notice comes again. *Task 7:* record runs with `record_setup_run`, and those of related tests under the setup's own text with `<tests>`, or each selection looks like a new command. A worker's session has its own repository id. *Task 7 or 8:* a command the model runs itself does not go through `propose_setup_command`, so its card does not say "Runs in Docker" yet; that is in `chat/dispatch.rs`. *Task 9:* add `project_setup` to `STATUS_ROW_KINDS` in `app.js`, drawn as plain text, and to the test in `desktop-shell` that lists the kinds; until then it looks like an ordinary answer. `worker.rs` has to leave the row out where it looks for a worker's answer, as it does for the skill rows. The card shows only the first reason, so "Runs in Docker" needs a place on it. **Save** calls `save_setup`, which also keeps what the session learned. *Task 10:* the route uses `check_setup`, which keeps `User`. Nothing yet stops **Save** from replacing a command the user wrote; only `remember_declared_setup` does. *Task 11:* `docs/TROUBLESHOOTING.md` does not list `setups/` yet. |
| 6 · The model proposes a setup and picks tests (req 8, 10, 11, 14) | Done 2026-12-28 (full gate passed 2026-12-29) | **Landed (switch):** `SETUP_STEP_RELEASED` in `chat/setup_step.rs` is `false`. It holds back the step, the offer of `select_tests` and the setup's lines in the context. Tests use `enable_setup_step_for_tests`. **Landed (step):** `run_setup_step` runs in a verification, after the repository map is loaded and before any check. It asks about each touched subproject once, all in one conversation of at most six requests. It offers `read_file`, `list_directory`, `search_content`, `search_codebase`, `propose_setup` and `select_tests`; any other call is refused. Hooks see its calls. The user sees one row and no message. It sends nothing over the token cap, an approved worker budget or the model's window. **Landed (setup):** a proposal goes through `verify_sources`, is in force for the session, and is saved without asking only when an `AGENTS.md` declares it. It never replaces a command the user wrote. When a source file changed, the setup is checked again first, and the step asks for it anew only when a command is gone. **Landed (tests):** `fill_related`, `changed_tests`, and `ChatOrchestrator::related_tests`, which joins the chosen tests with those the task changed. **Landed (session):** the events `tests_selected` and `setup_step_finished`. **Landed (context):** `ContextKind::ProjectSetup`, at most 400 tokens for one subproject, in the share of the repository map. **Tests:** 43 in `tests/setup_step.rs`. Five safety lines were taken out one at a time, and each time a test failed. **Checks passed locally:** the task's own; all 3534 `workspace-engine` tests, outside the command sandbox, where one file watcher test cannot pass; the deterministic eval tier; clippy for `workspace-engine`; `cargo check` for `desktop-shell` and `damaian-cli`; the fast checks; `specs:check`. The workspace checks are left to CI. No live model was used. **Deviations:** (1) `run_setup_step` takes a small struct, `SetupStepPlace`, in place of its first arguments. The struct also names the task that made the change, and what is chosen is recorded under that task. The verification's own task joins the chain only later. (2) The step has its own short loop. It shares the sending of a request with the turn loop (`send_model_request`), not the rounds, plans and messages. (3) `prompt.rs` and `actions.rs` are unchanged: the prompt is in `setup_step.rs`. (4) `fill_related` also refuses a value with special characters when `make`, a shell or a package manager would read it a second time. Quoting once is not enough there. (5) A provider that fails, or a stop, does not stop the checks. The step then counts as not done, and the next change tries again. **For later tasks:** *Task 7:* take the tests from `related_tests` with the id of the task that made the change, and fill them in with `fill_related`. It may give `None`, for example for several tests after `--filter=`; run the full suite's rule then. Several commands for related tests share one list, so `covers` has to choose. `changed_tests` names files, so it skips tools that want names (cargo, gradle, mvn, dotnet, go, swift). *Task 8:* turn `SETUP_STEP_RELEASED` on at the end, and describe the step in the user guide then. While a dropped command could not be worked out again, the saved setup still names it and the session goes on with the rest. *Task 9:* after a stop during the step, the user is still asked about the checks, as today. The row is an ordinary tool phase that may repeat with the same label. |
| 7 · A setup's checks decide (req 12–14, 26) | Done 2026-12-29 (full gate passed 2026-12-29) | **Landed (choice):** `setup_checks.rs` with `plan_setup_checks` and `SetupReader`, which the verification and the completion gate both use. It reads stored state only. `DeclaredFloor::files_for_detection` is the one rule for which files keep their detected checks. **Landed (verification):** a setup's checks run where detected ones would. Those that ask every time wait for the end of the task, or follow a failed check of the same task. The event `verification_setup` keeps what was decided and the durations it was decided by, so a run's own duration does not change what it had to do. **Landed (gate):** the settlement marker carries `quick_check_secs`, so recovery requires the same checks. A stopped check gives `RequiredCheckCouldNotRun`. A full suite that was not run is no reason. **Landed (report):** `offered`, `related`, `waiting`, `leftOut` and `notFinished`, all left out of the JSON when empty. The headline after related tests only is "Related tests passed". **Landed (history):** each run that ended by itself is recorded, related tests under the setup's own text with `<tests>`. **Landed (workers):** a worker reads the setups, runs and session events of the project and session it was started from, leaves Docker checks out, and saves no setup. **Landed (setting):** `quick_check_secs`, refused in a repository's configuration and in a permission profile. **Tests:** 29 in `tests/setup_checks.rs`, and three for the setting. No container starts: the configured shell is a script that only writes commands down. Twelve lines were changed one at a time, and each time a test failed. **Checks passed locally:** the task's own; all `workspace-engine` tests (one file watcher test only outside the command sandbox); the deterministic eval tier; the `desktop-shell` and `damaian-cli` tests about configuration, settings and reports; clippy for `workspace-engine`; `cargo check` for `desktop-shell`, `damaian-cli` and `eval-harness`; the fast checks; `specs:check`. The workspace checks are left to CI. No live model was used. **Deviations:** (1) The choice is in a file of its own, `setup_checks.rs`, not in `verification.rs`. (2) `SetupCheck` also carries the setup's command, for the card and the history. `OfferedCheck` also carries its kind, so that a lint is not called a test suite. (3) `recovery.rs` and `worker_progress.rs` are unchanged: recovery goes through the settlement marker. (4) A full run that failed within the limit keeps no duration, because a suite whose containers are stopped would look quick. (5) A test that failed stays in the list when the model picks others, and a check that failed runs again instead of becoming an offer. (6) A check in Docker takes no baseline: the container has the main checkout mounted, so the comparison would run the task's own files. (7) With a setup in force, files that an earlier task changed, and a setup covers, are not checked again. (8) The tests put a script in place of the shell, not a `docker` on the `PATH`. (9) Four tests of Task 6 count only the step's own requests, because the model now goes on in the same turn when a check waits. **For later tasks:** Task 8: until it lands, a failure in Docker, or outside Git, has no known cause and starts no repair. `VerificationState::unfinished_setup_check` tells a stopped run. `SETUP_STEP_RELEASED` is still `false`; a saved setup counts all the same, but nothing saves one yet. Task 9: the fields above are in the report's JSON, and `OfferedCheck` has the command, its directory and `lastMs`. |
| 8 · When a check fails or cannot run (req 14–16, 19, 20) | Done 2026-12-29 (CI passed 2026-12-29) | **Landed (decision):** `check_failure.rs` with `next_step`, `named_changed_files`, the table of missing tools and the recognition of Docker's own messages. It is pure and has a table test. **Landed (steps):** `chat/setup_failures.rs` runs them inside `finish_verification`. Install and Start commands are offered before a baseline is taken, and what could not be compared runs a second time after it. Both use the check card, with a title of their own that is the same after a restart. Declining an offer skips the check. Declining the second run leaves the failure to the user. **Landed (state):** three session events, `verification_setup_offered`, `verification_setup_run` and `verification_left_failing`. The report, the gate and recovery read these and never a run's output. **Landed (report):** `couldNotRun`, `unreliable`, `undecided`, `leftFailing` and `withoutTests`, left out of the JSON when empty. The rendered report lists a check that was stopped or could not run under "Checks not finished", not under "Checks failed". **Landed (repair):** the exception in `repair_targets` needs `ProvenanceCheck::named_files`, which only the second run of a setup's check sets. The request for such a repair does not say that the change introduced the failure. **Landed (user's choice):** `ChatOrchestrator::try_to_fix` and `leave_failing`, each refused once the task went on. **Landed (switch):** the setup step is on. `SETUP_STEP_RELEASED` is gone, and `disable_setup_step_for_tests` turns the step off for tests about something else. **Tests:** 13 in `tests/setup_failures.rs` with scripted programs on the `PATH`, 5 unit tests in `check_failure.rs`, one for the diagnostic, and the eval scenarios `misleading_compose_file` and `instructions_above`. Six lines were changed one at a time. Five of the changes make a test fail, two of them only after a test was corrected or added. The sixth line was redundant and is gone. **Checks passed locally:** all `workspace-engine` tests, all `eval-harness` tests, the deterministic eval tier, the `desktop-shell` and `damaian-cli` tests, clippy for the four crates, the fast checks and `specs:check`. A file watcher test and the worker socket tests pass only outside the command sandbox. Four tests with a time limit failed once under load and passed when run again: one each in `external_reference`, `symbol_index`, `hooks` and `responsive_tests`. The workspace checks are left to CI. **Deviations:** (1) `next_step` returns an `Option`: a run that passed at once, was stopped, or still cannot run has no next step. (2) `named_changed_files` also takes the project's files, to tell files of one name apart. (3) The second run repeats the whole selected check, for Cargo too (D26). (4) Outside Git and in Docker a failing check now runs twice, so one test of Task 7 expects one run more. (5) A check that could not run leaves no finding and no history, so a stopped container never counts as a failure of the check. (6) `misleading_compose_file` has a fixture of its own, `misleading-compose`. `several-repositories` is now version 2: its `AGENTS.md` names the only check of `api-contract`. (7) The harness has two new assertions, `setup_request_contains` and `project_setups_contain`. It now tells a baseline card by its marker, not by having a title. (8) Tests of the verification loop, plans and skills run with the step off. Four eval scenarios answer the step's question with nothing. (9) A `gradlew` without its executable bit is treated as an ordinary failure, so it is never repaired on the first run. **For later tasks:** Task 9: `TryToFix` and `LeaveFailing` are in the report's `actions` (`try_to_fix`, `leave_failing`), but no route, button or CLI command calls the two methods yet. Until then a user sees the two labels and can only answer in the chat. The page must also show the five report fields, and the two cards already carry `title` and `note`. The offer to write a test (requirement 20) is Task 9's as well. A command the model runs itself has a card without "Runs in Docker". Task 11: the user guide and the troubleshooting page do not describe the setup step, the two cards or "Checks not finished" yet. No live model and no real container were used. |
| 9 · Labels, offers and the full suite in the conversation (req 4, 13, 14, 20, 21, 25, 28, 29) | Done 2026-12-29 (CI passed 2026-12-29) | **Landed (report and labels):** the report card shows each touched subproject from `report.subprojects` and the five Task 8 fields (`couldNotRun`, `unreliable`, `undecided`, `leftFailing`, `withoutTests`) from engine sentences (`ReportDisplay` in `verification.rs`, `display` in the report JSON); the page prints text only. Patch files and plan steps carry the subproject label, and a parent-folder file carries the parent's name with "Git cannot undo this change". The `project_setup` status row is plain text in `app.js` and skipped by `worker.rs` as a worker answer. **Landed (offers):** `save_offered_setup`, `task_offers`, `draft_instructions_prompt`, the session events `project_setup_saved` and `project_setup_draft_requested`, the routes `POST /api/project-setup/save`, `/dismiss` and `/draft-instructions`, `taskOffers` in `/api/session`, and non-blocking `.task-offers` cards for Save/Not now, Draft AGENTS.md and Write a test. Save uses the setup in force, never replaces a saved user command, and honours a later Settings edit or removal (a test edits a command in Settings, then saves from a conversation opened before it and keeps the edited command). **Landed (Try to fix / Leave them):** `POST /api/try-to-fix-stream` and `/api/leave-failing-stream` stream through `try_to_fix` / `leave_failing`; the routes check the undecided failure before resolving a provider key, refuse a stale click in plain words, and the report card and reloaded verification actions both guard a double click and recheck on the server. **Landed (full suite):** an offered check renders as a `run-command` block with "Last run: 47 min" when known, reload attaches the #123 buttons, and `terminal_runs` records the duration and result only when no file changed meanwhile. **Landed (cards):** setup commands carry `setupSource` and `setupRunsIn` on the proposal and both approval cards; a command the model runs itself gets the same lines when its setup names it. **Tests:** 4 new engine tests (`save_keeps_a_command_the_user_edited_in_settings`, `offers_follow_the_setup_a_task_used`, `the_offered_full_suite_is_a_command_block_with_its_last_run`, `a_command_the_model_runs_itself_shows_when_its_setup_says_docker`), 4 new route/page tests and 2 terminal-run tests in `desktop-shell`. **Checks passed locally:** `cargo nextest run -p desktop-shell --locked --no-fail-fast` 594 passed (39 skipped); `cargo nextest run -p damaian-cli --locked` 52 passed (1 leaky); workspace-engine filtered run 506 passed, 3160 skipped (one 1 s-timeout `setup_checks` test failed under parallel load twice and passed alone before the final clean run); `cargo clippy -p desktop-shell -p damaian-cli -p workspace-engine --all-targets --locked -- -D warnings`; `scripts/quality-gate.sh fmt node lint typos deny`; `npm run specs:check` (120 specs agree). Workspace checks left to CI. **Deviations:** (1) Added `ReportDisplay`/`display()` on the engine report and injected it into the JSON so every sentence is the engine's; the raw Task 8 fields stay. (2) `AgentCommandProposal`/`CommandProposal` gained stored optional setup source and Docker lines (`SETUP_SOURCE`, `SETUP_RUNS_IN`) with backward-compatible parsing. (3) The terminal-run history records `Check` commands in the setup in force; a related-test command's filled text is not matched back to the placeholder. (4) Dismiss is for the Save offer; draft and write-test offers are ignored rather than dismissed. (5) The draft route returns a prompt that the page sends as an ordinary task; it does not start a task itself. (6) The page's report card prints `display` sentences and conditionally shows them from the raw fields; the engine still owns every sentence. (7) `renderMessages` attaches #123 command blocks to a reloaded `verification_report` row, so `command_block_tests` counts three `attachCommandBlocks` call sites. **Added in review:** the buttons in the live report did nothing, because they called a value as a function. The offers appeared only after a reload; `GET /api/project-setup/offers` brings them after a turn. The page asks the engine (`undecided_checks`) whether the two decisions still apply, not a second rule of its own. Buttons of an earlier task go once a newer turn has ended. A card shows the model's reason for a command again. A worker offers and saves no setup. **Looked at** in the running page with conversations made by the engine's own tests: Leave them and Try to fix after a reload and in the live report, a double click, a refused click, Save, the draft, a reload and a narrow window. Not looked at: the full suite of a setup in a real terminal; its tests use the terminal's own events, and #123 tried the play button in the real app. A run in the terminal keeps its duration and whether it ever passed; it does not change the report. **For later tasks:** Task 11 must document the subproject labels in the report, patch panel and plan (including "Git cannot undo this change"), the five report fields, Try to fix / Leave them, Save / Not now / Draft AGENTS.md / Write a test, the full-suite command block with "Last run", and the setup source / "Runs in Docker" lines in the approval cards; `docs/UI_STYLE_GUIDE.md` and its HTML were updated here. |
| 10 · Settings (req 14, 23) | Done 2026-12-29 (CI passed 2026-12-29) | **Landed (engine):** `edit_setup` and `user_setup` in `project_setup.rs` validate edits and new setups with `check_setup`; an edited command becomes `User` and keeps its sources when its slot stays the same. `keep_user_places` keeps a user command at its old index when a new setup lists it at the end; applied by `SetupStore::save` and `SessionStore::append_project_setup`, so it holds for saved and in-session setups without touching `chat/`. **Landed (routes):** `GET /api/project-setup?repo=` and `POST /api/project-setup` (`action=save` or `remove`; fields `repo`, `subproject`, `setup`, and `shown` or `previous`). GET returns `{repositoryId, setups}` with every command's `workedHere` and `lastFullMs`; POST returns `outcome: done` with the fresh list, `outcome: changed_since` when the stored setup differs from what the page showed, and 500 with a refusal sentence for invalid input, outside directories, bounds and credentials. Saving never runs or approves a command. **Landed (CLI):** `damaian project-setup <repo>`; `--help` names it. **Landed (Settings › General):** `project-setup-section` above `project-checks-section`, rows using the Memory page's `memorySettingsRow` pattern, Edit/Remove via `openMemoryEditor` with refusal beside the field, focus restored like `refreshMemoryPage`, and all project/model text through `textContent`. Empty list says "Damaian works this out the first time it changes this project." Quick check field `quick-check-minutes-input` shows exact decimal minutes (4 decimals round-trip seconds), reads effective `quick_check_secs` and writes seconds only when the value actually changed, so a non-whole-minute value is untouched by opening or saving. **Tests:** 5 in `project_setup_route_tests.rs` (CRUD, stale page, other repository, refusals/secret not echoed, blocked command stored and still blocked via `propose_setup_command` without running it, page source/escaping), 3 in `damaian-cli/tests/project_setup.rs`, 2 new in `workspace-engine/tests/project_setup.rs` (29 total). **Checks passed locally:** desktop-shell full suite 588 passed (39 skipped); damaian-cli 52 passed; workspace-engine project_setup and config filter 41 passed; clippy for desktop-shell, damaian-cli and workspace-engine; `scripts/quality-gate.sh fmt node lint typos deny`; `npm run specs:check`. Workspace tests left to CI. **Added in review:** `SetupStore::replace_shown` compares with what the page showed under the store's lock, and records when the user changed a setup. A setup that a conversation worked out before that no longer counts (`atMs` of `project_setup_in_force`), so an edit or a removal also reaches an open conversation. 2 tests. Task 9: **Save** must not go around this. **Deviations:** (1) Files beyond the task's list: `workspace-engine/src/{project_setup,session,lib}.rs` for the place rule and exports, plus the new test files. (2) GET lists saved setups only, not map subprojects without a setup. (3) A POST save when no setup is stored yet marks all commands `User` and clears sources and hashes. (4) Quick check minutes use a decimal field with `step=any`, not whole minutes only, so stored non-whole-minute values round-trip. **For Task 9:** reuse `edit_setup`/`user_setup` and `SetupStore::save` so user commands keep their place; the Settings section ids are `project-setup-section`, `project-setup-list`, `project-setup-status`, `project-setup-title`; the project setup dialog reuses `openMemoryEditor`. **For Task 11:** document the Settings section, the quick check limit and `damaian project-setup <repo>`; `docs/USER_GUIDE.md` and `docs/TROUBLESHOOTING.md` were left untouched by this task. |
| 11 · Real projects, documentation and close-out (acceptance 10) | Done 2026-12-29 (CI passed 2026-12-29) | **Landed 2026-12-29:** the trials with seven real projects and the made-up workspace, recorded in the task, and the fixes they led to. Every criterion is matched to a test or a run. **Deviation:** the trial in the owner's own workspace was skipped by the owner's decision, so criterion 10 is met without it. |

## Task 1 · Subprojects, and a report that says what was not checked (req 1, 2, 4, 13)

Today a change that breaks one repository reads "Verification complete" when
another one's checks pass (`context.md` §3). This task ends that, before any setup
exists.

Files: `workspace-engine/src/{repository_map,indexer,tree_walk,verification,completion}.rs`,
`workspace-engine/src/chat/verify.rs`,
`workspace-engine/tests/{repository_map,verification_verdict}.rs`.

Produces:

```rust
// repository_map.rs
RootEvidence::Repository                       // a nested repository
pub struct ProjectRoot { /* … */ pub subproject: bool }   // serde default false
impl RepositoryMap {
    pub fn subprojects(&self) -> Vec<&ProjectRoot>;
    /// The subproject that holds `path`, or `None` for the parent's own files.
    pub fn subproject_for(&self, path: &str) -> Option<&ProjectRoot>;
}
// verification.rs
pub enum SubprojectState { Passed, Failed, NotChecked, NotFinished, Declined }
pub struct SubprojectResult { pub path: String, pub files: Vec<String>, pub state: SubprojectState,
    pub checks: Vec<CheckId> }
// VerificationReport gains `subprojects: Vec<SubprojectResult>`, left out when empty
```

- [x] Tests for the map: a parent without Git and three repositories gives three
      subprojects, one of them without a manifest; a root inside one stays a root
      and `subproject_for` names the repository; `vendor/x/.git` and one below
      `MAX_ROOT_DEPTH` do not count; a `.git` **file** does not count; the same
      with the user's `ignore_patterns` set to only `*.log`; the opened folder in a
      Git work tree gives none.
- [x] Implement it. The walk reports each `.git` directory whether or not a pattern
      ignores it, and never enters it. Raise `REPOSITORY_MAP_SCHEMA_VERSION`, and
      let the fingerprint change when a `.git` directory comes or goes.
- [x] Tests for the report, in a parent folder: PHP and TypeScript changed and only
      the web check passed gives `api` `NotChecked` with its files, and a headline
      that does not say "Verification complete" but "Checked in part: web passed,
      api was not checked"; one failed check makes the task not done and names its
      subproject; documentation alone is not listed; one touched subproject is
      named once; the parent's own files are listed under the parent folder's name;
      a single repository renders exactly as before.
- [x] Implement it in `VerificationReport::build`, `summary` and `render`, with
      `subproject_for` on each changed file and each check's directory. "Not checked"
      is not a `CompletionReason`: it does not hold the task back.
- [x] A report stored before this task still loads.

Checks: `cargo nextest run -p workspace-engine -E 'test(/subproject/) + binary(repository_map) + binary(verification_verdict) + binary(verification_loop)'`.

## Task 2 · Detection runs the right command (req 18, 27)

Files: `workspace-engine/src/{command_policy,repository_map}.rs`.

- [x] Tests, then `detect_in`: `pnpm-lock.yaml`, `yarn.lock` and `bun.lock` or
      `bun.lockb` give `pnpm run test`, `yarn run test` and `bun run test`; no lock
      file means npm; the lock file nearest above the package counts, up to the
      opened folder or the subproject. `gradlew` and `mvnw`, looked for the same
      way, give `./gradlew test` and `./mvnw test`, or the relative path to them.
      `build.gradle.kts` joins `PROJECT_MANIFESTS`.
- [x] `restricted_to` drops `npm test` beside `npm run test` by the name
      `test-shortcut`, as today. The other managers get no shortcut.
- [x] `bower_components` joins `VENDOR_DIRECTORIES`.
- [x] Tests, then network marks for: `composer install|update|require`,
      `cargo add|install|fetch|update`, `bundle install|update`, `gem install`,
      `dotnet restore|add`, `go get|install`, `go mod download`, `npm ci`,
      `yarn` alone, `pnpm i`, `bun install|add`, and `pip3 install`. They name the
      program in command position with `runs_program`, so `echo composer install`
      is not marked and `cd api && composer install` is. Nothing marked today loses
      its mark.
- [x] Check that a mark only adds a question: for every command above, the risk is
      the same as before or higher.

Checks: `cargo nextest run -p workspace-engine -E 'test(/detect|network|manifest/) + binary(/command_rule/)'`.

## Task 3 · Instructions across the project (req 3, 5, 29)

Files: `workspace-engine/src/{context_manager,repository_map}.rs`,
`workspace-engine/src/chat/prompt.rs`, `workspace-engine/tests/context_assembly.rs`.

- [x] Tests on the assembled context of a parent with an `AGENTS.md` and three
      repositories, two of them with one: every subproject's path is present; the
      opening of each `AGENTS.md` is there, at most 1,200 characters, cut at a
      line; the parent's file comes first and whole; a file already collected in
      full is not repeated as an opening; with a small budget the openings go
      first, then nothing else changes; with 14 subprojects all paths fit; an
      `AGENTS.md` on a restricted path is neither read nor quoted.
- [x] Implement the openings as a context item of their own, `SubprojectOverview`,
      in the `Instructions` category, ranked below every `AgentInstruction`.
- [x] `SUBPROJECTS_PARAGRAPH` in the system prompt, only with subprojects:

      > The opened folder holds several repositories, listed as subprojects. The
      > user sees one project: never ask them to choose one unless you cannot tell
      > which they mean. Work out which subprojects the task concerns and name them
      > in the plan. Before changing one, read its AGENTS.md in full, and that of
      > any other whose opening bears on the task. Follow any order they give for
      > work across repositories. A subproject's own rules apply only to files
      > inside it; the parent folder's AGENTS.md applies to all of them.

- [x] Acceptance 5: a single repository's request is byte-identical, also with a
      repository nested in it.
- [x] An eval scenario `subproject_order.toml` with a fixture `several-repositories`
      (an API contract, a PHP backend, a TypeScript client; Tasks 7 and 8 use it
      too): the parent's `AGENTS.md` and the order it gives are in the request.

Checks: `cargo nextest run -p workspace-engine -E 'binary(context_assembly) + test(/subproject|system_prompt/)'`.

## Task 4 · Collecting the facts (req 7, 29)

Files: create `workspace-engine/src/project_facts.rs` and
`workspace-engine/tests/project_facts.rs`; modify `workspace-engine/src/lib.rs`.

Produces:

```rust
pub enum FactKind { Script, Target, ComposeService, CiCommand, Wrapper, LockFile, Manifest, DocumentedCommand }
pub struct ProjectFact {
    pub kind: FactKind,
    pub source: String,            // path inside the opened folder
    pub directory: String,         // where the command runs, "" for the root
    pub name: String,              // script, target or service name
    pub detail: String,            // recipe, script text or build folder, redacted
}
pub struct ProjectFacts { pub subproject: String, pub facts: Vec<ProjectFact>, pub cut: Vec<String> }
pub fn collect_facts(root: &Path, map: &RepositoryMap, subproject: &str, scanner: &SecretScanner,
    policy: &PathPolicy) -> ProjectFacts;
impl ProjectFacts { pub fn render_for_model(&self, max_tokens: usize) -> String; }
```

Limits: 60 files, 256 KiB for one file, 2 MiB together, two seconds. What was cut
off is named in `cut` and in the rendered text.

- [x] One fixture per language with its expected facts (acceptance 9): PHP,
      TypeScript, JavaScript, Python, Java, Kotlin, C#, Rust and Go. New manifests
      here are `composer.json`, `*.csproj`, `*.sln`, `requirements.txt`, `setup.cfg`
      and `tox.ini`. They are facts only: they do not make a directory a root.
- [x] Readers for: scripts in `package.json` and `composer.json`; `Makefile` and
      `justfile` targets with their recipes; Compose files, giving service names,
      build folders and the file; `run:` lines of GitHub workflows and `script:`
      lines of `.gitlab-ci.yml`; lock files; `gradlew` and `mvnw`; and commands in
      code blocks of `README.md`, `CONTRIBUTING.md` and `AGENTS.md`.
- [x] No YAML library: Compose and CI files need a few keys by indentation. A file
      that does not fit that shape gives its name and no more, and the model can
      read it.
- [x] **Which files:** the subproject's; the files of the parent folder and its
      `docs/`; and the Compose files, `Makefile` and `justfile` of sibling
      subprojects, each with its own source. So a backend's facts include both its
      own Compose file and the sibling that really runs it (acceptance 4).
- [x] Safety tests: a planted secret in a recipe is removed; no value from
      `environment:`, `env_file:` or `.env` appears, also not in `Debug` output; a
      restricted file is not opened; a link that leaves the opened folder is not
      followed; an endless line and invalid UTF-8 do no harm.

Checks: `cargo nextest run -p workspace-engine -E 'binary(project_facts) + test(/project_facts/)'`.

## Task 5 · The setup, its sources and where it is kept (req 6, 9, 17, 22, 24)

Files: create `workspace-engine/src/project_setup.rs` and
`workspace-engine/tests/project_setup.rs`; modify
`workspace-engine/src/{lib,session,data_schema,validation}.rs`.

Produces:

```rust
pub enum SetupPart { Install, Start, Check, RelatedTests }
pub enum CheckKind { Tests, Lint, Types, Build }
pub enum RunsIn { Mac, Docker { service: Option<String> } }
pub enum CommandOrigin { Declared, Combined, Suggested, User }
pub struct SetupCommand {
    pub part: SetupPart,
    pub kind: Option<CheckKind>,        // for Check and RelatedTests
    pub command: String,                // RelatedTests holds `<tests>` once
    pub directory: String,
    pub covers: Vec<String>,            // globs inside `directory`; empty means all
    pub runs_in: RunsIn,
    pub sources: Vec<String>,
    pub origin: CommandOrigin,          // set by the engine, never by the model
}
pub struct ProjectSetup { pub subproject: String, pub commands: Vec<SetupCommand>, pub notes: Vec<String>,
    pub source_hashes: BTreeMap<String, String> }
pub fn verify_sources(root: &Path, facts: &ProjectFacts, setup: ProjectSetup) -> Result<ProjectSetup>;

pub struct CommandHistory { pub passed_once: bool, pub last_full_ms: Option<u64> }
pub struct SetupStore;                  // <data_dir>/setups/<repository_id>.json
impl SetupStore {
    pub fn saved(&self, repository_id: &str) -> Result<Vec<ProjectSetup>>;
    pub fn save(&self, repository_id: &str, setup: &ProjectSetup) -> Result<()>;
    pub fn remove(&self, repository_id: &str, subproject: &str) -> Result<()>;
    pub fn history(&self, repository_id: &str, check: &CheckId) -> Result<CommandHistory>;
    pub fn record_run(&self, repository_id: &str, check: &CheckId, passed: bool, full_ms: Option<u64>) -> Result<()>;
}
// session.rs: the setup in force for a session, as events
pub fn append_project_setup(&self, session_id: &str, setup: &ProjectSetup) -> Result<()>;
pub fn append_setup_declined(&self, session_id: &str, subproject: &str) -> Result<()>;
/// The session's own setup, else the saved one.
pub fn setup_in_force(&self, session_id: &str, store: &SetupStore, subproject: &str) -> Result<Option<ProjectSetup>>;
```

- [x] Tests for `verify_sources`: a script, a target and a command that is in the
      named file are `Declared`; `docker compose exec backend vendor/bin/phpunit`
      from a Compose service and a `composer.json` script is `Combined` and names
      both; a command that is not in the file named is `Suggested` (acceptance 6),
      also when the model says otherwise; a source outside the opened folder is
      refused; so is a directory outside it.
- [x] Bounds with tests: 20 commands, 1,000 characters each, 10 notes of 300
      characters. More is refused with a message the model can act on. A command
      with a line break, or with a credential the scanner finds, is refused.
- [x] The store: written with a temporary file and a rename, redacted, and readable
      by an older Damaian as "no setup". History is kept for a command that is not
      saved only in the session.
- [x] **Remembered without asking** when every command is `Declared` and its source
      is an `AGENTS.md`, the parent's included. One `turn_notice`: "Damaian will
      use the checks from AGENTS.md for `api`."
- [x] **Change:** `source_hashes` finds a changed source. A command it still
      supports stays. One it no longer does is dropped, so the next task works it
      out again. A `User` command stays, with a notice.
- [x] Trust tests (acceptance 8): a `setups` key or file in a repository or a
      profile changes nothing; a saved command that the policy blocks is still
      blocked; approving a `make` target shows "Runs in Docker" on the card when the
      setup says so, through the proposal's reasons.

Checks: `cargo nextest run -p workspace-engine -E 'binary(project_setup) + binary(data_schema) + test(/project_setup/)'`.

## Task 6 · The model proposes a setup and picks tests (req 8, 10, 11, 14)

Files: create `workspace-engine/src/chat/setup_step.rs`; modify
`workspace-engine/src/chat/{mod,verify,tool_definitions,tool_decoding,tool_offer,dispatch,tools,actions,prompt}.rs`,
`workspace-engine/src/{mode,session}.rs`; create `workspace-engine/tests/setup_step.rs`.

Consumes Tasks 4 and 5. Produces the tools `propose_setup` (one subproject's
commands, notes and sources, without `origin`) and `select_tests`
(`{ subproject, tests: [string] }`, at most 50), the session event
`TestsSelected { task_id, subproject, tests }`, and:

```rust
/// Works out what is missing for the touched subprojects before their checks run.
fn run_setup_step(&self, repository_root: &Path, session: &Session, task: &Task, touched: &[String],
    model_adapter: &mut dyn ModelAdapter, sink: &mut TurnSink<'_>) -> Result<()>;
/// `None` when a value cannot be passed safely.
pub fn fill_related(command: &str, tests: &[String]) -> Option<String>;
```

- [x] Tests for `fill_related`: a plain path stays as it is; a space or a quote is
      quoted; `$(…)`, a backtick or a line break inside a value cannot run; a value
      that starts with `-` is refused; no tests gives `None`.
- [x] Tests for when the step runs, with recorded requests: after the first applied
      patch in a subproject without a setup, before its checks; for each touched
      subproject once; not for a question, an opened project, documentation alone,
      or a subproject that has a setup and tests; not in Ask, Plan or Review mode; not
      again in the session after the model proposed nothing.
- [x] Implement it with the ordinary turn loop and a `ToolOffer` limited to reading,
      searching and the two tools, at most six rounds of reading and two to answer, inside the task's token
      budget and stoppable. A call that would ask the user is refused with "Not
      available while working out the setup". The step adds one activity row,
      "Working out how `api` is checked", and no message.
- [x] Its prompt gives the facts of Task 4, the changed files and these rules:
      prefer what the project declares; name the source file of each command; say
      which files a check covers when languages share a directory; say Docker when
      the command ends up in a container; use no command you cannot find a reason
      for; leave out what is unknown.
- [x] Outside that step, `select_tests` is offered only when a setup with related
      tests is in force, and the setup's lines join the repository context (at most
      400 tokens for one subproject, notes included), marked as data.
- [x] A saved setup and no selected tests: the step asks once for tests only. Tests
      the task itself wrote or changed count as selected when the setup's `covers`
      matches them.
- [x] A model without tool calls gets no step and today's detection.
- [x] A restart during the step runs it again and loses nothing.

Checks: `cargo nextest run -p workspace-engine -E 'binary(setup_step) + test(/setup_step|fill_related|tool_list/)'`,
and the deterministic eval tier.

## Task 7 · A setup's checks decide (req 12–14, 26)

Files: `workspace-engine/src/{verification,completion,config,workspace_engine,recovery,worker_progress}.rs`,
`workspace-engine/src/chat/verify.rs`, `docs/CONFIGURATION.md`;
create `workspace-engine/tests/setup_checks.rs`.

Produces:

```rust
pub struct SetupCheck { pub check: CheckId, pub kind: CheckKind, pub scope: CheckScope,
    pub covers: Vec<String>, pub asks_every_time: bool }
pub enum CheckScope { Related, Full }
// DeclaredFloor gains `setup_checks: Vec<SetupCheck>`; DeclaredSource gains `Setup`
/// What the engine runs by itself, and what it only offers.
pub fn plan_setup_checks(setup: &ProjectSetup, changed: &[String], tests: &[String],
    history: &dyn Fn(&CheckId) -> CommandHistory, quick_limit_ms: u64) -> (Vec<SetupCheck>, Vec<OfferedCheck>);
pub struct OfferedCheck { pub check: CheckId, pub last_ms: Option<u64> }
```

Config: `quick_check_secs`, default 120, allowed 0 to 3600, user and admin only.

- [x] A table test for `plan_setup_checks`: related tests selected → related runs,
      full suite offered; full suite last took 120 s → it runs and the related run is
      left out; 121 s or never run → offered; lint never run → runs; lint last took
      121 s → offered; no way to run some tests → only the full suite, by the same
      rule; `quick_check_secs = 0` → no full suite by itself.
- [x] Tests for files: PHP and TypeScript in one directory with `covers`
      (acceptance 11); a file no setup check covers keeps its detected checks;
      **Project checks** and an approved plan's checks still apply.
- [x] Implement it: `floor_checks_with_declared`, `propose_completion_checks` and
      `propose_scoped_checks` leave out detected checks for the files a setup
      covers. One function decides it for all three.
- [x] A check that asks every time runs at completion and after a repair, not after
      each patch. That is any Docker check, and any check when the opened folder
      is not in a Git work tree.
- [x] The gate and recovery read the setup in force and the selected tests from
      storage, beside `with_project_checks`. Test: settle after a restart gives the
      same required set.
- [x] A full suite that was not run is never a `CompletionReason`. The report
      carries `offered: Vec<OfferedCheck>`, and the text says "The full test suite
      was not run" with the command. After a related run it never says that all
      tests passed.
- [x] Every finished run records its history. A related run does not set
      `last_full_ms`. A stopped or timed-out run records nothing and reads "not
      finished".
- [x] **Workers:** a worker uses the setup of the project it was started from,
      found through its worker record, without its Docker checks. Its report says
      "Left out: runs in Docker, which uses the main checkout".
- [x] Acceptance 3 with the `several-repositories` fixture: one subproject touched
      runs only its checks; all three touched reports each, in order; the backend
      failing leaves the task not done.

Checks: `cargo nextest run -p workspace-engine -E 'binary(setup_checks) + binary(verification_loop) + binary(completion_settlement) + binary(crash_recovery) + test(/floor|config_reference/)'`,
and the deterministic eval tier.

## Task 8 · When a check fails or cannot run (req 14–16, 19, 20)

Files: create `workspace-engine/src/check_failure.rs`; modify
`workspace-engine/src/{verification,provenance,command_runner}.rs`,
`workspace-engine/src/chat/{verify,pending,repair}.rs`; create
`workspace-engine/tests/setup_failures.rs`.

Produces:

```rust
pub enum FailureStep {
    Prepare { commands: Vec<SetupCommand> },    // offer Install and Start, then run again
    RunAgain,
    Unreliable,                                 // passed the second time
    Repair { files: Vec<String> },              // the output names a changed file
    AskUser,                                    // Try to fix, or Leave them
}
pub fn next_step(run: &FailedRun, history: &CommandHistory, prepared: bool, ran_again: bool) -> Option<FailureStep>;
/// Changed files that the output names, also through a container's path.
pub fn named_changed_files(output: &str, changed: &[String], files: &[String]) -> Vec<String>;
pub struct MissingTool { pub program: String, pub hint: Option<String> }
```

- [x] A table test for `next_step`, one row for each row of requirement 14's table
      and for: never passed before and Start not run → `Prepare`; prepared and still
      failing → `RunAgain`; a stopped run → neither passed nor failed. A baseline of
      spec 102, where one exists, is asked first.
- [x] Tests for `named_changed_files`: `src/Invoice.php:42`, `/app/src/Invoice.php`
      and `./src/Invoice.php` name `api/src/Invoice.php`; `Invoice.php` alone does
      only when no other project file has that name; `OtherInvoice.php` does not.
- [x] `Prepare` uses the check card (`pause_for_check_batch`) with the title "The
      checks may need something first" and the setup's commands with their sources.
      Declining goes on without that check. Each command is offered once a session.
- [x] `UnavailableInfrastructure` for a live check: only when the setup says Docker
      and the output holds Docker's or Compose's own message. Extend
      `docker_diagnostic` to be asked by setup, so a `make` target gets it too, and
      add "service … is not running". Then Start is offered, also when the check
      has passed before.
- [x] A Docker check that is stopped or times out says "Tests may still be running
      in the container", with the service name when it is known.
- [x] `Repair` is one exception in `provenance::repair_targets`, for a setup check
      without a baseline whose second run also failed and named a changed file.
      Every other unknown failure stays without a repair.
- [x] `AskUser` settles the task as not done, with two engine-owned actions,
      `TryToFix` (runs `run_repair_turn` once) and `LeaveFailing` (records the choice, so
      the gate accepts that failure as it accepts one that existed before). Reload
      keeps both.
- [x] Exit code 127, or `MissingExecutable`: "`composer` is not installed", with
      `brew install composer`. A small table: php, composer, node, pnpm, yarn, bun,
      python3, java, gradle, maven, dotnet, go, docker. Another program is named
      without a hint.
- [x] No tests: a setup without a `Tests` check runs its best other check and says
      "No test covers this change".
- [x] Acceptance 1, 2 and 7 with a scripted `docker`, `pnpm` and `composer`,
      stopped containers and missing dependencies included. No wording says that
      the change failed when a check could not run.
- [x] Acceptance 4 and 13 as eval scenarios, `misleading_compose_file.toml` and
      `instructions_above.toml`: the setup uses the sibling's `Makefile` target, and
      a check named only in the parent's `AGENTS.md` runs with that file as its
      source.
- [x] Turn the setup step on.

Checks: `cargo nextest run -p workspace-engine -E 'binary(setup_failures) + binary(/repair_/) + test(/check_failure|docker/)'`,
and the deterministic eval tier.

## Task 9 · Labels, offers and the full suite in the conversation (req 4, 13, 14, 20, 21, 25, 28, 29)

Needs #120 and #123 Done.

Files: `desktop-shell/static/{app.js,style.css}`,
`desktop-shell/src/{routes,lib,desktop_api,session_api,terminal_runs}.rs`, `desktop-shell/src/tests.rs`,
`workspace-engine/src/chat/{setup_step,verify}.rs`, `docs/UI_STYLE_GUIDE.md`.

Produces `POST /api/project-setup/save`, `/dismiss` and `/draft-instructions`, each
with `repo`, `session` and `subproject`, and `taskOffers` in the session payload:
`{ kind: "saveSetup" | "draftInstructions" | "writeTest", subproject }`.

- [x] One line for each touched subproject in the report, from
      `report.subprojects`. With one touched, its name appears once. The page
      decides nothing: every word comes from the engine.
- [x] Changed files and plan steps carry the subproject's name in the patch panel
      and the plan. A file of the parent folder carries the parent's name, and,
      without Git there, "Git cannot undo this change".
- [x] The approval card of a setup command shows its source and "Runs in Docker".
      A `Suggested` one reads "Suggested by the model, not found in the project".
- [x] **The full suite** is a command block of #123 in the report, with "Last run:
      47 min" when known, and a copy button. When its run ends, the engine records
      the duration, and the result counts as a check only if no file changed
      meanwhile. It starts no model call. Test acceptance 12: a run longer than
      `command_timeout_secs` ends as passed, and the task was complete before it.
- [x] **Save** and **Not now**, once a session, after a task whose setup check
      passed. After **Save**, the offer to draft an `AGENTS.md`, unless the
      subproject has one or the parent's names its path or directory name. The
      draft is an ordinary task that ends in a patch.
- [x] The offer to write a test, when no test covered the change.
- [x] No offer blocks: typing a message works, and leaves the offer in place.
      Reload shows the same state.
- [x] Look at it with `serves_the_ui_for_manual_inspection` on its own port and data
      directory, stopped by PID: one repository, three repositories, a narrow
      window, keyboard only.
      Three repositories and the keyboard were looked at during Task 11: Shift+Tab
      reaches the offer, the plan and the report from the message box, each shows its
      focus, and Return opens the report and presses **Save**. Known: after **Save**
      the focus is on nothing instead of the message box.

Checks: `node --check crates/desktop-shell/static/app.js`, `npm run lint:web`,
`cargo nextest run -p desktop-shell -E 'test(/project_setup|task_offer|app_js/)'`.

## Task 10 · Settings (req 14, 23)

Files: `desktop-shell/static/{app.js,index.html,style.css}`,
`desktop-shell/src/{routes,lib,config_api}.rs`, `damaian-cli/src/main.rs`.

Produces `GET /api/project-setup?repo=` and `POST /api/project-setup` (one
subproject's setup, or its removal), and `damaian project-setup <repo>`, which
prints the setups, their sources and whether each command has worked.

- [x] **Settings › General › Project setup**, above **Project checks**: for each
      subproject its commands, where each runs, its source, and "Worked here" or "Not
      run yet". **Edit** and **Remove**. Without a setup: "Damaian works this out
      the first time it changes this project."
- [x] An edited command becomes `User` and keeps its place when a new proposal
      comes. The route validates it like a proposal: same bounds, same refusals.
- [x] "Run the full test suite by itself when it takes at most … minutes" for
      `quick_check_secs`.
- [x] Route tests, with a repository that is not the one selected, a directory
      outside the project, and a blocked command, which is stored and still
      blocked when it would run.

Checks: `npm run lint:web`, `cargo nextest run -p desktop-shell project_setup`,
`cargo nextest run -p damaian-cli project_setup`.

## Task 11 · Real projects, documentation and close-out (acceptance 10)

- [x] With the owner's OK and key, and in copies with a data directory of their own:
      one public PHP project that uses Docker and one public TypeScript project.
      Ask before downloading either. Each gets one small change. Record here: the
      proposed setup, whether each source was right, what ran, tokens for the
      setup step, and what went wrong.
      **TypeScript, 2026-12-29:** `unjs/ofetch`, `deepseek-v4-flash`, a fix of one
      function, tried twice from a fresh copy without its packages.
      - Setup: `pnpm install`, `pnpm lint`, `pnpm build`, the full suite, and
        `pnpm vitest run <tests>` for related tests. Each named source was right;
        the two Vitest commands were marked as the model's own suggestion.
      - Ran: the first run of each check failed without packages, Damaian offered
        the install, and then all three passed. It offered a test for the change,
        and to save the setup.
      - The setup step took about 31,000 tokens in six calls each time.
      - Wrong, and fixed: a watcher (`pnpm dev`) was offered as what the checks
        need, and would never have ended; the reasons on the approval card left
        its commands no width; under 1100 pixels the whole window scrolled; a
        card restored after a restart said "repository root" for every check and
        had lost its source.
      - Also fixed, by the owner's decision: the report said "Not verified"
        although each check passed, because a changed `.ts` file always asked for
        a browser check. It now asks only once a page was opened (spec 23 §5.4).
      **PHP, 2026-12-29:** `BookStackApp/BookStack` (Laravel, Docker Compose), the
      same model, a fix of one function and its test. Tried four times, each from
      a fresh copy without packages; the last run is the one that counts. A local
      Compose override left out its Node and mail services.
      - Setup: `docker compose up -d db`, `composer install`, migrating and seeding
        the test database, PHPUnit with a form for related tests, `composer lint`
        and `composer check-static`, all but the first inside the `app` service.
        The sources named were right. PHPUnit and the database commands were
        marked as the model's suggestion, because it named too few files.
      - Ran: the checks could not run at first, Damaian offered the four commands
        in the right order, and then PHPUnit (2 tests, 16 assertions), the lint
        and the static check passed. The project prints its environment on every
        run, and the database password was removed from everything stored.
      - The setup step and the answer after it took about 125,000 tokens in ten
        calls.
      - Wrong, and fixed: the model read files until its rounds were gone and
        proposed nothing, so npm checks were offered for a PHP change (two rounds
        are now kept for the answer); **after an install that failed, PHPUnit
        loaded nothing, PHP ended with 0, and the report said that the tests had
        passed** (a failed install now leaves its checks as "could not run", and
        so does a PHP tool that did not load); a database command came before the
        install it needs; starting every service also started a web container that
        installed the packages at the same time; `docker-compose` in a guide did not
        count as the source of `docker compose`; and the live report stood twice,
        as text and as its card.
      **Five more languages, 2026-12-29.** The owner asked for these before the
      release, and in Docker, so that nothing is installed on the Mac. None of the
      five projects brings a Compose file. Each copy got a small one, and a README
      line that says so, written for the trial. So the trials show how Damaian works
      out a setup with containers, not that these projects ship one. The same model
      made one small change with tests in each:

      | Language | Project | What ran in the container | Result | Input tokens, calls |
      |---|---|---|---|---|
      | Python | `python-humanize/humanize` | related tests | passed (23 tests) | 131,000, 11 |
      | JavaScript | `expressjs/cors` | lint, tests | passed (50 tests in the full suite) | 110,000, 9 |
      | Kotlin | `cashapp/barber` | `gradle :barber:test` for two test classes | passed (8 tests) | 279,000, 17 |
      | Java | `apache/commons-cli` | static checks, `mvn test` for four test classes | passed | 276,000, 15 |
      | C# | `ardalis/GuardClauses` | Release build, related tests, the full suite | passed (972 tests on each of two runtimes) | 1,032,000, 34 |

      - The commands and the sources they named were right, also after the fixes
        below. Commands put together from a guide and the README were marked as the
        model's suggestion.
      - Python, JavaScript, Java and C# were tried more than once. The first Python
        and C# containers lacked Git and an older runtime, and the first Java run
        failed on the trial's own Compose file, which had no licence header.
      - C# used by far the most tokens: the model ran the tests itself, one command
        at a time, before Damaian's own checks. Its symbols are not in the index, so
        code is found by text search only.
      - Wrong, and fixed: the model proposed tools on the Mac although the project
        had a container for them; it sent `PLACEHOLDER` as the whole content of two
        files, which is now refused; a build check in a stopped container read "The
        change does not build"; several tests for one option were joined in a way
        Maven, Gradle, `dotnet` and others do not take; a `dotnet format` check that
        the project itself says fails made a correct change "failed"; a Java stack
        line could not be matched to its file when two packages have a file of one
        name, so no repair was offered; and **Try to fix** and **Leave them** stood
        inside the closed details.
- [x] The owner's own multi-repository workspace, by the owner or beside them.
      Record only what a reader needs, without names.
      **Skipped by the owner's decision, 2026-12-29.** Nobody has tried a setup and a
      checked change in that workspace. The nearest run is the made-up workspace
      below, which is small and does not use Docker.
- [x] Repeat what `context.md` §3 found with the small made-up workspace. Each
      "Does not" that this spec covers now works.
      **2026-12-29,** with a real model: a parent folder without Git, an
      `AGENTS.md` that gives the order of work and the backend's only test command,
      and a contract, a Python backend and a JavaScript client. One request for a new
      field changed the contract, then the backend, then the client. The backend's
      check named `AGENTS.md` as its source and the client's its `package.json`. The
      report said "backend passed, web passed, contract was not checked", where the
      earlier run called everything complete. About 222,000 input tokens in 34 calls.
      The other three points of that list are outside this spec and stay as they are:
      Git status for the parent folder, PHP symbols, and workers from the parent.
- [x] Check every acceptance criterion against a named test or a recorded run.
      Checked 2026-12-29. 10: the trials above, without the owner's workspace, which
      the owner waived. 1, 2 and
      7: `setup_failures.rs`. 3, 11 and 12: `setup_checks.rs`. 4 and 9:
      `project_facts.rs`. 5: the `a_single_repository_…` tests. 6: `project_setup.rs`.
      8: `project_setup.rs` and `project_facts.rs`. 13:
      `a_check_that_only_the_parents_agents_md_names_is_used_with_it_as_source`,
      `subproject_instructions_reach_a_task_in_another_subproject` and the run above.
- [x] `docs/USER_GUIDE.md`: several repositories in one folder, how Damaian finds a
      project's checks, related tests and the full suite, saving a setup.
      `docs/TROUBLESHOOTING.md`: containers not running, a missing tool, "not
      checked", an unreliable test. `SECURITY.md`: a setup authorises nothing and a
      repository cannot write one. Say which languages were tried with a real
      project, and call no other one supported.
- [x] `CHANGELOG.md`: remove the Unreleased item. Status line, README row, "What to
      build next", header dates, this table, and every `Depends on:` that names
      this spec.
- [x] After CI passes, record the gate result: the full seven-check gate passed in CI
      on 2026-12-29.
