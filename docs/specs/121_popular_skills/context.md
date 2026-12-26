# Spec 121 context: what exists, approaches and decisions

Background for [proposal.md](proposal.md), as of 2026-12-24.

## What exists today

- **Skills (spec 118)** come from two places: `<data_dir>/skills/<name>/` (the
  user's) and `.damaian/skills/<name>/` (the repository's). `skills.rs` has
  discovery, validation, hashing, review, enablement and use.
- **A user skill's enablement is tied to its declared needs,** not to its text.
  So a user can edit a skill's instructions and it stays on. That is what makes
  "your copy, change it" work without new rules.
- **`add_user_skill` copies from a folder** through a hidden temporary folder and
  a rename, and clears an enablement left by an earlier skill of that name.
- **Popular providers** (`renderPopularProviders` in `app.js`): the list holds
  the presets that are not configured yet. **+ Connect** moves one to the
  configured list, and removing it there brings it back.
- **`use_skill` reads a bundled file** up to 32 KiB at a time, with a line offset
  for the next part.
- **A patch may write under `.damaian/skills/`.** The path policy refuses only
  restricted paths and paths outside the repository. A patch cannot write to the
  user's skills folder, which is outside the repository.
- **`examples/skills/`** holds three packages that Damaian never installs
  (spec 118 O6). `skills_end_to_end.rs`, the user guide and the examples' README
  refer to that folder.

## The two sources the owner named

Checked by loading every package into a temporary data directory with a mock
model (Superpowers 7.0.2, Modern Web Guidance 1.0.1), and by reading the texts:

- All 17 packages validate. `chrome-extensions`, `subagent-driven-development`,
  `executing-plans` and `writing-skills` are over the 4,000-token limit and are
  refused when used.
- **Superpowers** (https://github.com/obra/superpowers) is MIT. Several skills
  need subagents. `systematic-debugging` refers to two other Superpowers skills
  and holds a shell script and a TypeScript example.
- **Modern Web Guidance**
  (https://developer.chrome.com/docs/modern-web-guidance) has two licences: its
  README puts the guides under CC BY 4.0 and the code under Apache-2.0
  (corrected in Task 3; this spec first said Apache-2.0 for all of it). Its
  `SKILL.md` works through `npx -y modern-web-guidance@latest`: it needs Node.js,
  runs whatever is published that day, and reports usage by default. But the
  package also holds the guides themselves: 210 Markdown files (1.0.1), about 2 MB,
  without scripts. They refer to each other through `npx` 208 times in 67 files.
  Three are longer than one read. A list of all their names is under 7 KB, so it
  fits in `SKILL.md`.

## Approaches considered

The owner chose the first on 2026-12-24.

1. **Starter skills the user turns on and then owns.** Reuses everything spec 118
   built, and an update never changes a skill behind the user's back. The cost: a
   copy does not improve by itself, so the app has to offer newer versions.
2. **Read-only built-in skills, updated with the app.** Always current, but a
   third kind of skill with its own rules for updates, precedence and
   re-approval, and the user must copy one before changing it.
3. **Import from an address.** The widest choice, but it brings strangers' text in
   over the network, which spec 118 ruled out.

## The owner's decisions (2026-12-24)

- **O1.** The skills are listed the way popular providers are, and are off by
  default.
- **O2.** Skills are for the user to modify and extend Damaian; use cases cannot
  be predicted. Hence starting points rather than a complete set.
- **O3.** Superpowers and Modern Web Guidance are the sources to draw from.
- **O4.** The behaviour in proposal §2 and the first set of five were shown in
  outline, and the owner asked for the spec to be written.

## Decisions taken while specifying

- **D1 — The copy is an ordinary user skill.** No new source, state or
  precedence. Spec 118's guarantees hold without being restated in code.
- **D2 — Compiled in, not app resources.** The CLI and the shell also run outside
  the app bundle. The cost is size: about 2 MB per binary, nearly all from
  `web-guidance`. `damaian` is about 18 MB and the shell about 24 MB today.
- **D3 — Turning on is one step; the CLI keeps two.** In the app the dialog is
  the review, so a second click would add nothing. In the CLI `skill-add` and
  `skill-enable` stay separate, as they are for folders.
- **D4 — Newer versions are compared by content,** not by version number, so a
  forgotten version number cannot hide a change.
- **D5 — A replaced copy is not kept.** The dialog warns when there are edits,
  and **Show in Finder** lets the user save them. Kept copies would pile up in a
  folder nobody looks at.
- **D6 — Planning and verification skills stay out for now.** Damaian has its own
  plan review, checks and completion rules. A second set of instructions for the
  same steps can contradict them. The user can still add those skills from a
  folder.
- **D7 — `code-review` moves out of the examples.** Two copies of one skill would
  drift. The other two stay as examples.
- **D8 — All web guides except two Chrome-only topics.** Choosing "important"
  guides would be guessing at use cases (O2). Built-in AI and WebMCP are left out
  because they apply to one browser's experiments.
- **D9 — An import script does the mechanical part of adapting the web guides,**
  so the next upstream version is not adapted by hand. It is a development tool
  in `scripts/`, where Node.js is allowed.
- **D10 — A drafted skill goes through the repository.** That is the only place a
  patch can write, and it gives the draft the strictest review there is. Letting
  the model write to the user's skills folder would be a new power for a small
  convenience.
- **D11 — File names, not every file's text, before turning on.** That is what
  today's dialog shows, and these files come with the app the user already runs.
  Once copied, **Show in Finder** opens them all. For a newer version the changed
  files are listed, because a change in a guide would otherwise be invisible.
