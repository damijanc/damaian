# Feature Spec: Project Setup

Status: Done 2026-12-29 (specified, approved by the owner and started 2026-12-27; all eleven tasks in [tasks.md](tasks.md); the full seven-check gate passed in CI on 2026-12-29)
Order: 122 of 124
Plan: none yet. This came from a review of language support with the owner on
2026-12-27, not from a work package.
Depends on: [#24](../24_repository_map_and_monorepo_boundaries/proposal.md)
(project roots) — built;
[#109](../109_fast_verification/proposal.md) (plan and project checks) — built;
[#120](../120_patch_review_panel/proposal.md) (the patch panel, which this spec
labels) — built;
[#123](../123_run_commands_from_chat/proposal.md) (running a shown command in the
terminal) — built (Done 2026-12-28).

What exists today, what a real workspace showed and the reasons for each
decision are in [context.md](context.md).

## 1. Intent

Damaian must be usable on other people's projects. A project is **supported**
when a user opens it, asks for a change, and Damaian finds the right code, runs
the project's own checks and uses the failures to correct itself (owner,
2026-12-27).

This spec is the first of six parts. It covers one question: **how is this
project set up and checked, and where do its commands run?** The others are Git
per repository, following a feature across projects and remembering the path
(`context.md` §4), finding code, reading failures, and picking up existing agent
harnesses. Their order is open.

Two people use it:

- **The newcomer** knows their programming language but has never used a coding
  agent. They clone a repository, open it and type what they want. They are the
  first priority.
- **The experienced user** already has `AGENTS.md` files and commands in place,
  and expects them to be followed without being asked again.

What it looks like for the newcomer:

```text
You:      Invoices with a 0% tax rate show the wrong total. Fix it.

Damaian:  ...finds the code, shows the change, you approve it...

          This Symfony project runs its tests in Docker, and its
          containers aren't running, so I can't run the tests yet.
          docker compose up -d          from README.md
          [Run]   [Continue without tests]

Damaian:  Fixed in InvoiceService.php. 6 related tests passed.
          I did not run the full suite. To run it in the terminal:
          docker compose exec app vendor/bin/phpunit   [▶] [copy]
          Remember how this project is set up?   [Save]   [Not now]
```

## 2. Goals, non-goals and anti-goals

**Goals**

- A new user gets their project's real checks run without configuring anything.
- What a project declares wins over what Damaian guesses.
- A folder holding several repositories works as one project.
- **Mixed languages are the normal case,** between repositories and inside one
  (owner, 2026-12-27). Nothing assumes that a project has one language, one
  package manager or one place where commands run.
- No fixed list of ecosystems decides what is possible (owner, 2026-11-12).

**Non-goals**

- Status, diff, undo, commit or pull request per repository. That is part 2.
  Until then these behave in a multi-repository folder as they do today.
- Better symbol search, and parsers for more test tools (parts 3 and 4).
- Reading `CLAUDE.md`, Cursor or Copilot instructions (part 5).
- Installing languages or tools such as PHP, a JDK or Docker.
- Changing which commands need approval, except requirement 18, which tightens.
- Applying a nested repository's `.damaian/config.conf`. It is not read today
  when the parent folder is open, and that does not change here.
- Git submodules and linked worktrees as subprojects.
- An `AGENTS.md` above a repository that is opened by itself (owner,
  2026-12-27). Only opening the parent folder counts.
- Following a feature across projects, and the memory it needs. It builds on the
  subprojects defined here (`context.md` §4).

**Anti-goals: these would make it a failure even if it works**

- The user has to choose or switch between subprojects.
- A setup wizard appears when a project is opened.
- Damaian presents a guess as a fact, or "could not run" as "your change broke
  it".

## 3. Approaches

| | How | Trade-off |
|---|---|---|
| A. More built-in rules | `composer.json` means `composer test`, and so on | Instant and predictable, but it is the fixed list the owner ruled out. It cannot tell which container runs the tests, and in the workspace in `context.md` it would start the wrong one |
| B. The model works it out | The model reads the README, CI and scripts, and proposes a setup | Works anywhere, but costs tokens, varies between runs, and nothing checks an invented command |
| **C. Damaian collects facts, the model combines them** | Damaian gathers what the project declares; the model picks and combines; every command shows its source and counts as working only after it has run | The most to build, and a few file readers to maintain |

**The owner picked C.** A newcomer cannot tell when a suggested command is
wrong, so its source and the proof that it ran matter most to them.

## 4. Requirements

### One project, several repositories

1. **A folder that holds repositories is one project.** When the opened folder
   is not inside a Git work tree, each directory below it with its own `.git`
   directory is a **subproject**. Vendor directories and the depth limit of
   spec 24 apply. A subproject is a project root even without a manifest.
   Roots found inside it stay roots and belong to it.
2. **A single repository has no subprojects.** When the opened folder is itself
   in a Git work tree, nothing about subprojects appears anywhere, including
   for repositories nested inside it.
3. **One prompt, one conversation.** The user never selects a subproject.
   Damaian works out which ones a task concerns and shows them on the plan. It
   asks only when it cannot tell.
4. **Subprojects are labels.** Plan steps, changed files, checks and the final
   report name the subproject they belong to. No label opens a view or changes
   the scope of the session. When a task concerns one subproject, its name
   appears once in the report, not on every line.
5. **Instructions that cover the others are seen.** In a project with
   subprojects, the model is given each subproject's path and the opening of
   its `AGENTS.md`, within the existing instructions budget. It is told to read
   in full those that bear on the task, and to follow any order they give for
   work that spans repositories. A subproject's own rules still govern only the
   files inside it.

### Working out a setup

6. **A setup describes one subproject,** or the whole project when it has no
   subprojects. It holds:

   | Part | Meaning | Example |
   |---|---|---|
   | Install | Fetch dependencies | `composer install` |
   | Start | Bring up what the checks need, and end by itself; no development server or watcher | `make up` |
   | Checks | Tests, lint, type check, build | `make backend-test` |
   | Related tests | How to run only some of the tests | `vendor/bin/phpunit <files>` |
   | Where | On this Mac, or in Docker | Docker, service `backend` |
   | Notes | What a reader must know | "Restart the backend after editing the API contract" |

   Each command has a directory inside the opened folder and a source. Any part
   may be empty. No value is ever copied into a setup from a Compose or `.env`
   file. A command keeps what its source spells out, such as `APP_ENV=test`.

   **A setup may hold several of each,** because one repository often mixes
   languages: a PHP application with a TypeScript front end can have both
   `composer.json` and `package.json` in the same directory. So **Where**
   belongs to each command, not to the setup, and each check says which files
   it covers. A check that does not say covers its whole directory.

   **A check passes with exit code 0,** and nothing else says how to read it. The
   model is told (added 2027-01-01) to write a search that must find nothing as
   `! grep …`, here and in a plan. `grep` alone ends with 1 when all is well.
7. **Damaian collects the facts.** With no model call, it reads what the
   project declares: scripts in `package.json` and `composer.json`; which
   package manager's lock file is present; `Makefile` and `justfile` targets
   with their recipes; Compose service names, build folders and the files that
   define them; commands in CI workflows; build wrappers such as `gradlew` and
   `mvnw`; and the manifests known today. Restricted files are not read,
   secrets are removed, and Compose environment values are dropped.
8. **The model combines them.** It is given the facts, and may read any other
   file with its ordinary tools, so a project whose files Damaian has no reader
   for still works. It proposes a setup through a tool, naming the source file
   of each command.
9. **Damaian checks each source.** A command is **declared** when it appears in
   the file named, or invokes a script or target that file defines. A command
   put together from several facts is **combined** and names them all. Anything
   else is a **suggestion** and is called one wherever it is shown.
10. **This happens when a task needs it:** the first time a task is about to
    change, or has changed, a subproject with no setup. Opening a project,
    asking a question or reading code never triggers it.
11. **No question comes first.** Damaian uses the proposed setup for the task
    straight away. The user sees each command, its source and where it runs on
    the ordinary approval card.

### Using a setup

12. **Its checks are the subproject's checks.** Only checks that
    cover a changed file are considered, and requirement 14 decides which of
    them run. They replace the ones Damaian
    detects from manifests for the files they cover; other files keep their
    detected checks. Checks the user wrote under **Project checks** still
    apply as well, and an approved plan's checks work as they do today. A check
    that would ask for approval on every run, as `docker` commands do and as
    every check does in a folder that is not a Git work tree, runs when the task
    completes and after a repair. It does not run after every patch. Other checks
    run when detected checks do.
13. **Each touched subproject is checked,** and the report gives each its own
    line. One failure that is neither unreliable nor left by the user
    (requirement 14) means the task is not done, and the report says which part
    failed. A subproject with no check does not hold the task back: it reads
    "not checked", and the report does not call the whole task verified. A
    declined check counts as it does today.
14. **Related tests run, not the whole suite.** Large suites are slow, sometimes
    hours, and often unreliable (owner, 2026-12-27). So:

    - **Nothing is tested before the first change.**
    - **After a change, only the related tests run:** those for the changed
      code, as the model picks them from the project, using the setup's way to
      run some of the tests. Damaian's limit for one command applies to them
      too. A name goes to the command that can run it (added 2027-01-01):
      `cargo … --test` takes only the name of a file in a package's `tests`
      folder, each behind a `--test` of its own. A name no command can run is
      refused when the model picks it.
    - **The full suite runs by itself only when it is known to be quick:** its
      last full run here took two minutes or less. A user setting changes that
      limit.
    - **Lint, type checks and builds** run by themselves until one is known to
      take longer than that. From then on it is an offer too.
    - **Otherwise the full suite is an offer** in the final report, with how long
      it took last time, when that is known. Skipping it does not hold the task
      back.
    - **Running it outside Damaian is just as good** (owner, 2026-12-27). The
      report always shows the command to copy beside the offer. Damaian does not
      ask for the result, and says only that it did not run the suite itself.
    - **The offer runs in the terminal panel** (requirement 28), where Damaian's
      limit for one command (`command_timeout_secs`, ten minutes unless changed)
      does not apply. So a suite that takes hours can be offered too.
    - **The report says exactly what ran.** It never says or implies that all
      tests passed after a partial run.
    - When a project has no way to run some of its tests, the full suite is all
      there is, and the same rules decide whether it runs.

    **When a related test fails,** only the failing tests run again:

    | Second run | Damaian |
    |---|---|
    | They pass | Reports them as unreliable and repairs nothing |
    | They fail, and the output names a file the task changed | Proposes a repair, reviewed like any other change |
    | They fail, and nothing points to a changed file | Says that they may have failed before, and offers **Try to fix** and **Leave them** |

    A run that was stopped by a time limit is "not finished". It is neither
    passed nor failed. Where the usual comparison with the code before the task
    is possible (spec 102), its answer comes before this table.
15. **"Could not run" is not "failed".** Until a check has passed once, a
    failure first leads to an offer of the setup's Install and Start commands
    that have not been run in this session, and then to a second run. Only
    after that is it handled as a test failure, by the table in requirement 14. No code is repaired on the
    strength of the first failure. "Has passed once" belongs to one command in
    one directory of this project on this Mac, and starts again when the command
    changes. For a setup that is not saved, it lasts for the session. Install
    and Start are ordinary command approvals. Declining them continues the task
    without a check that could not run, as declining the check itself does. A
    check that ran and failed keeps its failure (corrected 2027-01-01): declining
    used to replace it, so the report said "No check ran" and the task ended
    complete. When an approved
    Install fails, the checks that waited for it do not run and are reported as
    "could not run": a half-installed tool can end well without checking
    anything (found on a real PHP project, 2026-12-29).
    A run that found no test to run has not failed either (added 2027-01-01). It
    checked nothing, so the task is not complete on its strength, and installing
    the dependencies is not offered for it. Found when a finished task on this
    repository ended as failed, and the report blamed the change.
16. **Stopped containers are recognised later too.** When a check that runs in
    Docker fails because Docker or its service is not running, the report says
    so, Damaian offers the Start command, and the check runs again.
17. **Every command still goes through the command policy.** A setup authorises
    nothing, whoever wrote it and whether or not it is saved. The card for a
    command such as `make backend-test` says that it runs in Docker when the
    setup says so.
18. **Commands that fetch packages are marked as using the network:** at least
    those of Composer, Cargo, Bundler, `dotnet` and Go, and the forms missed
    today for npm and yarn, such as `npm ci` and plain `yarn`.
19. **A missing tool is named.** Damaian says what is missing and how it is
    usually installed on a Mac. It does not install it.
20. **No tests is said plainly.** Damaian runs the best check there is, for
    example a type check, says that no test covers the change, and offers to
    write one.

### Remembering it

21. **Save is offered once, after the task,** when at least one of the setup's
    checks passed. **Save** keeps it in Damaian's own data on this Mac, for this
    project. Nothing is written to the repository. **Not now** does not ask
    again in this session, which goes on using the setup. This offer, the one in
    requirement 25 and the one to write a test do not block: the user can ignore
    them and type the next message.
22. **A fully declared setup is remembered without asking,** when all of its
    commands come from an `AGENTS.md`. One line in the conversation says so.
    This is the experienced user's path.
23. **Settings › General shows it.** For the selected project: each
    subproject's setup, the source of each command, and whether it has worked
    here. The user can edit or remove it. What the user wrote is never replaced
    by a new proposal.
24. **It notices change.** When a file a command came from no longer supports
    it, Damaian works that part out again at the next task that needs it. If
    the user edited that part, it says so and leaves it alone.
25. **Writing it down for others is a separate offer.** After **Save**, for a
    subproject without an `AGENTS.md`, Damaian offers to draft one. It goes
    through the ordinary patch review. It is never written otherwise.
26. **Workers use only the checks that run on this Mac.** A worker's own
    checkout is not the one the containers have mounted, so a Docker check could
    pass without testing the worker's change. It is left out, and the worker's
    report says so. A worker finds the setup of the project it was started from.

### When Damaian falls back to detection

27. **Today's detection stays as the fast path and the fallback,** for example
    when the model proposes nothing. It is corrected where it runs the wrong
    command: it uses the package manager whose lock file is present, the
    project's `gradlew` or `mvnw` when there is one, and recognises
    `build.gradle.kts`. `bower_components` counts as a
    vendor directory.

### Running a command in the terminal

28. **An offered check is a command block of
    [spec 123](../123_run_commands_from_chat/proposal.md)** (owner, 2026-12-27): **Play**
    runs it in the open terminal with no time limit, the output appears under
    it, and watching it costs no model call. This spec adds two things:

    - The duration is remembered for requirement 14.
    - If files changed while it ran, the result does not count as a check of the
      new code.

### Instructions and documentation above the repositories

Teams often keep one `AGENTS.md`, and sometimes the documentation, in the folder
above the repositories (owner, 2026-12-27).

29. **With the parent folder open, they belong to the project.**
    - The parent's `AGENTS.md` applies to every subproject and comes before
      theirs. When the instructions budget is short, the openings of the
      subprojects' files (requirement 5) are cut first.
    - Facts for a setup are also collected from it and from the documentation
      beside it. A command found there names that file as its source, and counts
      as coming from an `AGENTS.md` for requirement 22.
    - Requirement 25 makes no offer for a subproject the parent's `AGENTS.md`
      already describes.
    - A change to a file in the parent is labelled with the parent's name. When
      the parent is not in Git, the change says that Git cannot undo it.

## 5. Design

The builder decides names, storage format and module boundaries. These points
are fixed:

- **Extend spec 24's roots; do not add a second notion of a project.** The
  index already records each nested `.git` directory as a skipped entry, so finding
  subprojects needs no second walk. That record depends on `.git/` being ignored,
  and a user's own `ignore_patterns` replaces the defaults, so subprojects must
  be found in that case too.
- **Extend the declared floor of spec 109** to carry a setup's checks into
  verification, so the completion gate keeps one definition of what is
  required. Today it only adds checks, picks them by directory and runs them at
  completion. Here they replace detected ones, are picked by file, and may run
  per change. The setup in force must survive a restart in the middle of a task,
  as `project_checks` does.
- **Reuse `UnavailableInfrastructure`** (spec 102) for requirement 16. It must be recorded only
  for a check whose setup says Docker and whose output carries
  Docker's or Compose's own message. Anything else stays a failure.
- **A saved setup is the user's.** Repository configuration and permission
  profiles cannot add or change one. Repository content reaches it only through
  the proposal, and every command in it is approved like any other.
- **Setup text is untrusted.** Notes and sources come from the repository. They
  are data in the prompt and reach the page as text.
- **The proposal is not an approval and not a question.** It does not pause the
  turn, so no new kind of pending decision is added. The offers after a
  task are cards that do not block (requirement 21).
- **The repair rule of spec 102 is widened in one place only.** Today a failure
  of unknown origin is never repaired automatically. The second row of the table
  in requirement 14 allows it for a setup's check that has no baseline. What
  the output names is read by the engine, not claimed by the model.
- **The completion gate must accept a full suite that was not run.** What it
  requires is the related tests and the quick checks.
- **Stopping a command that runs in a container does not always stop the work
  inside it.** A timed-out or stopped Docker check must not leave tests running
  there without the user being told.

- **Reading facts is bounded** in files, bytes and time. When a limit cuts
  something off, the model is told.

## 6. Acceptance criteria

1. **PHP in Docker.** A fixture with a Compose file, stopped containers and
   PHPUnit: a one-file fix offers Start with its source, runs the tests in the
   container, only the related ones, reports them, and offers the full suite and
   **Save**. The next task in the same
   project asks nothing about setup.
2. **TypeScript on the Mac.** A fixture using pnpm with no dependencies
   installed: Damaian offers `pnpm install`, then runs the project's own test
   script with pnpm, not npm.
3. **Several repositories, several languages.** A folder with three
   repositories (an API contract, a PHP backend tested in Docker, a TypeScript
   web client tested on the Mac): a task in one shows one subproject and runs only its
   checks. A task across all three follows the order given in a sibling's
   `AGENTS.md`, runs the backend and web client checks, and reports each. With
   the backend's failing, the task is not complete.
4. **The misleading Compose file.** A backend with its own Compose file, and a
   README and `Makefile` that point to a sibling's: the setup uses the
   `Makefile` target.
5. **Single repository.** No subproject wording appears in the interface or the
   prompt, also with a nested repository present.
6. **Sources.** A command that is not in the file the model named is shown as a
   suggestion.
7. **Could not run.** A first failure caused by missing dependencies or stopped
   containers produces no code repair and no "your change failed" wording. Tests
   that pass when run again are reported as unreliable. A failure that names a
   changed file is repaired, and one that does not is left to the user, in Docker
   and in a multi-repository folder.
8. **Safety.** A saved setup whose command the policy blocks is still blocked.
   A repository cannot add or change a setup through its configuration. No value
   from a Compose or `.env` file appears in the collected facts, the saved setup
   or the audit log. What the model reads with its ordinary tools follows
   today's rules.
9. **Facts for nine languages.** Unit fixtures for PHP, TypeScript, JavaScript,
   Python, Java, Kotlin, C#, Rust and Go give the facts requirement 7 names.
10. **Real use.** With a live model, one public PHP project that uses Docker,
    one public TypeScript project, and the owner's own multi-repository
    workspace each get a correct setup and a checked change. The other seven
    languages are not called supported until each has had the same run. JavaScript,
    Python, Java, Kotlin and C# had one before the release, in Docker (owner,
    2026-12-29; recorded in [tasks.md](tasks.md)). Rust and Go are later work.
    The owner waived the run in their own workspace on 2026-12-29, so it has not
    been tried there.
11. **Two languages in one repository.** A fixture with `composer.json` and
    `package.json` in the same directory: a PHP change runs only the PHP checks,
    a TypeScript change only the TypeScript checks, and a change to both runs
    both and reports each.
12. **Slow suites.** A fixture whose full suite outlasts the limits: no full run
    starts by itself, the task completes on its related tests, and the report
    says that the full suite was not run. The
    play button runs it in the open terminal past the command time limit, and
    the conversation then shows the result without a model call. A blocked
    command has no play button.

13. **Instructions above.** A parent folder without Git holds an `AGENTS.md` that
    gives the order of work, a `docs/` folder and two repositories. A task that
    touches both follows that order, and a check named only in the parent's
    `AGENTS.md` is used with that file as its source.

## 7. Left to the builder

- The tool's shape, the setup's storage format and the size limits.
- How much of each sibling `AGENTS.md` fits the instructions budget.
- The wording and layout of the Settings section, within the UI style guide.
- How fixtures stand in for Docker, so that tests never start a real container.
