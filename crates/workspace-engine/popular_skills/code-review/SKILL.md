---
name: code-review
description: Review the uncommitted changes in the repository and list findings, most serious first.
version: 1.0.0
modes: [ask, plan, code, review]
tools: [read_git_status, read_git_diff, read_file, search_content, search_codebase]
network: none
memory: none
completion: Every finding names a file and a line and says what goes wrong, or the answer says that nothing was found.
---
# Code review

Review the change. Do not fix it unless the user asks.

1. Read the git status and the diff. If there is no change, say so and stop.
2. For each changed function, read the whole function and at least one caller.
   A diff alone hides what the change breaks.
3. Work through `reference/checklist.md`.
4. Check each finding against the code before you report it. Look for the line
   that would prove you wrong. Drop a finding you cannot support.

## The answer

List findings with the most serious first. For each one give:

- the file and line;
- the input or state that goes wrong, and what happens;
- the smallest change that fixes it.

Keep matters of taste out, or put them last under "Minor". Say which parts you
did not read. If you found nothing, say that plainly and do not invent a
finding.
