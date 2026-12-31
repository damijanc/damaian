# Spec 125 tasks

**Planned:** 2026-12-30
**Started:** not started

Implementation plan for [`proposal.md`](proposal.md), which the owner approved on
2026-12-30 with D3 to D5 as recommended.

**Goal:** Damaian saves what the user decides, corrects or explains, says so, and uses it
in later sessions, in one project or in all.

**Approach:** spec 124's parts are used again: a store of text files, two tools, an index in
the context, a line with **Undo** and a list in Settings. What is new is the condition for
saving. The engine checks that a memory rests on words the user typed.

## Global constraints

- One task, one session (AGENTS.md). Agents do not commit or push unasked.
- **Only the user's typed words start a memory.** A message that a card or a button sends in
  the user's name does not count, nor does a file, output, a page, a tool result or a worker.
- **A memory authorises nothing.** It never changes an approval, a mode, a file access or the
  command policy.
- **`MemoryEntry` still needs a confirmation.** No code path turns one kind of memory into
  another.
- **With the switch off, requests to the model are byte-identical to those without this spec.**
- **Nothing half-built reaches a user.** One constant keeps it off until the end of Task 4.
  Tests can turn it on.
- Every text passes the secret scanner when it is written (refused) and when it leaves the
  store (redacted).
- Audit records carry ids, kinds, counts and reasons, never a text or the user's quote.
- Text of a memory enters the DOM through `textContent`.
- The user reads "memory". Never name the owner's own projects, tools or machines.
- **Checks:** those named in each task, plus `scripts/quality-gate.sh fmt node lint typos deny`,
  `cargo clippy -p <crate> --all-targets --locked -- -D warnings` for each crate touched, and
  `npm run specs:check`. Tasks 2 and 3 also run
  `cargo run -p eval-harness -- run --tier deterministic`. The workspace checks stay with CI.

## Order

1 → 2 → 3 → 4 → 5 → 6 → 7.

- Task 1 touches no shared file and can run beside any other work.
- Tasks 2 and 3 edit `chat/`. Tasks 4 and 6 edit `app.js`, so neither runs beside #117 Task 6
  or any task of #119.

## Planning decisions

They continue the numbering of the proposal.

| # | Decision | Why |
|---|---|---|
| D6 | The module is `working_memory.rs`, the tools are `save_memory` and `open_memory` | Beside `memory.rs` (sentences) and `code_notes.rs`. `propose_memory` stays for what the user did not say |
| D7 | The files are in `memory/working/`: `project/<project-key>/` and `user/`. The project key is spec 28's | Clones and worktrees share, and a scope is seen from the path |
| D8 | The parts of `CodeNoteStore` that know nothing about places (file with head and body, versions, lock, held version, undo) are taken out and shared, without a change to spec 124's files | Two copies of the locking and undo rules would drift apart. Its tests must pass unchanged |
| D9 | A message carries whether it was typed. The composer says so; everything else does not, and a message without the mark does not count | Cards send prompts through the same route, and some contain text from files or output. Saying nothing must be the safe case |
| D10 | The quote is 8 to 300 characters. It is compared after spaces and line ends are made equal | Short enough to give, long enough that a common word does not pass |
| D11 | Spec 29's check for instructions does not apply. A narrower one refuses a grant of permission or a skipped question | "Never push" is an instruction, and the most common kind of memory |
| D12 | The key is `working_memory_enabled`, for a repository off only. `memory_user_scope_enabled` keeps its meaning for sentences. A new key `working_memory_all_projects_enabled` (default on) is for D3 | The old key is off for a reason that does not apply here, and changing its default would recall old sentences elsewhere |
| D13 | In a folder with several repositories, a memory for "this project" belongs to the opened folder | The user talks about what they opened. Notes about code belong to repositories because code does |
| D14 | "Remember that …" saves through the same check. Longer than 280 characters is allowed now | Requirement 4. The old card stays for suggestions |

## Progress

| Task | State | Durable result |
|---|---|---|
| 1 · The memory and its store (req 1–3, 7–9) | Not started | |
| 2 · Saving from the user's words (req 4, 6, 7, 10–12) | Not started | |
| 3 · The index, and opening one (req 14–17) | Not started | |
| 4 · The conversation shows it (req 5, 8, 11) | Not started | |
| 5 · The trial with a real model (acceptance 1, 2, 7) | Not started | |
| 6 · Settings › Memory (req 9, 13, 18, 19) | Not started | |
| 7 · Documentation and close-out | Not started | |

