# Development

Technical reference for building, running, and releasing Damaian. For end-user
instructions see the [Damaian User Guide](USER_GUIDE.md); for diagnosing a
misbehaving build see [Troubleshooting](TROUBLESHOOTING.md).

Damaian is a Rust workspace with a native Tauri desktop app. No Node.js runtime
is required to run the packaged macOS app; Node is only used for the build,
release, and lint scripts below.

If you are working with a coding agent, point it at [AGENTS.md](../AGENTS.md) —
it records the conventions, security boundaries, and pitfalls specific to this
repository.

## Workspace layout

| Crate | Binary | Purpose |
|-------|--------|---------|
| `crates/workspace-engine` | — | Core services: indexing, context assembly, secret redaction, patch engine, command policy, model adapters, audit log. |
| `crates/damaian-cli` | `damaian` | Command-line front end over the workspace engine. |
| `crates/desktop-shell` | `damaian-desktop-shell` | Local HTTP shell and web UI served on `127.0.0.1:4765`, plus Keychain access, the terminal panel's PTY, and worker sessions. |
| `crates/desktop-app` | `damaian-desktop` | Native Tauri wrapper. It embeds the desktop shell and adds the window, folder picker, updater and terminal IPC, and re-launches itself as a worker. |
| `crates/eval-harness` | `damaian-eval` | Evaluation harness. See [Evaluation harness](#evaluation-harness). |

## Run locally

```sh
# Run one crate's tests (the full suite runs on CI; see Quality checks)
cargo nextest run -p workspace-engine

# Native Tauri desktop app (development)
DAMAIAN_REPO=/path/to/repo npm run desktop:dev

# Local desktop shell prototype (no Tauri wrapper)
DAMAIAN_DATA_DIR=/tmp/damaian-dev cargo run -p desktop-shell -- --repo /path/to/repo --port 4900
```

The standalone shell uses port 4900 and its own data directory so it never
collides with an installed Damaian, which holds port 4765 and your real
sessions.

## Evaluation harness

The harness answers "is Damaian getting better at its job", which the unit tests
do not. It drives a real `WorkspaceEngine` against fixture repositories and
asserts mechanically on the result. See
[`../docs/specs/18_local_evaluation_harness/`](specs/18_local_evaluation_harness/proposal.md).

### Running it

```sh
# Deterministic tier: no credentials, no network. ~6s.
cargo run -p eval-harness -- run --tier deterministic
```

```sh
# Machine-readable, for diffing against the baseline.
cargo run -p eval-harness -- run --tier deterministic --format json
```

The deterministic tier also runs inside `cargo nextest run --workspace --locked`,
so it
is already covered by the quality gate and adds no command to it. The binary
exits non-zero when any assertion fails, so it is usable from a script.

The live tier runs the same scenario files against a real provider, ignoring
their scripted turns and keeping their assertions. It is credential-gated and
never run by CI:

```sh
DAMAIAN_EVAL_PROVIDER=deepseek DAMAIAN_EVAL_MODEL=deepseek-v4-flash \
  cargo test -p eval-harness --locked -- --ignored live_tier
```

The single-worker acceptance gate (spec 106) has its own live command, which
starts the real worker binary against a provider; it is in
[Troubleshooting](TROUBLESHOOTING.md#a-single-worker-acceptance-run-failed),
with how to read its report. Its deterministic tier runs in the workspace suite.

Comparing Damaian with another client on the same model (opencode) is a
separate, manual method with its own scorecard; see
[Client comparison](CLIENT_COMPARISON.md).

### Adding a scenario

Add a `.toml` file under `crates/eval-harness/scenarios/`. Each declares a
fixture, a prompt, an optional sequence of `[[turn]]` blocks scripting the
model's replies, and an `[assert]` block. Unknown keys are rejected rather than
ignored, so a typo fails loudly. `crates/eval-harness/src/scenario.rs` lists
every assertion field.

Two rules worth keeping:

- **An assertion that cannot fail is worse than no assertion.** Before trusting
  a green scenario, check that its assertion discriminates — a ranking assertion
  whose limit exceeds the number of candidates, or a rate over an empty set,
  passes while measuring nothing.
- **Fix the fixture, not the threshold.** If a scenario will not pass, change
  what it runs against before you loosen what it demands.

### Adding a fixture

Add a directory under `crates/eval-harness/fixtures/` containing a
`fixture.toml` with a `version`, plus the tree. Fixtures cannot ship a nested
`.git`; the harness copies the tree to a temporary directory and `git init`s it
per run. For a folder that holds several repositories, name them in
`repositories`: each becomes a repository of its own and the folder above them
stays out of Git (see `several-repositories`). **Bump the fixture's `version` whenever its contents change** — a
result is only comparable against a baseline produced from the same fixture.

Note that `.gitignore` excludes `.env` and `*.pem`, so a fixture cannot use
those filenames; and `DEFAULT_RESTRICTED_PATTERNS` blocks reads under
`secrets/`, so a fixture file that must be *readable* has to live elsewhere.

### The baseline

`evals/baseline.json` holds the first measured value of every metric.
Regenerate it with `--format json`, then **read every number before committing
it**. A baseline nobody validated is worse than none, because every later phase
compares against it. The two human-sourced metrics take a value with a stated
sample size, or an explicit null with a reason — they are never computed.

## Quality checks

Every pull request and every push to `main` runs
[`.github/workflows/quality.yml`](../.github/workflows/quality.yml). The same
seven checks, in the order `scripts/quality-gate.sh` runs them:

```sh
cargo fmt --all -- --check                                   # formatting
cargo clippy --workspace --all-targets --locked -- -D warnings  # lints (warnings fail)
cargo nextest run --workspace --locked                       # test suite
node --check crates/desktop-shell/static/app.js              # app.js parses
npm run lint:web                                             # app.js / style.css
typos                                                        # spelling
cargo deny check                                             # advisories + licenses
```

CI also runs `npm run specs:check`, which reports specs whose `Depends on:`
lines disagree with their dependencies' statuses. It is advisory and does not
fail the build.

The two workspace-wide commands are left to CI on the development Mac, where
they can take over an hour; run the fast checks and scoped clippy and tests
locally instead (`scripts/quality-gate.sh fmt node lint typos deny`, then
`-p <crate>`). [AGENTS.md](../AGENTS.md) "The full gate runs on CI, not
locally" has the policy, and
[The quality gate is slow locally](#the-quality-gate-is-slow-locally) the
reason.

`npm run lint:web:fix` applies the web-asset fixes automatically. `npm ci` first
if you have not installed the Node dev dependencies; Biome is the only one, and
it is pinned in `package-lock.json`.

Three tools are installed on demand in CI and need installing once locally:

```sh
cargo install cargo-nextest --locked
cargo install typos-cli --locked
cargo install cargo-deny --locked
```

Configuration lives in [`deny.toml`](../deny.toml) (scoped to
`aarch64-apple-darwin`, the only shipped target), [`biome.json`](../biome.json),
and [`_typos.toml`](../_typos.toml). The vendored `xterm*` files under
`crates/desktop-shell/static/` are excluded from all of it.

The workflow splits into a fast Linux job for the checks that do not compile
Rust and a macOS job for Clippy and tests, since `desktop-app` only builds
against the macOS webview.

### The quality gate is slow locally

CI runs the whole gate in a few minutes. On this project's development Mac the
same runs have ranged from that to well over an hour, on the same code, minutes
apart. A fresh worktree's cold `target/` is not the cause: on 2026-10-14 a
clippy run into an empty target directory took 45s, and
`cargo nextest run --workspace` 33s. When a gate step runs past
about ten minutes, stop waiting and find out why.

**Measure it with `scripts/quality-gate.sh`.** It runs the same seven checks
(or the ones named, e.g. `scripts/quality-gate.sh clippy nextest`), times each
step, and samples load, swap, power source, concurrent cargo processes and the
top CPU consumers every 30 seconds into
`$CARGO_TARGET_DIR/gate-logs/<timestamp>/` (`target/` when unset). It warns
on stderr once a step passes `GATE_SLOW_SECS` (default 600). Read the
summary's `cpu/wall` column first: well above 1 means the step was compiling
on several cores, well below 1 means it was mostly *waiting*, and no build
cache or linker change will help a waiting step.

**A waiting test step is most likely endpoint security software stalling
process launches.** The tests that dominate a slow run are the ones that start
many processes — the checkpoint store's `git` calls, the eval-harness
scenarios, the mode-refusal tests that run commands and MCP servers. On
2026-10-15 a full `nextest` took 457s–690s at `cpu/wall` 0.1, and the
hundred-turn checkpoint test alone took 196s and then 49s a few minutes later.
Timing every `git` call that test made showed two clusters: the median call
took 14 ms, but about 9% took a fixed ~280 ms each and accounted for 68% of all
`git` time. A plain launch of `/usr/bin/true` took 2 ms and of `git` 8 ms
when measured in isolation. That shape — most launches fast, a share held for a
fixed interval, worse at some moments than others, absent on CI — is what an
agent that inspects every launch before letting it run produces. The Mac in
question runs more than one endpoint security agent, installed by its
administrators. Which of them is responsible has not been isolated; that needs
their admin consoles.

Check for the signature with `scripts/time-git-calls.sh`, which runs a command
with every `git` call timed and prints the distribution:

```bash
scripts/time-git-calls.sh cargo nextest run -p workspace-engine --test checkpoints --locked \
  -E 'test(a_hundred_turn_session_stays_within_its_documented_storage_bound)'
```

A healthy machine shows p99 within a few times p50 and no `>=150 ms` cluster.
The remedy is outside this repository: ask the administrators for scanning
exclusions covering the repositories (`~/development`), `~/.cargo`,
`~/.rustup`, the `git` binary (`/opt/homebrew/bin/git`), the per-user temp
directory the tests create repositories in (`$TMPDIR`, under `/var/folders`),
and the target directories. Re-run the check afterwards; the slow cluster should
be gone. Do not try to fix this in code — a test that is slow only on one
machine is not a code defect.

**Ruled out, with measurements, on 2026-10-14 and 2026-10-15:**

- **The Developer Tools exemption** (System Settings → Privacy & Security →
  Developer Tools). Gatekeeper's `syspolicyd` was often busy during slow runs,
  but back-to-back runs launched from exempt Terminal.app and from an exempt
  Claude Code process were equally slow (690s and 457s). One fast run after
  adding an exemption was coincidence. If you try it anyway, note that the
  exemption follows the *responsible* process, which is not always the parent
  you see — `sudo launchctl procinfo $$ | grep -i responsible` names it.
- **`git` itself and raw file I/O.** A checkpoint-style turn (five `git` calls)
  cost about 55 ms in `$TMPDIR`, in a scratch directory and under
  `~/development` alike.
- **Parallel contention.** The hundred-turn test was as slow running alone as
  inside the full suite.

**Other causes to rule out, in the sampler log:**

- **Concurrent builds.** The cargo/rustc process count covers every worktree.
  Two gates at once compete for the same eight cores, and runs sharing one
  target directory serialise on its lock (`Blocking waiting for file lock`).
  Give each worktree its own `CARGO_TARGET_DIR`; never kill another session's
  build to free the machine.
- **Swap.** `vm.swapusage` close to its total while `rustc` processes are large
  means the build is paging.
- **Battery.** A run on battery or in Low Power Mode is slower by design.

If none of these shows up, `sample <pid> 5` on the slowest process names the
call it is blocked in; record what you find before changing anything.

## CLI

The `damaian-cli` crate exposes the workspace engine on the command line:

```sh
cargo run -p damaian-cli -- config-show /path/to/repo
cargo run -p damaian-cli -- config-set user command_allowlist "npm test|cargo test"
cargo run -p damaian-cli -- config-set repo /path/to/repo restricted_patterns ".env|*.pem|private/**"
cargo run -p damaian-cli -- config-set admin audit_retention_days 30
cargo run -p damaian-cli -- propose-command /path/to/repo "npm test"
cargo run -p damaian-cli -- propose-validations /path/to/repo
cargo run -p damaian-cli -- run-command command_proposal_id --approve
cargo run -p damaian-cli -- run-command command_proposal_id --approve --always
cargo run -p damaian-cli -- reject-command command_proposal_id
DAMAIAN_MOCK_MODEL_RESPONSE="Mock answer" cargo run -p damaian-cli -- ask /path/to/repo "What does auth do?"
OPENAI_API_KEY=... cargo run -p damaian-cli -- ask /path/to/repo "Explain the project"
cargo run -p damaian-cli -- propose-edit /path/to/repo "Make the change"
cargo run -p damaian-cli -- apply-patch /path/to/repo patch_id_from_preview
cargo run -p damaian-cli -- reject-patch patch_id_from_preview
```

## Data directories

Global app data (audit records, sessions, patch proposals) is stored under:

```text
~/Library/Application Support/DamaianClient
```

Set `DAMAIAN_DATA_DIR` to override that location. This is useful during
development to keep data inside the current workspace:

```sh
DAMAIAN_DATA_DIR=.damaian npm run desktop:dev   # inside the current workspace
DAMAIAN_DATA_DIR=~/.damaian npm run desktop:dev # home-directory dotfolder
```

Repository-scoped config is separate from the global data directory and lives at
`.damaian/config.conf` inside the selected repository. It is reflected in the
desktop **Effective Policy** view.

Do not put raw API keys in config files. `model_api_key_env` must be a Keychain
reference (`keychain:model-api-key`) or the name of an environment variable.

## Build a macOS DMG

The bundle ships the `damaian` CLI as a Tauri sidecar, so a DMG-only install can
run `damaian mcp-serve` for [MCP server mode](specs/52_mcp_server_mode/proposal.md).
Build and stage the Apple Silicon binary before the app:

```sh
cargo build -p damaian-cli --release --locked --target aarch64-apple-darwin
mkdir -p crates/desktop-app/binaries
cp target/aarch64-apple-darwin/release/damaian \
  crates/desktop-app/binaries/damaian-aarch64-apple-darwin
```

The `externalBin` setting lives in
`crates/desktop-app/tauri.bundle.conf.json`, which the `desktop:build*` scripts
pass with `--config`; it is deliberately not in `tauri.conf.json`.
`tauri-build` fails a plain `cargo build` or `cargo clippy` when a declared
sidecar is missing, and CI must build the workspace without producing a release
CLI. Tauri copies the staged binary to
`Damaian.app/Contents/MacOS/damaian` under the bare name and signs it with the
app. The staged path is git-ignored.

Then build the DMG:

```sh
npm run desktop:build:preview
```

Artifacts are written to:

- `target/release/bundle/macos/Damaian.app`
- `target/release/bundle/dmg/Damaian_<version>_aarch64.dmg`

This package is ad-hoc signed for bundle integrity but is not Developer ID
signed or notarized, and neither is a DMG from a manually triggered `preview`
run of the release workflow (below). Gatekeeper blocks the first launch of
either. That is expected, not a packaging bug. To open a build you made or
trust:

1. Try to open `Damaian.app` once, and dismiss the warning.
2. Open **System Settings › Privacy & Security**.
3. Find the message about `Damaian` being blocked and select **Open Anyway**.
4. Confirm the launch prompt.

Or remove the quarantine attribute from Terminal:

```sh
xattr -dr com.apple.quarantine /Applications/Damaian.app
open /Applications/Damaian.app
```

Control-click → **Open** no longer bypasses Gatekeeper on macOS 15 and later.
Never do any of this for an app from a source you do not trust, or for a
release build: a release that needs it has a signing problem worth reporting.

`npm run desktop:build` is the stable path and does **not** default the signing
identity. With no `APPLE_SIGNING_IDENTITY` in the environment it produces an
unsigned build rather than quietly falling back to an ad-hoc signature, so a
release that is missing its credentials fails instead of shipping something that
looks signed and is not.

## Automatic updates

Packaged builds check GitHub Releases at startup and offer an in-app update when
a newer signed release is available. The updater reads a static manifest:

```text
https://github.com/damijanc/damaian/releases/latest/download/latest.json
```

Updates are verified against the app's compiled-in Tauri updater public key. The
first installed build must already include the updater; older DMGs built before
this feature must be replaced manually once.

## GitHub macOS release build

The workflow at `.github/workflows/macos-dmg.yml` builds Apple Silicon DMGs and
signed Tauri updater artifacts.

### Release channels

The channel follows the trigger, not a repository setting:

| Trigger | Channel | Signing | Publishes |
|---|---|---|---|
| Tag push `v*` | `stable` | Developer ID, notarized, stapled, verified — or the job fails | DMG, `latest.json`, GitHub Release |
| `workflow_dispatch`, `channel: stable` | `stable` | Same as above | Workflow artifact only |
| `workflow_dispatch` (default) | `preview` | Ad-hoc | DMG, `preview.json`; never a Release |
| Pull request / branch CI | n/a | n/a | Nothing; Quality only |

Only the stable channel writes `latest.json`, which is the file the shipped
updater endpoint reads. A preview install is therefore never offered a stable
update it did not opt into, and a stable install is never offered a preview
build. The channel is compiled in with `DAMAIAN_RELEASE_CHANNEL` and shown next
to the version in the About panel.

### Apple signing credentials

A stable build needs these repository secrets. The job checks that every one is
present before it starts building, and names any that are missing. Values are
passed through `env:` only, so GitHub's log masking applies.

| Secret | Purpose |
|---|---|
| `APPLE_CERTIFICATE` | Base64-encoded Developer ID Application `.p12` |
| `APPLE_CERTIFICATE_PASSWORD` | Password for that `.p12` |
| `APPLE_SIGNING_IDENTITY` | Full identity, e.g. `Developer ID Application: Name (TEAMID)` |
| `APPLE_TEAM_ID` | Apple Developer team identifier |
| `APPLE_API_ISSUER` | App Store Connect API issuer UUID |
| `APPLE_API_KEY` | App Store Connect API key ID |
| `APPLE_API_KEY_CONTENT` | Base64-encoded `.p8` private key |

`APPLE_API_KEY_PATH` is not a secret. The workflow decodes `APPLE_API_KEY_CONTENT`
into the runner's temp directory, points that variable at it, and deletes the
file in an `if: always()` step so a cancelled job leaves no key behind.

App Store Connect API-key authentication is used rather than an Apple ID and
app-specific password because it does not tie releases to one person's Apple ID
and survives that person changing their two-factor settings.

A stable build fails closed: if signing, notarization, stapling, or verification
fails, or a credential is missing, the job stops before any artifact is uploaded
and before any Release is created. Verification is not nominal — it asserts a
`Developer ID Application` signing authority, the hardened-runtime flag,
`stapler validate` on both the `.app` and the `.dmg`, and `spctl` acceptance of
both.

### Updater signing keys

Before creating updater-capable releases, generate a signing key:

```sh
cargo tauri signer generate -w ~/.tauri/damaian-updater.key
```

Add these GitHub repository secrets:

- `TAURI_UPDATER_PUBKEY` — public key printed by the signer command; compiled into the app.
- `TAURI_UPDATER_PRIVATE_KEY` — private key file contents; used only in CI to sign updater artifacts.
- `TAURI_UPDATER_PRIVATE_KEY_PASSWORD` — optional, only if the key was generated with a password.

Keep the private key out of Git. If it is lost, existing updater-enabled clients
cannot verify artifacts signed with a replacement key.

### Manual workflow run

1. Open the repository on GitHub → **Actions**.
2. Select **Build macOS DMG** → **Run workflow**.
3. Enter a version such as `0.1.3`. This stamps the About dialog, DMG filename, and updater manifest.
4. Choose a channel. `preview` needs no Apple credentials; `stable` exercises the full signing and notarization path without creating a Release.
5. Download the `Damaian-macOS-arm64-<channel>-DMG` artifact from the completed run.

A preview run with no updater secrets configured still produces a DMG — the
updater artifacts are dropped rather than the build, so a fork is not blocked.

### Tag-triggered release

Push a version tag to build and attach release assets automatically:

```sh
git tag v0.1.0
git push origin v0.1.0
```

The workflow derives the app version from the tag. For example, tag `v0.1.3`
produces version `0.1.3`, a `Damaian_0.1.3_aarch64.dmg` installer, a signed
`Damaian.app.tar.gz` updater archive with its `.sig` file, and `latest.json`.
