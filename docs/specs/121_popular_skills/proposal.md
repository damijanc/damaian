# Feature Spec: Popular Skills

Status: Done 2026-12-27 (specified and started 2026-12-24 as a folder spec; all five tasks in [tasks.md](tasks.md) are Done)
Order: 121 of 121
Plan: `docs/PLAN/04_phase_4_customization_and_extensibility.md`, Phase 4, Work
Package 7, "Predefined Skills" (Should). That directory is local-only and not
committed, so the reference is a name rather than a link; this spec is
self-contained. What exists today, the approaches considered and the decisions
are in [context.md](context.md).
Depends on: [#118](../118_skills/proposal.md) (skills: the package format, the
review, enablement and the settings page) — built (Done 2026-12-24).

## 1. Motivation

Skills let a user change how Damaian works. Today the list starts empty: the
user has to find or write a skill before the feature does anything for them.

Nobody can predict which skills a user will need (owner, 2026-12-24). So the aim
is not a complete set. Damaian offers a few good skills as **starting points**:
listed from the first start, off until the user turns one on, and the user's own
to change from then on. One of them helps the user write a new skill.

**Popular providers** already works this way, and this spec follows it.

## 2. Requirements

### The list

1. **Settings › Skills has two lists.** **Your skills** is today's list,
   renamed from "Installed skills". It still holds the repository's skills, and
   each row still says whose it is. **Popular skills** lists the skills that ship
   with Damaian and are not among the user's own. When all are in use it reads
   "All popular skills are in your list."
2. **A row says what the skill is for and who wrote it:** name, one-line
   summary, source and licence, and **Turn on…**.
3. **Off means no effect.** A popular skill that has not been turned on is not
   offered in the composer, not in the model's catalogue and not selectable by
   name. Requests stay byte-identical to those of a build without this feature.
4. **They ship inside the app.** Listing, reading and turning one on need no
   network.

### Turning one on

5. **Turn on… shows the skill first,** in today's dialog: the full `SKILL.md`
   and the names of its other files, as for any skill, plus its source, licence
   and "Adapted by Damaian" where that applies. Showing it writes nothing.
6. **Turn on** makes the user's own copy in `<data_dir>/skills/<name>/` and
   enables it, as one action. The row moves to **Your skills**. If the copy
   cannot be made, nothing is left behind and nothing is enabled. If only the
   enabling fails, the copy stays, off, and the message says so.
7. **From then on it is an ordinary skill of the user's.** Every rule of
   spec 118 applies unchanged: modes, limits, needs, disabling, and a new look
   when its declared needs change.
8. **Names.** A user skill of the same name hides the popular one, whoever wrote
   it. A repository skill of the same name does not hide it, but the dialog says
   that the user's copy will be used in place of the repository's.
9. **Remove** deletes the user's copy after asking, and the skill returns to
   **Popular skills**. For a skill that came from there, the question says that
   the user's changes are deleted too and that the original can be turned on
   again.

### Changing one

10. **Show in Finder** on every one of the user's own skills opens its folder.
    It opens the folder only, never a file in it.
11. **App updates never change a user's copy.** Damaian remembers which version
    a copy was made from. When the app ships a different one, the row says "A
    newer version is available" and offers **See new version…**.
12. **Taking a new version is a decision.** The dialog shows the new package
    and lists the files that were added, changed or removed since the version the
    copy was made from. **Use new version** replaces the copy; **Keep mine**
    stops the offer until the next different version; closing the dialog changes nothing. If the user
    has edited the copy, the dialog says that the edits will be lost. A skill
    that was on stays on, also when the new version declares other needs: the
    dialog showed them, so it is the new look requirement 7 asks for. A skill that
    was off stays off, everywhere or in one repository.

### What ships

13. **Five skills at first:** `code-review`, `test-driven-development`,
    `systematic-debugging`, `web-guidance` and `write-a-skill` (§4).
14. **Each works with Damaian as it is.** None needs Node.js, downloads code,
    sends usage data, refers to a skill that does not ship, or assumes a tool or
    subagent Damaian does not have. None contains a script. Each is within
    spec 118's limits.
15. **Adapted work is credited.** An adapted package holds its `LICENSE` and a
    `SOURCE.md` with the address, version and what was changed. A changed guide
    of `web-guidance` says so in the file, as its licence asks.

### Command line

16. `damaian skills <repo>` lists the popular skills under their own heading and
    marks a copy that has a newer version. `damaian skill-add --popular <name>`
    makes the user's copy, off, as `skill-add <folder>` does; `skill-enable`
    prints it and turns it on. Taking or declining a newer version is done in the
    app. From the command line, remove the skill and add it again.

## 3. Non-goals

- Downloading skills, a marketplace, or a GitHub address as a source. Spec 118
  ruled these out; they would be a spec of their own.
- An editor for skills inside Damaian. The user's own editor does that.
- Merging the user's edits with a new version.
- Shipping all of Superpowers or Modern Web Guidance ([context.md](context.md),
  D6).
- Raising the 4,000-token limit on a skill's instructions.
- Choosing skills for the user, or turning any on by default.

## 4. The skills

| Name | Summary in the list | Source | Licence |
|---|---|---|---|
| `code-review` | Review your changes and list what is wrong | Damaian | MIT |
| `test-driven-development` | Write a failing test first, then the code | Superpowers | MIT |
| `systematic-debugging` | Find the cause before changing anything | Superpowers | MIT |
| `web-guidance` | Current practice for HTML, CSS and browser JavaScript | Modern Web Guidance | CC-BY-4.0, code Apache-2.0 |
| `write-a-skill` | Turn your way of working into a skill | Damaian | MIT |

