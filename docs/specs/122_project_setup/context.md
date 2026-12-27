# Spec 122 context

Background for [proposal.md](proposal.md): what exists on 2026-12-27, what was
measured, and why each decision was made.

## 1. How this started

The owner asked whether Damaian supports the major technology stacks. Compared
with GitHub's 20 most used languages (Innovation Graph, Q2 2026), only Rust is
well supported. The owner's minimum is PHP, Rust, TypeScript, JavaScript with
Node, Kotlin, Java, Python and C#. Go was added as a ninth because part of it
already works; the owner did not object.

Damaian has so far been used mainly on its own repository. So this work is about
making real use possible, not about a reported failure.

## 2. What exists

| Area | Today |
|---|---|
| Project roots | `detect_roots` (`repository_map.rs`) makes a directory a root when it holds one of seven `PROJECT_MANIFESTS` (`command_policy.rs`). There is no `composer.json`, `build.gradle.kts` or C# project among them |
| Detected checks | `detect_in` (`command_policy.rs`) runs npm whatever the lock file says, `pytest` whenever `pyproject.toml` exists, and `mvn` or `gradle` rather than the project's wrapper |
| Checks from a plan | An approved plan's required checks are the floor of a root with no detected check. The planning tool already asks the model to take them from CI files, the `Makefile`, `justfile` or README (spec 109 D9) |
| Checks from the user | `project_checks.<repository_id>` in user config, edited under **Settings › General › Project checks**. They run at completion only |
| Docker | Spec 13: `docker` commands always ask, and four kinds of failure get an explanation. Nothing looks for a Compose file, and only a command that starts with `docker` is recognised |
| "Could not run" | `CheckTermination` has `MissingExecutable` (exit code 127) and `UnavailableInfrastructure`. Live checks never produce the second one; a baseline can |
| Instructions | The `AGENTS.md` files on the path of each collected file, root first |

## 3. What a real workspace showed

The owner's workspace is a folder that is not a Git repository and holds six:
product specs with the API contract, a PHP backend, a web client, Docker
orchestration, agent definitions, and deployment. The owner opens the parent
folder. A task usually changes one repository, and an interface change touches
several. It was read, not run.

- **Opening the parent works, as one project without Git.** All 666 files are
  indexed. The backend is not a root, and status and diff fail.
- **Only the web client has detected checks.** For the backend there are none.
- **It mixes languages and places.** The backend is PHP, tested in Docker. The
  web client is TypeScript, tested with npm on the Mac. The owner calls this mix
  "super common for real life projects".
- **The backend's test command is declared, but not in `AGENTS.md`.** It is a
  `Makefile` target, also named in the README. It runs PHPUnit through Compose
  in a container defined by a sibling repository.
- **There is a trap.** The backend also has its own Compose files, and its README
  says not to run Compose from there. A rule that looks for a Compose file picks
  the wrong one.
- **Files on disk mislead.** A `vendor/` directory exists on the Mac, but the
  container mounts its own, so its presence does not show that dependencies are
  installed where the tests run.
- **Some knowledge is not a command.** After the API contract is edited, the
  backend container must be restarted, or its tests read a stale copy.
- **The rule for work across repositories is in one sibling's `AGENTS.md`:**
  specs, then backend, then web client. That file is on no other repository's
  path, so today it is not loaded while the backend is being changed.

### What a small made-up workspace showed

Run on 2026-12-27 with a current build and a stand-in model that recorded each
request. The parent folder was not in Git. It held an `AGENTS.md`, `docs/`, and
three repositories: an API contract, a PHP backend and a TypeScript client.

**Works today**

- The parent's `AGENTS.md`, the matching document and the `AGENTS.md` of each
  repository whose files were collected all reach the model, the parent's first.
- One patch across all three repositories and the parent's `docs/` applies.
- A command with a directory, such as `git status` in the backend, runs there.

**Does not**

- **A broken repository can go unmentioned.** A change broke the backend's own
  test and left the client's passing. The report said "Verification complete: 1
  check passed". It listed the backend's file as changed, but not that nothing
  had checked it. `composer.json`, the `Makefile` and the parent's `AGENTS.md`
  all named the backend's test. The stand-in model did not run it, as a real one
  might have, but the engine did not notice either. Requirement 13 answers this.
- **`read_git_status` returns an empty text** for the parent folder instead of an
  error, so the model can read it as "nothing changed". The diff and log tools
  do report an error.
- The backend's `final class` and its `public function` are not found as symbols.
- A worker cannot start from the parent, because `create_worker_worktree` needs
  the top of a repository. This was read in the code, not run.

## 4. A second workspace: following a feature

A second folder of the owner's holds 14 repositories in PHP, JavaScript,
TypeScript, Go, Python and Terraform, and is not a repository itself. No
repository has an `AGENTS.md` at its root. The owner's need there is to "track
functionality through the multiple projects", and says that memory "is a must in
this case". Only its structure and one of the owner's own notes were read.

**What it means for this spec**

- Damaian finds no checks for the main PHP repositories.
- A documentation library under `bower_components` is taken for a project.
- With this many subprojects, the opening of every `AGENTS.md` may not fit the
  instructions budget. Names and paths must always fit.

