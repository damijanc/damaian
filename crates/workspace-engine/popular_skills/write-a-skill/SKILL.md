---
name: write-a-skill
description: Use when the user wants to create or improve a skill, or wants Damaian to always handle one kind of work their way.
version: 1.0.0
modes: [code]
tools: [ask_user, read_file, list_directory, search_content, edit_file, propose_patch]
network: none
memory: none
completion: The user agreed with what the skill should change, a patch with a valid package under .damaian/skills/ was proposed, and its summary says that the skill is not used until the user reviews it.
---
# Write a skill

A skill is a folder with a `SKILL.md`: instructions for one kind of work, given to
the model only when that work comes up. Turn what the user knows about their way
of working into one.

## 1. Find out what should be different

Ask the user with `ask_user`, one question at a time, and stop when you know:

- **When** the skill applies. A concrete recent case is worth more than a rule.
- **What goes wrong today** without it. If nothing does, a skill adds only cost.
- **What a good result looks like,** in terms somebody could check.

Do not ask what the repository can tell you. If the user describes steps they
already follow, look for them in the project first: scripts, documents, earlier
examples.

Say so when a skill is the wrong tool:

| The user wants | Better |
|---|---|
| a rule for all work in this repository | a line in `AGENTS.md` |
| something enforced, whatever the model does | a hook |
| one task done once | the task itself, now |

## 2. Write it

The folder is `.damaian/skills/<name>/`, and `<name>` is also the `name` setting.

```text
---
name: release-notes
description: Use when writing release notes or preparing a release of this project.
version: 1.0.0
modes: [code]
tools: [read_git_log, read_file, edit_file]
network: none
memory: none
completion: Every user-visible change since the last tag has one line.
---
# Release notes

1. ...
```

**Settings**

- `name`: up to 64 lower-case letters, digits and `-`.
- `description`: decides whether the skill is found. The model sees about the first
  160 characters. Start with "Use when" and name the situation in the user's words.
  Do not summarize the steps, or the model follows the summary and skips the skill.
- `modes`: any of `ask`, `plan`, `code`, `review`. Leave it out for all of them.
- `tools`: the tools the work needs, so that the user sees them at review. Usual
  ones are `read_file`, `list_directory`, `search_content`, `search_codebase`,
  `read_git_status`, `read_git_diff`, `read_git_log`, `run_command`, `edit_file`,
  `propose_patch` and `ask_user`.
- `commands`: exact commands it will ask to run, such as `[cargo test]`.
- `network`: `none`, or the hosts it reads from, such as `[docs.rs]`.
- `memory`: `none`, unless it needs something the user saved.
- `completion`: what must be true at the end, so that it can be checked.

These settings only declare. **A skill never grants anything:** the mode, the
approvals and the command rules stay as they are, so do not write instructions that
rely on skipping them.

**Instructions**

- Write what the model would not do by itself. Leave out what it does anyway.
- Give the reason for a rule that looks odd. A rule with a reason is followed in
  cases you did not think of.
- Steps for a procedure, a table for choices, one good example rather than three.
- Say what to do when a step cannot be done.
- Aim for one page. More than about 4,000 tokens (16,000 characters) is refused.
  Move long reference material to its own file in the folder, and say in `SKILL.md`
  when to read it.
- Never include a password, a key or a private address. Skills in a repository are
  shared with everybody who has it.

## 3. Check it before you propose it

Go through the case from step 1 with only your draft in hand. Would it have changed
the result? Cut each sentence that would not. Then propose the folder as one patch.
End its summary with this sentence, because the user reads the summary beside the
buttons: "Not used until you approve it: Settings › Skills › Review…"

To improve a skill that exists, read it first and change as little as you can. You
can only write inside this repository. If the skill is one of the user's own, they
can open it with **Show in Finder** in **Settings › Skills**, so give them the new
text in your answer.

## 4. Say what comes next

Once the patch is applied, tell the user:

1. Open **Settings › Skills**, select **Review…** beside the skill, and approve it.
   A skill in a repository is never used before that, and needs a new look after
   every change.
2. Choose it with **Skill** beside the working mode, and try it on a real case.
3. To have it in every project, select **Add from folder…** in the same place,
   choose the folder, and turn the copy on. The copy is then used here too, so the
   one in the repository can go unless others need it.
