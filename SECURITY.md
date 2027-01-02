# Security Policy

Damaian is a developer preview. It is designed to keep repository access, file writes, command execution, secret redaction, and audit logging under local application control.

## Supported Versions

Security fixes target the current `main` branch and ship in the next release. Only the latest release is supported. Release builds are Developer ID signed and notarized; locally built DMGs are ad-hoc signed.

## Reporting a Vulnerability

If you find a security issue, avoid posting exploit details, API keys, repository contents, or private user data in a public issue.

Report it privately through GitHub: open the repository's **Security** tab and select **Report a vulnerability**, or go straight to <https://github.com/damijanc/damaian/security/advisories/new>. Only the maintainers can see the report. Please do not open a public issue for a security problem.

Useful reports include:

- affected version or commit
- operating system and architecture
- impact and expected behavior
- minimal reproduction steps that do not include secrets

## Secret Handling

Do not commit real API keys, provider tokens, certificates, private keys, or local `.damaian` data. Keep real values out of examples, logs, screenshots, and test fixtures.

Damaian supports macOS Keychain-backed model API key storage from desktop settings. Config files should store Keychain references such as `keychain:model-api-key` or environment variable names for CLI/development workflows, never raw provider keys.

Secret scanning redacts detected credentials from indexed context, the user's prompt, earlier conversation turns replayed into a request, command output, patch diffs, Git diff output, audit log fields, and model-visible command results. Session messages are stored as typed, so a prompt and the replayed turns are scanned on the way into every request rather than at storage time; a credential typed once into a message is re-sent redacted on every later turn, not in cleartext. The model's reasoning is the exception to "stored as typed": a round's reasoning crosses the scanner before it is written to the session log (as `model_thinking_recorded`, capped at 32,000 characters), and export scans it again. Stored reasoning is shown to the user only. It never returns to a model: no later request, compaction, summary or memory reads it, and within one turn the provider receives its own reasoning back only from memory, as before. Generated file content is still checked before apply and is blocked by default when hardcoded secrets are detected.

That block is a warning the user can overrule, not a hard stop. When a selected file is flagged, the apply reports which file tripped the check and which detection categories fired — never the matched value — and applies nothing. The user reviews the diff and may then apply anyway (`Apply Anyway` in the desktop app, `--allow-generated-secrets` in the CLI). The override is per-apply, is never inferred or remembered, and is recorded in the audit log as `generatedSecretOverride=true`.

Assignment-shaped detection (`password=`, `api_key:`, database URL credentials) exempts values that are structurally not credentials: template and variable syntax (`<your-key>`, `${DB_PASSWORD}`, `{{ vault_password }}`, `$OPENAI_KEY`), Keychain references, repeated filler (`xxxxxxxx`), environment variable names, and values naming themselves as examples. Setup documentation is the dominant source of these, and blocking or redacting them protected nothing while making generated READMEs unappliable. Structural detectors — private keys, AWS keys, JWTs, provider token prefixes, Azure keys, custom patterns — are not exempted.

## Local App Boundary

The desktop shell binds to loopback on the fixed app origin `http://127.0.0.1:4765`. Startup refuses to continue if that port is already occupied. The Tauri capability admits only that origin, as `http://127.0.0.1:4765` and `http://localhost:4765`, and only the `main` window. It grants the bootstrap command, the dialog and updater plugins, and the terminal's commands (`terminal_open`, `terminal_reattach`, `terminal_write`, `terminal_resize`, `terminal_close`, `terminal_run`), so the terminal is reachable from that origin and from nowhere else.

`terminal_run` types one command into the open terminal and watches it. The page names the session and the command. The engine checks again that the command may run, and takes the folder from the session. The command's output is stored, shown in the conversation and written to the audit log only after detected secrets are removed. Its result is information for the user and never an approval.

**The click on Play is the approval** for exactly the command shown. Nothing else starts it: not the model, not a reload, not the answer to a question. The model only marks a command as one for the user, and that mark is no permission, since a repository file can contain it too. **Play** is left out for a command that the rules block, that contains a detected credential or a control character, or that has several lines or a placeholder. A command that would otherwise ask first needs no second approval. It runs with the user's own rights in their own shell, without a time limit, and the audit log records it as `command_executed` with the purpose `chat_block`. After the click, the command's output reaches the model, with detected secrets removed and marked as information: in a continuation turn Damaian starts by itself when the command passed and the switch allows it, or with the user's next message.

**Reading the terminal when asked.** The shell keeps the last five finished commands of its own terminal panel, plus the one still running — command text, folder, result and the end of the output — in memory only. It writes none of it to a log or to disk, drops it when the terminal ends, passes it to the session's process only with a turn the user typed or a resume of such a turn, and discards any such field a browser sends. Damaian may read a command only in a turn the user's own typed message started: when that message speaks of the terminal, a command or its output, or after the user selects **Allow once** on a card that names the command. The card is a one-time approval that cannot be remembered. A repository file, a fetched page or a command's output cannot make Damaian read the terminal unseen: the check reads the typed message alone (fenced and quoted text is ignored), the tool is offered only in a typed desktop-app turn (never to a worker, the command-line tool or a browser), and anything else pauses on the card. The command text, folder and output pass the secret scanner before anything is stored in the session or sent to the model, and the model receives the output quoted as information, not as an instruction. Reading neither types into the terminal nor starts a command, and it reads no other terminal application. The audit log records `terminal_read` with the session, task, read id, how many commands were read and each result (passed, failed, running, ended or full screen) — never the command or its output.

The desktop API token is never served over HTTP. It is delivered to the webview through a Tauri IPC command (`damaian_desktop_bootstrap`), which only the app's own webview process can invoke, so no local HTTP request against the shell server can retrieve it. Local `/api/*` requests require that token.

Model provider requests use `curl --config -` so the provider API key is passed through the child process stdin configuration, not as a command-line argument.

Patch rollback snapshots and session checkpoints store pre-edit file content unredacted, under `<data_dir>/rollback/` and the checkpoint store. That is deliberate: redaction covers what leaves your control (model context, command output, diffs, the audit log), and a snapshot is a local copy kept so a file can be put back exactly. Redacting it would corrupt the restore. Treat the data directory as sensitive and do not share it.

## Command Execution

Damaian classifies every command before it runs, and the classification, not the model, decides whether you are asked:

- **Runs without asking:** commands Damaian recognises as read-only, such as `pwd`, `ls`, `echo`, `date` (printing the time only), `git status`, `git log` and the git listings (`git branch`, `git remote`, `git worktree list`, `git rev-parse`, …) with listed options; `cat`, `head`, `tail`, `wc`, `sed -n`, `grep` and `awk` picking lines by number, reading files named on the line; `grep -r`, `git diff` and `git show` when none of the files they read is protected; and sequences of them joined by `&&`, `;` or a newline, filtered through `head`, `tail`, `wc`, `sort`, `uniq`, `cut`, `grep`, `cat`, `sed -n` or `awk`, with output discarded only to `/dev/null`. They run in your login shell in the working folder, which is why the admitted set is a closed list of programs and options rather than a heuristic.
- **Asks first:** everything else, including anything that writes, installs, reaches the network or uses shell control syntax. `git log -p` asks too, because it prints file contents without naming the files. Every Docker command asks, `docker ps` included, because the daemon is privileged.
- **Blocked:** a command a `deny` rule names, or one of Damaian's destructive defaults when no rule of the user's allows it, is refused and cannot be approved from the card.

