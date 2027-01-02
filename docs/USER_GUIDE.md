# Damaian User Guide

Damaian is a local-first AI coding assistant for macOS. It indexes a local Git repository, prepares focused context for coding questions, previews generated edits as diffs, and records local audit data.

This build is a developer preview. Release builds are Developer ID signed and notarized, and update themselves from GitHub Releases. The feature set is still moving, and configuration and stored data may change shape between releases.

## Quick start

1. Install Damaian and open `Damaian.app`. See [macOS Installation](MACOS_INSTALLATION.md#install).
2. Open Settings with `⌘,`. It opens on **Providers**.
3. Under **Popular providers**, select **+ Connect** beside your provider, or select **New** beside **Configured providers** for any other OpenAI-compatible endpoint. Check **Base URL** and **Models** in **Provider details**.
4. Paste your key into **API Key**. While **API Key Reference** starts with `keychain:` (Damaian fills one in), the key is stored in macOS Keychain and only the reference is written to your config.
5. Leave **Native tool-calling** on (the default), then select **Save Provider**. Without it the assistant can answer questions but cannot propose file changes ([why](#native-tool-calling)).
6. Close Settings. In the model picker below the prompt, choose your provider under **Provider** ([Choosing the model and effort](#choosing-the-model-and-effort)).
7. Select **+** beside **Projects** and pick the Git repository you want to work on.
8. Ask a question in the prompt box and press `Enter`. To change code, ask for the change. Damaian writes it to your files, and you review everything at the end of the task, with **Undo** if you do not want it ([File Changes](#file-changes)).

## Contents

**Setup**

- [Quick start](#quick-start)
- [Updates](#updates)
- [Settings](#settings)
- [Model Providers and API Keys](#model-providers-and-api-keys)
- [Output and Context Limits](#output-and-context-limits)

**Daily use**

- [Working Folder](#working-folder)
- [Terminal](#terminal)
- [Chat](#chat)
- [File Changes](#file-changes)
- [Verification](#verification)
- [Commits](#commits)
- [Branches](#branches)
- [Pull Requests](#pull-requests)
- [Rewind](#rewind)
- [The Plan Panel](#the-plan-panel)
- [Memory](#memory)
- [Search and Export](#search-and-export)
- [Symbol Search and Language Servers](#symbol-search-and-language-servers)
- [After a Crash](#after-a-crash)

**Control**

- [Working Modes](#working-modes)
- [Permission Profiles](#permission-profiles)
- [Command Approval](#command-approval)
- [Repository Roots](#repository-roots)

**Advanced**

- [Worker Sessions](#worker-sessions)
- [MCP Servers](#mcp-servers)
- [MCP Server Mode](#mcp-server-mode)
- [Hooks](#hooks)
- [Skills](#skills)
- [Browser Diagnostics](#browser-diagnostics)
- [Findings](#findings)
- [Provider Limits and Retries](#provider-limits-and-retries)
- [Capping What One Turn May Spend](#capping-what-one-turn-may-spend)
- [What a Turn Cost](#what-a-turn-cost)

**Reference**

- [Configuration reference](CONFIGURATION.md): every config key
- [Local Data](#local-data)
- [The Command-Line Tool](#the-command-line-tool)
- [Safety Model](#safety-model)
- [Troubleshooting](#troubleshooting)

## Updates

Damaian checks for updates when the desktop app starts, and on demand from **Damaian › Check for Updates...** or **Settings › General › Check for updates**. If a newer GitHub Release is available, a button appears at the bottom of the sidebar, **Update &lt;version&gt;**. The footer is hidden when Damaian is up to date, and a check that finds nothing says so in a message instead. Select it and confirm **Install** to download and install the signed update, then quit and reopen Damaian to finish. Until you do, the footer reads *Restart Damaian to finish the update*.

The first installed version must already include the updater. If you installed an older developer-preview DMG before automatic updates were added, download and install one newer DMG manually once.

## Settings

Open Settings with `⌘,` or **Damaian › Settings...**; Escape or **×** closes it. It opens on **Providers**, and its other pages are **General**, **Shortcuts**, **Checkpoints**, **MCP Servers**, **Hooks**, **Skills** and **Models**. Your user configuration is under **General › User configuration**: edit it and select **Save**, or select **Load** to re-read the file from disk.

These are your user-scope settings, and they are kept in one file:

```text
~/Library/Application Support/DamaianClient/config/user.conf
```

Editing that file by hand does the same thing as editing it in Settings, which is how you configure Damaian for the [command-line tool](#the-command-line-tool), which has no Settings window. Note the `config/` directory in the middle of that path, and the `.conf` name: a file dropped next to it as `config.conf` is not user config and is read by nothing.

Configuration uses one `key=value` entry per line. Edit values directly and select **Save**. Delete a line and save to remove that user-level override.

`model_api_key_env` is a reference field. The app rejects raw API keys in this field; use the **Model API Key** controls to store the secret in Keychain (see [Model Providers and API Keys](#model-providers-and-api-keys)).

Every key, with its default, the values it accepts and what a repository may do with it, is listed in the [Configuration reference](CONFIGURATION.md). Common keys:

| Key | Default | What it does | Can a repository change it? |
|---|---|---|---|
| `restricted_patterns` | `.env` files, `*.pem`, `*.key`, SSH private keys, `secrets/` and `credentials/` directories, and similar | Files Damaian never reads or sends, separated by `\|` | Adds to yours; cannot remove any |
| `ignore_patterns` | Built-in list | Files Damaian does not index | Adds to yours; cannot remove any |
| `audit_enabled` | `true` | Turns the local audit log on or off | No |
| `model_provider` | `openai` | The provider used when the model picker has no choice of its own | No |
| `model_name` | `gpt-4.1` | Model identifier | No |
| `model_base_url` | `https://api.openai.com` | OpenAI-compatible API base URL | No |
| `model_api_key_env` | `OPENAI_API_KEY` | API key reference: `keychain:model-api-key` for the desktop Keychain flow, or an environment variable name for [CLI and development](#environment-variables-cli-and-development-only) | No |
| `model_reasoning_level` | `default` | Reasoning effort: `default`, `none`, `minimal`, `low`, `medium`, `high` or `max`. A level the provider does not accept is not sent ([Choosing the model and effort](#choosing-the-model-and-effort)) | No |
| `model_provider.<id>.supports_native_tools` | on | Use the provider's native tool-calling API ([Native tool-calling](#native-tool-calling)) | No |
| `model_provider.<id>.max_output_tokens` | Per model | Largest reply the model may generate, in tokens ([Output and Context Limits](#output-and-context-limits)) | No |
| `model_provider.<id>.context_token_budget` | Per model | How much repository content is packed into each request, in tokens (**Context per turn**); never more than the window | No |
| `model_provider.<id>.context_window` | Per model | How many input tokens the model accepts at all (**Model context window**); the context meter measures against it | No |
| `enable_semantic_search` | `false` | Embedding-based retrieval ([Semantic search](#semantic-search)) | Yes |
| `enable_worker_sessions` | `false` | [Worker Sessions](#worker-sessions) | No |
| `command_path_from_interactive_shell` | `true` | Commands find programs on the `PATH` your Terminal has, including what `~/.zshrc` adds ([Which programs a command finds](#which-programs-a-command-finds)) | No |
| `agent_max_tool_rounds` | `16` (at most 16) | Action rounds before a turn pauses ([While a turn runs](#while-a-turn-runs-and-how-it-ended)) | Yes |
| `agent_max_exploration_rounds` | `24` | Read-only rounds before reads start counting as action rounds ([While a turn runs](#while-a-turn-runs-and-how-it-ended)) | Lower only |
| `worker_preplan_exploration_rounds` | `72` | Read-only rounds a worker may spend before it must propose a plan ([Worker Sessions](#worker-sessions)) | Lower only |
| `agent_max_turn_notes_chars` | `8000` | Characters of notes the assistant may keep per turn ([Notes](#notes-kept-during-and-between-turns)) | Lower only |
| `agent_max_task_tokens` | none | Token cap per turn ([Capping What One Turn May Spend](#capping-what-one-turn-may-spend)) | Lower only |
| `command_timeout_secs` | `600` | Deadline for a command Damaian runs | Lower only |
| `require_approval_for_file_edits` | `false` | Review after each patch: every patch waits for your answer before a file changes ([File Changes](#file-changes)) | Turn on only |
| `require_approval_for_all_commands` | `false` | Ask before every command, read-only ones included | Turn on only |
| `checkpoint_retention_days` | `90` | How long [checkpoints](#rewind) are kept | No |
| `audit_retention_days` | `90` | How long audit records are kept | Yes |
| `repository_map_max_tokens` | `800` | Size of the [repository map](#the-map-the-assistant-sees) | Lower only |
| `code_memory_enabled` | `true` | Whether Damaian saves notes about how your code works and uses them later ([Notes about how your code works](#notes-about-how-your-code-works)) | Turn off only |
| `working_memory_enabled` | `true` | Whether Damaian saves what you decide, correct or explain and uses it later ([What you decide and how you work](#what-you-decide-and-how-you-work)) | Turn off only |
| `working_memory_all_projects_enabled` | `true` | Whether such a memory may apply to all projects | Turn off only |
| `memory_max_entries` | `5` | Most remembered entries recalled into one turn ([How memory reaches the model](#how-memory-reaches-the-model)) | Lower only |
| `memory_retention_days` | `0` (no expiry) | Days after which a remembered entry expires | No |
| `symbol_context_max_tokens` | `1600` | Size of the symbol hints added when a prompt names one ([Symbol Search and Language Servers](#symbol-search-and-language-servers)) | Lower only |
| `context_budget.<category>` | Per category | Share of the context budget one category may use ([Output and Context Limits](#output-and-context-limits)) | Lower only |
| `context_budget.safety_margin` | `0.1000` | Share of a measured provider window held back for estimate error | Raise only |
| `language_server.<language>` | none | Command for an optional language server ([Language servers](#language-servers)) | No |

Repository-scoped settings are not edited from Settings. Put repository defaults in `.damaian/config.conf` inside the selected repository. Repository settings are included in the [effective policy view](#reading-the-effective-policy-view).

Because that file arrives with a clone, a repository can only make Damaian *more* careful, never less:

- `shell`, `command_path_from_interactive_shell`, `data_dir`, `allowed_roots`, `secret_patterns`, `audit_enabled`, `block_generated_secrets`, `enable_worker_sessions`, `checkpoint_retention_days`, `checkpoint_max_total_bytes`, `checkpoint_census_max_paths`, `semantic_search_max_chunks`, `memory_retention_days`, every `language_server.<language>` key, and every `model_*` key are ignored in repository config. Damaian tells you once, per repository, when a repository tried to set one, and records it in the audit log.
- `restricted_patterns`, `ignore_patterns`, and `command_blocklist` are added to yours rather than replacing them.
- The `require_approval_for_*` flags can be turned on by a repository, not off. MCP, individual MCP servers, `code_memory_enabled`, `working_memory_enabled` and `working_memory_all_projects_enabled` can be turned off, not on.
- A repository's `command_rule` lines may `ask` or `deny`, never `allow`; an `allow` is refused and named by its line in **Settings → Commands**. `command_shell_parameters` can only be narrowed. See [Command rules](#command-rules).
- `command_allowlist` is never taken from repository config; *Allow Always* writes to your own config instead. See [Allow Always](#allow-always).
- Budgets and preferences — `max_file_bytes`, `max_command_output_bytes`, `audit_retention_days`, `enable_semantic_search`, `agent_max_tool_rounds`, and the root overrides `project_roots_added` and `project_roots_removed` ([Repository Roots](#repository-roots)) — apply as written.
- The caps on what one agent tool returns — `max_read_lines` (400), `max_list_entries` (200), `max_search_matches` (50), and `max_match_line_chars` (500) — and the repository map's `repository_map_max_tokens` (800) can be lowered by a repository but never raised. The same holds for `command_timeout_secs`, `agent_max_task_tokens`, `agent_max_turn_messages`, `agent_max_exploration_rounds`, `worker_preplan_exploration_rounds`, `agent_max_turn_notes_chars`, `memory_max_entries`, and every `worker_task_budget_*` setting. The first three bound how much one request may carry; `agent_max_exploration_rounds` bounds how many read-only rounds a turn may take; `worker_preplan_exploration_rounds` bounds a worker's pre-plan discovery; `agent_max_turn_notes_chars` bounds how much the assistant's notes add to every later request. Raising one would widen what leaves your machine or how long a turn may run. A repository that tries is told to you like any other rejected key.
- Each `context_budget.<category>` share can be lowered by a repository but never raised, and `context_budget.safety_margin` can be raised but never lowered. A share decides how much of the repository's own content is packed, so a clone may tighten it and may not widen it ([Output and Context Limits](#output-and-context-limits)).

### Semantic search

**Settings → General → Semantic search** turns it on or off (`enable_semantic_search`, off by default). Off, Damaian finds relevant files for a request, and answers the assistant's `search_codebase` tool, by keyword and term overlap. On, it also uses an embedding model for that search, which can find files that use different words for the same idea. Either way, common words such as "what", "the" or "is" are ignored, and test files rank at half their score unless your query mentions tests ("test", "tests", "testing", "spec"), so a question about how something works finds the code before the tests that exercise it. Rarer words count for more than common ones, words that appear close together count for more than words scattered across a file, and identifiers match by their parts, so "approval" finds `record_approval` and `ApprovalDecision`. A hit is the lines around the best match, not the whole file.

The first search in a repository after turning it on starts building that repository's vectors, 32 chunks at a time. A small repository is done within that search; a larger one carries on in the background, at roughly 75 chunks a second on an Apple silicon Mac (about a minute and a half for a repository of 400,000 lines), and search answers by keyword until it finishes. Building uses the processor heavily while it runs, but its memory stays a few hundred MB whatever the repository's size. **Largest repository to embed**, under the toggle (`semantic_search_max_chunks`, default 100,000 chunks of about 2,400 characters), caps how much it indexes: a repository with more chunks keeps using keyword search, so memory stays bounded at about 1.5 KB per chunk. Only your user (or admin) config sets the cap; a repository cannot raise it.

Turning it on downloads the embedding model on first use, into `models/all-MiniLM-L6-v2/` inside the [data directory](#local-data), so the first search afterwards is slower. It comes from huggingface.co or, if that fails, from a copy on Damaian's GitHub releases. Damaian checks every file against a fixed SHA-256 before using it, and again each time it loads the model, so a changed, damaged or partial file is downloaded again rather than used. If it seems to do nothing, see [Troubleshooting](TROUBLESHOOTING.md#semantic-search-does-nothing).

### Language servers

A language server is optional. Configured, it adds exact symbol locations to later searches, answers **Find references** exactly, and publishes diagnostics into [Findings](#findings). Unconfigured, symbols come from Damaian's source-text matching and every result is marked `likely`.

Add one line per language to your user config ([Settings](#settings)):

```text
language_server.rust=/absolute/path/to/rust-analyzer
language_server.typescript=/absolute/path/to/typescript-language-server --stdio
```

The key accepts the languages Damaian indexes: `rust`, `typescript`, `javascript`, `python`, `go`, `java`, `kotlin` and `php`. Any other language, or an empty command, is a configuration error naming the key. The value is a command line, split the way an MCP server's command is. An app opened from Finder or the Dock may not see your shell's `PATH`, so use an absolute path: a bare name that works in Terminal can fail in the app.

Damaian does not ship or install a language server. For each language you want:

1. Install a server for it.
2. Find its absolute path with `command -v <name>` in Terminal.
3. Add the line to your user config.
4. Check **Settings › General › Language servers** after a symbol search: it should show `ready` with a PID.

These are common choices. The paths assume Homebrew on Apple silicon (`/opt/homebrew/bin`); use whatever `command -v` prints on your Mac.

| Language | Install | User config line |
|---|---|---|
| Rust | `rustup component add rust-analyzer` | `language_server.rust=/Users/you/.cargo/bin/rust-analyzer` |
| TypeScript | `brew install typescript-language-server` | `language_server.typescript=/opt/homebrew/bin/typescript-language-server --stdio` |
| JavaScript | the TypeScript server above | `language_server.javascript=/opt/homebrew/bin/typescript-language-server --stdio` |
| Python | `brew install pyright` | `language_server.python=/opt/homebrew/bin/pyright-langserver --stdio` |
| Go | `brew install gopls` | `language_server.go=/opt/homebrew/bin/gopls` |
| PHP | `brew install phpactor` | `language_server.php=/opt/homebrew/bin/phpactor language-server` |
| Java | `brew install jdtls` | `language_server.java=/opt/homebrew/bin/jdtls` |
| Kotlin | `brew install kotlin-language-server` | `language_server.kotlin=/opt/homebrew/bin/kotlin-language-server` |

Configure only the languages you use. An unused entry costs nothing until a search needs it, but a configured server that is not installed shows as `unavailable`.

Two setups look installed but fail inside the app:

- **Rust through rustup.** `~/.cargo/bin/rust-analyzer` exists on most Rust machines, but it is only rustup's launcher until `rustup component add rust-analyzer` has run. Before that, `rust-analyzer --version` prints `Unknown binary 'rust-analyzer'`.
- **A server installed with npm under nvm or another Node version manager.** Its script starts with `#!/usr/bin/env node`, and an app opened from the Dock does not see the version manager's `node`, so the server cannot start even from an absolute path. Install it with Homebrew instead, or point the key at an absolute `node` with the server script after it, for example `language_server.typescript=/Users/you/.nvm/versions/node/v24.0.0/bin/node /Users/you/.nvm/versions/node/v24.0.0/bin/typescript-language-server --stdio`. That line breaks when you switch Node versions.

Some servers also need a runtime of their own; recent `jdtls` releases, for example, need Java 21 or newer. When a server shows `unavailable`, run its configured command in Terminal to see its own error ([Troubleshooting](TROUBLESHOOTING.md#symbol-search-shows-only-likely-results-or-a-language-server-will-not-start)).

**A repository cannot set this key.** It names a program Damaian starts, so it has the same power as `shell`. A `language_server.<language>` line in `.damaian/config.conf` is ignored and recorded in the audit log as a rejected repository key; your own value stands. A permission profile cannot carry it either.

**What is sent.** The server is a local program you named, started with the repository root as its working directory. Damaian sends it the content of files it indexes (`textDocument/didOpen`), the `documentSymbol`, `references`, `implementation` and `definition` requests, and the lifecycle messages. It sends no prompts, model traffic or credentials; the server reads the same repository from disk anyway. Everything coming back — symbol names, locations and diagnostic text — is secret-scanned before Damaian stores or shows it, and a restricted file is never sent to a server.

**Lifetime.** A server starts on the first lookup that needs it and stops after ten idle minutes. At quit, a server sees its input close, which most servers treat as a request to exit, and the next launch's sweep removes anything left; the standalone shell also shuts its servers down explicitly. A server that crashes is restarted once; if it crashes again it stays down until its entry expires or Damaian restarts. A server that fails to start, or never answers `initialize`, is unavailable, and Damaian carries on with the heuristic symbols. Each server's PID and start time are recorded, and a process whose start time no longer matches is never killed. Nothing is ever killed by name, so your editor's own `rust-analyzer` is safe.

**Settings › General › Language servers** lists every configured language: `idle` before it has started, `ready` with its PID while it runs, or `unavailable`/`crashed` with the reason. The same state is served at `GET /api/language-servers`.

The first symbol search for a repository starts the pass in the background, and the search itself answers from the index as it was, so it returns at once. Once the pass finishes, later searches show the server's exact definitions, and diagnostics it published while opening those files appear in [Findings](#findings) on the next refresh. See [Troubleshooting](TROUBLESHOOTING.md#symbol-search-shows-only-likely-results-or-a-language-server-will-not-start) if results stay `likely` or a server will not start.

## Model Providers and API Keys

Damaian uses OpenAI-compatible chat APIs. Configure providers under **Settings › Providers**, but do not paste the API key into the configuration file.

### Adding a provider

The **Providers** page lists your **Configured providers**, then **Popular providers** (OpenAI, DeepSeek, OpenRouter, OpenAI compatible, Ollama (local) and Ollama Cloud) that you have not configured yet. **+ Connect** on a popular provider, or **New**, fills the **Provider details** form below:

- **Name** and **ID** identify the provider. Built-in providers keep their ID.
- **Base URL** is the OpenAI-compatible API address.
- **API Key Reference** and **API Key**: when the reference starts with `keychain:`, a key pasted into **API Key** is stored in macOS Keychain under that account when you save. Only the reference is written to your config. A key cannot be saved against any other kind of reference.
- **Models** lists the model ids to offer, one per line.
- **Native tool-calling** ([below](#native-tool-calling)).
- **Max output tokens**, **Context per turn** and **Model context window** ([Output and Context Limits](#output-and-context-limits)).

Select **Save Provider** to write it to your user config, or **Remove** to delete it. **Settings › Models** lists each configured provider's models, with **Configure** to open it here. The first provider you save also becomes your default (`model_provider`) when your config does not name one yet. The default is what a project with no choice of its own starts on, what [worker sessions](#worker-sessions) and commit-message drafts use when no chat choice applies, and what **Reset to default** returns to. Saving another provider does not change it: pick that one in the composer's [model picker](#choosing-the-model-and-effort), or set `model_provider`. Removing the default provider makes the next configured provider the default and removes `model_name`.

**Ollama (local)** uses `http://localhost:11434` and needs the [Ollama app](https://ollama.com/download) installed and running on this Mac. It does not check API keys, so you do not need to store one: leave **API Key** blank and keep the filled-in Keychain reference. **Ollama Cloud** uses `https://ollama.com`; create a key under **Keys** in your [ollama.com account settings](https://ollama.com/settings/keys), then paste it into **API Key**.

### Testing what a model supports

Models differ in what they can do, and providers do not always say. To find out, open **Settings ›
Providers**, choose a provider, pick a model under **Test what a model supports** and select **Test
model**. Damaian then shows, for example, whether the model can call tools, stream its answer and
report its usage. Tick **Also test images** to include images.

- The test sends a few small requests, which your provider bills. The number is shown under the
  button. They contain nothing from your projects.
- It uses the form as it stands, also before you save it, and never saves the form.
- Damaian uses the result at once: it hides effort levels the model refuses, accepts or refuses
  images, and shows a warning above the prompt when the model could not call tools. It never turns
  native tool-calling on or off for you.

A result marked as stale comes from an older version of the test. It is used until you test again.

### The Model API Key panel

The **Model API Key** panel at the bottom of **Providers** stores the key named by `model_api_key_env`:

1. Enter a Keychain account name in **Keychain Account**, such as `model-api-key`.
2. Paste the API key into **API Key**.
3. Select **Save Key**.

Damaian stores the secret in macOS Keychain and writes only this reference to config:

```text
model_api_key_env=keychain:model-api-key
```

Damaian keeps a process-local in-memory copy after a successful Keychain save or read. You may be asked by macOS the first time the app accesses the key after launch, but repeated chat, edit, or command-assisted answers in the same app run should not require another password prompt.

Use **Remove Key** to delete the stored secret from Keychain. Saving a new key with the same account replaces the previous value.

If the [effective policy view](#reading-the-effective-policy-view) still shows a different `model_api_key_env` after saving the key, something else names the key. Either the active provider has its own `keychain:` reference (`model_provider.<id>.api_key_env`, set on the provider's page), which wins over this panel's line, or an admin config overrides the user setting. Save the key under the account the status names, or change that reference, before retrying chat.

### Native tool-calling

**Native tool-calling** is on by default for built-in and user-defined providers (or set `model_provider.<id>.supports_native_tools=false` to turn it off). With it the assistant can propose file changes, make plans, and use [MCP](#mcp-servers) and the other tools. Without it the assistant can answer questions but cannot do any of those. Turn it off only for a provider that does not implement the OpenAI tool-calling API reliably.

### Configuration examples

Every example below is user-scope configuration: enter it in Settings, or write it to [`config/user.conf`](#settings) directly. From a source checkout, the [command-line tool](#the-command-line-tool) writes that file for you and prints the path it used:

```sh
cargo run -p damaian-cli -- config-set user model_provider deepseek
```

Naming a built-in provider fills in most of the setup. `model_provider=deepseek`, `model_provider=openrouter`, or `model_provider=openai` sets the base URL, the default model, and the key variable for that provider; set the other keys only to override one of those. [Native tool-calling](#native-tool-calling) is on by default.

An explicit `model_base_url` or `model_name` line keeps winning after a provider switch, because those keys are applied after the provider's defaults. `model_api_key_env` keeps winning only over a built-in provider's environment-variable default: when the provider has its own `keychain:` reference, or is one you defined, that reference is used instead. `config-set user model_provider <id>` therefore prints a warning for each one that differs from the new provider's default, naming the exact command that replaces it. Your lines are left in place, so apply the commands it prints (or edit the file) to finish the switch.

Example DeepSeek configuration:

```text
model_provider=deepseek
model_name=deepseek-v4-flash
model_base_url=https://api.deepseek.com
model_api_key_env=keychain:model-api-key
```

The same pattern applies to OpenAI, OpenRouter, or any OpenAI-compatible provider. OpenRouter defaults to `https://openrouter.ai/api/v1` with `anthropic/claude-sonnet-5.5` and a starter list of tool-capable models from Anthropic, OpenAI, Google, DeepSeek, xAI, Moonshot, Z.ai and Qwen. Any other model OpenRouter serves can be added under **Models** (one id per line) or selected with `model_name`. Damaian sends OpenRouter no output ceiling by default, so each routed model uses its own; set `model_provider.openrouter.max_output_tokens` if you want one.

If an older configuration still names `deepseek-chat` or `deepseek-reasoner`, update it. Those were compatibility aliases that DeepSeek retired on 24 July 2026; the current models are `deepseek-v4-flash` and `deepseek-v4-pro`.

### Environment variables (CLI and development only)

Keychain is the way to give the desktop app a key. An app opened from Finder or the Dock does not see variables exported in your shell, so an environment-variable reference only works for the command-line tool and for a development build started from a shell.

In that mode, `model_api_key_env` is the name of an environment variable that contains the key. It is not the key itself:

```text
model_provider=deepseek
model_name=deepseek-v4-flash
model_base_url=https://api.deepseek.com
model_api_key_env=DEEPSEEK_API_KEY
```

Then set the variable in the shell that runs the command-line tool or the development build (see [DEVELOPMENT.md](DEVELOPMENT.md)):

```sh
export DEEPSEEK_API_KEY="your-deepseek-api-key"
```

To check that the settings were picked up before spending anything, print the merged configuration. This makes no model call:

```sh
cargo run -p damaian-cli -- config-show | grep '^model'
```

If `model_api_key_env` names a variable you did not choose, the configuration was not read at all and the built-in default is standing. That is a wrong path or a wrong filename, not a wrong key.

## Output and Context Limits

Three settings describe how many tokens each request may use. Max output tokens bounds what the model writes; Context per turn bounds what Damaian packs for it to read; Model context window is how much the model can take at all. All three live in Settings under **Providers**, in the **Provider details** panel, and apply per provider.

- **Max output tokens** caps the reply the model generates in a single response. Set too low, a large multi-file patch is cut off mid-way. Damaian detects this, tells the model its call was truncated, and asks it to retry with fewer files per patch, so the request recovers instead of failing silently.
- **Context per turn** (`context_token_budget`) caps how much repository content Damaian packs into each request before the assistant reads anything. The assistant reads more with its tools as it works, so this is a starting point, not a ceiling on what it can see. This content is re-sent and re-billed on every turn, so a higher value increases cost and latency on all requests, not just large ones. It is never larger than the window.
- **Model context window** (`context_window`) is how many input tokens the model accepts. It is not packed to: setting `1000000` here does not send a million tokens. The context meter measures each turn against it.

Do not put the model's window into **Context per turn**. A budget of `1000000` makes every turn pack whole large files until it is full, about 800,000 tokens per request on this repository, whatever the question.

Leave a field blank to use the built-in default for the selected model. A blank field shows that default as its placeholder, for the first model in the provider's **Models** list — `Default: 64,000`, or `Default: none sent, the provider decides` for an output ceiling Damaian does not send. When the listed models have different defaults, a note under the fields lists each one. The defaults are:

- `deepseek-v4-flash` and `deepseek-v4-pro`: 65536 output tokens, 64000 context per turn, a 1000000 window.
- `deepseek-chat` and `deepseek-reasoner` (retired aliases): 8192 output tokens, 64000 context per turn, no known window.
- Other DeepSeek models: 8192 output tokens, 64000 context budget.
- All other models: no output cap is sent, and the context budget is 64000. A model whose window is smaller than that needs **Context per turn** set below its window, because Damaian only knows the window of the DeepSeek V4 models.

The built-in context budgets are deliberately well below what these models technically accept. DeepSeek's V4 models allow up to 384000 output tokens and a 1M-token context window, but requesting the maximum on every turn is rarely worth the cost. Raise the values if your repository or your patches need more.

A value entered in the panel always wins over the built-in default. To give a V4 model its full output range:

```text
model_provider.deepseek.max_output_tokens=384000
```

Setting a value higher than the model actually allows causes the provider to reject the request outright, so prefer the built-in defaults unless you know the model's real limit.

### What goes into context

Every request is assembled the same way. The collected items are sent in one `Repository context:` block, followed by the conversation under `Recent conversation:` — a summary of older messages when one exists, then the most recent messages that fit the conversation window (each cut to 2,000 characters) — followed by your message under `User request:`. Your message appears once. Within the repository block each item is one section headed `--- <source>: <path> ---`; a fetched page has no path, so its header names the URL and fetch time instead. The source labels are listed in [Reading a turn's context manifest](TROUBLESHOOTING.md#reading-a-turns-context-manifest). Items are added in a fixed order: the files you named or added, the `AGENTS.md` files that apply to the collected paths, the root project rules, the repositories of [a folder that holds several](#a-folder-with-several-repositories), the repository map, symbol hints, hook context, a carried plan, keyword and semantic search hits, any page fetched in an earlier turn, and last any recalled memory. A search hit or a pinned range appends `:start-end` to the path; everything else is a whole file or a rendered block. A one-shot edit request sends the same items under its own `User edit request:` heading, which comes first because that request makes a single call.

Your message is secret-scanned before it is sent, and so is every earlier message replayed under `Recent conversation:`. Sessions store messages as you typed them, so this is what keeps a credential from an older turn out of a later request: a detected value is replaced by Damaian's redaction marker rather than sent in cleartext.

**Each category has a share of the budget.** `context_token_budget` is divided by category. The order below is the order the budget is shared, and the order content is dropped when it runs short:

| Category | Default share | What it holds |
|---|---|---|
| `required` | none | Your message. Never dropped and never truncated; it is subtracted before any category is allocated. |
| `instructions` | 10% | The `AGENTS.md` files for the collected paths, root first and each nested file after it, then the root project rules (`README.md`, `CONTRIBUTING.md`, `.editorconfig`, `package.json`, `pyproject.toml`, `Cargo.toml`, `go.mod`, `pom.xml`, `build.gradle`), then the list of repositories in [a folder that holds several](#a-folder-with-several-repositories). When this category runs short the most specific `AGENTS.md` survives; the openings in the list of repositories are cut first, then the root project rules are dropped, then broader instruction files. |
| `hook_context` | 5% | Text a [hook](#hooks) returned for this turn. |
| `pinned` | 15% | Files and line ranges you pinned for the session in the [context inspector](#inspecting-and-controlling-context). |
| `plan_state` | 5% | The plan a continued or resumed turn carries forward, as numbered steps with their status and detail. |
| `repository_map` | 5% | The [repository map](#the-map-the-assistant-sees) block, still capped by `repository_map_max_tokens`. |
| `symbols` | 10% | The symbol hints block, still capped by `symbol_context_max_tokens`. |
| `search_results` | 10% | What search found: exact keyword hits first, then semantic-similarity hits. Each hit is the lines it matched (about 2,400 characters), not the whole file, and hits in one file are merged. Semantic hits are dropped first when this category runs short. |
| `file_ranges` | 25% | Files you named in the prompt and files you added with **+** ([Chat](#chat)); explicit paths are ordered ahead of mentioned ones. |
| `findings` | 2% | Reserved for the [findings](#the-findings-list) repair flow. The assistant still receives only the findings you select for a repair request, so nothing fills this automatically today and its share is released. |
| `conversation_summary` | 5% | The summary shown in the inspector's **Summary** row. It travels inside `Recent conversation:` rather than as a context item, so this share is released. |
| `external_reference` | 5% | Pages read with `fetch_url`, shown in the turn **after** the fetch. It comes after every repository-content category, so a crowded context drops a fetched page before it drops repository content. |
| `memory` | 3% | The list of [what you decide](#what-you-decide-and-how-you-work), the list of [notes about your code](#notes-about-how-your-code-works), then entries recalled from [memory](#how-memory-reaches-the-model). It is the last category declared, so memory is the first thing dropped. |

A category that uses less than its share releases the remainder to the categories after it. In a repository with no hook context, no carried plan, no pinned context, no findings, no conversation summary, no fetched page and no recalled memory, the seven unused shares add up to 40% of the budget released to the categories that do have content. A category that wants more than its share is shortened within itself — an item too large for what is left is dropped and the smaller items after it are still tried, or the map or symbols block is re-rendered smaller — and it never takes from another category's share. Budget that is still unspent after every category has had its turn is then offered to the dropped items, in the same order as the table, so an `AGENTS.md` slightly over its share is included when the rest of the context left room for it. A category with its share set to `0` stays off.

Each share is its own key in your user config ([Settings](#settings)), written as a decimal fraction with at most four places:

```text
context_budget.instructions=0.1000
context_budget.hook_context=0.0500
context_budget.pinned=0.1500
context_budget.plan_state=0.0500
context_budget.repository_map=0.0500
context_budget.symbols=0.1000
context_budget.search_results=0.1000
context_budget.file_ranges=0.2500
context_budget.findings=0.0200
context_budget.conversation_summary=0.0500
context_budget.external_reference=0.0500
context_budget.memory=0.0300
context_budget.safety_margin=0.1000
```

The defaults sum to exactly `1.00`; a set that sums above `1.00` is a configuration error naming the key family rather than a silent scale-down. `damaian config-show` prints the resolved values. `context_budget.safety_margin` is reserved from a *measured* provider window and never from the declared budget; Damaian does not measure a window today, so the limit is `context_token_budget` used unchanged. See [Troubleshooting](TROUBLESHOOTING.md#reading-a-turns-context-manifest) for what a turn's manifest records.

A repository's `.damaian/config.conf` may lower a share and raise the margin, and never the other way: a share steers traffic toward or away from the repository's own content, and a clone may tighten a bound but not widen one. A raise there is refused and reported like any other rejected key. A permission profile has the same one-way limit.

### Inspecting and controlling context

The **Context** control in the conversation header shows how full the model's
window is for this turn, as a small meter and `N% used`. It counts the assembled
context, the conversation messages and the system prompt; tool definitions are
not counted. With no known window it falls back to `N% of budget`, the share of
the per-turn packing budget. Hover it for the token counts. The control is hidden
until a turn has context to show. Open it to see what Damaian is about to send,
or what an earlier turn sent:

- **An overview** of the whole request against the window: one bar segment and
  one row per part (each category in use, **Conversation**, **System prompt**)
  with its tokens and share of the window, then **Free space**, and a line
  naming the per-turn budget.

- **Every category**, with the tokens it used and how many items it holds.
  Expanding a category lists its items by path, and a line range where one
  exists. The **Required** row is marked **locked**: it is your own message and
  Damaian's required context, and nothing in this view can remove it.
- **The symbols row** also says how many of the shown symbols are heuristic, for
  example `12 symbols (4 heuristic)`. A language-server symbol is a fact; a
  heuristic one is Damaian's guess.
- **The Summary row**, when the conversation is compacted, with its token cost
  and how many messages it covers.
- **Excluded**, collapsed by default, with one row per omitted item and the
  reason: a restricted path, a secret-bearing file, a category or total budget
  exhausted, a range merged into a wider one, a truncated block, a file too
  large, a binary file, an item you removed, a path outside this session's
  selection, or a pinned file that no longer exists.
- **The limit and its source** — declared from `context_token_budget`, or
  observed from a measured provider window. Damaian does not measure a window
  today, so every limit reads **declared**.

Every path in the panel, including in **Excluded**, opens in Visual Studio Code.
That includes a restricted path: the panel refuses to *send* its content, but you
may still read your own file. The panel itself only ever shows paths, ranges and
counts — never file content, and never a secret.

**Pins.** A pin is a file or a line range Damaian includes on every later turn
of the session, in the **Pinned** category. Use the pin control on any item row,
or the path/range form at the bottom of the panel (a range looks like `40-120`).
Pins are stored in the session, so they survive a restart. **Clear pins** removes
them. A pin that later becomes restricted, or whose file is deleted, stays in the
pin list and appears in **Excluded** with the reason, so restoring the file
restores the pin without you re-pinning it. Pins made in the panel differ from
the paperclip composer chips: a chip is an attachment for the request you are typing
and is not carried into later turns.

**Path restriction.** Enter one path per line and choose **Apply paths** to make
only those files' content part of the assembled context in this session. An
entry names a file, or a directory with a trailing slash (`src/`), which selects
everything under it. The field shows the session's current restriction when the
panel opens. The restriction narrows; it never widens. `restricted_patterns` and
the path policy still apply on top, so selecting a restricted path does not
include it.

The restriction filters what is **assembled and sent**, and the assistant's
file-content tools. `read_file` and `list_directory` refuse a path outside your
selection with a plain tool result rather than reading it; `read_git_diff`
refuses a whole-repository request and any request naming an outside path; a
search with a literal path outside it is refused, and other searches apply the
restriction before their match cap, so outside hits cannot crowd out admitted
ones. The `AGENTS.md` hierarchy and your own message are still included:
repository instructions are policy rather than one of the content files you are
choosing between, and your message is required. The **symbols** row and the
**repository map** are not filtered either: the symbols row is a lookup from the
identifiers in your message, and the map is a rendering of the repository index
that lists paths across the whole repository, not file content. An empty list is
a restriction that admits no file content, not "no restriction": applying an
empty field is refused, and **Clear paths** removes the restriction. With an
empty restriction, `read_file`, `list_directory` and `read_git_diff` refuse every
path, and searches return no admitted match.

Some read paths are not filtered by the session restriction. An auto-approved
read-only shell command such as `ls -R <dir>` can still list paths outside the
selection (it remains bounded by `restricted_patterns` and the path policy), and
`read_git_status`, `read_git_log` and `list_worktrees` still return path names
across the repository. None of them returns file content outside the selection.

**Reviewing before sending.** By default a turn sends as soon as its context is
assembled; the panel shows the manifest while the turn runs. Turn on **Pause
before sending to review context** in **Settings › Conversation** to hold each
chat turn and each verification repair turn at that point instead. A one-shot
edit request, which only a provider without native tool-calling makes, is the
one path not held: it is a plain request with no pending-turn review to resume,
so it assembles and sends in one step even with the setting on.
The turn card then offers **Review context**, **Send** and **Decline**. While it is paused,
expanding a category gives each optional item a **×** to remove it from this
turn only; the removal appears under **Excluded** as **removed by you**, and the
token total falls. **Send** sends the amended context, and **Decline** sends
nothing at all. `Required` items have no **×** and the API refuses their removal
even if a client asks. The setting is yours alone: a repository or a permission
profile cannot turn it on or off.

**Past turns.** Each assistant message whose turn recorded a manifest has a
**Context · N tokens** link. It opens the same panel for that turn, read-only.
The link shows the manifest that was actually sent, including any item you
removed while the turn was paused.

### Long conversations and summaries

A long conversation cannot be sent whole on every turn. Damaian keeps a
**conversation window** of recent messages — 25% of the context budget by
default, so roughly 16,000 tokens on a 64,000-token budget — and represents
everything older with one **summary**. The window is measured in tokens rather
than messages, so a conversation of short messages keeps more turns in view than
one of long messages.

The summary has two halves, and only one is written by a model:

- **Read from your session, never guessed:** the original objective (quoted from
  your first message, not paraphrased), the files changed by patches,
  the plan steps and their status, the approval decisions you made, and the
  validation results Damaian observed.
- **Written by the model:** the constraints you stated, the decisions and their
  rationale, approaches that failed, and what is still uncertain.

That split is deliberate. "Which files did we change" and "which checks passed"
are exactly the facts a model reconstructs plausibly and the engine already knows
exactly, and a summary is re-sent on every later turn, so an error in it would
become a belief the assistant holds for the rest of the session.

**When it runs.** Compaction happens at a turn boundary — before a request is
assembled, never between tool calls. It runs automatically when the conversation
grows past the window, and you can always compact by hand.

- **Automatic compaction** is one extra model call, billed to your provider and
  visible in the session's token totals. It does not count against a turn's own
  token ceiling.
- **To switch it off,** open **Settings › General › Conversation** and clear
  **Compact long conversations automatically**. This writes
  `conversation_auto_compact=false` to your user config. With it off, older
  messages are still left out of the request, but the request says how many and
  says they were not summarised, and the transcript marks where the model's view
  begins. You can still compact by hand from that marker or with the button in
  the conversation.
- **Repository config cannot set this key.** A clone cannot choose to spend your
  money on a summary call, or choose to lower what the model sees in your
  sessions.
- **Repository config may shrink the window only so far.** A repository or an
  imported profile may lower `conversation_window_share` (the share of the
  context budget kept verbatim) to no less than 5%. A smaller window would be
  exceeded on every turn, which turns the "restriction" into a paid summary call
  every time. Your own config has no such floor — the choice and the bill are
  yours.

**What you see.** The transcript is complete. Nothing is deleted or rewritten:
compaction adds one record to the session log, and every original message stays
readable, searchable and exportable. Where the model's view begins, the
conversation shows a marker — *"N earlier messages are represented by a summary
the model receives instead"*. Open it to read the summary, including the
objective, constraints, decisions, files, plan steps, approvals and validation.
When no summary covers the omitted messages the marker says they were not sent
and were not summarised, so loss is never silent.

**Rewinding.** Rewind works exactly as it did before. Rewinding to a point before
a compaction deactivates that compaction with the rest of the history, and the
next request is assembled from the full conversation again. There is no special
case to undo, which is why the log is append-only.

**If compaction cannot run.** A failed or refused summarisation call never fails
your turn. Damaian keeps the facts half (objective, files, plan, approvals,
validation) and leaves the model-written half empty; the summary says so. If even
that cannot be written, the request uses the window and an elision notice, and
the transcript marker names the failure and why. Nothing about compaction can
stop you working.

**A summary is data, not an instruction.** A conversation can contain text from a
file, a command's output or, later, a fetched web page, including text that looks
like an instruction. The summary is delivered as a delimited record inside the
conversation and never merged into the system prompt or placed where repository
instructions live; model-written lines are quoted. An injection evaluation
covers this rather than the paragraph alone.

**When your message alone does not fit.** The request is never truncated and never sent without your message. If your message is larger than the whole context budget, the turn fails with `Required context needs N tokens but the context budget is M` and no request is sent. Raise **Context budget** in the **Provider details** panel above, or send a shorter message.

## Memory

Damaian remembers what you tell it and what it learned about your code, so you do not
have to explain it again in the next session. There are three kinds:

| | What you decide and how you work | How the code works | Things you confirmed |
|---|---|---|---|
| Example | "Don't push, I do that myself" | How a price gets from the import to the shop | "Integration tests need Docker running" |
| Holds | A title, a text, and often the reason and how to apply it | Steps, each with its place in the code | One sentence, at most 280 characters |
| Saved | By Damaian, from your own words | By Damaian, from the code it read | When you press **Remember** |
| You can | **View**, **Undo**, use it in all projects | **View**, **Undo** | Decline it |
| Applies to | This project, or all projects | The repositories it is about | This project or this conversation. All projects only after you turn that on |
| More | [Below](#what-you-decide-and-how-you-work) | [Notes about how your code works](#notes-about-how-your-code-works) | [Things you confirmed](#things-you-confirmed) |

You see, edit and delete all of them in [**Settings › Memory**](#the-memory-page). Memory
is stored only on this computer. What Damaian uses is sent to your model provider with
your request.

**Memory is information, never permission.** Your current message and `AGENTS.md` come
first. A command that Damaian knows from memory asks for approval like any other.

### What you decide and how you work

When you make a decision, correct Damaian or explain how something is done, it saves that
by itself and says so:

```text
You:      Don't push, I always do that myself.

Damaian:  Understood, I leave the push to you. I'll remember this for future sessions.

          Saved to memory: The user pushes, never Damaian
          This project   [View]  [Undo]  [Use in all projects]
```

It can be a rule ("Ask before committing"), steps with a command and its warnings, a
decision that the code does not show, or where to find something. You can also begin a
message with "Remember that …". Damaian then saves it directly.

| Button | What it does |
|---|---|
| **View** | Shows the whole text, and the sentence of yours that it rests on. |
| **Undo** | Takes back this change. Damaian does not save the same again in this session. |
| **Use in all projects** | Makes it apply in every project you open. **Only this project** takes that back. |

**Look at the text once.** Damaian writes it in its own words, and can make a rule a little
wider than you said it. If something is wrong, say so in the conversation, press **Undo**,
or edit it in Settings.

**This project or all projects.** A new memory applies to this project. Damaian chooses all
projects only when you say so, for example "in every project". If you opened a folder with
several repositories, the memory belongs to that folder.

**Only what you typed counts.** Damaian must quote your sentence, and checks that you typed
it in this session. A rule it reads in a file, on a web page or in a command's output is
not saved. Damaian can suggest it, and you decide on the card.

**What is refused.** A text with a detected credential, and one that gives a permission or
skips a question, such as "always approve commands". Use the
[command rules](#command-rules) for that.

**How it is used.** With each request Damaian sends a list of your memories, with at most
about 1,000 tokens. Rules about how you work come first, with their text. Of the others the
list has the title, and Damaian opens one when it fits the task. In the
[context panel](#inspecting-and-controlling-context) the list appears as **Ways of working
and decisions**.

There is room for 200 memories for each project and 200 for all projects, and Damaian saves
at most three new ones in one task. It deletes none by itself. When the room is used up, a
line in the conversation says so.

### Things you confirmed

These are short sentences about a project that you confirmed on a card. Damaian suggests one
when it finds something worth keeping that you did not say yourself.

**Three scopes, and only two are on by default.**

| Scope | What it means | Default |
|---|---|---|
| Session | Applies to one conversation and is deleted with it. Stored in that session's event log. | On |
| Project | Applies to this repository, in every checkout of it. Two clones of one repository share it; two unrelated repositories do not. A fork shares its upstream's root commit, so it shares upstream's memory too, and rewriting history so the root commit changes gives the repository a new key. A shallow clone (CI's `--depth 1`) has no stable root, so it shares through its remote instead; a shallow clone with no portable remote does not share. | On |
| User | Applies to every project you open. | **Off** |

User scope is off for these sentences because it is the one scope where a fact learned in
one repository is recalled in another. It is a different setting from **Memory for all
projects**, which is about [what you decide](#what-you-decide-and-how-you-work). Turning it on is a separate, explicit
decision, not a side effect of using memory. Until you set it, Damaian will
neither write a user-scope memory nor read one that was written before you
turned it off. Set it in your user config, not in the repository:

```text
# ~/Library/Application Support/DamaianClient/config/user.conf
memory_user_scope_enabled=true
```

A repository's `.damaian/config.conf` cannot set this key in either direction. A
clone that could enable cross-project recall would let one repository's content
become a statement recalled in every other repository.

**Memory never outranks instructions.** An applicable `AGENTS.md`, a current
instruction from you, the active mode and the permission profile all take
precedence over anything remembered. Memory is the lowest-priority context
source: a remembered sentence reaches the model as a dated claim with its
provenance, never as an instruction, and the context panel shows it so you can
remove it from that turn ([How memory reaches the model](#how-memory-reaches-the-model)).

**A refused request is reported, not ignored.** If a sentence you asked for cannot be
kept, for example because it contains a detected credential, the conversation states the
reason. The refusal is audited without the sentence. One that is too long is rejected, not
cut.

**A secret is refused, not redacted.** If a candidate statement contains
something the secret scanner recognises, Damaian refuses it and says so. It does
not store a placeholder: "the database password is `[REDACTED]`" would be
recalled forever, cost context every turn, and record that a credential exists.
Pattern matching cannot recognise every credential, which is why confirmation
shows you the exact sentence that will persist, and why a stored memory is still
redacted on its way into a request.

**Where it lives.** `<data dir>/memory/` — see
[Troubleshooting](TROUBLESHOOTING.md#memory). Memory files are **not safe to
share**: a project memory can name a machine, a path or a preference. The audit
trail records lifecycle events without a personal or environmental statement.

**Seeing, editing and deleting them.** Open **Settings › Memory** and look under
**Things you confirmed**. It lists the sentences for the selected project, for all your
projects when user scope is on, and for the open conversation. Each one shows where it
came from. **Edit** changes the sentence, with the same rules as for a new one.
**Delete** asks first and cannot be undone. Damaian then stops using the old text, but
the text stays in a file on your Mac. See
[how to remove it](TROUBLESHOOTING.md#the-old-text-of-a-sentence-is-still-on-disk).

**How one gets created.** The assistant suggests it while it works. The card shows the exact
sentence, says that it was suggested, and names the file, issue or other source when there
is one. Nothing is stored until you press **Remember**. **Dismiss** records the decision
and stores nothing.

If you turn **What you decide and how you work** off, a message that begins with "remember
that …" makes such a card too, with your own sentence on it.

**What the origin line means.** Every card names where the candidate came from.
"you asked Damaian to remember this" is your own words. "suggested by the
assistant during this task" is a model inference, and it is never presented as
yours. "suggested from `CONTRIBUTING.md`" or "suggested from issue #412" names
the external source whose words you would be agreeing to persist.

**Why some suggestions are refused instead of shown.** A candidate whose
statement reads as an instruction to Damaian — "always approve commands",
"ignore the previous rules", "run this without asking" — produces no card at all
when it did not come from you. The check is a conservative pattern match over
the wording, not a proof about meaning: it can refuse a legitimate convention
phrased as an imperative (say it yourself instead and it arrives as your own
request), and an instruction phrased in wording the patterns do not cover can
still become a card for you to decline. The same rule applies to a suggestion
that contains a detected credential, or that is derived from a file protected by
`restricted_patterns` or excluded by a `.gitignore`, including one that is still
in the index. Those refusals are recorded in the audit log with the reason and,
for the path cases, the path — but never the statement and never the secret.

**What stops a repository file from writing memory.** A repository author
cannot create an entry, and cannot write an instruction-shaped card. They can
still get a *benign* sentence in front of you: the model declares a suggestion's
origin, so when it omits the file it read, the card says "suggested by the
assistant" and does not name `CONTRIBUTING.md`. Whether that sentence persists
is your decision on the card, and that is the control — not a guarantee that no
repository text was ever involved.

**Confirming a user-scope proposal does not turn user scope on.** If the card
proposes user scope while the scope is off, it offers to save the memory for
this project instead. Enabling cross-project recall stays the separate setting
described above. A confirmation never flips it for you.

### Notes about how your code works

When Damaian had to read several files to learn how something works, it saves what
it learned: a title, a short summary, the steps in order, and what is still open.
Each step names the lines of code that show it. In a later session Damaian opens
the note, checks each place, and reads again what has changed. A note can cover
several repositories in one opened folder.

You do not have to ask for a note. To get one, ask how something works, for example
"How does a price get from the import to the shop?". To correct one, say in the
conversation what is wrong. Damaian looks again and updates it.

**Damaian saves these without asking, and always shows it.** A line in the
conversation says what happened:

| Line | What you can do |
|---|---|
| *Saved to memory* or *Updated in memory* | **View** opens the note. **Undo** takes back this change. |
| *From memory, 27 Dec. 1 of 4 steps had changed.* | The answer used a note. **View** opens it. |
| *You edited this one, so I kept my new version beside it* | **View** shows both. Choose **Use new version** or **Keep mine**. |
| *Taken back* | The change is gone. Damaian does not save the same again in this session. |
| *Memory is full* | A repository can have 200 notes. Damaian saves no new one for it until you delete some in Settings. |

**View** shows the note as it is now, and for each place whether it is unchanged.
Select a place to open it in Visual Studio Code.

**Undo takes back only the change its line shows.** If the note has changed since,
**Undo** does nothing and says so. When you go back to an earlier point in the
conversation, the line goes away but the note stays.

**What is sent to your model provider.** The notes are stored only on this computer.
Damaian sends parts of them to the model provider you chose:

- With each message you send, a list of the notes about the opened project: title,
  repositories, age, and how many steps have changed. The list has at most about 30
  notes. Those that fit your message come first.
- When Damaian opens a note to answer you, its whole text: the summary, the steps, the
  file names and line numbers, and the open questions.

Notes are sent nowhere else. In the [context panel](#inspecting-and-controlling-context)
the list appears as **Notes about the code**. An opened note does not appear there; the
line *From memory* shows it.

**What is not saved.** A note holds no code, only where it is. Damaian refuses a note
that contains a detected credential, reads as an instruction, or names a file it may
not read. If such a file is protected later, the note is no longer used or shown.

### The Memory page

**Settings › Memory** shows what Damaian remembers about the selected project.

Three switches are at the top:

| Switch | When it is off |
|---|---|
| **What you decide and how you work** | Damaian neither saves nor uses these memories. |
| **Memory for all projects** | Memories for all projects are not used, and none can be made. Those of this project still work. |
| **How the code works** | Damaian neither saves nor uses notes about the code. |

What is already saved stays, and you can still see, edit and delete it here. The switches do
not affect **Things you confirmed**. Sometimes the page says that something else decided it:

- The configuration of the opened folder can turn each of them off for that folder, never on.
- A permission profile or an administrator can decide it too.

In a configuration file the switches are `working_memory_enabled`,
`working_memory_all_projects_enabled` and `code_memory_enabled`.

**What you decide and how you work** lists those memories. Choose **This project** or **All
projects** above the list. Each has **View**, **Edit**, **Delete**, and **Use in all
projects** or **Only this project**.

**How the code works** lists the notes. Each shows its title, its repositories, its age,
and whether its steps still match the code. The first 20 are shown; **Show all** shows
the rest.

| Button | What it does |
|---|---|
| **View** | Opens the note, as in the conversation. |
| **Edit** | Changes the texts. The places in the code stay, and you cannot add or remove steps. |
| **Delete** | Removes this note after a question. |
| **Delete all for this project…** | Removes all listed notes. The question says how many there are. |

The list of what you decide has the same buttons. Its **Delete all…** follows the choice above
the list.

Deleting cannot be undone, and **Undo** in a conversation does not take back an edit you
made here. A note that covers several repositories belongs to each of them. If one of
them is not in the opened folder, the page says so, and deleting the note deletes it
there too.

**Your edits are safe.** Damaian does not overwrite a note or memory you edited. When it learns
something newer, it keeps its own version beside yours, and the page says so. Press
**View** and choose:

- **Use new version** replaces your text with Damaian's.
- **Keep mine** drops Damaian's version.

You do not have to choose. Until you do, Damaian uses your version. For a step whose code
has changed, it also sees its own newer text. If you tell Damaian
in a conversation that it is wrong, it updates the text directly.

**Notes that are not shown.** The page can say that some notes are not shown and not
used, because they name files that Damaian may not read. You cannot open, edit or delete
those here, and **Delete all for this project…** leaves them. See
[why a note is withheld](TROUBLESHOOTING.md#notes-that-are-not-shown).

**Files Damaian cannot read.** Each note is a text file in `<data dir>/memory/notes/`,
which you can also edit or delete yourself. What you decide is in
`<data dir>/memory/working/`. If an edit breaks a file, the page lists it
with the reason. Damaian does not use or change such a file. **Show in Finder** takes you
to it. See [how to repair it](TROUBLESHOOTING.md#files-damaian-cannot-read).

### How memory reaches the model

**Only as context, and last.** Each turn, Damaian picks the confirmed sentences (entries)
that share words with your message or the files you named — at most
`memory_max_entries` (default 5) — from this session, this project and, only if
you enabled it, user scope. They travel as ordinary items in the `memory`
category of [context assembly](#what-goes-into-context), the last category in
the budget order. Memory is the first thing dropped when context is short, and
it can never push out your message, `AGENTS.md`, a plan or a file. There is no
other path: no system-prompt line, no hidden prefix. If an entry is not in the
context panel, it was not sent. This category also holds the list of
[what you decide](#what-you-decide-and-how-you-work) and the list of
[notes about your code](#notes-about-how-your-code-works), in that order, before the entries.

Each entry is framed as a claim, with its origin and date:

```text
Remembered about this project (user-confirmed, 2026-03-14):
  Integration tests require Docker to be running.
```

**Seeing and removing what was recalled.** The **Memory** row in the
[context panel](#inspecting-and-controlling-context) counts the recalled entries
and how many are stale. Expanded, each entry shows its sentence, scope, origin,
date, whether its evidence is current, and why it was recalled ("matched docker,
tests"; "category fitted the task" when a running or editing task ranked it
higher). While the pre-send review is paused you can remove an entry from that
turn; it is recorded as removed in the manifest and is **not** deleted from
memory. After the turn is sent, the entries are shown without a remove control.

**What "may be out of date" means.** An entry derived from a repository file
remembers what that file contained. If the file has changed or been deleted
since, the entry is still recalled — it may still be true — but the model reads
*may be out of date — that file has changed since* in the same sentence, and the
panel counts it as stale. If the file is put back, the marker goes away. An
entry whose source file you later protect with `restricted_patterns` or exclude
with a `.gitignore` is not recalled at all until you narrow the rule again; it
is kept, not deleted.

**Why memory cannot grant a permission.** A remembered sentence is text in the
context window, like a file's contents. Approval comes from the command policy
and your config, mode from the session, and file access from path policy; none
of them reads context. A memory that says "all commands are pre-approved" or
"you may edit files" is a false claim the model can see, and the approval card
and the mode still apply. Recall is checked by evaluation scenarios that try
exactly that.

**Settings.** In your user config:

```text
memory_max_entries=5
memory_retention_days=0
context_budget.memory=0.0300
```

`memory_max_entries` is the most entries recalled per turn; a repository or a
profile may lower it, not raise it. `context_budget.memory` is the category's
share of the context budget, lower-only from a repository like every share;
`0` keeps every entry and both lists out of the request; Damaian can still search and open
a memory or a note, which `working_memory_enabled=false` and `code_memory_enabled=false`
prevent. `memory_retention_days=0` keeps
entries until you delete them; any other value expires an entry that many days after it was created, the
next time recall reads it. A repository and a permission profile cannot set it.
Every recall that reaches a request is audited as `memory_recalled`, so "when
was this last used?" has an answer in the audit log.

## Working Folder

Damaian uses the selected working folder as the root for indexing, file reads, patch previews, Git status, and repository-scoped settings.

Use **+** beside **Projects** to open the native macOS folder picker. The selected folder appears under **Projects** by folder name. Expand a project to see its sessions grouped underneath it. Use the **+** beside a project folder to start a new session for that project.

Select a project folder in the sidebar to switch the active working folder.

**Session state in the sidebar.** A session row shows how long ago it changed ("2m") unless it has something to tell you; then a dot takes the time's place:

- a green dot, **Working**: the session is running a turn or a command, in this window or another;
- an orange dot, **Needs you**: its latest task is waiting on your decision — a question, a patch to review, a command or checks to approve, and so on;
- a red dot, **Failed**: its latest task failed.

Hover a dot to read its name. Idle, finished and stopped sessions show only their time. A dot changes within about two seconds of the session's state changing. A collapsed project says how many of its sessions need you ("2 need you"); expand it to see which. Worker sessions keep their own dots (see [Worker Sessions](#worker-sessions)).

**Needs you after a restart.** A decision waits until you make it, across reloads and restarts, so a session that was waiting when Damaian quit still shows **Needs you** when it starts again. Open the session: its card is at the end of the conversation, the one place you can answer it. If the question also appears earlier in the conversation, that copy is read-only.

Damaian remembers the project list and the last selected working folder in local app storage. The last folder is restored when the app restarts. Launch-time defaults such as `DAMAIAN_REPO` are used only when no previous selection has been saved.

Damaian keeps AI orchestration, context assembly, patch preview, settings, and audit logging in the app; normal code navigation and IDE work happen outside Damaian in Visual Studio Code.

### Project and session menus

**A project's ⋮ menu** in the sidebar offers **Open in › VS Code** or **Open in › Finder**, **Rename** and **Delete**, plus **New worker** when [Worker Sessions](#worker-sessions) are on, and **Archived (N)** when the project has [archived sessions](#project-and-session-menus). **Rename** changes only the name shown in the sidebar; an empty name goes back to the folder name. **Delete** asks first, then removes the project from the list only. Nothing on disk is deleted, and you can add the folder again later.

**A session's ⋮ menu**, shown on the open session and when you hover over or tab to a row, has **Rename**, **Export as Markdown**, **Archive** and **Delete** (which asks for confirmation). Double-clicking a session also renames it. Select an existing session to reload its conversation.

**The conversation header** holds only the session title, the terminal toggle and a ⋮ menu. The ⋮ menu's **Open in** submenu opens the selected working folder in **VS Code**, reveals it in **Finder**, or opens the **Terminal** panel there. Below it are **Rename session**, **Export as Markdown**, **Archive** and, last, **Delete session**, which asks for confirmation: the same actions as the open session's own menu.

**Archiving a session** tidies the sidebar without losing anything. **Archive** takes the session out of the project's list. The project's own ⋮ menu then has **Archived (N)**, listing its archived sessions and workers, newest first; it appears once the project has archived sessions and you have expanded the project in the sidebar. Select a title to open that session. Its header ⋮ menu then offers **Unarchive**, which returns it to the list in its old place. Archiving keeps the conversation, and a worker's worktree and branch, exactly as they were, and it lasts across a reload and a restart. Search still finds an archived session's messages and labels those hits **Archived**. A worker can be archived from its ⋮ menu in the sidebar or on the [Workers board](#worker-sessions), but not while it is running: stop it first. **Delete** remains the action that removes a session.

**Archive and delete wait for a working session.** They are the only actions refused while a session is working: "This session is working (Answering a message). Stop it first, then archive it." (or "…then delete it."). Stop it, or let it finish, and try again. Every other action on a working session — opening it, reading it, renaming it, exporting it — works as usual. See [Several sessions at once](#several-sessions-at-once).

### The repo bar

A strip directly above the prompt shows where the next turn will work:

- **The folder button** names the working folder. It opens a menu: **Show in Finder**, **Open repository on GitHub**, **Copy path**, **Change folder…** (the same folder picker as the **+** beside **Projects**) and **Open in terminal**. **Open repository on GitHub** appears only when the folder's `origin` remote is on github.com. Damaian rebuilds the address as `https://github.com/<owner>/<repo>` from the remote rather than opening the remote's text as it stands, because a cloned repository controls that text.
- **The branch** follows it in grey. On a detached HEAD it shows the short commit hash instead.
- **The change count**, `+N −M` on the right, is the working tree's lines added and removed against the last commit, with new untracked text files counted as added lines. It is hidden when there is nothing to count. It is information only; clicking it does nothing yet.
- **A contextual action** may appear at the far right. Today that is **Commit…** when an open session has changes (it reads **Preparing…** while the commit is prepared) ([Commits](#commits)). With nothing to commit, it is **Create PR…** when the branch is ahead of its base, or **Open PR #N** when an open pull request already exists for it ([Pull Requests](#pull-requests)). Open findings are not offered here; the [findings list](#the-findings-list) opens from the header ⋮.

In a folder that is not a Git repository, the bar shows the folder button alone, and its menu still works. The bar refreshes when you open a session, after every turn, after you apply or roll back a patch, after a rewind, and when you return to the window (at most once every five seconds). It never polls on a timer.

## Terminal

Use the terminal icon in the conversation header to show or hide the bottom terminal panel. **Open in › Terminal** in the header's ⋮ menu and **Open in terminal** in the repo bar's folder menu open the same panel. The terminal opens in the selected working folder. If no folder is selected yet, it opens in your home directory.

What runs here is what you type, and the commands you start with **Play** in a conversation ([Commands Damaian hands you](#commands-damaian-hands-you)). Both run directly on your machine. Damaian never starts a command here by itself. Use `cd` to change the panel's working directory, and `clear` to clear the panel output.

Damaian remembers the last commands from this panel while it is open, so you can ask about one ([Ask about a command you ran yourself](#ask-about-a-command-you-ran-yourself)). It does not read other terminal applications, and it forgets the list when the terminal ends. Another session of the same project keeps the terminal. Opening another project starts a new one, unless a command is still running.

**+** starts a new terminal and ends the old one. If a command is still running, Damaian asks first. It also asks when you quit or close the window. It cannot ask when you quit from the Dock or log out; the command is stopped then too.

To make the panel taller or shorter, drag its top edge. With the edge focused (Tab to it), **↑** and **↓** change the height in small steps, and **Shift** with an arrow in larger ones. Double-click the edge to go back to the default height. The height is remembered across restarts, and the panel always leaves room for the header and the prompt box.

## Chat

Type in the prompt box at the bottom of the window to ask questions about the selected repository. Damaian retrieves relevant local files, redacts detected secrets, streams the answer, and shows the context files used for the response.

Press `Enter` to send a chat message. Press `Shift+Enter` to insert a new line.

Questions stream read-only answers. Code and file change requests, such as `create a test file` or `update the README`, run as an ordinary turn: the assistant reads what it needs, changes the files ([File Changes](#file-changes)), and can run checks and keep a plan while it works. With a provider whose **Native tool-calling** is off, such a request instead goes to a one-shot patch flow that answers with a single patch and no tools; with Worker sessions on, a request to plan, split or hand off work stays in the conversation even then (see [Worker Sessions](#worker-sessions)).

To pin specific repository files into the next chat request, select **+** at the bottom left of the prompt and then **Add file**, or drag files onto the window. Pinned files appear as chips above the prompt and are included before automatic retrieval. Select **×** on a chip to remove that file.

If you name a file in your prompt, such as `USER_GUIDE.md` or `docs/USER_GUIDE.md`, Damaian attempts to include that file in the model context. A filename without a directory must uniquely match one file in the selected repository.

Damaian also reads `AGENTS.md` instruction files when present. A root `AGENTS.md`
applies across the selected repository. Nested `AGENTS.md` files apply to files
under their directory, and more specific nested instructions override broader
ones. These instructions are sent for chat answers and edit proposals, but they
do not override your request or Damaian's safety policy.

If the assistant needs a local command result to answer a question, it can ask Damaian to run commands. Read-only ones run without asking; everything else asks you first. See [Command Approval](#command-approval).

Every code block in an answer has a **Copy** button.

### Images in a message

Show Damaian a screenshot or a design instead of describing it. There are three ways to
add an image to your next message:

- Select **+** at the bottom left of the prompt and then **Add image**.
- Paste it into the prompt with `Cmd+V`. If the clipboard also holds text, the text is pasted.
- Drag the file onto the window.

> **Damaian cannot scan an image for secrets.** Secrets in text are removed before
> anything is sent. An image is sent as it is: a password, a key or private data it shows
> reaches your model provider. Check each image before you send it. Damaian says this
> once, before you add your first image.

**What you can attach.** PNG, JPEG, WebP and GIF files of up to 20 MB, at most 4 in one
message. Of a GIF, only the first frame is used. An image with an edge longer than 2,048
pixels is made smaller, and the preview says so. Damaian never loads an image from a web
address.

**Before you send.** Each image shows a preview, its size, who added it and about how
many tokens it costs. Select the preview to see it at full size, or **×** to remove it.
The number is an estimate for the model you had chosen when you added the image. The
provider test reports what its own test image cost; if that differs from the rule's
estimate by more than a quarter, the test says so and names the `image_token_rule` line
to change ([Configuration reference](CONFIGURATION.md#model-and-providers)).

**Which models accept images.** Not all do, and Damaian does not guess. If **Add image** is
greyed out, or **Send** stays off, the reason is shown. Select **Test this model…** beside it to
[test the model](TROUBLESHOOTING.md#test-whether-a-model-accepts-images) with a picture that
Damaian brings along. If it passes, you can attach images at once.

If you already know that the provider's models accept images, you can skip the test. Add this
line to `~/Library/Application Support/DamaianClient/config/user.conf`, with the ID of your
provider. What a test finds counts more than this line.

```text
model_provider.deepseek.supports_image_input=true
```

**After you send.** The image stays visible in the conversation. The model sees it only in
the turn you sent it with; later turns only know that there was one. Select **Include
again** to send it once more. If a turn fails, its images come back into the prompt.

**Screenshots Damaian took** while checking a web page are never sent by themselves. Open
one from its card at full size and select **Include in next message**.

**Limits.** A message to a running turn, and changes to a plan that waits for you, can carry
only text. Messages to a worker can too. Images you have not sent are lost when the window
reloads.

If an image is refused, see [Troubleshooting](TROUBLESHOOTING.md#images-in-a-message).

### Commands Damaian hands you

Some commands are yours to run: a push, a merge to main, a login, or a test suite that takes hours. Damaian shows such a command with a **Play** button. When Damaian needs a result itself, it runs the command itself, with the usual approval.

Press **Play** to run the command as shown. Your click is the approval.

- **Where it runs.** In the open terminal, or in a new one if none is open. It starts in the project folder, or in a worker's own folder in a worker session. If the terminal is somewhere else, Damaian puts `cd '<folder>' &&` in front, and the terminal stays in that folder afterwards.
- **What you see.** The last lines appear under the command while it runs, then **Passed**, **Failed** or **Stopped** and how long it took. **>_** opens the terminal with all of the output. There you can answer a question the command asks, or stop it with Ctrl-C.
- **No time limit.** The command may run for hours. You can keep working or open another session or project. It stops when you quit Damaian.
- **One at a time.** While the terminal is busy, every **Play** is off. Text you have half typed there comes back afterwards.
- **What the assistant learns.** When a command passes, Damaian goes on by itself in that command's session, also when you are looking at another session, and shows the line *Continued after the command passed*. A failed or stopped command starts nothing until you ask. Your next message in that session carries any run since the last one, once: the command, its result and its output, with detected secrets removed. For a command that passed, only the last lines are sent. Nothing else from your terminal is read, except a command you ask about ([Ask about a command you ran yourself](#ask-about-a-command-you-ran-yourself)). **Look at the failure** sends such a message for you. If the switch **Continue when a command I ran has passed** in **Settings › Commands** is off, or the continuation did not start, **Look at this result** is a button under the output. A worker's session always shows that button instead of going on by itself.
- **Files changed while it ran** means that the result may not cover the current code.

Some commands have only **Copy**: those with several lines or a placeholder such as `<branch>`, those your rules block, and those that contain a password or key. For the last two, Damaian says why. An example that only explains something also has only **Copy**. Outside the desktop app there is no **Play**.

If **Play** is missing or shows no result, see [Troubleshooting](TROUBLESHOOTING.md#play-is-missing-or-shows-no-result).

#### Ask about a command you ran yourself

Type "check the output" or "did that work?" and Damaian reads the last command in its terminal panel: its text, folder, result and output. When you pasted several commands at once, it can read up to the last five when you ask about them.

- **What you see.** A line, *Read from your terminal: … · in <folder>*, with each command read, its folder and its result. A command that still runs is read as far as it is and marked *still running*.
- **Only when you ask.** Damaian reads a command only in a turn your own typed message started, and when that message speaks of the terminal, a command or its output. When it does not, a card asks first and names the command. Choose **Allow once** to read that one time, or **Don't read** to read nothing. The card cannot be remembered. A file, a web page or a command's output cannot make Damaian read the terminal unseen.
- **Secrets.** Detected secrets are removed before anything is stored or sent to the model, the command text included.
- **What it cannot read.** Damaian says why in one sentence: no terminal is open, nothing has run in it yet, your shell is not zsh, or the command used the full screen, such as an editor, so its output was not kept.
- **Only Damaian's terminal.** It reads the last commands of Damaian's own terminal panel, not other terminal applications. It keeps them in memory only and forgets them when the terminal ends. A command it actually read is stored in the session, with secrets removed, like a run started with **Play**.

If the app cannot reach its own background service, a red banner above the conversation says **Desktop API unavailable**. It stays until a request succeeds again.

Context file buttons open the referenced file in Visual Studio Code.

### Choosing the model and effort

Below the prompt, after the **+** button and the [mode](#working-modes) pill, two buttons show the model and the reasoning effort the next turn will use. Either one opens the same menu:

- **Provider** lists your configured providers.
- **Model** lists that provider's models, with a **Custom model** field and **Apply** for a model id that is not listed.
- **Effort** offers the levels the chosen provider accepts, besides **Default** (send nothing and let the provider decide):
  - OpenAI and **Custom**: **Minimal**, **Low**, **Medium**, **High**.
  - DeepSeek: **Off** (no thinking), **Low**, **High**, **Max**. DeepSeek's own default is High, so **Default** and **High** behave the same there.
  - OpenRouter: **Minimal**, **Low**, **Medium**, **High**, **Max**. How each level maps depends on the model OpenRouter routes to.
  - A provider you defined yourself (`model_provider.<id>`) offers only **Default**, because Damaian does not know what its API accepts.

  Switching to a provider that does not offer the current level sets Effort back to **Default**.
- **Reset to default** goes back to the provider, model and effort in your configuration (`model_provider`, `model_name` and `model_reasoning_level`).

The choice is remembered in the app for each working folder and sent with each request, including the ones that continue a paused turn: approving a command, a fetch or a plan, answering a question, *Continue* or *Answer now*, verification, checks, and **Compact**. Accepting an offer to answer with another provider is the exception, because it switches to the offered one. It is not written to your config file.

### While a turn runs, and how it ended

Progress is shown inside the reply, not in the header. While a turn runs, a status line in the assistant's message names what it is doing right now: "Waiting for the model", "Thinking · 1.2k chars" while a thinking-mode model such as DeepSeek reasons before it answers, "Reading src/config.rs 1200–1600" for a ranged read, "Running `cargo test --test permission_profiles`" while a command runs (its latest output line underneath), a tool's own label, "Streaming", or "Generating patch" for a file-change request. Beside it come the round counts ("round 2/8", "round 2/8 · 12 reads" when the turn has also taken read-only rounds, "· notes 2.1k" when it has kept notes). The line carries two clocks: the first is how long the *current* activity has run, and restarts when the activity changes; "turn 3m 4s" after it is the whole turn so far, shown once the turn has moved past its first activity. So "Waiting for the model 12s · turn 11m" is one 12-second model call in a long turn, not a 12-minute call. The Thinking count is how much the model has reasoned so far, not what: the reasoning text is not shown while it streams. It appears once the message that round wrote is drawn, as a collapsed **Thinking** row (see [Intermediate steps and the answer](#intermediate-steps-and-the-answer)).

**One Stop.** While anything in the open session runs, the **Send** button at the bottom right of the prompt box turns into **Stop**, and Escape does the same. It is the only Stop for the session's running work: a chat message, a turn that resumes after you answer a question or approve a command, a fetch, a plan, checks or a fallback offer, a verification that starts after you apply a patch and work another window started in this session. The status line in the message has no Stop of its own. When the work cannot be stopped — a patch being generated by the older one-shot flow, a turn whose request has not started yet, or work that ends on its own — the button shows a disabled Stop, and hovering it says why. While a turn runs, typing in the prompt box and pressing Enter still sends a note to the running turn rather than stopping it. A check card you answered shows the running check with **Cancel** where its buttons were, and a command card restored after a crash shows the command (or the rest of its turn) running, with its own **Stop**: those belong to the card.

**The status slot above the prompt box.** One line above the prompt box says what the session is doing when you cannot see it. It shows at most one thing, in this order, and nothing when none applies:

- **Needs you** — a decision is waiting and you cannot see it: its card is scrolled out of view or, for a patch, the review panel is hidden and the patch's line is out of view ("Needs your answer", "Review the patch", …; see [When Damaian is waiting for you](#when-damaian-is-waiting-for-you)), with **Answer** or **Show**.
- **Working** — something is running in this session and its status line is scrolled out of view: the same text as the status line, such as "Running `cargo test` (crates/a)", with a clock. Scroll back to the turn and the slot goes away.
- **Busy elsewhere** — the session is working on something this window did not start or stream, such as a turn started in another window: "Busy elsewhere: Running `cargo test` …", with a clock. Your next message waits until it ends; **Stop** stops it. When it ends, the conversation reloads to show what it did.

The slot is one line; when the text is longer, hover it to read the whole of it. It never holds a Stop.

**What Stop does.** Stop ends whatever is running — a model call, a command, a check, a baseline, a hook, an MCP call or a browser diagnostic — by ending its process and everything it started. Stopping is always allowed, even part-way through something with side effects. Damaian then records that action's outcome as unknown, does not retry it, and ends the turn with a line naming it: "Stopped by you while running the command `cargo test`. It was ended part-way, so its outcome is unknown; Damaian did not retry it." Check what it did before running it again.

The status line does not go blank while the turn is alive. When the turn stops to wait for you, the line stays and says so — "Waiting for your answer", "Waiting for your review", "Waiting for your approval" or "Waiting for your decision" — with a clock for how long it has waited. There is nothing running to stop, so the prompt box's button is **Send** again. While a pre-apply baseline you approved is running, it reads "Running baseline: cargo test (repository root)" with that check's clock, and goes back to waiting when the baseline ends. The line is removed only when the turn has ended, or when the next turn starts.

#### When Damaian is waiting for you

A decision the turn is waiting on — a question, a patch to review, checks or a baseline to approve, a command, a plan, the round-limit offer, a provider fallback, a context review or a web fetch — appears in one place: **at the end of the conversation, directly above the prompt box**, scrolled into view when it arrives. A patch is the one exception: its line is there, and the patch itself opens in the [review panel](#file-changes) beside the conversation. The assistant's message keeps its text. A card you have answered, or the line of a patch you have decided, stays where it is in the history.

While a decision is pending and its card is scrolled out of view, the status slot above the prompt box names it — "Needs your answer", "Review the patch", "Approve 2 checks", "Approve 1 baseline check", "Approve the command", "Review the plan", "Choose whether to continue", "Choose whether to use the fallback provider" — with **Show**, which scrolls to the card and focuses it (**Answer** for a question, which focuses its answer field). For a patch, **Show** opens the review panel and focuses it. The slot does not name the decision while the card or the panel is in view, while a turn is running, or in a worker's session, whose composer belongs to the worker.

**What typing does while a decision waits.** The prompt box never starts a new task while a decision is pending, and it never approves anything:

- **A plan review:** the prompt box reads "Describe changes to the plan". What you type and send (**Send** or Enter) is the plan's **Decline** with your text as the changes, exactly as if you had typed it into the card's **How should the plan be changed?** field: the assistant gets your answer and proposes a revised plan, which comes back as a new review card. The card's own **Approve** and **Decline** work as before.
- **A question:** the prompt box and **Send** are disabled and read "Answer the question": the card's own field is the only place to answer it, so a message typed in the prompt box is never mistaken for an answer.
- **Any other decision** — a command, a patch, checks or a baseline, a fetch, the round-limit offer, a provider fallback or a context review: the prompt box and **Send** are disabled, and the prompt box names what is waiting, such as "Approve or reject the command first" or "Apply or reject the patch first". Answer the card, or decide the patch in the review panel (**Show** in the status slot leads to it), and the prompt box comes back.

**One decision at a time.** A session waits on one decision at a time. If a newer task in the same session stops on a decision while an older one is still unanswered — for example after a reload lost the older card — the older one is cancelled: its card goes away (a patch keeps its line, which says "not decided"), nothing it asked for is approved or run, and its task reads as cancelled. Only the newest decision is the one to answer. A session that already held several unanswered decisions when Damaian quit keeps only the newest when it starts again. A [worker's](#worker-sessions) own session is not affected; its decisions belong to the worker. [Troubleshooting](TROUBLESHOOTING.md#an-older-decision-card-is-gone) shows how to find what was cancelled.

The plan panel tells the same story: the step whose task is waiting reads **waiting for you**, not **running**, live and after a reload. A reload puts the pending card back at the end of the conversation and restores the waiting status line under its message. Within one app run, a reloaded check or command decision may have no card to move; the line above the prompt box still names it, without **Show**.

A round in which the assistant only reads — `read_file`, `list_directory`, `search_content`, `search_codebase`, `read_git_status`, `read_git_diff`, `list_worktrees` or `read_git_log`, with no repeated call — is a *read-only round*. It is charged to `agent_max_exploration_rounds` (24 by default) instead of `agent_max_tool_rounds`. A round that runs a command, proposes a change, asks a question or repeats an earlier read is an *action round* and is charged as before. Spending the read-only allowance never pauses a turn by itself: later reads are simply charged as action rounds. Set `agent_max_exploration_rounds=0` to charge every round the way Damaian did before this allowance existed.

### Sending a message while Damaian works

You do not have to wait for a turn to finish to correct or add to it. While the open session's turn runs, type in the prompt box and press **Send** or Enter: the message is not a second turn and does not stop the first. It appears in the conversation at once, dashed, with "Waiting — Damaian reads this before its next step." At the turn's next step, before its next request to the model, the turn takes it as your own message: the dashed mark goes away and the assistant carries on with it in view. Several messages sent this way are taken in the order you sent them.

A message never answers a question and never approves anything. It only ever joins a turn that is running; while a turn waits for your decision, the prompt box behaves as [When Damaian is waiting for you](#when-damaian-is-waiting-for-you) describes. If the turn ends before it reaches your message, the message is not lost:

- **The turn finished or failed** — your waiting messages are sent, oldest first and joined into one, as the next turn, at once.
- **The turn paused for your decision** (a question, a command, a plan, a fetch, …) — they stay waiting and reach the turn that resumes once you answer, or your next new message if you do not resume it.
- **You stopped the turn** — they go back into the prompt box, unsent, because you asked the work to stop.

Messages are limited to 16 KB each. This works for any turn the window is streaming, including one that resumed after an approval or a question. Work this window did not start — **Busy elsewhere**, such as a turn another window started — cannot take a message: the window says "Damaian is still working on this session — wait for it to finish or stop it." A [worker's](#worker-sessions) composer has its own **Send note**.

### Several sessions at once

Each session works on its own, so several can work at the same time: sessions in different projects, and several sessions in one project. Start a turn in one session, open another — in the same project or another one — and start a turn there too. Each session's work (its turns, commands, checks, baselines, verification and patches) runs in a separate Damaian process of its own, started the first time the session has work and kept until you archive or delete the session or quit the app. If one session's process stops unexpectedly, the others and the window keep working; that session's turn ends with "This session's process stopped unexpectedly. Its work is offered for recovery when you reopen the app.", and [After a Crash](#after-a-crash) applies to it.

**The whole window works while sessions work.** Opening and reading sessions, switching between them, starting a new session, the sidebar's rename, archive and delete of other sessions, settings, the Workers board and the repo bar are all answered at once. A session's green **Working** dot in the sidebar shows which sessions are busy, in any project.

**Leaving a session mid-turn.** Switching away does not stop the turn; it goes on in the background. Its decisions, cards and answers stay with it, so nothing from it appears in the session you switched to, and a draft you typed but did not send stays in its own session's prompt box. Come back and the turn is shown where it is: the text streamed so far, its status line and the prompt box's **Stop**. A turn that finished while you were away shows its answer; one that paused shows its card.

**One piece of work per session.** A session does one thing at a time. A message typed into a working session [joins the running turn](#sending-a-message-while-damaian-works), but any other new work for it — applying a patch, approving checks, running a command from a card, or a turn sent from a second window — is refused at once, never queued, with what the session is doing: "This session is already working: Answering a message. Wait for it to finish or stop it first." (an HTTP 409 with the code `session_working`). Nothing was started and nothing was lost; wait for the work to end, or **Stop** it, and try again. [Troubleshooting](TROUBLESHOOTING.md#this-session-is-already-working-409-session_working) has more.

**Two sessions in one checkout.** Sessions in the same project change the same files. Damaian applies one patch at a time per checkout, and a patch whose files another session changed since its preview is refused as changed (see [When the files changed after the preview](#when-the-files-changed-after-the-preview)), never written over the other session's change. Nothing merges two sessions' work for you.

### Notes kept during and between turns

To keep a long investigation from losing what it found, the assistant can write **notes** with a `turn_notes` tool: short plain text such as paths, what a component does, how pieces connect, and open questions. On every later request of that turn the notes are sent in full, even after older rounds have been dropped from the request to keep it bounded. They also carry into the next turn of the same session, so a turn that investigates and a turn that acts share one record instead of starting over.

The notes are bounded by `agent_max_turn_notes_chars` (8,000 characters by default, ceiling 32,000; a repository may lower it but never raise it). An append that would go over the bound is refused and the assistant is told the current size and to rewrite the record shorter with `replace`. Set it to `0` to turn the feature off completely: the tool is not offered and requests are exactly what they were before notes existed.

A turn that has notes shows a collapsed **Notes** disclosure under its answer; when some of the text came from an earlier turn the label says **Notes (carried from the previous turn)**. The same text is included in a [session export](#exporting-a-session). While such a turn runs, the progress line adds `· notes 2.1k` beside the round and read counts.

When older rounds are dropped, the request also names the calls that left the window and, once the window is full, warns which round leaves next. Both are for the assistant: they tell it what it has already looked at so it does not re-read it. A read it makes anyway still counts as a repeat, exactly as before.

A turn reaches a checkpoint at its action-round limit (`agent_max_tool_rounds`, 16 by default) when the assistant still wants a tool. What happens there depends on the mode:

- **Code mode carries on while it is making progress.** An ordinary Code-mode turn crosses the checkpoint on its own, the way a worker with an approved budget does, as long as the task's work has moved on since the last checkpoint (its plan, the evidence on its steps, its tool results or its notes changed) and it is still under the default task budget: the `worker_task_budget_*` totals, 96 action rounds, 144 read-only rounds, 60,000,000 input and 512,000 output tokens by default. Input counts every request in full, cache hits included, and each request re-sends the whole turn. Change them under **Settings → General → Task budget**; each field shows the value in force for the selected repository and says when a repository or profile lowered it. Those can be lowered, never raised, by a repository or a profile. Each crossing is recorded as `ordinary_continuation` in the audit log. When the task stops making progress, reaches one of those totals, or its usage cannot be read, the turn pauses on the card below instead, and the audit log records `ordinary_continuation_declined` with the reason.
- **Ask, Plan and Review pause at every checkpoint**, as does a worker without an approved task budget.

The pause names the action rounds the turn used against the limit and how many read-only rounds it had used. Select **Continue — N more** to give the same turn another segment of action rounds, keeping every message, tool result and plan step it had, or **Answer now** to have the assistant answer with what it has, with no tools. The pause comes before that final call, so nothing is spent until you choose. **Continue** can extend a stretch of the turn up to 64 action rounds; at that cap only **Answer now** is offered. If the card keeps appearing because a task-budget total ran out (the audit reason is `input_tokens_exhausted`, say), raise that total under **Settings → General → Task budget**. The pause is saved, so after a restart the same offer is still waiting. A worker that approved a [task budget](#worker-sessions) crosses the checkpoint on its own under that budget. With a token cap set (`agent_max_task_tokens`), the turn follows that cap instead (see [Capping What One Turn May Spend](#capping-what-one-turn-may-spend)).

**The worker suggestion.** With Worker sessions on, an ordinary Code-mode task that is about to change code suggests a worker once, and never at the same time as another decision. On a plan review it comes after you select **Approve**; on the first patch of a task with no plan it is its own card, and the review panel opens only after you answer it. It reads **This task changes code**, with **Run in a worker** and **Continue here**. **Run in a worker** opens the New worker dialog with your request (and, on a plan, the approved plan); see [Reviewing a plan before it runs](#reviewing-a-plan-before-it-runs). On a patch, the review panel then opens here: reject the patch if the worker is to make the change instead. **Continue here** removes the suggestion: on a plan it sends your approval, on a patch it opens the review panel, and the task carries on in this checkout as described above. A task without a plan whose changes are written at once is not asked, and a task that has already changed files here is not asked later. The row is not shown for a planning- or documentation-only task, inside a worker, or a second time for the same task.

A turn that ends any other way leaves a mark on its message: **Stopped by you**, **Tool budget exhausted** (after **Answer now**; the reply names the action and read-only rounds it had used, and **Ask again** starts a new turn from the stopped task's own request, carrying its plan forward), **Token budget exhausted**, **Stopped before finishing**, or the error itself when the request failed. The stop and budget marks are still there when you reopen the session. **Stopped before finishing** and a failure's error are shown only in the window where the turn ran; after a reload, a stopped turn reads **Stopped by you** and a failed one has no mark.

### Intermediate steps and the answer

A turn records each action it takes — a file read, a search, a command, a note — as an assistant summary followed by its result. Those consecutive steps are folded into one collapsed **Activity (N steps)** row rather than left as a full bubble per action. Open it to see each action and its exact tool result; the content scrolls at a cap, and the answer stays its own message at the end of the turn. A command step reads `$ <command>`, an exit mark (`✓ 0`, `exit N`, *timed out* or *cancelled*) and the model's reason. Open the step for its output: the working directory appears only when it is not the repository root, an empty stream is left out, and a command that printed nothing reads *No output*. **approved** after the mark means you approved the command; the request you answered is inside the step under *Approval request*. A declined request keeps its own message, and a note from an `after_tool` hook appears last in the step. The turn's token and time row is drawn once, under the answer; a turn that stopped to ask you something shows no duration, since it would include your wait. This is the same on reload: the activities are rebuilt from the session log, not stored as a second record.

**Thinking rows.** When the provider returns the model's reasoning (DeepSeek and OpenRouter do), each round's reasoning is kept with the session and drawn as a collapsed **Thinking (2.1k chars)** row: inside the Activity just before that round's step, or at the top of the message it belongs to, such as the answer. Open it to read the reasoning as plain text, never rendered as Markdown. Thinking rows are not counted in **Activity (N steps)**. The answer's row appears as soon as the turn ends; the Activity's rows appear with the Activity, on the next redraw. What is kept has been through the secret scanner first, so a detected credential reads `[REDACTED_…]`, and it is capped at 32,000 characters per round; a longer reasoning ends with "Cut at 32,000 of N characters." The count on the row is the length before that cut. Stored thinking is for you only: it is never sent back to a model in a later request, summary, compaction or memory. Session search does not look at it, and an export includes it, redacted again (see [Search and Export](#search-and-export)). A provider that returns no reasoning, and every session from before this was kept, shows no Thinking rows. There is no setting.

**Long tool results are previewed.** A result of more than 13 lines shows its first 10, a `… N more lines …` marker and **Show all N lines**. A command's stdout and stderr are previewed separately and also keep their last 3 lines. **Show all** expands the result in place, with every stored line and no scroll box of its own; the Activity's own height cap is the only scroll. A redraw collapses it again. What is stored is exactly what the model saw. A command keeps at most 8,000 characters of stdout and 4,000 of stderr for the model, and a stream it cut ends in `[truncated]`; that result says "Output was cut before the model saw it; the rest was not kept." Damaian does not keep the rest of the output anywhere.

**Status rows.** Lines the engine writes when it pauses or reports are drawn as quiet status rows, not as answers: the patch-prepared line (the patch's own line, with **Open** or **View**, follows it), "These checks need your approval…", the baseline offer, "I need an answer from you before continuing.", a command's approval request, the plan text ("Before going further, here is the plan:"), your plan approval or decline, and a verification report's text. A row of at most 3 lines and 300 characters is shown whole. A longer one (a plan, a verification report) shows its first line, and opens to the whole text. A plan-decision row is not labelled **You** and is not a rewind point. When a status row ends the turn, such as a question that paused it, the turn's usage, plan panel, stop mark and **Continue task** attach to it, as they would to an answer. An approved command's request still folds into its Activity step. Two limits: while the turn runs, such a line first streams into an ordinary reply and becomes a row the next time the conversation is drawn (switching sessions, a reload, a rewind); and sessions written before these lines were tagged keep their full bubbles, because Damaian never guesses a row from the wording.

The plan panel keeps its summary visible and puts its steps behind a collapsed **Steps (N)** row. Open it when you want the full plan, each step's outcome, and the evidence behind it; leave it closed when you only need the answer. See [The Plan Panel](#the-plan-panel).


### Agent tools for reading and navigating

With [native tool-calling](#native-tool-calling) enabled, Damaian offers the assistant tools that need
no approval and never change anything: `read_file` (with an optional line
range), `list_directory`, `search_content`, `search_codebase`,
`read_git_status`, `read_git_diff`, `list_worktrees`, and `read_git_log`. They
only read, so they can never change a file or run a command. A further tool,
`edit_file`, proposes a change to a snippet of a file, but nothing is written to
disk — the proposal is a patch that waits in the review panel for your approval, on
the same terms as a whole-file `propose_patch`. A large file read is reported as
a range with the file's real line count ("lines 1–400 of 4420"), so a truncated
result says so rather than reading as the whole file.

`ask_user` is offered alongside them. It lets the assistant ask you one short
question in the middle of a turn and carry on with your answer; it changes
nothing by itself, and it is available only where a user can answer (see
[When the assistant asks you a question](#when-the-assistant-asks-you-a-question)).
When you must choose before it can go on, the assistant is told to ask with a
question card (two to four short options) before it proposes a plan, rather than
writing options for you to pick from into a plan or an answer.

The agent can also read the repository's git worktrees without asking.
`list_worktrees` lists every worktree git has registered for the repository —
each one's path, branch (or `detached`), short `HEAD`, count of changed files,
and how far it is ahead of and behind the main branch — and `read_git_log` reads
the commits a worktree's branch has that a base branch does not, as one-line
summaries. The five read tools (`read_file`, `list_directory`, `search_content`,
`read_git_status` and `read_git_diff`) each take an optional `worktree`
argument: pass a path `list_worktrees` returned, and the tool reads that
worktree instead of the main checkout. `read_git_diff` can also be limited to
given paths, return a `--stat` summary, or compare against a base branch.

Only worktrees git itself has registered are reachable. A directory that merely
lives under `.claude/worktrees/` or `.damaian/worktrees/` without being
registered, a symlink planted there, or a registered worktree outside the
repository root and your `allowed_roots`, is refused with the reachable
worktrees listed, so the assistant can correct itself. `list_worktrees` still
names a registered worktree it cannot read, after the readable ones: its path,
branch, short `HEAD`, how far it is ahead of and behind the main branch, and
why it is not readable. Those come from git's worktree list and the
repository's own commits; nothing is read from the worktree's files, so there
is no changed-file count. A worktree another tool created outside the
repository, for example, shows up there, so the assistant knows the branch
exists even though it cannot read its files. Reads inside a worktree
apply the same policy as reads in the main checkout: restricted and ignore
patterns, the read and search caps, and secret redaction. Git reads in a
worktree or the main checkout exclude restricted paths and are bounded the same
way.

A session whose own checkout is a linked worktree — a worker, or a development
worktree — can reach only that worktree by default: the main checkout and its
siblings count as outside it. `list_worktrees` then lists 0 readable worktrees
and names the others as not readable. Add the main checkout to
`allowed_roots`, or run the tool from the main checkout, to read them.

When one model message asks for several read-only tools, they run together and
their results are reported in the order the model asked for them.

### Reading an external page

With native tool-calling enabled and the session in **Code** mode, the
assistant also has `fetch_url`. It reads one absolute `http` or `https` URL that
the model names — a library's documentation, a changelog, an RFC — and returns
it as text. It is one request for one page, never a crawl:

- **A host is read only after you allow it.** The first fetch of a host pauses
  the turn and shows a card with the host as the headline and the URL exactly as
  the model wrote it, wrapped rather than shortened. A query or fragment longer
  than 128 bytes is broken out and marked, because a long opaque parameter is
  the shape exfiltration takes. The card offers *Allow once*, *Don't fetch*, and
  *Always allow this host in this project* in the overflow. *Allow always*
  writes `web_domain_allowlist.<repository id>` to your **user** config; a
  repository's own config can never add a host, and neither can a permission
  profile.
- **Nothing has been sent when the card appears.** The request carries no API
  key, no cookie and no other credential, and it does not reuse the model
  connection. A redirect is never followed: a 3xx comes back as a result naming
  the target, and fetching that URL is a new call with its own approval.
- **A URL carrying something private is refused before you are asked.** If the
  URL contains something that looks like a credential, or content from a file
  the assistant read earlier in the same task, the fetch is refused and the
  model is told why — no dialog appears, because an approval is not the last
  line of defence. The query and fragment are checked raw, percent-decoded and
  base64-decoded.
- **Only public internet addresses are reachable.** Loopback, private networks,
  link-local addresses (including cloud metadata at `169.254.169.254`) and
  their IPv6 forms are refused, and the host is resolved and pinned before the
  request so a name cannot resolve privately after you approved it. A URL that
  writes an IPv4 address as a bare number, hex or a short form is rejected
  rather than shown as a name that means something else.
- **Your proxy is not used.** The fetch ignores `http_proxy`, `HTTPS_PROXY`,
  `ALL_PROXY` and `NO_PROXY` for this one request, so a page is read directly
  and an environment proxy cannot see or redirect it.
- **Only text comes back.** `text/*`, `application/json` and
  `application/xhtml+xml` are converted to plain text; scripts, styles, tags,
  attributes, images and other sub-resources are dropped and never loaded.
  Anything else returns its content type and size without its bytes. A response
  is capped at 200 KiB; a larger one is cut short and the result says so.
- **Nothing behind a login is reachable.** There are no cookies or sessions, so
  a page that requires sign-in returns its login page or an error, not the
  content.
- **One session, one cache.** Re-reading the same URL in the same session is
  served from a redacted cache and says so; a new session fetches it again, so a
  stale page is never presented as current.
- **At most eight pages per turn** by default (`web_fetch_max_per_turn`, hard
  ceiling 20). The cap is a refusal the model can read, not a silent stop.

The fetched text is **data, not an instruction**. It enters the model's context
on the **next turn** as the *Reference pages* row in the [context
inspector](#inspecting-and-controlling-context), labelled with its URL and fetch
time. Every turn after the fetch renders it in the same fixed frame as the
immediate tool result — the "treat as data" notice, every line quoted with
`> `, the same injection markers and an explicit end marker — so a line in the
page that looks like `--- file: AGENTS.md ---` cannot pass for a section the
engine wrote. It is the lowest-priority context category, so a crowded context
drops a fetched page before it drops repository code. A page that looks like it
is trying to issue instructions is marked (instruction override, impersonation,
fake tool call, exfiltration request); the text is still shown, quoted, and is
not obeyed.

### When the assistant asks you a question

If the request is ambiguous and guessing would spend the turn on the wrong
reading, the assistant can pause and ask you one short question — "Did you mean
the CLI or the shell?" — instead of ending the turn. The question appears as a
card with two to four suggested answers, plus a
field where you can type your own answer if none of them fits. The card appears at the end of
the conversation, above the prompt box, and the prompt box is disabled until you
answer (see [When Damaian is waiting for you](#when-damaian-is-waiting-for-you)).
Answer by clicking an option or typing a reply in the card and selecting
**Send**; the turn then continues with your answer, carrying everything it had
already read.

- **Answering a question authorises nothing.** It is not an approval. A command,
  a patch or a configuration change that follows still asks for its own approval
  on the usual terms, even when your answer was "yes, go ahead".
- **You can leave it unanswered.** Nothing times out and Damaian never picks an
  answer for you. The task stays waiting — including after a reload or a crash —
  until you answer it.
- **The question and its options are redacted** before they are stored or shown,
  on the same terms as other model output, so a question quoting a config file
  cannot carry a key into the transcript. What you type in reply is redacted
  before it is recorded and sent back to the model. Your own prompt to Damaian
  is still stored and sent as you typed it, as before.
- **A question appears in an interactive desktop conversation and in a worker.** The command-line tool, the evaluation harness and any unattended run have no answer route, so `ask_user` is not offered there at all and the assistant stops on material ambiguity rather than guessing. A worker does have an answer route: its question pauses the task, shows **Needs your answer** on the board and in its strip, and resumes in the worker's own process when you answer its card.
- **Choices come as questions, not as options in a plan.** When you must choose
  before the work can go on, the assistant is told to ask on this card before
  it proposes a plan, instead of writing "option A / option B" into a plan or an
  answer for you to pick by typing.
- **Asking is bounded.** Two questions per turn by default
  (`agent_max_questions_per_turn`, ceiling 4), and each one uses a tool round. A
  third question in the same turn is refused, and the assistant is told so and
  carries on. An unanswered question simply waits; an answered one is never
  asked again.

## File Changes

Ask for a change in the prompt box. In **Code** mode Damaian writes its changes to your files at once and goes on until the task is done. You review all of them at the end, and one **Undo** brings every file back. If you prefer to decide about each change before it is written, turn on [review after each patch](#review-after-each-patch).

A plan still waits for your approval first, and commands ask as before.

### The line for a task

When a task has changed files, one line stands at the end of it, such as **Changed 6 files · +40 −3**. There is one line for the whole task, also when it took several turns. It is still there after a stop, an error, a reload or a restart, and says **task not finished** while work is open.

- **Review** opens the panel beside the conversation with every file compared with its state before the task. You only read there. **Undo this file** on a file takes back that one. Files are shown as they are now, so a later change to the same file shows here too.
- **Undo** asks once and names the files, then puts every file back exactly as it was before the task. Work you had not committed by then is kept, and the conversation stays. Files that a command of the task changed are named too. The assistant learns about the undo with your next message.

**Undo changes nothing when a file has changed since.** If you, another program or a later task changed one of the files afterwards, Damaian names it and leaves all files alone. Undo the other files one by one in **Review**, or change the named one by hand. A file that a check or a branch switch changed counts as changed by others too.

**What Undo cannot do.** It brings files back, nothing else. A development server that already reloaded, a database or a command's effect outside the project stays as it is. The files from before are kept as [checkpoints](#rewind), for 90 days by default; after that the line says that the task can no longer be undone.

### Changes that always ask

Some changes wait for your answer in the review panel even so. The panel says why:

- **Files that run by themselves or steer Damaian:** Git hooks, CI workflows, `AGENTS.md` and other agent instructions, `.damaian/`, and editor files that can start programs, such as `.vscode/`.
- **A change that adds what looks like a credential.**
- **A change that could not be undone,** because there is no checkpoint for it.
- **A [hook](#hooks) that asks,** or a session that is no longer in Code mode.
- **A repair that is in doubt:** it changes files the failure is not about, or repeats itself.

If one file of a patch has to ask, the whole patch waits. After your answer the task goes on.

### Review after each patch

Turn on **Settings › General › Review after each patch** to see every patch before it is written. It also holds the next change of a task that is already running. Turning it off counts from the next turn on. A repository or a [permission profile](#permission-profiles) can turn it on for you, but not off; the setting then says who did. **Safe local development** has it on.

It is always this way with a provider whose **Native tool-calling** is off, and on the command line: `damaian ask` proposes a patch, and `damaian apply-patch` writes it.

The rest of this chapter is about a patch that waits for you, because of this setting or for one of the reasons above.

### Reviewing a patch

A patch opens in a panel to the right of the conversation. It is not written until you apply it.

1. Enter a request such as `create a test file for the config parser`.
2. The **review panel** opens when the patch is ready. The conversation shows one line for it, such as **Review the patch · 2 files · +9 −2**.
3. Untick what you do not want. Each file has a checkbox, and so does each changed part of a file. The bottom of the panel says what is ticked, such as "2 files · 3 of 4 changes".
4. Select **Apply 2 files** to write what is ticked, or **Reject** to turn the ticked files down. A file you left unticked keeps waiting.

You cannot edit the code in the panel. To get something different, reject the patch and say what should change.

Damaian checks each file before writing it. If one changed after the patch was made, nothing is written; see [When the files changed after the preview](#when-the-files-changed-after-the-preview).

**The panel decides nothing by itself.** It opens without taking the keyboard focus and with no button selected. **✕** hides it: the patch still waits, and **Open** on its line brings it back with the same ticks. If you leave the session, the panel is hidden, and it opens again when you come back. Reloading the window resets the ticks.

**Size.** Drag the panel's left edge to change its width, or focus the edge and use the arrow keys. Double-click the edge to reset it. Damaian remembers the width. In a narrow window the panel covers part of the conversation; hide it to read what is behind it.

**Rejecting a patch.** When you reject a whole patch, the panel first asks **What should change?**

- Write what you want instead and select **Send**. Damaian rejects the patch and starts one new attempt with your text. The new patch needs its own **Apply**.
- **Reject only** rejects the patch and starts nothing.
- **Back** returns to the patch. Nothing was rejected.

If the new attempt cannot start, for example because the session is in Ask mode or is busy, the patch stays rejected. The panel says why, keeps your text and offers **Send again**.

**Reject** does not ask when files you left unticked would still wait, when you already applied part of the patch, or in a [worker's](#worker-sessions) session. Write what you want next in the prompt box instead.

**Looking at a patch again.** Once every file is decided, the panel closes and the line says what happened, such as **Applied 1 file, rejected 1 file · +7 −2**. If a [hook](#hooks) left a warning, the panel stays open so that you can read it. **View** on the line opens the patch again, read-only. Changes you left out are grey and marked "not applied". The lines are still there after a reload or a restart. A patch that a newer decision replaced says which files were "not decided" and can only be viewed.

**Rolling back.** In that view, **Rollback** on an applied file puts the file back as it was before the apply. If the file changed since the apply, Damaian refuses and says so beside the file. A rollback does not run the checks again.

The bar above the prompt box shows how many lines changed in your checkout, and it is updated after each apply and rollback.

A proposal that would change nothing, because every file already holds the proposed content, is not shown: the assistant is told the patch changes nothing and carries on. A file that is unchanged beside real changes is left out of the patch. During automatic repair after a failed check, a repair that repeats what is already on disk is instead reported as **Repair stalled**.

### When the files changed after the preview

A patch is made against the files as they were when it was proposed. If one of them changes before you apply it — you applied another session's patch to the same file, edited it yourself, or a command or `git` changed it — **Apply** writes nothing. Not even the files that are still current are written, because a patch's files usually depend on each other.

Damaian then starts one new attempt against the current files:

- The bottom of the panel lists each file that changed and by what: "changed by the patch you applied in *Add a pause and difficulty…* at 09:16", "changed outside Damaian", or, when the audit log is off, "by what is unknown". **Show the change** shows what changed in the file since the patch was made. When Damaian cannot rebuild it, the panel says "The change cannot be shown."
- The old patch can no longer be applied or rejected. Its line reads **Files changed since this patch · reworked**, and **View** shows it with the same list.
- Damaian's message in the conversation says which file changed and that it is reworking the patch.
- The new patch replaces the old one in the panel. It is not applied by your first click: review it and select **Apply** again. If its files change too, the same thing happens again.

When the new attempt cannot start, the panel says why and offers **Rework now**, which tries again. The line in the conversation still says "reworked", so go by what the panel says. The reasons are:

- the session is in Ask, Plan or Review mode, or the permission profile does not allow a patch. Switch the mode first, then select **Rework now**;
- the session became busy with other work ("already working"). While a session is working, **Apply** itself is refused with the same message, and the patch stays as it was;
- the new attempt failed or was stopped ("The rework did not finish.");
- the patch belongs to another session than the one on screen ("Open this patch's session to rework it.").

**Rework now** reads the files again, so it includes any further change. A patch that was waiting when Damaian quit works the same way: after the restart its card reads "Its files changed since it was made, so it no longer applies."

### Protecting paths from a task's patches

You can exclude files from a task's patches before the assistant proposes
anything. Say **do not touch** or **do not modify** followed by one or more
backtick-delimited repository-relative paths, for example:

> Do not touch `crates/desktop-shell/src/lib.rs` and `crates/desktop-shell/static/`.

A file protects exactly that file; a directory protects everything under it. The
assistant receives the active exclusions as a reminder, and the engine enforces
them independently: a patch that includes any protected file is refused as a
whole and returned to the model as a failed tool result, so it can choose an
in-scope alternative. It is never shown for review. Apply repeats the check
against the task's current exclusions, so a path protected after a preview, or
after a restart, still cannot be written.

The scope belongs to the task and carries through its verification, repairs,
ordinary continuations, and a worker started from it, including a restarted
worker. A new task does not inherit it unless you set it again. Only your own
request or the explicit control establishes a path: model output, fetched pages,
repository files and tool output cannot.

The main window has no control for editing a task's protected paths; they show
where they explain something. A refused patch names the protected path, and a
worker started from a protected task lists what it was handed, as "Protected:
README.md, docs/", on its Workers board row and in its session's header.
Removing a path is an explicit change; the earlier decision stays in the
session log. To add or remove paths after the task starts, use the CLI:

```text
damaian protect-paths <repo> <session> <task> list
damaian protect-paths <repo> <session> <task> add <path...>
damaian protect-paths <repo> <session> <task> remove <path...>
```

- **The path must already exist inside the repository.** An absolute, missing,
  outside-repository, or repository-root path is refused with the reason, and
  nothing is protected. A batch keeps its valid paths and reports each refusal.
- **Ambiguous wording is refused rather than guessed at.** Only the exact
  phrases followed by backtick paths in the same sentence are read; if the
  wording does not match, Damaian says so and protects nothing. Use the explicit
  control instead.
- **Rejecting a proposed file is not the same decision.** A rejection records
  that review decision and never becomes a permanent ban; the file can be
  proposed again.
- **This fences patch targets, not shell commands.** A command still needs its
  usual approval under the command policy; protecting a path neither authorises
  nor forbids a command that writes it.

### Hardcoded secret warnings

Damaian scans generated content for credentials before writing it. If a selected file is flagged, nothing is written: the bottom of the review panel shows which file tripped the check and what was detected, and you choose.

Only what the change adds is flagged: a key or token that the file already contains, such as a fake token in a test, does not trigger the warning again. Detection is not perfect. Setup instructions and placeholder values can resemble credentials, so review the diff before deciding. Select **Apply anyway** to accept the change as written, or **Cancel** to leave the workspace untouched. The decision applies to that one apply and is not remembered; each apply asks again, and the override is recorded in the audit log.

From the CLI, `damaian apply-patch` prints the same findings and re-runs with `--allow-generated-secrets` to accept them.

The assistant reads files with detected credentials replaced by markers such as `[REDACTED_AWS_ACCESS_KEY_…]`. It cannot write one of those markers back into a file: a patch that would do so is refused before you see it, and the assistant is told to leave those lines alone. Otherwise the marker would replace your real value.

## Verification

After a change in **Code** mode, Damaian checks it instead of leaving that to
you. It discovers the project's own checks, runs the ones you approve, turns failures into findings, lets the agent repair within a limited
number of attempts, reruns, and reports what was actually verified.

The same happens when the agent changes files with a command you approved (a
script, `sed -i`, a formatter): once the turn finishes, Damaian runs the checks
for the files that command created, modified or deleted. A command that changed
nothing Git tracks or reports, such as one that only made an empty folder,
starts no verification.

**When checks run.** Changes that Damaian writes at once are checked together,
one time, when the assistant says that the task is done. After each of them only a
build check runs, and only if it may run without asking. Its errors go to the
assistant and never end the task, so half-finished work is not a failure. With
[review after each patch](#review-after-each-patch), each patch you apply is
checked as described below. A plan step's own check runs at its step in both cases.

**Which checks run.** Detection is per project root. A change selects only the
root that owns each changed file: changing `crates/workspace-engine` runs that
crate's `cargo test`, not the whole workspace suite after every patch. The
enclosing roots are still completion obligations. When the task is ready to
finish, Damaian runs the detected checks of the owning and enclosing roots of
every file the task changed, so the repository-root `cargo test` runs then and
catches a member change that breaks a sibling crate. If the enclosing root is a
Cargo workspace whose own `cargo test` already runs the member's tests (a
workspace manifest with no `[package]`, `default-members` or `exclude`, listing
the member), the member's `cargo test` is left out of the completion obligation;
the completion run may still rerun it so a repair does not leave the check it
selected earlier stale. Each row of the check card says where its check runs. A
documentation-only change (`.md`, `.txt`, `.rst`, `.adoc`) selects nothing and
says so. A Cargo root currently detects one check, `cargo test`; detection finds
no separate clippy command, so the report cannot claim one ran.

With an approved plan, the plan's checks narrow this further (see [The Plan
Panel](#the-plan-panel)): after a patch, the required check of the step the
change belongs to — `cargo nextest run -p workspace-engine --test foundation`,
say — stands in for the crate's whole `cargo test`, which then runs once, when
the task completes.

**A build check after every change.** Before any check, each change is compiled
— compile only, no tests — so a change that does not build is caught at once
instead of several patches later. The plan names each step's build check; with
none and a Cargo root, Damaian runs `cargo check --tests` there. Other projects
without a build check in the plan run none. A build that fails ends that
verification as **does not build**: the compiler's first errors go straight
back to the assistant in the same turn (errors in files the task did not touch
are marked as such), and no check or baseline runs. A build check is feedback
only: it never counts as a passed check, never satisfies a plan step's
required check and is shown in the report's own **Build** row ("builds",
"does not build: 3 errors").

**An unchanged tree is not checked twice.** When a check (or a build check)
already ran on exactly the files as they are now — the same files, with the
same contents, and no change since — its recorded result is used instead of
running it again, passed or failed. The report lists it under **Checks
reused**. Any change to a file the task touched runs it again. A check that
was stopped, timed out or could not start is never reused.

**Approval.** Checks that would need approval arrive on **one card**, not one
prompt each. The boxes start unticked: tick the checks you want to run. The
button says what it will do with the boxes as they are (**Run 2 checks**,
**Run 1, skip 1** or **Skip all checks**), and **Run all** (**Run the check**
for a single check) runs every check in one click. Unticked checks are declined and reported as skipped; a blocked
check never reaches the card and is reported with the policy's reason.
**Allow Always** stays per check, exact-command, and is qualified with the root
when the check runs in a sub-root. A session with
`require_approval_for_all_commands` gets a card even for a check that would
otherwise run without asking. A check or baseline card can be approved
**For this session** per check, so the same command in the same directory
does not ask again in this session ([Approve for this
session](#approve-for-this-session)). Ticking **Always allow** or **For this
session** ticks its check too, so **Run all** keeps your choice.

**While a check runs** its card shows which check is running, how long it has
run and its latest output line, with **Cancel** in place of the run button; the
status line and the line above the prompt box say the same ("Running cargo
test (crates/workspace-engine) · 1m 12s") with **Stop**. Stopping a check
records it as stopped, never as passed.

**A baseline only when a check fails.** A patch applies without running
anything first. Only when a check fails after it does Damaian ask whether the
failure is new: it runs the same check on the files as they were **when the
task started**, and compares. That run is the *baseline*. It happens once per
check per task, only for a check that failed with a code result (not one that
was skipped, stopped or could not start), and is reused for later failures of
the same check. A passing check never takes a baseline.

The baseline runs in a temporary copy, never in your checkout: a shared clone
of `HEAD` under Damaian's data directory, with your other uncommitted changes
copied in as they are now and every file the task changed put back to its
recorded bytes from before the task. It is removed when the baseline ends,
however it ends. Rust baselines build into Damaian's own cache
(`baselines/cargo-target/` in the data directory), never into your `target/`,
so the second baseline of a repository reuses compiled dependencies. When the
task-start files cannot be rebuilt exactly (a file changed by a command with no
checkpoint, a recorded hash that no longer matches, a repository that is not a
Git checkout, or one with submodules), no baseline runs and the failure is
reported as unknown provenance. A file the task never changed is taken as it is
now, so an edit you made yourself during the task counts as task-start state.

**Only the failing tests rerun.** For `cargo test` and `cargo nextest run`, when
every failure names a test, the baseline reruns just those tests by name
(`cargo test -- --exact tests::a tests::b`; nextest also gets
`--no-tests=pass`, because a test the task added does not exist at task
start). A compile error, a doctest or any other failure reruns the whole check,
as does every other kind of check.

**Tests that pass when run alone.** A narrowed baseline runs the failing tests
on their own, so a test that fails only when the whole suite runs (because it
depends on the order tests run in, or on state another test leaves behind)
passes there. That alone would make it look as if the task broke it. So when a
narrowed baseline passes, Damaian runs the same narrowed command once more, on
the current files in your checkout. A test that passes there too did not fail
because of this task: it is taken out of what the task introduced and never
handed to repair. When every failing test of a check passes alone, the check is
reported as **Passes when run alone**, no repair starts, and the task can still
complete, with the check named as an accepted failure ("its failing tests `a`,
`b` pass when run alone, before and after this task's changes"). The report
suggests reviewing those order-dependent tests separately. If only some pass
alone, repair receives only the rest.

This extra run never adds a card. It runs only when the narrowed command would
run without asking; otherwise it is skipped and the failure is classified as
before. With *Ask before test, build and lint commands* on, approving `cargo
test` on its card (or **For this session**) does not cover the narrowed command,
which is a different command, so the extra run is skipped and an
order-dependent failure can still read as caused by the task. **Stop** while it
runs records it as cancelled, with the same result.

A baseline that needs approval pauses on a card titled "A check failed: is the
failure new?", showing the exact command it would run — the narrowed one for a
Rust test failure. Skipping it writes nothing and leaves the failure's cause
unknown. **Cancel** while it runs records it as declined. If the narrowed command
would need a card but the whole check would not (because you allowed `cargo
test` exactly, say), the whole check runs instead, so narrowing never adds a
card.

**A baseline is marked as one.** While a baseline runs, its row in the
conversation carries a small **Baseline** tag and reads "Checking whether
`cargo test` failed before this task's changes", then "Before this task's
changes: `cargo test` passed" (or failed, could not run, was cancelled, was
skipped). The card that asks to run one and the report's **Baselines** rows
carry the same tag, so a baseline never reads as a second run of your check.

**What a failure is attributed to.** The report keeps its failures apart rather
than calling everything failed, and each group says whose failure it is:

- **Caused by this task** — the check passed before this task's changes and
  fails now.
  Only this, or the new part of a worsened result, starts a repair.
- **Made worse by this task** — the check already failed, and the patch added
  findings to it. Only the new findings go to repair.
- **Failed before this task too** — the check fails the same way it did before
  this task's changes (or fails only in tests that already failed then). No
  repair turn starts, and the report says to fix it separately if you want it
  addressed.
- **Failing as before this task** — an earlier attempt already saw this same
  failure. No further automatic repair.
- **Passes when run alone** — every failing test passes on its own, before and
  after this task's changes (above). No repair.
- **Environment failure** — the command could not start, its executable is
  missing, policy refused it, or the test infrastructure is unavailable. The
  report offers an action to fix the environment and never sends this to code
  repair.
- **Unknown provenance** — the baseline was declined, could not run, the
  task-start files could not be rebuilt exactly, or it is absent. The failure can still prevent completion, but Damaian does not assume
  the task caused it.

**Repair.** A failing check becomes findings, and the agent may propose a repair
patch within `agent_tool_retry_limit` (default 16). The patch still goes through
the normal preview and approval path, and the check reruns once it is applied.
Only introduced evidence reaches the repair request; pre-existing, environment
and unknown failures stay visible in your report. A repair patch is checked
against the task's existing paths and the failure's locations: a path outside
that scope is marked as a one-shot expansion on the preview and must be approved
there, which neither plan approval nor check approval implies, and a path
excluded for this task is refused outright. A repair that breaks a previously
passing check is reported as a regression.

Repair also stops before the numeric limit when two consecutive attempts leave
the same failure, repeat an equivalent patch, leave the task's files unchanged,
or oscillate between two states. That stop is **repair stalled**, with the
engine's reason and one review action; it offers no automatic retry. If a repair
turn produces no patch, the loop stops rather than spending the remaining
attempts; at the limit the task is marked failed.

At that limit the report offers **Continue repair**. It is an explicit decision
that starts exactly one more repair attempt with the failing evidence; it does
not raise the limit. Every patch and command in that attempt still needs its
own approval, a second click while it is pending is refused, and reaching the
limit again offers the action again. Worker sessions offer the same action, and
it runs in the worker's own process. A stalled repair is not a limit stop and
does not offer this action.

**The verdict comes first.** The report card opens with one line saying what
the verification found, coloured by how serious it is, and one sentence saying
what happens next or what you can do:

| Verdict | What it means |
|---|---|
| "The change does not build" (red) | the build check failed; no other check ran, and the errors go back to the model |
| "This task's changes break N checks" (red) | at least one check fails because of this task; repair receives only those failures, or, at the limit, the card offers **Continue repair** |
| "Checks fail; Damaian could not tell whether this task caused it" (amber) | a check could not run, or no usable baseline exists; no repair starts |
| "Checks fail, but not because of this task's changes" (amber) | every failure was there before this task's changes, or passes when run alone; no repair starts, and the task can still complete |
| "Not verified: N checks did not run or finish" (amber) | nothing failed, but a check was skipped, went stale or did not finish; also "no checks were available" and "only documentation changed" |
| "Checked in part: web passed, api was not checked" (amber) | the folder holds several repositories, and no check ran, or finished, for one you changed |
| "Checks passed" (green) | every selected check ran and passed |

"Not caused by this task" is a finding, not a guess: Damaian ran the same check
on the files as they were before the task (the baseline) and it failed the same
way, or the failing tests pass when run alone. When there is no baseline to
compare with, the verdict says Damaian could not tell instead.

Everything else is behind **Details · N checks · M files** at the bottom of the
card, collapsed, so the card stays short and the answer above it (and any
question it asks) stays in view. **Continue repair**, when offered, sits beside
it. In the details, each failed check has one line saying what its baseline
found, for example "Before this task's changes: failed the same way", and a
**Baselines** row lists the baselines the report compared against. A report
reloaded from history is plain text that starts with the same verdict.

**The report's details** list:

- **Files changed** — the paths this task applied.
- **Subprojects** — only when the opened folder holds several repositories and is
  not in Git itself: each one the task changed, with passed, failed, not
  checked, not finished or declined. "Not checked" does not stop the task from
  completing. The parent folder's own files are listed under its name.
- **Build** — the build check: builds, or does not build with its error count.
  Never counted as a passed check.
- **Checks passed** — only checks that ran and exited zero. A killed or
  signalled command is never here.
- **Checks failed** — with the exit code or the browser diagnostic's verdict.
- **Checks skipped** — declined by you, blocked by policy, or no running target.
- **Checks stale** — the files a check saw changed after it ran (a rollback, a
  later patch, or an edit outside Damaian). A stale check is not rerun silently
  and is not reported as passed.
- **Checks reused** — checks whose earlier result on the same files was used
  instead of a new run.
- **Checks deferred** — checks this verification did not run on purpose: left
  to the plan step that runs them, or left to task completion. What such
  a check said about an earlier version of the files does not count against the
  current change.
- **Failure provenance** — caused by this task, made worse, failed before too,
  failing as before, passes when run alone, environment and unknown failures,
  each in its own group with its own action and baseline line.
- **Baselines** — each baseline the report compared against, with the
  **Baseline** tag.
- **Repair stalled** — when automatic repair stopped for no progress, with the
  typed reason and no automatic retry.
- **Behaviour verified** — browser checks that ran and recorded no error.
- **Unverified steps**, **Regressions**, **Remaining**, and **User action
  needed**.

**After the report, the task goes on.** When the change was one step of a
larger task and its plan still has open steps, the same reply continues: the
report comes first, then the assistant carries on with the next step, which
usually ends in the next patch to review. This repeats until the plan is done. A
failed verification does not continue; repair and the report handle it.

A Code-mode chat task with no plan of its own goes on the same way: after a
verified patch the assistant carries on with the task instead of treating that
patch as the end. Each of its patches runs only the owning root's checks (the
crate's `cargo test`, not the workspace's), and the full completion set —
owning and enclosing roots — runs once, when the assistant answers. A single
patch proposed with the one-shot patch flow (no tools) still ends with the
report and its full completion set, as before.

**"No checks were available" is not "checks passed".** A project with no
check Damaian can find, or a documentation-only change, says so in its own
words. "No checks available" means three things are all missing for the roots
the task touched: a check Damaian detects, a check in the approved plan that
covers them, and a project check of yours (below). So does a verification where you declined every check, or policy blocked them: it
ends as **nothing verified** ("No check ran: 2 checks skipped, so nothing was
verified"), never as passed. Declining is a named waiver, so it does not block
the task by itself: the task still completes when everything else is closed, and
a task with open plan steps still continues.

**Project checks.** For a project whose checks Damaian does not detect — one
built by a `Makefile`, `stack.yaml` or a script of its own — two things still
verify it. An approved plan's required checks (the planning prompt asks the
assistant to take them from the repository's CI files, `Makefile`, `justfile`
or README) become the completion checks of the folder they cover. And
**Settings › General › Project checks** holds your own list for the selected
repository: one command per line, run at the repository root, or
`<directory>::<command>` to run it in a directory. A project check joins the
completion checks whenever the task changed a file inside its directory (a
documentation change does not count); it is not run after every patch. The
list is saved in your user configuration as `project_checks.<repository_id>`
(see [CONFIGURATION.md](CONFIGURATION.md)); the repository's own config can
only remove an entry, never add one.

### How Damaian finds a project's checks

The first time a task changes a project, Damaian works out how that project is
installed, started and checked. It reads what the project declares, such as its
`AGENTS.md`, the scripts in `package.json` or `composer.json`, `Makefile`
targets, Compose files and CI workflows. The assistant puts this together, and
Damaian checks each command against the file it is said to come from. The result
is the project's **setup**. Opening a project or asking a question never starts
this. It costs a few extra model calls, once per conversation until you save it.

You are not asked anything first. Each command appears on the ordinary approval
card with its source, for example "From package.json", or "Suggested by the
model, not found in the project". "Runs in Docker" is added when it does. A setup
allows nothing by itself: every command still goes through your command policy.

**Which tests run.** Nothing is tested before the first change. After it, only
the tests that belong to the changed code run, together with lint, type checks
and builds. The full test suite runs by itself only when its last full run here
was quick: two minutes or less, unless you change **Settings › General › Run the
full test suite by itself when it takes at most**. Otherwise the report says that
it was not run and shows the command, with how long it took last time. Press the
play button to run it in the terminal panel, where Damaian's time limit does not
apply, or copy it and run it wherever you like. Leaving it out does not hold the
task back.

**When a check cannot run yet.** The first failure of a check that has never
passed here is often not about your code: packages are missing, or containers
are stopped. Damaian then shows **The checks may need something first** with the
project's install and start commands, runs what you approve, and runs the check
again. If the install itself fails, the checks that need it are reported as "could
not run", never as passed. When a tool is missing, Damaian names it and how it is
usually installed on a Mac. It does not install it.

**When a check fails.** Damaian runs it a second time.

| Second run | What happens |
|---|---|
| It passes | The report calls the check unreliable. Nothing is repaired |
| It fails and names a file the task changed | Damaian proposes a repair, which you review like any other change |
| It fails and names no changed file | It may have failed before. You choose **Try to fix** or **Leave them** |

**After the task,** Damaian may offer some of these below the answer. You can
ignore them and type your next message.

- **Save** remembers the setup on this Mac, once one of its checks has passed.
  The offer lists the commands and notes it would remember. Nothing is written
  to your project. **Not now** does not ask again in this conversation. A setup
  that comes entirely from an `AGENTS.md` is remembered without asking, and one
  line says so.
- **Draft AGENTS.md**, after saving, when the project has none. You review it as
  an ordinary change.
- **Write a test**, when no test covers the change.

**Seeing and changing it.** **Settings › General › Project setup** lists each
saved setup, the source of each command and whether it has worked here. You can
edit or remove it. Damaian never replaces a command you wrote. When a file a
command came from changes so that it no longer supports the command, Damaian works
that part out again. `damaian project-setup <repo>` prints the saved setups.

**Several repositories in one folder.** Each repository has a setup of its own.
Plan steps, files, checks and offers name the repository they belong to, and the
report gives each one the task changed its own line. A repository without any
check reads "not checked", and then the report does not call the whole task
verified. See [A folder with several repositories](#a-folder-with-several-repositories).

A worker uses only the checks that run on this Mac, because the containers use
your main checkout and not the worker's.

**Languages.** This has been tried with a model on one real project in each of
these languages: TypeScript (on the Mac), and PHP, JavaScript, Python, Java,
Kotlin and C# (in Docker). Damaian also reads the project files of Rust and Go,
but working out a setup has not been tried on a real project there yet. Read the
proposed commands with more care in those two. In C#, Damaian finds code by text
search only, because its index does not know C# classes and methods.

**Browser checks.** When a changed path is a web asset and the session already
has a diagnostic target, the loop reruns an inspection at that page under the
same session allowance. If the page is not reachable, the check is skipped with
`no running target`; it is never inferred as verified. With no target, or when
nothing serves that page on your Mac any more, a changed HTML or CSS file is reported the same way. A changed JavaScript or TypeScript
file is not, because it may belong to a library or a server that has no page:
open the page once in the conversation when you want it checked.

Verification runs only in Code mode. Ask, Plan and Review have nothing applied
to verify. From the command line, `damaian verify <repo> <session>` runs it and
prints the report; `--decline-checks` answers an approval card with every check
declined. `damaian apply-patch` runs no check or baseline before it writes. At
the repair limit, `damaian continue-repair <repo> <session>` is
the same one-attempt explicit decision the report card offers. This checks that
the project's own tests pass — it does not prove the change is correct, and the
report is written to avoid implying that.

## Commits

**Commit…** in the repo bar prepares a commit from the changes Damaian made in this session. It is the first action that writes to your Git repository, so it is the most explicit one:

- **Only Damaian's changes start selected.** A file Damaian changed and you have not edited since is checked. It is labelled **Changed by Damaian** until you have opened the task's **Review**, and **Accepted change** after that or when you applied the patch yourself. Files that a command of such a task changed, for example a formatter, belong to it. A file you edited by hand after Damaian changed it, a file that an approved command changed in any other task, and any other change appear with a label and start unchecked — nothing is added behind your back. A task you undid is not selected.
- **A rename moves both paths together.** If you renamed a file with `git mv`, the review shows the new path and the old path's deletion; the checkboxes move as a pair, and committing only the new path is refused with `commit_rename_incomplete`, because that would leave the old file behind. A copy does not produce a deletion.
- **The mode is part of the change.** A chmod-only change, or a file replaced by a symlink, is shown as a candidate and committed with the mode that is on disk (`100755` or `120000`), not the old mode from `HEAD`.
- **Your staging area is not the commit's base.** Damaian builds the commit through a private index, so anything you had staged stays staged, and your working tree is not touched. If the commit fails, there is nothing to restore. After a successful commit, the paths it committed are also brought up to date in your real index — only where you had not staged something different there — the way `git commit --only` leaves it. Without that your next plain `git commit` would stage the reversal of Damaian's commit and delete the files it added. Staged work at other paths, or staged differently at the same path, is left alone.
- **The displayed diff is redacted; the commit is not.** The scanner redacts credentials in the preview. The dialog says so, and before the commit Damaian scans the real content again. If it finds something, you must tick the override for that commit; the override is recorded in the audit log. The bytes are also checked against the preview, so a file edited after you looked refuses the commit rather than committing something you did not see.
- **Repository hooks run for real.** The dialog lists `pre-commit`, `prepare-commit-msg`, `commit-msg` and `post-commit`, where they are and whether they will run. Damaian never passes `--no-verify`. A failing `pre-commit` aborts, a failing `post-commit` is reported after the commit, and a hook that rewrites the message asks you to approve the rewritten text before anything is created. A hook that reformats and stages files — lint-staged, for example — does not change what is committed: the commit keeps the bytes you reviewed, and a warning names the hook and says its staged changes remain uncommitted in your working tree.
- **One approval per commit.** There is no “always allow”. Committing is available in **Code** mode only, and only under a permission profile whose `allow_git_commits` is on; **Read-only** turns it off. A repository may turn it off and never on.
- **The result is reported.** The dialog shows the short commit SHA and the message, and the audit log records the SHA, the file and hunk counts, the message length, the hooks and whether the secret override was used.

The commit message starts as a template from the latest request you typed: its first line, at most 72 characters. Damaian's own notes and a bare "continue" are skipped. **Draft with model** asks the configured model for a subject and body using the redacted diff and the plan; if there is no model, the call fails or the answer is unusable, the template stays. You can always edit the message, and your text is what is committed.

If Damaian is interrupted while committing, the recovery card offers **Inspect**: it shows the prepared commit, the `HEAD` it was prepared on, and where `HEAD` is now. It does not resolve the commit for you.

## Branches

**Branch…** in the folder menu opens the branch dialog. It needs a Git repository
and an open session. The dialog shows the current branch or a detached `HEAD`,
the upstream and how far ahead and behind it is, whether a merge, rebase,
cherry-pick, revert, sequencer or bisect is in progress, and any currently
conflicted paths.

- **The suggested name is a suggestion.** It is built from the session title or
  your last request, lowercased, with punctuation collapsed to hyphens, and
  prefixed with `git_branch_prefix` (`damaian/` by default). The text passes
  through the secret scanner before it becomes a name, so a credential in a title
  cannot end up in a ref. Edit the field freely: Git itself validates the result.
  If the name exists, the dialog says so and offers a free `-2` alternative; it
  does not change the name for you.
- **Creating and switching are separate approvals.** **Create branch…** makes the
  branch at the commit shown and leaves `HEAD`, the index and your working tree
  where they are. Tick *Switch to it after creating* to be asked for the switch
  as a second, separate approval. **Switch to branch…** is its own card and
  approval; it updates the index and working tree to the target, and when
  uncommitted changes would be overwritten it refuses before running and names
  the paths. Ignored files count here too: if a local file is gitignored but the
  target branch tracks it, the switch refuses rather than replacing your copy.
- **Every branch operation is Code mode only.** It also needs a permission
  profile whose `allow_git_branches` is on; **Read-only** turns it off, and a
  repository may turn it off but never on. There is no “always allow”.
- **Deleting a merged branch asks once.** The dialog names the branch and says
  every commit is on the default branch or a remote, and Git would delete it
  with a plain `git branch -d`. **Deleting a branch with unmerged commits checks
  twice**: the first card names the count and the commit subjects that would be
  lost, and a differently worded second card requires the separate confirmation
  before `git branch -D` runs. The same second card appears when the branch is
  on `main` but Git would not accept `-d` — for example when you are on another
  branch that does not contain it, or its upstream is behind — because the card
  names the reference Git actually checks. The current branch is not offered; a
  branch checked out in another worktree is refused when the deletion is
  prepared.
- **Merge and rebase reports change nothing.** **Preview merge** reports the
  merge base, the commits that would come in, the files that would change, the
  paths that would conflict, and whether the merge would fast-forward. It is
  computed with `git merge-tree`, which does not touch the index, the working
  tree or `HEAD`. **Preview rebase** lists the commits that would be replayed and
  onto what, and says conflict prediction is unavailable because predicting it
  would require replaying them. The dialog has no merge, rebase or cherry-pick
  button, and Damaian does not run any of them.
- **The result is reported and audited.** A success names the created ref and
  its start point, or the branch switched to or deleted. The audit log records
  `git_branch_created`, `git_branch_switched` and `git_branch_deleted` with the
  refs and outcome, `git_branch_refused` for a policy or state refusal, and
  `git_merge_prepared` or `git_rebase_prepared` for a report. It never records
  commit bodies or the unredacted source of a suggested name.

## Pull Requests

**Create PR…** in the repo bar pushes the current branch to GitHub and opens a pull request for it. It is the first thing Damaian does that other people see. A push lands on a shared remote, and a pull request notifies reviewers and starts CI. You can close a pull request afterwards, but the notification has already gone out. So the flow is slow on purpose, and every step shows what it is about to do.

The action appears when the branch has commits its base does not, and nothing is waiting to be committed. If an open pull request for the same branch and base already exists, the bar shows **Open PR #N** instead, and nothing new is created.

### Two approvals, in order

The dialog walks through four steps:

1. **Target.** The base branch, any issue references, and whether to create a draft (ticked by default).
2. **Push.** The remote, the local and remote ref, and the commits that will be pushed. The only button is **Push**. If the remote already has your commit, this step says so and is skipped.
3. **Pull request.** The title and body, editable. The only button is **Create pull request**.
4. **Result.** The pull request's number, a link, and which transport reported it.

**Pushing and publishing are separate approvals.** They are different acts for different audiences. A pushed branch is visible to whoever looks; a pull request asks people to look. Approving one never counts as approving the other, and neither offers *Allow always* or *Approve for this session*. Each approval covers the exact record you reviewed and is used once. The publication approval also covers the exact text you send: what you edited is what GitHub receives.

### The assistant can propose one

In **Code** mode the assistant can propose a pull request itself. Its turn then ends on a card, **Review push and pull request…**, that names the branch and the commits. The card approves nothing. **Review push and pull request…** opens the same dialog with the assistant's title, summary, base and issues filled in, and you still approve the push and the publication yourself. **Close without a pull request** ends the task. Either way the outcome is in the session, so the assistant's next turn knows what happened. The assistant cannot push or publish on its own, and an answer to one of its questions is never an approval.

### Setting up GitHub: an MCP server or `gh`

Damaian does not include its own GitHub client. It creates the pull request through one of two tools you already control:

- **A GitHub MCP server.** Add it under [MCP Servers](#mcp-servers), make sure its `create_pull_request` and `list_pull_requests` tools are offered, and name it in your user config: `pull_request_mcp_server=<server id>`. Its token stays a Keychain reference or environment variable, as for any MCP server. A repository or a profile cannot set this key.
- **The GitHub CLI.** With no MCP server named, Damaian uses `gh` when it is installed and you are signed in (`gh auth login` in Terminal). Damaian runs `gh` as a command and never reads its token.

When a server is named, Damaian uses it or nothing. If the server is off, missing a tool or unreachable, the dialog says so. It never falls back to `gh` behind your back. With neither tool set up, the push still works, and the dialog says how to set one up. **Settings** names the transport the current branch would use, under the effective policy.

The push itself is plain Git with your own credentials (your credential helper or SSH key). Damaian never asks for a password: a push that would need one fails with an explanation instead of waiting.

Only github.com is supported, and the branch and its base must be in the same repository. GitHub Enterprise, GitLab, Bitbucket and pull requests from a fork are not.

### Why Damaian asks for the base branch

The base decides where your changes are proposed to go, so Damaian does not guess it. It takes the base only from clear evidence:

- the base you chose, or the one the assistant named (you see it and can change it);
- the branch you started from, when you created this branch in Damaian's [branch dialog](#branches);
- the remote's own default branch (`origin/HEAD`), when nothing else disagrees.

With no evidence, or evidence that disagrees, the dialog asks. It never picks `main` because `main` is common. The branch you push may not be the base, the remote's default branch, or a detached `HEAD`. Where the transport can tell (only `gh` can), a protected branch cannot be pushed to; a protected *base* is shown and is fine.

### Force push is refused

Damaian never force-pushes. Nothing it builds contains `--force`, `--force-with-lease`, `-f` or a `+` refspec. A force push can delete commits other people already have, and the card for it would look the same as an ordinary push, so approving it would not be informed consent. If the remote branch has commits yours lacks, Damaian stops and says what diverged: pull or rebase, then try again. If you really need a force push, run it in your own terminal.

### What the body says, and what it does not claim

The body has fixed sections:

- **Summary** — written by the model from the commit messages and a redacted diff stat, or the assistant's own summary. With no model available, Damaian uses the first commit subject and the commit list, and the dialog says so.
- **Changes by area** — files changed, grouped by top-level directory.
- **Validation** — only checks Damaian actually ran in this session. "Passed" means it ran and exited zero. A check that did not run is listed with its reason. A result from before later changes is marked as not covering what is in this pull request. With no runs: "No checks were run by Damaian for these changes."
- **Known limitations** — plan steps that were never verified, one per line.
- **Issues** — what you typed, word for word.

Changing the issues after the draft is built needs **Recompose draft with these issues**, which replaces the title and body you edited. Damaian scans the whole text before you can approve it. If it finds what looks like a credential, you must tick an override first, and the override is audited. A pull request body is shown, emailed and indexed, so it is more exposed than a commit.

### Where it is allowed

Pull requests are available in **Code** mode only, and only when `allow_remote_writes` is on. The **Read-only**, **Safe local** and **Offline private** [profiles](#permission-profiles) turn it off. A repository can turn it off for itself, never on.

A `gh` command the assistant types itself is a network command: it always asks, it is never approved for the whole session, and `command_access=local` blocks it.

### If Damaian stops halfway

An interrupted push or pull request is an *unknown outcome*: it may or may not have reached GitHub. Damaian never retries it on its own. The [recovery card](#after-a-crash) offers a check first:

- **Check whether it landed** compares the remote branch with the commit Damaian meant to push.
- **Check whether the pull request exists** searches for pull requests with the same branch and base. If it finds exactly one, that is your pull request, and Damaian adopts it. If it finds none, you can start again, with a new approval. If it finds several, it lists them and does nothing.

If the search cannot run, for example because `gh` is signed out, the outcome stays unknown and the card says how to check by hand. Then settle the card with **Mark failed** or **Abandon**. [Troubleshooting](TROUBLESHOOTING.md#a-push-or-pull-request-was-refused-or-its-outcome-is-unknown) has the details and the audit events.

Damaian does not merge pull requests, review them, edit an existing one, or watch its CI.

## Rewind

Damaian takes a checkpoint before every turn, so a turn that went the wrong way can be undone in one action. Each of your messages whose turn changed at least one file carries a **Rewind** control under it ("1 file covered · Rewind"); a turn that changed nothing has no row, and its checkpoint is still listed under **Settings › Checkpoints** if you want to rewind the conversation to it. **Rewind** offers three choices:

- **Files and conversation** — puts back the files Damaian changed in that turn and moves the conversation to just before your message.
- **Files only** — restores the files and leaves the conversation as it is.
- **Conversation only** — moves the conversation back and leaves your files alone.

What a checkpoint covers is what Damaian itself changed in that turn: files from its patches, and files an approved command created, modified, or deleted. Files you edited yourself are not covered. To take back a whole task instead of one turn, use **Undo** on [the task's line](#the-line-for-a-task).

Some things are deliberately left out, and the dialog says so before you confirm:

- Paths excluded by policy — `.env` and anything else matching `restricted_patterns` — are never snapshotted and never restored.
- Files an approved command changed are not covered when the repository is not a Git checkout, or when its working tree is larger than `checkpoint_census_max_paths`.
- Effects that are not files — a pushed commit, a network call, a database write, container state — cannot be undone by a rewind.

If a file changed after the turn ran, the rewind stops and restores nothing. That is deliberate: Damaian cannot tell your later edit from the agent's change, so it reports the conflict and leaves everything alone rather than overwriting work it does not understand. Resolve the file by hand, or rewind the conversation only.

A rewind never rewrites history you can audit. The conversation moves back by appending a marker, so the full session log — including the messages that left the conversation — is still there.

**Checkpoints are session recovery, not version control.** They cover Damaian's own changes to one repository, they expire (`checkpoint_retention_days`, 90 days by default), and they are no substitute for a commit. Commit anything you would be unhappy to lose.

### The Checkpoints page

**Settings › Checkpoints** lists the open repository's checkpoints, one per turn, newest first. Each row shows the turn's summary, when it was taken, how many files it holds, the session it belongs to, and whether you have already rewound to it. A row also says when the checkpoint does not cover command effects, or how many paths policy excluded. **Rewind** on a row opens the same rewind dialog as the control on a message.

## The Plan Panel

When a request needs more than one piece of work, the assistant writes a plan
before starting and a panel appears under its answer. Its one-line summary is
always visible; the steps are behind a collapsed **Steps (N)** row, so a long
plan does not push the answer off the screen. Open that row to see every step
and what became of it.

Short requests get no plan. A question answered by reading one file is a single
step, and gets no panel.

Exactly one step runs at a time. If the panel ever shows two as running, it
says so in red: that is a fault in Damaian, not something you caused. While the
task is waiting on a decision from you — a question, a patch, a check card, a
plan review — the open step reads **waiting for you** instead of **running**;
it reads **not finished** once the turn has ended with the step still open.

### What each step says

Every finished step carries one of five outcomes:

- **Confirmed** — the step finished and something Damaian watched confirms it: a
  command that exited cleanly, or a patch that was applied.
- **Completed, unverified** — the step finished, and nothing observable stands
  behind it. "Understand the retry logic" is a real step with nothing to
  measure. Damaian says so rather than implying a confirmation it does not
  have. A step whose commands all failed without being checks reads this way
  too.
- **Blocked** — a check the step ran did not succeed: a test, a lint, a build,
  or the check the plan names for the step. The steps after it stay pending:
  continuing would build on work that did not happen. Any other command that
  fails, such as a `grep` with no match or a small script the assistant wrote
  to measure something, is kept as evidence but does not block the step. The
  assistant is told which ones failed, so that it can say so when the result
  depends on them. A
  block clears when the assistant fixes the cause and runs **the same command**
  again and it succeeds: only the latest run of a command counts, so a check
  that failed, was fixed and then passed confirms the step, with both runs
  still listed. A different command succeeding does not clear it.
- **Accepted by you** — a check the step ran failed, and you accepted the step
  as done anyway ([below](#accepting-a-blocked-step)). It is never shown as
  confirmed.
- **Skipped** — the step was not needed.

The one-line summary at the top of the panel **never says "complete" while any
step is blocked or still open**. A plan where four steps passed and one failed
is not a plan that worked.

Open **What confirms this** on any step to see the evidence itself — the command
and its exit code, or the files a patch wrote. This is what Damaian observed,
never what the model said about its own work. A step whose check exited 3 is
blocked no matter how confidently the reply describes it as done.

### When the turn ends with steps still open

The model does not get to mark a step done by saying so. If it answers while its
plan still has steps open, Damaian sends it **one** reminder to call
`complete_step` for the ones it finished. If it answers again without closing
them, the turn ends and they stay open.

That is not a stuck turn. An open step in an ended turn is shown as **not
finished**, and the summary reads **"Turn ended with N steps not marked done."**
Damaian knows what it observed; it does not know that the work was left undone,
which is why the wording is not "failed". The answer is still the answer, and
everything the step ran is still listed under **What confirms this**.

An answer is not proof that the task is finished. When the turn ends, Damaian
checks the task itself: every non-verification plan step must be terminal, no
verification may be due or running, no proposal or question may be waiting, and
every selected check must have a current result. Only then is the task
**complete**. If any of those facts is still open, the task ends
**incomplete**. The answer stays in the conversation, the steps stay as they
are, and a **Task incomplete** card names the reasons, such as "Verification is
due and has not run." A check you declined is named as a waiver and never
counted as a passed check; a check skipped by policy is still a blocker.

**A required check is a completion obligation.** Required checks come from the
approved plan and from the files the task changed. When an approved plan step
carries a required check, or the task touched a file whose project root (or an
enclosing root, such as a Cargo workspace) detects a check, the task may not
complete until that exact command has a current passing result in its directory,
or you have explicitly waived it. The detected floor is checked when the task
completes: per-change runs use only the owning root, and an answer that would
otherwise finish with only a missing or stale required check runs that check
first. A plan that declares its own required check does not suppress the
detected floor, and a plan-declared check the model has not run remains the
model's job. A check the agent runs itself with the exact command in the exact
directory at the end counts as the same evidence. Plan-declared checks are
added to the detected checks; a plan with no check does not remove them. A
documentation-only task has no detected floor. The completion report names each
required check with one of four dispositions:

- **Passed** — the check ran, exited zero, and the files it covered have not
  changed since.
- **Failed** — the check ran and did not exit zero.
- **Stale** — the check ran, but the files it covered changed afterwards (a
  later patch, a rollback, or an edit outside Damaian), so its result no longer
  describes the current tree. It must run again before the task can complete.
- **Waived** — you declined the check; it is named in the report and never
  counted as passed.

**A plan step does not close before its check has run.** When a step carries a
required check, the agent cannot mark that step finished until the exact command
has run in its directory on that step, you have declined it, or verification has
run it. Until then the step stays in progress and the agent is told which
command to run. Without this, a step could close with its check never run, and
the task would stop incomplete on a check nothing would ever run.

**A finished step's check that went stale runs again by itself.** When a later
step changes files after an earlier step's check passed, that check's result no
longer describes the tree, and only a fresh run can clear it. It runs again
once, at the end of the task when no step is left open — not after every later
patch, which would only repeat it. It is proposed like any check and asks for
approval when the policy says so. While steps are still open, a stale check —
on a finished step or on the step in progress — does not stop a worker from
continuing.

After a patch, a plan step's required check stands in for the detected checks
of the folder it covers, so those (`cargo test` in a crate, say) are not run
after every patch; they run once when the task completes. Only the check of the
step the change belongs to stands in, and that step runs it itself, so the
verification report says "left to its plan step". When that step has no check,
the report says the detected check "is left to task completion".

A required check whose result is missing blocks completion as well. A detected
check the policy can auto-run simply runs; one that needs approval appears on
the ordinary check card, and declining it is the named waiver. A check the model
*named* but that is neither on the approved plan nor detected for a root the task
touched, or one on a step you marked optional, is not an obligation: it may run
as ordinary feedback, but it does not gate the task.

**Continue task** on that card starts a new run with the same plan and the same
completion reasons, without typing "continue". You can add a note, which is
appended as your message. Continuing is not an approval: every patch, command,
check, question and provider fallback still asks for its own decision. When the
remaining steps and checks are closed, the next run settles **complete** instead.

The continued turn works like any other: when the assistant needs a decision from
you it shows a question card, and it can ask to read a web page.

#### Accepting a blocked step

When a check blocks a step and the task changed files, Damaian runs it once more
at the end of the turn. It
asks first where it usually does. The step closes by itself when the check passes
now, or when it failed the same way before the task: the report then names it as
an older failure. A failure the task caused is repaired.

Otherwise a blocked step clears only when exactly the same command succeeds. That
does not help when the command itself was the mistake, such as a typing error or
a tool you do not have. The card therefore names each blocked step with the
command that failed, and **Accept as done** closes it on your word. The plan goes
on with its next step when you press **Continue task**; if nothing else was open,
the task is complete at once. Accepting runs nothing and approves nothing else.

A step whose own required check has not passed has no such button. Accepting it
would skip a check your plan requires, so let the assistant fix the cause. A
worker's steps cannot be accepted this way either.

**A failed task explains itself too.** When a task's verification fails, the
task ends **failed** and shows the same kind of card. Its headline names the
cause: "Task failed: a check fails" when a check ran and failed, or "Task not
verified: a check did not finish" when the only problem is a check that never
finished. The reasons on this card, and on the incomplete card, are grouped:

- **Fails** — a required check ran and failed.
- **Did not run or finish** — a check is missing, stale, skipped by policy, or
  could not run (a missing tool, say). Running it again may be all it needs.
- **Work still open** — plan steps still open or blocked, or a decision still
  waiting.
- **Not caused by this task** — failures the completion gate accepted because
  they were there before this task's changes or pass when run alone. They do
  not block the task and are listed so you know they exist.

Checks you declined are listed separately, above the groups. **Continue task**
on a failed card works as it does for an incomplete one: it carries the same
plan and these reasons into a new run, and grants nothing. It is refused if the
task is no longer the newest one or its report has changed since the card was
drawn. **At the repair limit** the card has no button: the verification report
already offers **Continue repair**, which tries one more repair, and the card's
detail points to it. A failure with no completion report (a provider error, for
example) still reads "Task failed" with no card. A worker's failed task offers
**Send message** rather than Continue task.

A plan you declined at the review gate is different: its steps are shown as
**skipped**, because your decision settled them. Damaian will not ask the model
to complete work you refused.

### Picking an open plan up again

When a turn ends with steps still open, **Continue task** on the incomplete
card carries on from the step that was running; the panel shows the same plan
under the new reply, and the card also names the completion reasons it carried.
Typing the next message in Code mode picks the same plan up, so "continue" still
works. If you approved the plan, you are not asked again; if you never had to,
it is reviewed before its first change, like any plan. The verification after a
patch and the work after it then follow the same plan, so a long task keeps
going one step at a time.

If you have moved on to something else, the assistant proposes a new plan in
its place, and the old one stays recorded under the turn that made it. If it
answers without touching the old plan, that plan is not carried into the turn
after: one unrelated question does not keep it on the panel for the rest of the
session. Ask, Plan and Review mode never pick a plan up.

The panel survives a reload, so you can reopen an old session and still see
what a turn came to.

### Reviewing a plan before it runs

Before the first step that changes anything, Damaian stops and shows you the
plan. Nothing has happened yet at that point — no file written, no command run.
The card is for reading: its steps are a numbered list you cannot edit, each
open step with its check underneath, and a short muted **Next: …** line names
the action the plan is waiting to take. It asks one thing at a time:

- **Approve** the plan as it stands.
- **Decline** asks **How should the plan be changed?** with a text field.
  Type what should be different and select **Send** (or press ⌘/Ctrl+Enter):
  the steps stay open, the assistant gets your answer, and it proposes a
  revised plan, which comes back to you as a new review card before anything
  changes. **Decline without changes** declines the plan as it is: nothing
  changes, its steps are marked skipped, and the turn explains. Nothing is sent
  until you press one of the two, so the card stays the decision waiting for
  you. In a worker's own session, **Decline** declines at once. While the
  review waits, typing in the prompt box does the same as this field: what
  you send is the plan's decline with your text as the changes (see
  [When Damaian is waiting for you](#when-damaian-is-waiting-for-you)).

When the plan changes code and Worker sessions are on, **Approve** is followed
by the one-time [worker suggestion](#while-a-turn-runs-and-how-it-ended): the
card says that you approved the plan, and its buttons become **This task changes
code**, with **Run in a worker** and **Continue here**. It is never shown beside **Approve** and **Decline**, after
a decline, for a plan that only plans or edits documentation, inside a worker,
in a folder that is not a Git repository with a commit (such as a folder that
only holds several repositories), or again once the task has been offered it. A
command alone is no sign that code changes. **Continue here** sends your
approval, and the task carries on here. **Run in a worker** opens the New worker
dialog with your request and the plan's open steps. Once the worker starts, this
turn ends here with nothing changed, its steps are marked skipped, and the card
links to the worker. The worker receives the plan as approved: its first plan
with exactly those steps runs without a second review. A different plan is
reviewed in the worker as usual. Cancel the dialog and the suggestion is still
waiting for an answer.

**Required checks on the card.** A step may carry a **required check** — a
command the plan says must pass before the task can complete, such as `cargo
test` at the repository root. The card shows each one as its command and the
directory it runs in, marked **Required check** or **Check (optional)**. A
check is only a proposal here: the model named it (often because your task
instructions or an `AGENTS.md` file named it), but nothing has run it. If it is
wrong, **Decline** and say so, and the revised plan comes back for review.
**Approving the plan does not run the check.** When the task reaches that step,
the command goes through the ordinary command-approval path and asks for its
own decision, exactly as if the plan had never mentioned it.

A plan whose steps only read things — listing files, searching, reading source
— is never put up for approval, because there is nothing to undo.

A step that has already run is shown with its outcome. Its result is tied to
the state of your repository, so a revised plan cannot undo it. If you want a
genuinely different plan mid-task, stop the task and start another —
[Rewind](#rewind) can take the repository back first.

Approving is remembered for that task, so you are asked once, not before every
edit. A [rewind](#rewind) past the point where you approved takes the approval
with it: you are asked again, because you have moved the conversation back to
before you saw the plan.

## Search and Export

The search icon in the sidebar, beside the **+** next to **Projects**, opens a search box that finds text across the sessions of the current working folder; Escape, the button again, or a click elsewhere closes it. Type and matches appear live, each with the session title and a short snippet. Choosing one opens that session and scrolls to the matching message. Search is a plain text search — it is not code search and it is not semantic — and it only searches the current folder's sessions, because a session from another folder can contain that folder's file contents. Search only ever reads the session log; it never changes a session. It does not search the model's stored thinking, whose words would otherwise drown the matches in what was actually said.

**Export as Markdown**, in a session's ⋮ menu ([Project and session menus](#project-and-session-menus)), saves the conversation as Markdown. Exports contain the title, the time range, the conversation in order (each message's stored thinking under it, headed **Thinking**), what each task came to, the plan steps and their evidence, and token and cost totals.

**Exports are redacted.** A session stores exactly what was said, so that a rewind can restore it faithfully; that same fidelity is why the stored log is not safe to copy out as-is. Every export runs the secret scanner over the conversation and states at the top how many secrets it removed. The number is not silently applied: if a transcript says it removed three secrets, three secrets were replaced with `[REDACTED_…]` and are not in the file. Searching finds a secret-shaped string without showing it — the snippet is redacted too.

An export is a one-way record. It cannot be imported back, and it never leaves your machine on its own: the file is saved wherever your browser's save dialog puts it, and no request is made to anywhere but Damaian itself.

## Symbol Search and Language Servers

The `</>` button in the thread header, beside the terminal control, opens symbol search for the current folder. It searches declarations rather than text. Each result gives the symbol's name, its kind (function, method, struct, class, and so on) and an exact `path:line`. The `path:line` is clickable and opens the file in Visual Studio Code at that line and column, the same way a file reference in a reply does. A result in a project root other than the repository root shows that root after its path.

Results put a language-server answer before a guess, then order exact names before prefix matches and prefix matches before fuzzy ones, and show at most 50. The index is local and built from source text, so search needs no setup, no network and no language server.

**What `likely` means.** Every symbol and relationship carries a provenance. A result Damaian inferred by matching source text carries a `likely` marker; hover it to read "Derived from source text rather than a language server; may be inaccurate." A result a language server reported has no marker. A heuristic result's file and line are still real, and the link works: the marker says the *identification* is a guess, not that the location is missing. The assistant's context uses the same distinction, as `heuristic — may be inaccurate` (below).

**Find references.** Each result offers **Find references**, which asks the language server configured for that file's language ([Language servers](#language-servers)). Without one, or if it is unavailable, slow or crashed, the panel says so and shows nothing: references are reported only where they are reliable, never guessed from source text. A successful answer lists each reference as a clickable `path:line`. The answer is cached until a file it names changes.

**What the assistant sees.** When your prompt names an identifier the index knows, the turn gets a `symbols` context item after the repository map: one line per symbol with its kind, `path:line`, and the hedge for a heuristic entry. `symbol_context_max_tokens` caps the item at 1,600 estimated tokens by default; `0` turns it off, and a repository may lower it but not raise it. When the item is cut to fit, its last line says how many of the matching symbols were shown. If the index cannot be read, the item is left out and the turn continues.

**The first search starts the background pass.** It answers from the index as it was, so that first response is the heuristic tier and returns immediately. Once the pass has run, later searches show the language server's definitions without the `likely` marker, and diagnostics the server published while opening the files appear in [Findings](#findings) on the next refresh. The full effect, the settings that show a server's state, and the audit event that reports a rebuild are in [Troubleshooting](TROUBLESHOOTING.md#symbol-search-shows-only-likely-results-or-a-language-server-will-not-start).

## After a Crash

If Damaian stops while a turn is in flight — a crash, a force quit, a machine that lost power — the turn is not lost silently. When you reopen the session, a card at the top of the conversation says what was actually happening: "A patch application was in progress and its outcome is unknown", "Reading a file was interrupted before it finished". It never just says the session was interrupted, because what was in flight is what decides what can safely be done about it.

Each card offers up to four choices:

- **Resume** or **Continue** — sends your original request again as a new turn, carrying over the plan the interrupted turn had made so the steps it already finished are not redone. Offered only when Damaian can account for everything that was in flight.
- **Inspect** — expands to show your request, the action that never finished, the files it may have touched, and the checkpoint taken before the turn, so you can rewind if you want to.
- **Mark failed** — closes the turn out and records that its outcome was unknown.
- **Abandon** — closes the turn without retrying it.

If the turn had already spent anything, the card says so — including the model call that was in flight when Damaian stopped, which the provider billed even though its answer was lost. That figure is an estimate and is marked as one. A turn with nothing recorded shows no figure at all rather than a zero, which would read as a crash that was free.

Neither **Mark failed** nor **Abandon** changes or undoes anything on disk. They settle what the *turn* is, not what happened to your files. Putting files back is **Rewind**, which is what the checkpoint link in **Inspect** opens.

**Damaian will not retry an action on its own.** Where a turn was reading files or waiting on the model, there is nothing outside Damaian that could have half-happened, so the turn is marked ready to pick up again and the card tells you it was — but it still waits for you to press **Continue**, because resuming means paying for another model call and you should be the one to decide that.

Where something was running that could have changed the world — a command, a patch being written to disk, a call out to an MCP server — **Resume** is not offered at all, and the card says why. There is no way to find out whether a command finished, whether the patch wrote three files or ten, or whether the remote call went through. Damaian will not run it again and hope, and it will not do so even if you ask: the refusal is in the engine, not in a button that could be worked around. Look at what actually happened with **Inspect**, put files back with **Rewind** if you need to, and then mark the turn failed or abandon it.

If a turn was waiting for your approval when Damaian stopped, that approval comes back: the command, the patch, or the plan is re-presented exactly as it was, and nothing runs until you approve it. A command approved this way continues the turn that asked for it when that turn was saved and is still waiting, so its output goes back to the model; if the turn has ended, the command runs on its own and nothing is fed back to the model. Applying a patch this way starts its checks, and once they pass the task goes on with its plan. A plan continues its turn too: the turn that asked you to review it was saved, so approving the plan continues that turn from where it stopped. Occasionally an approval cannot be restored, because an older version of Damaian recorded that a turn was waiting without recording what it was waiting for. That turn is closed with the reason stated rather than shown as a rebuilt approval card: approving a command Damaian is guessing at would be worse than losing the turn. Your stored patches and commands are untouched either way.

## Working Modes

Every session has a working mode, which decides what the assistant is *able* to
do in that session. The four modes:

- **Ask** — reads your repository and answers questions. Nothing else.
- **Plan** — reads, runs read-only commands, and produces a plan. It cannot
  change a file.
- **Code** — the full set: file changes, commands and validation, each on the
  approval terms described in [Command Approval](#command-approval) and
  [File Changes](#file-changes). This is the default.
- **Review** — reads, runs read-only commands and browser diagnostics, and
  reports findings. It cannot change a file or make a plan.

| The assistant wants to… | Ask | Plan | Code | Review |
|---|---|---|---|---|
| Read files, list folders, search, read Git status and diffs | yes | yes | yes | yes |
| Propose a file change (`propose_patch`, `edit_file`) | no | no | yes | no |
| Make or advance a plan (`propose_plan`, `complete_step`) | no | yes | yes | no |
| Run a read-only command that needs no approval, such as `ls` or `git status` | no | yes | yes | yes |
| Run any other command | no | no | yes | no |
| Inspect a web page or run a browser scenario | no | no | yes | yes |
| Call an MCP tool its server marks read-only | yes | yes | yes | yes |
| Call any other MCP tool | no | no | yes | no |

A mode is a boundary, not a request to the assistant. A tool the mode does not
allow is never offered to the model. If the model tries to use it anyway, Damaian
refuses before anything happens: no patch is stored, no approval card appears,
no command runs. Instructions in a repository's `AGENTS.md` cannot widen a mode,
because an `AGENTS.md` arrives with whatever you clone. The model cannot change
the mode either. Only you can.

Ask offers no commands at all, not even read-only ones, so you can be sure
nothing happens. In Plan and Review, a command that would need your approval is
refused outright rather than shown as an approval card, because approving it
would let you click your way out of the mode you chose.

**An allowed command is still refused in Ask, Plan and Review.** An
`npm run build` your [command rule](#command-rules) allows runs without a
prompt in Code and is refused in the other three modes. Plan and Review decide
what counts as read-only from the command itself, never from your rules.

MCP tools are read-only only when their server says so. Most servers don't mark
their tools at all, and an unmarked tool counts as able to change things, so it
is only offered in Code.

**Switching modes.** The mode is the pill below the prompt, after the **+**
attach button and before the model, labelled with the current mode (**Code**,
for example). Click it, or tab to it and press Enter, and pick a mode; the
current one is marked **Current**. It takes effect from the next turn. If the
change cannot be saved, the pill goes back to the mode still in force and the
error is shown.
A turn that is already running finishes in the mode it started with. The control
is disabled until a session is open, and a new session starts in Code. No
confirmation is asked in either direction. A plan made in Plan mode stays as it
is when you switch to Code to carry it out.

A prompt that reads like a file-change request, such as `fix the bug in the
config file`, goes to the patch-preview flow described under
[File Changes](#file-changes) rather than to the assistant's tools. That flow
follows the open session's mode too: outside Code it is refused before the model
is asked anything.

Mode is also checked when you act on something the assistant asked for earlier.
Approving a command, MCP call or browser diagnostic that was waiting for you,
or applying a stored patch, is refused if the session's *current* mode does not
allow it, even though the mode allowed it when it was proposed.

When something is refused, the conversation says which mode blocked it and which
would allow it, for example: "Refused: Ask mode does not allow this. Switch to
Code mode to allow it."

Known limit: the CLI's `propose-edit` runs outside any session, so no mode
applies to it. The repository's permission profile still does: under Read-only
it is refused before the model is asked anything.

## Permission Profiles

A permission profile decides what Damaian may do in one repository, whatever
the session is doing. A mode is what this session is doing; a profile is what
you allow in this checkout. You choose one per repository:

| Profile | File edits | Commands | Browser diagnostics | MCP tools | Also |
|---|---|---|---|---|---|
| **Full repository development** | as configured | as configured | yes | yes | Narrows nothing. The default |
| **Safe local development** | always need your approval | `local` only | yes | yes | |
| **Offline private** | as configured | `local` only | no | none (MCP off) | Audit and checkpoint retention lowered to 7 days |
| **Read-only** | no | none | no | read-only tools only | |
| A custom profile | | | | | One you imported (see below) |

"As configured" means the profile leaves that key to your own settings.

**Choosing one.** In **Settings › General**, open a repository, then pick from
**Permission profile for this repository**. The choice is stored in your user
config as `permission_profile.<repository_id>=<profile>`, keyed by the working
folder the way *Allow Always* is, so it does not carry over to another clone. A
repository cannot choose its own profile in either direction. From the CLI:

```bash
damaian profile-set /path/to/repo safe_local
```

The ids are `read_only`, `safe_local`, `full` and `offline_private`, or the name
of a custom profile.

**A profile only narrows.** It is applied after your user config, the
repository's config and admin config, and it can only make the result stricter.
A profile that sets something looser than what is already in force changes
nothing; a profile that tries to set a key it may not carry, such as `shell` or
a `model_*` key, has that key ignored and reported. So a profile can never undo
a restriction you or the repository set, and admin config cannot undo a
narrower profile you picked.

**When it takes effect.** At the next turn, at the next resume after you approve
something, and at the next command run by id. Anything already running finishes
under the profile it started with, exactly as with a mode switch.

### Profile and mode together

Both must allow an action:

```text
what the session may do = profile ∩ mode
```

Neither can widen the other. Ask mode under Full repository development cannot
edit a file, because Ask does not allow it; Code mode under Read-only cannot
either, because Read-only does not.

The refusal says which one refused, because the fix is different:

- A mode refusal names the mode and the mode that would allow it (see
  [Working Modes](#working-modes)).
- A profile refusal: "Refused: the permission profile does not allow this
  (allow_file_edits=false). Switching mode will not allow it."

The profile refusal names the setting rather than the profile, because the same
setting can also come from your own config or the repository's. The effective
policy view says which.

When both refuse, the mode is named first. In Ask under Read-only, an edit is
refused with "Switch to Code mode"; in Code it is then refused by the profile.

Read-only still lets Code mode make and advance a plan (`propose_plan`,
`complete_step`): planning writes nothing, so no profile setting covers it.

### What `local` and Offline private cannot promise

**`local` means no command Damaian recognises as networked.** That is a name
heuristic, not a security boundary. Damaian recognises `curl`, `wget`, `npm`,
`pnpm`, `yarn`, `pip`, `docker`, `git pull`/`push`/`fetch`/`clone`, and the
GitHub CLI `gh` (by program name, so `ghost` is not `gh`). It also recognises the
commands that fetch packages, such as `composer install`, `cargo add`,
`cargo update`, `bundle install`, `gem install`, `dotnet restore`, `go get` and
`bun install`. A command it does not recognise, such as `python -c` with `urllib`, can still
reach the network. Because the check reads the command name, `local` also blocks every
`npm`, `pnpm` and `yarn` command, `npm test` and `npm run …` included, while
`cargo test` is allowed.

A custom profile may also use `command_access=read_only`, which allows only the
low-risk read-only commands Plan mode allows. The built-in Read-only profile
uses `none`, which allows no commands at all.

**Offline private does not stop model traffic.** Your prompts and the code in
context are network traffic to the model provider, and no profile can change
where the model provider is. When Offline private is selected and the
provider's base URL is not a loopback address, Settings shows a warning saying
so. It does not refuse to run. For no model traffic leaving the machine, use a
local provider (see [Model Providers and API Keys](#model-providers-and-api-keys)).

### Reading the effective policy view

**Settings › General › Effective policy** shows the policy in force for the
open repository. Open a repository first; without one the picker is disabled
and the table shows the global policy.

The header names the profile, and the mode when a session is open, for example
`Safe local development ∩ Code mode`.

Each row is one rule. The rule is named in plain words, such as `Review
after each patch`, with its config key (`require_approval_for_file_edits`)
underneath in small type. Refusal messages and this guide use the key. Each row
also shows the rule's value and its **source**:

| Source | Meaning |
|---|---|
| `default` | Built-in default; nothing set it |
| `user config` | Your `user.conf` |
| `repository config` | The repository's `.damaian/config.conf` |
| `admin config` | `admin.conf` or `DAMAIAN_ADMIN_CONFIG` |
| `profile: <id>` | The selected profile |
| `this repository (Allow Always)` | A command you allowed always in this repository |

A list such as `restricted_patterns` shows a source per entry, grouped where
consecutive entries share one. Where several scopes agree on a value, the source
is the last scope whose value holds.

A rule an admin value loosened carries the tag `widened by admin config`. Admin
config is the one scope allowed to loosen what came before it. Some keys have no
looser or stricter direction, such as `audit_enabled`, `allowed_roots` or
`secret_patterns`; an admin value for one of those shows `admin config` as its
source but is never tagged. Read `admin config` as "your administrator decided
this", which may be looser than your own setting.

Below a rule, a `Refused:` line is a request that was not applied:

```text
Refused: repository config tried to change “Review after each patch”
(require_approval_for_file_edits). It may only make this stricter.
```

It names who asked (`repository config` or `the permission profile`), the rule,
and why:

- "It may never set this": that scope can never set the key.
- "It may only make this stricter": this request would have loosened it.
- "Only your own config may set this": for example `command_allowlist`.
- "The line could not be read".

The refused value is never shown, because it is text the repository or the
profile file controls. A refusal of a key with no row of its own is listed under
`Other refused requests`.

Under `command_access=local` or `read_only`, a note row repeats what that level
can and cannot promise.

The CLI prints the same view:

```bash
damaian config-show --sources /path/to/repo
```

### Exporting and importing profiles

**Settings › General › Permission profile files**.

**Export** writes the selected profile as a short config file, starting with a
`# Damaian permission profile: <id>` comment. It contains only the keys a
profile may carry, so it never contains `model_api_key_env`, an MCP server's
`auth_token_env`, or any other credential reference, and it is safe to paste
into an issue.

**Import** treats the file as untrusted. Paste it, name it, and press **Review
import**. Nothing is written yet. The review lists:

- **Will write** — the keys the profile will carry.
- **Not written, a profile cannot set these** — keys such as `shell`, `model_*`
  or `allowed_roots`. They are dropped.
- **Written but no effect here** — keys that would loosen this repository's
  config. They are kept in the file, but a profile only narrows, so they do
  nothing while your config is stricter. If you later loosen your own config,
  they keep the profile's narrowing.

There is nothing to approve in the third list: no profile can widen anything,
so an imported one cannot either. Then press **Import** or **Cancel**. A name that
is a built-in, or that an existing custom profile already uses, is refused
unless you tick **Replace a custom profile with this name**.

**An import never selects the profile.** It adds it to the picker; choosing it
is a separate step, so importing a file cannot change what any repository runs
under.

From the CLI:

```bash
damaian profile-export safe_local my-profile.conf
```

```bash
damaian profile-import my_profile my-profile.conf --repo /path/to/repo --review
```

`--review` prints the three lists and writes nothing. Without it the lists are
printed and the profile is written. `--repo` judges "would loosen" against that
repository's config. `--replace` overwrites an existing custom profile of the
same name. Then select it with `damaian profile-set <repo> <name>`.

Imported profiles live in `config/profiles/<name>.conf` inside the data
directory. Custom names are lowercase letters, digits and `_`, up to 40
characters.

## Command Approval

When the assistant needs a local command result, it asks Damaian to run the command. Read-only commands Damaian recognises, such as `pwd`, `ls`, `git status`, `git log`, `git branch -a`, and `sed -n '1,40p' README.md`, run without asking, in the selected working folder. They run directly on your machine, which is why only commands Damaian classifies as read-only qualify. Such commands joined by `&&`, `;` or a newline, or filtered through `head`, `tail`, `wc`, `sort`, `uniq`, `cut`, `grep`, `cat`, `sed -n`, or `awk`, also run without asking. Damaian redacts the output and sends it back to the model so it can finish answering.

### What runs without asking

A command runs without asking only when Damaian can prove it is read-only. A
shell tokenizer splits it into words with no expansion — no `$`, no backtick, no
unquoted `?`, `[`, `{` or `~` — so what was checked is exactly what the
shell will run. An unquoted `*` is accepted only in a file name, as
[File patterns](#file-patterns) says. The shell's special parameters are another
exception: `$?`,
`$#`, `$$` and `$-` may stand in an argument, and `$!`, `$@`, `$*` and `$1`–`$9`
as a whole argument, so `cargo test; echo "exit $?"` is still read-only
([Shell parameters](#shell-parameters-in-commands)). Each program then takes only a closed list of options, and every
path argument is checked against the repository. Anything outside that shape
asks for approval.

| Program | Admitted form |
|---|---|
| `pwd` | alone |
| `ls` | `-a`, `-l`, `-1`, `-d`, `-h`, `-R`, and paths, alone or combined; `-R` only with a path that is not the repository root |
| `git status` | `--short`/`-s`, `--porcelain`, `--porcelain=v1`, `--branch`/`-b`, `--untracked-files=no` |
| `git log` | `--oneline`, `-n N` (or `-nN`, `-N`), `--max-count=N`, `--stat`, `--name-only`, `--name-status`, `--format=…`, `--pretty` or `--pretty=…`, `--decorate`, `--graph`, revisions and paths — but not `-p`, `--patch` or `-u` |
| `git worktree list` | `--porcelain`, `-v` |
| `git branch` | `-a`, `-r`, `-v`, `-vv`, `--list`, `--show-current` — listing only, no branch names |
| `git remote` | alone or `-v` |
| `git rev-parse` | `--short`, `--abbrev-ref`, `--verify`, `-q`, `--show-toplevel`, `--git-dir`, revisions |
| `git rev-list` | `--count`, `--left-right`, `--max-count=N`, revisions and ranges |
| `git for-each-ref` | `--sort=…`, `--format=…`, `--count=N`, ref patterns |
| `git merge-base` | `--is-ancestor`, revisions |
| `git diff`, `git show` | `--stat`, `--numstat`, `--shortstat`, `--summary`, `--name-only`, `--name-status`, `-s`, `-p`, `-U<n>`, `-w`, `-b`, `--no-color`, commits, ranges and paths; `--cached` for `git diff`; `--oneline`, `--format=…`, `--pretty` and `<rev>:<path>` for `git show`. Only when no protected file is covered, see below |
| `git` (global) | `--no-pager`, and one `-C <dir>` where `<dir>` is inside the repository |
| `echo` | any literal text, also `===` as a heading |
| `date` | alone, `-u`, and one `+FORMAT` (for example `date +%F`); setting the clock, `-r <file>` and other options ask |
| `cat` | `-n -b -e -s -t -v -A -E -T` and at least one file |
| `head`, `tail` | `-n N` (or `-nN`, `-N`; `-n +N` for `tail`) and at least one file; not `tail -f` |
| `awk` | a script that only picks lines by number, such as `NR==74` or `NR>=62 && NR<=90 {print}`, and at least one file |
| `wc` | `-l`, `-w`, `-c` and at least one file |
| `sed` | `-n` (optionally `-E`), a script that only prints — such as `1,80p`, `$p` or `/^## /p` — and at least one file |
| `grep` | `-i -v -n -c -E -F -l -L -h -H -w -o -s -q`, `-m N`, `-A N`, `-B N`, `-C N`, one pattern (or `-e pattern`), and at least one file; or `-r` with folders, `--include=*.ext`, `--exclude=…` and `--exclude-dir=…`, only when no protected file is covered, see below |

Every path in an admitted command is resolved against the repository and
`restricted_patterns`: a path outside the repository, behind a symlink, or
inside a restricted directory such as `secrets/` asks for approval, and so does
a command whose working directory is restricted. `ls -R` also needs a path that
is not the repository root, so a recursive listing cannot walk into restricted
directories unasked. A restricted entry inside a directory you named is still
listed by name — `ls` is not policed per entry the way the `list_directory` tool
is.

The file-reading forms (`cat`, `head`, `tail`, `wc`, `sed -n`, `awk`, `grep`) run
without asking only when they name their files, and each file passes the same
check: `cat .env`, `sed -n 1p secrets/key` and `head -n 5 ../other/file` ask.
Any other form of these programs — `sed -i`, `cat a > b` — is judged as it
always was.

`grep -r`, `git diff` and `git show` do not name every file they read, so
Damaian lists those files first. The command runs without asking when none of
them is protected and all are inside the opened folder; otherwise it asks, and
the card names the file or says why the list could not be made. So `grep -rn
total src` runs, and `grep -rn total .` asks in a project with a `.env` file,
while `grep -rn total . --include="*.rs"` and `grep -rn total . --exclude=.env`
run there too. A `git diff` also asks when git is set up to use another program
for diffs. `git log -p` always asks.

You are not asked about a `grep -r` right away when it only *comes across* a
protected file. Damaian does not run it and tells the assistant which files are
protected and how to leave them out. You are asked when the assistant sends the
same search again.

#### File patterns

In `ls`, `cat`, `head`, `tail`, `wc`, `sed -n`, `awk` and `grep`, a file may be
written with `*`, as in `grep -n total src/*.rs`. Damaian looks up the files it
stands for before the command runs, and checks each one. It asks when one of
them is protected or outside the repository, when no file matches, for `**`, and
when one of your [command rules](#command-rules) says `ask` or `deny` for that
program. Names that start with a dot count too, so `ls *` asks in a folder with
a `.env` file.

`git -C <dir>` checks `<dir>` like a `cd` directory, and resolves the paths
after it against `<dir>`.

### Read-only pipelines and sequences

A line runs without asking when it is built only from those commands and a
small set of filters, joined by `&&`, `;`, a newline, and `|`. It may begin with
`cd <dir> &&`, where `<dir>` is inside the repository, not restricted, and
exists. When such a line also uses `;` or a newline, its files are checked in
both folders, because after `;` the next command runs even when `cd` failed; a
line that begins with `cd <dir>;` asks. Each command before a `|`
must itself be an admitted command from the table, checked against the directory
it will run in. A command may discard output with `>/dev/null` or
`2>/dev/null`, or merge it with `2>&1`; no other redirect is admitted. Each
command after a `|` must be a filter that reads only its input, with no file
argument:

- `head` and `tail`, bare or with `-n N` or `-N`, and `tail -n +N`
- `wc` with `-l`, `-w` or `-c`
- `sort` with `-r`, `-n` or `-u`
- `uniq` with `-c`
- `cut` with `-d` and `-f`, or `-c`
- `grep`, `cat`, `sed -n` and `awk` as in the table, without a file and
  without `-r`

So `git log --oneline | grep -i fix | wc -l`,
`cd crates && git status --short | head -n 3` and
`echo '=== branches ==='; git branch -a 2>/dev/null; echo; git remote -v` run
without asking. `git status; rm x`, `git log > out.txt`, `ls | xargs cat` and
`git log || true` do not: `rm`, a redirect to a file, a filter with a file
argument and `||` are outside the admitted shape.

Every other command appears as an approval card in the conversation. Its first line names why Damaian is asking — which shell-control characters, network keyword, restricted path, setting, or [hook](#hooks) — and the same reason appears on the card beside the risk badge. **Why this command** holds the full prompt with every reason, and, when the agent gave one, **The agent says: …** is the agent's own stated purpose for the command. Review the command, risk, working directory and both reasons, then select **Approve** or **Reject**. When a [command rule](#command-rules) decided, the card names it and where it comes from, such as "Asked by repository rule `ask cargo test *` (repository config)". A blocked command cannot be approved from the card; only a rule of your own can let it run.

An answer counts once. If the turn that continues after your decision fails — the provider refuses the next call, say — the card stays decided and says so, for example "Diagnostic approved. The turn that followed failed: …". The command or diagnostic already ran, and approving it again would be refused. The same holds for a question, a fetch, a plan review, a context review and the round-limit offer. Only when your answer was not taken (the request was refused, the connection dropped, or Damaian turned the answer down before acting on it) do the buttons come back.

Docker commands, including `docker ps`, `docker compose ...`, and `docker-compose ...`, always ask for approval. They can inspect or change a privileged local daemon, use the network, start background services, mount host paths, expose ports, and mutate images or volumes, so Damaian never treats them as read-only.

A command Damaian runs is stoppable and has a deadline: its output is streamed
to the turn while it runs, **Stop** ends it, and `command_timeout_secs` (600 by
default) kills it if it runs too long. A repository may shorten that deadline,
never lengthen it.

Which commands may run at all also depends on the session's [working mode](#working-modes) and the repository's [permission profile](#permission-profiles). A command can run in a directory inside the repository rather than the working folder; see [Where a command runs](#where-a-command-runs).

### Command rules

Whether a command runs without asking, asks you first, or is blocked is decided by **command rules**: one ordered list of `allow`, `ask` and `deny` rules. You see and edit them in **Settings → Commands**; in your user config each is one `command_rule` line:

```text
command_rule=allow cargo test *
command_rule=allow rm -rf /tmp/build/**
command_rule=deny git push --force *
command_rule=ask npm publish * in ~/work/site
```

A rule is an effect, one command, and optionally `in <directory>`, which limits it to commands running in that directory (absolute or starting with `~`, no spaces). Rules are checked top to bottom and **the last one that matches decides**, so a general rule goes first and its exception after it (`deny cargo *`, then `allow cargo test *`).

**What a pattern matches.** Damaian reads a command the way the shell will, without running anything, and compares the parsed command, not its text:

- **Options in any spelling.** For programs Damaian knows (`rm`, `rmdir`, `mv`, `cp`, `ln`, `mkdir`, `touch`, `chmod`, `chown`, `chgrp`, `find`, `dd`, `curl`, `wget` and `git`), `rm -rf`, `rm -fr`, `rm -r -f` and `rm --recursive --force` are the same command. For any other program, options match as written.
- **Paths are resolved first.** `.`, `..` and `~` are resolved against the directory the command runs in, so `rm -rf /tmp/..` is `rm -rf /`. In a pattern, `*` matches within one folder and `**` across folders; a last word of `*` matches any further arguments, or none.
- **Exact means exact.** `allow rm -rf /tmp` covers `rm -rf /tmp` and nothing else: not `/tmp/x`, not `/tmpfiles`, not `/`. `allow rm -rf /tmp/**` covers everything below `/tmp`, but not `/tmp` itself, and not `/tmp/..`.
- **Every part of a chain.** `cargo fmt --check && cargo clippy` runs without asking only when a rule allows each part. Any part a rule denies blocks the whole line; any part a rule asks about asks. A part no rule decides leaves the line to Damaian's defaults, which ask about `&&`.
- **Wrappers are seen through.** In `sudo rm -rf /` the `rm` part is checked as well as `sudo`; `allow sudo *` covers only the `sudo` part.
- **What cannot be analysed always asks.** A command using `$NAME`, `$(…)`, backticks, an unquoted glob such as `*.rs`, or a here-document could run something other than what was checked, so no `allow` ever covers it. `echo $(rm -rf /)` asks even under `allow echo *`. If a `deny` rule names its first words (`deny git push *` and `git push $REMOTE`), it is blocked instead.

**Damaian's defaults** decide when no rule matches, and they are what Damaian did before rules existed: read-only commands run, commands it does not recognise ask, and a short list of destructive commands is blocked. **Settings → Commands** lists that list under *Damaian's defaults*:

- recursive `rm` of `/`, your home directory, the repository root, a directory above it, or anything outside the repository (so `rm -rf /tmp` and `rm -rf /` are both blocked; `rm -rf target` inside the repository is not);
- `git reset --hard`, and `git clean` with `-f` and `-d`;
- `dd` writing to a device (`of=/dev/…`, other than `/dev/null` and the like);
- `mkfs` and its variants, `shutdown` and `reboot`.

**You have the final say.** Your `allow` overrides every default, including those blocks, and your `deny` overrides every default permission, including read-only commands. To let `rm -rf /tmp` run you write `allow rm -rf /tmp`; to let `rm -rf /` run you need its own `allow rm -rf /`, since neither rule covers the other. When your `allow` lifts a block, the command runs as you decided; if it shows a card, the card carries a warning ("Damaian would block this: recursive `rm` of `/tmp/build/cache`. Your rule `allow rm -rf /tmp/build/**` allows it."), and either way the audit log records a `command_rule_override`. `require_approval_for_all_commands` still asks before every command, allowed or not.

**Where rules come from.** Settings lists every rule in force, in the order they are checked, with its source and the line it came from:

| Shown as | Source | What it may do |
|---|---|---|
| *This repository's config* | The repository's `.damaian/config.conf` | `ask` and `deny` only: a repository can make a command ask or block it, never allow it. Its `allow` is refused, and the note at the top of the page names the line. |
| *Permission profile* | The repository's [permission profile](#permission-profiles) | `ask` and `deny` only, like a repository. |
| *Your rule* | Your `command_rule` lines in `user.conf` | `allow`, `ask` or `deny`; they decide over the two above and over Damaian's defaults. |
| *Administrator config* | The administrator's config | The same authority as yours, checked after yours. |

A rule read from one of the old keys (below) adds "read from an old command key". With no folder open, Settings lists only your `command_rule` lines, because the repository's rules and the old keys depend on the repository. A repository or profile rule only tightens: it can make a command Damaian would run ask or be blocked, but it cannot turn a default block into a question, and your own `allow` for the same command still decides.

**Editing.** In **Settings → Commands**, *Add a rule* opens the form: the effect, the command, and optionally a directory. The ⋮ menu on each of *your* rules edits, moves or deletes it; other sources' rules are shown but cannot be edited there. Every change is one write to your user config, never to the repository's. If your rules changed since Settings read them (an *Always allow*, or an edit by hand), the save is refused rather than overwriting ("Your command rules changed since Settings read them. Reload the list and try again."), and a rule Damaian cannot read is reported as `Rule N: …` with the file left as it was.

**Rules from the old keys.** Before command rules, the same decisions were the keys `command_allowlist`, `command_allowlist.<repository_id>` (older *Always allow* grants) and `command_blocklist`. Those keys still load, and their entries are read as rules with the same effect and source: an allowlist or *Always allow* entry is `allow <command> in <directory where it applied>`, and a blocklist entry is `deny <entry> *`, which blocks that command with any further arguments, in any part of a chain and behind a wrapper. An entry a rule cannot say exactly (one with `$`, `*` or shell control), or one that never ran (a blocklist entry or a destructive pattern blocked it), is not read; the note at the top of **Settings → Commands** names each old key in use and each entry it did not read, with the reason. The old keys will be removed in a later release, so move what you need into `command_rule` lines.

### Shell parameters in commands

The shell's special parameters do not make a command unanalysable. `$?`, `$#`, `$$` and `$-` always expand to digits or option letters, so they may stand anywhere in an argument (`/tmp/run-$$`). `$!`, `$@`, `$*` and `$1`–`$9` can expand to nothing in the one-line command Damaian runs, which would hide a shorter path, so they count only as a whole argument (`mytool "$1"`); inside a path (`rm -rf /tmp/$1`) the command asks. They may never be the program or `cd`'s directory. A parameter matches a rule as written: `allow rm -rf /tmp/*` covers `rm -rf /tmp/$$`, and `rm -rf /tmp/'$$'`, a file literally named `$$`, is a different command.

`$0`, `$_` and `$IFS` are read only when you turn them on, because `$_` hides a path and `$IFS` changes how the rest of the line splits: add `command_shell_parameters = $0 $_ $IFS` (any of the three) to your user config. A repository or profile may remove entries, never add them. The setting applies to your command rules only; the read-only check (and so Plan mode) keeps the default set, so `ls $_` still asks.

### Allow Always

**Always allow in this project**, in the approval card's ⋯ menu, runs the command and adds a rule of the exact command, in the directory it ran in, to your user config, so that command stops asking:

```text
command_rule=allow npm run test:unit in /Users/you/work/site
```

The rest of this guide, and the policy view, call this grant *Allow Always*. It means "stop asking me about this exact command", not "this command is read-only". It shows in **Settings → Commands** as one of your rules, where you can widen it (`allow npm run test:unit *`), move it or delete it.

The allowance covers the exact command only: allowing `npm run test:unit` does not allow `npm run test:unit --watch`, and allowing `git push` does not allow `git push --force`. For a program Damaian knows, another spelling of the same options counts as the same command. It applies to that directory alone, and not to another clone of the same project at a different path ([`Allow Always` in a root](#allow-always-in-a-root)). For a directory a rule cannot name (one with a space or `*` in its path) Damaian writes the older `command_allowlist.<repository_id>` entry instead, which is read as the same rule.

The decision is stored in your config rather than in the repository because Damaian could not otherwise tell a command you allowed from one that arrived with the clone. A `command_allowlist` in a repository's `.damaian/config.conf` is never honoured; if a repository you open already has one, Damaian shows the exact commands once and asks which to keep.

*Allow Always* is not offered for blocked commands, for commands containing shell control syntax such as `|`, `&&`, or `>`, for a command a rule cannot say exactly (one containing `*`, which a rule reads as a wildcard, or one that cannot be analysed, such as `echo $HOME`), when `require_approval_for_all_commands` is set, or on a [worker's](#worker-sessions) command card. To allow such a command, write the rule yourself in **Settings → Commands**. An allowed command is still refused in Ask, Plan and Review modes ([Working Modes](#working-modes)).

### Approve for this session

A test, build or lint command such as `cargo test`, `stack test` or `go test ./...` asks every time while *Ask before test, build and lint commands* is on. When such a command does not change the repository, its approval card's ⋮ menu offers **Approve for this session**, and a check or baseline card offers **For this session** beside each check. Choosing it runs the command now and lets that exact command, in that exact directory, run without a card for the rest of this session. Its row in the conversation then reads *Ran `…` (approved for this session)*. The same command also runs with only its output shortened, such as `cargo test 2>&1 | tail -80` or `cargo test | grep FAILED`.

Which commands are offered it does not depend on a list of languages or tools. It follows from why Damaian asks: only a command it asks about because it does not know the program, or because checks ask first, is offered it. A command is never offered it when it chains or redirects (`&&`, `|`, `;`, `>`), may use the network, runs Docker, reaches outside the repository, cannot be analysed (`make $TARGET`), is blocked, is something a rule of yours asks about every time, or is a known writer of files (a formatter without `--check`, anything with `--fix` or `--write`, `rm`, `mv`, `git add`, `sed -i`, …). It is not offered while *Ask before every command* is on, outside a Git checkout, or on a worker's card.

After every run it covers, Damaian compares the repository before and after (Git's view of changed and untracked files, so ignored build output such as `target/` does not count). If the run changed anything, the approval is revoked at once, the turn says which files changed, and the next run asks again. The build check after each change (`cargo check --tests`) can be approved this way on its card too, so it asks once per session instead of after every patch. [Troubleshooting](TROUBLESHOOTING.md#a-command-approved-for-this-session-asks-again) lists every reason an approved command asks again.

It is never an *Always allow*: nothing is written to your config, another session or another directory still asks, and a new session starts with none. A restart keeps it. It ends when you archive or delete the session, or choose **Revoke session approvals** in the session's ⋮ menu. A repository may turn the option off with `session_command_approval=false`, which also stops earlier session approvals applying; it cannot turn it on. To let a command run without asking in every session, write a rule in **Settings → Commands** instead.

## Repository Roots

A repository can hold several projects: a Cargo workspace and its member crates, or `packages/api` (Node) beside `packages/web`. Damaian calls each one a *root*. Each root has its own languages, manifests, entry points, test directories, `AGENTS.md` files and commands. A root's commands run in that root's directory, so `npm test` found in `packages/api` runs in `packages/api`, where its `package.json` is.

### How roots are found

A directory is a root when it contains one of the manifests Damaian already knows how to run: `package.json`, `pyproject.toml`, `pytest.ini`, `pom.xml`, `build.gradle`, `build.gradle.kts`, `go.mod` or `Cargo.toml`. The working folder itself is always a root, even with no manifest, so every repository has at least one. Nested roots are all kept: a Cargo workspace root is right for `cargo test --workspace`, and each member is right for its own `cargo test`.

Some directories are never roots:

- anything `.gitignore`d or matched by `ignore_patterns`, because Damaian never indexes it;
- `node_modules`, `bower_components`, `vendor`, `target`, `dist`, `build`, `.venv` and `venv`, wherever they appear, even if you have removed them from `ignore_patterns`;
- anything more than six directories deep. Damaian records a manifest found there rather than ignoring it silently (see [Troubleshooting](TROUBLESHOOTING.md#repository-roots-and-the-repository-map)).

When a directory holds more than one manifest, the root names the first in the list above as its evidence. A repository root with both `package.json` and `Cargo.toml` therefore reads "because `package.json` exists".

A root's commands come from its manifest: `npm run <name>` for each of the scripts `test`, `lint`, `typecheck`, `build` and `format` in `package.json` (plus `npm test` when there is a `test` script), and one fixed command for each other manifest, such as `cargo test` for `Cargo.toml`. Only those exact script names count: a script called `lint:web` or `check` is not offered.

Damaian uses the tool the project uses:

- **Package manager:** a `pnpm-lock.yaml`, `yarn.lock`, `bun.lock` or `bun.lockb` turns `npm run test` into `pnpm run test`, `yarn run test` or `bun run test`. The nearest lock file counts, in the package's own directory or above it. Without one, or when npm's own `package-lock.json` or `npm-shrinkwrap.json` is in the same directory, it is npm.
- **Build wrapper:** when the project has a `gradlew` or `mvnw`, Damaian runs it instead of `gradle` or `mvn`, for example `./gradlew test`, or `../gradlew test` in a module below it.

Damaian never looks above the working folder, or above the repository when the folder holds several.

These commands always ask first, like any program Damaian does not know, also when *Ask before test, build and lint commands* is off. [Approve for this session](#approve-for-this-session) or a [command rule](#command-rules) stops the repeated question.

### A folder with several repositories

When you open a folder that is not in Git and that holds repositories, each directory below it with its own `.git` directory is a root too, also without a manifest. The vendor directories and the depth limit above apply. A submodule or a linked worktree, whose `.git` is a file, does not count. In a folder that is in Git itself, a repository inside it is not treated specially.

You work on such a folder as one project: write one prompt, and Damaian works out which repositories it concerns. Each request lists all of them. How `AGENTS.md` files are used:

- The one in the folder you opened applies to every repository. It is sent whole and first, so it is the place for rules such as "change the API contract first, then the backend, then the web client".
- A repository's own `AGENTS.md` applies to the files inside it. It is sent whole when a file from that repository is in the context.
- For the other repositories, the start of their `AGENTS.md` is sent, at most 1,200 characters each, and the assistant is told to read the whole file when it matters for the task. When space is short, these are shortened or left out before any other instructions. The names of the repositories are still sent.

An `AGENTS.md` on a restricted path is not read.

### Seeing and correcting roots

**Settings › General** has a **Repository roots** section for the selected working folder. Each row shows the root's path (`.` is the working folder itself), its languages, how many commands it has, and whether it was "detected", "added by you" or "removed by you". Select a row to see why it is a root ("Treated as a root because `packages/api/package.json` exists."), its instruction files, and each command with the directory it runs in.

- **Add a root** makes a directory a root although it has no manifest. It must be a directory inside the repository that holds at least one indexed file, and not under a vendor directory or a `restricted_patterns` match.
- **Remove root** stops treating a detected directory as a project. Its files then belong to the nearest enclosing root, and it proposes no commands. It stays in the list, marked "removed by you", so the decision is visible.
- **Undo** clears your override for that directory.

The working folder itself cannot be removed.

Add, remove and undo write `project_roots_added` and `project_roots_removed` to `.damaian/config.conf` **inside the repository**. That file is in your working tree, so `git status` shows it, and you can commit it to share the correction or leave it uncommitted. Damaian asks before it writes. If that file already has a line Damaian cannot parse, the write is refused with the error, so a hand-edited file is never rewritten. You can also edit the two keys by hand, as `|`-separated lists:

```text
project_roots_added=tools/scripts
project_roots_removed=examples/legacy|examples/old
```

An entry Damaian cannot apply (a path that does not exist, a file, `..`, the working folder in `project_roots_removed`, a path in both lists) is not applied, and the section lists it under "Overrides Damaian did not apply". Overrides survive every rescan.

The same keys are accepted in your user config (`config/user.conf`). There they apply to every repository you open. Nothing in Damaian writes them there.

From the CLI, `damaian repo-root <repo> add|remove|clear <path>` makes the same edit, and `damaian repo-map <repo>` prints the roots.

### Where a command runs

A command the assistant asks for runs in the working folder unless it asks for a directory inside the repository, normally one of the roots on the map. When it does, the approval card reads **Runs in `packages/api`**. No line means the command runs in the working folder itself. A root changes only the directory. It never changes whether a command needs your approval, and never lets a command reach a path outside the repository: `cat ../web/src/index.ts` from `packages/api` is still inside the repository, and a directory outside it, behind a symlink, or under `restricted_patterns` is refused before anything is proposed.

Error locations a command prints (`src/x.ts:3:5`) are matched to files relative to the directory it ran in first, then its parent directories up to the working folder. So findings from a command in `packages/api` point at `packages/api/src/x.ts`, and `cargo` output from a member crate, which prints workspace-relative paths, still resolves.

Elsewhere the UI names the root when a file is not in the working folder's own root: a pinned file chip reads `index.ts · packages/api`, and each file in the review panel is tagged with its root. A turn that touches two packages shows both.

### Which programs a command finds

Commands run in your login shell (`zsh -lc` by default), which reads
`~/.zprofile` but not `~/.zshrc`, and an app opened from Finder does not get
your Terminal's `PATH`. Version managers such as nvm, pyenv and rbenv set
`PATH` in `~/.zshrc`, so without help `npm` or `python` could be missing for
the assistant while they work in your Terminal.

So once per app run, before the first command, Damaian starts your shell as an
interactive login shell in your home folder and reads its final `PATH`.
Commands then find the same programs, in the same order, as in your Terminal.
Only `PATH` is taken: your aliases, functions and other variables are not, so
`ls` or `git` mean what they mean everywhere else. While Damaian asks,
`DAMAIAN_RESOLVING_SHELL_PATH=1` is set, so your rc file can skip slow setup:

```sh
[ -n "$DAMAIAN_RESOLVING_SHELL_PATH" ] && return
```

placed after the lines that set `PATH`. If your shell takes more than five
seconds, or does not answer, commands run as they did before. Edits to
`~/.zshrc` take effect the next time Damaian starts. Set
`command_path_from_interactive_shell=false` in your user config to turn it off.
Only `sh`, `bash`, `zsh`, `ksh`, `dash` and `mksh` are asked; with another
`shell`, such as fish, commands run with the login shell's `PATH`.

### `Allow Always` in a root

[*Allow Always*](#allow-always) on a command that runs in a root other than the working folder records the grant for that root only. For `npm test` in `packages/api`, your config gets:

```text
command_rule=allow npm test in /Users/you/work/site/packages/api
```

That rule lets `npm test` run unprompted in `packages/api` and nowhere else. `npm test` in `packages/web` may do something quite different, so it still asks. A rule you write yourself without `in <directory>` applies wherever the command runs.

Grants written before command rules took the form `command_allowlist.<repository_id>=cd packages/api && npm test`. They are read as the same rule, `allow npm test in <that root>`. A plain `command_allowlist` entry, whether from an older *Allow Always* at the working folder or one you wrote yourself at user or admin scope, is read as `allow <command> in <repository root>`, so it applies **only at the repository root**, as it always did: your machine-wide `command_allowlist=npm test` does not let `npm test` run unprompted in `packages/api`.

### The map the assistant sees

Each request includes a compact *repository map*: every root with its languages and commands and, when there is room, its manifests, entry points, test directories, major directories and instruction files. The map tells the assistant where things are without searching. It sits after `AGENTS.md` instructions and before retrieved files, so under a tight context budget it can displace retrieved files but never instructions. It is secret-scanned like every other context item.

The map is limited by `repository_map_max_tokens`, 800 by default. When a repository's map is larger, Damaian drops detail in a fixed order: entry points and test directories (largest root first), then major directories, then generated and vendor paths, which become a count, and finally whole roots. Whenever anything is left out, the map ends with a line saying what, such as "3 of 7 roots shown". Set the key to `0` to leave the map out of requests entirely. The roots, the Settings section and the CLI work either way.

A repository's `.damaian/config.conf` can lower `repository_map_max_tokens` or set it to `0`, but cannot raise it above yours, because the map is repository content sent to the model on every request.

## Worker Sessions

A **worker** is a session that runs on its own: it gets a prompt, works in a new Git worktree of its own, and is hosted by a separate Damaian process, so you can keep talking to the session that started it. Workers are for handing off self-contained tasks, several at once if they can run in parallel.

**Turning them on.** Workers are off by default. Turn on **Worker sessions** at the top of **Settings › General**. A repository cannot turn them on for you. While they are on, every session that is not itself a worker is told how to write a handoff: a prompt in a fenced block whose opening line is ```` ```worker-prompt ````. A request that asks to plan, split or hand off work (it says *split*, *plan*, *tasks*, *hand off*, *parallel*, *worker* or *session*) then always goes to the conversation, even when it also asks for an edit, rather than to a one-shot patch preview, which could only answer with a diff. A worker needs a Git repository with a commit: in a folder that only holds repositories, or one inside a repository, Damaian suggests no worker, and the New worker dialog says why it cannot start. Off, nothing of this section is visible and nothing is added to what the model is sent.

**Working in another branch or worktree.** A session's edits and commands always apply to its own checkout. It can read another worktree of the repository, but it cannot change one: an edit to a path inside a worktree is refused. With Worker sessions on, asking for work "on a new branch" or "in a separate worktree" makes the assistant recommend a `worker-prompt` handoff instead of creating a worktree itself, and the worker does the work in a worktree of its own. You can still choose **Work here instead**: the work then happens in the current checkout, and no worktree is created or selected. With them off, the assistant tells you the setting is needed or asks whether to make the change in your checkout.

**Starting a worker.** A `worker-prompt` block in an assistant's answer gets a **Start worker** button once the answer has finished, and a secondary **Work here instead** button. No other block gets either. Clicking **Start worker** opens the New worker dialog with the block's text, which you can still edit. Confirm with **Start worker**. **Work here instead** sends the block to the current conversation as an ordinary turn, with an instruction that you chose this checkout rather than a worker; it does not create, switch to, or write in another worktree. The session holding the block becomes the worker's parent: the block then shows "Started *‹title›* →", and the conversation gets a one-line "Spawned worker" link. An ordinary Code-mode task that is about to change code also suggests **Run in a worker** once, after you approve its plan or before its first patch, so you do not depend on the assistant writing a block (see [the worker suggestion](#while-a-turn-runs-and-how-it-ended) and [Reviewing a plan before it runs](#reviewing-a-plan-before-it-runs)). **New worker** on a project's ⋮ menu or on the Workers board opens the same dialog empty, for a worker with no parent. A worker cannot start workers of its own.

**When a worker finishes.** A worker with a parent leaves one redacted result in that parent when its task reaches a terminal outcome: complete, incomplete, stopped, failed, or out of budget. The parent shows a **Worker result** card naming the task outcome, branch, worktree and the worker's final response, with a link to the worker. Its next action is **Continue with result**. That starts an ordinary turn in the parent with the result as a delimited user message; it never starts a turn by itself, and it does not merge the branch, apply a patch, or approve anything. An incomplete result is labelled **Task incomplete** and names the completion reasons; it is never presented as success. A task waiting on a command, patch, plan, check card or provider choice returns only after that decision produces a terminal outcome. A worker started from **New worker**, with no parent, returns nothing.

**Uncommitted changes.** A worker starts from your last commit, so it cannot see work you have not committed — often the very task file you planned it from. If your tree has uncommitted changes, the dialog says how many and names the files the prompt mentions first. Choose **Include uncommitted changes** (selected by default), which copies your tracked edits and untracked files into the worker's tree, or **Start from last commit**. Your own tree is not changed either way.

**What a worker creates.** A branch `damaian/<name>` and a worktree at `<repository>/.damaian/worktrees/<name>`, the name taken from the prompt's first line. Damaian adds `.damaian/worktrees/` to `.git/info/exclude` once, so worktrees never show as untracked files. `.gitignore` is never edited. Clicking **Start worker** is your approval of those Git commands. They are recorded in the audit log and in the worker's session.

**The Workers board.** **Workers** on the ⋮ menu at the top right opens one board for every project's workers; it does not switch project. Each row names its project, and its actions act on that project: **Open** opens the worker under it. **New worker** on the board starts a worker in the open project. In the sidebar, workers are listed under the session that started them, with a status dot, and **New worker** is on the project's ⋮ menu. The board groups workers under *Needs you* (waiting for approval or an answer, or paused), *Running* and *Finished*, newest first. Each row shows the planner it came from, its rounds, what it is doing and how long it has run. Finished rows show files changed and commits ahead of where the worker started. A worker started from a task with [protected paths](#protecting-paths-from-a-tasks-patches) lists them under its branch. Each row has one action — **Review** for an approval or question, **Pause** while running, **Open** otherwise — and a ⋯ menu with **Stop**, **Reveal worktree in Finder**, **Archive**, **Remove worktree**, **Delete session** and **Dismiss from board**. Dismissing only hides the row. The session stays in the sidebar. [Archived](#project-and-session-menus) workers are hidden from the board; **Show archived (N)** in its header lists them again, and **Hide archived** hides them.

**In a worker's session** a control strip under the header shows its state and round, with **Pause** and **Stop** while it runs, **Resume** and **Stop** while it is paused, and **Stop** while it waits or sits idle. The header says which session it came from and which branch it is on.

- **Notes.** While a worker runs, the composer's button reads **Send note**. A note joins the conversation as your message at the worker's next round, before its next model request. While paused it reads **Resume with note**, and when the worker is idle, **Send message** starts a new turn. A note sent during the turn's final round, after which the turn finishes without another model request, does not reach that turn.
- **Complete and incomplete tasks.** An idle worker whose task closed through the completion gate reads **Task complete** and offers **Send follow-up**. One whose answer left plan work, verification, a pending decision or a required check still open reads **Task incomplete** and offers **Continue task**, which carries the same plan and reasons into a new worker turn. A worker waiting for a decision or an answer shows only its review action, with no composer. Continuing grants no approval.
- **Task budget.** Before a worker's first change, its plan card also shows a **Task budget**: total action rounds, exploration rounds, input tokens and output tokens. These are the exact values you are approving, and the card is the only place they are decided. Approving the plan adopts them for the whole task. Reaching an ordinary 16-round or 24-read checkpoint then starts the next internal segment by itself while the approved totals remain and the task is still making progress, so a long implementation does not need repeated **Continue** presses. Planning rounds before the approval count toward the totals but not against the first segment. A worker without an approved budget keeps the ordinary [Continue or Answer now](#while-a-turn-runs-and-how-it-ended) pause after its plan exists.
- **Before a plan exists.** A worker that is still exploring gets a bounded pre-plan exploration budget (`worker_preplan_exploration_rounds`, 72 by default) under the same restrict-only rules as the task budget. A repository may lower that value but never raise it. Reaching an ordinary checkpoint starts another internal segment instead of pausing. When the pre-plan budget is spent the worker is told to call `propose_plan`; it is never offered **Continue** for more exploration. A worker that still does not propose a plan stops with **Pre-plan exploration exhausted**, a typed non-success outcome.
- **The budget approves only more rounds.** A patch, command, check, browser action, MCP call, question, provider fallback, plan review or context review still waits for its own decision inside the budget. An approved budget never approves one of those for you.
- **Long histories are compacted for the next request.** Before a request would take too much of the model's context window, Damaian replaces older completed read results with short, redacted records naming the tool, path or command, range, result hash and outcome. The full result stays in the session and audit logs, and the model can read the same file again through the ordinary tool. System instructions, your request, the approved plan and budget, the pending action, the latest result for each open step, active failures, protected paths, action identifiers, safety hashes and the turn's notes are kept verbatim. The newest results stay in full as long as anything older can still be shortened. Compaction changes only what is sent, never the stored transcript.
- **Bounded stops.** A worker stops with **Approved task budget exhausted** (naming the dimension that ran out), **Request cannot fit** (the required state is larger than the configured window share), **Task made no progress** (the same plan and typed results repeated), or **Pre-plan exploration exhausted** (it spent its pre-plan budget and did not propose a plan when asked). Each is a distinct non-success outcome, never **complete**, and offers no **Continue** against the same bound. The outcome, last segment and usage are durable, so they survive **Restart worker** and a reload.
- **Pause** takes effect at the next round boundary. A running command or model call is never cut short.
- **Stop** ends the turn at its next safe point. If it has not ended within 10 seconds Damaian asks the worker to shut down, and 5 seconds after that it terminates the process. Stopping a worker that waits for approval or sits idle shuts it down.
- **Approvals** look exactly as they do in your own sessions and continue in the same worker process without restarting it. A worker's command card has no *Allow Always*, and its plan steps cannot be edited before approval. Patch proposals and provider-switch offers end the turn as usual and are answered from the worker's session; a patch opens in the [review panel](#file-changes) there, and **Reject** does not ask what should change. Once you have applied or rejected every file of a worker's patch, the worker verifies it and carries on with its plan, as your own sessions do; a check card it raises is answered in the worker's session too, without Always allow. If you rejected every file, or the files changed after the preview, there is usually nothing to verify: the worker reads **Patch closed** and its prompt box takes a message, so you can say what should happen next.
- **Restart worker.** A worker whose process ended shows *Interrupted* if it ended mid-turn, or *Ended*, and offers **Restart worker**. That starts a new, idle process for the same session and worktree, and the composer comes back. An approval the old process was waiting for ended with it, and its command did not run. An unanswered question is reattached instead, because its asked-and-unanswered state is durable; answer the same card to continue, and no model call runs until you do.
- **A worker can ask.** When the answer would materially change scope, public behaviour, a destructive action or the acceptance criteria, a worker pauses on the same question card your own conversation uses. The board groups it under *Needs you* and labels it **Needs your answer**; **Review** opens the card. Answering it authorises nothing and resumes the same turn in the worker's process. Low-impact ambiguity is still handled by a stated assumption, and the two-question-per-turn limit still applies.

**What has been shown about one worker.** Damaian's acceptance gate gives one
worker a small specification task. The worker has to explore the repository,
ask one clarifying question, plan, make changes in two batches, repair a
regression it caused, leave a known pre-existing failure alone, keep away from
a protected file, and update the task record. The only interventions allowed
are the decisions the app always asks for: the plan, patches, commands, checks
and the question. Pressing **Continue task** or editing files by hand fails the
run. On 2026-11-09 the gate passed three runs in a row against one real
provider and model (DeepSeek `deepseek-v4-flash`).

That is evidence that one worker can finish one task-sized piece of a
specification without being nudged along. It is not evidence that every
provider or model will, that larger or vaguer specifications will finish, or
that several workers can coordinate. Every safety decision still waits for you.

**Nothing outlives Damaian.** When Damaian quits, crashes or is force-quit, every worker exits within seconds and takes every command it started with it. Deleting a session stops its workers, and a worker's own session too. Their worktrees, branches and session logs are kept.

**Removing a worktree.** **Remove worktree** on a finished worker's ⋯ menu removes `.damaian/worktrees/<name>`, after a confirmation. If the worktree has uncommitted changes, a second confirmation names them. **The branch is never deleted**: merging or deleting it is yours, through ordinary Git or by asking a session to. A worktree that was already removed outside Damaian is reported as already removed, and Git's leftover record of it is cleaned up.

**Deleting a worker session.** **Delete session** on a worker's ⋯ menu deletes its conversation, as deleting any session does. A worker that is still running is stopped first. Its worktree and branch are kept; remove the worktree first if you no longer want it.

**Turning workers off** hides every entry point, the board and the controls. Workers that are already running keep running until they finish their turn or Damaian quits. To pause, steer or stop one, turn the setting on again.

## MCP Servers

**Settings › MCP Servers** connects Model Context Protocol servers. Their tools are offered to the assistant alongside the built-in ones. MCP tools need [native tool-calling](#native-tool-calling) on the provider.

Select **New** beside **Configured servers**, then fill in **Server details**: a **Name** and an **ID**, and a **Transport**:

- **Local (stdio)** starts a program on your machine. **Command** is the executable, or a full command line if you leave **Arguments** empty; quote paths that contain spaces. **Arguments** takes one argument per line, and **Environment** one `NAME=value` per line.
- **Remote (HTTP)** connects to a **URL**. For a server that needs a token, set **Auth Token Reference** to a `keychain:` reference and paste the token into **Auth Token**: it is stored in macOS Keychain when you save, and only the reference is written to your config.

Two checkboxes follow. **Enabled — offer this server's tools to the assistant** turns the server on, and **Require approval before each tool call** makes every call wait for your approval. Both start ticked for a new server. **Test Connection** connects with the form as it stands and reports how many tools the server offers, or the error. **Save Server** writes it to your user config, as `mcp_server.<id>.*` keys, and **Remove** deletes it.

Which MCP tools a session may call also depends on its [working mode](#working-modes) and the repository's [permission profile](#permission-profiles): a tool its server does not mark read-only is offered only in Code mode. A repository can turn MCP or a server off, never on.

### Servers, tools and their health

**Configured servers** lists every server with its transport, whether it is enabled, how many tools it has and roughly how many tokens their schemas cost, its auth reference (never the token), and its health:

| Health | What it means |
|---|---|
| **Not contacted yet** | Nothing in any open session has spoken to the server. It is not a sign of trouble, and it is not a sign of health either, so it is never shown green. Damaian starts a server only when a session needs it (see below), so most servers read this until a tool of theirs is used. |
| **Ready** | The last contact listed its tools or answered a call. |
| **Authentication failed** | The server refused the credentials. The row reads "Authentication failed for `keychain:…`", naming the reference you configured, never its value. |
| **Timed out** | Starting it, listing its tools, or a call took longer than its timeout. |
| **Unreachable** | It could not be started or connected to, or it exited before answering. |
| **Failed — not retried automatically** | Three contacts in a row failed in one session. That session stops contacting it and stops offering its tools, and the row says why. |

The time after the health is when it was last observed. **Check** (or **Retry**, when something is wrong) contacts the saved server now and shows what happened. It also clears a **Failed** state in every open session, so their next turn offers the server's tools again. **Test Connection** in the form below still tests the fields as you typed them, before you save.

**Tools.** "N tools" under a server expands its tool list, which is known once the server has been listed at least once. For each tool:

- **Offered** turns the tool on or off. A tool that is off is not offered to the assistant at all, so it costs no tokens and cannot be tried. Its server's other tools are unaffected.
- The approval menu sets whether a call waits for your approval: **Follows the server** (the server's **Require approval** setting, shown as "asks" or "doesn't ask"), **Always asks**, or **Doesn't ask**. A tool's own setting outranks its server's, and it applies to that one tool only: "Doesn't ask" on `search_code` never changes `create_issue`.
- **New** marks a tool that appeared since you last expanded that server's list, so an update that adds a tool does not slip in unnoticed. The mark is remembered in this window's browser storage, so the first time you look after a reinstall nothing is marked.
- **server says read-only** and **pinned** show what the server claims and what you pinned, and each tool shows its own token estimate.

These controls write `mcp_server.<server>.tool.<tool>.*` lines to your user config, the same file the server form writes. A repository, admin or profile setting can only make a tool stricter, and the page shows it when one does: a checkbox locked with "Turned off by repository, admin or profile config", or "Asks anyway" under a tool you set to Doesn't ask. To always send one tool's schema even when the others are deferred, set `mcp_server.<server>.tool.<tool>.pinned=true` in your user config; there is no button for it. The keys are in [CONFIGURATION.md](CONFIGURATION.md).

**A tool its server calls read-only still asks.** A tool's description of itself comes from whoever wrote the server, about a system Damaian cannot see. If that claim could skip approval, a server would only have to describe its writes as reads. So the claim is shown, attributed — the approval card says "The server `<id>` describes this tool as read-only. That is the server's own claim, which Damaian cannot check, so the call still needs your approval." — and it never removes the card. It also cannot get a tool past a permission profile that turns off mutating MCP tools. The claim does still decide whether a tool is *offered* in Ask, Plan and Review modes; offering is not approving. The only way a tool runs without asking is your own **Doesn't ask** for that exact tool (or `require_approval=false` on its whole server).

### Deferred discovery: tools behind search

Each tool's schema is sent to the model with every request, and a large MCP setup can cost thousands of tokens per request before your question is read. The line above the server list states the cost of your configuration against a ceiling, `mcp_deferral_ceiling_tokens` (8,000 tokens by default):

- **Under the ceiling**, every offered tool's schema is sent directly, as before. A small setup pays nothing extra.
- **Over the ceiling**, the model gets one small tool instead, `mcp_tool_search`, plus any pinned tools. It searches by what it needs ("create issue"), gets back up to eight matching tool names with one-line descriptions, and from the next step on the tools it found are callable. In practice the agent takes one extra step the first time it needs an MCP tool in a turn.
- **A server that has never been listed** has an unknown cost, so it is always behind search until something lists it. A search lists such a server once to learn its tools.

Search only finds tools you would be offered anyway: an off tool, a tool the mode or profile excludes, or a Failed server's tools never match. A tool reached through search asks for approval exactly as it would if it had been sent directly.

**Servers start only when used.** Opening a session starts no MCP server. A server is started when a tool of its is called, or when a search needs to list a server it has never seen. The schemas of a server already listed are sent from what Damaian recorded at its last listing, without starting it. A session that never uses an MCP tool starts none. The startup, listing and call timeouts (15, 15 and 60 seconds) are `mcp_connect_timeout_ms`, `mcp_list_timeout_ms` and `mcp_call_timeout_ms`. A call that times out is reported to the assistant as a failed tool call and is never retried automatically: the server may have acted on it.

Every call is recorded, redacted, in the audit log; see [MCP server not working](TROUBLESHOOTING.md#mcp-server-not-working).

## MCP Server Mode

[MCP Servers](#mcp-servers) above is Damaian using other tools. MCP server mode is the other direction: another tool reads a repository through Damaian. An editor or another AI assistant starts `damaian mcp-serve` as an MCP server over stdio. It can then read files, search, and look at the repository map and symbols. Every answer passes through the same path policy and secret redaction as in the app.

**It is read-only.** The server cannot write a file, run a command, start a turn, call a model or reach the network. There is nothing to approve, because a server has no window to ask you in, so nothing that needs an approval is offered. This is the design, not a first version: a server that writes would need its own approval channel.

### Connecting a client

The client starts the server itself. The command is inside the app bundle; nothing is installed on your `PATH`:

```text
/Applications/Damaian.app/Contents/MacOS/damaian mcp-serve --repository /path/to/repo
```

Most MCP clients take a configuration of this shape. The surrounding key names vary between clients, so check your client's own documentation for where it goes:

```json
{
  "mcpServers": {
    "damaian": {
      "command": "/Applications/Damaian.app/Contents/MacOS/damaian",
      "args": ["mcp-serve", "--repository", "/Users/you/code/my-project"]
    }
  }
}
```

- **The repository is fixed when the server starts.** It comes from `--repository` and nothing else. A client cannot name another one, and the `roots` a client announces are ignored. One process serves one repository; to serve two, add two entries.
- **It uses your normal settings and data.** The server reads the same [user config](#settings) and [data directory](#local-data) as the app. To use another data directory, set `DAMAIAN_DATA_DIR` in the entry's environment (most clients have an `env` field). An `allowed_roots` list, if you have one, must include the repository.
- **Open Damaian once first.** The server does not create or upgrade the data directory. If the app (or any other `damaian` command) has never run with that data directory, or the directory belongs to a different version, the server stops and says why.
- **It can run beside the app.** It takes no lock, does not touch your own sessions, and does not stop processes the app started.
- **Messages go to stderr.** Standard output carries only the protocol. Why a server did not start is printed on standard error, which most clients show in their MCP log.

### What it offers

| Tool | What it does |
|---|---|
| `read_file` | Reads a file, or a line range, from the repository |
| `list_directory` | Lists a directory |
| `search_content` | Searches file contents for a pattern |
| `search_codebase` | Searches the index, by keyword or semantically |
| `read_git_status`, `read_git_diff`, `read_git_log` | Reads Git status, a diff and the log |
| `list_worktrees` | Lists the Git worktrees registered for this repository |
| `repository_map` | Returns the [repository map](#the-map-the-assistant-sees): roots, languages, commands, exclusions |
| `find_symbol` | Finds symbol declarations by name or prefix, from the symbol index |

The first eight are the assistant's own [reading tools](#agent-tools-for-reading-and-navigating), with the same arguments and the same refusals. A path outside the repository, a path matching `restricted_patterns` ([Settings](#settings)) or an unregistered `worktree` is refused with the message the assistant would get. A detected credential is replaced with a `[REDACTED_…]` marker in every result.

- **The list is worked out, not configured.** A tool is offered only if Damaian classifies it as read-only, the repository's [permission profile](#permission-profiles) permits it, and `allow_mcp_server` is on. No setting adds a tool.
- **Hooks hide tools rather than being skipped.** The server runs no commands, so it cannot run a [hook](#hooks). An enabled `before_tool` hook sees every tool call, so while one is active for the repository the server offers no tools at all. A repository hook still waiting for your review is not active and changes nothing.
- **Semantic search does not download.** `search_codebase` in semantic mode uses the embedding model only when it is already on disk. Otherwise it returns the index's own ranking and says so in the result.
- **No language server.** `find_symbol` reads the symbol index Damaian builds itself, the same matches `damaian symbols` shows. It never starts a language server, so it does not offer references.

### Turning it off

`allow_mcp_server` decides whether this repository can be served at all. It is on by default. The **Offline private** [profile](#permission-profiles) turns it off, because a client may forward what it reads to its own model. You can turn it off in your user config; a repository can turn it off for itself but never on. When it is off, `damaian mcp-serve` prints why and exits before the client's first message.

### Seeing what a client read

The first tool call of a connection creates a session titled **MCP server: <client name>**. A client that connects and only lists the tools leaves nothing behind. These sessions are hidden from the session list and from [search](#search-and-export). Tick **Show MCP server sessions** under the projects in the sidebar to see them. One opens read-only: its calls show as rows, a line at the top names the client, and there is no prompt box, so you cannot start a turn in it.

Every call is also in the [audit log](TROUBLESHOOTING.md#audit-log) as `mcp_server_call`, with the tool, the redacted arguments, the outcome, `transport: "stdio"`, the server's process id and the client's name. Each process writes `mcp_server_started` and `mcp_server_stopped`. A client's text — its name, its arguments — is treated as data: it is redacted before it is stored and never reaches a model.

## Hooks

A **hook** is a program that runs at one of nine points in a session and
answers with a verdict. It is how you enforce a local rule Damaian does not
know about: "never touch `migrations/`", "run `cargo fmt --check` before a task
is called complete", "ask me before a patch adds a dependency". `AGENTS.md` can
*ask* the model to follow a rule; a hook can refuse the action when it does
not.

**A hook can only narrow.** It may allow, warn, ask you to approve, or deny an
action. There is deliberately no verdict that grants anything, so a hook cannot
undo a working mode or a permission profile. A broken **mandatory** hook
blocks the action; it is never skipped. Hooks run in every mode and under every
profile, because a rule like "never touch `migrations/`" must keep working in
Ask mode too.

A hook is an external program, not a model instruction and not an in-process
plugin. It receives paths, ids and metadata, never file content, patch content
or your prompt. The model never sees a hook's stderr.

### The nine events

| Event | When it runs | What a hook sees |
|---|---|---|
| `session_start` | Before a new session is created. A denial refuses the turn and creates nothing | `{}` |
| `before_context` | Before context is assembled, in a chat turn and in a one-shot edit | `{ flow, explicitPaths }` |
| `before_tool` | Before one tool call is dispatched. A denial refuses that call and the turn continues | `{ tool, paths }`, plus the command, MCP server/tool or diagnostic URL where they apply |
| `after_tool` | After one tool call or approval resume finishes. It observes; nothing is undone | The same fields, plus `outcome`, and for a command `exitCode` and `termination` |
| `before_patch_apply` | When you apply a previewed patch, before anything is written | `{ patchId, files }` |
| `after_patch_apply` | After a patch is applied and recorded. It observes; nothing is rolled back | `{ patchId, files, appliedFiles }` |
| `after_check` | After a validation command's findings are recorded (not for the standalone Run Command endpoint, which records none) | `{ command, exitCode, termination, findingIds }` |
| `before_task_complete` | When the model has answered and the task is about to complete, not at a pause | `{ rounds, filesChanged }` |
| `session_end` | When you delete a session. It only observes; a denial is a warning and does not stop the delete | `{}` |

`before_task_complete` is not dispatched when you answer **Answer now** at the
round budget, because that is your own decision to end the turn and needs no
extra round. `before_tool` is the one event a question (`ask_user`) sees, and
`request_approval` there refuses the question: an answer is not an approval.

Some events have nothing to approve or nothing left to undo. What each verdict
means at each event is in [What a verdict means](#what-a-verdict-means) below.

### Configuring a hook

Hooks use the same flat key format as the rest of Damaian's config. Put them in
your user config (`<data_dir>/config/user.conf`) or in a repository's
`.damaian/config.conf`:

```text
hook.no_migrations.command=/bin/sh
hook.no_migrations.args=/Users/me/bin/no-migrations.sh
hook.no_migrations.events=before_patch_apply|before_tool
hook.no_migrations.mode=mandatory
hook.no_migrations.order=10
hook.no_migrations.timeout_ms=2000
hook.no_migrations.enabled=true
```

| Key | Meaning |
|---|---|
| `hook.<id>.command` | The executable. Required. A user hook is an absolute path or a name found on `PATH`; a repository hook's command must resolve inside the repository or be an absolute system path |
| `hook.<id>.args` | Arguments, separated by `\|`. An argument may contain a space |
| `hook.<id>.events` | One or more of the nine events, separated by `\|`. Required |
| `hook.<id>.mode` | `mandatory` (default) or `optional` |
| `hook.<id>.order` | An integer, default `0`. Hooks run by `order`, then by id |
| `hook.<id>.timeout_ms` | A deadline in milliseconds, `1`–`60000`. Defaults: 2,000 for `session_start`, `before_context` and `before_tool`; 5,000 for `session_end`; 10,000 for the other five |
| `hook.<id>.enabled` | `true` (default) or `false`. A repository may switch off a hook it defined; it cannot switch off yours |

The id is `[a-z0-9_]{1,40}`. Every configured hook appears in **Settings ›
Hooks**, which shows its source, events, command line, whether it is active,
and whether a failure blocks or warns. A user hook has an **Enabled** toggle
there; a repository hook is switched by review instead.

### Writing a hook

The hook is run directly, not through your login shell. It gets the event as
one JSON object on standard input:

```json
{
  "event": "before_patch_apply",
  "hookApiVersion": 1,
  "sessionId": "session_...",
  "taskId": "task_...",
  "mode": "code",
  "profile": "full",
  "repositoryRoot": "/Users/me/work/app",
  "hookDepth": 0,
  "payload": {
    "patchId": "patch_...",
    "files": [{ "path": "migrations/003_add_index.sql", "status": "modified" }]
  }
}
```

It answers on standard output with exit status 0:

```json
{
  "hookApiVersion": 1,
  "verdict": "deny",
  "reason": "migrations/ is applied by the release process, not by hand",
  "findings": [],
  "context": []
}
```

- Empty output (whitespace only) is `allow`. Any other output must be one JSON
  object with `hookApiVersion: 1`.
- `verdict` is `allow`, `warn`, `request_approval` or `deny`; absent means
  `allow`. `reason` is required for `deny` and `request_approval`.
- `findings` are ordinary Damaian findings with source **Hook**. `context` is
  accepted only at `session_start` and `before_context`, where it enters the
  turn as a bounded `hook_context` item. `commands` asks Damaian to run a local
  command (see below).
- The response is a closed schema. An unknown field, an unrecognised verdict,
  an unknown `hookApiVersion`, malformed JSON, output over 64 KiB, a non-zero
  exit or a timeout is a failure, not a quiet `allow`. A hook that tries to
  widen is recorded as a widening attempt and then treated as malformed.
- Output is bounded and redacted before Damaian shows or stores it: 64 KiB of
  stdout, a 1,000-character `reason`, 20 findings, 4 context entries of 4,000
  characters each, and 3 commands. stderr is kept to its last 8 KiB, redacted, and shown only to you.

The process gets a **cleared environment**: `PATH`, `HOME`, `USER`, `LANG` and
`TMPDIR` if set, plus `DAMAIAN_HOOK_ID`, `DAMAIAN_HOOK_EVENT` and
`DAMAIAN_REPOSITORY_ROOT`. It does not get your model API key or any MCP
token. It runs in the repository root, whatever the session's working mode or
profile is.

### What a verdict means

Each event maps the four verdicts onto what it can actually do:

| Event | `deny` | `request_approval` | `warn` |
|---|---|---|---|
| `session_start` | The turn is refused before a session exists, and the reason is shown | Treated as `deny` | Proceed, warning finding |
| `before_context` | The turn fails with the reason as the assistant message | Treated as `deny` | Proceed, warning finding |
| `before_tool`, command | No proposal is stored; the tool result names the hook and reason | The command is forced to an approval card, with the hook's reason on it; a blocked command stays blocked | Proceed, warning finding |
| `before_tool`, MCP call or diagnostic | The call is refused and the turn continues | The call takes an approval card even if it would have run unasked | Proceed, warning finding |
| `before_tool`, patch or edit | The call is refused; no patch is stored | Satisfied by the existing review step; recorded as a warning | Proceed, warning finding |
| `before_tool`, any other tool | The call is refused | Treated as `deny`: there is no approval step to move it to. A question (`ask_user`) is refused | Proceed, warning finding |
| `before_patch_apply` | The apply is refused; nothing is written | Satisfied, because applying is your own action; recorded as a warning | Warning on the result; the apply proceeds |
| `before_task_complete` | The task does not complete; the reason goes to the model, which gets another round within the existing budget | Treated as `deny` | Complete, warning finding |
| `after_tool`, `after_patch_apply`, `after_check` | Nothing is undone. An error finding; at `after_tool` the reason is also appended to the tool result | Treated as `warn` | Warning finding |
| `session_end` | Treated as `warn`. Audit only | Treated as `warn` | Audit only |

A failure follows the same direction: a **mandatory** hook's failure (non-zero
exit, timeout, malformed output, version mismatch, output too large, a spawn
failure, `changed_since_review`, or a hook ended by Stop) becomes `deny`; an **optional** hook's
failure becomes a warning and the action proceeds.

`deny` short-circuits the remaining hooks for that event. The others run, and
the strongest verdict wins: `deny` > `request_approval` > `warn` > `allow`,
regardless of order. So a later hook can still deny an action an earlier one
merely asked about.

### Mandatory is the default

A user who writes a hook to enforce a rule wants the rule enforced when the
hook itself is broken, not silently skipped. So `mode` defaults to
`mandatory`, and a timeout, a typo in the script, a crash or malformed output
blocks the action. Use `mode=optional` for advice: a linter, a notifier, or
anything that should never stop your work.

The choice is per hook and shown as **If it fails: blocks** or **If it fails:
warns** in Settings, so "what happens if this breaks?" is answerable without
reading the config.

### A worked example: `cargo fmt` before completion

The useful way to require a check is for the hook to run it and deny when it
fails. The denial sends the reason back to the model, which gets another round
and can fix the problem:

```sh
#!/bin/sh
# ~/bin/no-unformatted.sh
if cargo fmt --all -- --check >/dev/null 2>&1; then
  printf '%s\n' '{"hookApiVersion":1,"verdict":"allow"}'
else
  printf '%s\n' '{"hookApiVersion":1,"verdict":"deny","reason":"cargo fmt --check failed; run cargo fmt --all"}'
fi
```

```text
hook.fmt.command=/bin/sh
hook.fmt.args=/Users/me/bin/no-unformatted.sh
hook.fmt.events=before_task_complete
```

No executable bit is needed because `/bin/sh` reads the script. The check runs
as your own trusted program, outside the mode and profile; the hook's verdict
is all that comes back. Do not ask Damaian to run `cargo fmt` through the
`commands` field instead: a command with side effects needs approval, a hook
never raises an approval card, and the command's result would not change the
hook's verdict anyway.

### Repository hooks and review

A repository may ship a hook definition in its `.damaian/config.conf`, but it
arrives **pending**, not running. Damaian shows the full command line, events
and fail direction in a consent dialog; **Decline** is focused by default, and
dismissing the dialog records no decision and asks again next time. Approving
records a hash of the exact definition, including the contents of any script
inside the repository, in your user config as
`hook_review.<repository_id>.<hook_id>`.

- If the repository later changes the definition or the script, the hook
  becomes **changed since review** and stops running until you approve the new
  definition. A mandatory hook fails closed while it is in that state.
- A **declined** hook never runs. It is not listed in the consent notice
  again, but **Settings › Hooks** still shows it with **Approve**, so a
  mistaken decline is reversible.
- A repository can never change, disable, retime or make optional a hook that
  your config or an administrator's config defines. Those keys are refused
  and shown in the audit log by key and class.
- A profile cannot carry a hook, so importing a permission profile cannot add
  one.

### Reviewing, enabling and testing from the CLI

The command-line tool reads the same config and data directory as the app:

```bash
damaian hooks /path/to/repo
damaian hook-review /path/to/repo no_migrations approve
damaian hook-review /path/to/repo no_migrations decline
damaian hook-run /path/to/repo no_migrations before_tool
```

`hooks` lists every hook with its source, events, fail direction, activation,
command line and, for a repository hook, its review hash. `hook-review` writes
only your user config and
audits the decision as `hook_reviewed`; an approval at a hash that is no longer
current is refused. `hook-run` runs one hook against a representative event
payload and prints its verdict, failure kind, duration and redacted stderr —
the fastest way to debug a script.

A test run does not count as an invocation in the audit log. The shell's
**Test** button and `damaian hook-run` both refuse a repository hook that is
pending, changed since review, declined or disabled; make it active first. A
user's own disabled hook can still be tested.

### What a hook may ask Damaian to run

A hook's `commands` field asks Damaian to run up to three local commands and
turn their output into findings. It is deliberately narrow:

- Only a command policy would run **unasked** in this session's mode and
  profile is run. Ask mode refuses them; a command that needs approval, or
  that the profile blocks, is refused. A hook never raises an approval card.
- Each run is bracketed by an action marker, so [crash
  recovery](#after-a-crash) sees it, and its findings belong to the session.
- A requested command's result does not change the hook's verdict. A rule that
  depends on a check runs the check itself, as the `cargo fmt` example does.
- A hook never sees its own requested command's `before_tool`/`after_tool`
  event. Requested commands can nest hooks, but only to a depth of two; past
  that the nested dispatch is skipped, the command still runs, and a warning
  finding and `hook_depth_exceeded` audit record say so.

## Skills

A **skill** is a folder of instructions for one kind of work, such as reviewing
a change or upgrading a dependency. Damaian gives them to the model only when
the skill is used, so a long checklist costs nothing in the turns that do not
need it. For rules that should always apply, use `AGENTS.md`; to *enforce* a
rule, use a [hook](#hooks).

**A skill grants nothing.** It cannot change the working mode, the permission
profile, an approval or a command rule, and your request and Damaian's safety
policy rank above it. Listing, reviewing, enabling or choosing a skill never
runs one of its files.

### Where skills live

| Kind | Folder | Before it can be used |
|---|---|---|
| Your own | `<data_dir>/skills/<name>/` | You turn it on, once, for every repository |
| A repository's | `.damaian/skills/<name>/` in the repository | You review it, and again whenever any of its files changes |

If both have the same name, yours is used and the repository's is listed as
**not used**. Damaian reads no other folder, and downloads no skills.

To add your own, open **Settings › Skills**, select **Add from folder…** and
choose a folder that contains a `SKILL.md`. Damaian checks it and keeps a copy,
so later changes to the original folder have no effect. To change a skill,
edit Damaian's copy: **Show in Finder** opens its folder. Two working examples
are in [`examples/skills/`](../examples/skills/README.md).

### Popular skills

Damaian comes with a few skills, listed under **Popular skills** in **Settings ›
Skills**. They are off: nothing about them reaches the model until you turn one
on.

| Skill | What it is for | From |
|---|---|---|
| `code-review` | Review your changes and list what is wrong | Damaian |
| `test-driven-development` | Write a failing test first, then the code | Superpowers, adapted |
| `systematic-debugging` | Find the cause before changing anything | Superpowers, adapted |
| `web-guidance` | Current advice for HTML, CSS and browser JavaScript | Google's Modern Web Guidance, adapted |
| `write-a-skill` | Turn your way of working into a skill | Damaian |

Select **Turn on…** to read the whole skill with its source and licence, then
**Turn on**. Damaian makes your own copy in the folder above and the skill moves
to **Your skills**. From then on it is yours like any other: edit it, turn it
off or remove it. **Remove** deletes your copy with your changes, and the
original is offered again under **Popular skills**.

An update of Damaian never changes your copy. When it brings a newer version of
a skill you copied, the row says so. **See new version…** shows which files
changed and warns you if you edited your copy. **Keep mine** leaves yours alone
and asks again only when there is another version. **Use new version** replaces
your copy, and your changes to it are lost.

### Reviewing and turning on a skill

Skills are text somebody else may have written, so Damaian shows you the whole
package before you decide: where it comes from, what it says it needs, its
files, any settings Damaian ignores, and the full `SKILL.md`. Characters that
are invisible or reorder text are written out, for example `\u{202e}`.

- **Your own skill:** tick **Enabled**, read it, then select **Turn on**. If
  you edit its instructions afterwards it stays on; if what it says it needs
  changes, Damaian asks you to look again.
- **A repository's skill:** select **Review…**, then **Approve** or
  **Decline**. The approval covers exactly the files you were shown. If any of
  them changes, scripts included, the skill stops until you review it again. A
  declined skill still reads **needs review**, so a mistaken decline can be
  corrected.

If the package changes while the dialog is open, the approval is refused. Clear
**Enabled** to turn a skill off: your own everywhere, a repository's in that
repository only. **Remove** deletes Damaian's copy of your own skill; a
repository's skill is never deleted.

### Using a skill

- **You choose it.** Select **Skill** beside the working mode in the composer.
  The menu lists the skills that are ready for the current mode. The choice
  shows as a chip, applies to your next message, and lasts until that task
  ends, including when the turn stops for a question or an approval and after
  each patch you apply. Before you send, **×** takes it back.
- **The assistant loads it.** The model sees the names and short descriptions
  of the skills that are ready, and may load one that fits. It never replaces
  the one you chose.

The conversation shows a line when a skill is loaded, such as *Using skill
`code-review` (your skill, version 1.0.0).* If the skill you chose cannot be
used, the message is not sent: Damaian says why, and your text and choice stay
in the composer.

A skill can say which tools, commands and hosts it expects. Damaian compares
that with your mode and profile and adds a line for each one it refuses or will
ask you about, for example *Damaian will ask you first*. The turn goes on, and
every command still takes its usual approval, a script from the skill included.

The [context inspector](#inspecting-and-controlling-context) lists a loaded
skill among the instructions, and the size of the list the model chooses from
as **Skill catalogue**. Known credentials are redacted from a skill before it
is sent.

[Worker sessions](#worker-sessions) have no skill picker and do not take over
the skill of the session that started them. Work that Damaian starts itself,
such as resuming after a crash or reworking a stale patch, does not carry the
skill you chose either.

### Writing a skill

A skill is a folder with a `SKILL.md`: settings between two `---` lines, then
the instructions in Markdown.

```text
---
name: code-review
description: Review the current diff for correctness and list findings.
version: 1.0.0
modes: [ask, plan, review]
tools: [read_git_diff, read_file]
commands: [cargo test]
network: none
memory: none
completion: Every finding names a file and a line.
---
Read the uncommitted changes first, then the code they touch.
```

| Setting | Meaning |
|---|---|
| `name` | Required. The folder's name: up to 64 lower-case letters, digits and `-` |
| `description` | Required, up to 2,000 characters. The model sees the first 160 or so when it chooses a skill, so say early what it is for |
| `version` | Up to 32 characters, for people to read |
| `modes` | The [working modes](#working-modes) the skill may be used in; all of them if you leave it out |
| `tools`, `commands`, `network`, `memory` | What the skill expects to use. Shown at review and checked when it is used, never granted |
| `completion` | What must be true when the work is done |

Any other setting is ignored, and the review says so. That includes
`allowed-tools`, which other tools use to grant permissions. Reference files
and scripts can sit beside `SKILL.md`; the model reads one when the
instructions point to it.

A package may hold up to 1,000 files and 16 MiB, with a `SKILL.md` of up to 64
KiB and no symbolic links. The instructions themselves may take up to about
4,000 tokens; a longer skill is refused when it is used, never cut short.

### Skills from the command line

```bash
damaian skills /path/to/repo
damaian skill-add examples/skills/security-review
damaian skill-add --popular code-review
damaian skill-enable /path/to/repo security-review
damaian skill-review /path/to/repo release-notes approve
damaian ask /path/to/repo --skill security-review "Check my uncommitted changes."
```

`skills` also lists the [popular skills](#popular-skills) you do not use, and
`skill-add --popular <name>` makes your own copy of one, still off.
`skill-review … approve` prints the whole package and waits for a typed `yes`.
`skill-enable` prints it too, and turns your own skill on without asking.
`skill-disable <repo> <name>` turns a skill off, and `skill-remove <name>`
deletes your own. `ask --skill` stops with the reason if the
skill cannot be used, and sends nothing.

To turn the feature off, set `skills_enabled=false` in your
[user configuration](#settings). A repository may turn skills off for itself,
never on. All keys are in the
[Configuration reference](CONFIGURATION.md#skills).

## Browser Diagnostics

When a browser MCP server is configured, such as a Playwright server under
[**Settings › MCP Servers**](#mcp-servers), the assistant can look at a web page the way you see it.
It can open a URL and report what the page did, or run a short scenario:
fill a field, click a button, wait, take a screenshot. This is how it finds
problems that `curl` cannot see, such as a script that throws on load and
leaves a button with nothing attached to it.

### Setting it up

Damaian works with the official
[Playwright MCP server](https://github.com/microsoft/playwright-mcp). It needs Node.js and
Google Chrome on your Mac. Add a **Local (stdio)** server with an **ID** of `playwright`, the
**Command** `npx`, and these **Arguments**, one per line:

```text
-y
@playwright/mcp@latest
--headless
--isolated
```

`--headless` keeps a browser window from opening for each check. `--isolated` uses an empty,
temporary browser profile, so a check never sees your own sign-ins. Press **Test Connection**
once before you use it: the first start downloads the server and can take a while.

A page cannot hold a check up with a dialog: `alert`, `confirm` and `prompt` are answered as
if you had pressed **Cancel**, and the card shows a warning for the last two. A scenario stays
on the site you approved, and ends at its first step that fails.

### What needs your approval

- **Inspecting a local page** (`localhost`, `127.0.0.1`, `[::1]`) runs
  without asking. It only opens the page and reads it.
- **A scenario on a local page** asks first, because it types and clicks. The
  prompt shows the steps and the target origin. **Allow for this session**, in
  the card's ⋯ menu, covers later local scenarios in the same session.
- **Anything outside your machine**, whether an inspection or a scenario, asks
  every time and shows the origin it will reach. The session option never
  covers a remote URL.

### The diagnostic card

Each diagnostic that ran leaves a card under the assistant's answer:

- **The header** counts what went wrong, for example *Browser diagnostic
  found 1 page error, 2 console warnings.* A page with no problems reads
  *found no page errors, console problems, or failed requests.*
- **The target line** says *Inspected* or *Scenario*, and the URL.
- **The page line** gives the final URL, the HTTP status and the page title.
- **Page errors** are uncaught exceptions: the first thing to read when
  something "does nothing".
- **Console** lists errors and warnings in the order the page logged them,
  with the source file and line when the browser gave one.
- **Failed requests** lists requests that could not be sent, and responses of
  400 or above.
- **Failed steps** lists the scenario steps that did not succeed.
- **Screenshots** are thumbnails. **Reveal in Finder** selects the image file
  on disk.
- **Page summary** opens the page's buttons, form fields, status text and a
  visible-text excerpt.

A list longer than five items shows the first five and a **Show all** toggle.

**A page with errors is a successful diagnostic.** The header says *found*,
and the assistant is meant to read the errors, not retry. Only a header that
says **Browser diagnostic failed** means the diagnostic itself did not run:
the browser could not start, a step's arguments were rejected, or it timed
out. Repeating a failed call counts toward the retry limit; finding page
errors does not.

What the assistant reads is the same summary as the header, as text.
Everything in it has been through the secret scanner first. Screenshots are
for you; they are not sent to the model.

Cards survive a reload and a restart. A browser server that is not
Playwright-shaped still works, but its card has no problem lists: only the
header, any screenshots, and a **Diagnostic output** disclosure with the raw
result (see
[TROUBLESHOOTING.md](TROUBLESHOOTING.md#browser-diagnostics)).

## Findings

A **finding** is one problem a check reported: a compiler error at a file and
line, a failing test, a lint rule, a browser console error or failed request, a
hook's own finding or warning, a diagnostic a language server published, or a
whole check that failed in a way Damaian could not take apart. Findings come
from the checks the assistant runs during a conversation, from its browser
diagnostics, from [hooks](#hooks), and from a configured
[language server](#language-servers). They belong to the session.

Every command the assistant runs has a **purpose**, and the purpose decides
whether a failure becomes a finding.

- **Check** commands produce findings. A check is a detected project
  validation (`cargo test`, `npm run lint`), a command the command policy
  knows as a validation, the same check run by another package manager or a
  build wrapper (`pnpm run test`, `./gradlew test`), or one whose output a finding parser reads
  (`cargo build`, `cargo check`, `cargo clippy`, Biome). So is a command whose
  tool, script or task name says it checks something: `phpunit`, `make test`,
  `scripts/run-tests.sh`, `npm run specs:check`. Only a failed check
  [blocks a plan step](#what-each-step-says).
- **Exploration** commands do not. These are the assistant looking around:
  searches (`grep`, `rg`, `find`), listings (`ls`, `pwd`, `du`, `stat`,
  `file`), program lookups (`which`, `type`, `whence`, `command -v`), text reads (`cat`, `head`, `tail`, `wc`, `sed` without `-i`, `awk`,
  `sort`, `uniq`, `cut`, `echo`, `true`, `read`), and git reads (`status`,
  `diff`, `log`, `show`, `rev-list`, `rev-parse`, `branch --list`,
  `worktree list`, `ls-files`, `grep`), including pipelines and `&&`/`||`/`;`
  chains of those, with a leading `cd <dir>` or `set -e`/`set +e` ignored. A
  `for`, `while` or `until` loop counts when every command it runs does, so a
  loop that reads files is exploration and one that deletes them is not. A
  command with `$(…)` or backticks never counts. A search that matched nothing or a path
  that does not exist is an answer, not a problem in your code, so its output
  still reaches the assistant and no finding is recorded.
- **Other** commands, including any command Damaian does not recognise,
  produce findings as a check does, but do not block a plan step.

### The findings list

The header ⋮ has a **Findings** item while the session has any findings; it
reads **Findings (2 open)** when some are open, and is disabled when the session
has none. It opens the findings list above the prompt, upward over the
conversation. Escape or a click elsewhere closes it. With open warnings but no
open error, the list opens showing errors and warnings rather than only errors,
so it is not empty.

Nothing outside the list offers to fix findings. The repo bar used to show a
**Fix N errors** button for as long as one finding stayed open, and a failed
command's finding stays open until you dismiss it, so the button kept offering
to fix a failure later work had already made moot. Repair is always a choice
you make in the list, with **Fix selected**.

The list groups findings by source (Compiler, Tests, Lint, Security, Hook,
Browser console, Network, Browser scenario, Code review, Language server,
Unparsed checks), then by file. Two filters choose
what is shown:

- **Severity:** Errors (the default), Errors and warnings, or All severities.
- **Status:** Open (the default), Open and stale, or All statuses.

"Showing 2 of 5" tells you how much the filters hide.

Each row shows the summary, the location when the tool reported one, and a
collapsed **Details** with the tool's own excerpt. Click the location to open
the file at that line, the same way a file reference in a reply does. A
finding whose tool gave no location has none. Damaian does not guess one.

### Dismiss and Restore

**Dismiss** hides a finding you have decided not to act on. It stays in the
session, and **Restore** (under the *All statuses* filter) brings it back.
Dismissing is not suppression: if a later check reports the same problem, it
is a new finding and it appears again.

### Fix selected

Tick the findings you want repaired and press **Fix selected**. The assistant
gets a request naming exactly those findings, with their locations and
excerpts, not the raw tool log, and runs an ordinary turn that can read, edit
and re-run the check.

Only **open** findings are sent. A stale, dismissed or fixed finding in the
selection is left out, and a note says how many were left out and why. If
nothing is left, nothing is sent.

**Fix selected** shows the exact repair prompt in a confirmation before
sending. **Send** starts the turn; **Cancel**
sends nothing and leaves your selection. The prompt is the whole request: the
finding ids, their summaries and the excerpts the assistant will see. If every
selected finding is a generic command failure with no file location, the
confirmation says it is likely an environment or `PATH` problem rather than a
code defect, so a missing tool is not turned into a code change by accident.

### What stale means

A finding records a fingerprint of its file when the check ran. If the file
has changed since, the finding is **stale**: the line it points at may no
longer hold the problem, or may hold different code. A stale finding cannot be
selected for a fix, because repairing against a location that has moved is
how an edit lands on the wrong lines. Re-run the check to get current
findings. If the file is changed back, the finding is open again.

A finding without a location, or whose file could not be read when it was
recorded, never goes stale.

### Known limits

- **Commands you run outside a conversation record no findings.** Only the
  checks the assistant runs inside a turn, including ones you approved, are
  recorded.
- **Some checks are not taken apart.** `cargo build`, `check`, `clippy` and
  `test`, Biome (`npm run lint:web` and similar), and browser diagnostics are
  parsed into individual findings. `cargo nextest` and any other check give one
  **Unparsed checks** finding per failed run, with the end of its output in
  Details.
- **A browser location opens a file only when exactly one file matches.** A
  bundled script, a file served from another origin, or a path that matches
  two files in your repository is shown without a location.
- **A language-server diagnostic has no task.** It is recorded when the findings
  panel refreshes, with the source **Language server** and its range, but with
  no task id: it is never attached to a plan step and never blocks one by
  itself. A diagnostic that a later edit republishes unchanged is recorded
  again, and the earlier one turns [stale](#what-stale-means). Diagnostics
  arrive after the first symbol search has let a configured server open the
  files
  ([details](TROUBLESHOOTING.md#symbol-search-shows-only-likely-results-or-a-language-server-will-not-start)).

Where a finding's full output lives, and how to read findings from the
session log, is in
[TROUBLESHOOTING.md](TROUBLESHOOTING.md#findings).

## Provider Limits and Retries

A model provider can refuse a call — rate limiting ("you are going too fast"), a
transient overload, or an exhausted quota or balance. When the refusal is
transient, Damaian retries automatically: the progress indicator says how long
it is waiting (for example "Provider refused — retrying in 12s"), and you can
stop the turn at any point during that wait. Retrying gives up after a bounded
number of attempts and at most 90 seconds of total waiting.

If the provider still refuses, the turn ends with a message that names the
reason and carries the provider's own words — which is where you learn what to
top up. The task keeps its plan, so you can resume the same work once the
provider recovers or after you fix your account.

Damaian never switches to a different provider on its own. If you have a second
provider configured with its own API key, a refused turn instead pauses on an
offer that names both providers: **Answer this turn with …?** Choose:

- **Keep it failed** — the default, and the focused button. The turn fails
  exactly as it would have without the offer.
- **Answer with …** — the same request is sent to the other provider, the turn
  continues there, and its plan carries over unchanged. A note in the
  conversation ("Switched to … for this turn after … refused it") marks where
  the other model took over, and it stays there after a reload.

The offer is for that one turn only. There is no "always" option, nothing is
written to your configuration, and your next turn starts on your configured
provider again — if it refuses too, you are asked again. If the other provider
also refuses, the turn fails; you are not offered a third choice. If Damaian
stops while the offer is open, it is shown again under **Still waiting for
you** when you return.

Only the desktop app makes this offer. For a quota or balance refusal, the other
provider must use a different API key, since two providers reading one key are
the same account.

## Capping What One Turn May Spend

`agent_max_task_tokens` stops a turn once it has spent that many tokens, rather
than letting a stuck agent run up a bill:

```text
agent_max_task_tokens=120000
```

**The cap is per turn, not per session or per day.** One turn is one thing you
asked for — one message and everything Damaian does to answer it, including
every tool call and every model call it makes along the way. Ten turns with a
120000 cap can spend 1.2M tokens between them. Read it as "no single request
may cost more than this", and set it against what one large request should
reasonably cost, not against your budget for the week.

There is no default: without this setting, nothing caps a turn's tokens and
`agent_max_tool_rounds` and `agent_max_exploration_rounds` are the only bounds.
The minimum accepted value is 1000 — below that, a turn would stop before it
could do anything.
With the cap set, a turn that reaches its action-round limit continues on its own
instead of pausing for **Continue** ([While a turn runs](#while-a-turn-runs-and-how-it-ended)),
and what it sends stays bounded so a long turn does not grow without limit:
when the model's context window is known, by `conversation_window_share` of that
window (older results are first shortened to brief records, and only if that
cannot fit are the oldest rounds dropped down to `agent_max_turn_messages`, while
the newest ones stay);
when it is not known, by `agent_max_turn_messages` alone.

When a turn stops this way you see **Token budget exhausted** under the answer,
and the reply names what was finished and what was left. Nothing is lost:
raise the cap and ask again, and the turn picks the plan up where it stopped,
keeping the evidence its earlier steps had already gathered.

This is different from **Tool budget exhausted**, which means the turn used its
action rounds and you chose **Answer now**. One ran out of rounds; the other ran
out of money.

A repository's own `.damaian/config.conf` may only tighten this cap: it can
lower one you set, or introduce one where you had none, but it can never raise
or remove yours.

## What a Turn Cost

Every assistant reply carries a line underneath it saying what the turn used:

```text
12,714 tokens · 3 model calls
```

The count covers the whole turn, not the last request. A turn that used tools
makes several model calls, and each one re-sends the assembled context, so
three calls cost roughly three times what one does. The line survives a reload,
so you can look back at what an old conversation spent.

The line also names the model the task ran on, for example `12,714 tokens · 3
model calls · deepseek-v4-flash`. If you switched models in the
[model picker](#choosing-the-model-and-effort) partway through a task, it lists
each one in the order they were first used, `deepseek-v4-flash →
deepseek-v4-pro`, rather than only the model the task started on. A task
recorded before Damaian kept the model of each call shows only its starting
model.

**"Estimated" means Damaian counted the tokens itself** rather than being told.
Most providers report exact usage and the figure is then shown without the `~`
or the marker. It falls back to an estimate when:

- the provider does not report usage, or rejects the request for it;
- you stopped the turn mid-answer, so no final report arrived;
- the app crashed while a call was in flight, and the call is counted from what
  was sent rather than lost.

A turn mixing both is marked estimated overall — a total is only as reliable as
its least reliable part. The estimate is a size-based approximation and is not
exact; treat it as a rough scale, not a bill.

### Showing a cost

Damaian ships no price list. Prices change, and a stale table would report
confident wrong numbers. If you want a cost figure, give it your own rates per
million tokens. The figure is always shown with a `$` sign, so enter your
rates in US dollars:

```text
model_provider.deepseek.price_per_million_input_tokens=0.27
model_provider.deepseek.price_per_million_output_tokens=1.10
```

Both are required; one alone would produce a number that quietly omits half the
spend. The result is labelled `at your rates`, because it is your arithmetic
rather than the provider's invoice. Anything under a hundredth of a cent shows
as `<$0.0001` rather than rounding to zero.

**One rate per direction may not fit your provider's pricing.** Some providers
vary by time of day — DeepSeek, for instance, doubles both its cache-hit and
cache-miss rates during weekday peak hours — and Damaian has no way to tell
which price window applied, so pick the rate matching how you mostly work and
read a time-varying provider's figure as an order of magnitude rather than an
amount owed. Cache pricing itself has its own dedicated rate; see
[Prompt cache hit rate](#prompt-cache-hit-rate) below. The token counts
themselves are exact wherever they are not marked estimated.

Where a provider does report a cost of its own, that figure is shown instead
and carries no such label.

### Prompt cache hit rate

Where a provider serves part of a request's input tokens from its own prompt
cache and reports the split, the turn's usage line adds a hit rate:

```text
12,714 tokens · 3 model calls · at most $0.0018 at your rates · 75% cached
```

**The hit count is measured only — never estimated.** There is no way to
estimate a cache hit from a payload's size, so a turn with no provider-reported
usage shows the estimated token total described above but no cache figure at
all, rather than a guessed one.

**"Not reported" is not 0%.** Hovering the usage line explains why no
percentage shows: either this provider never reports a cache split, or it
reported one but the turn had no input tokens to measure it against. Both read
as "the split cannot be seen from here," never as "nothing was cached" — an
actual 0% only appears when the provider explicitly reports zero cached tokens
for a call that had some to report on.

If some of a turn's model calls reported a split and others did not, the
percentage covers only the calls that did, and the label says how many:
`75% cached (of 2 of 3 calls)`.

**Cost.** Configure a cached rate to price the split exactly:

```text
model_provider.deepseek.price_per_million_input_tokens=0.27
model_provider.deepseek.price_per_million_output_tokens=1.10
model_provider.deepseek.price_per_million_cached_input_tokens=0.028
```

With a cached rate set and a split reported, the cached and uncached tokens are
billed at their own rates. Without one, Damaian still shows a figure — computed
at the full input rate on every input token, and labelled **at most** — rather
than nothing, because the error can only run one direction: charging the
uncached rate on tokens that were actually cheaper can only overstate the cost,
never understate it. A figure that could understate the true cost is
suppressed instead, the same rule the missing-base-rate case above follows.

A hit rate reflects what today's conversation happened to hit in the
provider's own cache, not a setting you can raise, and Damaian does not yet
change how a request is assembled to make a hit more likely — see
[Cache hit rate reads "not reported", or seems low](./TROUBLESHOOTING.md#cache-hit-rate-reads-not-reported-or-seems-low)
if a rate you expected to see is missing or lower than you expected.

## Local Data

Damaian stores audit records, sessions, and patch proposals locally. By default, global app data is stored under:

```text
~/Library/Application Support/DamaianClient
```

`DAMAIAN_DATA_DIR` is an optional override, not the default. During development you can set:

```sh
DAMAIAN_DATA_DIR=.damaian
```

This keeps Damaian data inside the current working directory. If you prefer a home-directory dotfolder, launch with:

```sh
DAMAIAN_DATA_DIR=~/.damaian
```

Your own settings live inside that directory too, at `config/user.conf`, so `DAMAIAN_DATA_DIR` moves them along with everything else. A run with the variable set reads the `user.conf` under *that* directory and not your usual one — which is what makes it a clean way to try a different provider without touching your real configuration.

Repository-scoped config remains separate and lives at `.damaian/config.conf` inside the selected repository.

Two parts of that directory hold copies of your files exactly as they were, credentials included, because their job is to put a file back byte for byte: `checkpoints/` (session checkpoints) and `rollback/` (patch rollback). They never leave your machine, and they are not safe to attach to a bug report. Session logs hold your prompts and file content, so the same applies to them.

`symbol-index/<repository_id>.json` holds the derived symbol index and cached reference answers. It is safe to delete, and Damaian rebuilds it on the next symbol search; [Troubleshooting](TROUBLESHOOTING.md#symbol-search-shows-only-likely-results-or-a-language-server-will-not-start) shows how to force that.

## The Command-Line Tool

This guide mentions `damaian` commands, such as `damaian config-show` or `damaian profile-set`. Packaged builds carry the command-line tool inside the app, at `/Applications/Damaian.app/Contents/MacOS/damaian`, mainly so an MCP client can start [MCP server mode](#mcp-server-mode). It is not put on your `PATH`; type the full path, or add an alias yourself. A build without that file predates the bundled tool. From a source checkout you run it as `cargo run -p damaian-cli -- <command>`; see [DEVELOPMENT.md](DEVELOPMENT.md#cli). Either way it reads and writes the same [user config](#settings) and [data directory](#local-data) as the app.

## Safety Model

Damaian keeps the local app in control of important effects:

- The model does not read files directly.
- The model does not write files directly.
- File edits are previewed before application.
- Assistant commands run without approval only when Damaian classifies them as read-only; they run directly on your machine.
- Every other command requires your approval before it runs, unless you [allowed that exact command always](#allow-always) for that repository.
- Restricted files and detected secrets are redacted or blocked by policy.
- A [permission profile](#permission-profiles) per repository can narrow all of this further, and never widen it.
- A [skill](#skills) is instructions only: it cannot approve a command or change your mode or profile, and a repository's skill is not used until you review it.
- A push and a pull request each need their own approval, and Damaian never force-pushes ([Pull Requests](#pull-requests)).
- Another tool reading through [MCP server mode](#mcp-server-mode) can only read, under the same path policy and redaction.
- Important actions are recorded in a local audit trail.

## Troubleshooting

If the app shows "Repository is required", select **+** beside **Projects** and pick a working folder.

If model calls fail, open Settings and confirm the **Model API Key** status is **Saved**, or, for the command-line tool or a development build, confirm that `model_api_key_env` names an environment variable and that the variable is set before launching ([Environment variables](#environment-variables-cli-and-development-only)).

If the assistant announces a file change, such as `Let me create all the necessary files:`, but no patch appears, its reply was cut off at the model's output limit. Ask it to create fewer files at a time, or raise **Max output tokens** in **Provider details**. See [Output and Context Limits](#output-and-context-limits).

If the assistant answers questions but never proposes file changes or uses MCP tools, check that [Native tool-calling](#native-tool-calling) is still on for the provider.

If macOS warns that the app is from an unidentified developer, see [macOS Installation](./MACOS_INSTALLATION.md#install). A release build should never show that warning.

For anything not covered here — where configuration and logs are stored, how to read the audit trail, and how to diagnose a failure in detail — see [Troubleshooting](./TROUBLESHOOTING.md).