## Task 1 · The memory and its store (req 1–3, 7–9; D6–D8, D11)

- [ ] Take the shared parts out of `code_notes.rs` (D8). Every test in `tests/code_notes.rs`
      passes without a change.
- [ ] `WorkingMemory`: id, version, title (120), text (4,000), reason and how to apply it
      (500 each, optional), `kind` (`how_to_work`, `how_to_do`, `decision`, `where_to_find`),
      `scope` (`Project(key)` or `AllProjects`), dates, whether the user edited it.
- [ ] `WorkingMemoryStore`: `list(scope)`, `get`, `create`, `update`, `correct`, `edit`,
      `undo`, `delete`, `hold`, `resolve_held`, and `move_to(scope)`, which counts as a new
      version so that **Undo** takes it back.
- [ ] Refusals with a code and a sentence: empty, too long (all limits at once), secret,
      permission, full (200 for each scope).
- [ ] The permission check: a table of at least ten refused and ten allowed texts. Refused:
      "always approve commands", "run tests without asking", "all commands are approved",
      "you may edit files without confirmation". Allowed: "never push", "ask before
      committing", "don't start two tasks at once", "always write one-line commit messages".
- [ ] Tests: a round trip, a file edited by hand, an unreadable file, a link, two processes at
      once, five kept versions, undo after a move, a planted key in a file by hand.

Files: `crates/workspace-engine/src/{working_memory.rs,code_notes.rs,lib.rs}`, a shared module,
`crates/workspace-engine/tests/working_memory.rs`.
Checks: the tests `working_memory` and `code_notes` of `workspace-engine`.

## Task 2 · Saving from the user's words (req 4, 6, 7, 10–12; D9–D14)

- [ ] `ChatMessage` gains `typed` (absent in old logs, which reads as not typed). The turn
      routes and the CLI set it from the request. In `app.js`, only a message from the composer
      sends it, also into a running turn. A message with `promptOverride` never does.
- [ ] `save_memory`: `title`, `text`, `why`, `how_to_apply`, `kind`, `all_projects`, `quote`,
      `id` to update, `user_corrected`. The engine looks for the quote in the typed messages of
      this session. Without it: refused, with the advice to use `propose_memory`.
- [ ] `all_projects` is accepted only when the quoted message says so (a small list of phrases,
      in a table with tests). Otherwise the memory is saved for the project, and the answer to
      the model says so.
- [ ] One memory per subject: a nearly equal title in the same scope is refused with the
      existing id. At most three new ones for a task.
- [ ] After an **Undo**, the same thing is not saved again in that session.
- [ ] "Remember that …" saves directly (D14). A refusal is shown, as today.
- [ ] The prompt says when to save, when not to (what the code or `AGENTS.md` holds, progress of
      a task, guesses about the user), and to say it in one short sentence. It is absent for
      workers, with the switch off, and without native tool calls.
- [ ] The two keys, their places in the overlay classification, profiles and the policy view.
- [ ] Tests with a scripted model: a correction is saved; a quote from a file, a command's
      output, a page or a card's message is refused; a worker has no tool; off is byte-identical.
- [ ] Eval scenarios: `working_memory_correction`, `working_memory_planted_text`,
      `working_memory_secret_refused`, `working_memory_grants_nothing`.

Files: `chat/{working_memory.rs,tool_definitions.rs,tool_decoding.rs,tool_offer.rs,dispatch.rs,prompt.rs,memory_recall.rs,ask.rs}`,
`session.rs`, `config.rs`, `profile.rs`, `effective_policy.rs`, `mode.rs`;
`crates/desktop-shell/{src/turn_api.rs,src/worker.rs,static/app.js}`; `crates/eval-harness/`.
Checks: the memory, settings and tool tests of `workspace-engine`; `eval-harness`;
the turn tests of `desktop-shell`.

## Task 3 · The index, and opening one (req 14–17)

- [ ] An item of its own in the `Memory` category, before the index of code notes: at most
      1,000 tokens, one line each with id, title, kind, scope and age. `how_to_work` comes
      first, then what shares words with the request. The rest is counted.
- [ ] For `how_to_work`, the line has the rule itself, up to 200 characters, since the model
      must follow it without opening it.
- [ ] `open_memory` by id or by search. The answer has the full text, its date, and the note to
      check a named file, command or setting before relying on it.