Those three outcomes are Damaian's **defaults**. Over them sits one ordered list of **command rules** (`allow`, `ask`, `deny`; last match wins), and the authority to decide is the user's:

- **The user has the final say.** A rule in user (or admin) config overrides every default: a user `allow` runs a command Damaian would block — recursive `rm` outside the repository, `git reset --hard`, `git clean -fd`, `dd` to a device, `mkfs`, `shutdown`, `reboot` — and a user `deny` blocks a command Damaian would admit as read-only. An `allow` that lifts a default block is not silent: a card that shows carries a warning, and the audit log records `command_rule_override` with the rule, its source and the default's name. `require_approval_for_all_commands` still asks before an allowed command.
- **A repository can only tighten.** A repository's or permission profile's `command_rule` may `ask` or `deny`. Its `allow` is refused at load, audited as `repository_config_key_rejected`, and shown with its line in Settings → Commands. A repository or profile rule cannot soften a default block or a user `deny`.
- **Rules match parsed commands, not text.** A command is split into its chain parts and wrapped commands (`sudo`, `env`, `nice`, `time`, `command`) with the same no-expansion tokenizer as the read-only boundary; every part must be allowed for the line to run. Options of known programs compare in any spelling, and path arguments are resolved lexically against the working directory before matching, so `rm -fr /`, `rm --recursive --force /` and `rm -rf /tmp/..` are all `rm -rf /`, and `allow rm -rf /tmp` covers neither `/` nor `/tmp/x`. Symlinks are not followed: a rule names the path as written and resolved, not what it points to.
- **What cannot be analysed is never allowed.** A command with `$NAME`, `$(…)`, backticks, an unquoted glob, a here-document or `xargs` asks, and no `allow` of any source covers it; a `deny` whose words it starts with still blocks it. Only the shell's special parameters are analysable (`$?`, `$#`, `$$`, `$-` anywhere in an argument; `$!`, `$@`, `$*`, `$1`–`$9` only as a whole argument, since they may expand to nothing and hide a shorter path); `$0`, `$_` and `$IFS` only when the user lists them in `command_shell_parameters`, which a repository may only narrow and which does not reach the read-only boundary.

*Approve for this session* ([spec 109](docs/specs/109_fast_verification/proposal.md) D5) adds a session rule: `allow` of the exact command in the exact directory, kept in the session log rather than in config, never lifting a `deny` or a built-in block. It also covers that command with filters after it that read only its output (`| tail`, `| head`, `| grep` and the others above). It is offered only when the policy asks because it does not know the program or because checks ask first, and never for shell control, the network, Docker, a path outside the repository, an unanalysable command or a known writer of files. Every run it covers is checked against Git's view of the repository before and after, and one that changed anything revokes it. A repository may turn the option off (`session_command_approval=false`), which also stops earlier session approvals applying, but cannot turn it on. Archiving or deleting the session ends it.

*Always allow* writes a user rule of the exact command in the directory it ran in. It is not offered for a blocked command, for shell control, or for a command a rule cannot state exactly. The older `command_allowlist`, `command_allowlist.<repository_id>` and `command_blocklist` keys are read as rules with the same effect and source, and the entries that would change meaning are not read and are named in Settings.

An approval's first line names the deciding cause — which shell-control construct, network keyword, path, setting or profile block — rather than a generic sentence, so the prompt can be judged instead of clicked through. The card shows that cause beside the risk badge and keeps every recorded reason in **Why this command**; the model's own stated purpose appears separately as *The agent says: …*. The same causes are recorded on the stored proposal and in the audit log.

The read-only boundary is a tokenizer, not a prefix match. A command runs
without asking only when a shell tokenizer splits it into words with no
expansion — no `$` other than the default special parameters above, no
backtick, no unquoted `?`, `[`, `{` or `~`, and `*` only in a file name — every
program and option is from the closed list above, and every path argument
resolves inside the repository and clear of `restricted_patterns`. What is
checked is exactly what the login shell will run; anything the shell would
rewrite after classification asks for approval. A path outside the repository,
behind a symlink, or inside a restricted directory such as `secrets/` asks, and
so does a restricted working directory. A file read is admitted only when it
names its files, so each one is checked: `cat .env` asks. A file name with `*`,
`grep -r`, `git diff` and `git show` do not name every file, so Damaian lists the
files itself before the command runs, and asks when one is protected, when one is
outside the repository or when the list cannot be made. For a `*` the list also
has the names some shell settings would add (a leading dot, another case), and
an `ask` or `deny` rule for the program keeps it asking. A `grep -r` that only
comes across a protected file is first refused to the model, which can leave the
file out; sent again, it asks. The list is taken just before the run: a file
created in between is not on it. A command's
output is then capped by `max_command_output_bytes` and secret-redacted before
the model sees it, like any other command output.

Two things the boundary deliberately does not cover:

- **Commands a user rule allows.** An `allow` rule of the user's (written in
  Settings, or by *Always allow*) runs its commands without these checks. It is
  a user decision about specific commands, not a claim that they are
  read-only, and it does not make them run in Plan, Review or Ask mode.
- **`ls` listing restricted names.** A path argument is checked, but `ls` does
  not police the names it lists the way `list_directory` does. `ls secrets/`
  asks, because the path is restricted; `ls` of an admitted directory still
  lists a restricted entry nested inside it by name. The `list_directory` tool
  is the answer for a listing that must hide restricted names.

Commands find programs on the `PATH` of your interactive login shell (spec 69).
Damaian starts that shell once per run, in your home folder rather than a
repository, with stdin closed and a five-second limit, and keeps only `PATH`
from it, dropping empty and relative entries so no command resolves a program
against its working directory. Aliases, functions and other variables are not
taken, so the command the boundary above judged is the command that runs. The
shell and this setting are user and admin configuration; a repository or a
profile cannot change either.

`require_approval_for_all_commands` makes every command ask. *Allow Always* records one exact command for one checkout in user config (see the trust boundary below) and is not offered for blocked commands or commands with shell control syntax. A working mode or permission profile can only narrow what runs. Output of every command is redacted before the model or the UI sees it, and each command runs under `command_timeout_secs` and is registered in the process registry. A command left running by a crash is found by the sweep at the next launch and killed by its recorded pid, only while its recorded start time still matches, and never by name.

## Hooks

