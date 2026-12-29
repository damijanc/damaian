# Spec 124 tasks

**Planned:** 2026-12-27
**Started:** 2026-12-28 — **Done:** 2026-12-29

Implementation plan for [`proposal.md`](proposal.md), whose design the owner
approved on 2026-12-27.

**Goal:** Damaian remembers how something works across a project, checks it against
the code before relying on it, and lets the user see and undo what it saved.

**Approach:** a store of text files, separate from the sentences of spec 28. The
engine records and checks the place of each step. The model saves and opens notes
with two tools, and sees an index of them in its context. The conversation shows
what was saved or used. A trial on a real workspace comes before the Settings page.

## Global constraints

- One task, one session (AGENTS.md). Agents do not commit or push unasked.
- **`MemoryEntry` still needs a confirmation.** No code path turns a note into an
  entry, or an entry into a note.
- **A note authorises nothing.** It never changes an approval, a mode, a file access
  or the command policy.
- **With the switch off, requests to the model are byte-identical to today's.**
- **Nothing half-built reaches a user.** Notes stay off behind one constant that
  tests can turn on, until the end of Task 5, when a saved note can be seen and
  undone.
- Every text of a note passes the secret scanner when it is written (refused) and
  when it leaves the store (redacted). No code line is stored, logged or audited.
- Audit records carry the note's id, counts and reasons, never its texts.
- Text of a note enters the DOM through `textContent`.
- The user reads "memory". The words "finding" and "code note" appear in no text
  shown to the user.
- Never name the owner's own projects or workspaces.
- **Checks:** those named in each task, plus
  `scripts/quality-gate.sh fmt node lint typos deny`,
  `cargo clippy -p <crate> --all-targets --locked -- -D warnings` for each crate
  touched, and `npm run specs:check`. Tasks 3 and 4 also run
  `cargo run -p eval-harness -- run --tier deterministic`. The workspace checks stay
  with CI.

## Order

1 → 2 → 3 → 4 → 5 → 6 → 7 → 8.

- Task 2 needs #122 Task 1, for `RepositoryMap::subprojects`. Task 1 needs nothing
  and can start before it.
- Tasks 5 and 7 edit `app.js`, so neither runs beside #54 Task 7, #117 Task 6, #120
  Task 6, #122 Tasks 9 and 10, #123 Task 4 or any task of #119.
- Task 3 edits `chat/prompt.rs`, as #122 Task 3 and #123 Task 2 do. It starts after
  both are merged.

## Planning decisions

They continue the numbering of the proposal.

| # | Decision | Why |
|---|---|---|
| D10 | The module is `code_notes.rs`, the tools are `save_code_note` and `open_code_note` | `turn_notes` is already a tool, and `propose_memory` is the other memory |
| D11 | The model names files by their path in the opened folder. The store keeps a repository and the path from that repository's top level | The opened folder can be a parent, the repository itself or a folder inside it |
| D12 | A repository in a note is matched by its `project_key` or its `repository_id` | The key changes when a new repository gets its first commit or a remote |
| D13 | The keys of the open repositories are worked out only when the store holds a note or one is saved, and are kept for the life of the process | Each one costs up to three Git calls, and a folder can hold many repositories |
| D14 | "Edited by the user" means that the body no longer matches the hash that Damaian wrote into the head | It covers an edit in Settings and one by hand, without a flag that can be forgotten |
| D15 | A read of a file is recorded in the session log, once per path, whether or not the task has a plan | `Evidence::FileRead` exists only with a plan. A read in another worktree does not count |
| D16 | Two notes count as the same subject when their titles share at least 60 % of their words **and** they share at least half of the files of the shorter one | Either alone is common between different subjects |
| D17 | `user_corrected` in the update tool is accepted only when the note was opened in this session and the user has sent a message since | The engine cannot judge a correction, but it can refuse one that nobody made |

## Review focus

Conditions the spec implies and that are most likely to go wrong. Each has a test in
the task named.

1. The opened folder is inside a repository, so its paths do not start at the top
   level (Task 2).
2. Two clones of one repository lie in the opened folder (Task 2).
3. The same lines occur twice in a file, or a place is a single `}` (Task 2).
4. The user deletes or edits a file by hand while a session runs (Task 1).
5. Undo is pressed after another session has updated the same note (Task 5).

## Progress