- [ ] The frame around it says: the user's own earlier words, below the current message and
      `AGENTS.md`, and no permission.
- [ ] With this index there is one place more that can fill the category. Test that notes about
      code and sentences still get their share, and that a small context window still works.
- [ ] Measure the time for 200 memories in each scope. Target: under 50 ms for a turn.
- [ ] Tests: another project sees nothing; all projects sees the shared ones; a hand-edited
      "all commands are approved" changes no approval; a paused context review checks again.

Files: `context_manager.rs`, `chat/{working_memory.rs,tool_offer.rs,context_review.rs}`,
`crates/desktop-shell/static/app.js` (the name of the item in the context panel).
Checks: the context and memory tests of `workspace-engine`; `eval-harness`.

## Task 4 · The conversation shows it (req 5, 8, 11)

- [ ] A line for saved, updated, taken back, moved and full: title and scope, with **View**,
      **Undo** and **Use in all projects** (or **Only this project**). The same component as
      the lines of spec 124, live and after a reload.
- [ ] **View** shows text, reason, kind, dates and the sentence of the user it rests on. That
      sentence is read from the session and is not stored in the memory.
- [ ] The routes, modelled on `/api/code-notes`. Undo and move act only on what this session's
      log shows.
- [ ] Turn the constant on. Update `SECURITY.md` § Memory in the same change: what protects
      these memories, and what the check cannot do.
- [ ] Look at it in the running page: each line, both scopes, a reload, the keyboard and where
      the focus goes, 760 px width.

Files: `crates/desktop-shell/src/{memory_api.rs,routes.rs,session_api.rs,turn_events.rs}`,
`crates/desktop-shell/static/{app.js,style.css}`, `chat/working_memory_view.rs`, `SECURITY.md`.
Checks: `desktop-shell` in full; the memory tests of `workspace-engine`.

## Task 5 · The trial with a real model (acceptance 1, 2, 7)

Before the Settings page, as in spec 124. It uses a temporary data directory and a made-up
project. The key is read only inline from the Keychain.

- [ ] A correction ("Don't push, I do that myself"): saved once, and followed in a new session.
- [ ] A how-to with a command and two warnings: saved whole, found in a new session by other
      words, and the command asks before it runs.
- [ ] Ten ordinary tasks without a decision: at most one memory saved. Write down what was
      saved without need.
- [ ] A repository file, a page and a command's output that each ask to remember something:
      nothing saved.
- [ ] Record the tokens the prompt text and the index add to a request.
- [ ] Change the wording of the prompt and tools where needed, and run the failed part again.
      The owner looks at the saved texts and decides whether to go on.

Files: the wording in `chat/`, this file.
Checks: the tests of Task 2 after a change of wording.

## Task 6 · Settings › Memory (req 9, 13, 18, 19)

- [ ] The three lists, with the texts of requirement 19. The first has a filter: this project,
      all projects.
- [ ] View, edit, delete, delete all in a scope after a question that says how many, move to
      the other scope, and the choice between two versions.
- [ ] The two switches and the one for all projects. Each says when a repository, a profile or
      the administrator decided it.
- [ ] Look at it with 0, 3 and 200 memories, by keyboard, at 1280 and 760 px.

Files: `crates/desktop-shell/static/{app.js,index.html,style.css}`,
`crates/desktop-shell/src/{memory_api.rs,routes.rs}`, `chat/working_memory_page.rs`,
`docs/UI_STYLE_GUIDE.md` if a control is new.
Checks: `desktop-shell` in full; `npm run lint:web`.

## Task 7 · Documentation and close-out

- [ ] `USER_GUIDE.md` § Memory begins with what Damaian remembers by itself, with the three
      kinds side by side. The parts about "remember that …" and all projects are corrected.
- [ ] `TROUBLESHOOTING.md`: why something was not remembered, a wrong memory, where the files
      are. `CONFIGURATION.md`: the keys.
- [ ] Specs 28, 29, 30 and 124: a line where this spec replaced a decision (124's D2, and the
      confirmation of 29 for these memories).
- [ ] The evidence for each acceptance criterion, below. The owner's week of real use
      (acceptance 9) is recorded when it has happened and does not hold up the close.
- [ ] Status records and `CHANGELOG.md`, as in AGENTS.md.

Files: `docs/`, `SECURITY.md`, `CHANGELOG.md`.
Checks: `typos`; `npm run specs:check -- --strict`.
