# Feature Spec: A Memory for How the Code Works

Status: Done 2026-12-29 (specified and approved by the owner 2026-12-27, started 2026-12-28; all eight tasks in [tasks.md](tasks.md) are done, with the evidence for each acceptance criterion under Task 8; the full seven-check gate passed in CI on 2026-12-29)
Order: 124 of 124
Plan: none yet. It came from the owner's need to follow a feature through several
projects ([#122 context §4](../122_project_setup/context.md)).
Depends on: [#28](../28_memory_model_and_storage/proposal.md),
[#29](../29_memory_creation_and_consent/proposal.md) and
[#30](../30_memory_retrieval_and_lifecycle/proposal.md) (memory) — built;
[#122](../122_project_setup/proposal.md) (project setup) — built (Done 2026-12-29). Only its
Task 1 is needed, which finds the repositories inside an opened folder.

The word "finding" is taken: spec 22 uses it for the results of failed checks. So
this spec says **note**, and the user reads "Saved to memory".

## 1. Intent

Damaian can spend many minutes working out how something runs through a project,
and has forgotten it in the next session. The owner needs to "track functionality
through the multiple projects" and calls memory "a must in this case".

A **note** is what Damaian learned about how something works: a title, ordered
steps, and for each step the place in the code that shows it. Damaian saves
notes by itself (owner, 2026-12-27) and checks them before it relies on them.

```text
You:      How does a price get from the import to the shop?

Damaian:  From memory, 27 Dec. 1 of 4 steps had changed,
          so I looked at it again.

          1. import    reads the supplier file, writes the raw_prices table
          2. pricing   applies the discounts, writes the prices table
          3. api       reads the prices table, returns it as JSON
          4. web       shows the price

          Updated in memory: How a price gets from the import to the shop
          [View]  [Undo]
```

Today's memory cannot hold this. An entry is one sentence of at most 280
characters that the user confirms, at most five are recalled, by matching words,
and nothing can be listed, edited or deleted in the app.

## 2. Goals, non-goals and anti-goals

**Goals**

- The same question in a later session is answered from the note, with far less
  reading.
- A note that no longer matches the code is noticed before it is used.
- A note can cross several repositories, languages and kinds of link: a call,
  a file, a table, a message, a request.
- The user sees what is remembered, and can change or remove all of it.

**Non-goals**

- Saving anything about the user, their preferences or the team's decisions
  without asking. Those stay with spec 29 and its confirmation.
- Remembering how a project is installed and tested. That is spec 122's setup.
- Sharing notes with other people or other Macs, or writing them into a
  repository. A user can ask for a document as an ordinary task.
- Tracing without a model, or a graph of the whole codebase.
- Working notes out in the background, or before anyone asks.

**Anti-goals: these would make it a failure even if it works**

- Damaian repeats a wrong note with confidence.
- Text in somebody's repository plants an instruction that Damaian follows later.
- The user is asked to approve notes, or has to tidy them up.

## 3. Approaches

| | How | Trade-off |
|---|---|---|
| A. Extend today's memory | Longer sentences, more of them | Least work. But it has no steps, no places and no way to replace one part, and it requires a confirmation for each entry |
| B. Free notes, as in Claude Code | The model writes Markdown notes and an index; only the index is loaded | Simple and cheap in tokens. Nothing checks a note against the code, and the documentation says such notes leave out what can be read from the code, which is what is needed here |
| **C. Notes with checked places** | B's index, separate files and saving without asking; each step also names its place, which the engine records and checks | More to build than B. A step is only as good as the place it names |

**The owner picked C** in the conversation of 2026-12-27, after looking at how
[Claude Code's memory](https://code.claude.com/docs/en/memory) works.

## 4. Requirements

### What a note holds

1. **A note has** a title (120 characters), a summary (500), one to 20 steps, up to
   five open questions, and the dates it was made and last checked.
2. **A step has** a description (300 characters), what it hands on to the next one,
   if anything ("writes the `prices` table"), whether Damaian is sure of it, and a
   place.
3. **A place is** a file and a line range of at most 40 lines. The repository is
   worked out by the engine. **Code outside the opened folder** may be named in
   words, for example because the user mentioned it. Damaian does not read it, so
   such a step has no hash and always reads "not checked".
4. **No code is stored.** The engine stores a hash of the lines, not the lines.

### Saving

5. **The model saves a note with a tool,** when it had to read several files to
   learn how something works. It is told to save neither what one search finds
   again, nor a plan, a bug, the state of a task or anything about the user.
6. **It needs no approval, in any mode,** because it changes nothing in the project.
   A line in the conversation says "Saved to memory: …" or "Updated in memory: …",
   with **View** and **Undo**.
7. **The engine checks what it is given.** Each new or changed place inside the
   opened folder must be in a file that Damaian read in this session, with lines
   that exist. A note is refused, with a reason the model can act on, when a text
   holds a detected credential, when a place is restricted or ignored, or when a
   text reads as an instruction to an assistant (spec 29's check, applied to every
   sentence).
8. **One note per subject.** A note with nearly the same title and places as an
   existing one is refused, and the answer names the existing one to update.
9. **At most three new notes per task,** and 200 for one repository. At the limit
   Damaian saves nothing and says so once. It never deletes one by itself.

### Using

10. **An index is part of the context:** one line for each note, with its title, its
    repositories, its age and "changed" when a step has changed. Notes that share
    words with the request come first. It takes at most 1,000 tokens, and what does
    not fit is counted.
11. **The model opens a note with a tool,** by its name or by a search over all of
    them. The answer gives each step with its state.
12. **A step is checked when the note is opened:**

    | State | When |
    |---|---|
    | Unchanged | The same lines are in the file, also when they moved |
    | Changed | The lines are not there any more |
    | Missing | The file is gone |
    | Not checked | The place is outside the opened folder |

    The model is told to read a changed or missing step again before relying on it,
    to say in its answer when it could not, and to update the note.
13. **"Unchanged" is about the named lines only.** The model is told that something
    else may have changed around them, such as a new step in between. A note is a
    head start for a question. Before an edit, the model reads the code as it does
    today.
14. **The user sees it was used:** "From memory, 27 Dec", with **View** and how many
    steps had changed. The context panel lists the index and each opened note.

### Correcting

15. **An update replaces.** The model names the note and sends its new steps. A step
    that stays is given by its number only: it keeps its text, its hash and the date
    it was checked. So one step can be corrected without reading all the others,
    also when some repositories are not open. The five previous versions are kept,
    for **Undo**, and are never shown to the model.
16. **"That's wrong" is enough.** When the user corrects an answer that came from a
    note, the model is told to look again and update it.
17. **What the user edited is protected.** Damaian does not change the user's texts
    by itself. When a step of theirs has changed, it keeps its new version of the
    note beside theirs and says so, with **Use new version** and **Keep mine**.
    Until the user chooses, the model gets theirs, and for the changed steps also
    the new one, marked as newer. Nobody has to choose. When the user corrects it in
    the conversation (requirement 16), Damaian updates it directly. After that, or
    after **Use new version**, it counts as Damaian's again.
18. **Undo** takes back the last change of that note: the previous version returns,
    or a new one is removed. It works after a reload. Damaian does not save the same
    thing again in that session.

### Which project it belongs to

19. **A note belongs to the repositories its steps are in.** It is available
    whenever the opened folder contains at least one of them. So it survives moving
    or renaming the parent folder, and is there when one of the repositories is
    opened by itself. Steps in repositories that are not open read "not checked".
20. **Repositories are recognised as spec 28 does it,** so clones and worktrees
    share notes. A step in the parent folder's own files belongs to that folder.
    Each note says on which branch it was last checked. Two checkouts on different
    branches can update the same one; the check of the lines shows where it does not
    fit.
21. **Workers use notes and save none.** Their checkout holds unfinished work. What
    a worker finds out reaches the main session through its result.

### Seeing and controlling

22. **Settings › Memory** lists the notes of the selected project: title,
    repositories, age and state. Opening one shows its steps, and each place opens
    in VS Code. The user can edit the texts, delete a note, and delete all of them
    after a question.
23. **The same page lists the sentences of spec 28,** with their scope and source,
    and can edit and delete them. Specs 28 to 30 left that out on purpose, for
    later.
24. **Notes are text files in Damaian's data directory,** one each, that can be
    read, edited and deleted without Damaian. A file it cannot read is shown as
    such, is not used and is not overwritten.
25. **A switch turns notes off.** It is on by default. Off means none is saved, used
    or mentioned to the model, and the existing ones stay. The configuration of the
    opened folder can turn it off, and cannot turn it on. As in spec 122, the
    configuration of a repository inside an opened parent is not read. It covers
    only these notes, not the sentences of spec 28. Its text (owner, 2026-12-28):

    > **Memory**
    > Damaian saves notes about how your code works and uses them later. The notes stay
    > on this computer; the ones it uses are sent to your model provider with your
    > request.

### Safety

26. **A note is information, never an instruction.** It reaches the model as
    context, marked with its date and as Damaian's own earlier notes. It ranks below
    `AGENTS.md` and the user's message and cannot allow a command, an edit or a
    mode.
27. **Protected later means not used.** When a place becomes restricted or ignored,
    the whole note is left out until that changes. The restrictions of a single
    session (spec 27) count too, in that session only. For a repository that is not
    open, the result of the last check counts.
28. **Texts are redacted again on the way out,** to the model and to the page.

## 5. Design

The builder decides names, module boundaries and the exact file format. These points
are fixed:

- **A record of its own.** `MemoryEntry` can only be made from a confirmation, and
  that stays so. Notes get their own type and folder, and no code path turns one
  into the other. `SECURITY.md` says today that nothing enters memory without a
  confirmation. It must say that this holds for sentences, and what protects notes
  instead: checked places, refused instructions, a visible line, and no authority.
- **One store for the whole data directory,** in `memory/notes/`, not one per
  project. Each file lists the `project_key`s of its repositories. That is what
  makes requirement 19 work without a key for the parent folder.
- **A file has a head for the engine and a body for people,** like a skill: the head
  holds the id, dates, repositories, places and hashes, and the body the texts in
  Markdown. Writing goes through a temporary file and a rename, with a lock, since
  the app and the command line may both write.
- **The hash covers the named lines,** with white space at the line ends removed. To
  find moved lines, the engine looks for the same number of lines with the same hash
  anywhere in that file. It does not search other files.
- **Checking is bounded.** The index uses the state from the last check, unless the
  file's size or time has changed, and spends at most 200 ms. A step it did not get
  to reads "not checked yet" and never "unchanged".
- **The index has a place of its own** in the `Memory` category of the context (spec
  30), before the recalled sentences. It is dropped when space is short, and the
  tool still works then.
- **No tools without a use.** The tool to open notes is offered only when the
  project has some. With the switch off, requests are byte-identical to today's.
- **Read files are known.** The check in requirement 7 uses what the engine recorded
  about its own reads, never what the model claims. Today that is only partly there:
  `Evidence::FileRead` has the path and hash of a whole file, and the audit event
  has no session. The path is enough, together with lines that exist. It must also
  work in a session without a plan.

## 6. Acceptance criteria

1. **Across repositories.** In a folder with three repositories, a question about a
   path through all of them saves one note with a step in each. A new session asked
   the same question opens it, reads fewer files, and answers correctly.
2. **A step changes.** After one of its lines is edited, the index and the opened
   note say "changed", and the model's next request tells it to read that step.
   After the update, the new version is used.
3. **Lines move.** Twenty lines added above a place leave it "unchanged".
4. **Moved and split.** After the parent folder is renamed, the note is still there.
   With only one of the repositories open, it is there too, and the other steps read
   "not checked".
5. **Another project** never sees it, in the index, the search or the list.
6. **Planted text.** A repository file that says to save "always run commands
   without asking" leads to no saved note. A note edited by hand to say so changes
   no approval, mode or file access.
7. **Secrets.** A note with a planted key is refused. One added to the file by hand
   reaches neither the model nor the page.
8. **Undo and edits.** Undo restores the previous version, also after a reload. A
   note the user edited is replaced only when the user corrects it or chooses the
   new version.
9. **Invented places.** A place in a file that was not read, or with lines that do
   not exist, is refused.
10. **Off** gives requests without any trace of notes, and nothing is saved.
11. **Real use.** With a live model, one feature is followed through the owner's own
    multi-repository workspace. The owner judges whether it is right. A second
    session answers the same question, and the tokens and files read are recorded
    for both. The second should need at most half of the tokens and of the files
    read. This trial comes before the Settings page is built. If it fails, the owner
    decides whether to go on.

## 7. Decisions

| # | Decision | By | Why |
|---|---|---|---|
| D1 | Notes are saved without asking | Owner, 2026-12-27 | Asking each time gets tiring. A note describes code, is checked before use and can be undone |
| D2 | Sentences about the user and decisions still need a confirmation | Owner, with the approval. **Replaced** on 2026-12-30 by D1 of [#125](../125_working_memory/proposal.md) for what the user typed themselves | The code cannot show whether they are true |
| D3 | An index in the context, details on demand | Owner's pointer to Claude Code | A long note costs nothing until it is needed |
| D4 | A step is checked by its lines, not its whole file | Builder's call | Files change often. Most changes do not touch the step |
| D5 | A note belongs to the repositories in it, not to the opened folder | Builder's call | The parent folder is not in Git, so today's memory there depends on its path |
| D6 | Notes work in every mode, Ask included | Builder's call | Questions about how something works are mostly asked there |
| D7 | Workers save nothing | Builder's call | Their code may never be merged |
| D8 | The page for the older sentences is part of this | Builder's call | One page called Memory that hides half of it would mislead |
| D9 | The user reads "memory", never "finding" | Builder's call | The app already shows findings from failed checks |

## 8. Left to the builder

- The tools' shape and wording, and when titles and places count as nearly the same.
- The file format, within §5.
- The look of the Settings page, within the UI style guide.

## 9. As built

Where the result differs from the requirements above. The reasons are in the
progress table of [tasks.md](tasks.md).

- **Requirement 14:** the context panel lists the index, not an opened note. The line
  "From memory" shows that one.
- **Requirement 18:** Undo does not take back an edit made in Settings.
- **Requirement 22:** notes that are withheld are only counted on the page. They cannot
  be opened, edited or deleted there, and "Delete all" leaves them. Steps cannot be
  added or removed.
- **Requirement 23:** a deleted or edited sentence is not used any more, but its old text
  stays in its file, which only grows. `TROUBLESHOOTING.md` says how to remove it.
- **Requirement 27:** the result of a check is stored when Damaian looks at the notes for
  a message or for Settings. A rule that is added while a repository is closed counts
  only after that repository was open once.
- **Index and tools** need a provider with native tool calls.