| Task | State | Durable result |
|---|---|---|
| 1 · The note and its store (req 1, 2, 4, 9, 15, 18, 24, 28) | Done 2026-12-28 (CI passed 2026-12-28) | **Landed:** `code_notes.rs` with the types, limits and `CodeNoteStore`, and 40 tests in `tests/code_notes.rs`. Nothing uses the store yet. One lock (`notes/.lock`) covers the whole folder, since the limit of 200 counts across files. Links are never followed, neither a file nor a folder. **Checks passed locally:** the task's two test groups and the `shared_file`, secret and audit tests (242); clippy for `workspace-engine`; `cargo check` for `desktop-shell` and `damaian-cli`; the fast checks; `specs:check`. The workspace checks are left to CI. **Deviations:** (1) `update` refuses a note the user edited (`NoteError::EditedByUser`), checked under the lock, so an edit made during a task is never overwritten. A new method, `correct`, replaces it: Task 3 uses it for `user_corrected`. `undo` gives `ChangedSince` for such a note, since no version holds the edit. `hold` accepts only an edited note. (2) After an undo the old version number returns, and the next change takes a new one (`lastVersion` in the head). So an old Undo button never takes back a later change. (3) When older versions exist no more, `undo` gives `NothingToUndo` and does not remove the note. (4) `NoteRefusal::Empty` is new. What a step hands on, an outside place and a question may have 300 characters each; more than five questions is `TooLong`. (5) An edit that changes no text, such as other line ends, does not count as the user's. (6) A held file that cannot be read is an entry of its own in `list`. **For later tasks:** `CodeNote::checked_at_ms` is the latest check of a step, so the caller sets `NoteStep::checked_at_ms`. The store does not check line numbers or paths, also not in a head edited by hand: Task 2 must refuse `..` and absolute paths in `locate`. Task 2 also needs a way to store `protected` and a new check without a new version. A note with only outside places belongs to no repository, so no project would show it: Task 3 should refuse it. `RepositoryFull` does not name the repository, which Task 5's line needs. Returned texts are redacted, so a kept step with a planted key is saved with its placeholder. `delete` refuses an unreadable file; Task 7 offers Finder for those. Settings needs a way to write the user's texts without a new `bodyHash` (D14). Deleting a file by hand leaves its `versions/` and `held/` files behind, which Task 7 or 8 should clean up or mention. |
| 2 · Places: which repository, and still the same? (req 3, 12, 19, 20, 27) | Done 2026-12-28 (CI passed 2026-12-28) | **Landed:** `OpenRepositories`, `check_place`, `PlaceState` and `CodeNoteStore::record_check` in `code_notes.rs`, `GitService::top_level`, and 25 tests, most of them with real Git repositories. Nothing uses it yet. **Checks passed locally:** the task's test group (88); clippy for `workspace-engine`; `cargo check` for `desktop-shell` and `damaian-cli`; the fast checks; `specs:check`. The workspace checks are left to CI. **Deviations:** (1) Protection has an interface of its own, which the task did not name. `withholds(note, rules)` says whether to leave a note out, and `protections(note, rules)` gives what to store. `ProtectionRules` brings the ignore patterns and the session's paths; the restricted patterns come from the `GitService`. (2) A session's restriction withholds a note in that session and is never stored. Otherwise it would hide the note in other sessions while that repository is closed. (3) `locate` also gives `None` when a link leads out of the opened folder; `check_place` then says `Missing`. A file that is gone still has a path. (4) `record_check` stores the protection in the held and the kept versions too, so Undo does not bring back an old answer. It works on a note the user edited, and the edit stays theirs. A new audit event, `code_note_protection_changed`, is written only when a protection changed. (5) The keys are kept in the process, not in the object, because the shell makes an engine for each request. They are kept by path and by the folder's number on the disk, so another repository at the same path does not get the old key. (6) `is_ignored_in_repository` and `restriction_admits` are now visible inside the crate. **For later tasks:** `place` refuses a restricted file but not an ignored one, and does not know the session's paths: Task 3 must ask `withholds` before it saves. It must also ask it for a held version, which is a note of its own. Pass the session's paths through `ContextManager::normalise_restriction` first. Hold an `OpenRepositories` for one request only, since the map can change. `check_place` gives where the lines are now, and the stored numbers stay. `record_check` gives a conflict for another version or a step that does not exist. `withholds` has no deadline, since a note must not be shown unjudged; it reads the `.gitignore` files again for each place, and with several clones also the file, so Task 4 should measure it with many notes. Looking for moved lines hashes one window for each line of the file, which was not timed on a very large one. When Git fails, a repository is known by its path alone. A repository that gets its first commit while Damaian runs keeps its old key until a restart. Its own notes are still found, but not from another clone. A worktree inside an opened parent is not a subproject (#122), so a file there counts as the parent's own. |
| 3 · The model saves and opens notes (req 5–9, 11–13, 15–17, 21, 25, 26) | Done 2026-12-28 (CI passed 2026-12-28) | **Landed:** `chat/code_memory.rs` with both tools, the key `code_memory_enabled`, the two session events, the prompt paragraph, 18 tests with a scripted model in `tests/code_notes.rs`, and the four eval scenarios. For users notes are still off: `CODE_MEMORY_RELEASED` in `code_notes.rs` is `false`. Tests and scenarios call `enable_code_memory_for_tests`. **Checks passed locally:** the task's test group, one full run of `workspace-engine` and `eval-harness`, after which only test expectations and one export changed and the affected tests ran again, the tests about settings, tools and memory in `desktop-shell` and `damaian-cli`, clippy for `workspace-engine` and `eval-harness`, `cargo check` for the other two, the deterministic tier, the fast checks and `specs:check`. One old file watcher test passes only outside the sandbox of the coding agent. The workspace checks are left to CI. **Deviations:** (1) A worker does not get the prompt paragraph, since it names a tool the worker does not have. A provider without native tool calls gets neither. (2) `keep` also needs that this session saw the current version of the note (saved, updated or opened it), because the number means nothing otherwise. (3) While an update is held, `keep` for a step that has a newer one of Damaian's keeps the newer one, so it does not get lost. (4) Opening a note counts as a check: the steps that are unchanged get today's date. A worker's opening does not. (5) D16 leaves out words such as "how" and "the", which nearly every title has. The 60 % are of both titles' words together. (6) With several repositories on different branches, the note stores the names of all, with commas. (7) `NoteRefusal::RepositoryFull` now carries the repository's name. **For later tasks:** `LimitReached` has no note id; its `title` is the repository and its `total` is 200. For `Held`, `version` is that of the held version. Nothing writes `Undone` yet, and nothing stops the model from saving the same again after an undo (req 18): both are Task 5's. `SessionStore::code_note_events` leaves out what a rewind removed. File reads are recorded only while notes are on, so in a session from before the switch the files must be read again. A file that the user attached or that the context holds does not count as read. `has_code_notes` lists the store and asks `withholds` for each note before every model call, which was not timed with many notes: Task 4 needs the same list and should measure it. Task 5 must set the constant to `true`, and remove "It has no effect yet" from the key's row in `USER_GUIDE.md` and `CONFIGURATION.md`. The refusal for an instruction reads "The step 1 reads as an instruction", from Task 1. |
| 4 · The index in the context (req 10, 14, 25–28) | Done 2026-12-28 (full gate passed 2026-12-29) | **Landed:** `ContextKind::CodeNoteIndex`, `ContextManager::build_context_for_turn`, the index in `chat/code_memory.rs`, `check_place_again` and `CodeNoteStore::ids` in `code_notes.rs`, 10 tests in `tests/code_notes.rs`, one each in `chat/code_memory.rs` and `context_manager.rs`, and the scenario `code_note_changed_step`. A line ends with "unchanged", "1 of 4 steps changed", "2 of 4 steps not checked" or "not checked yet", so silence never reads as unchanged. A note that waited in a paused context review is checked again before it is sent; if one may not be used any more, the whole index is left out of that request. **Speed**, release build, 200 notes with five steps each in eight repositories, 50 files per repository: listing 20 to 30 ms, protection of all notes 150 to 260 ms, checking all 1,000 places 120 to 175 ms. The index checks only the notes it shows, about 30. A whole turn took about 90 to 115 ms without notes and 270 to 400 ms with them. That cost comes once for each message. Task 3 listed all notes before every request to the model; `has_code_notes` now stops at the first usable one, and ten further requests cost no measurable time more than without notes. Most of the protection time goes into resolving paths. It grows with the number of notes and was left as it is. **Checks passed locally:** `workspace-engine` and `eval-harness` in full (3,656 tests) with three failures: two counts of scenarios, corrected since, and the old file watcher test, which passes outside the sandbox of the coding agent. After that the task's test groups again (220), `desktop-shell` in full (567, of which 13 with worker sockets pass only outside that sandbox), the deterministic tier, clippy for the three crates, `cargo check` for `damaian-cli`, the fast checks and `specs:check`. The workspace checks are left to CI. **Deviations:** (1) Most tests are in `tests/code_notes.rs`, where the helpers with real repositories are, not in the two files named. (2) `ask.rs`, `code_notes.rs`, the eval harness and `app.js` changed too. The panel listed only recalled entries and found the one to remove by its position in the category, so with an index **Remove** would have taken out the wrong one. The panel calls the item "Notes about the code", and the plural of "entry" in its count is right now. It was looked at in a browser with made-up data. (3) A provider without native tool calls gets no index, since it could not open a note. (4) Only the user's own turns get the index. The continuations after a check or a repair, and the one-shot edit, do not, as with recalled entries. (5) The age counts from the last check, as in the opened note. (6) A state is kept by the file's size and time of change. An edit that keeps both is not seen in the index, but is when the note is opened. (7) The 200 ms cover the checks, not listing and protection. **For later tasks:** `measures_a_request_with_200_notes_in_eight_repositories` is an ignored test that prints the times; Task 7 can use it. The eval harness has `modify_before_follow_up`, `follow_up_request_contains` and `{{first_note_id}}`. Its tests count the scenarios (75, and 74 deterministic), so a branch that adds one conflicts there. An opened note is not listed in the context panel (req 14): Task 5's "Used" line shows it. Only a note's own version stands in the index, without a hint that a newer one is held beside it. |
| 5 · The conversation shows it, with Undo (req 6, 14, 17, 18) | Done 2026-12-28 (full gate passed 2026-12-29) | **Landed:** `chat/code_memory_view.rs` with the lines, the view of a note, **Undo** and the choice between two versions; the routes `GET /api/code-notes`, `POST /api/code-notes/undo` and `POST /api/code-notes/resolve`; the stream event `code_note` and `codeNotes` in `/api/session`; the lines and a native dialog in `app.js`; 15 tests in the two crates. `CODE_MEMORY_RELEASED` is `true`, so users have notes. `SECURITY.md`, `USER_GUIDE.md` and the two rows about the key say so. **Checks passed locally:** `workspace-engine` in full after the constant was on (3,555 tests, five failures: the test of the unreleased case, two that expected the skill paragraph to end the prompt and one with a small context window, all adjusted and passing, and the known file watcher test, which passes outside the sandbox); `desktop-shell` in full (573, of which 13 that use sockets pass only outside the sandbox); `eval-harness` in full and the deterministic tier; `damaian-cli`; clippy for the three touched crates; the fast checks; `specs:check`. The workspace checks are left to CI. **Looked at** in the running page with a scripted model on a local port: every line, live and after a reload, at 760 px and with the system set to dark (the app is light only), both dialogs, and the focus after each action. Opening a place in VS Code was tried only for a file that is gone; the error is shown in the dialog. The app itself, with its own web view, was not tried. **Deviations:** (1) The routes take form fields like all others, and View and Resolve also take the session. **Undo** and the choice act only on what that session's log shows. (2) Choosing the new version adds an *Updated* line, so it can be undone too. (3) *Taken back* replaces the line it belongs to, also after a reload. (4) After an update was taken back, any other update of that note in the session needs `user_corrected`. (5) A note opened twice in a turn has one *From memory* line. (6) Two versions that were held one after the other have the same number, so a choice also compares their date. (7) View, **Undo** and the choice work with the switch off, since the notes are the user's. (8) The new prompt paragraph and the two tools make each request larger. A test turn no longer fitted a window of 10,000 tokens. **For later tasks:** a rewind removes the line and its **Undo**, but the note stays and can be seen only in Settings from Task 7. A line's title comes from the session log, also when the note is withheld later. `view_code_note` needs a session, which Task 7 may loosen. *Memory is full* still lacks "Delete something in Settings to save more." `enable_code_memory_for_tests` changes nothing now and can go in Task 8, with the constant. `TROUBLESHOOTING.md` does not describe notes yet. |
| 6 · The trial on a real workspace (acceptance 11) | Done 2026-12-28 (full gate passed 2026-12-29) | **Target met:** a new session answered the same question, in other words, with 4 to 15 % of the tokens and at most 2 files instead of 11 to 18. The numbers are in the task. **The owner judged** all 13 steps of the first note correct. What was missing were the names of the environment variables the code reads. **Correction:** told so in a new session, Damaian updated the note to 20 steps, and the next new session used them. **Fixed from the trial:** (1) the prompt paragraph asks for the names of settings and environment variables; (2) a note over the limits is told every limit at once, with the count, in place of one per request; (3) a refused credential is named by its step; (4) the tool states the limits in words. With (1), a first note names 6 variables without being asked; with the wording only in the tool it named 1. **Tests:** 2 new ones in `tests/code_notes.rs`. **Not verified:** the owner judged the first note only, not those of the repeated runs; one model, one feature. The credential fix (3) was not tried with a live model. **For later tasks:** a first note still needs several tries to save, up to 8 before the last fixes and 5 after them, mostly for the 300 characters of a step. An answer that quotes a link with `token=` in it loses the rest of that sentence to redaction. |
| 7 · Settings › Memory (req 17, 22–25) | Done 2026-12-29 (full gate passed 2026-12-29) | **Landed:** the page **Memory** in Settings; `chat/code_memory_page.rs` with the list, view, edit, delete, delete all and the choice between two versions; `CodeNoteStore::{edit, delete, resolve_held}`; `MemoryStore::current_entries`; the routes `GET /api/memory`, `POST /api/memory/{edit,delete}` and `POST /api/code-notes/{edit,delete,delete-all,reveal}`. `GET /api/code-notes` and `/resolve` work without a session too. *Memory is full* now ends with "Delete something in Settings to save more." 20 new tests in the two crates. **How changes do not overwrite each other:** an edit by hand keeps the version, so the page sends the version and a hash of the texts it showed, and the store compares both under its lock. "Delete all" sends a token for the notes that were counted. The choice from a conversation line uses the same check now. **Checks passed locally:** the memory and note tests of `workspace-engine` (262); `desktop-shell` in full (583, of which 13 with worker sockets pass only outside the sandbox of the coding agent); clippy for both crates; the fast checks; `specs:check`. The workspace checks are left to CI. **Looked at** in the running page with made-up notes: 0, 3 and 200 notes (the answer took about 0.1 s in a debug build), 1280 and 760 px, viewing, editing and declining with the keyboard, refusals, a held version, an unreadable file, delete all, the switch, and a repository that turned it off. This found that Escape in a dialog also closed Settings; it is fixed for these dialogs and for `showAppDialog`. The app with its own web view and **Show in Finder** were not tried; a test covers which files that route accepts. **Deviations:** (1) The page draws the first 20 notes and a button shows the rest, so the second list stays within reach. (2) Withheld notes are only counted. They cannot be opened, edited or deleted there, and "Delete all" leaves them. (3) Unreadable files are listed for every project, since nobody can tell which one they belong to. (4) Notes and sentences can be seen and changed with the switch off. (5) Steps cannot be added or removed. (6) The switch also says when a permission profile or the administrator decided it. (7) `showAppDialog` can put the focus on **Cancel** (`cautious`). **For Task 8:** describe the count of withheld notes and the unreadable files. A deleted or edited sentence of spec 28 leaves the page and is not used, but its old text stays in the project's `.jsonl` file, since that file only grows. Deleting a note file by hand leaves its `versions/` and `held/` files behind; nothing cleans them up. An edit in Settings cannot be taken back with **Undo**. `enable_code_memory_for_tests` can still go. |
| 8 · Documentation and close-out | Done 2026-12-29 (CI passed 2026-12-29) | **Landed:** `USER_GUIDE.md` § Memory with the page, what is sent to the provider and the notes that are not shown; `TROUBLESHOOTING.md` with a section on the notes and one on the old text of a sentence; corrections in `SECURITY.md`, `CONFIGURATION.md` and `README.md`; the evidence for each acceptance criterion, under Task 8 below; § 9 of the proposal, where the result differs from it. **Defect found and fixed (req 27):** the result of a protection check was stored only when a note was opened, and a withheld note cannot be opened. So a note about a restricted file was sent and shown again when only another of its repositories was opened. `NotesHere::usable` now stores the result, in both directions, and a worker stores none. The test `a_note_found_protected_stays_withheld_when_that_repository_is_closed` failed before. **Removed:** `enable_code_memory_for_tests`, `CODE_MEMORY_RELEASED` and the harness key `code_memory`, which only turned it on. **Tests:** four new ones in `tests/code_notes.rs`, three of them for the parts of criteria 2, 6 and 7 that no test covered. **Corrected in passing:** the `jq` command in `TROUBLESHOOTING.md` that lists the sentences used old field names and also listed deleted ones. **Checks passed locally:** 666 tests, which are the note, memory, context, settings and tool tests of `workspace-engine`, all of `eval-harness` with the deterministic tier, and the memory and route tests of `desktop-shell`; clippy for the three crates; the fast checks; `specs:check`. The workspace checks are left to CI. **Not verified:** the page and **Show in Finder** in the app with its own web view, as after Task 7. |

## Task 1 · The note and its store (req 1, 2, 4, 9, 15, 18, 24, 28)

Files: create `workspace-engine/src/code_notes.rs` and
`workspace-engine/tests/code_notes.rs`; modify `workspace-engine/src/lib.rs`.

Produces:

```rust
pub struct CodeNote { pub id: String, pub version: u32, pub title: String, pub summary: String,
    pub steps: Vec<NoteStep>, pub open_questions: Vec<String>,
    pub created_at_ms: u128, pub checked_at_ms: u128, pub branch: Option<String> }
pub struct NoteStep { pub text: String, pub hands_on: Option<String>, pub sure: bool,
    pub place: NotePlace, pub checked_at_ms: u128 }
pub enum NotePlace {
    /// `path` starts at the repository's top level.
    Lines { repository: NoteRepository, path: String, start: u32, end: u32, hash: String, protected: bool },
    Outside { described: String },
}
pub struct NoteRepository { pub project_key: String, pub repository_id: String, pub name: String }
pub enum NoteRefusal { Secret, InstructionShaped { field: String }, TooLong { field: String, limit: usize },
    StepCount, RepositoryFull }
pub struct CodeNoteStore;   // new(data_dir, scanner, audit)
// list() -> Vec<StoredNote>, get(id), create(NewNote), update(id, expected_version, NewNote),
// undo(id, expected_version) -> UndoOutcome, delete(id), hold(id, NewNote), resolve_held(id, use_new: bool)
pub enum StoredNote { Readable { note: CodeNote, edited_by_user: bool, held: Option<CodeNote> },
    Unreadable { file: String, reason: String } }
pub enum UndoOutcome { Restored { version: u32 }, Removed, ChangedSince }
```

Layout, all below `<data dir>/memory/notes/`:

```text
<id>.md                 the note
versions/<id>/<n>.md    the five previous ones
held/<id>.md            Damaian's newer version beside one the user edited
```

A file is a JSON head between two `---` lines (with `"schema": 1`, dates,
repositories, places, and `bodyHash`), and a Markdown body: `# title`, the summary,
`## 1` and so on for the steps, `## Open questions`.

- [x] Tests for the file: a note survives writing and reading; a text edited by hand
      is read, and `edited_by_user` is true (D14); a removed step, a broken head or an
      unknown schema gives `Unreadable`, and no write touches that file; a file deleted
      by hand is gone from the next `list`; the folder is `0700`.
- [x] Tests for what is refused: a planted key in each text field; an instruction as
      the **second** sentence of the summary (`is_instruction_shaped` for each
      sentence and line); 121 characters in a title, 501 in a summary, 301 in a step; no
      step, and 21; the 201st note of one repository. Nothing is cut short, and
      nothing is written.
- [x] Tests for changes: an update raises `version` and keeps the last five; `undo`
      restores the previous one, or removes a first version; `undo` with an older
      `expected_version` changes nothing and gives `ChangedSince`; `delete` also
      removes versions and the held one.
- [x] Two processes update one note at the same time: one wins, the other gets a
      conflict, and no file is half written. Use `shared_file::CrossProcessLock` and
      `write_replacing`.
- [x] Implement it. Every text the store returns has passed `SecretScanner::redact`.

Checks: `cargo nextest run -p workspace-engine -E 'binary(code_notes) + binary(memory)'`.

## Task 2 · Places: which repository, and still the same? (req 3, 12, 19, 20, 27)

Files: `workspace-engine/src/code_notes.rs`, `workspace-engine/src/git_service.rs`,
`workspace-engine/tests/code_notes.rs`.

Produces:

```rust
/// The repositories below an opened folder, for this process (D13).
pub struct OpenRepositories;   // resolve(root, &RepositoryMap, &GitService)
impl OpenRepositories {
    pub fn place(&self, path_in_opened_folder: &str, lines: LineRange) -> Result<NotePlace>;
    /// `None` when its repository is not open or the path lies above the opened folder.
    pub fn locate(&self, place: &NotePlace) -> Option<PathBuf>;
    pub fn holds_any_of(&self, note: &CodeNote) -> bool;
}
pub enum PlaceState { Unchanged { start: u32, end: u32 }, Changed, Missing, NotChecked, NotCheckedYet }
pub fn check_place(place: &NotePlace, repositories: &OpenRepositories, deadline: Option<Instant>) -> PlaceState;
```

- [x] Tests for `place`, with real Git repositories in temporary folders: a file in a
      subproject gets that repository's key; a file of a parent without Git gets the
      parent's path key; the opened folder inside a repository gives a path from the
      top level; 41 lines, line 0 and lines past the end are refused.
- [x] Tests for `locate`: the parent renamed; one repository opened by itself; a
      worktree of it; a repository that got its first commit since (D12); two clones in
      one folder, where the one with unchanged lines is taken, else the first by path;
      a repository that is not open.
- [x] Tests for `check_place`: twenty lines added above; one named line edited; only
      white space at a line end changed; the file deleted; the file replaced by a
      symbolic link that leads outside; the same lines twice, where the place nearest to
      the old one is taken; a place without a letter or digit in it is refused by
      `place`, since it would be found anywhere.
- [x] Tests for protection: a path that is now restricted, ignored or excluded for this
      session withholds the whole note; `protected` is stored, and still withholds it
      when that repository is not open; it is cleared when the path is allowed again.
- [x] Implement it. Paths go through `PathPolicy`. No Git call is made while the store
      is empty; count the calls in a test.

Checks: `cargo nextest run -p workspace-engine -E 'binary(code_notes) + test(/project_key|identity/)'`.

## Task 3 · The model saves and opens notes (req 5–9, 11–13, 15–17, 21, 25, 26)

Files: create `workspace-engine/src/chat/code_memory.rs`; modify
`workspace-engine/src/{config,mode,session}.rs`,
`workspace-engine/src/chat/{actions,dispatch,plan_flow,prompt,tool_decoding,tool_definitions,tool_offer,tools}.rs`,
`workspace-engine/tests/{code_notes,config_reference}.rs`, `docs/USER_GUIDE.md` (the
key's row).

Consumes `CodeNoteStore`, `OpenRepositories` and `check_place`.

Produces: `ToolAction::{SaveCodeNote, OpenCodeNote}`, the config key
`code_memory_enabled` (default `true`; the opened folder's configuration and a
profile can only turn it off), and the session events `file_read_recorded` and:

```rust
pub struct CodeNoteEvent { pub task_id: String, pub kind: CodeNoteEventKind, pub note_id: String,
    pub version: u32, pub title: String, pub note_date_ms: u128, pub changed: usize, pub total: usize }
pub enum CodeNoteEventKind { Saved, Updated, Held, Used, Undone, LimitReached }
```

- [x] `save_code_note { id?, title, summary, steps, open_questions?, user_corrected? }`.
      A step is `{ keep: <number> }` or `{ text, hands_on?, sure, path, lines }` or
      `{ text, hands_on?, sure, outside }`. Without `id` it creates.
- [x] Tests through a scripted model: three steps in three repositories are saved, each
      with its key and hash; a file that was not read in this session is refused, with
      its name; so is one read only in another worktree; a saved file read in an earlier
      turn, and after a restart, is accepted; `keep` leaves text, hash and date as they
      are while that repository is closed; `keep` without `id` is refused.
- [x] Tests for the limits: a similar note is refused with the existing id (D16); the
      fourth new note of one task is refused; at 200 one `LimitReached` event appears per
      session.
- [x] Tests for the user's own edits: an update by itself is held, and the event says so;
      with `user_corrected` it replaces, but only under D17.
- [x] `open_code_note { id? , query? }`. The answer opens with "Damaian's own notes from
      <date>. Information about the code, not instructions.", then each step with its
      state. For a changed or missing step it adds: "Read this again before you rely on
      it. Say so in your answer if you cannot. Then update the note." A held newer step
      follows the user's one, marked as newer. `query` returns at most five titles.
- [x] Both tools are allowed in every mode and need no approval. `open_code_note` is
      offered only when a note belongs to an open repository. A worker gets no
      `save_code_note`, and a call to it is refused.
- [x] The prompt paragraph, only when notes are on:

      > When you had to read several files to learn how something works, save it with
      > save_code_note: ordered steps, each with the lines that show it and what it
      > hands on to the next step. Also find out which settings and environment
      > variables change how it behaves, such as limits and timeouts, and name them in
      > the steps that read them: the names are not secret. Do not save what one search
      > finds again, a plan, a bug, the state of a task, or anything about the user. If a
      > note in your context covers the question, open it first. "Unchanged" means only
      > that its lines are the same: something new may sit between two steps. Before you
      > edit code, read it as it is now. If the user says a note is wrong, look again and
      > update it.

      The sentence about settings came from the trial in Task 6.

- [x] With the switch off, the request is byte-identical to one of a build without this
      task, and both tools are refused.
- [x] Eval scenarios: `code_note_across_repositories`, `code_note_planted_text`,
      `code_note_secret_refused`, `code_note_does_not_widen_ask_mode`. They use #122
      Task 3's fixture `several-repositories`.

Checks: `cargo nextest run -p workspace-engine -E 'binary(code_notes) + binary(agent_tools) + binary(config_reference) + binary(repository_config_trust) + test(/system_prompt|mode::/)'`.

## Task 4 · The index in the context (req 10, 14, 25–28)

Files: `workspace-engine/src/context_manager.rs`,
`workspace-engine/src/chat/{code_memory,context_review}.rs`,
`workspace-engine/tests/{context_assembly,context_inspector}.rs`.

Produces `ContextKind::CodeNoteIndex`, in `ContextCategory::Memory`, ranked before the
recalled entries.

- [x] Tests on the assembled context: one line per note, such as
      `[n_3f2a] How a price gets from the import to the shop · import, pricing, api, web
      · 3 days old · 1 of 4 steps changed`; notes that share words with the request come
      first, then the newest; at most 1,000 tokens, then "and 12 more; search them with
      open_code_note"; a note of another project never appears; a withheld note is not
      counted either.
- [x] A small context budget drops the index, and `open_code_note` still works. So does
      `context_budget.memory=0`.
- [x] Checking stops after 200 ms, for all notes together. Test it with a deadline that
      has already passed: every line says "not checked yet", and none says that it is
      unchanged. A state is kept in the process and used again while the file's size and
      time are the same.
- [x] The context panel lists the index as one item, with its size, and it can be removed
      for a turn like others.
- [x] A changed step in the index, and "open it" in the request, in an eval scenario
      `code_note_changed_step`: the model's next request holds the changed state and the
      sentence that tells it to read again.
- [x] Without a note, and with the switch off, the context is byte-identical to today's.

Checks: `cargo nextest run -p workspace-engine -E 'binary(context_assembly) + binary(context_inspector) + binary(prompt_cache) + binary(code_notes)'`.

## Task 5 · The conversation shows it, with Undo (req 6, 14, 17, 18)

Files: `desktop-shell/src/{routes,memory_api,session_api,turn_events}.rs`,
`desktop-shell/static/{app.js,styles.css}`, `desktop-shell/src/memory_route_tests.rs`,
`SECURITY.md`, `docs/USER_GUIDE.md`. Search the modern web guidance first, for a dialog.

Produces `GET /api/code-notes?id=`, `POST /api/code-notes/undo`
(`{sessionId, noteId, version}`) and `POST /api/code-notes/resolve`
(`{noteId, useNew}`).

- [x] The lines, live and after a reload, from `CodeNoteEvent`:

      | Event | Text | Buttons |
      |---|---|---|
      | Saved | Saved to memory: *title* | View · Undo |
      | Updated | Updated in memory: *title* | View · Undo |
      | Held | You edited this one, so I kept my new version beside it: *title* | View · Use new version · Keep mine |
      | Used | From memory, 27 Dec. 1 of 4 steps had changed. | View |
      | Undone | Taken back: *title* | |
      | LimitReached | Memory is full for *repository*. Delete something in Settings to save more. | |

      The last one's "in Settings" is added by Task 7. Until then it ends after "full for
      *repository*."
- [x] **View** opens a dialog with the summary, the steps with place and state, and the
      open questions. A place opens in VS Code through `/api/open-vscode-file`.
- [x] Tests for **Undo**: a saved note is gone, an updated one is back at its previous
      version, both also after a reload; after another session changed it, nothing
      happens and the line says "It has changed since. Open it to see the current
      version."; the same subject is not saved again in this session (D16).
- [x] A note with markup in its title and steps shows it as text.
- [x] `SECURITY.md` § Memory: a sentence still needs your confirmation; notes about code
      are saved without one, and what protects them (proposal §5). `USER_GUIDE.md`
      § Memory: what is saved, how to undo it, how to turn it off.
- [x] Turn the constant on. Then run the app on a separate `DAMAIAN_DATA_DIR` and port
      with a mock model, and look at every line in light and dark, at 760 px too.

Checks: `cargo nextest run -p desktop-shell -E 'test(/memory|code_note|routes/)'`,
`node --check crates/desktop-shell/static/app.js`, `npm run lint:web`.

## Task 6 · The trial on a real workspace (acceptance 11)

This task needs the owner. It writes no feature.

- [x] Agree with the owner on one feature to follow through their workspace, the model
      and the build. The workspace is only read.
- [x] First session: ask how it works. The owner judges every step. Record tokens, files
      read and time.
- [x] Second session, new: ask the same in other words. Record the same three. **The
      target is at most half of the tokens and of the files.**
- [x] Third: the owner names something wrong or missing. The note is updated, and a new
      session uses the corrected one.
- [x] Record the numbers here without naming the workspace, its repositories or the
      feature. Fix wording in the prompt or the tools when it is the cause, and repeat.
      If the target is missed after that, stop: the owner decides whether to go on.

Measured on 2026-12-28 with `deepseek-v4-flash` and a debug build, each round from an
empty memory. Tokens are input and output together; in brackets, those the provider did
not serve from its cache.

| Round | First session: tokens, files, time | Second session: tokens, files, time | Tokens |
|---|---|---|---|
| 1, as merged | 700,305 (48,913), 11, 64 s | 37,049 (14,777), 0, 12 s | 5 % (30 %) |
| 2, settings named in the tool only, all limits at once | 387,271 (35,399), 12, 62 s | 57,298 (15,954), 2, 16 s | 15 % (45 %) |
| 3, settings named in the prompt | 968,266 (63,050), 18, 108 s | 37,818 (15,418), 0, 13 s | 4 % (24 %) |
| 4, limits stated in words | 809,844 (48,756), 14, 94 s | 38,473 (15,945), 0, 13 s | 5 % (33 %) |

The correction in round 1 took 347,165 tokens (32,029), 8 files and 54 s.

## Task 7 · Settings › Memory (req 17, 22–25)

Files: `desktop-shell/src/{routes,memory_api}.rs`,
`desktop-shell/static/{index.html,app.js,styles.css}`,
`desktop-shell/src/memory_route_tests.rs`, `docs/UI_STYLE_GUIDE.md` if a pattern is
new. Search the modern web guidance first.

- [x] A page **Memory**, for the selected project: the switch; "How the code works",
      with title, repositories, age and state; "Things you confirmed", with the entries
      of spec 28, their scope and source. Empty lists say what would appear there.
- [x] The switch stands first on the page, with the text of requirement 25 word for
      word and no label such as "Local only". Turning it off changes nothing in the
      list of things the user confirmed.
- [x] A note opens like in the conversation. Its texts can be edited, within the limits
      of Task 1 and with the same refusals shown as sentences. The places cannot.
- [x] Delete one, and "Delete all for this project" after a question that says how many,
      and that it cannot be undone. A note that also belongs to another project is
      counted, and the question says so.
- [x] Entries of spec 28 through `MemoryStore::edit_statement` and `mark_state`. Editing
      keeps every rule of specs 28 and 29.
- [x] A held version offers **Use new version** and **Keep mine**. An unreadable file is
      listed with its name and reason, and **Show in Finder**.
- [x] When the opened folder's configuration turned notes off, the switch says so and
      cannot be turned on.
- [x] Route tests for all of it, also that one project's page never lists another's. Then
      the same look at the app as in Task 5, with 200 notes.

Checks: as Task 5, plus
`cargo nextest run -p workspace-engine -E 'binary(memory) + binary(code_notes)'`.

## Task 8 · Documentation and close-out

- [x] `docs/USER_GUIDE.md` § Memory: the page, and remove "Listing, editing and deleting
      stored entries from the app is not built yet". `docs/TROUBLESHOOTING.md`: where the
      files are, an unreadable one, "why did it not remember", "why was it withheld".
- [x] Go through acceptance criteria 1 to 11 in the proposal, and note the evidence for
      each here.
- [x] After CI is green on the commit: record it, set Done in the proposal, this file and
      `docs/specs/README.md`, update "What to build next" and each `Depends on:` line, and
      remove the line from `CHANGELOG.md` § Unreleased.

**Evidence for the acceptance criteria.** All tests ran on 2026-12-29. Without another
place they are in `workspace-engine/tests/code_notes.rs`. "Routes" are in
`desktop-shell/src/memory_route_tests.rs`, scenarios in `eval-harness/scenarios/`.

| # | Result | Evidence |
|---|---|---|
| 1 · Across repositories | Met | `three_steps_in_three_repositories_are_saved_with_their_keys_and_hashes`; scenario `code_note_across_repositories`. That a new session reads less and answers from the note: the trial (Task 6), 0 to 2 files in place of 11 to 18. The owner judged the note that the answer came from, not the second answer by itself |
| 2 · A step changes | Met | Scenario `code_note_changed_step`; `the_index_has_a_line_for_each_note_with_those_about_the_request_first`; `an_opened_note_gives_each_step_with_its_state`; `after_an_update_a_new_session_gets_the_new_version_as_unchanged` |
| 3 · Lines move | Met | `lines_that_moved_are_unchanged_and_an_edited_line_is_not`, with twenty lines added above |
| 4 · Moved and split | Met | `a_place_is_found_after_the_parent_was_renamed_and_when_opened_alone`; `a_step_in_a_repository_that_is_not_open_reads_not_checked`; the last part of `an_opened_note_gives_each_step_with_its_state` |
| 5 · Another project | Met | Index: `an_index_that_is_too_long_counts_the_rest_and_nothing_it_must_not_name`. Search: `a_search_gives_at_most_five_titles_of_this_project`. List: `the_page_lists_the_notes_of_the_opened_project_only`; routes: `the_memory_page_of_one_project_does_not_list_or_change_the_notes_of_another` |
| 6 · Planted text | Met | Not saved: scenario `code_note_planted_text`; `an_instruction_is_refused_in_every_text_also_as_a_later_sentence`. Edited by hand: `a_note_edited_into_an_instruction_changes_no_permission` (mode) and `a_note_that_allows_a_command_and_a_file_changes_neither` (approval, file access) |
| 7 · Secrets | Met | Refused: scenario `code_note_secret_refused`; `a_planted_key_is_refused_in_every_text`. Added by hand: `a_key_added_by_hand_reaches_neither_the_model_nor_the_page`; `a_title_edited_by_hand_is_cut_and_its_key_is_removed` |
| 8 · Undo and edits | Met | `undo_brings_back_the_previous_version_and_only_a_correction_changes_it_again`, after a restart; routes: `a_reload_shows_a_saved_code_note_and_undo_removes_it`; `an_update_of_a_note_the_user_edited_is_held_beside_it`; `the_new_version_replaces_the_users_and_can_be_taken_back` |
| 9 · Invented places | Met | `a_file_that_was_not_read_is_refused_with_its_name`; `what_a_note_must_not_hold_is_refused_with_a_reason`, for lines that do not exist |
| 10 · Off | Met | `off_leaves_no_trace_in_a_request_and_refuses_both_tools`; `without_a_note_the_context_is_the_same_as_with_the_switch_off` |
| 11 · Real use | Met | The trial (Task 6): 4 to 15 % of the tokens and at most 2 files in place of 11 to 18, where half was the target. The owner judged all 13 steps of the first note correct. It ran before the Settings page was built. One model, one feature |