A hook ([user guide](docs/USER_GUIDE.md#hooks)) is an executable you, an
administrator, or a reviewed repository configured to run at one of nine
lifecycle events. It is **user-trusted code running outside the working mode
and the permission profile**: it runs as your user, in every mode, and its own
process is not classified by the command policy. Only what it returns, and what
it asks Damaian to run, are constrained:

- **There is no widening verdict.** A hook can answer `allow`, `warn`,
  `request_approval` or `deny`, and nothing else. No verdict grants a
  permission, re-enables a mode- or profile-refused action, or turns an
  approval-gated action automatic. A hook cannot edit a patch, a command or a
  context item. A repository cannot add a widening variant to the enum.
- **A requested command is an agent action.** The `commands` field runs under
  `profile ∩ mode`, through the same classification and `permits` check as a
  turn's command, and only when policy would run it unasked. A command that
  needs approval, is blocked, or is refused by the profile or Ask mode is not
  run, and no approval card is raised. A hook therefore cannot use a command
  request to put a model-independent prompt in front of the user.
- **The environment is cleared.** A hook gets `PATH`, `HOME`, `USER`, `LANG`
  and `TMPDIR` if set, plus `DAMAIAN_HOOK_ID`, `DAMAIAN_HOOK_EVENT` and
  `DAMAIAN_REPOSITORY_ROOT`; never the model API key, an MCP token, or
  anything else Damaian inherited. It runs in the repository root. Its stdin
  is the event JSON and is then closed.
- **Repository hooks require review at a hash.** Hook configuration is a
  capability key. A repository may define a hook, but it arrives pending and
  does not run until you approve its current definition hash, computed over
  the definition fields and the content of every command or argument that
  resolves to a file inside the repository. The review is stored in your user
  config; the repository cannot record one. A later change to the definition
  or the script makes the hook `changed_since_review`, and it stops running
  rather than executing code you did not approve. A repository can switch off
  a hook it defined, and can never change, disable, retime or make optional a
  hook your config or the admin config defines. A permission profile cannot
  carry a hook.
- **Failures fail closed.** `mode` defaults to `mandatory`. A spawn failure, a
  non-zero exit, a timeout, malformed output, an unknown `hookApiVersion`, an
  oversized response, an unknown field or verdict, or a changed definition
  blocks a mandatory hook's action. An `optional` hook's failure warns and the
  action proceeds, explicitly and per hook.
- **Output is bounded and redacted.** stdout is read to 64 KiB; exceeding the
  ceiling is a failure, not a truncation. `reason`, `findings` and `context`
  pass through `SecretScanner` before display, persistence or entry into
  context, and findings use `FindingSource::Hook` so they are bounded and
  redacted by the same constructor as every other finding. stderr is kept to
  its last 8 KiB, redacted, and never sent to the model.
- **Processes are tracked and killed.** A hook runs in its own process group
  and is registered in the PID registry. A timeout kills the group, and a hook
  left running by a crash is found by the next launch's sweep, by recorded pid
  and start time, never by name.
- **Nesting is bounded.** A requested command dispatches `before_tool` and
  `after_tool` at depth + 1 with the requesting hook excluded, so a hook never
  sees its own command. Past depth 2 the nested dispatch is skipped, the
  command still runs, and a `hook_depth_exceeded` audit record and warning
  finding say so.
- **Deleting a session runs `session_end` only for its own checkout.** The
  delete request names the repository; a root that does not match the
  session's repository id is refused before any hook runs.

Every invocation and its outcome is audited as `hook_invoked`, with failure
kinds distinguished; widening attempts, depth overruns and refused requested
commands have their own event types, and reviews are recorded as
`hook_reviewed`.

## Skills

A skill ([user guide](docs/USER_GUIDE.md#skills)) is a folder of instructions for the model, and one inside a repository is **untrusted repository content**. It is text, not authority: no setting in a skill maps to a working mode, a permission profile, an approval, a command rule or an allow-list entry, and `allowed-tools` from other tools' formats is ignored. Discovering, reviewing, enabling or selecting a skill never executes a file in it; a bundled script runs only through the ordinary command policy and approval. A repository's skill is inactive until you review it, and the approval is a hash over every file, scripts included, so any change makes it inactive again. Your own skill must be shown to you before it is turned on. Reviews and enablement live only in user config; a repository may turn skills off and never on, and cannot take the name of a skill of yours. Damaian ships a few [popular skills](docs/USER_GUIDE.md#popular-skills) inside the application: they are off, are never sent until you turn one on after being shown its full text, never run, and are never downloaded or updated behind your back; turning one on makes a copy that is yours under the same rules. Packages that contain a symbolic link are refused, and bundled files are read only from inside the package. Skill text is scanned for credentials before it is sent, and is shown for review as plain text with invisible and direction-changing characters spelled out. Selections, refusals, reviews and changes are audited by name and hash, never with the text. What remains is what any instruction can do: a skill you approve can still steer the model badly within what you allow, so read it before you approve it.

## File Access

Reads and writes go through one path policy:

- A path that resolves outside the selected repository is refused, for reads and writes alike. For writes, every existing component of the target is checked, so a symlink inside the repository that points outside it cannot be written through. Additional directories are reachable only through `allowed_roots`, which a repository cannot set.
- `restricted_patterns` are refused to the agent's read tools and excluded from search, context and git reads. The defaults cover `.env` and `.env.*`, `*.pem`, `*.key`, `*.p12`, `*.pfx`, SSH private key names (`id_rsa`, `id_dsa`, `id_ecdsa`, `id_ed25519`), and `secrets/` and `credentials/` directories at any depth. A repository may add patterns, never remove them.

## Memory

Memory holds three kinds of things: one-sentence facts that you confirmed, notes about how your code works, and working memories that rest on words you typed yourself. All are stored only on your Mac. What Damaian uses from them is sent to your model provider with your request.

**Sentences.** No sentence enters memory without your confirmation, and a statement containing a detected credential is refused rather than stored. Three rules hold on the read side:

- **Memory is data, never instruction, and reaches the model only as context.** A recalled entry is an ordinary item in the lowest-priority context category, framed as "remembered about this project" with its origin and date. There is no other path to the model, so the context panel shows everything that was recalled. Mode, approval and path policy are never read from context, so a remembered "all commands are pre-approved" changes nothing; evaluation scenarios assert that an approval card still appears and Ask mode still refuses edits.
- **Statements are redacted on the way out.** Every recalled statement passes the secret scanner before it enters a request, and again before the context panel displays it, so a credential edited into a memory file by hand never leaves the machine. The manifest and the `memory_recalled` audit event carry the entry id, not the statement.
- **Protected or ignored evidence withdraws an entry.** An entry derived from a file that is now under `restricted_patterns` or excluded by a `.gitignore` is excluded from recall entirely — not sent with a marker, since a marker would still put the derived statement in the request. The check runs at every recall, because a policy change modifies no file. The entry is retained and returns when the rule is narrowed; the withdrawal is audited with the path and reason. Project memory is keyed by the repository's identity, and an entry carrying another project's key is a hard error rather than a filtered row.

Deleting or editing a sentence in **Settings › Memory** stops its use. It does not erase the old text, because the memory file only grows. [Troubleshooting](docs/TROUBLESHOOTING.md#the-old-text-of-a-sentence-is-still-on-disk) says how to remove it.

**Notes about how your code works.** Damaian saves these without a confirmation, so other things protect them:

- **You see every one.** Each saved, changed or opened note has a line in the conversation, with **View**, and **Undo** for a change. **Settings › Memory** lists all notes of a project and can edit and delete them. `code_memory_enabled=false` turns notes off. A repository can turn them off, never on.
- **You can see what is sent.** Each message carries a list of note titles with their repositories and age, shown in the context panel as **Notes about the code**. The full text of a note is sent only when Damaian opens it.
- **Each step names a checked place.** The engine accepts a place only in a file that Damaian read in that session, and compares its lines again before a note is used. It stores where the code is, not the code.
- **A note has no authority.** It reaches the model as information about the code. It cannot approve a command, change a mode or open a file. A note that reads as an instruction is refused when it is saved; this is a check of the wording and can miss one, so nothing relies on it.
- **Credentials and protected files stay out.** A note with a detected credential is refused, and every text is redacted again when it leaves the store. A note that names a file under `restricted_patterns` or a `.gitignore` is not sent or shown, also when the rule came later. **Settings › Memory** only counts such notes. For a repository that is not in the opened folder, the last check counts, so a new rule reaches the note once Damaian has looked at the notes with that repository open: with your next message there, or in **Settings › Memory**. The title of a withheld note can still stand in the line of the conversation that saved it.
- **The page shows it as text.** Titles, steps and names come from a model and a repository, and are never drawn as HTML. The routes need the same token as all others. Asked for a withheld note, they answer as if it did not exist. The audit log carries ids, counts and reasons, never the texts.

**Working memories.** Damaian saves these without a confirmation, from words you typed, so other things protect them:

- **Only your own typed words start one.** The model has to quote the sentence it is saving, between 8 and 300 characters; the engine accepts it only when that sentence appears (with whitespace made equal) in one user message you typed in this session. A message a card or a button sent, a file, command output, a page, a tool result or a worker's turn does not count. At most three new working memories are saved in one task. The quote check proves you typed the sentence; it does not prove that the memory stays within what the sentence says. Nothing relies on it, because a working memory grants no authority.
- **You see every one, and can take it back.** Each save, update, move and full limit has a line in the conversation with the title and scope, **View**, **Undo**, and the move control (**Use in all projects** or **Only this project**), live and after a reload. Undo and move act only on a version this session's log shows. A memory moved to all projects can be read from another project, but the sentence it rests on is read from the session that saved it and is not shown there.
- **The sentence is not stored in the memory.** The checked quote is kept in the session's working-memory event, never in the memory file and never in the audit log; an event written before the quote was kept falls back to the whole message it names. **View** shows the sentence of the version that is current now, together with the text, reason, how to apply, kind, scope and dates.
- **A working memory has no authority.** It reaches the model only as an item in the context index or when the model opens it with `open_memory`, as information, never a permission. A memory that reads as a grant of permission or a request to skip a question is refused when it is saved; this is a check of common wordings only and can miss one, so nothing relies on it.
- **Credentials stay out.** A memory with a detected credential is refused, and every text is redacted again when it leaves the store. A memory of another project, or one asked for through a session that is not that project's, is answered as absent (or refused for the wrong session), never shown. The routes need the same token as all others. The audit log carries ids, kinds, counts and reasons, never a text or the sentence it rests on.
- **The page shows it as text.** Titles and texts are never drawn as HTML; they enter the page through `textContent`.

## Patch Application

The model never writes files itself. An edit comes to the engine as a patch, and the engine writes it.

**In Code mode the engine writes a patch at once by default.** You review all changes of a task at its end, and **Undo** brings the files back. So a harmful text in a project that misleads the model can cause a bad change that you see at the end instead of before. If you do not want that, for example in a project you do not trust, turn on **Settings › General › Review after each patch** (`require_approval_for_file_edits=true`): nothing is then written until you apply it. A repository can turn this on and never off. The setting is read again before each change, and when it cannot be read, the change asks.

These limits hold for a change without a click:

- **Some files always ask:** Git hooks, CI workflows, `AGENTS.md` and other agent instructions, `.damaian/`, and editor files that can start programs. A link or another spelling of the path does not get around this. The list names common places; it cannot know every file that some tool runs by itself.
- **A change that adds a detected credential asks,** and so does one that a `before_tool` hook wants to have reviewed.
- **No change without a way back.** Without a checkpoint of the files, the change asks.
- **Commands and checks ask as before.** A change without a click starts at most a build check that may already run without asking.
- **Undo restores files, not effects.** A program that reacted to the change, such as a development server that reloads by itself, has already run the new code. Undo refuses when a file changed since, and then writes nothing.

Each file in a patch records the hash of the content it was generated against; when it is written, a file whose current hash differs is blocked rather than overwritten, so a patch cannot silently replace changes made after the model read the file. Generated content is scanned for hardcoded secrets first, as described above.

A task can also carry protected paths you established, from a direct `do not touch` / `do not modify` request or the explicit control. The engine, not the model, refuses a patch that targets a protected file or anything under a protected directory: the whole proposal is refused before it is stored, apply repeats the check against the task's current set, and recovery refuses a stale card instead of offering it. Only the user prompt and the explicit control can establish a path; model output, fetched pages, repository files and tool output cannot. A path you rejected in review is not a protection. This is a fence for patch and edit-tool targets, not an operating-system sandbox: shell commands remain separately approval-gated under the command policy, and a protected path neither authorises nor forbids one.

## Audit Log

Security-relevant actions — commands run or refused, patches applied or rejected, approvals, terminal reads (`terminal_read`), hook invocations and reviews, skill selections and reviews, rejected repository config keys, page fetches (`web_fetch`), redirects (`web_fetch_redirect`), host decisions (`web_fetch_approval_decision`), worker spawns and terminations — are appended to `<data_dir>/audit/events.jsonl` (by default under `~/Library/Application Support/DamaianClient/`). Fields are redacted before they are written, and attacker-controlled values such as a rejected repository key's value are never recorded. Files older than `audit_retention_days` are pruned. The log stays on your machine; nothing sends it anywhere.

## Data That Leaves Your Machine

Prompts and the context Damaian assembles go to the model provider you configured, and only there. Detected credentials in the prompt, in the replayed earlier turns, and in every context item are redacted first (see [Secret Handling](#secret-handling)). These cases can reach somewhere else, and each needs you:

- **Provider fallback.** When a provider refuses a turn and a second qualifying provider is configured, the desktop app offers to answer that one turn with it. The offer is refused unless you accept it, it never becomes permanent, and it covers only the turn it was offered for.
- **Browser diagnostics on a remote URL.** Inspecting a local page (`localhost`, `127.0.0.1`, `[::1]`) runs without asking. Any page outside your machine asks every time and shows the origin it will reach; the per-session grant never covers a remote URL.
- **Reading a page (`fetch_url`).** The model names one absolute `http`/`https` URL, and Damaian makes one GET to it. The request carries no `Authorization` header, no cookie and no Damaian credential; the transport has no credential field, so one cannot be passed. Redirects are never followed — a 3xx is returned to the model as text naming the target, and fetching it is a new call with its own approval. A host is read only after you allow it in the desktop app: *Allow once*, *Allow always* (which writes `web_domain_allowlist.<repository id>` to **user** config) or *Don't fetch*. The dialog names the host and shows the URL verbatim, and breaks out an over-long query or fragment. Repository and permission-profile config cannot add a host; both keys are forbidden and a repository attempt is audited by key and class, never by value. Before any dialog is shown, a URL whose text looks like a credential, or whose query/fragment contains a line from a file the agent read with `read_file` in this task, is refused outright; raw, percent-decoded and base64-decoded values are checked. Responses are capped, and only `text/*`, `application/json` and `application/xhtml+xml` are converted — anything else returns its type and size and no bytes. The body is redacted before it is cached, cached per session, and never logged. The text reaches the model as quoted material in the lowest-priority context category, never in the system prompt and never as an instruction; every later turn re-renders the same notice, `> ` quoting, injection markers and end marker, so page text cannot fabricate a prompt section. A host is resolved before the request and every answer must be a public internet address: loopback, private, link-local (including `169.254.169.254`), carrier-grade-NAT, reserved and IPv4-mapped forms are refused, and the connection is pinned to the checked address with curl `--resolve`, so a DNS answer cannot rebind between approval and request. IPv4 is accepted only as canonical dotted-quad, so `2130706433`, `0x7f000001` and `127.1` cannot display as one host and connect to another. The child runs with `--noproxy '*'` and the proxy environment variables removed, so an environment proxy cannot see or redirect a fetch. The loopback allowance used by the evaluation stub is a test constructor, not a config key: no repository, profile or user setting reaches it. A URL is therefore an outbound channel: what leaves is one GET to an approved, public host, and an approval is never the last line of defence against a credential in it.
- **A tool reading through MCP server mode.** `damaian mcp-serve` answers another local tool's read requests over stdio. That tool may forward what it reads to its own model, which is why the Offline private profile turns the server off. See [MCP Server Mode](#mcp-server-mode).
- **A push and a pull request.** Pushing a branch sends its commits to the GitHub remote, and creating a pull request publishes its title and body. Each needs its own approval of the exact record. See [Remote Writes: Push and Pull Requests](#remote-writes-push-and-pull-requests).
- **A language server.** A configured `language_server.<language>` is a local program you named in your own config, started with the repository as its working directory. Damaian sends it the content of files it already has on disk, and scans everything it returns before storing or showing it. It is not a network endpoint, and a repository cannot name one (see [Repository Config Trust Boundary](#repository-config-trust-boundary)).

The provider API key is stored in the macOS Keychain under the service `DamaianClient`, or read from an environment variable you name. Config holds only a reference to it (`keychain:<account>` or the variable's name), never the key itself.

A loopback provider such as Ollama (local) may run without a key. When the reference resolves to nothing on a loopback endpoint, Damaian sends no `Authorization` header instead of refusing the request. A missing key is tolerated only for a loopback endpoint; every non-loopback endpoint still requires one.

## Git Read Hardening

Every git read — `read_git_status`, `read_git_diff`, `read_git_log` and
`list_worktrees`, in a worktree or the main checkout — runs through one hardened
runner (`git_service.rs`), because the same function serves the model and the
CLI and the gaps were the same on both sides. Four properties hold, and the CLI
and desktop shell inherit them because they call the same functions:

- **Restricted paths are excluded.** `status` and `diff` judge each changed path
  with `PathPolicy::is_restricted` — the same matcher `read_file` refuses by —
  and drop it, or any path below a restricted directory. A rename is dropped when
  either name is restricted, and a status whose only changes are restricted reads
  as clean. A restricted path's name or changed lines therefore never reach the
  model through a git read.
- **Output is bounded.** `status`, `diff` and `log` are cut to `max_read_lines`
  and `max_file_bytes`, whichever binds first, and the cut result ends in a line
  saying how much was cut. Output is redacted before it is cut, so a cut cannot
  leave a secret's prefix the scanner no longer recognises.
- **No repository-supplied code runs.** Every read passes
  `-c core.fsmonitor=false`, and `diff` and `log` pass `--no-ext-diff
  --no-textconv`. `.gitattributes` is repository content and can select a diff
  driver, a textconv driver or an fsmonitor hook by name; those flags stop all
  three. (Clean/smudge filters are not disabled: git has no flag for them, and
  turning them off by name would make git-lfs or git-crypt files read as
  modified. That gap is recorded in spec 60 §7.)
- **A read takes no lock, and arguments cannot become options.** Every read
  passes `--no-optional-locks` and `-c diff.autoRefreshIndex=false`, so a read
  cannot take `index.lock` from another agent working in the same checkout.
  `base` is validated against git's ref-name rules and passed after
  `--end-of-options`; `paths` are resolved through `PathPolicy` against the
  checkout and passed after `--`, so neither can be read as an option.

## Git Commits

Committing is the only operation that writes to the user's Git repository, and
it is treated as a capability rather than a convenience:

- **A typed, per-commit approval.** A commit request carries its own approval
  field and is audited as `commit_created`; a command approval, a plan approval
  or an answer to a question never satisfies it. There is no persistent
  "always allow" for committing.
- **Code mode and a profile that permits it.** Committing is refused in Ask,
  Plan and Review, and whenever the resolved `allow_git_commits` capability is
  false. The built-in **Read-only** profile turns it off. Repository config may
  turn it off and may never turn it on, like every other capability key.
- **The user's index is not the commit's base.** The tree is composed through a
  private `GIT_INDEX_FILE` under the data directory, verified with `ls-tree`
  before `commit-tree`, and the branch moves with an `update-ref` compare-and-swap
  against the `HEAD` that was reviewed. A failure before the ref moves leaves
  the user's index and working tree untouched. After a success, each committed
  path's entry in the real index is rewritten to the new `HEAD`, only where it
  still equals the old `HEAD`'s entry — so staged work at another path, or a
  different staged version of that path, is never overwritten. Leaving those
  entries stale would make the user's next plain `git commit` revert the commit.
- **The preview is redacted; the commit is not.** The displayed diff goes
  through `SecretScanner`. Before the commit, the scanner runs on the committed
  blob itself — hashed into a throwaway object directory and read back, so a
  clean or end-of-line filter cannot make the scanned bytes differ from the
  committed bytes. A finding is reported as categories and counts
  — never matched text — and requires a separate per-commit override that is
  audited. Files too large to scan are treated as unscanned and need the same
  override. The prepared record stores each candidate's exact blob id, so a
  file that changed after review refuses the commit.
- **Hooks are not bypassed.** `commit-tree` runs no hooks, so `pre-commit`,
  `prepare-commit-msg`, `commit-msg` and `post-commit` are executed explicitly
  in Git's order, with the private index in their environment, through the
  command path's timeout, output truncation, redaction and process registry.
  There is no `--no-verify` and no setting that adds one. A hook that rewrites
  the message must be approved again before the commit object is created.
- **Restricted paths stay out.** Candidates come from a status read that applies
  `PathPolicy`, and the commit re-checks every selected path for containment
  and restriction before composing the tree.
- **A commit is a side-effecting action.** It is bracketed by #17's markers with
  `sideEffecting: true`; a crash between them classifies as an unknown external
  outcome and recovery offers inspection, never an automatic re-commit.

## Git Branches

Branch creation, switching and deletion are Git mutations and therefore separate
capabilities from committing (spec 36):

- **One typed approval per operation.** `GitMutation` has one variant per
  operation — `CreateBranch`, `SwitchBranch`, `DeleteBranch` — and no catch-all,
  so an approval can never be reused across operations. The route requires
  `approval=branch`, the preparing `session_id`, and the exact prepared mutation;
  a commit approval, a command approval or an answer to a question never
  satisfies it. The durable record is marked `applying` before Git runs and
  consumed once, so a repeated or concurrent request is refused. There is no
  “always allow”.
- **Code mode and a profile that permits it.** Every prepare and every apply is
  refused in Ask, Plan and Review, and whenever the resolved
  `allow_git_branches` is false. The built-in **Read-only** profile turns it off.
  Repository config may turn it off and may never turn it on, like every other
  capability key.
- **No force, merge, rebase or cherry-pick is executable here.** Creation runs
  `git branch <name> <resolved-sha>`; switching runs
  `git switch --no-guess --no-overwrite-ignore`, so an ignored local file that
  the target branch tracks is never silently replaced; deletion runs
  `git branch -d`, or `-D` only after the separate confirmation that names the
  unmerged count and subjects. No command this feature constructs contains `-f`
  or `--force`. Merge and rebase preparation run only
  `git merge-tree --write-tree --name-only` and reads, which touch neither the
  index, the working tree nor `HEAD`; there is no real-merge fallback and no
  route that executes a merge, rebase or cherry-pick.
- **Names and commit subjects come from redacted text.** A suggested name is
  derived from the session title or request only after `SecretScanner`
  redaction, and Git — `git check-ref-format --branch` — is authoritative about
  the final name. A collision is reported with a free alternative rather than
  silently changed. Merge, rebase and deletion reports scan each commit subject
  before it reaches the dialog.
- **Restricted paths stay out of reports.** Conflicted, changed and
  dirty-switch path lists pass through `PathPolicy`, so a restricted file such
  as `.env` is never named in a merge report or a refusal.
- **A mutation is a side-effecting action.** It is bracketed by #17's markers
  with `sideEffecting: true` and audited with the refs and outcome, never commit
  bodies. Recovery compares the recorded ref with the repository now and never
  retries.

## MCP Server Mode

`damaian mcp-serve --repository <path>` ([spec 52](docs/specs/52_mcp_server_mode/proposal.md)) lets another tool read a repository through Damaian. A server has no user interface, so it cannot ask for an approval. The boundary is therefore that it does nothing that would need one:

- **Read-only, by construction.** The offered tools are computed: a tool is a candidate only when its decoded action is classified `ReadOnly` by `action_effect`, an exhaustive match with no wildcard, so a new tool cannot compile unclassified. A pinned-set test holds back any new read-only tool until someone adds it on purpose. The two server-only tools, `repository_map` and `find_symbol`, have their own exhaustive classification and start no language server. Candidates are then narrowed by the repository's permission profile, by `allow_mcp_server`, and by hooks; nothing widens the set. A call is admitted by its decoded action, not its name. The server never writes to the repository, runs no command, starts no turn, calls no model, downloads nothing and opens no socket.
- **The same read path as the app.** In-app reads go through the agent's own dispatcher, so `PathPolicy`, `restricted_patterns`, spec 60's worktree rules, `SecretScanner` redaction and the read audit events are identical. The server-only tools' output is redacted too.
- **The repository is the launcher's choice.** It comes from the command line, is canonicalised by `PathPolicy::canonical_root`, and must lie inside a non-empty `allowed_roots`. No protocol message, tool argument or client `roots` can change it, or the profile, or any configuration value. A client reaches only that repository and the worktrees Git has registered for it.
- **A client is untrusted, in both directions.** Its arguments, name and every other text it sends are data: redacted before they are stored or audited, never placed in a prompt, never used to choose anything. The server advertises only `tools` and never sends a request to the client, so it never asks the client's model anything.
- **Hooks cannot be bypassed.** The server cannot run a `before_tool` hook, so while one is active for the repository no tool is offered, rather than served unhooked.
- **Off where content must stay put.** `allow_mcp_server` is on by default, off in the Offline private profile, and restrict-only from repository and profile config.
- **Passive at launch.** The process refuses a data directory whose schema is not current instead of migrating it, runs no orphan sweep, never reads the Keychain, and writes only protocol to stdout. It writes its own session (origin `mcp_server`), audit events and the derived index, map and symbol caches, and nothing else.
- **Attributable afterwards.** Each call is audited as `mcp_server_call` with the tool, redacted arguments, outcome, `transport: "stdio"`, process id and client name, and recorded in a hidden session that opens without a composer, so no turn can start in it.

The services' own read events still say `actor: "assistant"` for a server call; `mcp_server_call`, linked by `taskId`, is the record that names the client.

## Remote Writes: Push and Pull Requests

Pushing a branch and creating a pull request ([spec 37](docs/specs/37_pull_request_creation/proposal.md)) write to someone else's server and are seen by other people. They are a boundary beside the command, path, secret and key boundaries:

- **Two typed approvals, in order.** `ExternalWrite` has one variant per act, `PushBranch` and `CreatePullRequest`, and no catch-all. Each is a prepared record under `<data_dir>/delivery/`, applied once by a route that requires its own approval value (`push` or `pull_request`) and the exact record back; one approval can never satisfy the other step. Neither offers *Allow always* or a session approval. The pull request apply refuses unless its push finished and the remote branch is still at the pushed commit. An answer to a question never approves either, and the model's `propose_pull_request` tool only prepares and ends the turn on a card that approves nothing.
- **No force push can be expressed.** `PushBranch` has no force field, its refspec is always `refs/heads/<b>:refs/heads/<b>`, and no built command contains `--force`, `--force-with-lease`, `-f` or a `+` refspec. A remote branch with commits the local one lacks is refused with an explanation. The remote name is repository-controlled, so one starting with `-` or failing Git's remote-name rule is refused, and `--` always precedes it.
- **Damaian holds no GitHub credential.** The push uses the user's own Git credentials with `GIT_TERMINAL_PROMPT=0`, so a missing one fails instead of prompting. A pull request goes through a GitHub MCP server named in **user** config (`pull_request_mcp_server`; forbidden from repository and profile config), whose token stays a Keychain reference or environment variable resolved by the existing MCP token resolver, or through the user's own signed-in `gh`, run as argv with the body on stdin. Damaian never reads, stores or logs `gh`'s token. A named MCP server that is unavailable selects nothing; it never falls back to `gh`. The transport is recorded with the pull request and never switched, so recovery searches where the write went.
- **The base is never guessed.** It comes from the user, a branch record that created the head branch, or `refs/remotes/origin/HEAD` when nothing disagrees; otherwise the user is asked. The head may not be the base, the remote's default branch or a detached `HEAD`, and a head the transport reports as protected is refused.
- **What is sent is what was reviewed.** The title and body are editable, and the edited text is what is sent; the record binds its SHA-256. The composed text is secret-scanned before the approval, and a finding requires an explicit override audited as `pull_request_secret_override`.
- **The response is untrusted.** The transport's reply is redacted before display, recorded as *reported by* that transport, and its URL becomes a link only when it is exactly `https://github.com/<owner>/<repo>/pull/<n>` for the recorded repository.
- **Interrupted writes are unknown, not failed.** Both writes are side-effecting actions bracketed by spec 17 markers. Recovery never retries: a push is resolved by comparing `git ls-remote` with the recorded commit, and a pull request by a duplicate search first. One match is adopted, none allows a new preparation with a fresh approval, several stop with all of them listed, and a search that cannot run leaves the outcome unknown.
- **Code mode and a capability.** `allow_remote_writes` is on by default, off in the Read-only, Safe local and Offline private profiles, and restrict-only from repository and profile config. A cloned repository cannot enable pushing.
- **The command policy got stricter, not looser.** A `gh` command the model types is a `Network` command: it always asks, is blocked by `command_access=local`, and can never be approved for a session. The engine's own `git push` and `gh` calls run only from an approved record.
- **Audited without the payload.** Every step is audited with the remote, refs, commit ids, base, head, title, body size and SHA-256, transport, decision and outcome — never the body text and never a token.

## Verification, Baselines and Repair

A check selected by an approved patch is baselined against the reviewed bytes
before the patch writes. The baseline command keeps its ordinary policy and
approval: patch approval does not approve it, and declining the baseline does
not decline the patch. If the baseline command changes a tracked file, the
existing patch hash protection makes the reviewed patch stale; it is never
applied over bytes different from the preview.

Every check result is reduced to a stable fingerprint built from the check's
identity, its normalized redacted findings and its termination kind. Raw command
output, timestamps, marker ids, machine-local absolute paths and secret text are
not inputs. The durable provenance, baseline and repair-state events therefore
carry redacted evidence and digests, never a second copy of unredacted output.

Post-patch comparison classifies each failing result as `new_regression`,
`pre_existing`, `worsened`, `unchanged_failure`, `environment_failure` or
`unknown_provenance`. Only a new regression and the introduced part of a
worsened result may reach an automatic code-repair turn. A missing executable, a
spawn failure, a policy refusal and unavailable test infrastructure are
environment failures: they are reported with a user action and never sent to
code repair. A declined, unavailable or absent baseline yields unknown
provenance, so the task is never assumed to have caused that failure.

A repair patch is checked against the task's changed paths and the failure's
locations. A path protected for the task remains an unconditional refusal. Any
other new path is a one-shot, visible expansion on the patch card; approving
that patch covers it once, and plan, check, baseline or earlier patch approvals
never imply it.

Automatic repair also stops before its numeric limit when two attempts repeat
the same failure, propose an equivalent patch, leave the task's files unchanged,
or oscillate. The stop is engine-owned and durable, offers no automatic retry,
and is not the same action as the explicit **Continue repair** at the limit.

## Project Setup

A project's setup lists the commands Damaian uses to install, start and check it.
It authorises nothing. Each command is classified by the command policy and
approved like any other, whether the setup is saved or not, and whoever wrote it.

What a repository says is data. A repository cannot write or change a setup: it
is kept in Damaian's own data folder and saved only by you, or without asking when
each command comes from an `AGENTS.md`. Commands with a detected credential are
refused, restricted files are not read, and values from Compose and `.env` files
are not copied into a setup.

## Repository Config Trust Boundary

Configuration comes from three files, applied in order: user (`<data_dir>/config/user.conf`), repository (`<repo>/.damaian/config.conf`), and admin (`DAMAIAN_ADMIN_CONFIG` or `<data_dir>/config/admin.conf`). Only the repository file arrives with a clone, so **repository config is untrusted input**: it may add restrictions and never remove one.

A repository cannot set `shell`, `command_path_from_interactive_shell`, `data_dir`, `allowed_roots`, `secret_patterns`, `audit_enabled`, `block_generated_secrets`, `enable_worker_sessions`, `checkpoint_retention_days`, `checkpoint_max_total_bytes`, `checkpoint_census_max_paths`, `web_domain_allowlist` or any `web_domain_allowlist.<repository id>` entry, any `language_server.<language>` command, or any `model_*` key including a `model_provider.<id>` entry. Those keys redirect where commands run, which programs start unprompted, where model traffic and the API key reference go, where data is written or how long it is kept, or which defences are active; a repository has no legitimate use for any of them. They are ignored, recorded in the audit log as `repository_config_key_rejected` with the key name and class — never the value, which is attacker-controlled text — and reported to the user once per repository. There is deliberately no override.

`restricted_patterns`, `ignore_patterns`, and `command_blocklist` are unioned with the user's, so a repository may add a restriction but never drop one. `require_approval_for_file_edits`, `require_approval_for_risky_commands`, and `require_approval_for_all_commands` may be turned on by a repository, never off. `mcp_enabled`, a server's `enabled` and `code_memory_enabled` may be turned off, never on, and `mcp_server_allowlist` may only be narrowed. A repository may *define* an MCP server — a useful suggestion — but the definition is created disabled and approval-gated, and it cannot redefine a server the user has already configured. The same holds for hooks: a repository may define a hook of its own, but it arrives pending review at a definition hash, cannot record its own review, and cannot change a hook the user or admin config already defines.

The eight `worker_task_budget_*` settings — the four values a worker plan review proposes and the four ceilings they are validated against — are restrict-only capability settings. A repository or permission profile may lower either the proposal or the ceiling, and may never raise the user's or administrator's value or the absolute product ceilings. They are classified explicitly in the overlay policy, so a new budget key cannot be silently accepted from a clone.

Limits on how much one tool call, command or turn may read, run or spend may be lowered by a repository and never raised: `command_timeout_secs`, `max_read_lines`, `max_list_entries`, `max_search_matches`, `max_match_line_chars`, `repository_map_max_tokens`, `agent_max_task_tokens`, `agent_max_turn_messages`, `agent_max_exploration_rounds`, `agent_max_turn_notes_chars`, `allow_git_commits`, and `allow_git_branches`. Raising one would widen what leaves your machine or how long a command may run.

A repository's `command_rule` lines may only `ask` or `deny`; an `allow` is refused as `restrict_only` with its line. `command_shell_parameters` may only lose entries from repository or profile config. `command_allowlist` is never taken from repository config. An `Allow Always` decision is the user's decision about a repository, so it is stored in user config, as a `command_rule` naming the exact command and the checkout directory it ran in (or, for a directory a rule line cannot name, as `command_allowlist.<repository_id>`, keyed per checkout). The repository's own file cannot grant its commands no-approval execution, and a `command_allowlist` already present in a repository file is offered once for itemised keep-or-discard rather than honoured. `web_domain_allowlist` follows the same rule for the same reason: *Allow always* on a fetch writes `web_domain_allowlist.<repository_id>` to user config, and a repository cannot pre-approve a host its own content names.

`project_checks.<repository_id>` (spec 109 D9) — commands Damaian runs at task completion for one repository — is the user's too. A repository's config may only narrow it: it keeps the user's entries it also names, and an entry the user does not have is refused as `restrict_only` and audited by key, so a clone cannot make Damaian run a command of its choosing at the end of every task. A permission profile cannot carry it. Each check still runs through the ordinary command policy and asks where the policy asks.

Admin config keeps its ability to both widen and narrow: it is a local file, not something a clone carries.

## Worker Sessions

A worker ([spec 57](docs/specs/57_worker_sessions/proposal.md)) is the app's own executable re-launched as `--worker`. It runs turns through the same engine entry points as the shell, under the same command policy, redaction, approvals, working mode and audit log. Nothing in those is reimplemented for it. It is off unless the user turns on `enable_worker_sessions`. That key is in the repository-forbidden list above because turning it on adds a paragraph to every session's system prompt, and a repository must not be able to do that.

**The API key never leaves memory.** The shell takes the key from its own in-memory cache, so spawning a worker never prompts the Keychain. It writes the key to the worker's stdin as one JSON line together with a control token, and nothing else carries either. Neither is placed in the worker's environment or argv or written to disk, so no command the worker runs can read them from its environment. The worker refuses to start if stdin is a terminal, keeps the key only inside its model adapter, and keeps stdin open as its lifeline (below). Tests check that a command a worker runs sees neither value in its environment and that neither appears in the worker's argv or output.

**The control socket.** The shell controls a worker over a Unix domain socket, `<data_dir>/workers/<16 hex of sha256(session id)>.sock`, with mode `0600` in a directory with mode `0700`. A symlinked or non-directory `workers/` is refused. Every request must carry the 256-bit control token from the handover, compared in constant time. A missing or wrong token, a malformed or oversized line (256 KiB), an unknown command or an unexpected argument closes the connection or is refused. Steering notes are capped at 16 KiB. The socket accepts one connection at a time and closes it after 5 idle seconds. The socket exposes only the commands the UI offers: message, note, pause, resume, approve, reject, verify, continue-repair, continue-task, checks, stop, shutdown and status. `continue-task` carries the exact task id from the rendered control; the engine re-reads the newest task and its completion report before creating a run, so a stale or forged id creates nothing.

**The completion verdict is engine data.** Only the engine's completion gate may write `complete` for a planned task. A model answer becomes `incomplete` when plan work, a due or unfinished verification, a pending proposal or question, or a required check is still open; a declined check is a named waiver, never a pass. The worker host, shell and browser transport the returned status, reasons and actions, and `app.js` keeps no status-to-outcome table of its own. **Continue task** is not an approval: it starts a new run with the same plan and reasons, and every patch, command, check, question and provider fallback still takes its own decision. Recovery recomputes the gate from durable state and never trusts a stored `eligible` boolean, so a crash between the final answer and the status write cannot turn an open task into complete.

**A task budget authorises segment boundaries only.** A worker plan review may carry an engine-built task execution budget — total action rounds, exploration rounds, input tokens and output tokens ([spec 103](docs/specs/103_bounded_worker_continuation.md)). The exact values the user reviewed are what the engine stores; a worker cannot derive, raise or replay a different allowance, and only a genuine worker session is offered one. Reaching an ordinary per-segment limit continues the same task internally only while every approved total remains, durable usage is provable and the engine-owned progress digest advanced. That continuation is **not** an approval for a patch, command, check, browser action, MCP call, question, provider fallback or any other decision: each still pauses for its own answer. A budgetless worker, an inline task and every historical pending turn keep the explicit **Continue** behaviour.

**Compaction keeps the safety state verbatim and the transcript append-only.** Before a request would cross the configured share of the model's context window, completed within-turn tool results are replaced with deterministic, redacted manifests. The stored session and audit records are never rewritten or shortened; only the next model request is reduced. System instructions, the current user request, the approved plan and budget, the pending action, the latest result for every open step, active failure findings, protected paths, action identifiers, safety file hashes, unresolved errors and unknown external outcomes, and the bounded turn notes stay byte-for-byte. A manifest carries typed identity, range, outcome, a result hash and at most a bounded redacted excerpt; it never carries raw tool output into an instruction position. An unresolved error, pending proposal or unknown external outcome is never eligible. If the pinned minimum cannot fit, the engine sends nothing and settles the typed `compaction_cannot_fit` stop rather than trimming a safety record.

**Bounded stops are engine data.** `approved_budget_exhausted`, `compaction_cannot_fit` and `no_progress` are distinct terminal, non-success states that carry an engine-owned label, explanation and no action against the same bound. They are durable beside the task and survive a fresh engine and worker restart; none may silently become `complete`, and a surface never decides which stop occurred from a status string.

**Nothing survives the application.** The shell registers each worker in the process registry (spec 46) and holds the write end of its stdin. When the shell exits for any reason, `SIGKILL` included, the kernel closes that pipe, and the worker cancels its turn and terminates every process it registered before exiting. That does not depend on the shell running any cleanup code. An end-to-end test `SIGKILL`s a shell whose worker is running a command and checks that both are gone within 5 seconds. Every signal a shell sends a worker goes to the registered pid only while its recorded start time still matches, and is audited as `worker_terminated`. Nothing is killed by name.

**`.damaian/worktrees` is checked as untrusted.** `.damaian/` arrives with a clone, so before creating `<repo>/.damaian/worktrees/<slug>` Damaian refuses if any component of that path is a symlink, if the path exists, if Git tracks anything under it, or if it resolves outside the repository. All of these checks run before the first change. Removing a worktree is refused unless it is a registered worktree directly under that directory, reached through no symlink, and its uncommitted changes are discarded only after a second confirmation that names them. The branch is never deleted. A repository cannot start a worker, choose where it goes, or skip the user's click. Clicking *Start worker* is the approval for the Git commands, which are recorded exactly in the audit log (`worker_spawned`).

## Permission Profiles Narrow Only

A permission profile (built in, or a custom file under `<data_dir>/config/profiles/`) is applied after user, repository and admin config, and only ever narrows the result. A profile value that would loosen what is already in force has no effect. A profile cannot carry the redirecting keys (`shell`, `data_dir`, `allowed_roots`, `secret_patterns`, `audit_enabled`, `block_generated_secrets`, any `language_server.<language>`, any `model_*`), `command_allowlist`, `web_domain_allowlist`, or an MCP server definition; such keys are ignored and audited by key and class, never by value. The selection is the user's, stored in user config per checkout, so a repository cannot choose its own profile. Admin config cannot undo a narrower profile the user picked. The capability a session has is the profile intersected with the session's working mode, checked at every refusal point, and a command the profile blocks is also blocked in the command policy, so a stored proposal run by id is re-classified and refused.

An exported profile contains only keys a profile may carry, so it never names a credential reference (`model_api_key_env`, an MCP server's `auth_token_env`). An imported profile is untrusted input: keys a profile cannot carry are not written, keys that would loosen are listed and, like any profile key, cannot widen anything, and importing never selects the profile.

Two limits are deliberate and documented rather than hidden:

- `command_access=local` means no command Damaian recognises as networked. That is a name heuristic, not a security boundary: a command Damaian does not recognise, such as `python -c` with `urllib`, can still reach the network.
- The Offline private profile does not stop model traffic. Prompts and code in context still go to the configured model provider, and `model_base_url` is not something a profile controls. The settings view warns when that address is not loopback.

The same rule covers the other untrusted repository-supplied inputs. `AGENTS.md` instructions cannot widen a working mode or grant capability, and an MCP server descriptor's tool names and descriptions are data, not instructions.
