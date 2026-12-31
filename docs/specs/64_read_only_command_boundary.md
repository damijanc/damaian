# Feature Spec: The Read-Only Command Boundary

Status: Done 2026-10-23. Requirements 1–4 and 8 (the tightening) and
requirements 6–7 (pipelines) were implemented on 2026-10-17/18, requirement 5
shipped on 2026-10-18 once #60's `read_git_diff` and `read_git_log` landed, and
the §5.7 documentation (user guide, security, troubleshooting) was written to
close the spec. Specified on 2026-10-17. It began as "let read-only
pipelines run without approval", from the session behind
[#59](59_exploration_round_allowance/proposal.md)–[#63](63_exploratory_command_failures/proposal.md).
Reading the policy to design that found the existing read-only list already
lets through more than it should: a command that writes a file, one that reads
outside the repository, and one that reads a restricted file all run today
without asking (§2). So this spec tightens first and widens second, and the
widening is small.
Order: 64 of 64
Plan: none. Evidence-driven, like #47 — an exception to the rule in
[`README.md`](README.md).
Depends on: [#20](20_working_modes/proposal.md) (Plan and Review allow only
commands that need no approval) — built;
[#34](34_repository_config_trust_boundary.md) — built;
[#60](60_worktree_aware_read_tools/proposal.md) (tools for git content and
worktrees) — built (Done 2026-10-23); its `read_git_diff` and `read_git_log`
tools were merged earlier, which is all requirement 5 needed. Requirements 1–4
and 6–8 do not need #60 and shipped first. Requirement 5 waited for it, for the reason in
§5.4, and shipped once those tools landed. Everything else
named below is a cross-reference, not a prerequisite.
Related implementation specs:
[`10_persistent_command_approval.md`](10_persistent_command_approval.md)
(*Allow Always*, unchanged), [`31_permission_profiles`](31_permission_profiles/proposal.md)
(`command_access`, unchanged),
[`62_approval_prompts_name_the_reason`](62_approval_prompts_name_the_reason/proposal.md)
(the causes it added), [`47_agent_working_capability`](47_agent_working_capability/proposal.md)
(requirement 3: tools gain capabilities, the shell does not).

## 1. Motivation

Two problems, found together.

**Approval fatigue.** In the motivating session, 35 of 40 approval prompts were
read-only commands, refused automatic execution only because they used `&&` or
`|`: `cd <worktree> && git status --short`, `git log --oneline | head`. Most of
them are better served by #60's tools. What remains is a small, real case: a
read-only command whose output is trimmed by a filter, or run in a directory
inside the repository.

**The read-only list is not read-only.** `is_low_risk_read_only` admits any
command that *starts with* `pwd`, `ls`, `git status`, `git diff`, `git log` or
`git show`, checks only the raw text for shell-control characters, and runs it
without approval in Code mode — and in Plan and Review, the modes meant not to
change anything. Three consequences, each from reading `command_policy.rs`.
None was run:

- **It can write.** `git diff --output=README.md` and `git log
  --output=<file>` write git's output to a file. Neither contains shell
  control, both start with an admitted prefix, and the path check skips tokens
  that start with `-`.
- **It can read outside the repository.** `token_escapes_root` treats
  `$HOME/.aws/credentials` as a relative path, because it does not start with `/`
  or `~`, so it resolves inside the repository root. The shell then expands
  `$HOME`. `git diff --no-index $HOME/.aws/credentials README.md` therefore runs
  without asking, and `ls $HOME/.ssh` lists a directory outside the repository.
- **It reads restricted files.** `restricted_patterns` is checked against the
  working directory, never against arguments. `git show HEAD:.env` and `git diff
  -- .env` run without asking. Secret redaction catches what the scanner
  recognises, but restricted patterns exist for what it does not, and
  `read_file` refuses the same file.

The fix for the first problem must not widen the second. So the order matters:
first make "read-only, runs without asking" mean something precise, then let a
narrow class of pipelines through under that precise meaning.

## 2. Current State

- `classify_pattern` (`command_policy.rs`) checks, in order: blocklist and
  destructive patterns; `contains_shell_control` (`;`, `&`, `|`, a backtick,
  `<`, `>`, a newline, a carriage return, `$(`) → High, approval; the allowlist
  (exact match) → Low; `is_low_risk_read_only` (a prefix match) → Low;
  validation, Docker, high-risk keywords and unknown commands after that.
- A Low command needs approval only if `require_approval_for_all_commands` is
  on, which by default it is not.
- `classify_at` raises Low to Medium (approval) when the working directory or a
  path-like argument resolves outside the repository. Its comment calls
  `references_path_outside_root` "heuristic, not a security boundary"; it skips
  tokens that start with `-` and tokens without `/` or `..`, and it does not
  expand `$`.
- `restricted_patterns` is applied to a command's working directory only
  (`validation.rs:67`).
- `mode_permits` (`mode.rs`) allows a command in Plan and Review only when
  `is_read_only_without_approval()` — so in those modes, the read-only list *is*
  the boundary.
- Commands run as `<shell> -lc <command>`, so the command text is interpreted by
  the user's login shell after classification.

## 3. Requirements

1. A command runs without approval as read-only only if a real shell tokenizer
   can split it into words with **no expansion**: no `$`, no backtick, no
   unquoted `*`, `?`, `[`, `{` or `~`. Anything the shell would rewrite after
   classification needs approval.
2. Each admitted program has a closed set of admitted options. An option
   outside the set — `--output`, `--no-index`, `--ext-diff`, `--textconv`, `-c`,
   `-C`, `--git-dir`, `--work-tree`, `--exec-path`, and anything not listed —
   needs approval.
3. Every path-like argument — positional paths, pathspecs after `--`, and the
   path half of `<rev>:<path>` — is resolved through `PathPolicy` against the
   working directory. One outside the repository, or matching
   `restricted_patterns`, needs approval.
4. The working directory must not match `restricted_patterns`, as today.
5. Once #60 is built, `git diff`, `git show` and `git log -p`/`--patch` no longer
   run without approval in the shell; the model is pointed to `read_git_diff` and
   `read_git_log`, which bound their output and exclude restricted paths
   themselves. `git status`, `git log` without patch output, `ls` and `pwd`
   remain. *Changed 2026-12-31: `git diff` and `git show` run when the files
   they cover can be listed first and none is protected (§5.8); `git log -p`
   still asks.*
6. A **read-only pipeline** runs without approval when: its only operators are
   `&&` and `|`; it may begin with `cd <dir> &&`, where `<dir>` resolves inside
   the repository (or, with #60, a registered worktree) and is not restricted;
   every `&&` segment's first command is itself admitted by requirements 1–5,
   checked against the directory it will run in; and every command after a `|`
   is a **stdin-only filter** from a closed list, with no file arguments.
7. The stdin-only filters are `head -n N`, `tail -n N`, `wc` with `-l`, `-w` or
   `-c`, `sort` with `-r`, `-n` or `-u`, `uniq` with `-c`, `cut` with `-d` and
   `-f`, and `grep` with `-i`, `-v`, `-n`, `-c`, `-E` or `-F` and one pattern.
   None of them accepts a file argument in this position, so a pipeline reads
   nothing a single admitted command could not.
8. Plan and Review modes follow the tightened definition, because they use the
   same classification.

## 4. Non-goals

[#70](70_read_only_sequences_and_file_reads.md) later admitted `;`, `/dev/null`
redirects, `echo`, the git listings and reads of named files. §5.8 (2026-12-31)
admitted `grep -r`, `git diff` and `git show`, by listing the files they read
before they run. Globbed reads, `||` and other redirects remain non-goals.

- Admitting file-reading commands such as `cat`, `grep -r`, `sed -n` or `find`
  without approval. They would need requirement 3 applied to every file they
  could touch, including recursive ones, which a command line does not tell you.
  The read tools exist so the shell does not have to.
- Sandboxing commands at the OS level.
- Changing *Allow Always*. An allowlisted command is an exact string the user
  approved, and it keeps bypassing these rules as it does today. Whether it
  should is a question for #10, not this spec.
- Admitting `;`, `||`, redirects, subshells or command substitution in any form.

## 5. Design

### 5.1 One parser

A tokenizer in `command_policy.rs` (or a vetted crate such as `shell-words`,
licence-checked through `cargo deny`) turns the command into words, operators
(`&&`, `|`, and everything else as "other") and a flag for "contains expansion".
It is the only code that decides auto-run, and it replaces the prefix match:
`is_low_risk_read_only` becomes a function over tokens. The lexical split in #63
is for describing failures and is not reused here.

Anything the tokenizer cannot parse, or that contains an operator other than
`&&` and `|`, falls through to today's shell-control branch, so a parsing gap
asks for approval rather than running.

### 5.2 Admitted commands and options

| Program | Admitted options and arguments |
|---|---|
| `pwd` | none |
| `ls` | `-a`, `-l`, `-1`, `-d`, `-h`, `-R` (restricted, see below), paths |
| `git status` | `--short`, `-s`, `--porcelain`, `--porcelain=v1`, `--branch`, `-b`, `--untracked-files=no` |
| `git log` | `--oneline`, `-n N`, `--max-count=N`, `--stat`, `--name-only`, `--name-status`, `--format=…`, `--pretty=…`, `--decorate`, `--graph`, revision ranges, `--` and paths; not `-p`, `--patch` or `-u` (requirement 5) |
| `git diff`, `git show` | since 2026-12-31, as §5.8 says; before that none (requirement 5) |
| `git` (global) | `--no-pager` only |
| `date` | none, `-u`, and one `+FORMAT` word (a literal word starting with `+`), in that order; any other operand or option is refused (an operand sets the clock, `-r` reads a file). Added 2026-12-02, OBSERVATIONS 76 |

`ls -R` is admitted only with a path argument that is not the repository root,
so a recursive listing cannot walk into restricted directories unasked; the path
itself must pass requirement 3. Restricted entries inside an admitted directory
are still listed by name: `ls` is not path-policed per entry the way
`list_directory` is. That is today's behaviour for `ls dir`, and the tool is the
answer for a listing that must hide restricted names.

A revision argument must satisfy git's ref-name rules (or be a revision range or
a hash) and must not start with `-`.

### 5.3 Paths

Each path-like word is resolved by `PathPolicy::resolve_existing` (or its
lexical counterpart for paths that do not exist yet) against the directory the
segment runs in. Outside the repository → `OutsideRepository` cause; matching
`restricted_patterns` → a new `RestrictedPath` cause in #62's enum. Both need
approval; neither blocks, because the user may legitimately want it.

This replaces `references_path_outside_root` for admitted commands. Because
requirement 1 has already refused expansion, a word's text is what the shell
will see, and the check is no longer a heuristic.

### 5.4 Why requirement 5 waits for #60

`git diff`, `git show` and `git log -p` print file contents. Even with every
argument checked, `git diff` with no pathspec prints changes to every file,
restricted or not, and a command line cannot be rewritten to exclude them
without changing what the user approved. #60's `read_git_diff` and
`read_git_log` exclude restricted paths and bound their output, so once they
exist the shell forms can ask first without leaving the agent unable to read a
diff. Before #60, removing them would turn a common, mostly harmless read into
an approval prompt with no alternative — the opposite of what the session
needed — so requirements 1–3 narrow them now and requirement 5 finishes the job.

### 5.5 Pipelines

A pipeline is admitted segment by segment:

1. An optional leading `cd <dir>` sets the directory for what follows. `<dir>`
   must resolve inside the repository (with #60, also a registered worktree),
   pass requirement 4, and name a directory that exists: a missing one is where
   zsh's `cdable_vars` and `CDPATH` would look elsewhere. `<dir>` is a single
   word not starting with `-`, so `cd -` and zsh's `cd old new` ask. `cd`
   anywhere else in the line is not admitted.
2. Each `&&` segment is `<admitted command> [| <filter>]*`.
3. Each filter is from requirement 7's list, with its listed options only and no
   file argument.

The result is classified Low, needing no approval unless
`require_approval_for_all_commands` is on, exactly like a single admitted
command. `may_use_network` is false for every admitted program.

`cd <dir> && <cmd>` is equivalent to proposing `<cmd>` with a working directory,
which the engine already supports for sub-roots (#24). Admitting the `cd` form
too is what lets the model write the command the way it naturally does.

### 5.6 What is recorded

Auto-run decisions record their parsed shape in the command's audit record
(`segments`, `filters`, `cd`), so a later review can see what was admitted
without re-parsing. Refusals use #62's causes, plus `RestrictedPath` and
`Expansion` from this spec.

### 5.7 Documentation

On Done: `docs/USER_GUIDE.md` (what runs without asking, stated as the table in
§5.2 and the pipeline rule), `SECURITY.md` (the read-only command boundary,
including what it does not cover: allowlisted commands, `ls` listing restricted
names), and `docs/TROUBLESHOOTING.md` (a command that used to run unasked and
now asks, and why).

### 5.8 Reads whose files the text does not name

Added 2026-12-31 with the owner's approval of the exact list. The reason to ask
about `grep -r`, `git diff` and `git show` was that they can print a protected
file without naming it. Damaian now lists the files such a command would read
**before** it runs (`command_reads.rs`). It runs unasked only when the list
could be made, every file is inside the repository, and none matches
`restricted_patterns`. Otherwise it asks, with the protected path
(`RestrictedPath`), the outside path (`OutsideRepository`) or what kept the list
from being made (`UncheckedRead`).

| Program | Admitted form |
|---|---|
| `grep -r` | requirement 8 of #70's options, folders or files (none means the working directory), `--include=` with `*.ext` or a file name, `--exclude=`, `--exclude-dir=`. Not `-R`, which may follow links |
| `git diff` | `--cached`/`--staged`, `--stat`, `--numstat`, `--shortstat`, `--summary`, `--name-only`, `--name-status`, `--no-patch`/`-s`, `-p`/`--patch`, `-U<n>`/`--unified=<n>`, `-w`, `-b`, `--no-color`, `--no-ext-diff`, `--no-textconv`, `--no-renames`, commits, ranges, `--` and paths |
| `git show` | the same without `--cached`, plus `--oneline`, `--format=…`, `--pretty`, `--decorate` and `<rev>:<path>` |

- **A search** walks its folders. A protected file counts unless `--include`
  rules its name out; `--include` counts for nothing beside `--exclude`, because
  grep then also searches files neither one names. Links are not followed, as
  `grep -r` does not follow them. Above 50,000 entries, or in a folder that
  cannot be listed, it asks.
- **A diff** is listed by git itself, with the same commits and paths and
  `--name-only --no-renames`, so a protected file that was renamed still counts
  under its old name, and a merge is compared with each parent. A form that
  prints only names and counts (`--stat` without `-p` or `-U`) skips the list.
- **A bare object id** can be a file's content without a name, so every
  revision must be a commit, `--stat` or not.
- **Another program** never runs on the files unasked: `diff.external`, a
  `textconv` or `command` driver, or `diff.submodule=diff` in git's
  configuration makes a diff ask, and so do `--ext-diff` and `--textconv`.
- **The opened folder** may be part of a larger checkout; a diff that reaches
  outside it asks. Outside any checkout `git diff` asks.

`git log -p` still asks. Plan and Review modes follow, as in requirement 8.

### 5.9 More harmless reads

Added 2026-12-31. Of 173 distinct commands that had asked in real tasks, 76 only
read files or filtered text. This section admits the forms they used, and
nothing they did not use.

| Where | Admitted form |
|---|---|
| after `\|` | `cut -c LIST`; `cat` with the flags below; `tail -n +N`; `sed -n` with a print-only script; `awk` as below; `grep` with the options it has for files, without `-r` and `-f`. No file argument in any of them |
| `cat` | the flags `-n -b -e -s -t -v -A -E -T` |
| `tail` | `-n +N` |
| `awk` | one script that picks lines by number, and files: comparisons of `NR` with a number (`==`, `>=`, `<=`, `>`, `<`) joined by `&&` or `\|\|`, at most one `,` for a range, then nothing, `{print}` or `{print $0}`. No option, and no argument with `=`, which would set a variable |
| `echo` | a word made only of `=`, as a heading. zsh stops the line at it, which reads nothing |
| a file argument | an unquoted `*`, as below |
| `cd <dir> && …; …` | `;` after the `&&`, as below |

- **A file pattern.** The tokenizer marks an unquoted `*`, so it cannot be
  confused with a quoted one, and Damaian lists the names it stands for before
  the command runs. Every one of them goes through the path check, and a
  `grep -r` walks them. Where shells differ, the list has more names, not fewer:
  names that start with a dot, and names in another case. It asks when nothing
  matches, when a name starts with `-`, which the program would read as an
  option, for `**`, for a part that starts with `.`, beside `~`, `^`, `#` or a
  letter outside ASCII, and above 50,000 entries. A `*` anywhere else asks: in the program, an option, a
  pattern, a script, an `echo`, the `cd` directory and every git command.
- **A user's rules** cannot see which files a `*` stands for. So an `ask` or
  `deny` rule for the program keeps such a line asking, whatever files the rule
  names, and the other parts of the line are held to the rules as ever.
- **`;` after a `cd`** runs also when `cd` failed. Every file of the line must
  therefore pass in both directories. `cd <dir>; …` still asks.
- **`--exclude-dir=<name>` and `--exclude=<name>` or `*.ext`** leave files out of
  the check when they are plain names, compared as `grep` compares them: with
  the bare name, upper and lower case apart. Any other pattern leaves nothing
  out, and `--exclude=` beside `--include=` still promises nothing. The folder a
  search starts in is always checked.
- **A search that meets a protected file** it does not name goes back to the
  model first, with the files and how to leave them out, and nothing runs. The
  user is asked when the model sends the same command again in that turn. A
  command that names a protected file asks at once.

`||`, `$(…)`, other redirects, `find`, `rg`, `?`, `[…]` and `{…}` still ask.

## 6. Acceptance Criteria

Tightening (requirements 1–4, 8):

- `git diff --output=README.md` and `git log --output=x` need approval and do not
  run in Plan or Review.
- `ls $HOME/.ssh`, `git diff --no-index $HOME/x README.md`, `ls ~`, `ls *`
  need approval.
- `git show HEAD:.env`, `git diff -- .env` and `ls secrets/` (with `secrets/`
  restricted) need approval, with the `RestrictedPath` cause. Requirement 5
  later removed `git diff`/`git show` from the read-only list, so the first
  two now ask for the `read_git_diff` reason instead; `ls secrets/` and
  `git log -- secrets/token` still carry the `RestrictedPath` cause.
- `git -c core.pager=x log`, `git -C /tmp status` and `git --git-dir=x log` need
  approval.
- `git status --short`, `git log --oneline -n 5`, `ls crates` and `pwd` still
  run without asking.

Pipelines (requirements 6–7):

- `cd .claude/worktrees/x && git status --short && git log --oneline -n 5 |
  head -n 3` runs without asking when `x` is inside the repository (and, after
  #60, a registered worktree).
- `git log --oneline | grep -i fix | wc -l` runs without asking.
- `git log --oneline | grep fix secrets.txt`, `ls | xargs cat`,
  `git status; rm x`, `git status || true`, `git log > out.txt` and
  `cd /tmp && ls` need approval.

After #60 (requirement 5; changed by §5.8 for `git diff` and `git show`):

- `git diff`, `git show HEAD` and `git log -p` need approval, and the model's
  command description points to `read_git_diff` and `read_git_log`.

Throughout:

- Every existing policy test either passes unchanged or is updated with a
  comment naming the requirement that tightened it.

More harmless reads (§5.9):

- `grep -n x src/*.rs | cut -c1-200` runs unasked; `cat s*/token` and `ls *`
  beside a `.env` ask with the protected path.
- `awk 'NR>1 {print > "out"}' f` and `git log | sed -n 'w out'` ask.
- With the rule `deny cat private/**`, `cat p*/x` asks.
- `cd crates && ls; cat .env` asks.
- `grep -rn x .` beside a protected file does not run and does not ask; sent
  again, it asks.

## 7. Implementation Notes

### Requirements 1–4 and 8 (2026-10-17)

All in `command_policy.rs`; no new dependency.

The full seven-check gate passed in CI on 2026-10-17; scoped checks passed
locally: fmt, node, lint, typos, deny, and `cargo clippy -p workspace-engine`.

- **Tokenizer.** `shell_words` is hand-written rather than `shell-words`,
  because that crate reports no unquoted globs or tildes, and requirement 1
  needs exactly that. It refuses (returns `None`, so a read-only program asks)
  on a backslash, an unclosed quote, an operator or a control character, and
  flags expansion on `$`, a backtick, `$`/backtick inside double quotes,
  unquoted `* ? [ { ( )`, and `= ^ #` at the start of a word (zsh's `=cmd`,
  `extended_glob`'s `^`, a comment).
- **`~` is refused only where the shell expands it**: at the start of a word,
  or after `=` or `:`. Requirement 1 says "no unquoted `~`", but `HEAD~1` is
  common and the shell leaves a mid-word `~` alone, so it stays admitted.
- **Verdicts.** `read_only_verdict` returns `NotReadOnly` (not `pwd`, `ls` or
  `git status|diff|log|show`, so the later branches classify it as before —
  `git -C /tmp commit` keeps its old answer), `Refused` (a read-only program
  in a form outside §5.2: High risk, approval, a reason naming the argument or
  the expansion) or `Admitted` with its path arguments.
  `is_low_risk_read_only` is "admitted", so `is_read_only_without_approval`
  and therefore Plan, Review and `command_access=read_only` follow it
  (requirement 8) with no change to `mode.rs`.
- **Options** follow §5.2's table, with these readings: short flags may be
  combined (`ls -la`, `git status -sb`); `git log` also takes `-n5` and `-5`.
  `git status` takes no paths, as the table says. Anything else, including
  harmless options such as `git log --since`, needs approval. Before #60,
  `git diff`/`git show` took `-U3`/`--unified=3` and `git log` took
  `-p`/`--patch`; requirement 5 removed all of those (see below).
- **Paths.** Every git positional word is path-checked, since git decides
  between revision and path only when it runs. The path half of
  `<rev>:<path>` resolves from the repository root unless it starts with
  `./` or `../`, as git resolves it; other paths resolve from the working
  directory. A path is checked lexically, then, if it exists, again after
  resolving symlinks. A path is restricted when it, an ancestor, or *every
  child* would match `restricted_patterns`: the default patterns restrict a
  directory's contents (`secrets/**`), not its name, and `ls secrets` reads
  exactly those. Git positional words containing `* ? [ (`, and pathspecs
  after `--` starting with `:`, are refused even when quoted, because git
  expands globs and pathspec magic itself.
- **Requirement 4** is also checked in `classify_at` for admitted commands
  (with the same contents rule), not only in `resolve_command_directory`, so
  a caller that classifies directly (the CLI) gets the same answer.
- **Reasons.** Without #62's `ApprovalCause`, the restricted-path reason is
  the string `RESTRICTED_PATH_REASON` followed by the path; the expansion
  reason says "shell expansion". The outside-repository reason is unchanged.
  `references_path_outside_root` still runs for every command that is not
  admitted read-only (allowlisted ones included, a non-goal here).
- **Not covered.** `ls -R crates` lists a restricted directory nested below
  `crates`, and `git diff -- crates` used to diff one; the path check sees
  only the path named. Requirement 5 closed the git half (it now asks); the
  `ls` half is §5.2's accepted behaviour for names.
- **Tests.** `command_policy::tests::read_only_boundary` covers every
  "Tightening" criterion against a real temporary repository, plus symlink
  escape, `<rev>:<path>` resolution, `ls -R`, a restricted working directory
  and git globs. `mode::tests::plan_and_review_refuse_commands_the_read_only_boundary_refuses`
  covers requirement 8. No existing policy test needed changing.

### Requirements 6–7 (2026-10-18)

All in `command_policy.rs`; no new dependency, no change to `mode.rs`.

Scoped checks passed locally: fmt, node, lint, typos and `cargo clippy -p
workspace-engine`. `cargo nextest run -p workspace-engine`: 1272 of 1274
passed, inside the agent sandbox. The FSEvents watcher test fails only in the
sandbox, and
`a_mode_refused_proposal_that_is_later_run_by_id_counts_as_an_approval_policy_violation`
(a `touch` command, not a read-only one) failed once with "no readable
identity to record" and passed when rerun alone. `cargo deny` could not take
its advisory lock in the sandbox. The workspace gate is left to CI.

- **Tokenizer.** `shell_words` became `shell_line`, which splits on `&&` and
  `|` into simple commands and still returns `None` for every other operator:
  `;`, `||`, a lone `&`, `|&`, `&|`, redirects and newlines. So those, and
  subshells and substitutions (already expansion), reach the shell-control
  branch as before (§4).
- **Where the decision is made.** In `classify_text`, the shell-control
  character scan now defers to the tokenizer: an admitted line returns Low
  before it. Two consequences. A pipeline that is not admitted keeps the
  shell-control reason and gains the boundary's reason (which segment or
  filter was refused) as a second one. And a single admitted command with `|`
  or `&` inside quotes (`git log --format='%h|%s'`), which the scan used to
  send to approval, now runs unasked, since its words are what was checked.
  The allowlist is still consulted only after the scan, so *Allow Always*
  entries and root-qualified `cd <root> && <cmd>` entries keep their meaning.
- **Pipelines.** `pipeline_verdict` reads `a | b && c` as `(a | b) && c`, as
  the shell does. Each `&&` segment's first command goes through the same
  per-program check as a single command (`command_verdict`), and its path
  arguments are collected; every command after `|` must be a filter.
  `is_low_risk_read_only` judges the whole line, so Plan, Review and
  `command_access=read_only` admit exactly these pipelines (requirement 8).
- **`cd`.** The leading `cd <dir>` is carried in `Admission::directory`.
  `classify_at` checks `<dir>` like a path argument against the working
  directory (outside the repository → the outside reason; restricted, by the
  same contents rule as requirement 4 → `RESTRICTED_PATH_REASON`), requires it
  to exist as a directory (§5.5, added while implementing), and resolves every
  later path argument from it. The path half of `<rev>:<path>` still resolves
  from the top level.
- **Worktrees.** No dependency on #60. A worktree under the repository root
  (`.claude/worktrees/x`) is an ordinary in-repository directory and is
  admitted. One outside the root asks, as any outside path does, until #60's
  registry exists.
- **Filters,** read from requirement 7: `head`/`tail` need `-n N` (or `-nN`),
  so bare `head` still asks, as `tests/foundation.rs` expects; `wc`, `sort`
  and `uniq` take zero or more of their listed flags, combined or not; `cut`
  takes `-d` with a one-character delimiter and `-f` with a list of digits,
  `,` and `-`, attached or separate; `grep` takes combined `-ivncEF` flags and
  exactly one pattern, which may not start with `-`. Anything else, including
  `sort -o`, `uniq`'s output-file argument, `tail -f` and `grep -e`, asks.
- **Not covered.** bash consults `CDPATH` *before* the current directory for a
  relative `cd` target that does not start with `./` or `../`, so a login
  shell that sets `CDPATH` could run `cd crates && ls` somewhere else. zsh,
  the macOS default, checks the current directory first, and requiring the
  directory to exist covers `cdable_vars`. `CDPATH` is the user's own
  configuration, not the repository's. §5.6's audit record of the parsed shape
  is not written yet: it needs `command_runner.rs` and the audit log, which
  this change did not touch; the command text in the record still reproduces
  the parse.
- **Tests.** `command_policy::tests::read_only_boundary` covers every
  "Pipelines" criterion (`a_cd_into_the_repository_and_a_chain_of_admitted_commands_run_unasked`,
  `an_admitted_command_piped_through_filters_runs_unasked`,
  `pipelines_outside_the_admitted_shape_need_approval`), plus `cd` into a
  restricted, missing or symlinked-out directory, paths resolving after `cd`,
  `require_approval_for_all_commands`, and the tokenizer's operator split.
  The tokenizer test was updated for the rename (comment names requirement
  6); no other existing test changed.

### Requirement 5 (2026-10-18)

All in `command_policy.rs` and `chat.rs`; no new dependency.

Now that #60's `read_git_diff` and `read_git_log` are merged, `git diff` and
`git show` no longer run without approval in the shell: `git_verdict` refuses
them before parsing their options, with a reason naming `read_git_diff` (the
tool that bounds the output and excludes restricted paths), and `git log
-p`/`--patch`/`-u` is refused the same way, naming `read_git_log`. `git
status`, `git log` without patch output, `ls` and `pwd` stay admitted. The
`-U`/`--unified`/`--staged`/`--cached` handling that only served
`diff`/`show` is gone with them, so `git_verdict`'s option match now reaches
only `status` and `log` and marks the diff/show arm unreachable. `git diff`,
`git show` and `git log -p` still name a read-only program
(`READ_ONLY_GIT_SUBCOMMANDS` is unchanged), so they refuse with the tool
reason rather than falling through to `NotReadOnly`.

`chat.rs` changes only the `run_command` tool description and the two
command-envelope paragraphs: they now prefer `read_git_diff` and
`read_git_log` for git diffs and commit content and state that `git diff`,
`git show` and `git log -p` need approval in the shell. The spec 63 shell
naming and zsh glob-quoting text is unchanged.

- **Reasons.** Like the earlier requirements, without #62's structured causes
  the reason is a string: `` `git diff` prints file contents, so it needs
  approval; use the `read_git_diff` tool, which bounds its output and excludes
  restricted paths `` (and the analogous `read_git_log` form for `git log
  -p`/`--patch`/`-u`).
- **Tests.** `command_policy::tests::read_only_boundary` gained
  `git_diff_show_and_log_patch_ask_and_name_the_replacement_tool`, covering
  every "After #60" criterion (`git diff`, `git show HEAD`, `git log -p`,
  plus `--patch` and `-u`, each High with the tool named). The
  `-U`/`--unified` handling and the `git diff`/`git show` entries left the
  "everyday", "restricted paths", "outside repository" and `<rev>:<path>`
  tests, which now use `git log` for the path checks that remain;
  `git status -sb && git diff --stat | tail -n 1` became `git log --stat`.
  `mode::tests::plan_and_review_refuse_commands_the_read_only_boundary_refuses`
  adds `git diff`, `git show HEAD` and `git log -p` (requirement 8 follows
  requirement 5 automatically). `tests/permission_profiles.rs`'s
  `ACCESS_TABLE` row for `git diff` changes to blocked-under-read_only,
  `tests/agent_tools.rs`'s boundary test drops `git diff`/`git show` from the
  approval-free list, and `tests/foundation.rs` pins `git log --stat` (not
  `git show --stat`) as Low. `chat.rs`'s byte-identical prompt constants were
  re-pinned to the new paragraph, and a new test asserts the description and
  paragraphs name both tools. Each changed test names requirement 5.

**Command rules, 2026-11-23 (spec 111).** The tokenizer here is shared with
[spec 111](111_command_rules_under_user_authority/proposal.md)'s command
parser (`scan_shell_line`; `shell_line` unchanged for this boundary). Since
spec 111 D11 the boundary admits the shell's special parameters as argument
text: `$?`, `$#`, `$$` and `$-` anywhere in a word, `$!`, `$@`, `$*` and
`$1`–`$9` only as a whole word, so `ls; echo $?` is read-only. The user's
`command_shell_parameters` opt-in (`$0`, `$_`, `$IFS`) does not reach this
boundary, so Plan mode's check and Code's decide alike. Read-only admission
is now a default under the command rules: a user `deny` overrides it, and a
user `allow` runs a command without it but does not make it read-only for
Plan, Review or Ask.

**`date`, 2026-12-02 (OBSERVATIONS 76).** A planning task's `date +%F` asked
for approval because Damaian did not know the program. The owner admitted it
narrowly: `date`, `date -u`, `date +FORMAT` and `date -u +FORMAT`
(`is_admitted_date` in `command_policy.rs`). As with spec 70 requirement 9,
`names_read_only_program` names `date` only in those forms, so every other
form — `date 010100002030` (sets the clock), `date -r Cargo.toml` (reads a
file), `-j`, `-f`, `-v`, `-n`, two formats, expansion in the format — is
judged exactly as before and asks. `date` names no path, so it needs no path
check. Test: `read_only_boundary::date_runs_unasked_only_when_it_prints_the_time`.

**Folder searches and diffs, 2026-12-31 (OBSERVATIONS 135).** In a real task 68
of 71 approvals were for commands that only read: 41 had a backslash inside
double quotes (`grep "a\|b"`), 22 were `grep -r` and 21 were `git diff` or `git
show` (some had several of these). What changed:

- **Backslash.** `scan_shell_line` reads one inside double quotes the way the
  shell does: it escapes `$`, a backtick, `"` and `\`, and stays as written
  before anything else. Outside quotes, and at the end of a line, the command
  still asks. The command rules share the tokenizer, so they can judge these
  commands too.
- **Folder searches, `git diff` and `git show`.** §5.8.
- **A write hidden in `sed -n` (fixed).** The script was split at every `;` before
  its regexes were read, so `sed -n '/a\/p;/w out/p' f` passed as print-only and
  wrote the file `out/p`. `is_print_only_sed_script` now reads the script from the
  start. A bracket expression with `/`, `\` or `[` in it asks.
- **Replay.** The 71 commands, classified again in the checkout they ran in: 63
  run unasked. The 8 left are 3 `cargo check` runs and 5 searches with a glob in
  a path (`src/*.rs`).
- **Tests.** In `read_only_boundary`: the backslash, the hidden `sed` write,
  folder searches, and `git diff`/`git show` with staged, committed, renamed and
  merged protected files, bare object ids, configured programs and a subfolder
  of a checkout. `git_diff_show_and_log_patch_ask_and_name_the_replacement_tool`
  became `git_log_patch_asks`.
- **A file taken for a pattern (fixed).** With `-e`, `grep` reads its first word as
  a file, but the check took it for the pattern, so `grep .env -e TOKEN README.md`
  read `.env` unasked. Every word is now a file when `-e` is on the line.
- **What the model is told.** The `run_command` description and the two envelope
  paragraphs still prefer `read_git_diff` and `read_git_log`, and now say only
  that `git log -p` always needs approval. A longer sentence about protected files
  pushed the `bounded_worker_default_message_limit` scenario over its message
  limit.

**More harmless reads, 2026-12-31 (OBSERVATIONS 140 and 153).** §5.9. The 173
commands that had asked in real tasks were classified again with the old and the
new rules: 76 reads asked before and 12 after, of which most now go back to the
model first. The other 36 that ask are builds and tests, which this section does
not touch. The rules were also tried with random command lines built from
hostile pieces (links out of the project, files named like options, writing
scripts, protected files in every folder). Each of the 1,689 lines that would
have run unasked was run in zsh and bash, with and without `extendedglob`,
`dotglob` and `nocaseglob`: none printed protected content and none changed a
file. The same run without the rules printed protected content at once.

Filters share the reader of the named-file forms (`read_operands`): a filter is
a reader with no file. The command rules' own tokenizer mode is unchanged, so
no rule means something else than before.