**What it means for a later part, following a feature across projects**

The owner already writes such a trace by hand. It names the repositories
checked, the steps in order, the place in the code where values are merged, open
questions, and a corrected version of the flow. From this:

1. **The links are often data, not calls.** One project writes a file or a
   database column that another reads. Finding references cannot follow that, so
   a trace has to record what passes between two steps.
2. **A trace must be remembered,** by feature, as ordered steps. Each has its
   repository, its place in the code and what it hands on. The trace also keeps
   what is still uncertain and when it was checked.
3. **It must be checked again, not trusted.** A step whose file has changed is
   looked at again before it is relied on.
4. **A correction replaces what was wrong.** A wrong step remembered is worse
   than none.
5. **Code outside the opened folder matters.** That trace names code in another
   folder on the Mac.

Today's memory (specs 28 to 30) cannot hold this. An entry is one sentence of at
most 280 characters, by default at most five are recalled, by matching words, and
they are the first thing dropped when space is short. Entries cannot be listed,
edited or deleted in the app. In a folder that is not a Git repository, memory is
tied to the folder's path, so it is lost when the folder moves, and it is not
shared with a session opened on one of the repositories inside.

## 5. Decisions

| # | Decision | By | Why |
|---|---|---|---|
| D1 | Newcomer first, with the experienced user kept in mind | Owner | The newcomer has nothing to fall back on |
| D2 | Damaian collects facts and the model combines them | Owner | Proposal §3 |
| D3 | One project, one prompt, one conversation; subprojects are labels | Owner | Anything else "gets super confusing fast" |
| D4 | Git per repository is a separate part | Proposed; the owner did not object. Whether it or following a feature comes next is open | Large on its own, and invisible to a newcomer with one repository |
| D5 | The setup appears when a task needs it, not when a project opens | Proposed, shown to the owner | The newcomer came to get something done |
| D6 | Offer to install dependencies, never tools | Proposed, shown to the owner | Installing a language changes the user's Mac well beyond the project |
| D7 | Save to Damaian's data; an `AGENTS.md` is a separate offer | Proposed, shown to the owner | The second changes the repository |
| D8 | Nested repositories count only when the opened folder is not in a Git work tree | Builder's call | Linked worktrees and vendored checkouts inside a repository are not the user's subprojects |
| D9 | Checks that ask every time do not run after every patch | Builder's call | It would mean one prompt per patch. This covers `docker` commands, and every check in a folder that is not a Git work tree, where **Approve for this session** is not offered |
| D10 | Docker's approval rules stay as they are | Proposed, shown to the owner | Containers can reach files and services on the Mac. Any change is a decision of its own |
| D11 | Until a check has passed once, a failure is first treated as a setup problem | Builder's call | It needs no list of error messages per ecosystem |
| D12 | A setup taken entirely from `AGENTS.md` is remembered without asking | Builder's call, from "anything the project declares is used without asking about it again" | It grants nothing: each command is still approved |
| D13 | Package-fetching commands are marked as using the network here | Builder's call | This spec starts offering them. Today `composer install` and `cargo add` are not marked, while `npm install` is |
| D14 | Each check says which files it covers, and where it runs | Builder's call, from the owner's point on mixed languages | Two languages can share one directory, so a directory alone cannot choose the right check |
| D15 | Nothing is tested before the first change, and related tests replace full runs | Owner, 2026-12-27 | Running every check once beforehand was proposed, because Damaian repairs only failures it can show the task caused, and its usual comparison runs in a temporary copy of the repository. That is impossible without Git, and wrong in Docker, where the container still sees the changed files. The owner turned it down: a full run on a large project is slow or unreliable. An unreliable test would also have made the comparison wrong |
| D18 | Two minutes counts as quick | Proposed; the owner agreed. On some of their projects, tests take hours | A suite of hours cannot finish as one of Damaian's own commands, which stop after ten minutes by default. It runs in the terminal panel, in CI or outside Damaian, which the owner confirmed is fine |
| D20 | Offered checks run in the terminal panel from a play button, and Damaian watches until they end. The button is spec 123, because other commands handed to the user get it too | Owner, 2026-12-27; the details are proposed | The terminal exists and has no time limit. The owner chose the open terminal over a tab for each run, as cleaner |
| D19 | A failure is run again before anyone acts on it, and repaired without asking only when it names a changed file | Proposed, shown to the owner | It sorts out unreliable tests cheaply. A wrong repair still costs little, because the user reviews it |
| D16 | A subproject with no check does not hold the task back | Builder's call | Otherwise a change that also touches a documentation or deployment repository could never finish |
| D17 | Workers leave Docker checks out | Builder's call | The containers have the main checkout mounted |
| D21 | Instructions and documentation beside the repositories count when the parent folder is opened, and only then | Owner, 2026-12-27; the details are proposed | Tried the same day with a made-up workspace: with the parent open, its `AGENTS.md` and a matching document were already used. With one repository open, neither was, and the owner does not want that case covered |

## 6. What was not checked

- No tests, containers or language servers were run in the owner's workspace.
- No feature was traced in the second workspace.
- That **Approve for this session** is offered for a `make` target that starts
  Docker was read from the code, not tried.