- **`code-review`** moves here from `examples/skills/`, unchanged.
- **`test-driven-development`** and **`systematic-debugging`** are adapted:
  "your human partner" becomes "the user", references to other Superpowers
  skills go, and so do the script and the TypeScript example. Where a step needs
  a command, the text says that the user may have to approve it.
- **`web-guidance`** keeps the guides and replaces the instructions. The original
  tells the model to search and fetch guides with `npx …@latest`. Here
  `SKILL.md` lists the guides by topic, and the model reads the ones it needs
  with `use_skill`. A guide longer than one read is read in parts, which
  `use_skill` already supports. The `npx` references between guides become file
  references. The guides for Chrome's built-in AI and WebMCP are left out.
- **`write-a-skill`** asks what the user wants done differently, drafts a package
  and proposes it as an ordinary patch under `.damaian/skills/<name>/`. Applied,
  it is a repository skill waiting for the user's review. The skill ends by
  saying how to review it, and how to make it a personal one with **Add from
  folder…**. It works in Code mode only.

## 5. Design

### 5.1 The packages in the build

The sources live in `crates/workspace-engine/popular_skills/<name>/`, each a
normal skill package. They are compiled into the engine, so the CLI, the shell
and the app all have them and no file path has to be found at run time.

A new module `popular_skills.rs` owns the table: name, summary, source name,
source address, licence, adapted or not, and the files as relative path and
bytes. The file list is generated or checked so that a file added to a folder
cannot be forgotten; how is the implementer's choice, without a new dependency.
Source and licence stay in this table and in `SOURCE.md`, not in the front
matter, where spec 118 would report them as ignored settings.

### 5.2 Engine operations

- `list_popular_skills(config)`: every shipped skill with its hash and whether a
  user skill has its name.
- `read_popular_skill(name)`: the same review data a folder gives. It is built
  from memory and writes nothing.
- `add_popular_skill(config, name, shown_hash)`: refuses if the hash is not the
  shipped package's, then writes the package. It shares the publishing half of
  `add_user_skill`: a hidden temporary folder, the check for an existing name,
  clearing a leftover enablement, the rename, the `skill_added` audit event
  (with `origin=popular`).
- `replace_with_popular_skill(config, name, shown_hash, current_hash)`: refuses
  if either the shipped package or the user's copy is not the one that was shown.
  The old copy is moved aside first and moved back if the new one cannot be put
  in place. If the skill was on, or on and waiting for a new look, its stored
  enablement is rewritten for the new package's needs. If that fails, the old
  copy and the old enablement both come back. Records `skill_replaced`.

The hash is computed by one function for both a folder and a shipped package, so
an unedited copy has exactly the shipped hash.

### 5.3 Where a copy came from

`<data_dir>/skills/.popular.json` holds, for each name, the hash of the package
the copy was made from, the hash of each of its files (for the list of changes in
requirement 12), and the last version the user chose to keep their own over. Discovery
already skips names that start with a dot. It is a record, not a setting, so it
is not in the configuration.

- **A newer version** exists when the name has a record, and the shipped hash is
  neither the recorded hash nor the declined one.
- **Edited** means the copy's files differ from the recorded ones. `.DS_Store`
  files are left out of this comparison only, because opening the folder in
  Finder can create one. Spec 118's package hash does not change.
- Removing the skill, or adding another package under that name, deletes the
  record.
- A missing or unreadable file means "no record": no offer is made, and nothing
  else changes. A copy whose name no longer ships is just the user's skill.

### 5.4 Shell and UI

- `GET /api/skills` gains `popular`, and `newerVersion` on a user skill.
  `source=popular` on the same route returns the review, with the source,
  licence, adapted flag, whether the repository has a skill of this name and,
  for a newer version, the changed files, whether the user's copy was edited, and
  its hash.
- `POST /api/skill-popular-add` (add and enable), `/api/skill-popular-replace`,
  `/api/skill-popular-keep` and `/api/skill-reveal`. They take a name and the
  hashes that were shown, never a path. `skill-reveal` resolves a user skill by
  name, refuses a symbolic link and opens the folder in Finder.
- **Popular skills** reuses the settings card and rows of **Your skills**, and
  the dialog is today's skill dialog with the added facts and purposes. The
  style guide moves with it. As today, the page needs an open folder.

## 6. Acceptance criteria

1. With a new data directory, the five skills are listed as popular, none is
   among the user's own, and nothing was written under `<data_dir>/skills`.
2. With none turned on, a recorded model request is byte-identical to one built
   without the feature, and `ask --skill web-guidance` is refused.
3. Each shipped package loads through the same validation as a folder, is within
   the limits when selected, and its written copy has the shipped hash.
4. Turning one on from the dialog leaves an enabled skill among the user's own.
   A wrong hash, an existing name and a failed write each leave no new skill and
   no enablement.
5. An edited copy is unchanged after a start with a different shipped version,
   and is offered it. Keep, replace and close each do what requirement 12 says,
   and a failed replacement leaves the old copy in place. An enabled skill whose
   new version declares other needs is still on after **Use new version**. A
   `.DS_Store` file does not count as an edit.
6. Removing the copy returns the skill to the popular list. Turning it on again
   gives the shipped text.
7. No shipped file contains `npx -y modern-web-guidance`, a `superpowers:`
   reference or a script, and every guide `web-guidance` names exists and is
   named once.
8. `skill-reveal` opens nothing for a repository skill, an unknown name or a
   symbolic link.
9. Each of the five was used on a real task with a live model, and the result is
   recorded in tasks.md: which files were read, and whether the work followed the
   skill.
10. The size the packages add to each binary is recorded.
