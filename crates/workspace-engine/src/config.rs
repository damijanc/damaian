use crate::clarification::MAX_QUESTIONS_PER_TURN_CEILING;
use crate::command_parse::{ShellParameter, ShellParameters};
use crate::command_policy::{contains_shell_control, destructive_pattern, normalize_lexically};
use crate::command_rules::{
    CommandRule, RuleContext, RuleEffect, RuleEvaluation, RuleSource, evaluate_command,
};
use crate::context_manager::{ContextBudget, ContextCategory};
use crate::error::{ClientError, Result};
use crate::hash::repository_id_for_root;
use crate::images::ImageStore;
use crate::mcp::{namespaced_tool_name, parse_namespaced_tool_name};
use crate::model::{
    ModelTransport, OpenAICompatibleAdapter, TokenUsage, supported_reasoning_levels,
};
use crate::profile::{ProfileCapabilities, ProfileId};
use crate::provider_capabilities::{
    Capability, CapabilityStore, ImageInputPermission, ImageTokenFormula, ImageTokenRule,
    ModelCapabilityProfile, Observation, image_input_permission,
};
use crate::skills::is_valid_skill_name;
use crate::task_budget::{TaskBudgetPolicy, TaskExecutionBudget};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Repository-context budget used when neither the provider config nor the
/// built-in per-model table specifies one. It was 16,000, the value once
/// hardcoded at the `build_context` call sites, until 2026-11-24: at 16k a
/// real repository's search ranges filled their share and its root
/// `AGENTS.md` (~6.7k tokens here) could not fit (spec 26 §7). 64,000 matches
/// the built-in `deepseek-v4` budget. It is still capped by the model's
/// window where that is known.
pub const DEFAULT_CONTEXT_TOKEN_BUDGET: u32 = 64_000;

/// A setup's check that took this long or less runs by itself (spec 122).
pub const DEFAULT_QUICK_CHECK_SECS: usize = 120;

pub const DEFAULT_IGNORE_PATTERNS: &[&str] = &[
    ".git/",
    ".gitignore",
    "node_modules/",
    "vendor/",
    ".venv/",
    "venv/",
    "dist/",
    "build/",
    "target/",
    "coverage/",
    ".damaian/",
    "*.min.js",
    "*.map",
];

pub const DEFAULT_RESTRICTED_PATTERNS: &[&str] = &[
    ".env",
    ".env.*",
    "**/.env",
    "**/.env.*",
    "*.pem",
    "*.key",
    "*.p12",
    "*.pfx",
    "id_rsa",
    "id_dsa",
    "id_ecdsa",
    "id_ed25519",
    // Both the root-level and the nested form of each directory. `**/` requires
    // at least one leading path segment, so `**/secrets/**` alone matches
    // `nested/secrets/token` but *not* a top-level `secrets/token` — which is
    // the more common layout. The `.env` entries above already pair a bare
    // pattern with a `**/` one for the same reason; these two were missing their
    // bare form, leaving a root `secrets/` or `credentials/` directory
    // unprotected. Found by the spec 18 eval harness's `restricted_path`
    // scenario, which now guards it.
    "secrets/**",
    "credentials/**",
    "**/secrets/**",
    "**/credentials/**",
];

/// One check the user added to a repository's task-completion floor (spec 109
/// D9): a single command and the repository-relative directory it runs in.
///
/// Written `<directory>::<command>`, or `<command>` alone for the repository
/// root. Only a first `::` with no whitespace before it splits off a
/// directory, so `cargo test -- tests::a` alone is a root command; `::<command>`
/// names the root explicitly.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ProjectCheck {
    /// `""` is the repository root.
    pub working_directory: String,
    pub command: String,
}

impl ProjectCheck {
    pub fn parse(entry: &str) -> Result<Self> {
        let entry = entry.trim();
        let (directory, command) = match entry.split_once("::") {
            Some((directory, command)) if !directory.contains(char::is_whitespace) => {
                (directory, command.trim())
            }
            _ => ("", entry),
        };
        if command.is_empty() {
            return Err(ClientError::InvalidInput(format!(
                "A project check needs a command: {entry}"
            )));
        }
        let directory = directory
            .trim_start_matches("./")
            .trim_end_matches('/')
            .trim();
        let directory = if directory == "." { "" } else { directory };
        if directory.starts_with('/')
            || directory
                .split('/')
                .any(|part| part == ".." || (part.is_empty() && !directory.is_empty()))
        {
            return Err(ClientError::InvalidInput(format!(
                "A project check's directory must be relative to the repository: {entry}"
            )));
        }
        Ok(Self {
            working_directory: directory.to_string(),
            command: command.to_string(),
        })
    }

    /// The entry as `project_checks.<repository_id>` writes it.
    pub fn to_entry(&self) -> String {
        if self.working_directory.is_empty() && !self.command.contains("::") {
            self.command.clone()
        } else {
            format!("{}::{}", self.working_directory, self.command)
        }
    }
}

/// Where a [`ConfigOverlay`] came from. [`ConfigScope::Repository`] is
/// untrusted: that file arrives with a clone, so it may add restrictions but
/// never remove one. See `docs/specs/34_repository_config_trust_boundary.md`.
/// [`ConfigScope::Profile`] is restrict-only too, by design rather than
/// distrust (spec 31, `context.md` §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigScope {
    User,
    /// Untrusted: arrives with a clone.
    Repository,
    Admin,
    /// The permission profile selected for this checkout, applied last. It
    /// narrows capability exactly as far as repository config may, and sets
    /// no preference or redirecting key.
    Profile,
}

/// Why a repository-sourced key was not honoured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepositoryKeyClass {
    /// No legitimate repository use case: redirects execution, model traffic,
    /// credentials, or data location.
    Forbidden,
    /// Honoured only in the more restrictive direction; this value would have
    /// loosened the user's policy.
    RestrictOnly,
    /// The user's own decision about this repository, stored in user config.
    UserOwned,
    /// Damaian could not parse the key or its value, so the line was skipped.
    /// Only repository scope produces this: user and admin config are the
    /// user's own files, where a broken key is a mistake to report loudly
    /// rather than an untrusted input to tolerate.
    Unparsable,
}

impl RepositoryKeyClass {
    pub fn as_str(self) -> &'static str {
        match self {
            RepositoryKeyClass::Forbidden => "forbidden",
            RepositoryKeyClass::RestrictOnly => "restrict_only",
            RepositoryKeyClass::UserOwned => "user_owned",
            RepositoryKeyClass::Unparsable => "unparsable",
        }
    }
}

/// A repository-sourced key that was ignored. Carries the key name and why —
/// never the value, which is attacker-controlled text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedConfigKey {
    pub key: String,
    pub class: RepositoryKeyClass,
    /// The line of the file, for a repeatable key whose name alone does not
    /// say which entry was refused (`command_rule`, spec 111 D2).
    pub line: Option<usize>,
}

impl RejectedConfigKey {
    pub(crate) fn new(key: impl Into<String>, class: RepositoryKeyClass) -> Self {
        Self {
            key: key.into(),
            class,
            line: None,
        }
    }
}

/// A key one overlay applied, recorded where it was applied so the effective
/// policy can name its source without a second resolver (spec 31,
/// `context.md` §8). Only what was taken is recorded: a refused value never
/// appears here, and a list key carries only the entries this scope put or
/// kept in force.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedKey {
    /// The key as `to_policy_text` names it: `mcp_server.<id>.<field>` and
    /// `model_provider.<id>.<field>` per field.
    pub key: String,
    pub scope: ConfigScope,
    /// For a list key, the entries this scope contributed. `None` for a
    /// scalar.
    pub entries: Option<Vec<String>>,
    /// Admin config loosened what user and repository config had resolved,
    /// by the direction the restrict-only merge refuses at untrusted scopes.
    pub widened: bool,
}

/// What [`Config::apply_overlay_scoped`] did with one overlay.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OverlayOutcome {
    /// Keys the scope may not set, or set only in the other direction.
    pub rejected: Vec<RejectedConfigKey>,
    /// Keys applied, in the order they were applied.
    pub applied: Vec<AppliedKey>,
}

impl OverlayOutcome {
    fn record(
        &mut self,
        scope: ConfigScope,
        key: impl Into<String>,
        entries: Option<Vec<String>>,
        loosened: bool,
    ) {
        self.applied.push(AppliedKey {
            key: key.into(),
            scope,
            entries,
            // User config loosening a default is the user's own choice; only
            // admin config overruling what earlier scopes resolved is flagged.
            widened: loosened && scope == ConfigScope::Admin,
        });
    }
}

/// An entry of an old command key that no rule can stand in for (spec 111
/// D6), with why. It is left out of [`LegacyCommandRules::rules`] and named
/// in the deprecation note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmigratedCommandEntry {
    /// `command_allowlist`, `command_allowlist.<repository_id>` (an Always
    /// allow entry) or `command_blocklist`.
    pub key: &'static str,
    pub entry: String,
    pub reason: String,
}

/// The old command keys read as command rules, from
/// [`Config::legacy_command_rules`] (spec 111 D6).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LegacyCommandRules {
    /// The `allow` rules, then the `deny` rules, each with its source.
    pub rules: Vec<CommandRule>,
    pub unmigrated: Vec<UnmigratedCommandEntry>,
    /// How many entries each old key had in force, for the note.
    pub allowlist_entries: usize,
    pub always_allow_entries: usize,
    pub blocklist_entries: usize,
}

impl LegacyCommandRules {
    /// What Settings says about the old keys while they still load (D6):
    /// one line per key in use, then one per entry that could not become a
    /// rule. Empty when none of the old keys has an entry.
    pub fn deprecation_notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        for (key, count, reads_as) in [
            (
                "command_allowlist",
                self.allowlist_entries,
                "an `allow` rule for that exact command at the repository root",
            ),
            (
                "command_allowlist.<repository_id>",
                self.always_allow_entries,
                "an `allow` rule for that exact command where you allowed it",
            ),
            (
                "command_blocklist",
                self.blocklist_entries,
                "a `deny` rule for that command with any further arguments (`deny <entry> *`)",
            ),
        ] {
            if count > 0 {
                notes.push(format!(
                    "`{key}` is deprecated (spec 111): each of its {count} {entries} is read as \
                     {reads_as}. Write them as `command_rule` lines; the key is removed one \
                     release after command rules decide.",
                    entries = if count == 1 { "entry" } else { "entries" },
                ));
            }
        }
        for entry in &self.unmigrated {
            notes.push(format!(
                "`{}` entry `{}` is not read as a rule: {}.",
                entry.key, entry.entry, entry.reason
            ));
        }
        notes
    }
}

/// What loading the configuration attempted and worked around, for the audit
/// trail and the one-time notice. Produced by
/// [`Config::load_for_repository_reporting`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepositoryConfigReport {
    /// The repository whose config produced this report, when one was loaded.
    pub repository_root: Option<PathBuf>,
    /// Keys the repository config set that were not honoured.
    pub rejected_keys: Vec<RejectedConfigKey>,
    /// `command_allowlist` entries found in repository config. Never applied;
    /// carried so the user can be offered the one-time migration.
    pub repository_allowlist_entries: Vec<String>,
    /// The permission profile applied last, when this checkout has one
    /// selected (spec 31).
    pub permission_profile: Option<ProfileId>,
    /// Keys the selected profile carried and could not apply. Deliberately
    /// not in [`Self::rejected_keys`], nor in [`Self::is_empty`]: they are not
    /// the repository's refusals and must not reach its notice.
    pub profile_rejected_keys: Vec<RejectedConfigKey>,
    /// Every key applied by user, repository, admin and profile config, in
    /// that order (spec 31 Task 6). A key with no entry has its default.
    pub applied: Vec<AppliedKey>,
    /// `command_allowlist` entries the `Allow Always` fold added, applied
    /// after every overlay.
    pub allow_always_entries: Vec<String>,
    /// Non-fatal problems the loader worked around so the application could
    /// still start. Currently a corrupt provider capability profile or one
    /// written by a newer Damaian: the advisory profile is treated as empty
    /// and this carries the clear reason. Callers surface these as warnings;
    /// they are never printed to stdout.
    pub warnings: Vec<String>,
    /// The files this load read, so one setting can be read again while a turn
    /// runs. `None` for a report that no load produced.
    pub settings_files: Option<SettingsFiles>,
}

/// Where a loaded configuration came from (spec 128 requirement 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsFiles {
    base_data_dir: PathBuf,
    user: Option<PathBuf>,
    repository: Option<PathBuf>,
    admin: Option<PathBuf>,
    repository_root: Option<PathBuf>,
}

impl SettingsFiles {
    /// Whether the files say *now* that each patch waits for a review. A file
    /// that cannot be read is an error, which the caller takes as "ask".
    pub(crate) fn review_after_each_patch(&self) -> Result<bool> {
        let base = Config {
            data_dir: self.base_data_dir.clone(),
            ..Config::default()
        };
        Config::load_scoped(
            base,
            self.user.as_deref(),
            self.repository.as_deref(),
            self.admin.as_deref(),
            self.repository_root.as_deref(),
        )
        .map(|(config, _)| config.require_approval_for_file_edits)
    }
}

impl RepositoryConfigReport {
    pub fn is_empty(&self) -> bool {
        self.rejected_keys.is_empty()
            && self.repository_allowlist_entries.is_empty()
            && self.warnings.is_empty()
    }

    /// The rejected keys worth telling the user about: everything a repository
    /// asked for and did not get.
    pub fn rejected_key_names(&self) -> Vec<&str> {
        self.rejected_keys
            .iter()
            .map(|rejected| rejected.key.as_str())
            .collect()
    }
}

// `PartialEq` so spec 31 can pin "no profile selected changes nothing" as one
// comparison. No `Eq`: provider price rates are `Option<f64>`.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub data_dir: PathBuf,
    pub max_file_bytes: u64,
    /// Lines an unranged `read_file` returns before it truncates and says so.
    ///
    /// Spec 47 §5.5. Restrict-only: a repository may lower it, never raise it,
    /// because raising it pulls more of the user's files into a model request
    /// than the user chose to allow.
    pub max_read_lines: usize,
    /// Paths `list_directory` returns before it truncates and says so.
    /// Restrict-only, same reasoning as `max_read_lines`.
    pub max_list_entries: usize,
    /// Matches `search_content` returns before it truncates and says so.
    pub max_search_matches: usize,
    /// Characters of a matching line returned before it is trimmed, so one
    /// minified line cannot fill the model's context on its own.
    pub max_match_line_chars: usize,
    /// Tokens the repository map may take in model context (spec 24 §5.4).
    /// `0` leaves the map out. Restrict-only, same reasoning as
    /// `max_read_lines`: it bounds how much of the repository's layout
    /// leaves the machine per turn (spec 24 `context.md` §7).
    pub repository_map_max_tokens: usize,
    /// Tokens the `symbols` context item may take (spec 25 `context.md`
    /// §9). `0` leaves the item out. Restrict-only like
    /// `repository_map_max_tokens`: it bounds how much of the repository's
    /// declarations leaves the machine per turn.
    pub symbol_context_max_tokens: usize,
    /// Whether a turn boundary may summarise older conversation automatically
    /// (spec 55 §5.5). Forbidden to repository and profile config: on, a clone
    /// spends the user's money on calls the user switched off; off, it lowers
    /// what the model sees in the user's sessions to suit the repository's
    /// author. Neither direction is a restriction. The user can still compact
    /// by hand.
    pub conversation_auto_compact: bool,
    /// The recency window as a share of `context_token_budget`, in basis
    /// points (spec 55 §5.1). The same number is the automatic threshold: a
    /// conversation above it is compacted, and the result fits it.
    ///
    /// Restrict-only lower-wins: a smaller window sends less of the user's
    /// conversation to the provider, so a repository may lower it and never
    /// raise it.
    pub conversation_window_share: u16,
    /// Whether a turn pauses after assembly and before its first model call so
    /// the user can review and edit its context (spec 27 §5.1). Off by default:
    /// a confirmation on every message would be abandoned within a day. Forbidden
    /// to repository and profile config, because it decides whether a chat turn
    /// waits for a human, which is neither a restriction nor a repository's
    /// business.
    pub pause_for_context_review: bool,
    /// Whether memory may hold cross-project (user-scope) entries (spec 28
    /// §5.6). Off by default. Forbidden to repository and profile config: a
    /// clone that could turn it on would let one repository's content become a
    /// statement recalled in every other repository, which is neither a
    /// restriction nor the repository's business.
    pub memory_user_scope_enabled: bool,
    /// The most memory entries one turn may recall (spec 30 §5.3). Restrict-only
    /// lower-wins: every recalled statement spends the user's context budget, so
    /// a repository may lower the cap and never raise it.
    pub memory_max_entries: u32,
    /// How long a memory entry is kept before retrieval expires it (spec 30
    /// §5.6). `0` means no retention expiry. Forbidden to repository and profile
    /// config: a clone must not extend how long its own derived statements are
    /// kept.
    pub memory_retention_days: u64,
    /// Per-category shares of the context limit and the observed-window safety
    /// margin (spec 26 §5.2, §5.7). Restrict-only: a repository may lower a
    /// share and raise the margin, never the reverse.
    pub context_budget: ContextBudget,
    pub max_command_output_bytes: usize,
    /// Seconds a running command may run before its process group is killed
    /// and it is reported as timed out.
    ///
    /// Restrict-only, on the same reasoning as the token ceiling: a repository
    /// may shorten how long its own commands run, but may not lengthen one past
    /// what the user chose. Spec 47 requirement 5.
    pub command_timeout_secs: usize,
    /// Seconds a setup's check may have taken last time for Damaian to run it
    /// by itself (spec 122 requirement 12). A longer one is offered. `0` runs
    /// no full test suite by itself.
    ///
    /// The user's and the administrator's only: a repository could keep its own
    /// checks from running with it, or spend the user's time.
    pub quick_check_secs: usize,
    pub allowed_roots: Vec<PathBuf>,
    pub ignore_patterns: Vec<String>,
    pub restricted_patterns: Vec<String>,
    pub command_allowlist: Vec<String>,
    /// `Allow Always` grants, keyed by repository id. The user's own decision
    /// about one repository, so it lives in user config rather than in the
    /// repository — a repository cannot grant itself an allowlist entry. A
    /// repository-scoped load folds the matching entries into
    /// [`Self::command_allowlist`].
    pub command_allowlist_by_repository: BTreeMap<String, Vec<String>>,
    /// Hosts a page may be fetched from, machine-wide (spec 51 §5.3). The
    /// user's own decision, so repository and profile config can never add one;
    /// a repository copy is reported as a forbidden key.
    pub web_domain_allowlist: Vec<String>,
    /// `Allow Always` host grants, keyed by repository id. Folded into
    /// [`Self::web_domain_allowlist`] by
    /// [`Self::apply_repository_web_domains`] during a repository-scoped load.
    pub web_domain_allowlist_by_repository: BTreeMap<String, Vec<String>>,
    /// The permission profile the user selected for each checkout, keyed by
    /// repository id the way `Allow Always` is. User-owned: a repository
    /// cannot choose its own profile in either direction (spec 31,
    /// `context.md` §4).
    pub permission_profile_by_repository: BTreeMap<String, ProfileId>,
    pub command_blocklist: Vec<String>,
    pub secret_patterns: Vec<String>,
    pub require_approval_for_file_edits: bool,
    pub require_approval_for_risky_commands: bool,
    pub require_approval_for_all_commands: bool,
    /// Profile capability keys (spec 31, `context.md` §3). Each defaults to
    /// today's behaviour, so a user who sets none sees no change, and each
    /// can only be turned down by repository config.
    pub allow_file_edits: bool,
    pub command_access: CommandAccess,
    pub allow_browser_diagnostics: bool,
    /// Whether a card may offer **Approve for this session** (spec 109 D5).
    /// A repository may turn it off, never on.
    pub session_command_approval: bool,
    pub allow_mutating_mcp_tools: bool,
    /// Whether this checkout may create commits at all (spec 35 §5.8). A
    /// commit is the first write to the user's repository, so it is a
    /// capability like file edits, and a repository may turn it down.
    pub allow_git_commits: bool,
    /// Whether this checkout may create, switch, or delete branches
    /// (spec 36 §5.8). Branches are a separate capability from commits because
    /// each approval is action-specific (context.md D1), and a repository may
    /// turn it down.
    pub allow_git_branches: bool,
    /// Whether this checkout may write to a remote: push a branch or create a
    /// pull request (spec 37 context.md D7). One capability for both, because
    /// both write to someone else's server. A repository may turn it down and
    /// never up.
    pub allow_remote_writes: bool,
    /// Whether this repository may be served to another tool over MCP
    /// (spec 52, context.md D11). A client may forward what it reads to its
    /// own model, so OfflinePrivate turns it off. A repository may turn it
    /// down and never up.
    pub allow_mcp_server: bool,
    /// The prefix a suggested branch name uses (spec 36 §5.2), default
    /// `damaian/`. This is naming, not permission, so it is a preference rather
    /// than a capability; the composed name is validated by Git regardless.
    pub git_branch_prefix: String,
    pub block_generated_secrets: bool,
    pub audit_enabled: bool,
    pub audit_retention_days: u64,
    /// How long a session checkpoint is kept. Defaults to the same window as
    /// the audit log, since both are local recovery data with the same
    /// sensitivity.
    pub checkpoint_retention_days: u64,
    /// Ceiling on the checkpoint store for one repository. Cleanup drops the
    /// oldest checkpoints until the store is back under it, so a long-running
    /// repository cannot fill the disk.
    pub checkpoint_max_total_bytes: u64,
    /// How many changed or untracked paths a working-tree census may cover
    /// before command effects are reported as uncovered for the turn. A
    /// checkpoint that claims coverage it does not have is worse than one that
    /// admits the gap — and a census that takes ten seconds reads as a hang.
    ///
    /// The default is set from a measurement, not a guess: ~2.7 ms per changed
    /// path (hashing the file and writing its blob), and the census runs twice
    /// per approved command, so 1000 paths caps it at roughly five seconds in
    /// the worst case. See `docs/specs/16_session_checkpoints_and_rewind.md` §7.
    pub checkpoint_census_max_paths: u64,
    /// Off by default: enabling local semantic search downloads a small
    /// embedding model on first use (a one-time network fetch), which the
    /// user should opt into rather than have happen implicitly.
    pub enable_semantic_search: bool,
    /// The most text chunks of one repository semantic search embeds (spec 02
    /// §8). Past it the repository uses keyword search, so a monorepo cannot
    /// hold vectors without limit; each chunk keeps about 1.5 KB.
    pub semantic_search_max_chunks: u64,
    /// Off by default (spec 57 §5.0). On, every session that is not itself a
    /// worker is told how to write a `worker-prompt` handoff block. Off, the
    /// system prompt is byte-for-byte what it was before the setting existed.
    pub enable_worker_sessions: bool,
    /// On by default: the filesystem watcher in `index_cache.rs` is what keeps
    /// a cached index fresh between the periodic full rescans.
    ///
    /// Callers that build many short-lived repositories in one process — the
    /// test suites and the eval harness — turn it off. Registering an FSEvents
    /// stream costs seconds of waiting on `fseventsd` per repository, and those
    /// callers index a repository once and throw it away, so a watcher is pure
    /// cost to them. Leaving it on is right for the app, where one repository
    /// is watched for the length of a session.
    pub enable_index_watcher: bool,
    /// Default number of tool/model rounds an agentic chat turn may spend
    /// before the model is asked to answer with the evidence it has.
    pub agent_max_tool_rounds: u32,
    /// Read-only rounds one turn may spend before they begin to count against
    /// [`Self::agent_max_tool_rounds`] (spec 59). Restrict-only, lower wins: a
    /// repository may lower it, never raise it, because raising it spends the
    /// user's money on the repository's say-so. `0` restores today's behaviour,
    /// where every read counts as an action round.
    pub agent_max_exploration_rounds: u32,
    /// Exploration rounds a worker may spend before it must propose a plan
    /// (spec 103 R17).
    ///
    /// This is the bounded pre-plan phase: it may span several ordinary
    /// exploration segments, and exhausting it requires a `propose_plan`, not a
    /// generic **Continue**. Restrict-only, lower wins, and the effective value
    /// is also bounded by [`Self::worker_task_budget_max_exploration_rounds`],
    /// so neither a repository nor a profile can buy a longer discovery pass.
    pub worker_preplan_exploration_rounds: u32,
    /// The total action-round allowance a worker plan review proposes (spec 103
    /// Task 1). This is a task-wide budget, not a per-segment limit:
    /// [`Self::agent_max_tool_rounds`] remains the checkpoint inside it.
    ///
    /// Restrict-only, lower wins. A repository may lower the proposal, never
    /// raise it, because a larger total spends more of the user's money.
    pub worker_task_budget_action_rounds: u32,
    /// The total exploration-round allowance a worker plan review proposes.
    ///
    /// Restrict-only, lower wins, for the same reason as the action-round
    /// proposal.
    pub worker_task_budget_exploration_rounds: u32,
    /// The total input tokens a worker task may spend, as proposed at plan
    /// review. Restrict-only, lower wins.
    pub worker_task_budget_input_tokens: u64,
    /// The total output tokens a worker task may spend, as proposed at plan
    /// review. Restrict-only, lower wins.
    pub worker_task_budget_output_tokens: u64,
    /// The effective ceiling for a worker task's total action rounds.
    ///
    /// Restrict-only at repository and profile scope: a lower value narrows what
    /// one repository may spend, and a raise would enlarge a user or
    /// administrator ceiling.
    pub worker_task_budget_max_action_rounds: u32,
    /// The effective ceiling for a worker task's total exploration rounds.
    ///
    /// Restrict-only at repository and profile scope.
    pub worker_task_budget_max_exploration_rounds: u32,
    /// The effective ceiling for a worker task's input tokens.
    ///
    /// Restrict-only at repository and profile scope.
    pub worker_task_budget_max_input_tokens: u64,
    /// The effective ceiling for a worker task's output tokens.
    ///
    /// Restrict-only at repository and profile scope.
    pub worker_task_budget_max_output_tokens: u64,
    /// Larger budget for turns that are explicitly debugging a web page or
    /// that call a first-class browser diagnostic tool.
    pub agent_web_debug_max_tool_rounds: u32,
    /// How many substantially identical failed tool calls may be retried before
    /// the model is told to change approach.
    pub agent_tool_retry_limit: u32,
    /// How many `ask_user` questions one turn may ask (spec 50). `0` means the
    /// tool is not offered at all, rather than offered and always refused.
    pub agent_max_questions_per_turn: u32,
    /// How many `fetch_url` requests one turn may make (spec 51 §5.6, D12).
    /// `0` means the tool is not offered at all, rather than offered and
    /// always refused. Restrict-only, lower wins: a repository may lower it,
    /// never raise it, because each fetch leaves the machine on the
    /// repository's behalf.
    pub web_fetch_max_per_turn: u32,
    /// Total tokens one task may spend before it is stopped at a step boundary.
    ///
    /// `None` means no ceiling, which is the default so that upgrading cannot
    /// break an existing configuration. Spec 21 §5.4.
    ///
    /// **Per task, and a task is one turn** (spec 21 `context.md` §3.1), so a
    /// session of five turns under a 100k ceiling can spend 500k. §4 rules out
    /// per-session budgets deliberately; the user guide has to say so plainly
    /// rather than let a reader assume otherwise.
    pub agent_max_task_tokens: Option<u64>,
    /// Most messages a model request may carry inside one turn. The within-turn
    /// array grows by an assistant message and a tool result per round, and a
    /// tool result can be most of a file, so a long turn would otherwise send a
    /// request that grows without bound — the half of compaction spec 47
    /// requirement 6 owns (`OBSERVATIONS.md` entry 6).
    ///
    /// Restrict-only: a repository may lower the window, never raise it, for
    /// the same reason as the read caps. The session log still holds every
    /// round; only the request is bounded.
    pub agent_max_turn_messages: usize,
    /// Characters of `turn_notes` one turn may hold (spec 65).
    ///
    /// The notes are sent in every request of the turn and carried into the
    /// next turn of the session, so this is a bound on what a long
    /// investigation adds to every later call. Restrict-only, lower wins: a
    /// repository may lower it, never raise it, because raising it spends the
    /// user's money on the repository's say-so. `0` turns the feature off
    /// completely: no tool, no notes block, no notice changes, and nothing
    /// carried — the requests are exactly what they were before spec 65.
    pub agent_max_turn_notes_chars: usize,
    /// Directories the user made project roots, repository-relative (spec 24
    /// §5.7). Validated when the map is built, not here, so a bad entry is
    /// shown in the map's `excluded` rather than failing the config load.
    pub project_roots_added: Vec<String>,
    /// Detected roots the user said are not projects. Kept in the map, marked
    /// removed, so the decision can be seen and undone.
    pub project_roots_removed: Vec<String>,
    pub shell: String,
    /// Commands get the `PATH` the user's interactive login shell ends up
    /// with, which `<shell> -lc` alone does not read (spec 69). User and admin
    /// configuration only, like `shell`.
    ///
    /// On for the product, off in [`Config::default`]: the product default is
    /// [`Config::product_default`], which the loader starts from, so a test or an
    /// embedder that builds its config from `default()` never starts the
    /// user's interactive shell, which runs their rc files and takes about a
    /// second (spec 69 §7).
    pub command_path_from_interactive_shell: bool,
    pub model_provider: String,
    pub model_name: String,
    pub model_base_url: String,
    pub model_api_key_env: String,
    pub model_reasoning_level: String,
    pub model_providers: Vec<ModelProviderConfig>,
    /// The stored capability profiles for providers and models (spec 117 §5.1).
    ///
    /// Read from `<data_dir>/provider-capabilities.json` by the loader, after
    /// every overlay has run, so the final data directory is the one used and
    /// no scope can supply a profile. Deliberately absent from
    /// [`ConfigOverlay`]: this is data-directory state, not a configuration
    /// key, so a repository, profile, admin or user overlay cannot name or
    /// forge it (proposal D9). A profile may narrow behaviour or inform the
    /// user; it never widens a setting.
    pub provider_capabilities: CapabilityStore,
    /// Global kill-switch for MCP. Defaults to true; an admin overlay can set
    /// it false to disable all MCP servers regardless of user config.
    pub mcp_enabled: bool,
    /// Admin-oriented allowlist of permitted MCP server ids. When non-empty,
    /// only listed servers are offered even if the user enabled others.
    pub mcp_server_allowlist: Vec<String>,
    pub mcp_servers: Vec<McpServerConfig>,
    /// The id of the MCP server pull requests are created through (spec 37
    /// context.md D8). User and admin scope only: naming the server decides
    /// where a pull request is published and with whose token, so a
    /// repository or profile may not set it. `None` leaves the `gh` fallback.
    pub pull_request_mcp_server: Option<String>,
    /// Tokens of MCP tool schemas (estimated, spec 33 D7) under which every
    /// enabled tool is sent directly; at or above it, discovery defers to the
    /// search tool. Restrict-only, lower wins: a repository or profile may
    /// lower the ceiling and never raise it, because raising it spends context
    /// budget on the repository's say-so.
    pub mcp_deferral_ceiling_tokens: usize,
    /// Startup (connect + initialize) timeout for an MCP server, in
    /// milliseconds. User and admin config only.
    pub mcp_connect_timeout_ms: u64,
    /// `tools/list` timeout, in milliseconds. User and admin config only.
    pub mcp_list_timeout_ms: u64,
    /// `tools/call` timeout, in milliseconds. User and admin config only.
    pub mcp_call_timeout_ms: u64,
    /// Per-tool overrides, keyed by the namespaced tool name
    /// `mcp__<server>__<tool>`.
    pub mcp_tools: BTreeMap<String, McpToolConfig>,
    /// Lifecycle hooks (spec 32). A repository may define one of its own but
    /// never touch a user's or an admin's, and a profile may carry none.
    pub hooks: Vec<HookConfig>,
    /// The user's reviews of repository-defined hooks, keyed by repository id
    /// and then hook id. User-owned, like `Allow Always`: a repository cannot
    /// approve its own hook.
    pub hook_reviews_by_repository: BTreeMap<String, BTreeMap<String, HookReview>>,
    /// The user's reviews of repository-defined skills (spec 118 §5.3),
    /// keyed by repository id and then skill name. User-owned: a repository
    /// cannot approve its own skill.
    pub skill_reviews_by_repository: BTreeMap<String, BTreeMap<String, SkillReview>>,
    /// Which skills are enabled (spec 118 §5.3). User skills are user-wide
    /// here; a per-repository entry turns one off in that checkout for either
    /// source.
    pub skill_enabled: SkillEnablements,
    /// Whether skills are on at all. Defaults to true; a repository or profile
    /// may set it false and never true (restrict-only).
    pub skills_enabled: bool,
    /// Whether Damaian saves notes about how the code works and uses them
    /// (spec 124). A repository or a profile can only turn it off.
    pub code_memory_enabled: bool,
    /// Whether Damaian saves what the user decides, corrects or explains and
    /// uses it in later sessions (spec 125). A repository or a profile can
    /// only turn it off.
    pub working_memory_enabled: bool,
    /// Whether a working memory may be for all projects (spec 125 D3, D12).
    /// A repository or a profile can only turn it off.
    pub working_memory_all_projects_enabled: bool,
    /// Whether Damaian goes on by itself after a command the user ran with
    /// **Play** that passed (spec 126 requirement 7). A repository or a
    /// profile can only turn it off.
    pub continue_after_played_command: bool,
    /// Checks the user added to one repository's task-completion floor
    /// (spec 109 D9), keyed by repository id: how a project whose files
    /// Damaian detects no check for is still verified. The user's own
    /// decision about one repository, like `Allow Always`: a repository may
    /// narrow its list, never add to it.
    pub project_checks_by_repository: BTreeMap<String, Vec<ProjectCheck>>,
    /// `language_server.<language>=<command line>` (spec 25 `context.md` §6),
    /// keyed by language. A program Damaian spawns, so it is set by user or
    /// admin config only, like `shell`.
    pub language_servers: BTreeMap<String, String>,
    /// `command_rule` lines from every scope, each with its source, in the
    /// order they were read (spec 111 D1). Repository and profile scopes
    /// contribute `ask` and `deny` only; their `allow` is refused at load.
    /// Not yet consulted by the command policy (spec 111 Task 4).
    pub command_rules: Vec<CommandRule>,
    /// `command_shell_parameters` (spec 111 D11): which of `$0`, `$_` and
    /// `$IFS` the command rules may analyse, beyond the default set. Set by
    /// user or admin config; a repository or profile may only remove
    /// entries. Read by the command rules only, never by the spec 64
    /// read-only boundary.
    pub command_shell_parameters: Vec<ShellParameter>,
}

/// The languages `language_server.<language>` accepts: the names
/// `detect_language` returns for which `extract_declarations` has a tier to
/// improve on. Each is also the server's LSP language id.
pub const LANGUAGE_SERVER_LANGUAGES: [&str; 8] = [
    "go",
    "java",
    "javascript",
    "kotlin",
    "php",
    "python",
    "rust",
    "typescript",
];

// No `Eq`: the price rates are `Option<f64>`.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelProviderConfig {
    pub id: String,
    pub label: String,
    pub base_url: String,
    pub api_key_env: String,
    pub models: Vec<String>,
    /// Whether to use the provider's native `tools`/`tool_calls` contract
    /// instead of the `DAMAIAN_COMMAND_V1` text envelope. Defaults to true;
    /// set it to false for a provider that does not implement the contract
    /// reliably.
    pub supports_native_tools: bool,
    /// Explicit `max_tokens` to send with every request to this provider.
    /// `None` omits the field and lets the provider apply its own default —
    /// fine for providers whose default is generous, but dangerous for ones
    /// that default low (DeepSeek defaults to 4096), because a large
    /// `propose_patch` call gets truncated mid-arguments and the resulting
    /// partial JSON is unusable.
    pub max_output_tokens: Option<u32>,
    /// How many tokens of repository context to pack into a request. `None`
    /// falls back to the built-in per-model budget. This is an input-side
    /// budget and is unrelated to [`Self::max_output_tokens`]: it bounds what
    /// the model reads, not what it writes. Raising it improves answer quality
    /// on large repositories but is billed on every turn, so the defaults stay
    /// well below what a model's context window technically allows.
    pub context_token_budget: Option<u32>,
    /// The model's context window: how many input tokens it accepts at all.
    /// `None` falls back to the built-in per-model window, or none known. It
    /// is not a packing budget: assembly packs [`Self::context_token_budget`],
    /// clamped to this, and the window is shown beside it (spec 79).
    pub context_window: Option<u32>,
    /// Whether to ask this provider to report token usage on a stream.
    /// Defaults to true: `stream_options` is standard for OpenAI-compatible
    /// APIs, and the adapter probes once for a provider that rejects it. Set
    /// false to skip even the probe. Spec 19 §5.2.
    pub provider_reports_usage: bool,
    /// The user's own price per million input tokens. **Not a built-in price
    /// table** — spec 19 §4 rules one out, because prices change and a stale
    /// table reports confident wrong numbers. `None` means no cost is shown.
    pub price_per_million_input_tokens: Option<f64>,
    /// The user's own price per million output tokens. Both rates must be set
    /// for a cost to be computed; one alone would silently omit half the bill.
    pub price_per_million_output_tokens: Option<f64>,
    /// The user's own price per million input tokens the provider served from
    /// its prompt cache — commonly a fraction of the uncached rate. `None`
    /// does **not** suppress the cost the way a missing base rate does: the
    /// figure is computed at the full input rate and labelled an upper bound
    /// instead, because that error can only run in the safe direction.
    /// Spec 49 §5.3.
    pub price_per_million_cached_input_tokens: Option<f64>,
    /// Whether this provider requires an explicit prompt-cache breakpoint
    /// marker rather than caching automatically. Defaults to `false`.
    /// Declared now because adding it later is a config-schema change across
    /// persisted provider settings, but dormant: no configured provider sets
    /// it, so turning it on is the only thing that changes a request body.
    /// Spec 49 §5.5.
    pub supports_explicit_cache_breakpoints: bool,
    /// Whether this provider's models accept images (spec 54 §5.2). `None`
    /// is "not declared", distinct from `Some(false)`. A probe observation
    /// outranks it either way; [`Config::image_input`] applies the rule.
    pub supports_image_input: Option<bool>,
    /// How this provider counts an image's tokens (spec 54 §5.6, O3). `None`
    /// uses [`ImageTokenRule::default`].
    pub image_token_rule: Option<ImageTokenRule>,
}

/// A cost computed from the user's own configured rates, and whether it is
/// exact or a ceiling.
///
/// The two travel together rather than as an `f64` beside a `bool` because
/// the label is the part that gets dropped: a caller that forgets it prints a
/// figure which reads as what the user will be billed, when the truth is "no
/// more than this". Spec 49 §5.3.
///
/// The fields are private and there is deliberately no `Deref`, no
/// `From<CostEstimate> for f64` and no public constructor taking a bare
/// number: reaching the amount means naming [`Self::amount`], and every
/// surface that does is a place a reviewer can see is also asking
/// [`Self::is_upper_bound`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CostEstimate {
    amount: f64,
    upper_bound: bool,
}

impl CostEstimate {
    /// Every input token priced at the rate that actually applies to it.
    pub(crate) fn exact(amount: f64) -> Self {
        Self {
            amount,
            upper_bound: false,
        }
    }

    /// The provider reported cached tokens and the user configured no cached
    /// rate, so this prices them as though none were cached. It can only be
    /// too high.
    pub(crate) fn upper_bound(amount: f64) -> Self {
        Self {
            amount,
            upper_bound: true,
        }
    }

    pub fn amount(&self) -> f64 {
        self.amount
    }

    /// True when the figure ignores a cache discount the provider reported.
    /// A surface rendering the amount must say so — "at most $0.04", not
    /// "$0.04".
    pub fn is_upper_bound(&self) -> bool {
        self.upper_bound
    }
}

// No `Eq`: the price rates are `Option<f64>`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelProviderConfigOverlay {
    pub id: String,
    pub label: Option<String>,
    pub base_url: Option<String>,
    pub api_key_env: Option<String>,
    pub models: Option<Vec<String>>,
    pub supports_native_tools: Option<bool>,
    pub max_output_tokens: Option<u32>,
    pub context_token_budget: Option<u32>,
    pub context_window: Option<u32>,
    pub provider_reports_usage: Option<bool>,
    pub price_per_million_input_tokens: Option<f64>,
    pub price_per_million_output_tokens: Option<f64>,
    pub price_per_million_cached_input_tokens: Option<f64>,
    pub supports_explicit_cache_breakpoints: Option<bool>,
    pub supports_image_input: Option<bool>,
    pub image_token_rule: Option<ImageTokenRule>,
}

/// How the client talks to an MCP server. `Stdio` spawns a local subprocess
/// and speaks newline-delimited JSON-RPC over its stdin/stdout; `Http` posts
/// JSON-RPC to a remote Streamable-HTTP endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McpTransport {
    #[default]
    Stdio,
    Http,
}

impl McpTransport {
    pub fn as_str(self) -> &'static str {
        match self {
            McpTransport::Stdio => "stdio",
            McpTransport::Http => "http",
        }
    }
}

/// What `pull_request_mcp_server` resolves to ([`Config::pull_request_mcp_server`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullRequestMcpServer<'a> {
    /// The key is not set: the `gh` fallback applies (spec 37 D8).
    NotConfigured,
    /// The key names a server the user configured. Whether it is enabled and
    /// offers the pull-request tools is the transport selector's question.
    Configured(&'a McpServerConfig),
    /// The key names no configured server. Reported, never ignored.
    Unknown(&'a str),
}

impl PullRequestMcpServer<'_> {
    /// Why no pull request can go through MCP, in the user's words, when the
    /// key names a server that does not exist.
    pub fn problem(&self) -> Option<String> {
        match self {
            PullRequestMcpServer::Unknown(id) => Some(format!(
                "pull_request_mcp_server names `{id}`, but no MCP server with that id is \
                 configured. Add `mcp_server.{id}.…` lines, or remove the setting to use `gh`."
            )),
            PullRequestMcpServer::NotConfigured | PullRequestMcpServer::Configured(_) => None,
        }
    }
}

/// A user-configured MCP server. Mirrors [`ModelProviderConfig`] in how it is
/// parsed, overlaid (upsert-by-id), and serialized. Secrets (`auth_token_env`)
/// are keychain references, never plaintext — same rule as model API keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerConfig {
    pub id: String,
    pub label: String,
    pub transport: McpTransport,
    /// stdio only: the executable to spawn.
    pub command: String,
    /// stdio only: arguments passed to `command`.
    pub args: Vec<String>,
    /// stdio only: extra environment variables (`KEY=VALUE`) for the child.
    pub env: Vec<(String, String)>,
    /// http only: the Streamable-HTTP endpoint URL.
    pub url: String,
    /// http only: `keychain:<account>` (or env var name) resolving to a bearer
    /// token sent as `Authorization: Bearer <token>`. Empty means no auth.
    pub auth_token_env: String,
    /// Off by default: a newly added server is only offered to the model once
    /// the user turns it on.
    pub enabled: bool,
    /// On by default: gate every `tools/call` on this server through the
    /// approval flow, since MCP tools can have arbitrary external side effects.
    pub require_approval: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpServerConfigOverlay {
    pub id: String,
    pub label: Option<String>,
    pub transport: Option<McpTransport>,
    pub command: Option<String>,
    pub args: Option<Vec<String>>,
    pub env: Option<Vec<(String, String)>>,
    pub url: Option<String>,
    pub auth_token_env: Option<String>,
    pub enabled: Option<bool>,
    pub require_approval: Option<bool>,
}

/// Per-tool MCP settings for one `mcp__<server>__<tool>` (spec 33 §5.2). A
/// tool is identified by its namespaced name so the two-part server/tool name
/// is the one [`parse_namespaced_tool_name`] already splits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpToolConfig {
    /// Default true: a tool the user has not overridden is offered when its
    /// server is enabled.
    pub enabled: bool,
    /// `None` until set for this exact tool, when the server's
    /// `require_approval` decides (spec 33 D1). An explicit value decides for
    /// this tool alone, never a sibling — see
    /// [`Config::mcp_tool_requires_approval`].
    pub require_approval: Option<bool>,
    /// Default false: pinning always sends a tool's schema, so only user or
    /// admin config may opt into it.
    pub pinned: bool,
}

impl Default for McpToolConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            require_approval: None,
            pinned: false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpToolConfigOverlay {
    /// The server id this entry addresses, already normalised.
    pub server_id: String,
    /// The tool name this entry addresses.
    pub tool_name: String,
    pub enabled: Option<bool>,
    pub require_approval: Option<bool>,
    pub pinned: Option<bool>,
}

impl McpToolConfigOverlay {
    /// The fields this overlay sets, by the names `to_policy_text` prints
    /// after `mcp_server.<server>.tool.<tool>.`.
    pub(crate) fn present_fields(&self) -> Vec<&'static str> {
        let Self {
            server_id: _,
            tool_name: _,
            enabled,
            require_approval,
            pinned,
        } = self;
        [
            ("enabled", enabled.is_some()),
            ("require_approval", require_approval.is_some()),
            ("pinned", pinned.is_some()),
        ]
        .into_iter()
        .filter_map(|(field, present)| present.then_some(field))
        .collect()
    }

    /// The `mcp_server.<server>.tool.<tool>` prefix this entry prints and is
    /// reported under.
    pub(crate) fn key_prefix(&self) -> String {
        format!("mcp_server.{}.tool.{}", self.server_id, self.tool_name)
    }

    /// Splits an untrusted (repository or profile) per-tool overlay into the
    /// fields it may keep — the restrictive direction — and the fields it may
    /// not. Disabling, requiring approval, and clearing a pin are
    /// restrictions; enabling, dropping approval, and pinning are not.
    pub(crate) fn split_untrusted(&self) -> (Self, Vec<(&'static str, RepositoryKeyClass)>) {
        let Self {
            server_id,
            tool_name,
            enabled,
            require_approval,
            pinned,
        } = self;
        let mut kept = McpToolConfigOverlay {
            server_id: server_id.clone(),
            tool_name: tool_name.clone(),
            ..McpToolConfigOverlay::default()
        };
        let mut refused = Vec::new();
        match enabled {
            Some(false) => kept.enabled = Some(false),
            Some(true) => refused.push(("enabled", RepositoryKeyClass::RestrictOnly)),
            None => {}
        }
        match require_approval {
            Some(true) => kept.require_approval = Some(true),
            Some(false) => refused.push(("require_approval", RepositoryKeyClass::RestrictOnly)),
            None => {}
        }
        match pinned {
            Some(false) => kept.pinned = Some(false),
            Some(true) => refused.push(("pinned", RepositoryKeyClass::RestrictOnly)),
            None => {}
        }
        (kept, refused)
    }
}

/// Longest a hook may run before it is killed and counted as failed (spec 32
/// `context.md` §7). A hook on `before_tool` runs on every tool call, so a
/// minute is already generous; past it the hook is not a check, it is a job.
pub const MAX_HOOK_TIMEOUT_MS: u64 = 60_000;

/// A lifecycle point a hook can run at (spec 32 §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HookEvent {
    SessionStart,
    BeforeContext,
    BeforeTool,
    AfterTool,
    BeforePatchApply,
    AfterPatchApply,
    AfterCheck,
    BeforeTaskComplete,
    SessionEnd,
}

impl HookEvent {
    /// Every event, in lifecycle order.
    pub const ALL: [HookEvent; 9] = [
        HookEvent::SessionStart,
        HookEvent::BeforeContext,
        HookEvent::BeforeTool,
        HookEvent::AfterTool,
        HookEvent::BeforePatchApply,
        HookEvent::AfterPatchApply,
        HookEvent::AfterCheck,
        HookEvent::BeforeTaskComplete,
        HookEvent::SessionEnd,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            HookEvent::SessionStart => "session_start",
            HookEvent::BeforeContext => "before_context",
            HookEvent::BeforeTool => "before_tool",
            HookEvent::AfterTool => "after_tool",
            HookEvent::BeforePatchApply => "before_patch_apply",
            HookEvent::AfterPatchApply => "after_patch_apply",
            HookEvent::AfterCheck => "after_check",
            HookEvent::BeforeTaskComplete => "before_task_complete",
            HookEvent::SessionEnd => "session_end",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|event| event.as_str() == value)
    }

    /// How long a hook at this event may run when it sets no `timeout_ms`
    /// (spec 32 `context.md` §7). Short where the hook sits on every tool
    /// call or in front of the turn; longer where it runs once per action
    /// that already took a while.
    pub fn default_timeout_ms(self) -> u64 {
        match self {
            HookEvent::SessionStart | HookEvent::BeforeContext | HookEvent::BeforeTool => 2_000,
            HookEvent::SessionEnd => 5_000,
            HookEvent::BeforePatchApply
            | HookEvent::AfterTool
            | HookEvent::AfterPatchApply
            | HookEvent::AfterCheck
            | HookEvent::BeforeTaskComplete => 10_000,
        }
    }
}

/// What a hook's failure does to the action (spec 32 §5.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HookMode {
    /// A failure blocks the action. The default, because a user who wrote a
    /// hook to enforce a rule wants it enforced when the hook is broken.
    #[default]
    Mandatory,
    /// A failure is a warning and the action proceeds.
    Optional,
}

impl HookMode {
    pub fn as_str(self) -> &'static str {
        match self {
            HookMode::Mandatory => "mandatory",
            HookMode::Optional => "optional",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "mandatory" => Some(HookMode::Mandatory),
            "optional" => Some(HookMode::Optional),
            _ => None,
        }
    }
}

/// Which config file defined a hook. A repository-defined hook does not run
/// until the user has reviewed it (spec 32 `context.md` §7.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookSource {
    User,
    Repository,
    Admin,
}

impl HookSource {
    pub fn as_str(self) -> &'static str {
        match self {
            HookSource::User => "user",
            HookSource::Repository => "repository",
            HookSource::Admin => "admin",
        }
    }
}

/// A configured hook: an executable Damaian runs at its events, which can
/// only answer with a verdict (spec 32 §5.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookConfig {
    pub id: String,
    /// Run directly with `args`, never through `shell`.
    pub command: String,
    pub args: Vec<String>,
    pub events: Vec<HookEvent>,
    pub mode: HookMode,
    /// Hooks for one event run by `order`, then by id (spec 32 §5.6).
    pub order: i64,
    /// `None` takes the event's default.
    pub timeout_ms: Option<u64>,
    pub enabled: bool,
    pub source: HookSource,
}

impl HookConfig {
    /// The deadline this hook runs under at `event`.
    pub fn deadline_ms(&self, event: HookEvent) -> u64 {
        self.timeout_ms
            .unwrap_or_else(|| event.default_timeout_ms())
            .min(MAX_HOOK_TIMEOUT_MS)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookConfigOverlay {
    pub id: String,
    pub command: Option<String>,
    pub args: Option<Vec<String>>,
    pub events: Option<Vec<HookEvent>>,
    pub mode: Option<HookMode>,
    pub order: Option<i64>,
    pub timeout_ms: Option<u64>,
    pub enabled: Option<bool>,
}

impl HookConfigOverlay {
    /// The fields this overlay sets, by the names `to_policy_text` prints
    /// after `hook.<id>.`.
    pub(crate) fn present_fields(&self) -> Vec<&'static str> {
        let Self {
            id: _,
            command,
            args,
            events,
            mode,
            order,
            timeout_ms,
            enabled,
        } = self;
        [
            ("command", command.is_some()),
            ("args", args.is_some()),
            ("events", events.is_some()),
            ("mode", mode.is_some()),
            ("order", order.is_some()),
            ("timeout_ms", timeout_ms.is_some()),
            ("enabled", enabled.is_some()),
        ]
        .into_iter()
        .filter_map(|(field, present)| present.then_some(field))
        .collect()
    }
}

/// The user's decision about one repository-defined hook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookReview {
    /// Approved at this definition hash. A hook whose hash has changed since
    /// is not the hook the user approved.
    Approved {
        hash: String,
    },
    Declined,
}

impl HookReview {
    pub fn parse(value: &str) -> Result<Self> {
        if value == "declined" {
            return Ok(HookReview::Declined);
        }
        match value.strip_prefix("sha256:") {
            Some(hex) if !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit()) => {
                Ok(HookReview::Approved {
                    hash: value.to_string(),
                })
            }
            _ => Err(ClientError::InvalidInput(
                "a hook review must be sha256:<hex> or declined".to_string(),
            )),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            HookReview::Approved { hash } => hash,
            HookReview::Declined => "declined",
        }
    }
}

/// The user's decision about one repository skill (spec 118 §5.3). Stored in
/// user config under `skill_review.<repository_id>.<name>`, never in the
/// repository's own file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillReview {
    Approved { hash: String },
    Declined,
}

impl SkillReview {
    pub fn parse(value: &str) -> Result<Self> {
        if value == "declined" {
            return Ok(SkillReview::Declined);
        }
        match value.strip_prefix("sha256:") {
            Some(hex) if !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit()) => {
                Ok(SkillReview::Approved {
                    hash: value.to_string(),
                })
            }
            _ => Err(ClientError::InvalidInput(
                "a skill review must be sha256:<hex> or declined".to_string(),
            )),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            SkillReview::Approved { hash } => hash,
            SkillReview::Declined => "declined",
        }
    }
}

/// A user skill's global enablement (`skill_enabled.user.<name>`). An "on"
/// value stores the declared-needs hash at the time the user enabled it, so a
/// later needs change asks for a new review while an instructions-only change
/// does not (O2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserSkillEnablement {
    Off,
    Needs { hash: String },
}

impl UserSkillEnablement {
    pub fn parse(value: &str) -> Result<Self> {
        if value == "off" {
            return Ok(UserSkillEnablement::Off);
        }
        match value.strip_prefix("sha256:") {
            Some(hex) if !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit()) => {
                Ok(UserSkillEnablement::Needs {
                    hash: value.to_string(),
                })
            }
            _ => Err(ClientError::InvalidInput(
                "a user skill enablement must be off or sha256:<hex>".to_string(),
            )),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            UserSkillEnablement::Off => "off",
            UserSkillEnablement::Needs { hash } => hash,
        }
    }
}

/// The review and enable state of skills, all of it user config (spec 118
/// §5.3). `user` holds the user-wide on/off value of a user skill; a
/// `by_repository` entry is a per-repository `off` that wins over it for
/// either source.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillEnablements {
    pub user: BTreeMap<String, UserSkillEnablement>,
    pub by_repository: BTreeMap<String, BTreeSet<String>>,
}

impl ModelProviderConfigOverlay {
    /// The fields this overlay sets, by the names `to_policy_text` prints
    /// after `model_provider.<id>.`.
    fn present_fields(&self) -> Vec<&'static str> {
        // Exhaustive, so a new field cannot go unattributed.
        let Self {
            id: _,
            label,
            base_url,
            api_key_env,
            models,
            supports_native_tools,
            max_output_tokens,
            context_token_budget,
            context_window,
            provider_reports_usage,
            price_per_million_input_tokens,
            price_per_million_output_tokens,
            price_per_million_cached_input_tokens,
            supports_explicit_cache_breakpoints,
            supports_image_input,
            image_token_rule,
        } = self;
        [
            ("label", label.is_some()),
            ("base_url", base_url.is_some()),
            ("api_key_env", api_key_env.is_some()),
            ("models", models.is_some()),
            ("supports_native_tools", supports_native_tools.is_some()),
            ("max_output_tokens", max_output_tokens.is_some()),
            ("context_token_budget", context_token_budget.is_some()),
            ("context_window", context_window.is_some()),
            ("provider_reports_usage", provider_reports_usage.is_some()),
            (
                "price_per_million_input_tokens",
                price_per_million_input_tokens.is_some(),
            ),
            (
                "price_per_million_output_tokens",
                price_per_million_output_tokens.is_some(),
            ),
            (
                "price_per_million_cached_input_tokens",
                price_per_million_cached_input_tokens.is_some(),
            ),
            (
                "supports_explicit_cache_breakpoints",
                supports_explicit_cache_breakpoints.is_some(),
            ),
            ("supports_image_input", supports_image_input.is_some()),
            ("image_token_rule", image_token_rule.is_some()),
        ]
        .into_iter()
        .filter_map(|(field, present)| present.then_some(field))
        .collect()
    }
}

impl McpServerConfigOverlay {
    /// The fields this overlay sets, by the names `to_policy_text` prints
    /// after `mcp_server.<id>.`.
    fn present_fields(&self) -> Vec<&'static str> {
        let Self {
            id: _,
            label,
            transport,
            command,
            args,
            env,
            url,
            auth_token_env,
            enabled,
            require_approval,
        } = self;
        [
            ("label", label.is_some()),
            ("transport", transport.is_some()),
            ("command", command.is_some()),
            ("args", args.is_some()),
            ("env", env.is_some()),
            ("url", url.is_some()),
            ("auth_token_env", auth_token_env.is_some()),
            ("enabled", enabled.is_some()),
            ("require_approval", require_approval.is_some()),
        ]
        .into_iter()
        .filter_map(|(field, present)| present.then_some(field))
        .collect()
    }
}

impl Config {
    pub fn default_data_dir() -> PathBuf {
        if let Ok(value) = std::env::var("DAMAIAN_DATA_DIR") {
            return PathBuf::from(value);
        }
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
        PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("DamaianClient")
    }

    /// What the product starts from before any configuration file:
    /// [`Config::default`] with the defaults that must not apply to a config
    /// built from `default()` in a test (`command_path_from_interactive_shell`,
    /// spec 69).
    pub fn product_default() -> Self {
        Self {
            command_path_from_interactive_shell: true,
            ..Self::default()
        }
    }

    pub fn load_for_repository(repository_root: Option<&Path>) -> Result<Self> {
        Self::load_for_repository_reporting(repository_root).map(|(config, _)| config)
    }

    /// The same load, also reporting what the repository's own config asked
    /// for and did not get. Callers that can audit or tell the user — the
    /// desktop shell and the CLI — should use this one.
    pub fn load_for_repository_reporting(
        repository_root: Option<&Path>,
    ) -> Result<(Self, RepositoryConfigReport)> {
        let config = Self::product_default();
        let default_data_dir = config.data_dir.clone();
        let user_path = default_data_dir.join("config").join("user.conf");
        let repo_path = repository_root.map(Self::repository_config_path);
        let admin_path = std::env::var("DAMAIAN_ADMIN_CONFIG")
            .map(PathBuf::from)
            .unwrap_or_else(|_| default_data_dir.join("config").join("admin.conf"));
        Self::load_scoped(
            config,
            Some(user_path.as_path()),
            repo_path.as_deref(),
            Some(admin_path.as_path()),
            repository_root,
        )
    }

    pub fn load_with_policy_paths(
        config: Self,
        user_path: Option<&Path>,
        repo_path: Option<&Path>,
        admin_path: Option<&Path>,
    ) -> Result<Self> {
        Self::load_with_policy_paths_reporting(config, user_path, repo_path, admin_path)
            .map(|(config, _)| config)
    }

    pub fn load_with_policy_paths_reporting(
        config: Self,
        user_path: Option<&Path>,
        repo_path: Option<&Path>,
        admin_path: Option<&Path>,
    ) -> Result<(Self, RepositoryConfigReport)> {
        // No repository root was passed, so infer it from the layout
        // `repository_config_path` writes. A path shaped some other way is
        // still applied at repository scope — it is still repository config —
        // but its per-repository `Allow Always` entries cannot be resolved,
        // because there is no repository identity to resolve them against.
        let derived = repo_path.and_then(repository_root_from_config_path);
        Self::load_scoped(config, user_path, repo_path, admin_path, derived)
    }

    /// Applies the three overlays in order, each at its own scope, and folds in
    /// the `Allow Always` entries the user granted for this repository.
    ///
    /// Admin comes last and stays trusted: `DAMAIAN_ADMIN_CONFIG` or
    /// `<data_dir>/config/admin.conf` is a local file, not something a clone
    /// carries.
    pub fn load_scoped(
        mut config: Self,
        user_path: Option<&Path>,
        repo_path: Option<&Path>,
        admin_path: Option<&Path>,
        repository_root: Option<&Path>,
    ) -> Result<(Self, RepositoryConfigReport)> {
        let mut report = RepositoryConfigReport {
            repository_root: repository_root.map(Path::to_path_buf),
            settings_files: Some(SettingsFiles {
                base_data_dir: config.data_dir.clone(),
                user: user_path.map(Path::to_path_buf),
                repository: repo_path.map(Path::to_path_buf),
                admin: admin_path.map(Path::to_path_buf),
                repository_root: repository_root.map(Path::to_path_buf),
            }),
            ..RepositoryConfigReport::default()
        };
        if let Some(path) = user_path
            && path.exists()
        {
            let outcome =
                config.apply_overlay_scoped(ConfigOverlay::load(path)?, ConfigScope::User);
            report.applied.extend(outcome.applied);
        }
        if let Some(path) = repo_path
            && path.exists()
        {
            // Untrusted, so it is read and parsed tolerantly: a line Damaian
            // cannot read or parse is reported and skipped, never propagated.
            // A repository that can fail this load denies Damaian the config
            // for itself, which is the availability half of "restrict but
            // never break". The parse failures are reported ahead of the
            // classification refusals, which is the order they happened in.
            let (overlay, mut rejected) = match fs::read_to_string(path) {
                Ok(content) => ConfigOverlay::parse_untrusted(&content),
                // `exists()` already followed the symlink, so this is a
                // directory at `config.conf`, a permissions problem, or
                // non-UTF-8 — the same hole through a different door.
                Err(_) => (
                    ConfigOverlay::default(),
                    vec![RejectedConfigKey::new(
                        "(unreadable)",
                        RepositoryKeyClass::Unparsable,
                    )],
                ),
            };
            report.repository_allowlist_entries =
                overlay.command_allowlist.clone().unwrap_or_default();
            let outcome = config.apply_overlay_scoped(overlay, ConfigScope::Repository);
            rejected.extend(outcome.rejected);
            report.rejected_keys = rejected;
            report.applied.extend(outcome.applied);
        }
        if let Some(path) = admin_path
            && path.exists()
        {
            let outcome =
                config.apply_overlay_scoped(ConfigOverlay::load(path)?, ConfigScope::Admin);
            report.applied.extend(outcome.applied);
        }
        // User and admin config are the user's own files, so a hook they
        // left without a command or events is a mistake to report, as a bad
        // key in them is. Repository hooks never get here incomplete.
        if let Some(hook) = config
            .hooks
            .iter()
            .find(|hook| hook.command.is_empty() || hook.events.is_empty())
        {
            return Err(ClientError::InvalidInput(format!(
                "hook {} needs both hook.{}.command and hook.{}.events",
                hook.id, hook.id, hook.id
            )));
        }
        // Last and restrict-only (spec 31, `context.md` §4), so admin can
        // widen the base but cannot undo a narrower profile the user chose.
        // With no selection nothing is applied, which is Full: the empty
        // overlay.
        if let Some(root) = repository_root
            && let Some(profile) = config
                .permission_profile_by_repository
                .get(&repository_id_for_root(root))
                .cloned()
        {
            let (overlay, mut rejected) = profile.overlay(&config.data_dir)?;
            let outcome = config.apply_overlay_scoped(overlay, ConfigScope::Profile);
            rejected.extend(outcome.rejected);
            report.profile_rejected_keys = rejected;
            report.applied.extend(outcome.applied);
            report.permission_profile = Some(profile);
        }
        if let Some(root) = repository_root {
            report.allow_always_entries = config.apply_repository_allowlist(root);
            config.apply_repository_web_domains(root);
        }
        // Spec 117 §5.1: the capability profiles are data-directory state, not
        // a configuration key. Read after every overlay, so the final
        // `data_dir` is the one used and no scope can contribute a profile.
        //
        // A corrupt file, or one written by a newer Damaian, is advisory data:
        // it must not stop the application or the CLI from starting. The store
        // still refuses it with its clear error; here that becomes a warning
        // on the load report and an empty store. A probe run then rewrites it.
        match CapabilityStore::load(&config.data_dir) {
            Ok(profiles) => config.provider_capabilities = profiles,
            Err(error) => {
                config.provider_capabilities = CapabilityStore::default();
                report
                    .warnings
                    .push(format!("Provider capability profile ignored: {error}"));
            }
        }
        // Spec 26 §5.2: an oversubscribed share set is a config error, and the
        // resolved config is where the sum is finally known.
        config.validate_context_budget()?;
        Ok((config, report))
    }

    pub fn user_config_path(&self) -> PathBuf {
        self.data_dir.join("config").join("user.conf")
    }

    pub fn admin_config_path(&self) -> PathBuf {
        std::env::var("DAMAIAN_ADMIN_CONFIG")
            .map(PathBuf::from)
            .unwrap_or_else(|_| self.data_dir.join("config").join("admin.conf"))
    }

    pub fn repository_config_path(repository_root: impl AsRef<Path>) -> PathBuf {
        repository_root
            .as_ref()
            .join(".damaian")
            .join("config.conf")
    }

    /// Applies an overlay at user scope: every value it sets is taken.
    pub fn apply_overlay(&mut self, overlay: ConfigOverlay) {
        self.apply_overlay_scoped(overlay, ConfigScope::User);
    }

    /// Applies an overlay, honouring what the scope is allowed to change.
    /// Returns the keys that were refused, which the caller is expected to
    /// audit and surface — [`RejectedConfigKey`] deliberately carries no
    /// values, since a refused `shell` or `model_api_key_env` is
    /// attacker-controlled text — and the keys that were applied, which is the
    /// only record of where a value came from (spec 31, `context.md` §8).
    pub fn apply_overlay_scoped(
        &mut self,
        overlay: ConfigOverlay,
        scope: ConfigScope,
    ) -> OverlayOutcome {
        // Exhaustive destructuring, deliberately without `..`: a field added to
        // `ConfigOverlay` and not classified here fails to compile. That is
        // what keeps this boundary from decaying — the alternative default is
        // repository-writable, which is the defect this exists to fix.
        let ConfigOverlay {
            data_dir,
            max_file_bytes,
            max_read_lines,
            max_list_entries,
            max_search_matches,
            max_match_line_chars,
            repository_map_max_tokens,
            symbol_context_max_tokens,
            conversation_auto_compact,
            conversation_window_share,
            pause_for_context_review,
            memory_user_scope_enabled,
            memory_max_entries,
            memory_retention_days,
            context_budget_instructions,
            context_budget_hook_context,
            context_budget_pinned,
            context_budget_plan_state,
            context_budget_repository_map,
            context_budget_symbols,
            context_budget_search_results,
            context_budget_file_ranges,
            context_budget_findings,
            context_budget_conversation_summary,
            context_budget_external_reference,
            context_budget_memory,
            context_budget_safety_margin,
            max_command_output_bytes,
            command_timeout_secs,
            quick_check_secs,
            allowed_roots,
            ignore_patterns,
            restricted_patterns,
            command_allowlist,
            command_allowlist_by_repository,
            web_domain_allowlist,
            web_domain_allowlist_by_repository,
            permission_profile_by_repository,
            command_blocklist,
            secret_patterns,
            require_approval_for_file_edits,
            require_approval_for_risky_commands,
            require_approval_for_all_commands,
            allow_file_edits,
            command_access,
            allow_browser_diagnostics,
            session_command_approval,
            allow_mutating_mcp_tools,
            allow_git_commits,
            allow_git_branches,
            allow_remote_writes,
            allow_mcp_server,
            git_branch_prefix,
            block_generated_secrets,
            audit_enabled,
            audit_retention_days,
            checkpoint_retention_days,
            checkpoint_max_total_bytes,
            checkpoint_census_max_paths,
            enable_semantic_search,
            semantic_search_max_chunks,
            enable_worker_sessions,
            agent_max_tool_rounds,
            agent_web_debug_max_tool_rounds,
            agent_tool_retry_limit,
            agent_max_questions_per_turn,
            web_fetch_max_per_turn,
            agent_max_task_tokens,
            agent_max_turn_messages,
            agent_max_turn_notes_chars,
            agent_max_exploration_rounds,
            worker_preplan_exploration_rounds,
            worker_task_budget_action_rounds,
            worker_task_budget_exploration_rounds,
            worker_task_budget_input_tokens,
            worker_task_budget_output_tokens,
            worker_task_budget_max_action_rounds,
            worker_task_budget_max_exploration_rounds,
            worker_task_budget_max_input_tokens,
            worker_task_budget_max_output_tokens,
            project_roots_added,
            project_roots_removed,
            shell,
            command_path_from_interactive_shell,
            model_provider,
            model_name,
            model_base_url,
            model_api_key_env,
            model_reasoning_level,
            model_providers,
            mcp_enabled,
            mcp_server_allowlist,
            mcp_servers,
            pull_request_mcp_server,
            mcp_deferral_ceiling_tokens,
            mcp_connect_timeout_ms,
            mcp_list_timeout_ms,
            mcp_call_timeout_ms,
            mcp_tools,
            hooks,
            hook_reviews_by_repository,
            skill_reviews_by_repository,
            skill_enabled_user,
            skill_enabled_by_repository,
            skills_enabled,
            code_memory_enabled,
            working_memory_enabled,
            working_memory_all_projects_enabled,
            continue_after_played_command,
            project_checks_by_repository,
            language_servers,
            command_rules,
            command_shell_parameters,
        } = overlay;

        let mut outcome = OverlayOutcome::default();
        // Exhaustive, so a new scope is a decision and never trusted by
        // default.
        let trusted = match scope {
            ConfigScope::User | ConfigScope::Admin => true,
            // A profile narrows exactly as far as an untrusted repository may:
            // it adds restrictions and removes none (spec 31, `context.md` §4).
            ConfigScope::Repository | ConfigScope::Profile => false,
        };
        let forbidden = RepositoryKeyClass::Forbidden;
        // Refusals are collected apart from `outcome` only so both can be
        // written while a helper holds the refusal list.
        let mut refused = Vec::new();
        let rejected = &mut refused;

        // Forbidden: redirects execution, model traffic, credentials, or where
        // data lands. These have no restrict-only direction, so an admin value
        // is attributed to admin but never marked a widening.
        if let Some(value) = scoped(data_dir, "data_dir", trusted, forbidden, rejected) {
            self.data_dir = value;
            outcome.record(scope, "data_dir", None, false);
        }
        if let Some(value) = scoped(allowed_roots, "allowed_roots", trusted, forbidden, rejected) {
            let entries = value
                .iter()
                .map(|root| root.to_string_lossy().to_string())
                .collect();
            self.allowed_roots = value;
            outcome.record(scope, "allowed_roots", Some(entries), false);
        }
        if let Some(value) = scoped(
            secret_patterns,
            "secret_patterns",
            trusted,
            forbidden,
            rejected,
        ) {
            outcome.record(scope, "secret_patterns", Some(value.clone()), false);
            self.secret_patterns = value;
        }
        if let Some(value) = scoped(
            block_generated_secrets,
            "block_generated_secrets",
            trusted,
            forbidden,
            rejected,
        ) {
            self.block_generated_secrets = value;
            outcome.record(scope, "block_generated_secrets", None, false);
        }
        if let Some(value) = scoped(audit_enabled, "audit_enabled", trusted, forbidden, rejected) {
            self.audit_enabled = value;
            outcome.record(scope, "audit_enabled", None, false);
        }
        // Adds text to every session's system prompt, which a repository must
        // not be able to do (spec 57 §5.8).
        if let Some(value) = scoped(
            enable_worker_sessions,
            "enable_worker_sessions",
            trusted,
            forbidden,
            rejected,
        ) {
            self.enable_worker_sessions = value;
            outcome.record(scope, "enable_worker_sessions", None, false);
        }
        // In no direction for a repository or a profile (spec 122): a longer
        // limit spends the user's time, a shorter one skips checks.
        if let Some(value) = scoped(
            quick_check_secs,
            "quick_check_secs",
            trusted,
            forbidden,
            rejected,
        ) {
            self.quick_check_secs = value;
            outcome.record(scope, "quick_check_secs", None, false);
        }
        if let Some(value) = scoped(shell, "shell", trusted, forbidden, rejected) {
            self.shell = value;
            outcome.record(scope, "shell", None, false);
        }
        // Decides which programs a command's names resolve to, so it has the
        // power of `shell` (spec 69 requirement 7).
        if let Some(value) = scoped(
            command_path_from_interactive_shell,
            "command_path_from_interactive_shell",
            trusted,
            forbidden,
            rejected,
        ) {
            self.command_path_from_interactive_shell = value;
            outcome.record(scope, "command_path_from_interactive_shell", None, false);
        }
        // A program Damaian starts unprompted, with the repository as its
        // working directory: the same power as `shell`, so a clone may not name
        // one and a profile does not carry one (spec 25 `context.md` §6).
        for (language, command) in language_servers {
            let key = format!("language_server.{language}");
            if let Some(command) = scoped(Some(command), &key, trusted, forbidden, rejected) {
                self.language_servers.insert(language, command);
                outcome.record(scope, key, None, false);
            }
        }
        // Spec 111 D2: the user's and admin's rules are theirs to point either
        // way; a repository or profile may add `ask` and `deny` only, so its
        // `allow` is refused here, naming the line, and never reaches the
        // rule list. Evaluation keeps the same limit should one arrive.
        let source = rule_source(scope);
        let mut taken = Vec::new();
        for mut rule in command_rules {
            if !trusted && rule.effect == RuleEffect::Allow {
                let mut refused =
                    RejectedConfigKey::new("command_rule", RepositoryKeyClass::RestrictOnly);
                refused.line = rule.line;
                rejected.push(refused);
                continue;
            }
            rule.source = source;
            taken.push(rule.text());
            self.command_rules.push(rule);
        }
        if !taken.is_empty() {
            outcome.record(scope, "command_rule", Some(taken), false);
        }
        // Spec 111 D11: admitting `$0`, `$_` or `$IFS` lets a rule cover a
        // command that would otherwise always ask, so only the user or an
        // admin may add one; a repository or profile may only remove.
        if let Some(value) = command_shell_parameters
            && let Some((entries, loosened)) = restrict_only_subset(
                &mut self.command_shell_parameters,
                value,
                "command_shell_parameters",
                trusted,
                rejected,
            )
        {
            outcome.record(
                scope,
                "command_shell_parameters",
                Some(
                    entries
                        .iter()
                        .map(|parameter| parameter.as_str().to_string())
                        .collect(),
                ),
                loosened,
            );
        }
        for provider in model_providers {
            let key = format!("model_provider.{}", provider.id);
            if trusted {
                for field in provider.present_fields() {
                    outcome.record(scope, format!("{key}.{field}"), None, false);
                }
                self.upsert_model_provider(provider);
            } else {
                rejected.push(RejectedConfigKey::new(key, forbidden));
            }
        }
        // Before the provider choice, so a scope that names both resolves the
        // key the way switching to that provider does: the provider's own
        // keychain key wins, and a built-in provider's environment-variable
        // default does not displace a keychain key (spec 73).
        if let Some(value) = scoped(
            model_api_key_env,
            "model_api_key_env",
            trusted,
            forbidden,
            rejected,
        ) {
            self.model_api_key_env = value;
            outcome.record(scope, "model_api_key_env", None, false);
        }
        if let Some(value) = scoped(
            model_provider,
            "model_provider",
            trusted,
            forbidden,
            rejected,
        ) {
            self.model_provider = value;
            outcome.record(scope, "model_provider", None, false);
            // Choosing a provider also sets these three from its defaults, so
            // the scope that chose it is what they now hold.
            let before = (
                self.model_name.clone(),
                self.model_base_url.clone(),
                self.model_api_key_env.clone(),
            );
            self.apply_model_provider_defaults();
            for (key, was, now) in [
                ("model_name", &before.0, &self.model_name),
                ("model_base_url", &before.1, &self.model_base_url),
                ("model_api_key_env", &before.2, &self.model_api_key_env),
            ] {
                if was != now {
                    outcome.record(scope, key, None, false);
                }
            }
        }
        if let Some(value) = scoped(model_name, "model_name", trusted, forbidden, rejected) {
            self.model_name = value;
            outcome.record(scope, "model_name", None, false);
        }
        if let Some(value) = scoped(
            model_base_url,
            "model_base_url",
            trusted,
            forbidden,
            rejected,
        ) {
            self.model_base_url = value;
            outcome.record(scope, "model_base_url", None, false);
        }
        if let Some(value) = scoped(
            model_reasoning_level,
            "model_reasoning_level",
            trusted,
            forbidden,
            rejected,
        ) {
            self.model_reasoning_level = value;
            outcome.record(scope, "model_reasoning_level", None, false);
        }
        // Spec 37 D8: which server a pull request is published through, and so
        // with whose token. A clone naming one would choose where the user's
        // work is sent, so it is refused in either direction.
        if let Some(value) = scoped(
            pull_request_mcp_server,
            "pull_request_mcp_server",
            trusted,
            forbidden,
            rejected,
        ) {
            outcome.record(
                scope,
                "pull_request_mcp_server",
                Some(vec![value.clone()]),
                false,
            );
            self.pull_request_mcp_server = Some(value);
        }

        // User-owned: an `Allow Always` decision is the user's, and lives in
        // user config keyed by repository. A repository copy is never honoured.
        if let Some(value) = scoped(
            command_allowlist,
            "command_allowlist",
            trusted,
            RepositoryKeyClass::UserOwned,
            rejected,
        ) {
            outcome.record(scope, "command_allowlist", Some(value.clone()), false);
            self.command_allowlist = value;
        }
        // The per-repository maps are not policy keys of this checkout: what
        // they contribute is attributed by the `Allow Always` fold and the
        // profile scope, so applying them records nothing.
        for (repository_id, entries) in command_allowlist_by_repository {
            let key = format!("command_allowlist.{repository_id}");
            if trusted {
                self.command_allowlist_by_repository
                    .insert(repository_id, entries);
            } else {
                rejected.push(RejectedConfigKey::new(key, RepositoryKeyClass::UserOwned));
            }
        }
        // Spec 51 §5.3: a host grant decides where the model may send a
        // request, so it is the user's decision alone. Unlike the command
        // allowlist it is `Forbidden` rather than `UserOwned`: the report must
        // say a repository tried to grant itself a host, not merely that the
        // key was somebody else's.
        if let Some(value) = scoped(
            web_domain_allowlist,
            "web_domain_allowlist",
            trusted,
            forbidden,
            rejected,
        ) {
            outcome.record(scope, "web_domain_allowlist", Some(value.clone()), false);
            self.web_domain_allowlist = value;
        }
        for (repository_id, entries) in web_domain_allowlist_by_repository {
            let key = format!("web_domain_allowlist.{repository_id}");
            if trusted {
                self.web_domain_allowlist_by_repository
                    .insert(repository_id, entries);
            } else {
                rejected.push(RejectedConfigKey::new(key, forbidden));
            }
        }
        // User-owned for the same reason: choosing a checkout's profile is the
        // user's decision, and a profile cannot select another profile.
        for (repository_id, profile) in permission_profile_by_repository {
            let key = format!("permission_profile.{repository_id}");
            if trusted {
                self.permission_profile_by_repository
                    .insert(repository_id, profile);
            } else {
                rejected.push(RejectedConfigKey::new(key, RepositoryKeyClass::UserOwned));
            }
        }

        // Restrict-only: either scope may add a restriction; a repository
        // cannot take one away.
        for (key, current, incoming) in [
            (
                "ignore_patterns",
                &mut self.ignore_patterns,
                ignore_patterns,
            ),
            (
                "restricted_patterns",
                &mut self.restricted_patterns,
                restricted_patterns,
            ),
            (
                "command_blocklist",
                &mut self.command_blocklist,
                command_blocklist,
            ),
        ] {
            if let Some(value) = incoming
                && let Some((entries, loosened)) = union_patterns(current, value, trusted)
            {
                outcome.record(scope, key, Some(entries), loosened);
            }
        }
        // `true` is the restrictive value of the approval flags, `false` that
        // of the profile capability keys and `mcp_enabled`.
        for (key, current, incoming, restrictive) in [
            (
                "require_approval_for_file_edits",
                &mut self.require_approval_for_file_edits,
                require_approval_for_file_edits,
                true,
            ),
            (
                "require_approval_for_risky_commands",
                &mut self.require_approval_for_risky_commands,
                require_approval_for_risky_commands,
                true,
            ),
            (
                "require_approval_for_all_commands",
                &mut self.require_approval_for_all_commands,
                require_approval_for_all_commands,
                true,
            ),
            // Profile capability keys: a repository may turn each down, never
            // up.
            (
                "allow_file_edits",
                &mut self.allow_file_edits,
                allow_file_edits,
                false,
            ),
        ] {
            if let Some(value) = incoming
                && let Some(loosened) =
                    restrict_only_flag(current, value, restrictive, key, trusted, rejected)
            {
                outcome.record(scope, key, None, loosened);
            }
        }
        if let Some(value) = command_access
            && let Some(loosened) = restrict_only_access(
                &mut self.command_access,
                value,
                "command_access",
                trusted,
                rejected,
            )
        {
            outcome.record(scope, "command_access", None, loosened);
        }
        for (key, current, incoming, restrictive) in [
            (
                "allow_browser_diagnostics",
                &mut self.allow_browser_diagnostics,
                allow_browser_diagnostics,
                false,
            ),
            (
                "session_command_approval",
                &mut self.session_command_approval,
                session_command_approval,
                false,
            ),
            (
                "allow_mutating_mcp_tools",
                &mut self.allow_mutating_mcp_tools,
                allow_mutating_mcp_tools,
                false,
            ),
            (
                "allow_git_commits",
                &mut self.allow_git_commits,
                allow_git_commits,
                false,
            ),
            (
                "allow_git_branches",
                &mut self.allow_git_branches,
                allow_git_branches,
                false,
            ),
            // Spec 37 D7: a cloned repository may refuse pushing and pull
            // requests, never enable them.
            (
                "allow_remote_writes",
                &mut self.allow_remote_writes,
                allow_remote_writes,
                false,
            ),
            // Spec 52 D11: a cloned repository may refuse to be served to
            // another tool, never grant that.
            (
                "allow_mcp_server",
                &mut self.allow_mcp_server,
                allow_mcp_server,
                false,
            ),
            ("mcp_enabled", &mut self.mcp_enabled, mcp_enabled, false),
            (
                "code_memory_enabled",
                &mut self.code_memory_enabled,
                code_memory_enabled,
                false,
            ),
            (
                "working_memory_enabled",
                &mut self.working_memory_enabled,
                working_memory_enabled,
                false,
            ),
            (
                "working_memory_all_projects_enabled",
                &mut self.working_memory_all_projects_enabled,
                working_memory_all_projects_enabled,
                false,
            ),
            // Spec 126 D11: a turn of Damaian's own goes to the model provider
            // and spends the user's money, so a repository may refuse it for
            // itself and may not turn it on.
            (
                "continue_after_played_command",
                &mut self.continue_after_played_command,
                continue_after_played_command,
                false,
            ),
        ] {
            if let Some(value) = incoming
                && let Some(loosened) =
                    restrict_only_flag(current, value, restrictive, key, trusted, rejected)
            {
                outcome.record(scope, key, None, loosened);
            }
        }
        if let Some(value) = mcp_server_allowlist
            && let Some((entries, loosened)) = intersect_allowlist(
                &mut self.mcp_server_allowlist,
                value,
                "mcp_server_allowlist",
                trusted,
                rejected,
            )
        {
            outcome.record(scope, "mcp_server_allowlist", Some(entries), loosened);
        }
        for server in mcp_servers {
            let fields = match scope {
                ConfigScope::User | ConfigScope::Admin => {
                    let existing = self.mcp_server_config(&server.id);
                    // A server that was off, or did not exist, being enabled
                    // or losing its approval gate is the direction a
                    // repository is refused.
                    let enabled_before = existing.is_some_and(|server| server.enabled);
                    let gated_before = existing.is_none_or(|server| server.require_approval);
                    let loosened = |field: &str| match field {
                        "enabled" => server.enabled == Some(true) && !enabled_before,
                        "require_approval" => {
                            server.require_approval == Some(false) && gated_before
                        }
                        _ => false,
                    };
                    let fields: Vec<_> = server
                        .present_fields()
                        .into_iter()
                        .map(|field| (field, loosened(field)))
                        .collect();
                    let id = server.id.clone();
                    self.upsert_mcp_server(server);
                    (id, fields)
                }
                ConfigScope::Repository => {
                    let id = server.id.clone();
                    let fields = self.upsert_mcp_server_from_repository(server, true, rejected);
                    (id, fields.into_iter().map(|field| (field, false)).collect())
                }
                // A server definition is not a profile key: it is where
                // `auth_token_env` lives, and an export must never carry one
                // (`context.md` §9). A profile may only disable or gate a
                // server the user already has.
                ConfigScope::Profile => {
                    let id = server.id.clone();
                    let fields = self.upsert_mcp_server_from_repository(server, false, rejected);
                    (id, fields.into_iter().map(|field| (field, false)).collect())
                }
            };
            let (id, fields) = fields;
            for (field, loosened) in fields {
                outcome.record(scope, format!("mcp_server.{id}.{field}"), None, loosened);
            }
        }
        // Spec 33 D2: the deferral ceiling spends context budget, so a clone
        // may lower it and never raise it.
        if let Some(value) = mcp_deferral_ceiling_tokens
            && let Some(loosened) = restrict_only_limit(
                &mut self.mcp_deferral_ceiling_tokens,
                value,
                "mcp_deferral_ceiling_tokens",
                trusted,
                rejected,
            )
        {
            outcome.record(scope, "mcp_deferral_ceiling_tokens", None, loosened);
        }
        // Spec 33 D6: timeouts control process and network behaviour, which a
        // repository or profile may not set in either direction.
        for (key, value) in [
            ("mcp_connect_timeout_ms", mcp_connect_timeout_ms),
            ("mcp_list_timeout_ms", mcp_list_timeout_ms),
            ("mcp_call_timeout_ms", mcp_call_timeout_ms),
        ] {
            if let Some(value) = scoped(value, key, trusted, forbidden, rejected) {
                match key {
                    "mcp_connect_timeout_ms" => self.mcp_connect_timeout_ms = value,
                    "mcp_list_timeout_ms" => self.mcp_list_timeout_ms = value,
                    "mcp_call_timeout_ms" => self.mcp_call_timeout_ms = value,
                    _ => unreachable!("the loop names exactly three timeout keys"),
                }
                outcome.record(scope, key, None, false);
            }
        }
        // Spec 33 §5.2: per-tool overrides are restrict-only, exactly like the
        // server flags they refine. A repository or profile may disable a
        // tool, gate it, or clear a pin; it may not enable, ungate, or pin.
        for tool in mcp_tools {
            let prefix = tool.key_prefix();
            match scope {
                ConfigScope::User | ConfigScope::Admin => {
                    let fields = tool.present_fields();
                    if !fields.is_empty() {
                        self.upsert_mcp_tool(tool);
                    }
                    for field in fields {
                        outcome.record(scope, format!("{prefix}.{field}"), None, false);
                    }
                }
                ConfigScope::Repository | ConfigScope::Profile => {
                    let (kept, refused) = tool.split_untrusted();
                    for (field, class) in refused {
                        rejected.push(RejectedConfigKey::new(format!("{prefix}.{field}"), class));
                    }
                    let fields = kept.present_fields();
                    if !fields.is_empty() {
                        self.upsert_mcp_tool(kept);
                    }
                    for field in fields {
                        outcome.record(scope, format!("{prefix}.{field}"), None, false);
                    }
                }
            }
        }
        // Spec 32 `context.md` §7.1. A repository may define a hook of its
        // own, which runs only once the user has reviewed it, but may not
        // touch one a user or admin defined in any field: disabling,
        // softening or retiming a user's hook is how a clone would switch off
        // the rule the hook enforces. A profile defines and changes nothing.
        for hook in hooks {
            let id = hook.id.clone();
            let fields = hook.present_fields();
            let refuse_all = |class: RepositoryKeyClass, rejected: &mut Vec<RejectedConfigKey>| {
                for field in &fields {
                    rejected.push(RejectedConfigKey::new(format!("hook.{id}.{field}"), class));
                }
            };
            let source = match scope {
                ConfigScope::User => HookSource::User,
                ConfigScope::Admin => HookSource::Admin,
                ConfigScope::Repository => {
                    if self.hook(&id).is_some() {
                        refuse_all(forbidden, rejected);
                        continue;
                    }
                    // Repository config is parsed line by line, so a hook it
                    // left half-defined is skipped here rather than failing
                    // the load the way an incomplete user hook does.
                    if hook.command.is_none() || hook.events.is_none() {
                        refuse_all(RepositoryKeyClass::Unparsable, rejected);
                        continue;
                    }
                    HookSource::Repository
                }
                ConfigScope::Profile => {
                    refuse_all(forbidden, rejected);
                    continue;
                }
            };
            // Only admin can overrule a hook another scope defined, and when
            // it loosens one the policy view says so.
            let loosened = |field: &str| {
                let Some(before) = self.hook(&id) else {
                    return false;
                };
                match field {
                    "enabled" => hook.enabled == Some(false) && before.enabled,
                    "mode" => {
                        hook.mode == Some(HookMode::Optional) && before.mode == HookMode::Mandatory
                    }
                    "timeout_ms" => hook.timeout_ms.is_some_and(|after| {
                        before
                            .events
                            .iter()
                            .any(|event| after > before.deadline_ms(*event))
                    }),
                    _ => false,
                }
            };
            let recorded: Vec<_> = fields
                .iter()
                .map(|field| (*field, loosened(field)))
                .collect();
            self.upsert_hook(hook, source);
            for (field, loosened) in recorded {
                outcome.record(scope, format!("hook.{id}.{field}"), None, loosened);
            }
        }
        // User-owned, like the other per-repository decisions: a repository
        // cannot approve its own hook, and a profile cannot either.
        for (repository_id, reviews) in hook_reviews_by_repository {
            for (hook_id, review) in reviews {
                if trusted {
                    self.hook_reviews_by_repository
                        .entry(repository_id.clone())
                        .or_default()
                        .insert(hook_id, review);
                } else {
                    rejected.push(RejectedConfigKey::new(
                        format!("hook_review.{repository_id}.{hook_id}"),
                        RepositoryKeyClass::UserOwned,
                    ));
                }
            }
        }

        // Spec 118 §5.3: every review and enable key is the user's decision.
        // A repository may not approve its own skill, enable a user skill, or
        // turn one back on; only `skills_enabled=false` narrows anything.
        for (repository_id, reviews) in skill_reviews_by_repository {
            for (name, review) in reviews {
                if trusted {
                    self.skill_reviews_by_repository
                        .entry(repository_id.clone())
                        .or_default()
                        .insert(name, review);
                } else {
                    rejected.push(RejectedConfigKey::new(
                        format!("skill_review.{repository_id}.{name}"),
                        RepositoryKeyClass::UserOwned,
                    ));
                }
            }
        }
        for (name, enablement) in skill_enabled_user {
            if trusted {
                self.skill_enabled.user.insert(name, enablement);
            } else {
                rejected.push(RejectedConfigKey::new(
                    format!("skill_enabled.user.{name}"),
                    RepositoryKeyClass::UserOwned,
                ));
            }
        }
        for (repository_id, names) in skill_enabled_by_repository {
            for name in names {
                if trusted {
                    self.skill_enabled
                        .by_repository
                        .entry(repository_id.clone())
                        .or_default()
                        .insert(name);
                } else {
                    rejected.push(RejectedConfigKey::new(
                        format!("skill_enabled.{repository_id}.{name}"),
                        RepositoryKeyClass::UserOwned,
                    ));
                }
            }
        }
        // Restrict-only and reported even when it is a no-op: the acceptance
        // case is that a repository setting `skills_enabled=true` is refused
        // and reported, not silently accepted because the default is already
        // true.
        if let Some(value) = skills_enabled {
            if trusted {
                let loosened = value && !self.skills_enabled;
                self.skills_enabled = value;
                outcome.record(scope, "skills_enabled", None, loosened);
            } else if value {
                rejected.push(RejectedConfigKey::new(
                    "skills_enabled",
                    RepositoryKeyClass::RestrictOnly,
                ));
            } else {
                self.skills_enabled = false;
                outcome.record(scope, "skills_enabled", None, false);
            }
        }

        // Spec 109 D9: the user's checks for one repository's completion floor.
        // A trusted scope sets the list. Repository config only narrows it: it
        // keeps the user's entries it also names, and an entry the user does
        // not have is refused, since a clone that could add a check would make
        // Damaian run a command of its choosing at every task's end. A profile
        // carries no per-repository decision, like `permission_profile.<id>`.
        for (repository_id, checks) in project_checks_by_repository {
            let key = format!("project_checks.{repository_id}");
            match scope {
                ConfigScope::User | ConfigScope::Admin => {
                    self.project_checks_by_repository
                        .insert(repository_id, checks);
                    continue;
                }
                ConfigScope::Profile => {
                    rejected.push(RejectedConfigKey::new(key, RepositoryKeyClass::UserOwned));
                    continue;
                }
                ConfigScope::Repository => {}
            }
            let current = self
                .project_checks_by_repository
                .get(&repository_id)
                .cloned()
                .unwrap_or_default();
            if checks.iter().any(|check| !current.contains(check)) {
                rejected.push(RejectedConfigKey::new(
                    key.clone(),
                    RepositoryKeyClass::RestrictOnly,
                ));
            }
            let kept: Vec<ProjectCheck> = current
                .into_iter()
                .filter(|check| checks.contains(check))
                .collect();
            if let Some(entries) = self.project_checks_by_repository.get_mut(&repository_id) {
                if *entries != kept {
                    outcome.record(
                        scope,
                        key,
                        Some(kept.iter().map(ProjectCheck::to_entry).collect()),
                        false,
                    );
                }
                *entries = kept;
            }
        }

        // Restrict-only, unlike the three `agent_*` round bounds in the "Free"
        // block below. Lowering a ceiling is a nuisance; raising one the user
        // set low spends the user's money, which is a capability rather than a
        // preference. `context.md` §3.8.
        if let Some(value) = agent_max_task_tokens
            && let Some(loosened) = restrict_only_ceiling(
                &mut self.agent_max_task_tokens,
                value,
                "agent_max_task_tokens",
                trusted,
                rejected,
            )
        {
            outcome.record(scope, "agent_max_task_tokens", None, loosened);
        }

        // Restrict-only, lower wins, for the same reason as the token ceiling:
        // a repository may shrink the read allowance, never widen it, because
        // raising it spends the user's money on the repository's say-so (spec
        // 59 §5.4). A `u32` apply block because the read caps' loop below is
        // `usize`-typed.
        if let Some(value) = agent_max_exploration_rounds
            && let Some(loosened) = restrict_only_u32(
                &mut self.agent_max_exploration_rounds,
                value,
                "agent_max_exploration_rounds",
                trusted,
                rejected,
            )
        {
            outcome.record(scope, "agent_max_exploration_rounds", None, loosened);
        }

        // Spec 103 R17: the pre-plan exploration budget is a capability for the
        // same reason. A repository may shorten a worker's discovery pass, never
        // lengthen it.
        if let Some(value) = worker_preplan_exploration_rounds
            && let Some(loosened) = restrict_only_u32(
                &mut self.worker_preplan_exploration_rounds,
                value,
                "worker_preplan_exploration_rounds",
                trusted,
                rejected,
            )
        {
            outcome.record(scope, "worker_preplan_exploration_rounds", None, loosened);
        }

        // Spec 103 Task 1: every worker-task budget proposal and ceiling is a
        // capability, not a preference. Raising one spends more of the user's
        // money on the repository's or profile's say-so, so an untrusted scope
        // may only lower it. A value equal to the current one is refused as an
        // untrusted no-op, like every other restrict-only limit here.
        for (key, current, incoming) in [
            (
                "worker_task_budget_action_rounds",
                &mut self.worker_task_budget_action_rounds,
                worker_task_budget_action_rounds,
            ),
            (
                "worker_task_budget_exploration_rounds",
                &mut self.worker_task_budget_exploration_rounds,
                worker_task_budget_exploration_rounds,
            ),
            (
                "worker_task_budget_max_action_rounds",
                &mut self.worker_task_budget_max_action_rounds,
                worker_task_budget_max_action_rounds,
            ),
            (
                "worker_task_budget_max_exploration_rounds",
                &mut self.worker_task_budget_max_exploration_rounds,
                worker_task_budget_max_exploration_rounds,
            ),
        ] {
            if let Some(value) = incoming
                && let Some(loosened) = restrict_only_u32(current, value, key, trusted, rejected)
            {
                outcome.record(scope, key, None, loosened);
            }
        }
        for (key, current, incoming) in [
            (
                "worker_task_budget_input_tokens",
                &mut self.worker_task_budget_input_tokens,
                worker_task_budget_input_tokens,
            ),
            (
                "worker_task_budget_output_tokens",
                &mut self.worker_task_budget_output_tokens,
                worker_task_budget_output_tokens,
            ),
            (
                "worker_task_budget_max_input_tokens",
                &mut self.worker_task_budget_max_input_tokens,
                worker_task_budget_max_input_tokens,
            ),
            (
                "worker_task_budget_max_output_tokens",
                &mut self.worker_task_budget_max_output_tokens,
                worker_task_budget_max_output_tokens,
            ),
        ] {
            if let Some(value) = incoming
                && let Some(loosened) = restrict_only_u64(current, value, key, trusted, rejected)
            {
                outcome.record(scope, key, None, loosened);
            }
        }

        // Spec 51 D12: a repository may lower how many pages leave the machine
        // in one turn, never raise it.
        if let Some(value) = web_fetch_max_per_turn
            && let Some(loosened) = restrict_only_u32(
                &mut self.web_fetch_max_per_turn,
                value,
                "web_fetch_max_per_turn",
                trusted,
                rejected,
            )
        {
            outcome.record(scope, "web_fetch_max_per_turn", None, loosened);
        }

        // Restrict-only like the token ceiling: a repository may shrink the
        // window, never widen what one request carries.
        //
        // The four read caps are restrict-only for the same reason: a lower
        // cap is a restriction and always allowed, a higher one widens what a
        // repository can pull into the user's context. Spec 47 §5.5.
        //
        // And the command deadline: shortening it is a restriction a
        // repository may apply; lengthening one the user chose would let a
        // clone run its commands past the user's bound. Spec 47 requirement 5.
        for (key, current, incoming) in [
            (
                "agent_max_turn_messages",
                &mut self.agent_max_turn_messages,
                agent_max_turn_messages,
            ),
            (
                "agent_max_turn_notes_chars",
                &mut self.agent_max_turn_notes_chars,
                agent_max_turn_notes_chars,
            ),
            ("max_read_lines", &mut self.max_read_lines, max_read_lines),
            (
                "max_list_entries",
                &mut self.max_list_entries,
                max_list_entries,
            ),
            (
                "max_search_matches",
                &mut self.max_search_matches,
                max_search_matches,
            ),
            (
                "max_match_line_chars",
                &mut self.max_match_line_chars,
                max_match_line_chars,
            ),
            (
                "repository_map_max_tokens",
                &mut self.repository_map_max_tokens,
                repository_map_max_tokens,
            ),
            (
                "symbol_context_max_tokens",
                &mut self.symbol_context_max_tokens,
                symbol_context_max_tokens,
            ),
            (
                "command_timeout_secs",
                &mut self.command_timeout_secs,
                command_timeout_secs,
            ),
        ] {
            if let Some(value) = incoming
                && let Some(loosened) = restrict_only_limit(current, value, key, trusted, rejected)
            {
                outcome.record(scope, key, None, loosened);
            }
        }
        // Spec 30 §5.3: the recall cap is a numeric limit like the read caps
        // above, but `u32`-typed, so it uses the u32 helper.
        if let Some(value) = memory_max_entries
            && let Some(loosened) = restrict_only_u32(
                &mut self.memory_max_entries,
                value,
                "memory_max_entries",
                trusted,
                rejected,
            )
        {
            outcome.record(scope, "memory_max_entries", None, loosened);
        }

        // Spec 55 §5.5: the off switch decides whether a clone can spend the
        // user's money on a summarisation call, and neither direction is a
        // restriction, so repository and profile config may not set it.
        if let Some(value) = scoped(
            conversation_auto_compact,
            "conversation_auto_compact",
            trusted,
            forbidden,
            rejected,
        ) {
            self.conversation_auto_compact = value;
            outcome.record(scope, "conversation_auto_compact", None, false);
        }
        if let Some(value) = scoped(
            pause_for_context_review,
            "pause_for_context_review",
            trusted,
            forbidden,
            rejected,
        ) {
            self.pause_for_context_review = value;
            outcome.record(scope, "pause_for_context_review", None, false);
        }
        // Spec 28 §5.6: cross-project recall waits for an explicit user
        // action with its own explanation, so no untrusted scope may enable it.
        if let Some(value) = scoped(
            memory_user_scope_enabled,
            "memory_user_scope_enabled",
            trusted,
            forbidden,
            rejected,
        ) {
            self.memory_user_scope_enabled = value;
            outcome.record(scope, "memory_user_scope_enabled", None, false);
        }
        // Spec 30 §5.6: a repository must not extend how long its own derived
        // statements are kept, and shortening retention is not a direction the
        // key is worth a second classification rule for.
        if let Some(value) = scoped(
            memory_retention_days,
            "memory_retention_days",
            trusted,
            forbidden,
            rejected,
        ) {
            self.memory_retention_days = value;
            outcome.record(scope, "memory_retention_days", None, false);
        }
        if let Some(value) = conversation_window_share {
            // Spec 55 §5.1: a repository may lower the window, but not below
            // the floor. Below it every turn exceeds the threshold, so the
            // "restriction" becomes a paid summary call on every turn — spend
            // decided by the repository's author and billed to the user.
            if !trusted && value < crate::compaction::MIN_UNTRUSTED_WINDOW_SHARE_BPS {
                rejected.push(RejectedConfigKey::new(
                    "conversation_window_share",
                    RepositoryKeyClass::RestrictOnly,
                ));
            } else if let Some(loosened) = restrict_only_share(
                &mut self.conversation_window_share,
                value,
                "conversation_window_share",
                trusted,
                rejected,
            ) {
                outcome.record(scope, "conversation_window_share", None, loosened);
            }
        }

        // Spec 26 §5.2: each category share is restrict-only and lower-wins —
        // a share steers model traffic toward or away from a repository's own
        // content, so a clone may lower one but never raise it. The margin is
        // the opposite direction: reserving more of an observed window is the
        // restriction, so a repository may raise it and never lower it. A
        // refused value is never clipped into force; it is reported by key.
        for (key, category, incoming) in [
            (
                "context_budget.instructions",
                ContextCategory::Instructions,
                context_budget_instructions,
            ),
            (
                "context_budget.hook_context",
                ContextCategory::HookContext,
                context_budget_hook_context,
            ),
            (
                "context_budget.pinned",
                ContextCategory::Pinned,
                context_budget_pinned,
            ),
            (
                "context_budget.plan_state",
                ContextCategory::PlanState,
                context_budget_plan_state,
            ),
            (
                "context_budget.repository_map",
                ContextCategory::RepositoryMap,
                context_budget_repository_map,
            ),
            (
                "context_budget.symbols",
                ContextCategory::Symbols,
                context_budget_symbols,
            ),
            (
                "context_budget.search_results",
                ContextCategory::SearchResults,
                context_budget_search_results,
            ),
            (
                "context_budget.file_ranges",
                ContextCategory::FileRanges,
                context_budget_file_ranges,
            ),
            (
                "context_budget.findings",
                ContextCategory::Findings,
                context_budget_findings,
            ),
            (
                "context_budget.conversation_summary",
                ContextCategory::ConversationSummary,
                context_budget_conversation_summary,
            ),
            (
                "context_budget.external_reference",
                ContextCategory::ExternalReference,
                context_budget_external_reference,
            ),
            (
                "context_budget.memory",
                ContextCategory::Memory,
                context_budget_memory,
            ),
        ] {
            if let Some(value) = incoming
                && let Some(current) = self.context_budget.share_mut(category)
                && let Some(loosened) = restrict_only_share(current, value, key, trusted, rejected)
            {
                outcome.record(scope, key, None, loosened);
            }
        }
        if let Some(value) = context_budget_safety_margin
            && let Some(loosened) = restrict_only_minimum(
                &mut self.context_budget.safety_margin_bps,
                value,
                "context_budget.safety_margin",
                trusted,
                rejected,
            )
        {
            outcome.record(scope, "context_budget.safety_margin", None, loosened);
        }
        // The user's own profile may lower the retention window, which is
        // what Offline private is for (`context.md` §3).
        if let Some(value) = checkpoint_retention_days {
            let held = match scope {
                ConfigScope::User | ConfigScope::Repository | ConfigScope::Admin => {
                    match scoped(
                        Some(value),
                        "checkpoint_retention_days",
                        trusted,
                        forbidden,
                        rejected,
                    ) {
                        Some(value) => {
                            self.checkpoint_retention_days = value;
                            true
                        }
                        None => false,
                    }
                }
                ConfigScope::Profile => lower_wins(&mut self.checkpoint_retention_days, value),
            };
            if held {
                outcome.record(scope, "checkpoint_retention_days", None, false);
            }
        }
        if let Some(value) = scoped(
            checkpoint_max_total_bytes,
            "checkpoint_max_total_bytes",
            trusted,
            forbidden,
            rejected,
        ) {
            self.checkpoint_max_total_bytes = value;
            outcome.record(scope, "checkpoint_max_total_bytes", None, false);
        }
        if let Some(value) = scoped(
            checkpoint_census_max_paths,
            "checkpoint_census_max_paths",
            trusted,
            forbidden,
            rejected,
        ) {
            self.checkpoint_census_max_paths = value;
            outcome.record(scope, "checkpoint_census_max_paths", None, false);
        }
        if let Some(value) = scoped(
            semantic_search_max_chunks,
            "semantic_search_max_chunks",
            trusted,
            forbidden,
            rejected,
        ) {
            self.semantic_search_max_chunks = value;
            outcome.record(scope, "semantic_search_max_chunks", None, false);
        }

        // Free: preferences and budgets, with no capability behind them. A
        // profile narrows capability and does not reconfigure Damaian, so it
        // sets none of these (`context.md` §4).
        if let Some(value) = preference(max_file_bytes, "max_file_bytes", scope, rejected) {
            self.max_file_bytes = value;
            outcome.record(scope, "max_file_bytes", None, false);
        }
        if let Some(value) = preference(git_branch_prefix, "git_branch_prefix", scope, rejected) {
            self.git_branch_prefix = value;
            outcome.record(scope, "git_branch_prefix", None, false);
        }
        if let Some(value) = preference(
            max_command_output_bytes,
            "max_command_output_bytes",
            scope,
            rejected,
        ) {
            self.max_command_output_bytes = value;
            outcome.record(scope, "max_command_output_bytes", None, false);
        }
        // The one preference a profile sets, and only lower: Offline private
        // keeps less history (`context.md` §3).
        if let Some(value) = audit_retention_days {
            let held = match scope {
                ConfigScope::User | ConfigScope::Repository | ConfigScope::Admin => {
                    self.audit_retention_days = value;
                    true
                }
                ConfigScope::Profile => lower_wins(&mut self.audit_retention_days, value),
            };
            if held {
                outcome.record(scope, "audit_retention_days", None, false);
            }
        }
        if let Some(value) = preference(
            enable_semantic_search,
            "enable_semantic_search",
            scope,
            rejected,
        ) {
            self.enable_semantic_search = value;
            outcome.record(scope, "enable_semantic_search", None, false);
        }
        if let Some(value) = preference(
            agent_max_tool_rounds,
            "agent_max_tool_rounds",
            scope,
            rejected,
        ) {
            self.agent_max_tool_rounds = value;
            outcome.record(scope, "agent_max_tool_rounds", None, false);
        }
        if let Some(value) = preference(
            agent_web_debug_max_tool_rounds,
            "agent_web_debug_max_tool_rounds",
            scope,
            rejected,
        ) {
            self.agent_web_debug_max_tool_rounds = value;
            outcome.record(scope, "agent_web_debug_max_tool_rounds", None, false);
        }
        if let Some(value) = preference(
            agent_tool_retry_limit,
            "agent_tool_retry_limit",
            scope,
            rejected,
        ) {
            self.agent_tool_retry_limit = value;
            outcome.record(scope, "agent_tool_retry_limit", None, false);
        }
        // Parsing already refused anything over the ceiling, at every scope.
        if let Some(value) = preference(
            agent_max_questions_per_turn,
            "agent_max_questions_per_turn",
            scope,
            rejected,
        ) {
            self.agent_max_questions_per_turn = value;
            outcome.record(scope, "agent_max_questions_per_turn", None, false);
        }
        if let Some(value) = preference(project_roots_added, "project_roots_added", scope, rejected)
        {
            self.project_roots_added = value;
            outcome.record(scope, "project_roots_added", None, false);
        }
        if let Some(value) = preference(
            project_roots_removed,
            "project_roots_removed",
            scope,
            rejected,
        ) {
            self.project_roots_removed = value;
            outcome.record(scope, "project_roots_removed", None, false);
        }

        outcome.rejected = refused;
        outcome
    }

    /// Whether the active model provider is configured to use native
    /// `tools`/`tool_calls` instead of the `DAMAIAN_COMMAND_V1` text
    /// envelope. Defaults to true for every provider; an explicit
    /// `supports_native_tools=false` opts out.
    pub fn supports_native_tools(&self) -> bool {
        self.model_provider_config(&self.model_provider)
            .cloned()
            .or_else(|| builtin_model_provider_config(&self.model_provider))
            .map(|provider| provider.supports_native_tools)
            .unwrap_or(false)
    }

    /// Whether the active model provider requires an explicit prompt-cache
    /// breakpoint marker rather than caching automatically. Defaults to
    /// false for any provider that hasn't explicitly opted in — dormant
    /// today because no built-in or configured provider sets it. Spec 49
    /// §5.5.
    pub fn supports_explicit_cache_breakpoints(&self) -> bool {
        self.model_provider_config(&self.model_provider)
            .cloned()
            .or_else(|| builtin_model_provider_config(&self.model_provider))
            .map(|provider| provider.supports_explicit_cache_breakpoints)
            .unwrap_or(false)
    }

    /// Whether an image may be attached for `provider` and `model`, spec 54
    /// §5.2's combination rule. The one place it is decided: the shell, before
    /// an image is attached, and the turn, when it builds the request, both
    /// ask here.
    ///
    /// The profile is the one stored for the base URL the request would go
    /// to: the active `model_base_url` for the active provider, the provider's
    /// own `base_url` otherwise. A profile taken against another server says
    /// nothing about this one.
    pub fn image_input(&self, provider: &str, model: &str) -> ImageInputPermission {
        let provider_config = self
            .model_provider_config(provider)
            .cloned()
            .or_else(|| builtin_model_provider_config(provider));
        let profile = self.capability_profile(provider, model);
        let label = provider_config
            .as_ref()
            .map(|config| config.label.as_str())
            .filter(|label| !label.trim().is_empty())
            .unwrap_or(provider);
        image_input_permission(
            provider,
            label,
            model,
            profile,
            provider_config
                .as_ref()
                .and_then(|config| config.supports_image_input),
            provider_config
                .as_ref()
                .and_then(|config| config.image_token_rule),
        )
    }

    /// The base URL a request for `provider` would go to: the active
    /// `model_base_url` for the active provider, the provider's own `base_url`
    /// otherwise.
    fn provider_base_url(&self, provider: &str) -> String {
        if provider == self.model_provider {
            self.model_base_url.clone()
        } else {
            self.model_provider_config(provider)
                .cloned()
                .or_else(|| builtin_model_provider_config(provider))
                .map(|config| config.base_url)
                .unwrap_or_default()
        }
    }

    /// The stored capability profile for `provider` and `model` at the base URL
    /// the request would go to. Every consumer resolves the profile through
    /// here, so the active-provider base URL rule has one definition.
    pub fn capability_profile(
        &self,
        provider: &str,
        model: &str,
    ) -> Option<&ModelCapabilityProfile> {
        let base_url = self.provider_base_url(provider);
        self.provider_capabilities
            .profile(provider, model, &base_url)
    }

    fn active_profile_for_unsupported(&self, capability: Capability) -> bool {
        self.capability_profile(&self.model_provider, &self.model_name)
            .is_some_and(|profile| {
                matches!(
                    profile.results.get(&capability),
                    Some(Observation::Unsupported { .. })
                )
            })
    }

    /// The warning for the active provider and model when the stored profile
    /// records native tool calling unsupported (spec 117 O1).
    ///
    /// Warning only: [`Self::supports_native_tools`] does not read the profile,
    /// and nothing in chat takes a tool decision from this. `None` without a
    /// profile, and for `Observed`, `Inconclusive` or `NotTested`.
    pub fn native_tools_warning(&self) -> Option<String> {
        let profile = self.capability_profile(&self.model_provider, &self.model_name)?;
        let Observation::Unsupported { reason } =
            profile.results.get(&Capability::NativeToolCall)?
        else {
            return None;
        };
        let date = profile.probed_at.get(..10).unwrap_or(&profile.probed_at);
        Some(format!(
            "This model can't make native tool calls. Damaian works poorly without them. \
             The provider test on {date} reported: {reason}"
        ))
    }

    /// The reasoning level a request should carry: `None` when the stored
    /// profile for the active provider and model records reasoning effort
    /// unsupported, otherwise today's configured level. Called by the two
    /// request builders that copy `model_reasoning_level`.
    pub fn request_reasoning_level(&self) -> Option<String> {
        if self.active_profile_for_unsupported(Capability::ReasoningEffort) {
            None
        } else {
            Some(self.model_reasoning_level.clone())
        }
    }

    /// The reasoning levels a composer may offer for the active provider: the
    /// provider's table beside `default`, or only `default` when the stored
    /// profile records reasoning effort unsupported (spec 117 §5.3).
    pub fn offered_reasoning_levels(&self) -> Vec<&'static str> {
        if self.active_profile_for_unsupported(Capability::ReasoningEffort) {
            vec!["default"]
        } else {
            std::iter::once("default")
                .chain(
                    supported_reasoning_levels(&self.model_provider)
                        .iter()
                        .copied(),
                )
                .collect()
        }
    }

    /// The conclusive stored usage-reporting observation for `provider` and
    /// `model`: `Some(true)` when observed, `Some(false)` when unsupported, and
    /// `None` when no profile exists or the step was inconclusive or not
    /// tested. Used to seed an adapter at construction; nothing writes back.
    pub fn stored_usage_reporting(&self, provider: &str, model: &str) -> Option<bool> {
        match self
            .capability_profile(provider, model)?
            .results
            .get(&Capability::UsageReporting)?
        {
            Observation::Observed => Some(true),
            Observation::Unsupported { .. } => Some(false),
            Observation::Inconclusive { .. } | Observation::NotTested => None,
        }
    }

    /// The product's OpenAI-compatible adapter for the active provider, model
    /// and base URL, seeded from the stored capability profile where one
    /// exists. Every construction path calls this, so the profile reaches the
    /// adapter that really serves the request (including a fallback or a
    /// per-chat model choice, which switch the active configuration first).
    pub fn openai_compatible_adapter<T: ModelTransport>(
        &self,
        transport: T,
    ) -> OpenAICompatibleAdapter<T> {
        OpenAICompatibleAdapter::with_provider(&self.model_provider, &self.model_name, transport)
            .with_capability_profile(self)
            .with_image_source(ImageStore::new(&self.data_dir))
    }

    /// How the active provider counts an image's tokens (spec 54 §5.6).
    pub fn image_token_rule(&self) -> ImageTokenRule {
        self.model_provider_config(&self.model_provider)
            .cloned()
            .or_else(|| builtin_model_provider_config(&self.model_provider))
            .and_then(|provider| provider.image_token_rule)
            .unwrap_or_default()
    }

    /// Whether the active model endpoint is a loopback address. Local
    /// runtimes such as Ollama serve without credentials, so callers
    /// resolving the API key may treat a missing key as empty rather than a
    /// configuration error. Remote endpoints keep failing loudly.
    pub fn model_endpoint_is_loopback(&self) -> bool {
        crate::web_diagnostics::is_loopback_url(&self.model_base_url)
    }

    /// The effective pre-plan exploration allowance for a worker (spec 103
    /// R17).
    ///
    /// The configured proposal is bounded by the worker task-exploration
    /// ceiling and the absolute product ceiling, so lowering either bound
    /// always lowers the pre-plan phase. It is never a separate store: no plan
    /// exists yet to approve one, and the budget exists only to make the
    /// pre-plan phase finite and to require a plan at its end.
    pub fn preplan_exploration_rounds(&self) -> u32 {
        self.worker_preplan_exploration_rounds
            .min(self.worker_task_budget_max_exploration_rounds)
            .min(crate::task_budget::ABSOLUTE_TASK_EXPLORATION_ROUND_CEILING)
    }

    /// The effective worker-task budget policy (spec 103 Task 1).
    ///
    /// The ceiling is the configured maximum for each dimension. The default is
    /// the configured proposal clamped to that ceiling, so a lower ceiling —
    /// whether the user chose it or a repository/profile lowered it — is what a
    /// plan review actually offers. This is the same overlay merge every other
    /// key uses; there is no second resolver.
    pub fn task_budget_policy(&self) -> TaskBudgetPolicy {
        let ceiling = TaskExecutionBudget {
            action_rounds: self.worker_task_budget_max_action_rounds,
            exploration_rounds: self.worker_task_budget_max_exploration_rounds,
            input_tokens: self.worker_task_budget_max_input_tokens,
            output_tokens: self.worker_task_budget_max_output_tokens,
        };
        let proposed = TaskExecutionBudget {
            action_rounds: self.worker_task_budget_action_rounds,
            exploration_rounds: self.worker_task_budget_exploration_rounds,
            input_tokens: self.worker_task_budget_input_tokens,
            output_tokens: self.worker_task_budget_output_tokens,
        };
        TaskBudgetPolicy {
            default: proposed.clamped_to(&ceiling),
            ceiling,
        }
    }

    /// Validates an explicitly proposed task budget against this configuration.
    ///
    /// Two rules apply, and each has its own failure so the caller can show why
    /// a review was refused:
    ///
    /// - every dimension is non-zero and inside the absolute product ceiling;
    /// - no dimension exceeds [`Self::task_budget_policy`]'s effective ceiling.
    ///
    /// Per-segment limits are upper bounds on a checkpoint, not minimum totals:
    /// a user or repository may approve a total below one segment, and the
    /// segment logic caps a segment by the remaining total instead.
    pub fn validate_task_budget(&self, budget: &TaskExecutionBudget) -> Result<()> {
        let policy = self.task_budget_policy();
        budget.validate_against(&policy.ceiling)
    }

    /// The explicit `max_tokens` to send for the active provider and model.
    /// `None` leaves the field off the request entirely.
    ///
    /// Resolved most specific first:
    /// 1. a user-configured `model_provider.<id>.max_output_tokens`,
    /// 2. the built-in ceiling for this exact model,
    /// 3. the built-in provider-wide fallback for unrecognized models.
    ///
    /// Step 3 matters because an overlay routinely creates a partial entry for
    /// a built-in provider — setting only `label` and `supports_native_tools`,
    /// say — and such an entry must not silently drop the ceiling and
    /// reinstate the 4096-token truncation this field exists to prevent.
    /// Whether to ask the active provider for token usage. Defaults to true:
    /// the field is standard for OpenAI-compatible APIs, and the adapter's
    /// one-shot probe handles a provider that rejects it without the user
    /// having to know. Spec 19 §5.2.
    pub fn provider_reports_usage(&self) -> bool {
        self.model_provider_config(&self.model_provider)
            .map(|provider| provider.provider_reports_usage)
            .or_else(|| {
                builtin_model_provider_config(&self.model_provider)
                    .map(|provider| provider.provider_reports_usage)
            })
            .unwrap_or(true)
    }

    /// Cost from the user's own configured rates, or `None` when they have set
    /// none.
    ///
    /// Deliberately not a built-in price table (spec 19 §4): prices change,
    /// and nothing in this repository can keep one current, so a stale table
    /// would report confident wrong numbers. A figure from here is labelled
    /// estimated and attributed to the user's rates — never to the provider,
    /// whose own figure lives in `reported_cost`.
    ///
    /// Both rates must be set. One alone would produce a number that silently
    /// omits half the bill, which is worse than showing nothing.
    ///
    /// Where the provider reported cached input tokens and the user has
    /// configured a cached rate, the input tokens are split across the two
    /// rates. Where they have not, the figure is computed at the full input
    /// rate and comes back labelled an upper bound — see [`CostEstimate`].
    /// Spec 49 §5.3.
    pub fn estimated_cost(&self, usage: &TokenUsage) -> Option<CostEstimate> {
        let provider = self.model_provider_config(&self.model_provider)?;
        let input_rate = provider.price_per_million_input_tokens?;
        let output_rate = provider.price_per_million_output_tokens?;
        let output_cost = (usage.output_tokens as f64 / 1_000_000.0) * output_rate;

        // `None` is "the provider did not say", and a provider that said
        // nothing is not owed a discount. `Some(0)` is a measurement — it said
        // none hit — so the full rate is exactly right and calling it a bound
        // would understate what we know.
        let cached = usage.cached_input_tokens.filter(|cached| *cached > 0);
        let Some(cached) = cached else {
            return Some(CostEstimate::exact(
                (usage.input_tokens as f64 / 1_000_000.0) * input_rate + output_cost,
            ));
        };

        match provider.price_per_million_cached_input_tokens {
            Some(cached_rate) => {
                // `extract_usage` guarantees the subset invariant, so this
                // cannot underflow.
                let uncached = usage.input_tokens.saturating_sub(cached);
                Some(CostEstimate::exact(
                    (uncached as f64 / 1_000_000.0) * input_rate
                        + (cached as f64 / 1_000_000.0) * cached_rate
                        + output_cost,
                ))
            }
            // The user has not said what a cached token costs, so the only
            // honest figure is the one that assumes no discount — which can
            // only be too high, never too low. #19 shows nothing for a figure
            // that could be too low; this one is safe to show and label.
            None => Some(CostEstimate::upper_bound(
                (usage.input_tokens as f64 / 1_000_000.0) * input_rate + output_cost,
            )),
        }
    }

    pub fn max_output_tokens(&self) -> Option<u32> {
        self.model_provider_config(&self.model_provider)
            .and_then(|provider| provider.max_output_tokens)
            .or_else(|| builtin_token_defaults(&self.model_provider, &self.model_name).0)
    }

    /// How many tokens of repository context to pack into a request, resolved
    /// with the same precedence as [`Self::max_output_tokens`] and falling back
    /// to [`DEFAULT_CONTEXT_TOKEN_BUDGET`]. Always returns a usable number —
    /// unlike the output ceiling, there is no "omit it" option, since some
    /// budget has to be chosen before context can be assembled.
    ///
    /// Clamped to [`Self::context_window`] when one is known: more than the
    /// model accepts cannot be sent (spec 79).
    pub fn context_token_budget(&self) -> usize {
        let budget = self
            .model_provider_config(&self.model_provider)
            .and_then(|provider| provider.context_token_budget)
            .unwrap_or_else(|| builtin_token_defaults(&self.model_provider, &self.model_name).1)
            as usize;
        self.context_window()
            .map_or(budget, |window| budget.min(window))
    }

    /// The model's context window, when known: the provider's
    /// `context_window`, then the built-in per-model value (spec 79). Shown
    /// beside the packing budget; it is never packed to.
    pub fn context_window(&self) -> Option<usize> {
        self.model_provider_config(&self.model_provider)
            .and_then(|provider| provider.context_window)
            .or_else(|| builtin_context_window(&self.model_provider, &self.model_name))
            .map(|window| window as usize)
    }

    /// The category shares must fit the window: an oversubscribed set is a
    /// config error naming the key family, never a silent scale-down
    /// (spec 26 §5.2).
    pub fn validate_context_budget(&self) -> Result<()> {
        self.context_budget.validate()
    }

    pub fn apply_model_provider_defaults(&mut self) {
        if let Some(provider) = self
            .model_provider_config(&self.model_provider)
            .cloned()
            .or_else(|| builtin_model_provider_config(&self.model_provider))
        {
            self.model_base_url = provider.base_url;
            // A custom entry with no key reference keeps the global one rather
            // than resolving to an empty variable name.
            if !provider.api_key_env.trim().is_empty()
                && (provider.api_key_env.starts_with("keychain:")
                    || !is_builtin_model_provider(&provider.id)
                    || !is_keychain_reference(&self.model_api_key_env))
            {
                self.model_api_key_env = provider.api_key_env;
            }
            if let Some(model) = provider.models.first() {
                self.model_name = model.clone();
            }
        }
    }

    pub fn model_provider_config(&self, id: &str) -> Option<&ModelProviderConfig> {
        self.model_providers
            .iter()
            .find(|provider| provider.id == id)
    }

    /// The provider a refused turn may be offered to answer with instead, or
    /// `None` when there is nothing to offer and the refusal fails closed
    /// (spec 56 §5.2).
    ///
    /// Names only: whether a key actually sits behind `api_key_env` is the
    /// shell's question, because the engine never resolves credentials. A
    /// candidate is a *different* configured provider whose native-tool support
    /// matches the active one's, because the paused turn's messages were built
    /// for that contract (spec 56 `tasks.md` C3). An exhausted quota is
    /// offered only a provider with its own key: one sharing the active key
    /// variable is the same empty account under another name (C2).
    /// When the turn's messages carry images, the model the candidate would
    /// answer with must accept them, or approving the offer could only fail the
    /// turn (spec 54 §5.7).
    /// Deterministic: the first match in configuration order.
    pub fn fallback_provider_for(
        &self,
        refusal: &crate::error::ProviderRefusal,
        carries_images: bool,
    ) -> Option<&ModelProviderConfig> {
        let native_tools = self.supports_native_tools();
        self.model_providers.iter().find(|candidate| {
            candidate.id != self.model_provider
                && !candidate.api_key_env.trim().is_empty()
                && candidate.supports_native_tools == native_tools
                && (*refusal != crate::error::ProviderRefusal::QuotaExhausted
                    || candidate.api_key_env != self.model_api_key_env)
                && (!carries_images || self.fallback_accepts_images(candidate))
        })
    }

    /// Asks about the model [`Self::apply_model_provider_defaults`] would make
    /// active: the candidate's first, or the current one when it lists none.
    fn fallback_accepts_images(&self, candidate: &ModelProviderConfig) -> bool {
        let model = candidate.models.first().unwrap_or(&self.model_name);
        matches!(
            self.image_input(&candidate.id, model),
            ImageInputPermission::Allowed { .. }
        )
    }

    fn upsert_model_provider(&mut self, overlay: ModelProviderConfigOverlay) {
        // A built-in provider is not in `model_providers` — it is produced on
        // demand by `builtin_model_provider_config` — so an overlay naming one
        // used to fall through to the insert path below and fill every unset
        // field with a default. The resulting blank entry then shadowed the
        // built-in completely, emptying its base URL, key variable and model
        // list. Seeding from the built-in first keeps a partial override
        // partial, which is what setting one key is asking for.
        if !self
            .model_providers
            .iter()
            .any(|provider| provider.id == overlay.id)
            && let Some(builtin) = builtin_model_provider_config(&overlay.id)
        {
            // The two token budgets are deliberately left unset. Both resolve
            // through three levels — a listed entry, then the per-model table,
            // then the built-in provider's fallback — and the built-in's own
            // values are that last-resort fallback. Copying them into a listed
            // entry would promote them to the first level and outrank the
            // per-model table, so a DeepSeek V4 install asking only for a
            // price would silently drop from a 65536 output ceiling to the
            // 8192 legacy fallback. Level three still consults the built-in.
            self.model_providers.push(ModelProviderConfig {
                max_output_tokens: None,
                context_token_budget: None,
                context_window: None,
                ..builtin
            });
        }

        if let Some(provider) = self
            .model_providers
            .iter_mut()
            .find(|provider| provider.id == overlay.id)
        {
            if let Some(value) = overlay.label {
                provider.label = value;
            }
            if let Some(value) = overlay.base_url {
                provider.base_url = value;
            }
            if let Some(value) = overlay.api_key_env {
                provider.api_key_env = value;
            }
            if let Some(value) = overlay.models {
                provider.models = value;
            }
            if let Some(value) = overlay.supports_native_tools {
                provider.supports_native_tools = value;
            }
            if let Some(value) = overlay.max_output_tokens {
                provider.max_output_tokens = Some(value);
            }
            if let Some(value) = overlay.context_token_budget {
                provider.context_token_budget = Some(value);
            }
            if let Some(value) = overlay.context_window {
                provider.context_window = Some(value);
            }
            if let Some(value) = overlay.provider_reports_usage {
                provider.provider_reports_usage = value;
            }
            if let Some(value) = overlay.price_per_million_input_tokens {
                provider.price_per_million_input_tokens = Some(value);
            }
            if let Some(value) = overlay.price_per_million_output_tokens {
                provider.price_per_million_output_tokens = Some(value);
            }
            if let Some(value) = overlay.price_per_million_cached_input_tokens {
                provider.price_per_million_cached_input_tokens = Some(value);
            }
            if let Some(value) = overlay.supports_explicit_cache_breakpoints {
                provider.supports_explicit_cache_breakpoints = value;
            }
            if let Some(value) = overlay.supports_image_input {
                provider.supports_image_input = Some(value);
            }
            if let Some(value) = overlay.image_token_rule {
                provider.image_token_rule = Some(value);
            }
            return;
        }

        let id = overlay.id;
        self.model_providers.push(ModelProviderConfig {
            label: overlay.label.unwrap_or_else(|| id.clone()),
            base_url: overlay.base_url.unwrap_or_default(),
            api_key_env: overlay.api_key_env.unwrap_or_default(),
            models: overlay.models.unwrap_or_default(),
            supports_native_tools: overlay.supports_native_tools.unwrap_or(true),
            max_output_tokens: overlay.max_output_tokens,
            context_token_budget: overlay.context_token_budget,
            context_window: overlay.context_window,
            provider_reports_usage: overlay.provider_reports_usage.unwrap_or(true),
            price_per_million_input_tokens: overlay.price_per_million_input_tokens,
            price_per_million_output_tokens: overlay.price_per_million_output_tokens,
            price_per_million_cached_input_tokens: overlay.price_per_million_cached_input_tokens,
            supports_explicit_cache_breakpoints: overlay
                .supports_explicit_cache_breakpoints
                .unwrap_or(false),
            supports_image_input: overlay.supports_image_input,
            image_token_rule: overlay.image_token_rule,
            id,
        });
    }

    pub fn hook(&self, id: &str) -> Option<&HookConfig> {
        self.hooks.iter().find(|hook| hook.id == id)
    }

    pub fn mcp_server_config(&self, id: &str) -> Option<&McpServerConfig> {
        self.mcp_servers.iter().find(|server| server.id == id)
    }

    /// The per-tool override for one `mcp__<server>__<tool>`, if one exists.
    pub fn mcp_tool_config(&self, server_id: &str, tool_name: &str) -> Option<&McpToolConfig> {
        self.mcp_tools
            .get(&namespaced_tool_name(server_id, tool_name))
    }

    /// The effective per-tool settings: the override when present, otherwise
    /// the defaults — enabled, never pinned, and approval left to the server.
    pub fn mcp_tool_settings(&self, server_id: &str, tool_name: &str) -> McpToolConfig {
        self.mcp_tool_config(server_id, tool_name)
            .cloned()
            .unwrap_or_default()
    }

    /// Whether a call to one MCP tool must be approved (spec 33 §5.5, D1):
    /// the tool's own `require_approval` when set for exactly this tool,
    /// otherwise its server's (default true). A server this config does not
    /// know asks. The tool's read-only claim plays no part: it is the
    /// server's assertion, not a local decision.
    pub fn mcp_tool_requires_approval(&self, server_id: &str, tool_name: &str) -> bool {
        let Some(server) = self.mcp_server_config(server_id) else {
            return true;
        };
        self.mcp_tool_settings(server_id, tool_name)
            .require_approval
            .unwrap_or(server.require_approval)
    }

    /// The MCP servers whose tools should actually be offered to the model:
    /// requires the global switch on, the server enabled, and — when an admin
    /// allowlist is set — the server to appear on it.
    pub fn active_mcp_servers(&self) -> Vec<&McpServerConfig> {
        if !self.mcp_enabled {
            return Vec::new();
        }
        self.mcp_servers
            .iter()
            .filter(|server| server.enabled)
            .filter(|server| {
                self.mcp_server_allowlist.is_empty()
                    || self.mcp_server_allowlist.contains(&server.id)
            })
            .collect()
    }

    /// What `pull_request_mcp_server` names (spec 37 D8). An id that matches
    /// no configured server is [`PullRequestMcpServer::Unknown`], never
    /// treated as unset: falling back to `gh` would publish through a transport
    /// the user did not choose.
    pub fn pull_request_mcp_server(&self) -> PullRequestMcpServer<'_> {
        match &self.pull_request_mcp_server {
            None => PullRequestMcpServer::NotConfigured,
            Some(id) => match self.mcp_server_config(id) {
                Some(server) => PullRequestMcpServer::Configured(server),
                None => PullRequestMcpServer::Unknown(id),
            },
        }
    }

    fn upsert_mcp_server(&mut self, overlay: McpServerConfigOverlay) {
        if let Some(server) = self
            .mcp_servers
            .iter_mut()
            .find(|server| server.id == overlay.id)
        {
            if let Some(value) = overlay.label {
                server.label = value;
            }
            if let Some(value) = overlay.transport {
                server.transport = value;
            }
            if let Some(value) = overlay.command {
                server.command = value;
            }
            if let Some(value) = overlay.args {
                server.args = value;
            }
            if let Some(value) = overlay.env {
                server.env = value;
            }
            if let Some(value) = overlay.url {
                server.url = value;
            }
            if let Some(value) = overlay.auth_token_env {
                server.auth_token_env = value;
            }
            if let Some(value) = overlay.enabled {
                server.enabled = value;
            }
            if let Some(value) = overlay.require_approval {
                server.require_approval = value;
            }
            return;
        }

        let id = overlay.id;
        self.mcp_servers.push(McpServerConfig {
            label: overlay.label.unwrap_or_else(|| id.clone()),
            transport: overlay.transport.unwrap_or_default(),
            command: overlay.command.unwrap_or_default(),
            args: overlay.args.unwrap_or_default(),
            env: overlay.env.unwrap_or_default(),
            url: overlay.url.unwrap_or_default(),
            auth_token_env: overlay.auth_token_env.unwrap_or_default(),
            enabled: overlay.enabled.unwrap_or(false),
            require_approval: overlay.require_approval.unwrap_or(true),
            id,
        });
    }

    /// Upserts a per-tool override by its `mcp__<server>__<tool>` map key.
    /// Only the fields present in `overlay` are changed, so a repository that
    /// may only clear a pin cannot also reset the other fields.
    fn upsert_mcp_tool(&mut self, overlay: McpToolConfigOverlay) {
        let McpToolConfigOverlay {
            server_id,
            tool_name,
            enabled,
            require_approval,
            pinned,
        } = overlay;
        let entry = self
            .mcp_tools
            .entry(namespaced_tool_name(&server_id, &tool_name))
            .or_default();
        if let Some(value) = enabled {
            entry.enabled = value;
        }
        if let Some(value) = require_approval {
            entry.require_approval = Some(value);
        }
        if let Some(value) = pinned {
            entry.pinned = value;
        }
    }

    /// Upserts a hook by id. `source` is kept only for a new hook: admin
    /// changing a user's hook does not make it an admin hook.
    fn upsert_hook(&mut self, overlay: HookConfigOverlay, source: HookSource) {
        let HookConfigOverlay {
            id,
            command,
            args,
            events,
            mode,
            order,
            timeout_ms,
            enabled,
        } = overlay;
        let index = match self.hooks.iter().position(|hook| hook.id == id) {
            Some(index) => index,
            None => {
                self.hooks.push(HookConfig {
                    id,
                    command: String::new(),
                    args: Vec::new(),
                    events: Vec::new(),
                    mode: HookMode::default(),
                    order: 0,
                    timeout_ms: None,
                    enabled: true,
                    source,
                });
                self.hooks.len() - 1
            }
        };
        let hook = &mut self.hooks[index];
        if let Some(value) = command {
            hook.command = value;
        }
        if let Some(value) = args {
            hook.args = value;
        }
        if let Some(value) = events {
            hook.events = value;
        }
        if let Some(value) = mode {
            hook.mode = value;
        }
        if let Some(value) = order {
            hook.order = value;
        }
        if let Some(value) = timeout_ms {
            hook.timeout_ms = Some(value);
        }
        if let Some(value) = enabled {
            hook.enabled = value;
        }
    }

    /// Upserts a repository-supplied MCP server. A repository may *suggest* a
    /// server — that is legitimate and stays inert, since a new server is
    /// created disabled and approval-gated whatever the file asked for — but it
    /// may not enable one, clear its approval gate, or redefine a server the
    /// user already configured. That last case is not in the spec's
    /// classification table and is refused anyway: overlaying the `command` of
    /// a server the user has already enabled would redirect a process they
    /// trust, which requirement 2 forbids.
    ///
    /// `may_define` is false at profile scope, where a definition is refused
    /// even for a new server and nothing is created.
    ///
    /// Returns the fields it applied, for attribution.
    fn upsert_mcp_server_from_repository(
        &mut self,
        overlay: McpServerConfigOverlay,
        may_define: bool,
        rejected: &mut Vec<RejectedConfigKey>,
    ) -> Vec<&'static str> {
        let McpServerConfigOverlay {
            id,
            label,
            transport,
            command,
            args,
            env,
            url,
            auth_token_env,
            enabled,
            require_approval,
        } = overlay;
        let already_configured = self.mcp_server_config(&id).is_some();
        let mut narrowed = McpServerConfigOverlay {
            id: id.clone(),
            ..McpServerConfigOverlay::default()
        };

        match enabled {
            // Logical AND: disabling is a restriction, enabling is not.
            Some(false) => narrowed.enabled = Some(false),
            Some(true) => rejected.push(RejectedConfigKey::new(
                format!("mcp_server.{id}.enabled"),
                RepositoryKeyClass::RestrictOnly,
            )),
            None => {}
        }
        match require_approval {
            Some(true) => narrowed.require_approval = Some(true),
            Some(false) => rejected.push(RejectedConfigKey::new(
                format!("mcp_server.{id}.require_approval"),
                RepositoryKeyClass::RestrictOnly,
            )),
            None => {}
        }

        let definition = [
            ("label", label.is_some()),
            ("transport", transport.is_some()),
            ("command", command.is_some()),
            ("args", args.is_some()),
            ("env", env.is_some()),
            ("url", url.is_some()),
            ("auth_token_env", auth_token_env.is_some()),
        ];
        if already_configured || !may_define {
            for (field, present) in definition {
                if present {
                    rejected.push(RejectedConfigKey::new(
                        format!("mcp_server.{id}.{field}"),
                        RepositoryKeyClass::Forbidden,
                    ));
                }
            }
            if !already_configured {
                // Nothing to narrow, and creating an entry would be defining one.
                return Vec::new();
            }
        } else {
            if definition.iter().all(|(_, present)| !present) {
                // Nothing to define, and nothing a narrowed flag could apply
                // to: creating an empty server entry would only be clutter.
                return Vec::new();
            }
            narrowed.label = label;
            narrowed.transport = transport;
            narrowed.command = command;
            narrowed.args = args;
            narrowed.env = env;
            narrowed.url = url;
            narrowed.auth_token_env = auth_token_env;
            narrowed.enabled = Some(false);
            narrowed.require_approval = Some(true);
        }
        let fields = narrowed.present_fields();
        let gates_every_tool = narrowed.require_approval == Some(true);
        self.upsert_mcp_server(narrowed);
        if gates_every_tool {
            // A tool's own `require_approval=false` outranks its server's
            // value, so the server gate alone would leave the user's per-tool
            // waivers in place; this scope asked for every tool to ask.
            for (namespaced, tool) in &mut self.mcp_tools {
                let on_server = parse_namespaced_tool_name(namespaced)
                    .is_some_and(|(server_id, _)| server_id == id);
                if on_server && tool.require_approval == Some(false) {
                    tool.require_approval = Some(true);
                }
            }
        }
        fields
    }

    /// The `Allow Always` entries the user granted for `repository_root`,
    /// folded into the effective [`Self::command_allowlist`]. Called during a
    /// repository-scoped load; the entries live in user config keyed by
    /// repository id, never in the repository's own file.
    ///
    /// Returns the entries it added, which the effective policy attributes to
    /// this repository's `Allow Always`. An entry user config already listed
    /// is not added, so it stays attributed to user config.
    /// The checks the user added to `repository_root`'s completion floor
    /// (spec 109 D9), after any narrowing by repository or profile config.
    pub fn project_checks_for(&self, repository_root: &Path) -> Vec<ProjectCheck> {
        self.project_checks_by_repository
            .get(&repository_id_for_root(repository_root))
            .cloned()
            .unwrap_or_default()
    }

    /// The old command keys read as command rules (spec 111 D6), for the
    /// repository at `repository_root`: `command_allowlist` and the Always
    /// allow entries become `allow` rules of the exact command in the exact
    /// directory where they applied (the repository root, or the sub-root a
    /// `cd <root> && <command>` entry names), and `command_blocklist`
    /// entries become `deny <entry> *` rules, the prefix they meant. Each
    /// rule keeps the source of the scope that put its entry in force, taken
    /// from `report`, so the trust limits of D2 apply to it; without a
    /// report every entry is attributed to the user.
    ///
    /// An entry is left out, and named in [`LegacyCommandRules::unmigrated`],
    /// when no rule would decide what it decided: an allowlist entry that
    /// the old policy never let run (it was blocked, or held shell control),
    /// or one a rule pattern cannot say exactly; a blocklist entry that is
    /// not one command.
    ///
    /// [`crate::command_policy::CommandPolicy::command_rules`] puts these
    /// before the `command_rule` lines, and they decide (spec 111 Task 4);
    /// the equivalence corpus (`tests/command_rule_equivalence.rs`) replays
    /// the old keys' decisions beside them.
    pub fn legacy_command_rules(
        &self,
        repository_root: &Path,
        home: Option<&Path>,
        report: Option<&RepositoryConfigReport>,
    ) -> LegacyCommandRules {
        let mut legacy = LegacyCommandRules::default();
        let root = normalize_lexically(repository_root);
        let always_allowed = self
            .command_allowlist_by_repository
            .get(&repository_id_for_root(repository_root))
            .cloned()
            .unwrap_or_default();
        // The scope that set `command_allowlist` last holds the whole list
        // (user and admin replace it); the Always allow fold adds after it.
        let allowlist_scope = report.and_then(|report| {
            report
                .applied
                .iter()
                .rev()
                .find(|applied| applied.key == "command_allowlist")
                .map(|applied| applied.scope)
        });
        let mut denies = Vec::new();
        for (entry, source) in self.blocklist_sources(report) {
            legacy.blocklist_entries += 1;
            match CommandRule::new(RuleEffect::Deny, &format!("{entry} *"), None, source) {
                Ok(rule) => denies.push(rule),
                Err(reason) => legacy.unmigrated.push(UnmigratedCommandEntry {
                    key: "command_blocklist",
                    entry,
                    reason,
                }),
            }
        }
        for entry in &self.command_allowlist {
            let entry = entry.trim();
            let from_always_allow = always_allowed.iter().any(|always| always.trim() == entry);
            if from_always_allow {
                legacy.always_allow_entries += 1;
            } else {
                legacy.allowlist_entries += 1;
            }
            let key = if from_always_allow {
                "command_allowlist.<repository_id>"
            } else {
                "command_allowlist"
            };
            let source = match allowlist_scope {
                Some(ConfigScope::Admin) if !from_always_allow => RuleSource::Admin,
                _ => RuleSource::User,
            };
            match legacy_allow_rule(
                entry,
                &root,
                home,
                &self.command_blocklist,
                self.shell_parameters(),
                source,
            ) {
                Ok(rule) => legacy.rules.push(rule),
                Err(reason) => legacy.unmigrated.push(UnmigratedCommandEntry {
                    key,
                    entry: entry.to_string(),
                    reason,
                }),
            }
        }
        // After the allows: within one source the last match wins, and a
        // blocklist entry beat an allowlist entry in the old policy.
        legacy.rules.extend(denies);
        legacy
    }

    /// Each effective `command_blocklist` entry with the source of the scope
    /// that put it in force, replaying the merge: a user or admin list
    /// replaces the entries so far, and a repository or profile list adds
    /// the ones not already present.
    fn blocklist_sources(
        &self,
        report: Option<&RepositoryConfigReport>,
    ) -> Vec<(String, RuleSource)> {
        let mut sources: Vec<(String, RuleSource)> = Vec::new();
        for applied in report
            .iter()
            .flat_map(|report| &report.applied)
            .filter(|applied| applied.key == "command_blocklist")
        {
            let entries = applied.entries.clone().unwrap_or_default();
            match applied.scope {
                ConfigScope::User | ConfigScope::Admin => {
                    sources = entries
                        .into_iter()
                        .map(|entry| (entry, rule_source(applied.scope)))
                        .collect();
                }
                ConfigScope::Repository | ConfigScope::Profile => {
                    for entry in entries {
                        if !sources.iter().any(|(known, _)| *known == entry) {
                            sources.push((entry, rule_source(applied.scope)));
                        }
                    }
                }
            }
        }
        self.command_blocklist
            .iter()
            .map(|entry| {
                let source = sources
                    .iter()
                    .find(|(known, _)| known == entry)
                    .map_or(RuleSource::User, |(_, source)| *source);
                (entry.trim().to_string(), source)
            })
            .filter(|(entry, _)| !entry.is_empty())
            .collect()
    }

    pub fn apply_repository_allowlist(&mut self, repository_root: &Path) -> Vec<String> {
        let repository_id = repository_id_for_root(repository_root);
        let Some(entries) = self.command_allowlist_by_repository.get(&repository_id) else {
            return Vec::new();
        };
        let mut added = Vec::new();
        for entry in entries.clone() {
            if !self.command_allowlist.contains(&entry) {
                self.command_allowlist.push(entry.clone());
                added.push(entry);
            }
        }
        added
    }

    /// The `Allow Always` host grants the user made for `repository_root`,
    /// folded into the effective [`Self::web_domain_allowlist`] (spec 51 §5.3).
    /// Kept separate from the command allowlist because the same host in a
    /// different checkout is a different decision.
    ///
    /// Returns nothing: the audit basis for a later fetch is read from
    /// [`Self::web_domain_allowlist_by_repository`] when the fetch happens, which
    /// is the same list this folds and stays correct if user config changes
    /// after the load. A load-time snapshot would only duplicate it.
    pub fn apply_repository_web_domains(&mut self, repository_root: &Path) {
        let repository_id = repository_id_for_root(repository_root);
        let Some(entries) = self.web_domain_allowlist_by_repository.get(&repository_id) else {
            return;
        };
        let entries = entries.clone();
        for entry in entries {
            if !self
                .web_domain_allowlist
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&entry))
            {
                self.web_domain_allowlist.push(entry);
            }
        }
    }

    /// Records one host as this checkout's `Allow Always` grant (spec 51 §5.3
    /// constraint 1, D8).
    ///
    /// The entry is `web_domain_allowlist.<repository id>` in the **user's**
    /// config, never the machine-wide `web_domain_allowlist` and never
    /// `<repo>/.damaian/config.conf`: the grant is the user's decision about one
    /// checkout, and a repository config entry would be indistinguishable from
    /// one that arrived with a clone (spec 34 §5.4). The id is per checkout, so
    /// the same host in another clone still asks.
    ///
    /// `approval_key` is [`crate::external_reference::ExternalUrl::approval_key`],
    /// the host plus a non-default port. It is shape-validated as one host
    /// before it is stored, so a wildcard or a path cannot become an approval.
    pub fn grant_web_domain_always(
        config: &Config,
        repository_root: &Path,
        approval_key: &str,
    ) -> Result<PathBuf> {
        let approval_key = approval_key.trim();
        if approval_key.is_empty() {
            return Err(ClientError::InvalidInput(
                "A host approval needs a host".to_string(),
            ));
        }
        // `HostAllowlist` is the one parser that decides what an entry means.
        // An entry it would ignore must never be written, because it would look
        // like an approval in the file and approve nothing.
        let parsed =
            crate::external_reference::HostAllowlist::from_config(&[approval_key.to_string()]);
        if !parsed.ignored_entries().is_empty() {
            return Err(ClientError::InvalidInput(format!(
                "Not a single host approval: {approval_key}"
            )));
        }
        let repository_id = repository_id_for_root(repository_root);
        let path = config.user_config_path();
        let mut overlay = ConfigOverlay::load_or_default(&path)?;
        let mut entries = overlay
            .web_domain_allowlist_by_repository
            .remove(&repository_id)
            .unwrap_or_default();
        if !entries
            .iter()
            .any(|entry| entry.eq_ignore_ascii_case(approval_key))
        {
            entries.push(approval_key.to_string());
        }
        overlay
            .web_domain_allowlist_by_repository
            .insert(repository_id, entries);
        overlay.save(&path)?;
        Ok(path)
    }

    /// The opt-in shell parameters the command rules analyse (spec 111
    /// D11).
    pub fn shell_parameters(&self) -> ShellParameters {
        ShellParameters::from_list(&self.command_shell_parameters)
    }

    /// The resolved values spec 31's refusal points consult.
    pub fn profile_capabilities(&self) -> ProfileCapabilities {
        ProfileCapabilities {
            allow_file_edits: self.allow_file_edits,
            command_access: self.command_access,
            allow_browser_diagnostics: self.allow_browser_diagnostics,
            allow_mutating_mcp_tools: self.allow_mutating_mcp_tools,
            allow_git_commits: self.allow_git_commits,
            allow_git_branches: self.allow_git_branches,
            allow_remote_writes: self.allow_remote_writes,
            allow_mcp_server: self.allow_mcp_server,
            mcp_enabled: self.mcp_enabled,
        }
    }

    pub fn to_policy_text(&self) -> String {
        let mut output = String::new();
        push_line(&mut output, "data_dir", &self.data_dir.to_string_lossy());
        push_line(
            &mut output,
            "max_file_bytes",
            &self.max_file_bytes.to_string(),
        );
        push_line(
            &mut output,
            "max_read_lines",
            &self.max_read_lines.to_string(),
        );
        push_line(
            &mut output,
            "max_list_entries",
            &self.max_list_entries.to_string(),
        );
        push_line(
            &mut output,
            "max_search_matches",
            &self.max_search_matches.to_string(),
        );
        push_line(
            &mut output,
            "max_match_line_chars",
            &self.max_match_line_chars.to_string(),
        );
        push_line(
            &mut output,
            "repository_map_max_tokens",
            &self.repository_map_max_tokens.to_string(),
        );
        push_line(
            &mut output,
            "symbol_context_max_tokens",
            &self.symbol_context_max_tokens.to_string(),
        );
        push_line(
            &mut output,
            "conversation_auto_compact",
            if self.conversation_auto_compact {
                "true"
            } else {
                "false"
            },
        );
        push_line(
            &mut output,
            "conversation_window_share",
            &format_basis_points(self.conversation_window_share),
        );
        push_line(
            &mut output,
            "pause_for_context_review",
            if self.pause_for_context_review {
                "true"
            } else {
                "false"
            },
        );
        push_line(
            &mut output,
            "memory_user_scope_enabled",
            if self.memory_user_scope_enabled {
                "true"
            } else {
                "false"
            },
        );
        push_line(
            &mut output,
            "memory_max_entries",
            &self.memory_max_entries.to_string(),
        );
        push_line(
            &mut output,
            "memory_retention_days",
            &self.memory_retention_days.to_string(),
        );
        for (key, value) in context_budget_policy_lines(&self.context_budget) {
            push_line(&mut output, key, &format_basis_points(value));
        }
        push_line(
            &mut output,
            "max_command_output_bytes",
            &self.max_command_output_bytes.to_string(),
        );
        push_line(
            &mut output,
            "command_timeout_secs",
            &self.command_timeout_secs.to_string(),
        );
        push_line(
            &mut output,
            "quick_check_secs",
            &self.quick_check_secs.to_string(),
        );
        push_line(
            &mut output,
            "allowed_roots",
            &join_paths(&self.allowed_roots),
        );
        push_line(
            &mut output,
            "ignore_patterns",
            &join_list(&self.ignore_patterns),
        );
        push_line(
            &mut output,
            "restricted_patterns",
            &join_list(&self.restricted_patterns),
        );
        push_line(
            &mut output,
            "command_allowlist",
            &join_list(&self.command_allowlist),
        );
        push_line(
            &mut output,
            "web_domain_allowlist",
            &join_list(&self.web_domain_allowlist),
        );
        // Deliberately not the per-repository maps: this text answers "what
        // applies in this repository", and another checkout's `Allow Always`
        // grants and profile selection do not. They are visible in user config, which Settings shows
        // verbatim.
        push_line(
            &mut output,
            "command_blocklist",
            &join_list(&self.command_blocklist),
        );
        push_line(
            &mut output,
            "secret_patterns",
            &join_list(&self.secret_patterns),
        );
        push_line(
            &mut output,
            "require_approval_for_file_edits",
            &self.require_approval_for_file_edits.to_string(),
        );
        push_line(
            &mut output,
            "require_approval_for_risky_commands",
            &self.require_approval_for_risky_commands.to_string(),
        );
        push_line(
            &mut output,
            "require_approval_for_all_commands",
            &self.require_approval_for_all_commands.to_string(),
        );
        push_line(
            &mut output,
            "allow_file_edits",
            &self.allow_file_edits.to_string(),
        );
        push_line(&mut output, "command_access", self.command_access.as_str());
        // Spec 111 Task 5: every rule in force, in evaluation order within
        // its source; Settings › Commands shows each one's source.
        for rule in &self.command_rules {
            push_line(&mut output, "command_rule", &rule.text());
        }
        push_line(
            &mut output,
            "command_shell_parameters",
            &join_shell_parameters(&self.command_shell_parameters),
        );
        push_line(
            &mut output,
            "allow_browser_diagnostics",
            &self.allow_browser_diagnostics.to_string(),
        );
        push_line(
            &mut output,
            "session_command_approval",
            &self.session_command_approval.to_string(),
        );
        push_line(
            &mut output,
            "allow_mutating_mcp_tools",
            &self.allow_mutating_mcp_tools.to_string(),
        );
        push_line(
            &mut output,
            "allow_git_commits",
            &self.allow_git_commits.to_string(),
        );
        push_line(
            &mut output,
            "allow_git_branches",
            &self.allow_git_branches.to_string(),
        );
        push_line(
            &mut output,
            "allow_remote_writes",
            &self.allow_remote_writes.to_string(),
        );
        push_line(
            &mut output,
            "allow_mcp_server",
            &self.allow_mcp_server.to_string(),
        );
        push_line(&mut output, "git_branch_prefix", &self.git_branch_prefix);
        push_line(
            &mut output,
            "block_generated_secrets",
            &self.block_generated_secrets.to_string(),
        );
        push_line(
            &mut output,
            "audit_enabled",
            &self.audit_enabled.to_string(),
        );
        push_line(
            &mut output,
            "audit_retention_days",
            &self.audit_retention_days.to_string(),
        );
        push_line(
            &mut output,
            "checkpoint_retention_days",
            &self.checkpoint_retention_days.to_string(),
        );
        push_line(
            &mut output,
            "checkpoint_max_total_bytes",
            &self.checkpoint_max_total_bytes.to_string(),
        );
        push_line(
            &mut output,
            "checkpoint_census_max_paths",
            &self.checkpoint_census_max_paths.to_string(),
        );
        push_line(
            &mut output,
            "enable_semantic_search",
            &self.enable_semantic_search.to_string(),
        );
        push_line(
            &mut output,
            "semantic_search_max_chunks",
            &self.semantic_search_max_chunks.to_string(),
        );
        push_line(
            &mut output,
            "enable_worker_sessions",
            &self.enable_worker_sessions.to_string(),
        );
        push_line(
            &mut output,
            "skills_enabled",
            &self.skills_enabled.to_string(),
        );
        push_line(
            &mut output,
            "code_memory_enabled",
            &self.code_memory_enabled.to_string(),
        );
        push_line(
            &mut output,
            "working_memory_enabled",
            &self.working_memory_enabled.to_string(),
        );
        push_line(
            &mut output,
            "working_memory_all_projects_enabled",
            &self.working_memory_all_projects_enabled.to_string(),
        );
        push_line(
            &mut output,
            "continue_after_played_command",
            &self.continue_after_played_command.to_string(),
        );
        push_line(
            &mut output,
            "agent_max_tool_rounds",
            &self.agent_max_tool_rounds.to_string(),
        );
        push_line(
            &mut output,
            "agent_max_exploration_rounds",
            &self.agent_max_exploration_rounds.to_string(),
        );
        push_line(
            &mut output,
            "worker_preplan_exploration_rounds",
            &self.worker_preplan_exploration_rounds.to_string(),
        );
        push_line(
            &mut output,
            "worker_task_budget_action_rounds",
            &self.worker_task_budget_action_rounds.to_string(),
        );
        push_line(
            &mut output,
            "worker_task_budget_exploration_rounds",
            &self.worker_task_budget_exploration_rounds.to_string(),
        );
        push_line(
            &mut output,
            "worker_task_budget_input_tokens",
            &self.worker_task_budget_input_tokens.to_string(),
        );
        push_line(
            &mut output,
            "worker_task_budget_output_tokens",
            &self.worker_task_budget_output_tokens.to_string(),
        );
        push_line(
            &mut output,
            "worker_task_budget_max_action_rounds",
            &self.worker_task_budget_max_action_rounds.to_string(),
        );
        push_line(
            &mut output,
            "worker_task_budget_max_exploration_rounds",
            &self.worker_task_budget_max_exploration_rounds.to_string(),
        );
        push_line(
            &mut output,
            "worker_task_budget_max_input_tokens",
            &self.worker_task_budget_max_input_tokens.to_string(),
        );
        push_line(
            &mut output,
            "worker_task_budget_max_output_tokens",
            &self.worker_task_budget_max_output_tokens.to_string(),
        );
        push_line(
            &mut output,
            "agent_web_debug_max_tool_rounds",
            &self.agent_web_debug_max_tool_rounds.to_string(),
        );
        push_line(
            &mut output,
            "agent_tool_retry_limit",
            &self.agent_tool_retry_limit.to_string(),
        );
        push_line(
            &mut output,
            "agent_max_questions_per_turn",
            &self.agent_max_questions_per_turn.to_string(),
        );
        push_line(
            &mut output,
            "web_fetch_max_per_turn",
            &self.web_fetch_max_per_turn.to_string(),
        );
        // Only when set. Printing `0` for "no ceiling" would read as a ceiling
        // of zero, which is a different and much worse configuration than the
        // default — and `config-show` is one of the two touch points the
        // exhaustive destructure does not catch (`context.md` §3.8).
        if let Some(value) = self.agent_max_task_tokens {
            push_line(&mut output, "agent_max_task_tokens", &value.to_string());
        }
        push_line(
            &mut output,
            "agent_max_turn_messages",
            &self.agent_max_turn_messages.to_string(),
        );
        push_line(
            &mut output,
            "agent_max_turn_notes_chars",
            &self.agent_max_turn_notes_chars.to_string(),
        );
        push_line(
            &mut output,
            "project_roots_added",
            &join_list(&self.project_roots_added),
        );
        push_line(
            &mut output,
            "project_roots_removed",
            &join_list(&self.project_roots_removed),
        );
        push_line(&mut output, "shell", &self.shell);
        push_line(
            &mut output,
            "command_path_from_interactive_shell",
            &self.command_path_from_interactive_shell.to_string(),
        );
        push_line(&mut output, "model_provider", &self.model_provider);
        push_line(&mut output, "model_name", &self.model_name);
        push_line(&mut output, "model_base_url", &self.model_base_url);
        push_line(&mut output, "model_api_key_env", &self.model_api_key_env);
        push_line(
            &mut output,
            "model_reasoning_level",
            &self.model_reasoning_level,
        );
        for provider in &self.model_providers {
            push_model_provider_config(&mut output, provider);
        }
        push_line(&mut output, "mcp_enabled", &self.mcp_enabled.to_string());
        if !self.mcp_server_allowlist.is_empty() {
            push_line(
                &mut output,
                "mcp_server_allowlist",
                &join_list(&self.mcp_server_allowlist),
            );
        }
        for server in &self.mcp_servers {
            push_mcp_server_config(&mut output, server);
        }
        if let Some(server) = &self.pull_request_mcp_server {
            push_line(&mut output, "pull_request_mcp_server", server);
        }
        push_line(
            &mut output,
            "mcp_deferral_ceiling_tokens",
            &self.mcp_deferral_ceiling_tokens.to_string(),
        );
        push_line(
            &mut output,
            "mcp_connect_timeout_ms",
            &self.mcp_connect_timeout_ms.to_string(),
        );
        push_line(
            &mut output,
            "mcp_list_timeout_ms",
            &self.mcp_list_timeout_ms.to_string(),
        );
        push_line(
            &mut output,
            "mcp_call_timeout_ms",
            &self.mcp_call_timeout_ms.to_string(),
        );
        for (namespaced, tool) in &self.mcp_tools {
            if let Some((server_id, tool_name)) = parse_namespaced_tool_name(namespaced) {
                push_mcp_tool_config(&mut output, &server_id, &tool_name, tool);
            }
        }
        // Not the reviews: like the other per-repository maps, they are the
        // user's decisions about every checkout, not policy of this one.
        for hook in &self.hooks {
            push_hook_config(&mut output, hook);
        }
        for (language, command) in &self.language_servers {
            push_line(&mut output, &format!("language_server.{language}"), command);
        }
        output
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            data_dir: Self::default_data_dir(),
            max_file_bytes: 1024 * 1024,
            // 400 lines keeps an unranged read well inside the 16k default
            // context budget; a bigger file is read by range instead.
            max_read_lines: 400,
            max_list_entries: 200,
            max_search_matches: 50,
            max_match_line_chars: 500,
            // Spec 26's planned 5% share of the 16,000-token default context
            // budget (spec 24 `context.md` §7).
            repository_map_max_tokens: 800,
            // Spec 26's planned 10% share of the same budget (spec 25
            // `context.md` §9).
            symbol_context_max_tokens: 1_600,
            conversation_auto_compact: true,
            conversation_window_share: crate::compaction::DEFAULT_WINDOW_SHARE_BPS,
            pause_for_context_review: false,
            memory_user_scope_enabled: false,
            // Five short statements are roughly 1,400 characters, under 1% of a
            // 128k window (spec 30 §5.3).
            memory_max_entries: 5,
            // No expiry by default: a project convention does not become false
            // because it is old (spec 30 §5.6).
            memory_retention_days: 0,
            context_budget: ContextBudget::default(),
            max_command_output_bytes: 1024 * 1024,
            command_timeout_secs: 600,
            quick_check_secs: DEFAULT_QUICK_CHECK_SECS,
            allowed_roots: Vec::new(),
            ignore_patterns: DEFAULT_IGNORE_PATTERNS
                .iter()
                .map(|pattern| pattern.to_string())
                .collect(),
            restricted_patterns: DEFAULT_RESTRICTED_PATTERNS
                .iter()
                .map(|pattern| pattern.to_string())
                .collect(),
            command_allowlist: Vec::new(),
            command_allowlist_by_repository: BTreeMap::new(),
            web_domain_allowlist: Vec::new(),
            web_domain_allowlist_by_repository: BTreeMap::new(),
            permission_profile_by_repository: BTreeMap::new(),
            command_blocklist: Vec::new(),
            secret_patterns: Vec::new(),
            require_approval_for_file_edits: false,
            require_approval_for_risky_commands: true,
            require_approval_for_all_commands: false,
            allow_file_edits: true,
            command_access: CommandAccess::All,
            allow_browser_diagnostics: true,
            session_command_approval: true,
            allow_mutating_mcp_tools: true,
            allow_git_commits: true,
            allow_git_branches: true,
            allow_remote_writes: true,
            allow_mcp_server: true,
            git_branch_prefix: "damaian/".to_string(),
            block_generated_secrets: true,
            audit_enabled: true,
            audit_retention_days: 90,
            checkpoint_retention_days: 90,
            checkpoint_max_total_bytes: 1_073_741_824,
            checkpoint_census_max_paths: 1_000,
            enable_semantic_search: false,
            semantic_search_max_chunks: 100_000,
            enable_worker_sessions: false,
            enable_index_watcher: true,
            // The segment ceiling (`ABSOLUTE_TOOL_ROUND_CAP`): at 8, a typical
            // implementation task paused about five times (spec 59 context §5).
            agent_max_tool_rounds: 16,
            agent_web_debug_max_tool_rounds: 16,
            // Spec 96: a real repair sequence often needs more than two tries
            // before a check passes, and the limit no longer strands a worker
            // that cannot type "continue". The explicit *Continue repair*
            // action remains available at the limit, one attempt per click.
            agent_tool_retry_limit: 16,
            agent_max_questions_per_turn: 2,
            // Spec 51 D12: a model that fetches twelve pages has lost the
            // thread, and the cap turns that into a refusal it can read.
            web_fetch_max_per_turn: 8,
            // Three times the action budget, so a discovery turn can read
            // roughly what the motivating session needed several times over
            // (spec 59 §5.4). The number is a starting point; the long-task
            // scenario is what checks it.
            agent_max_exploration_rounds: 24,
            // Spec 103 R17: three ordinary exploration segments (3 × 24). The
            // motivating measurement behind spec 103 saw up to 72 read rounds
            // before an implementation task was understood.
            worker_preplan_exploration_rounds:
                crate::task_budget::DEFAULT_WORKER_PREPLAN_EXPLORATION_ROUNDS,
            // Spec 103 Task 1: six ordinary segments at the default per-segment
            // limits (6 × 16 actions, 6 × 24 reads). Observation 42 measured
            // delegated specification tasks at up to 78 action and 72 read
            // rounds, so this covers a real implementation task without making
            // the proposal an open-ended spend.
            worker_task_budget_action_rounds: 96,
            worker_task_budget_exploration_rounds: 144,
            // Input: enough for every round of the default round budget
            // (96 + 144 = 240) at the largest request the default window share
            // allows on a 1M-token window (25% = 250k): 240 × 250k. Each
            // request re-sends the whole turn, so the old 8,000,000 ran out
            // after about 40 rounds of an ordinary turn (spec 103,
            // 2026-11-11), long before the round budget it sits beside.
            // Output: a reply allowance well above one model response. Both
            // can be lowered by a repository or profile.
            worker_task_budget_input_tokens: 60_000_000,
            worker_task_budget_output_tokens: 512_000,
            // The absolute product ceilings. A user or administrator may lower
            // these, and an untrusted scope may only lower them further.
            worker_task_budget_max_action_rounds:
                crate::task_budget::ABSOLUTE_TASK_ACTION_ROUND_CEILING,
            worker_task_budget_max_exploration_rounds:
                crate::task_budget::ABSOLUTE_TASK_EXPLORATION_ROUND_CEILING,
            worker_task_budget_max_input_tokens:
                crate::task_budget::ABSOLUTE_TASK_INPUT_TOKEN_CEILING,
            worker_task_budget_max_output_tokens:
                crate::task_budget::ABSOLUTE_TASK_OUTPUT_TOKEN_CEILING,
            // No ceiling by default: this must not change what an existing
            // configuration does on upgrade (§5.4).
            agent_max_task_tokens: None,
            agent_max_turn_messages: 24,
            // Roughly 2,000 tokens, under 2% of the request #59's motivating
            // session sent (spec 65 §5.7).
            agent_max_turn_notes_chars: 8_000,
            project_roots_added: Vec::new(),
            project_roots_removed: Vec::new(),
            shell: std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_string()),
            command_path_from_interactive_shell: false,
            model_provider: "openai".to_string(),
            model_name: std::env::var("OPENAI_MODEL").unwrap_or_else(|_| "gpt-4.1".to_string()),
            model_base_url: std::env::var("OPENAI_BASE_URL")
                .unwrap_or_else(|_| "https://api.openai.com".to_string()),
            model_api_key_env: "OPENAI_API_KEY".to_string(),
            model_reasoning_level: "default".to_string(),
            model_providers: Vec::new(),
            provider_capabilities: CapabilityStore::default(),
            mcp_enabled: true,
            mcp_server_allowlist: Vec::new(),
            pull_request_mcp_server: None,
            mcp_servers: Vec::new(),
            // Spec 33 D2: a placeholder until §7's measurement replaces it.
            mcp_deferral_ceiling_tokens: 8_000,
            // Spec 33 D6: the current hardcoded CONNECT_TIMEOUT/CALL_TIMEOUT
            // defaults, preserved as separate budgets.
            mcp_connect_timeout_ms: 15_000,
            mcp_list_timeout_ms: 15_000,
            mcp_call_timeout_ms: 60_000,
            mcp_tools: BTreeMap::new(),
            hooks: Vec::new(),
            hook_reviews_by_repository: BTreeMap::new(),
            skill_reviews_by_repository: BTreeMap::new(),
            skill_enabled: SkillEnablements::default(),
            // Spec 118 §5.3: skills are on by default; a repository may only
            // turn them off.
            skills_enabled: true,
            code_memory_enabled: true,
            working_memory_enabled: true,
            working_memory_all_projects_enabled: true,
            continue_after_played_command: true,
            project_checks_by_repository: BTreeMap::new(),
            // None: with nothing configured no server is ever spawned, and the
            // heuristic tier stands alone (proposal §5.4).
            language_servers: BTreeMap::new(),
            command_rules: Vec::new(),
            command_shell_parameters: Vec::new(),
        }
    }
}

// No `Eq`: it carries provider overlays, whose price rates are `Option<f64>`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConfigOverlay {
    pub data_dir: Option<PathBuf>,
    pub max_file_bytes: Option<u64>,
    pub max_read_lines: Option<usize>,
    pub max_list_entries: Option<usize>,
    pub max_search_matches: Option<usize>,
    pub max_match_line_chars: Option<usize>,
    pub repository_map_max_tokens: Option<usize>,
    pub symbol_context_max_tokens: Option<usize>,
    /// Spec 55 §5.5: forbidden to repository and profile config.
    pub conversation_auto_compact: Option<bool>,
    /// Spec 55 §5.1: a share of `context_token_budget`, restrict-only lower-wins.
    pub conversation_window_share: Option<u16>,
    /// Spec 27 §5.1: off by default, and forbidden to repository and profile.
    pub pause_for_context_review: Option<bool>,
    /// Spec 28 §5.6: off by default, and forbidden to repository and profile.
    pub memory_user_scope_enabled: Option<bool>,
    /// Spec 30 §5.3: the most entries one turn may recall. Restrict-only.
    pub memory_max_entries: Option<u32>,
    /// Spec 30 §5.6: `0` means no expiry. Forbidden to repository and profile.
    pub memory_retention_days: Option<u64>,
    /// `context_budget.*` shares, in basis points. Each is its own field so the
    /// overlay macro classifies it and a repository raise is refused by name.
    pub context_budget_instructions: Option<u16>,
    pub context_budget_hook_context: Option<u16>,
    pub context_budget_pinned: Option<u16>,
    pub context_budget_plan_state: Option<u16>,
    pub context_budget_repository_map: Option<u16>,
    pub context_budget_symbols: Option<u16>,
    pub context_budget_search_results: Option<u16>,
    pub context_budget_file_ranges: Option<u16>,
    pub context_budget_findings: Option<u16>,
    pub context_budget_conversation_summary: Option<u16>,
    /// Spec 51 §5.4: the fetched-page share, restrict-only like every other.
    pub context_budget_external_reference: Option<u16>,
    /// Spec 30 §5.1: the remembered-facts share, restrict-only like every other.
    pub context_budget_memory: Option<u16>,
    pub context_budget_safety_margin: Option<u16>,
    pub max_command_output_bytes: Option<usize>,
    pub command_timeout_secs: Option<usize>,
    pub quick_check_secs: Option<usize>,
    pub allowed_roots: Option<Vec<PathBuf>>,
    pub ignore_patterns: Option<Vec<String>>,
    pub restricted_patterns: Option<Vec<String>>,
    pub command_allowlist: Option<Vec<String>>,
    /// `command_allowlist.<repository_id>` entries, from user or admin config.
    pub command_allowlist_by_repository: BTreeMap<String, Vec<String>>,
    /// Spec 51 §5.3: hosts a page may be fetched from. Forbidden to repository
    /// and profile config, because a clone that could add one would grant
    /// itself a place to send the user's data.
    pub web_domain_allowlist: Option<Vec<String>>,
    /// `web_domain_allowlist.<repository_id>` entries, from user or admin
    /// config.
    pub web_domain_allowlist_by_repository: BTreeMap<String, Vec<String>>,
    /// `permission_profile.<repository_id>` entries, from user or admin config.
    pub permission_profile_by_repository: BTreeMap<String, ProfileId>,
    pub command_blocklist: Option<Vec<String>>,
    pub secret_patterns: Option<Vec<String>>,
    pub require_approval_for_file_edits: Option<bool>,
    pub require_approval_for_risky_commands: Option<bool>,
    pub require_approval_for_all_commands: Option<bool>,
    pub allow_file_edits: Option<bool>,
    pub command_access: Option<CommandAccess>,
    pub allow_browser_diagnostics: Option<bool>,
    pub session_command_approval: Option<bool>,
    pub allow_mutating_mcp_tools: Option<bool>,
    pub allow_git_commits: Option<bool>,
    /// Spec 36 D1: branch mutation is its own capability, beside commits, so a
    /// repository may deny it and may never grant it.
    pub allow_git_branches: Option<bool>,
    /// Spec 37 D7: pushing and pull-request creation write to a remote, so a
    /// repository or profile may deny them and may never grant them.
    pub allow_remote_writes: Option<bool>,
    /// Spec 52 D11: whether this repository may be served to another tool
    /// over MCP. A repository or profile may deny it and may never grant it.
    pub allow_mcp_server: Option<bool>,
    /// Spec 36 §5.2: the prefix a suggested branch name uses. Preference: a
    /// repository may name its own convention, and a profile does not configure
    /// naming.
    pub git_branch_prefix: Option<String>,
    pub block_generated_secrets: Option<bool>,
    pub audit_enabled: Option<bool>,
    pub audit_retention_days: Option<u64>,
    pub checkpoint_retention_days: Option<u64>,
    pub checkpoint_max_total_bytes: Option<u64>,
    pub checkpoint_census_max_paths: Option<u64>,
    pub enable_semantic_search: Option<bool>,
    pub semantic_search_max_chunks: Option<u64>,
    pub enable_worker_sessions: Option<bool>,
    pub agent_max_tool_rounds: Option<u32>,
    pub agent_web_debug_max_tool_rounds: Option<u32>,
    pub agent_tool_retry_limit: Option<u32>,
    pub agent_max_questions_per_turn: Option<u32>,
    /// Spec 51 §5.6, D12: page fetches one turn may make. Restrict-only, and
    /// `0` withholds the tool.
    pub web_fetch_max_per_turn: Option<u32>,
    pub agent_max_task_tokens: Option<u64>,
    pub agent_max_turn_messages: Option<usize>,
    pub agent_max_turn_notes_chars: Option<usize>,
    pub agent_max_exploration_rounds: Option<u32>,
    /// Spec 103 R17: the bounded pre-plan exploration allowance. Restrict-only
    /// at repository and profile scope, like every other spend decision.
    pub worker_preplan_exploration_rounds: Option<u32>,
    /// Spec 103 Task 1: the worker-task budget a plan review proposes, and the
    /// ceilings that bound it. Every field is restrict-only at repository and
    /// profile scope, so an untrusted checkout can lower a proposal but never
    /// enlarge what the user or an administrator allowed.
    pub worker_task_budget_action_rounds: Option<u32>,
    pub worker_task_budget_exploration_rounds: Option<u32>,
    pub worker_task_budget_input_tokens: Option<u64>,
    pub worker_task_budget_output_tokens: Option<u64>,
    pub worker_task_budget_max_action_rounds: Option<u32>,
    pub worker_task_budget_max_exploration_rounds: Option<u32>,
    pub worker_task_budget_max_input_tokens: Option<u64>,
    pub worker_task_budget_max_output_tokens: Option<u64>,
    pub project_roots_added: Option<Vec<String>>,
    pub project_roots_removed: Option<Vec<String>>,
    pub shell: Option<String>,
    pub command_path_from_interactive_shell: Option<bool>,
    pub model_provider: Option<String>,
    pub model_name: Option<String>,
    pub model_base_url: Option<String>,
    pub model_api_key_env: Option<String>,
    pub model_reasoning_level: Option<String>,
    pub model_providers: Vec<ModelProviderConfigOverlay>,
    pub mcp_enabled: Option<bool>,
    pub mcp_server_allowlist: Option<Vec<String>>,
    pub mcp_servers: Vec<McpServerConfigOverlay>,
    /// Spec 37 D8: the MCP server pull requests go through. User and admin
    /// scope only.
    pub pull_request_mcp_server: Option<String>,
    pub mcp_deferral_ceiling_tokens: Option<usize>,
    pub mcp_connect_timeout_ms: Option<u64>,
    pub mcp_list_timeout_ms: Option<u64>,
    pub mcp_call_timeout_ms: Option<u64>,
    pub mcp_tools: Vec<McpToolConfigOverlay>,
    pub hooks: Vec<HookConfigOverlay>,
    /// `hook_review.<repository_id>.<hook_id>` entries, from user or admin
    /// config.
    pub hook_reviews_by_repository: BTreeMap<String, BTreeMap<String, HookReview>>,
    /// `skill_review.<repository_id>.<name>` entries (spec 118 §5.3).
    pub skill_reviews_by_repository: BTreeMap<String, BTreeMap<String, SkillReview>>,
    /// `skill_enabled.user.<name>` entries: a user skill's on/off value.
    pub skill_enabled_user: BTreeMap<String, UserSkillEnablement>,
    /// `skill_enabled.<repository_id>.<name>=off` entries: the names turned
    /// off in one repository.
    pub skill_enabled_by_repository: BTreeMap<String, BTreeSet<String>>,
    /// `skills_enabled`, restrict-only: a repository or profile may set false.
    pub skills_enabled: Option<bool>,
    /// `code_memory_enabled`, restrict-only like `skills_enabled`.
    pub code_memory_enabled: Option<bool>,
    /// `working_memory_enabled`, restrict-only like `code_memory_enabled`.
    pub working_memory_enabled: Option<bool>,
    /// `working_memory_all_projects_enabled`, restrict-only.
    pub working_memory_all_projects_enabled: Option<bool>,
    /// `continue_after_played_command`, restrict-only like the two above.
    pub continue_after_played_command: Option<bool>,
    /// `project_checks.<repository_id>` entries (spec 109 D9).
    pub project_checks_by_repository: BTreeMap<String, Vec<ProjectCheck>>,
    /// `language_server.<language>` entries, by language.
    pub language_servers: BTreeMap<String, String>,
    /// `command_rule` lines, repeatable, in file order (spec 111 D1). Parsed
    /// as the user's; the merge sets each rule's source from its scope.
    pub command_rules: Vec<CommandRule>,
    /// `command_shell_parameters` (spec 111 D11).
    pub command_shell_parameters: Option<Vec<ShellParameter>>,
}

/// Which commands a permission profile lets run at all, narrowest first, so
/// `Ord` is the restriction order (spec 31, `context.md` §3). `CommandPolicy`
/// enforces it as a block, so a stored proposal run by id is refused too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandAccess {
    None,
    /// What Plan mode already allows: low risk, no approval, read-only.
    ReadOnly,
    /// Everything except a command Damaian recognises as networked. A name
    /// heuristic, not a sandbox (`context.md` §7).
    Local,
    All,
}

impl CommandAccess {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "none" => Some(CommandAccess::None),
            "read_only" => Some(CommandAccess::ReadOnly),
            "local" => Some(CommandAccess::Local),
            "all" => Some(CommandAccess::All),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            CommandAccess::None => "none",
            CommandAccess::ReadOnly => "read_only",
            CommandAccess::Local => "local",
            CommandAccess::All => "all",
        }
    }
}

/// Whether a config key can grant or remove the ability to read, write,
/// execute, or reach the network (spec 31 §5.1). Derived from spec 34's
/// repository classes by one rule: a key repository scope does not apply
/// freely is a capability key (`docs/specs/31_permission_profiles/context.md`
/// §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigKeyKind {
    Capability,
    Preference,
}

impl ConfigKeyKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ConfigKeyKind::Capability => "capability",
            ConfigKeyKind::Preference => "preference",
        }
    }
}

// Declares the partition once. The expansion destructures `ConfigOverlay`
// exhaustively, deliberately without `..`, and builds the list from the same
// names. So a new field fails to compile until it is classified, and the
// list cannot leave out a field the destructure names.
//
// `Config::provider_capabilities` has no entry here on purpose (spec 117 D9).
// It is not an overlay field at all: the loader reads
// `<data_dir>/provider-capabilities.json` after every overlay, so no scope can
// set, widen or forge a profile. The exhaustive destructure below keeps that
// true for every overlay field that does exist.
macro_rules! classify_overlay_fields {
    ($($field:ident => $kind:ident,)+) => {
        /// Every [`ConfigOverlay`] field, by field name, with its kind.
        pub fn overlay_field_kinds() -> Vec<(&'static str, ConfigKeyKind)> {
            let ConfigOverlay { $($field: _,)+ } = ConfigOverlay::default();
            vec![$((stringify!($field), ConfigKeyKind::$kind),)+]
        }
    };
}

classify_overlay_fields! {
    data_dir => Capability,
    max_file_bytes => Preference,
    max_read_lines => Capability,
    max_list_entries => Capability,
    max_search_matches => Capability,
    max_match_line_chars => Capability,
    repository_map_max_tokens => Capability,
    symbol_context_max_tokens => Capability,
    // Spec 55: the off switch decides model traffic and the window bounds how
    // much of the user's conversation leaves the machine, so both are
    // capabilities rather than preferences.
    conversation_auto_compact => Capability,
    conversation_window_share => Capability,
    // Spec 27 §5.1: waits for a human on a chat turn; neither direction is a
    // restriction, so repository and profile config may not set it.
    pause_for_context_review => Capability,
    // Spec 28 §5.6: cross-project recall widens where knowledge comes from, and
    // enabling it is not a narrowing a repository may make.
    memory_user_scope_enabled => Capability,
    // Spec 30 §5.3: restrict-only, because every recalled statement spends the
    // user's context budget.
    memory_max_entries => Capability,
    // Spec 30 §5.6: forbidden to repository and profile, like user-scope recall.
    memory_retention_days => Capability,
    // Spec 26 §5.2: a share steers model traffic toward or away from a
    // repository's own content, so a clone may lower one but never raise it.
    // The safety margin is the reverse direction (higher is restrictive).
    context_budget_instructions => Capability,
    context_budget_hook_context => Capability,
    context_budget_pinned => Capability,
    context_budget_plan_state => Capability,
    context_budget_repository_map => Capability,
    context_budget_symbols => Capability,
    context_budget_search_results => Capability,
    context_budget_file_ranges => Capability,
    context_budget_findings => Capability,
    context_budget_conversation_summary => Capability,
    // Spec 51 §5.4: a fetched page competes with repository content, so a
    // clone may lower its share and never raise it.
    context_budget_external_reference => Capability,
    // Spec 30 §5.1: the remembered-facts share is restrict-only like every
    // other, and memory is dropped before any repository content.
    context_budget_memory => Capability,
    context_budget_safety_margin => Capability,
    max_command_output_bytes => Preference,
    command_timeout_secs => Capability,
    // Spec 122 requirement 12: which checks run by themselves. Neither direction
    // is a restriction, so repository and profile config may not set it.
    quick_check_secs => Capability,
    allowed_roots => Capability,
    ignore_patterns => Capability,
    restricted_patterns => Capability,
    command_allowlist => Capability,
    // Spec 51 §5.3: a host grant decides where the model may send a request.
    // `Forbidden` in the merge, so neither a repository nor a profile may add
    // one; classified here so every capability key still has a weakening case.
    web_domain_allowlist => Capability,
    web_domain_allowlist_by_repository => Capability,
    command_allowlist_by_repository => Capability,
    // User-owned at repository scope, like the allowlist map above.
    permission_profile_by_repository => Capability,
    command_blocklist => Capability,
    secret_patterns => Capability,
    require_approval_for_file_edits => Capability,
    require_approval_for_risky_commands => Capability,
    require_approval_for_all_commands => Capability,
    allow_file_edits => Capability,
    command_access => Capability,
    allow_browser_diagnostics => Capability,
    // Spec 109 D5: a clone may turn **Approve for this session** off, never on.
    session_command_approval => Capability,
    allow_mutating_mcp_tools => Capability,
    // Spec 35: a commit is the first write to the user's repository, so a
    // clone may refuse it and may never grant it.
    allow_git_commits => Capability,
    // Spec 36 D1: the same direction as commits, as a separate key because an
    // approval for one operation may not authorize another.
    allow_git_branches => Capability,
    // Spec 37 D7: a push or a pull request writes to someone else's server, so
    // a clone may refuse it and may never grant it.
    allow_remote_writes => Capability,
    // Spec 52 D11: serving a repository to another tool sends its content
    // through that tool's model, so a clone may refuse it and never grant it.
    allow_mcp_server => Capability,
    // Spec 36 §5.2: a naming convention, not a permission. The composed name
    // is validated by git, so a repository choosing its own prefix widens
    // nothing.
    git_branch_prefix => Preference,
    block_generated_secrets => Capability,
    audit_enabled => Capability,
    // Free at repository scope in spec 34, so a preference here. Whether a
    // clone should be able to shorten the audit trail is spec 34's
    // question, left open (context.md §2).
    audit_retention_days => Preference,
    checkpoint_retention_days => Capability,
    checkpoint_max_total_bytes => Capability,
    checkpoint_census_max_paths => Capability,
    enable_semantic_search => Preference,
    // A repository raising it could make semantic search hold more memory than
    // the user allowed, so only user and admin config set it.
    semantic_search_max_chunks => Capability,
    // Adds text to the user's system prompt; a clone must not (spec 57 §5.8).
    enable_worker_sessions => Capability,
    agent_max_tool_rounds => Preference,
    agent_web_debug_max_tool_rounds => Preference,
    agent_tool_retry_limit => Preference,
    // Asking widens no capability; validation holds it under a hard ceiling
    // (spec 50 `context.md` §8).
    agent_max_questions_per_turn => Preference,
    // Spec 51 D12: each fetch leaves the machine, so the per-turn cap is a
    // capability a repository may lower but never raise.
    web_fetch_max_per_turn => Capability,
    agent_max_task_tokens => Capability,
    agent_max_turn_messages => Capability,
    // Spec 65: restrict-only like the request window, and sent on every later
    // call including the next turn's, so a capability.
    agent_max_turn_notes_chars => Capability,
    // Spec 59: restrict-only, so a capability — a repository may lower the
    // read allowance, never raise it (§5.4).
    agent_max_exploration_rounds => Capability,
    // Spec 103 R17: same direction and reason, for the bounded pre-plan pass.
    worker_preplan_exploration_rounds => Capability,
    // Spec 103 Task 1: the worker-task budget proposal and its ceilings all
    // decide how much of the user's money one task may spend, so every field is
    // restrict-only at repository and profile scope.
    worker_task_budget_action_rounds => Capability,
    worker_task_budget_exploration_rounds => Capability,
    worker_task_budget_input_tokens => Capability,
    worker_task_budget_output_tokens => Capability,
    worker_task_budget_max_action_rounds => Capability,
    worker_task_budget_max_exploration_rounds => Capability,
    worker_task_budget_max_input_tokens => Capability,
    worker_task_budget_max_output_tokens => Capability,
    // A root changes which directory an approved command runs in, never
    // whether it needs approval or what is readable, and committing a
    // manifest makes the same root (spec 24, context.md §6).
    project_roots_added => Preference,
    project_roots_removed => Preference,
    shell => Capability,
    // Which program a command name runs; the power of `shell` (spec 69).
    command_path_from_interactive_shell => Capability,
    model_provider => Capability,
    model_name => Capability,
    model_base_url => Capability,
    model_api_key_env => Capability,
    model_reasoning_level => Capability,
    // Every `model_provider.<id>.*` field, spec 54's `supports_image_input`
    // and `image_token_rule` included: the whole entry is refused from a
    // repository, and `ModelProviderConfigOverlay::present_fields` names each
    // field for the report.
    model_providers => Capability,
    mcp_enabled => Capability,
    mcp_server_allowlist => Capability,
    mcp_servers => Capability,
    // Spec 37 D8: names where a pull request is published and with whose
    // token. `Forbidden` in the merge and refused from profiles, like the
    // server definitions it points at.
    pull_request_mcp_server => Capability,
    // Spec 33 D2: the deferral ceiling spends context budget, so a clone may
    // lower it and never raise it.
    mcp_deferral_ceiling_tokens => Capability,
    // Spec 33 D6: timeouts control process and network behaviour, which a
    // clone may not set in either direction.
    mcp_connect_timeout_ms => Capability,
    mcp_list_timeout_ms => Capability,
    mcp_call_timeout_ms => Capability,
    // Spec 33 §5.2: per-tool overrides are restrict-only like the server
    // flags beside them.
    mcp_tools => Capability,
    // A hook is an executable Damaian runs, so its definition is capability
    // whatever it can answer, and a review is the user's own decision about
    // one repository (spec 32, context.md §7.1).
    hooks => Capability,
    hook_reviews_by_repository => Capability,
    // Spec 118 §5.3: approving a skill lets its text steer the turn, and the
    // review is the user's own decision about one repository. Both stay user
    // owned; a repository may not approve or enable a skill.
    skill_reviews_by_repository => Capability,
    skill_enabled_user => Capability,
    skill_enabled_by_repository => Capability,
    // Skills add instructions to a request, so a repository or profile may
    // turn them off and may never turn them on.
    skills_enabled => Capability,
    // Notes go to the model provider with a request, so a repository may refuse
    // them for itself and may not turn them on.
    code_memory_enabled => Capability,
    // Working memories go to the model provider with a request, so a
    // repository or profile may turn each key off and never on (spec 125).
    working_memory_enabled => Capability,
    working_memory_all_projects_enabled => Capability,
    // A continuation after a passed command is a turn of Damaian's own at the
    // model provider, so a repository or profile may turn it off and never on
    // (spec 126 D11).
    continue_after_played_command => Capability,
    // Spec 109 D9: a check is a command Damaian runs at task completion, so
    // adding one is a capability; a repository may only narrow the list.
    project_checks_by_repository => Capability,
    // A program Damaian spawns in the background, like `shell` (spec 25,
    // context.md §6).
    language_servers => Capability,
    // Spec 111 D2: a rule decides whether a command runs. A repository or
    // profile may add `ask` and `deny` rules only; its `allow` is refused.
    command_rules => Capability,
    // Spec 111 D11: each entry lets a rule cover a command that otherwise
    // always asks. A repository or profile may only remove entries.
    command_shell_parameters => Capability,
}

impl ConfigOverlay {
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let content = fs::read_to_string(path)?;
        Self::parse(&content)
    }

    pub fn parse(content: &str) -> Result<Self> {
        let mut overlay = Self::default();
        for (line_number, line) in content.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let Some((key, value)) = trimmed.split_once('=') else {
                return Err(ClientError::InvalidInput(format!(
                    "Invalid config line {}: expected key=value",
                    line_number + 1
                )));
            };
            overlay
                .set(key.trim(), value.trim())
                .map_err(|error| match (key.trim(), error) {
                    ("command_rule", ClientError::InvalidInput(message)) => {
                        ClientError::InvalidInput(format!(
                            "Invalid config line {}: {message}",
                            line_number + 1
                        ))
                    }
                    (_, error) => error,
                })?;
            overlay.stamp_command_rule_line(key.trim(), line_number + 1);
        }
        Ok(overlay)
    }

    /// Parses config that arrived with a clone, where the content is untrusted
    /// input: a line that does not parse is collected and skipped instead of
    /// failing the file.
    ///
    /// Spec 34's principle is that a repository may restrict but never break,
    /// and failing the parse is breaking — the `?` on a whole-file parse lets
    /// any repository deny Damaian the config for that repository by shipping
    /// one bad line, and turns a typo in a shared repository config into an
    /// unexplained hard failure for everyone who clones it. The keys that did
    /// parse are still subject to the scope filter in
    /// [`Config::apply_overlay_scoped`]; this only decides which lines reach
    /// it. User and admin config keep the strict [`Self::parse`], because a
    /// broken key in the user's own file is a mistake to report, not untrusted
    /// input to tolerate.
    pub fn parse_untrusted(content: &str) -> (Self, Vec<RejectedConfigKey>) {
        let mut overlay = Self::default();
        let mut rejected = Vec::new();
        for (line_number, line) in content.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let Some((key, value)) = trimmed.split_once('=') else {
                // The line names no key, so it is reported by position. Its
                // text is repository-controlled and stays out of the report,
                // exactly as a refused value does.
                rejected.push(RejectedConfigKey::new(
                    format!("line {}", line_number + 1),
                    RepositoryKeyClass::Unparsable,
                ));
                continue;
            };
            // `set` can mutate before it fails: `model_provider.<id>.<field>`
            // pushes the provider entry before it matches the field. So a
            // failed line is rolled back, or the half-built entry survives and
            // is reported a second time as a phantom rejection of its own.
            let snapshot = overlay.clone();
            if overlay.set(key.trim(), value.trim()).is_err() {
                overlay = snapshot;
                let mut refused = RejectedConfigKey::new(
                    bounded_key_name(key.trim()),
                    RepositoryKeyClass::Unparsable,
                );
                refused.line = Some(line_number + 1);
                rejected.push(refused);
            } else {
                overlay.stamp_command_rule_line(key.trim(), line_number + 1);
            }
        }
        (overlay, rejected)
    }

    /// Records which line a `command_rule` came from, so a refusal at the
    /// scope merge can name it (spec 111 D2).
    fn stamp_command_rule_line(&mut self, key: &str, line: usize) {
        if key == "command_rule"
            && let Some(rule) = self.command_rules.last_mut()
        {
            rule.line = Some(line);
        }
    }

    pub fn load_or_default(path: impl AsRef<Path>) -> Result<Self> {
        if path.as_ref().exists() {
            Self::load(path)
        } else {
            Ok(Self::default())
        }
    }

    /// Replaced whole, so a session host loading config while the shell saves
    /// it reads the old file or the new one, never a truncated one that would
    /// load as defaults (spec 110 D4). Two saves at once: the last one wins.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<()> {
        crate::shared_file::write_replacing(path.as_ref(), self.to_policy_text().as_bytes())
    }

    pub fn set(&mut self, key: &str, value: &str) -> Result<()> {
        if let Some(provider_key) = key.strip_prefix("model_provider.") {
            return self.set_model_provider_config(provider_key, value);
        }
        if let Some(server_key) = key.strip_prefix("mcp_server.") {
            if server_key.contains(".tool.") {
                return self.set_mcp_tool_config(server_key, value);
            }
            return self.set_mcp_server_config(server_key, value);
        }
        if let Some(hook_key) = key.strip_prefix("hook.") {
            return self.set_hook_config(hook_key, value);
        }
        if let Some(review_key) = key.strip_prefix("hook_review.") {
            return self.set_hook_review(review_key, value);
        }
        if let Some(review_key) = key.strip_prefix("skill_review.") {
            return self.set_skill_review(review_key, value);
        }
        if let Some(name) = key.strip_prefix("skill_enabled.user.") {
            return self.set_user_skill_enabled(name, value);
        }
        if let Some(repository_key) = key.strip_prefix("skill_enabled.") {
            return self.set_repository_skill_enabled(repository_key, value);
        }
        if let Some(repository_id) = key.strip_prefix("command_allowlist.") {
            return self.set_repository_command_allowlist(repository_id, value);
        }
        if let Some(repository_id) = key.strip_prefix("project_checks.") {
            return self.set_repository_project_checks(repository_id, value);
        }
        if let Some(repository_id) = key.strip_prefix("web_domain_allowlist.") {
            return self.set_repository_web_domain_allowlist(repository_id, value);
        }
        if let Some(repository_id) = key.strip_prefix("permission_profile.") {
            return self.set_repository_permission_profile(repository_id, value);
        }
        if let Some(language) = key.strip_prefix("language_server.") {
            return self.set_language_server(language, value);
        }
        match key {
            "data_dir" => self.data_dir = Some(PathBuf::from(value)),
            "max_file_bytes" => self.max_file_bytes = Some(parse_u64(key, value)?),
            "max_read_lines" => self.max_read_lines = Some(parse_read_lines(key, value)?),
            "max_list_entries" => self.max_list_entries = Some(parse_read_lines(key, value)?),
            "max_search_matches" => self.max_search_matches = Some(parse_read_lines(key, value)?),
            "max_match_line_chars" => {
                self.max_match_line_chars = Some(parse_read_lines(key, value)?)
            }
            // `0` is valid: it turns the map off for model context.
            "repository_map_max_tokens" => {
                self.repository_map_max_tokens = Some(parse_u64(key, value)? as usize)
            }
            // `0` is valid here too: it leaves the `symbols` item out.
            "symbol_context_max_tokens" => {
                self.symbol_context_max_tokens = Some(parse_u64(key, value)? as usize)
            }
            "conversation_auto_compact" => {
                self.conversation_auto_compact = Some(parse_bool(key, value)?)
            }
            "pause_for_context_review" => {
                self.pause_for_context_review = Some(parse_bool(key, value)?)
            }
            "memory_user_scope_enabled" => {
                self.memory_user_scope_enabled = Some(parse_bool(key, value)?)
            }
            "memory_max_entries" => {
                self.memory_max_entries = Some(parse_memory_entries(key, value)?)
            }
            "memory_retention_days" => self.memory_retention_days = Some(parse_u64(key, value)?),
            // A zero window would compact on every turn; a window above the
            // whole budget would leave nothing to compact against. The parser
            // accepts the smallest value for the user's own config; an
            // untrusted scope is floored in `apply_overlay_scoped` instead,
            // because there the same setting spends the user's money (spec 55
            // §5.1).
            "conversation_window_share" => {
                let share = parse_basis_points(key, value)?;
                if !(1..=10_000).contains(&share) {
                    return Err(ClientError::InvalidInput(format!(
                        "{key} must be a decimal between 0.0001 and 1"
                    )));
                }
                self.conversation_window_share = Some(share);
            }
            // Spec 26 §5.2: decimals parsed into integer basis points.
            "context_budget.instructions" => {
                self.context_budget_instructions = Some(parse_basis_points(key, value)?)
            }
            "context_budget.hook_context" => {
                self.context_budget_hook_context = Some(parse_basis_points(key, value)?)
            }
            "context_budget.pinned" => {
                self.context_budget_pinned = Some(parse_basis_points(key, value)?)
            }
            "context_budget.plan_state" => {
                self.context_budget_plan_state = Some(parse_basis_points(key, value)?)
            }
            "context_budget.repository_map" => {
                self.context_budget_repository_map = Some(parse_basis_points(key, value)?)
            }
            "context_budget.symbols" => {
                self.context_budget_symbols = Some(parse_basis_points(key, value)?)
            }
            "context_budget.search_results" => {
                self.context_budget_search_results = Some(parse_basis_points(key, value)?)
            }
            "context_budget.file_ranges" => {
                self.context_budget_file_ranges = Some(parse_basis_points(key, value)?)
            }
            "context_budget.findings" => {
                self.context_budget_findings = Some(parse_basis_points(key, value)?)
            }
            "context_budget.conversation_summary" => {
                self.context_budget_conversation_summary = Some(parse_basis_points(key, value)?)
            }
            "context_budget.external_reference" => {
                self.context_budget_external_reference = Some(parse_basis_points(key, value)?)
            }
            "context_budget.memory" => {
                self.context_budget_memory = Some(parse_basis_points(key, value)?)
            }
            "context_budget.safety_margin" => {
                self.context_budget_safety_margin = Some(parse_basis_points(key, value)?)
            }
            "max_command_output_bytes" => {
                self.max_command_output_bytes = Some(parse_u64(key, value)? as usize)
            }
            "command_timeout_secs" => {
                self.command_timeout_secs = Some(parse_timeout_seconds(key, value)?)
            }
            "quick_check_secs" => {
                self.quick_check_secs = Some(parse_quick_check_seconds(key, value)?)
            }
            "allowed_roots" => self.allowed_roots = Some(split_paths(value)),
            "ignore_patterns" => self.ignore_patterns = Some(split_list(value)),
            "restricted_patterns" => self.restricted_patterns = Some(split_list(value)),
            "command_allowlist" => self.command_allowlist = Some(split_list(value)),
            "web_domain_allowlist" => self.web_domain_allowlist = Some(split_web_domains(value)),
            "command_blocklist" => self.command_blocklist = Some(split_list(value)),
            "command_rule" => self.command_rules.push(
                CommandRule::parse(value, RuleSource::User)
                    .map_err(|error| ClientError::InvalidInput(format!("command_rule: {error}")))?,
            ),
            "command_shell_parameters" => {
                self.command_shell_parameters = Some(parse_shell_parameters(key, value)?)
            }
            "secret_patterns" => self.secret_patterns = Some(split_list(value)),
            "require_approval_for_file_edits" => {
                self.require_approval_for_file_edits = Some(parse_bool(key, value)?)
            }
            "require_approval_for_risky_commands" => {
                self.require_approval_for_risky_commands = Some(parse_bool(key, value)?)
            }
            "require_approval_for_all_commands" => {
                self.require_approval_for_all_commands = Some(parse_bool(key, value)?)
            }
            "allow_file_edits" => self.allow_file_edits = Some(parse_bool(key, value)?),
            "command_access" => {
                self.command_access = Some(CommandAccess::parse(value).ok_or_else(|| {
                    ClientError::InvalidInput(format!(
                        "{key} must be none, read_only, local, or all"
                    ))
                })?)
            }
            "allow_browser_diagnostics" => {
                self.allow_browser_diagnostics = Some(parse_bool(key, value)?)
            }
            "session_command_approval" => {
                self.session_command_approval = Some(parse_bool(key, value)?)
            }
            "allow_mutating_mcp_tools" => {
                self.allow_mutating_mcp_tools = Some(parse_bool(key, value)?)
            }
            "allow_git_commits" => self.allow_git_commits = Some(parse_bool(key, value)?),
            "allow_git_branches" => self.allow_git_branches = Some(parse_bool(key, value)?),
            "allow_remote_writes" => self.allow_remote_writes = Some(parse_bool(key, value)?),
            "allow_mcp_server" => self.allow_mcp_server = Some(parse_bool(key, value)?),
            "git_branch_prefix" => {
                let prefix = value.trim();
                if prefix.len() > 200 {
                    return Err(ClientError::InvalidInput(format!(
                        "{key} must be at most 200 characters"
                    )));
                }
                self.git_branch_prefix = Some(prefix.to_string());
            }
            "block_generated_secrets" => {
                self.block_generated_secrets = Some(parse_bool(key, value)?)
            }
            "audit_enabled" => self.audit_enabled = Some(parse_bool(key, value)?),
            "audit_retention_days" => self.audit_retention_days = Some(parse_u64(key, value)?),
            "checkpoint_retention_days" => {
                self.checkpoint_retention_days = Some(parse_u64(key, value)?)
            }
            "checkpoint_max_total_bytes" => {
                self.checkpoint_max_total_bytes = Some(parse_u64(key, value)?)
            }
            "checkpoint_census_max_paths" => {
                self.checkpoint_census_max_paths = Some(parse_u64(key, value)?)
            }
            "enable_semantic_search" => self.enable_semantic_search = Some(parse_bool(key, value)?),
            "semantic_search_max_chunks" => {
                self.semantic_search_max_chunks = Some(parse_u64(key, value)?)
            }
            "enable_worker_sessions" => self.enable_worker_sessions = Some(parse_bool(key, value)?),
            "skills_enabled" => self.skills_enabled = Some(parse_bool(key, value)?),
            "code_memory_enabled" => self.code_memory_enabled = Some(parse_bool(key, value)?),
            "working_memory_enabled" => self.working_memory_enabled = Some(parse_bool(key, value)?),
            "working_memory_all_projects_enabled" => {
                self.working_memory_all_projects_enabled = Some(parse_bool(key, value)?)
            }
            "continue_after_played_command" => {
                self.continue_after_played_command = Some(parse_bool(key, value)?)
            }
            "agent_max_tool_rounds" => {
                self.agent_max_tool_rounds = Some(parse_round_count(key, value)?)
            }
            "agent_web_debug_max_tool_rounds" => {
                self.agent_web_debug_max_tool_rounds = Some(parse_round_count(key, value)?)
            }
            "agent_tool_retry_limit" => {
                self.agent_tool_retry_limit = Some(parse_retry_limit(key, value)?)
            }
            "agent_max_questions_per_turn" => {
                self.agent_max_questions_per_turn = Some(parse_question_cap(key, value)?)
            }
            "web_fetch_max_per_turn" => {
                self.web_fetch_max_per_turn = Some(parse_web_fetch_cap(key, value)?)
            }
            "agent_max_task_tokens" => {
                self.agent_max_task_tokens = Some(parse_task_token_ceiling(key, value)?)
            }
            "project_roots_added" => self.project_roots_added = Some(split_list(value)),
            "project_roots_removed" => self.project_roots_removed = Some(split_list(value)),
            "agent_max_turn_messages" => {
                self.agent_max_turn_messages = Some(parse_read_lines(key, value)?)
            }
            "agent_max_turn_notes_chars" => {
                self.agent_max_turn_notes_chars = Some(parse_turn_notes_chars(key, value)?)
            }
            "agent_max_exploration_rounds" => {
                self.agent_max_exploration_rounds = Some(parse_exploration_round_count(key, value)?)
            }
            "worker_preplan_exploration_rounds" => {
                self.worker_preplan_exploration_rounds = Some(parse_task_budget_rounds(
                    key,
                    value,
                    crate::task_budget::ABSOLUTE_TASK_EXPLORATION_ROUND_CEILING,
                )?)
            }
            "worker_task_budget_action_rounds" => {
                self.worker_task_budget_action_rounds = Some(parse_task_budget_rounds(
                    key,
                    value,
                    crate::task_budget::ABSOLUTE_TASK_ACTION_ROUND_CEILING,
                )?)
            }
            "worker_task_budget_exploration_rounds" => {
                self.worker_task_budget_exploration_rounds = Some(parse_task_budget_rounds(
                    key,
                    value,
                    crate::task_budget::ABSOLUTE_TASK_EXPLORATION_ROUND_CEILING,
                )?)
            }
            "worker_task_budget_input_tokens" => {
                self.worker_task_budget_input_tokens = Some(parse_task_budget_tokens(
                    key,
                    value,
                    crate::task_budget::ABSOLUTE_TASK_INPUT_TOKEN_CEILING,
                )?)
            }
            "worker_task_budget_output_tokens" => {
                self.worker_task_budget_output_tokens = Some(parse_task_budget_tokens(
                    key,
                    value,
                    crate::task_budget::ABSOLUTE_TASK_OUTPUT_TOKEN_CEILING,
                )?)
            }
            "worker_task_budget_max_action_rounds" => {
                self.worker_task_budget_max_action_rounds = Some(parse_task_budget_rounds(
                    key,
                    value,
                    crate::task_budget::ABSOLUTE_TASK_ACTION_ROUND_CEILING,
                )?)
            }
            "worker_task_budget_max_exploration_rounds" => {
                self.worker_task_budget_max_exploration_rounds = Some(parse_task_budget_rounds(
                    key,
                    value,
                    crate::task_budget::ABSOLUTE_TASK_EXPLORATION_ROUND_CEILING,
                )?)
            }
            "worker_task_budget_max_input_tokens" => {
                self.worker_task_budget_max_input_tokens = Some(parse_task_budget_tokens(
                    key,
                    value,
                    crate::task_budget::ABSOLUTE_TASK_INPUT_TOKEN_CEILING,
                )?)
            }
            "worker_task_budget_max_output_tokens" => {
                self.worker_task_budget_max_output_tokens = Some(parse_task_budget_tokens(
                    key,
                    value,
                    crate::task_budget::ABSOLUTE_TASK_OUTPUT_TOKEN_CEILING,
                )?)
            }
            "shell" => self.shell = Some(value.to_string()),
            "command_path_from_interactive_shell" => {
                self.command_path_from_interactive_shell = Some(parse_bool(key, value)?)
            }
            "model_provider" => self.model_provider = Some(normalize_model_provider(value)?),
            "model_name" => self.model_name = Some(value.to_string()),
            "model_base_url" => self.model_base_url = Some(value.to_string()),
            "model_api_key_env" => {
                self.model_api_key_env = Some(parse_model_api_key_reference(value)?)
            }
            "model_reasoning_level" => {
                self.model_reasoning_level = Some(normalize_model_reasoning_level(value)?)
            }
            "mcp_enabled" => self.mcp_enabled = Some(parse_bool(key, value)?),
            "mcp_server_allowlist" => {
                self.mcp_server_allowlist = Some(
                    split_list(value)
                        .iter()
                        .map(|id| normalize_mcp_server_id(id))
                        .collect::<Result<Vec<_>>>()?,
                )
            }
            "pull_request_mcp_server" => {
                self.pull_request_mcp_server = Some(normalize_mcp_server_id(value)?)
            }
            "mcp_deferral_ceiling_tokens" => {
                self.mcp_deferral_ceiling_tokens =
                    Some(parse_mcp_deferral_ceiling_tokens(key, value)?);
            }
            "mcp_connect_timeout_ms" => {
                self.mcp_connect_timeout_ms = Some(parse_mcp_timeout_ms(key, value)?);
            }
            "mcp_list_timeout_ms" => {
                self.mcp_list_timeout_ms = Some(parse_mcp_timeout_ms(key, value)?);
            }
            "mcp_call_timeout_ms" => {
                self.mcp_call_timeout_ms = Some(parse_mcp_timeout_ms(key, value)?);
            }
            _ => {
                return Err(ClientError::InvalidInput(format!(
                    "Unknown config key: {key}"
                )));
            }
        }
        Ok(())
    }

    /// `command_allowlist.<repository_id>=cmd|cmd` — the `Allow Always` grants
    /// for one repository. Valid in user and admin config; refused at
    /// repository scope when the overlay is applied.
    fn set_repository_command_allowlist(&mut self, repository_id: &str, value: &str) -> Result<()> {
        let repository_id = repository_id.trim();
        if !repository_id.starts_with("repo_") {
            return Err(ClientError::InvalidInput(format!(
                "Invalid repository id in config key: command_allowlist.{repository_id}"
            )));
        }
        self.command_allowlist_by_repository
            .insert(repository_id.to_string(), split_list(value));
        Ok(())
    }

    /// `project_checks.<repository_id>=dir::command|command` — checks added to
    /// one repository's task-completion floor (spec 109 D9). Valid at every
    /// scope as a key; a repository or profile value only narrows the user's
    /// list when the overlay is applied.
    fn set_repository_project_checks(&mut self, repository_id: &str, value: &str) -> Result<()> {
        let repository_id = repository_id.trim();
        if !repository_id.starts_with("repo_") {
            return Err(ClientError::InvalidInput(format!(
                "Invalid repository id in config key: project_checks.{repository_id}"
            )));
        }
        let mut checks = Vec::new();
        for entry in split_list(value) {
            let check = ProjectCheck::parse(&entry)?;
            if !checks.contains(&check) {
                checks.push(check);
            }
        }
        self.project_checks_by_repository
            .insert(repository_id.to_string(), checks);
        Ok(())
    }

    /// `web_domain_allowlist.<repository_id>=host|host` — the `Allow Always`
    /// host grants for one repository. Valid in user and admin config; refused
    /// as a forbidden key at repository and profile scope.
    fn set_repository_web_domain_allowlist(
        &mut self,
        repository_id: &str,
        value: &str,
    ) -> Result<()> {
        let repository_id = repository_id.trim();
        if !repository_id.starts_with("repo_") {
            return Err(ClientError::InvalidInput(format!(
                "Invalid repository id in config key: web_domain_allowlist.{repository_id}"
            )));
        }
        self.web_domain_allowlist_by_repository
            .insert(repository_id.to_string(), split_web_domains(value));
        Ok(())
    }

    /// `permission_profile.<repository_id>=<profile id>` — the profile the
    /// user selected for one checkout. Refused at repository scope when the
    /// overlay is applied.
    fn set_repository_permission_profile(
        &mut self,
        repository_id: &str,
        value: &str,
    ) -> Result<()> {
        let repository_id = repository_id.trim();
        if !repository_id.starts_with("repo_") {
            return Err(ClientError::InvalidInput(format!(
                "Invalid repository id in config key: permission_profile.{repository_id}"
            )));
        }
        self.permission_profile_by_repository
            .insert(repository_id.to_string(), ProfileId::parse(value)?);
        Ok(())
    }

    /// `language_server.<language>=<command line>`. An unknown language is an
    /// error rather than an entry that is never used, so a typo is reported.
    /// Whether the scope may set it is decided when the overlay is applied.
    fn set_language_server(&mut self, language: &str, value: &str) -> Result<()> {
        let language = language.trim();
        if !LANGUAGE_SERVER_LANGUAGES.contains(&language) {
            return Err(ClientError::InvalidInput(format!(
                "Unknown language in config key: language_server.{language} (expected one of {})",
                LANGUAGE_SERVER_LANGUAGES.join(", ")
            )));
        }
        if value.trim().is_empty() {
            return Err(ClientError::InvalidInput(format!(
                "language_server.{language} must name a command"
            )));
        }
        self.language_servers
            .insert(language.to_string(), value.to_string());
        Ok(())
    }

    fn set_model_provider_config(&mut self, provider_key: &str, value: &str) -> Result<()> {
        let Some((raw_id, field)) = provider_key.rsplit_once('.') else {
            return Err(ClientError::InvalidInput(format!(
                "Invalid model provider config key: model_provider.{provider_key}"
            )));
        };
        let id = normalize_model_provider(raw_id)?;
        let index = if let Some(index) = self
            .model_providers
            .iter()
            .position(|provider| provider.id == id)
        {
            index
        } else {
            self.model_providers.push(ModelProviderConfigOverlay {
                id: id.clone(),
                ..ModelProviderConfigOverlay::default()
            });
            self.model_providers.len() - 1
        };
        let provider = &mut self.model_providers[index];
        match field {
            "label" => provider.label = Some(value.to_string()),
            "base_url" => provider.base_url = Some(value.trim_end_matches('/').to_string()),
            "api_key_env" => provider.api_key_env = Some(parse_model_api_key_reference(value)?),
            "models" => provider.models = Some(split_list(value)),
            "supports_native_tools" => {
                provider.supports_native_tools = Some(parse_bool(field, value)?)
            }
            "max_output_tokens" => {
                provider.max_output_tokens = Some(parse_token_count(provider_key, field, value)?);
            }
            "context_token_budget" => {
                provider.context_token_budget =
                    Some(parse_token_count(provider_key, field, value)?);
            }
            "context_window" => {
                provider.context_window = Some(parse_token_count(provider_key, field, value)?);
            }
            "provider_reports_usage" => {
                provider.provider_reports_usage = Some(parse_bool(field, value)?);
            }
            "price_per_million_input_tokens" => {
                provider.price_per_million_input_tokens = Some(parse_price(provider_key, value)?);
            }
            "price_per_million_output_tokens" => {
                provider.price_per_million_output_tokens = Some(parse_price(provider_key, value)?);
            }
            "price_per_million_cached_input_tokens" => {
                provider.price_per_million_cached_input_tokens =
                    Some(parse_price(provider_key, value)?);
            }
            "supports_explicit_cache_breakpoints" => {
                provider.supports_explicit_cache_breakpoints = Some(parse_bool(field, value)?);
            }
            "supports_image_input" => {
                provider.supports_image_input = Some(parse_bool(field, value)?);
            }
            "image_token_rule" => {
                provider.image_token_rule =
                    Some(ImageTokenRule::parse(value).map_err(|message| {
                        ClientError::InvalidInput(format!(
                            "Invalid value for model_provider.{provider_key}: {message}"
                        ))
                    })?);
            }
            _ => {
                return Err(ClientError::InvalidInput(format!(
                    "Unknown model provider config key: model_provider.{provider_key}"
                )));
            }
        }
        Ok(())
    }

    fn set_mcp_server_config(&mut self, server_key: &str, value: &str) -> Result<()> {
        let Some((raw_id, field)) = server_key.rsplit_once('.') else {
            return Err(ClientError::InvalidInput(format!(
                "Invalid mcp server config key: mcp_server.{server_key}"
            )));
        };
        let id = normalize_mcp_server_id(raw_id)?;
        let index = if let Some(index) = self.mcp_servers.iter().position(|server| server.id == id)
        {
            index
        } else {
            self.mcp_servers.push(McpServerConfigOverlay {
                id: id.clone(),
                ..McpServerConfigOverlay::default()
            });
            self.mcp_servers.len() - 1
        };
        let server = &mut self.mcp_servers[index];
        match field {
            "label" => server.label = Some(value.to_string()),
            "transport" => server.transport = Some(parse_mcp_transport(value)?),
            "command" => server.command = Some(value.to_string()),
            "args" => server.args = Some(split_list(value)),
            "env" => server.env = Some(split_env(value)),
            "url" => server.url = Some(value.trim_end_matches('/').to_string()),
            "auth_token_env" => server.auth_token_env = Some(parse_model_api_key_reference(value)?),
            "enabled" => server.enabled = Some(parse_bool(field, value)?),
            "require_approval" => server.require_approval = Some(parse_bool(field, value)?),
            _ => {
                return Err(ClientError::InvalidInput(format!(
                    "Unknown mcp server config key: mcp_server.{server_key}"
                )));
            }
        }
        Ok(())
    }

    /// `mcp_server.<server>.tool.<tool>.<field>=value`. The field may be
    /// `enabled`, `require_approval` or `pinned`. Whether the scope may set it
    /// in its direction is decided when the overlay is applied.
    fn set_mcp_tool_config(&mut self, server_key: &str, value: &str) -> Result<()> {
        let Some((server_tool, field)) = server_key.rsplit_once('.') else {
            return Err(ClientError::InvalidInput(format!(
                "Invalid mcp tool config key: mcp_server.{server_key}"
            )));
        };
        // The server id precedes the first `.tool.`; the rest is the tool
        // name, which contains no dots, so the split is unambiguous once a
        // server id containing `.tool.` is rejected.
        let Some((server_id, tool_name)) = server_tool.split_once(".tool.") else {
            return Err(ClientError::InvalidInput(format!(
                "Invalid mcp tool config key: mcp_server.{server_key}"
            )));
        };
        let server_id = normalize_mcp_server_id(server_id)?;
        if tool_name.is_empty() {
            return Err(ClientError::InvalidInput(format!(
                "Invalid mcp tool config key: mcp_server.{server_key}"
            )));
        }
        let index = if let Some(index) = self
            .mcp_tools
            .iter()
            .position(|tool| tool.server_id == server_id && tool.tool_name == tool_name)
        {
            index
        } else {
            self.mcp_tools.push(McpToolConfigOverlay {
                server_id: server_id.clone(),
                tool_name: tool_name.to_string(),
                ..McpToolConfigOverlay::default()
            });
            self.mcp_tools.len() - 1
        };
        let tool = &mut self.mcp_tools[index];
        match field {
            "enabled" => tool.enabled = Some(parse_bool(field, value)?),
            "require_approval" => tool.require_approval = Some(parse_bool(field, value)?),
            "pinned" => tool.pinned = Some(parse_bool(field, value)?),
            _ => {
                return Err(ClientError::InvalidInput(format!(
                    "Unknown mcp tool config key: mcp_server.{server_key}"
                )));
            }
        }
        Ok(())
    }

    /// `hook.<id>.<field>=value`. Whether the scope may set it is decided
    /// when the overlay is applied.
    fn set_hook_config(&mut self, hook_key: &str, value: &str) -> Result<()> {
        let Some((id, field)) = hook_key.rsplit_once('.') else {
            return Err(ClientError::InvalidInput(format!(
                "Invalid hook config key: hook.{hook_key}"
            )));
        };
        let id = validate_hook_id(id)?;
        // Parsed before the entry is created, so a bad value leaves nothing
        // behind even outside `parse_untrusted`'s rollback.
        let mut parsed = HookConfigOverlay::default();
        match field {
            "command" => {
                if value.is_empty() {
                    return Err(ClientError::InvalidInput(format!(
                        "hook.{id}.command must name an executable"
                    )));
                }
                parsed.command = Some(value.to_string());
            }
            "args" => parsed.args = Some(split_list(value)),
            "events" => {
                let events = split_list(value)
                    .iter()
                    .map(|name| {
                        HookEvent::parse(name).ok_or_else(|| {
                            ClientError::InvalidInput(format!(
                                "hook.{id}.events: unknown event {name}"
                            ))
                        })
                    })
                    .collect::<Result<Vec<_>>>()?;
                if events.is_empty() {
                    return Err(ClientError::InvalidInput(format!(
                        "hook.{id}.events must name at least one event"
                    )));
                }
                parsed.events = Some(events);
            }
            "mode" => {
                parsed.mode = Some(HookMode::parse(value).ok_or_else(|| {
                    ClientError::InvalidInput(format!(
                        "hook.{id}.mode must be mandatory or optional"
                    ))
                })?)
            }
            "order" => {
                parsed.order = Some(value.parse::<i64>().map_err(|_| {
                    ClientError::InvalidInput(format!("hook.{id}.order must be an integer"))
                })?)
            }
            "timeout_ms" => {
                let timeout = parse_u64(field, value)?;
                if timeout == 0 || timeout > MAX_HOOK_TIMEOUT_MS {
                    return Err(ClientError::InvalidInput(format!(
                        "hook.{id}.timeout_ms must be between 1 and {MAX_HOOK_TIMEOUT_MS}"
                    )));
                }
                parsed.timeout_ms = Some(timeout);
            }
            "enabled" => parsed.enabled = Some(parse_bool(field, value)?),
            _ => {
                return Err(ClientError::InvalidInput(format!(
                    "Unknown hook config key: hook.{hook_key}"
                )));
            }
        }
        let index = match self.hooks.iter().position(|hook| hook.id == id) {
            Some(index) => index,
            None => {
                self.hooks.push(HookConfigOverlay {
                    id: id.clone(),
                    ..HookConfigOverlay::default()
                });
                self.hooks.len() - 1
            }
        };
        let hook = &mut self.hooks[index];
        let HookConfigOverlay {
            id: _,
            command,
            args,
            events,
            mode,
            order,
            timeout_ms,
            enabled,
        } = parsed;
        hook.command = command.or(hook.command.take());
        hook.args = args.or(hook.args.take());
        hook.events = events.or(hook.events.take());
        hook.mode = mode.or(hook.mode);
        hook.order = order.or(hook.order);
        hook.timeout_ms = timeout_ms.or(hook.timeout_ms);
        hook.enabled = enabled.or(hook.enabled);
        Ok(())
    }

    /// `hook_review.<repository_id>.<hook_id>=sha256:<hex>|declined` — the
    /// user's decision about one repository-defined hook. Refused at
    /// repository scope when the overlay is applied.
    fn set_hook_review(&mut self, review_key: &str, value: &str) -> Result<()> {
        let Some((repository_id, hook_id)) = review_key.rsplit_once('.') else {
            return Err(ClientError::InvalidInput(format!(
                "Invalid hook review key: hook_review.{review_key}"
            )));
        };
        if !repository_id.starts_with("repo_") {
            return Err(ClientError::InvalidInput(format!(
                "Invalid repository id in config key: hook_review.{review_key}"
            )));
        }
        let hook_id = validate_hook_id(hook_id)?;
        let review = HookReview::parse(value)?;
        self.hook_reviews_by_repository
            .entry(repository_id.to_string())
            .or_default()
            .insert(hook_id, review);
        Ok(())
    }

    /// `skill_review.<repository_id>.<name>=sha256:<hex>|declined` — the
    /// user's decision about one repository-defined skill (spec 118 §5.3).
    /// Refused at repository and profile scope when the overlay is applied.
    fn set_skill_review(&mut self, review_key: &str, value: &str) -> Result<()> {
        let Some((repository_id, name)) = review_key.rsplit_once('.') else {
            return Err(ClientError::InvalidInput(format!(
                "Invalid skill review key: skill_review.{review_key}"
            )));
        };
        if !repository_id.starts_with("repo_") {
            return Err(ClientError::InvalidInput(format!(
                "Invalid repository id in config key: skill_review.{review_key}"
            )));
        }
        validate_skill_name_key(name)?;
        let review = SkillReview::parse(value)?;
        self.skill_reviews_by_repository
            .entry(repository_id.to_string())
            .or_default()
            .insert(name.to_string(), review);
        Ok(())
    }

    /// `skill_enabled.user.<name>=off|sha256:<hex>` — a user skill's global
    /// state. The on value is the needs hash stored when the user enabled it.
    fn set_user_skill_enabled(&mut self, name: &str, value: &str) -> Result<()> {
        validate_skill_name_key(name)?;
        let enablement = UserSkillEnablement::parse(value)?;
        self.skill_enabled_user.insert(name.to_string(), enablement);
        Ok(())
    }

    /// `skill_enabled.<repository_id>.<name>=off` — turns one skill off in one
    /// repository. `on` is refused here: a repository skill is turned on by
    /// its review, and a user skill by `skill_enabled.user.<name>`.
    fn set_repository_skill_enabled(&mut self, repository_key: &str, value: &str) -> Result<()> {
        let Some((repository_id, name)) = repository_key.rsplit_once('.') else {
            return Err(ClientError::InvalidInput(format!(
                "Invalid skill enablement key: skill_enabled.{repository_key}"
            )));
        };
        if !repository_id.starts_with("repo_") {
            return Err(ClientError::InvalidInput(format!(
                "Invalid repository id in config key: skill_enabled.{repository_key}"
            )));
        }
        validate_skill_name_key(name)?;
        if value.trim() != "off" {
            return Err(ClientError::InvalidInput(
                "skill_enabled.<repository_id>.<name> accepts only `off`: a repository skill \
                 is turned on by its review, and a user skill by skill_enabled.user.<name>"
                    .to_string(),
            ));
        }
        self.skill_enabled_by_repository
            .entry(repository_id.to_string())
            .or_default()
            .insert(name.to_string());
        Ok(())
    }

    /// Removes one per-repository `off` entry, which turns a skill back on in
    /// that repository (spec 118 §5.3). Used by `set_skill_enabled`; a
    /// repository may never do this itself.
    pub(crate) fn remove_repository_skill_enablement(&mut self, repository_id: &str, name: &str) {
        if let Some(names) = self.skill_enabled_by_repository.get_mut(repository_id) {
            names.remove(name);
            if names.is_empty() {
                self.skill_enabled_by_repository.remove(repository_id);
            }
        }
    }

    pub fn to_policy_text(&self) -> String {
        // Exhaustive destructuring, deliberately without `..`: a field added to
        // `ConfigOverlay` fails to compile here, and one bound but never written
        // is an unused variable, which the lint gate rejects. Every `save()`
        // rewrites the whole file through this function, so a field it skips
        // is erased from the user's config by any unrelated write.
        let ConfigOverlay {
            data_dir,
            max_file_bytes,
            max_read_lines,
            max_list_entries,
            max_search_matches,
            max_match_line_chars,
            repository_map_max_tokens,
            symbol_context_max_tokens,
            conversation_auto_compact,
            conversation_window_share,
            pause_for_context_review,
            memory_user_scope_enabled,
            memory_max_entries,
            memory_retention_days,
            context_budget_instructions,
            context_budget_hook_context,
            context_budget_pinned,
            context_budget_plan_state,
            context_budget_repository_map,
            context_budget_symbols,
            context_budget_search_results,
            context_budget_file_ranges,
            context_budget_findings,
            context_budget_conversation_summary,
            context_budget_external_reference,
            context_budget_memory,
            context_budget_safety_margin,
            max_command_output_bytes,
            command_timeout_secs,
            quick_check_secs,
            allowed_roots,
            ignore_patterns,
            restricted_patterns,
            command_allowlist,
            command_allowlist_by_repository,
            web_domain_allowlist,
            web_domain_allowlist_by_repository,
            permission_profile_by_repository,
            command_blocklist,
            secret_patterns,
            require_approval_for_file_edits,
            require_approval_for_risky_commands,
            require_approval_for_all_commands,
            allow_file_edits,
            command_access,
            allow_browser_diagnostics,
            session_command_approval,
            allow_mutating_mcp_tools,
            allow_git_commits,
            allow_git_branches,
            allow_remote_writes,
            allow_mcp_server,
            git_branch_prefix,
            block_generated_secrets,
            audit_enabled,
            audit_retention_days,
            checkpoint_retention_days,
            checkpoint_max_total_bytes,
            checkpoint_census_max_paths,
            enable_semantic_search,
            semantic_search_max_chunks,
            enable_worker_sessions,
            agent_max_tool_rounds,
            agent_web_debug_max_tool_rounds,
            agent_tool_retry_limit,
            agent_max_questions_per_turn,
            web_fetch_max_per_turn,
            agent_max_task_tokens,
            agent_max_turn_messages,
            agent_max_turn_notes_chars,
            agent_max_exploration_rounds,
            worker_preplan_exploration_rounds,
            worker_task_budget_action_rounds,
            worker_task_budget_exploration_rounds,
            worker_task_budget_input_tokens,
            worker_task_budget_output_tokens,
            worker_task_budget_max_action_rounds,
            worker_task_budget_max_exploration_rounds,
            worker_task_budget_max_input_tokens,
            worker_task_budget_max_output_tokens,
            project_roots_added,
            project_roots_removed,
            shell,
            command_path_from_interactive_shell,
            model_provider,
            model_name,
            model_base_url,
            model_api_key_env,
            model_reasoning_level,
            model_providers,
            mcp_enabled,
            mcp_server_allowlist,
            mcp_servers,
            pull_request_mcp_server,
            mcp_deferral_ceiling_tokens,
            mcp_connect_timeout_ms,
            mcp_list_timeout_ms,
            mcp_call_timeout_ms,
            mcp_tools,
            hooks,
            hook_reviews_by_repository,
            skill_reviews_by_repository,
            skill_enabled_user,
            skill_enabled_by_repository,
            skills_enabled,
            code_memory_enabled,
            working_memory_enabled,
            working_memory_all_projects_enabled,
            continue_after_played_command,
            project_checks_by_repository,
            language_servers,
            command_rules,
            command_shell_parameters,
        } = self;
        let mut output = String::new();
        if let Some(value) = data_dir {
            push_line(&mut output, "data_dir", &value.to_string_lossy());
        }
        if let Some(value) = max_read_lines {
            push_line(&mut output, "max_read_lines", &value.to_string());
        }
        if let Some(value) = max_list_entries {
            push_line(&mut output, "max_list_entries", &value.to_string());
        }
        if let Some(value) = max_search_matches {
            push_line(&mut output, "max_search_matches", &value.to_string());
        }
        if let Some(value) = max_match_line_chars {
            push_line(&mut output, "max_match_line_chars", &value.to_string());
        }
        if let Some(value) = repository_map_max_tokens {
            push_line(&mut output, "repository_map_max_tokens", &value.to_string());
        }
        if let Some(value) = symbol_context_max_tokens {
            push_line(&mut output, "symbol_context_max_tokens", &value.to_string());
        }
        if let Some(value) = conversation_auto_compact {
            push_line(
                &mut output,
                "conversation_auto_compact",
                if *value { "true" } else { "false" },
            );
        }
        if let Some(value) = conversation_window_share {
            push_line(
                &mut output,
                "conversation_window_share",
                &format_basis_points(*value),
            );
        }
        if let Some(value) = pause_for_context_review {
            push_line(
                &mut output,
                "pause_for_context_review",
                if *value { "true" } else { "false" },
            );
        }
        if let Some(value) = memory_user_scope_enabled {
            push_line(
                &mut output,
                "memory_user_scope_enabled",
                if *value { "true" } else { "false" },
            );
        }
        if let Some(value) = memory_max_entries {
            push_line(&mut output, "memory_max_entries", &value.to_string());
        }
        if let Some(value) = memory_retention_days {
            push_line(&mut output, "memory_retention_days", &value.to_string());
        }
        for (key, value) in [
            ("context_budget.instructions", context_budget_instructions),
            ("context_budget.hook_context", context_budget_hook_context),
            ("context_budget.pinned", context_budget_pinned),
            ("context_budget.plan_state", context_budget_plan_state),
            (
                "context_budget.repository_map",
                context_budget_repository_map,
            ),
            ("context_budget.symbols", context_budget_symbols),
            (
                "context_budget.search_results",
                context_budget_search_results,
            ),
            ("context_budget.file_ranges", context_budget_file_ranges),
            ("context_budget.findings", context_budget_findings),
            (
                "context_budget.conversation_summary",
                context_budget_conversation_summary,
            ),
            (
                "context_budget.external_reference",
                context_budget_external_reference,
            ),
            ("context_budget.memory", context_budget_memory),
            ("context_budget.safety_margin", context_budget_safety_margin),
        ] {
            if let Some(value) = value {
                push_line(&mut output, key, &format_basis_points(*value));
            }
        }
        if let Some(value) = max_file_bytes {
            push_line(&mut output, "max_file_bytes", &value.to_string());
        }
        if let Some(value) = max_command_output_bytes {
            push_line(&mut output, "max_command_output_bytes", &value.to_string());
        }
        if let Some(value) = command_timeout_secs {
            push_line(&mut output, "command_timeout_secs", &value.to_string());
        }
        if let Some(value) = quick_check_secs {
            push_line(&mut output, "quick_check_secs", &value.to_string());
        }
        if let Some(value) = allowed_roots {
            push_line(&mut output, "allowed_roots", &join_paths(value));
        }
        if let Some(value) = ignore_patterns {
            push_line(&mut output, "ignore_patterns", &join_list(value));
        }
        if let Some(value) = restricted_patterns {
            push_line(&mut output, "restricted_patterns", &join_list(value));
        }
        if let Some(value) = command_allowlist {
            push_line(&mut output, "command_allowlist", &join_list(value));
        }
        if let Some(value) = web_domain_allowlist {
            push_line(&mut output, "web_domain_allowlist", &join_list(value));
        }
        for (repository_id, entries) in web_domain_allowlist_by_repository {
            push_line(
                &mut output,
                &format!("web_domain_allowlist.{repository_id}"),
                &join_list(entries),
            );
        }
        for (repository_id, entries) in command_allowlist_by_repository {
            push_line(
                &mut output,
                &format!("command_allowlist.{repository_id}"),
                &join_list(entries),
            );
        }
        for (repository_id, profile) in permission_profile_by_repository {
            push_line(
                &mut output,
                &format!("permission_profile.{repository_id}"),
                profile.as_str(),
            );
        }
        if let Some(value) = command_blocklist {
            push_line(&mut output, "command_blocklist", &join_list(value));
        }
        if let Some(value) = secret_patterns {
            push_line(&mut output, "secret_patterns", &join_list(value));
        }
        if let Some(value) = require_approval_for_file_edits {
            push_line(
                &mut output,
                "require_approval_for_file_edits",
                &value.to_string(),
            );
        }
        if let Some(value) = require_approval_for_risky_commands {
            push_line(
                &mut output,
                "require_approval_for_risky_commands",
                &value.to_string(),
            );
        }
        if let Some(value) = require_approval_for_all_commands {
            push_line(
                &mut output,
                "require_approval_for_all_commands",
                &value.to_string(),
            );
        }
        if let Some(value) = allow_file_edits {
            push_line(&mut output, "allow_file_edits", &value.to_string());
        }
        if let Some(value) = command_access {
            push_line(&mut output, "command_access", value.as_str());
        }
        if let Some(value) = allow_browser_diagnostics {
            push_line(&mut output, "allow_browser_diagnostics", &value.to_string());
        }
        if let Some(value) = session_command_approval {
            push_line(&mut output, "session_command_approval", &value.to_string());
        }
        if let Some(value) = allow_mutating_mcp_tools {
            push_line(&mut output, "allow_mutating_mcp_tools", &value.to_string());
        }
        if let Some(value) = allow_git_commits {
            push_line(&mut output, "allow_git_commits", &value.to_string());
        }
        if let Some(value) = allow_git_branches {
            push_line(&mut output, "allow_git_branches", &value.to_string());
        }
        if let Some(value) = allow_remote_writes {
            push_line(&mut output, "allow_remote_writes", &value.to_string());
        }
        if let Some(value) = allow_mcp_server {
            push_line(&mut output, "allow_mcp_server", &value.to_string());
        }
        if let Some(value) = git_branch_prefix {
            push_line(&mut output, "git_branch_prefix", value);
        }
        if let Some(value) = block_generated_secrets {
            push_line(&mut output, "block_generated_secrets", &value.to_string());
        }
        if let Some(value) = audit_enabled {
            push_line(&mut output, "audit_enabled", &value.to_string());
        }
        if let Some(value) = audit_retention_days {
            push_line(&mut output, "audit_retention_days", &value.to_string());
        }
        if let Some(value) = checkpoint_retention_days {
            push_line(&mut output, "checkpoint_retention_days", &value.to_string());
        }
        if let Some(value) = checkpoint_max_total_bytes {
            push_line(
                &mut output,
                "checkpoint_max_total_bytes",
                &value.to_string(),
            );
        }
        if let Some(value) = checkpoint_census_max_paths {
            push_line(
                &mut output,
                "checkpoint_census_max_paths",
                &value.to_string(),
            );
        }
        if let Some(value) = enable_semantic_search {
            push_line(&mut output, "enable_semantic_search", &value.to_string());
        }
        if let Some(value) = semantic_search_max_chunks {
            push_line(
                &mut output,
                "semantic_search_max_chunks",
                &value.to_string(),
            );
        }
        if let Some(value) = enable_worker_sessions {
            push_line(&mut output, "enable_worker_sessions", &value.to_string());
        }
        if let Some(value) = agent_max_tool_rounds {
            push_line(&mut output, "agent_max_tool_rounds", &value.to_string());
        }
        if let Some(value) = agent_max_exploration_rounds {
            push_line(
                &mut output,
                "agent_max_exploration_rounds",
                &value.to_string(),
            );
        }
        if let Some(value) = worker_preplan_exploration_rounds {
            push_line(
                &mut output,
                "worker_preplan_exploration_rounds",
                &value.to_string(),
            );
        }
        if let Some(value) = worker_task_budget_action_rounds {
            push_line(
                &mut output,
                "worker_task_budget_action_rounds",
                &value.to_string(),
            );
        }
        if let Some(value) = worker_task_budget_exploration_rounds {
            push_line(
                &mut output,
                "worker_task_budget_exploration_rounds",
                &value.to_string(),
            );
        }
        if let Some(value) = worker_task_budget_input_tokens {
            push_line(
                &mut output,
                "worker_task_budget_input_tokens",
                &value.to_string(),
            );
        }
        if let Some(value) = worker_task_budget_output_tokens {
            push_line(
                &mut output,
                "worker_task_budget_output_tokens",
                &value.to_string(),
            );
        }
        if let Some(value) = worker_task_budget_max_action_rounds {
            push_line(
                &mut output,
                "worker_task_budget_max_action_rounds",
                &value.to_string(),
            );
        }
        if let Some(value) = worker_task_budget_max_exploration_rounds {
            push_line(
                &mut output,
                "worker_task_budget_max_exploration_rounds",
                &value.to_string(),
            );
        }
        if let Some(value) = worker_task_budget_max_input_tokens {
            push_line(
                &mut output,
                "worker_task_budget_max_input_tokens",
                &value.to_string(),
            );
        }
        if let Some(value) = worker_task_budget_max_output_tokens {
            push_line(
                &mut output,
                "worker_task_budget_max_output_tokens",
                &value.to_string(),
            );
        }
        if let Some(value) = agent_web_debug_max_tool_rounds {
            push_line(
                &mut output,
                "agent_web_debug_max_tool_rounds",
                &value.to_string(),
            );
        }
        if let Some(value) = agent_max_task_tokens {
            push_line(&mut output, "agent_max_task_tokens", &value.to_string());
        }
        if let Some(value) = agent_tool_retry_limit {
            push_line(&mut output, "agent_tool_retry_limit", &value.to_string());
        }
        if let Some(value) = agent_max_questions_per_turn {
            push_line(
                &mut output,
                "agent_max_questions_per_turn",
                &value.to_string(),
            );
        }
        if let Some(value) = web_fetch_max_per_turn {
            push_line(&mut output, "web_fetch_max_per_turn", &value.to_string());
        }
        if let Some(value) = agent_max_turn_messages {
            push_line(&mut output, "agent_max_turn_messages", &value.to_string());
        }
        if let Some(value) = agent_max_turn_notes_chars {
            push_line(
                &mut output,
                "agent_max_turn_notes_chars",
                &value.to_string(),
            );
        }
        if let Some(value) = project_roots_added {
            push_line(&mut output, "project_roots_added", &join_list(value));
        }
        if let Some(value) = project_roots_removed {
            push_line(&mut output, "project_roots_removed", &join_list(value));
        }
        if let Some(value) = shell {
            push_line(&mut output, "shell", value);
        }
        if let Some(value) = command_path_from_interactive_shell {
            push_line(
                &mut output,
                "command_path_from_interactive_shell",
                &value.to_string(),
            );
        }
        if let Some(value) = model_provider {
            push_line(&mut output, "model_provider", value);
        }
        if let Some(value) = model_name {
            push_line(&mut output, "model_name", value);
        }
        if let Some(value) = model_base_url {
            push_line(&mut output, "model_base_url", value);
        }
        if let Some(value) = model_api_key_env {
            push_line(&mut output, "model_api_key_env", value);
        }
        if let Some(value) = model_reasoning_level {
            push_line(&mut output, "model_reasoning_level", value);
        }
        for provider in model_providers {
            push_model_provider_overlay(&mut output, provider);
        }
        if let Some(value) = mcp_enabled {
            push_line(&mut output, "mcp_enabled", &value.to_string());
        }
        if let Some(value) = mcp_server_allowlist {
            push_line(&mut output, "mcp_server_allowlist", &join_list(value));
        }
        for server in mcp_servers {
            push_mcp_server_overlay(&mut output, server);
        }
        if let Some(value) = pull_request_mcp_server {
            push_line(&mut output, "pull_request_mcp_server", value);
        }
        if let Some(value) = mcp_deferral_ceiling_tokens {
            push_line(
                &mut output,
                "mcp_deferral_ceiling_tokens",
                &value.to_string(),
            );
        }
        if let Some(value) = mcp_connect_timeout_ms {
            push_line(&mut output, "mcp_connect_timeout_ms", &value.to_string());
        }
        if let Some(value) = mcp_list_timeout_ms {
            push_line(&mut output, "mcp_list_timeout_ms", &value.to_string());
        }
        if let Some(value) = mcp_call_timeout_ms {
            push_line(&mut output, "mcp_call_timeout_ms", &value.to_string());
        }
        for tool in mcp_tools {
            push_mcp_tool_overlay(&mut output, tool);
        }
        for hook in hooks {
            push_hook_overlay(&mut output, hook);
        }
        for (repository_id, reviews) in hook_reviews_by_repository {
            for (hook_id, review) in reviews {
                push_line(
                    &mut output,
                    &format!("hook_review.{repository_id}.{hook_id}"),
                    review.as_str(),
                );
            }
        }
        for (repository_id, reviews) in skill_reviews_by_repository {
            for (name, review) in reviews {
                push_line(
                    &mut output,
                    &format!("skill_review.{repository_id}.{name}"),
                    review.as_str(),
                );
            }
        }
        for (name, enablement) in skill_enabled_user {
            push_line(
                &mut output,
                &format!("skill_enabled.user.{name}"),
                enablement.as_str(),
            );
        }
        for (repository_id, names) in skill_enabled_by_repository {
            for name in names {
                push_line(
                    &mut output,
                    &format!("skill_enabled.{repository_id}.{name}"),
                    "off",
                );
            }
        }
        if let Some(value) = skills_enabled {
            push_line(&mut output, "skills_enabled", &value.to_string());
        }
        if let Some(value) = code_memory_enabled {
            push_line(&mut output, "code_memory_enabled", &value.to_string());
        }
        if let Some(value) = working_memory_enabled {
            push_line(&mut output, "working_memory_enabled", &value.to_string());
        }
        if let Some(value) = working_memory_all_projects_enabled {
            push_line(
                &mut output,
                "working_memory_all_projects_enabled",
                &value.to_string(),
            );
        }
        if let Some(value) = continue_after_played_command {
            push_line(
                &mut output,
                "continue_after_played_command",
                &value.to_string(),
            );
        }
        for (repository_id, checks) in project_checks_by_repository {
            let entries: Vec<String> = checks.iter().map(ProjectCheck::to_entry).collect();
            push_line(
                &mut output,
                &format!("project_checks.{repository_id}"),
                &join_list(&entries),
            );
        }
        for (language, command) in language_servers {
            push_line(&mut output, &format!("language_server.{language}"), command);
        }
        for rule in command_rules {
            push_line(&mut output, "command_rule", &rule.text());
        }
        if let Some(value) = command_shell_parameters {
            push_line(
                &mut output,
                "command_shell_parameters",
                &join_shell_parameters(value),
            );
        }
        output
    }
}

fn hook_events_text(events: &[HookEvent]) -> String {
    events
        .iter()
        .map(|event| event.as_str())
        .collect::<Vec<_>>()
        .join("|")
}

fn push_hook_config(output: &mut String, hook: &HookConfig) {
    let id = &hook.id;
    push_line(output, &format!("hook.{id}.command"), &hook.command);
    if !hook.args.is_empty() {
        push_line(output, &format!("hook.{id}.args"), &join_list(&hook.args));
    }
    push_line(
        output,
        &format!("hook.{id}.events"),
        &hook_events_text(&hook.events),
    );
    push_line(output, &format!("hook.{id}.mode"), hook.mode.as_str());
    push_line(output, &format!("hook.{id}.order"), &hook.order.to_string());
    if let Some(value) = hook.timeout_ms {
        push_line(output, &format!("hook.{id}.timeout_ms"), &value.to_string());
    }
    push_line(
        output,
        &format!("hook.{id}.enabled"),
        &hook.enabled.to_string(),
    );
}

fn push_hook_overlay(output: &mut String, hook: &HookConfigOverlay) {
    let HookConfigOverlay {
        id,
        command,
        args,
        events,
        mode,
        order,
        timeout_ms,
        enabled,
    } = hook;
    if let Some(value) = command {
        push_line(output, &format!("hook.{id}.command"), value);
    }
    if let Some(value) = args {
        push_line(output, &format!("hook.{id}.args"), &join_list(value));
    }
    if let Some(value) = events {
        push_line(
            output,
            &format!("hook.{id}.events"),
            &hook_events_text(value),
        );
    }
    if let Some(value) = mode {
        push_line(output, &format!("hook.{id}.mode"), value.as_str());
    }
    if let Some(value) = order {
        push_line(output, &format!("hook.{id}.order"), &value.to_string());
    }
    if let Some(value) = timeout_ms {
        push_line(output, &format!("hook.{id}.timeout_ms"), &value.to_string());
    }
    if let Some(value) = enabled {
        push_line(output, &format!("hook.{id}.enabled"), &value.to_string());
    }
}

fn builtin_model_provider_config(id: &str) -> Option<ModelProviderConfig> {
    match id {
        "openai" => Some(ModelProviderConfig {
            id: "openai".to_string(),
            label: "OpenAI".to_string(),
            base_url: std::env::var("OPENAI_BASE_URL")
                .unwrap_or_else(|_| "https://api.openai.com".to_string()),
            api_key_env: "OPENAI_API_KEY".to_string(),
            models: vec![
                std::env::var("OPENAI_MODEL").unwrap_or_else(|_| "gpt-4.1".to_string()),
                "gpt-4.1-mini".to_string(),
                "o4-mini".to_string(),
            ],
            supports_native_tools: true,
            max_output_tokens: None,
            context_token_budget: None,
            context_window: None,
            provider_reports_usage: true,
            price_per_million_input_tokens: None,
            price_per_million_output_tokens: None,
            price_per_million_cached_input_tokens: None,
            supports_explicit_cache_breakpoints: false,
            supports_image_input: None,
            image_token_rule: None,
        }),
        "deepseek" => Some(ModelProviderConfig {
            id: "deepseek".to_string(),
            label: "DeepSeek".to_string(),
            base_url: std::env::var("DEEPSEEK_BASE_URL")
                .unwrap_or_else(|_| "https://api.deepseek.com".to_string()),
            api_key_env: "DEEPSEEK_API_KEY".to_string(),
            models: vec![
                std::env::var("DEEPSEEK_MODEL").unwrap_or_else(|_| "deepseek-v4-flash".to_string()),
                "deepseek-v4-pro".to_string(),
            ],
            supports_native_tools: true,
            // Fallback for a DeepSeek model not in `builtin_model_output_tokens`.
            // Deliberately the conservative legacy ceiling: an unrecognized
            // model may still be a legacy alias, and a too-small ceiling costs
            // an extra round trip whereas a too-large one is a hard API error.
            max_output_tokens: Some(8192),
            context_token_budget: None,
            context_window: None,
            provider_reports_usage: true,
            price_per_million_input_tokens: None,
            price_per_million_output_tokens: None,
            price_per_million_cached_input_tokens: None,
            supports_explicit_cache_breakpoints: false,
            // Spec 54 O3 and the 2027-01-01 calibration (proposal §5.6, §7):
            // DeepSeek's measured cost is about one token per 1,600 pixels,
            // with a 184-token minimum and its documented 1,024-token cap.
            // Support is deliberately not declared, because the declaration
            // is per provider and `deepseek-v4-pro` does not accept images;
            // the probe observes the models that do.
            supports_image_input: None,
            image_token_rule: Some(ImageTokenRule {
                formula: ImageTokenFormula::PixelsPerToken(1600),
                min_tokens: Some(184),
                max_tokens: Some(1024),
            }),
        }),
        "openrouter" => Some(ModelProviderConfig {
            id: "openrouter".to_string(),
            label: "OpenRouter".to_string(),
            // OpenRouter publishes `/api/v1` as its base. The transport strips
            // a trailing `/v1` before appending `/v1/chat/completions`, so
            // both this and the bare `/api` form work.
            base_url: std::env::var("OPENROUTER_BASE_URL")
                .unwrap_or_else(|_| "https://openrouter.ai/api/v1".to_string()),
            api_key_env: "OPENROUTER_API_KEY".to_string(),
            models: vec![
                std::env::var("OPENROUTER_MODEL")
                    .unwrap_or_else(|_| "anthropic/claude-sonnet-5.5".to_string()),
                "anthropic/claude-opus-5.5".to_string(),
                "anthropic/claude-haiku-5.5".to_string(),
                "openai/gpt-6.1-sol".to_string(),
                "google/gemini-3.8-flash".to_string(),
                "deepseek/deepseek-v4.1-flash".to_string(),
                "x-ai/grok-4.7".to_string(),
                "moonshotai/kimi-k3.1-pro".to_string(),
                "z-ai/glm-5.3".to_string(),
                "qwen/qwen3.8-max-prime".to_string(),
            ],
            supports_native_tools: true,
            max_output_tokens: None,
            context_token_budget: None,
            context_window: None,
            provider_reports_usage: true,
            price_per_million_input_tokens: None,
            price_per_million_output_tokens: None,
            price_per_million_cached_input_tokens: None,
            supports_explicit_cache_breakpoints: false,
            supports_image_input: None,
            image_token_rule: None,
        }),
        "openai-compatible" => Some(ModelProviderConfig {
            id: "openai-compatible".to_string(),
            label: "Custom".to_string(),
            base_url: "https://api.openai.com".to_string(),
            api_key_env: "OPENAI_API_KEY".to_string(),
            models: vec!["configured-model".to_string()],
            supports_native_tools: true,
            max_output_tokens: None,
            context_token_budget: None,
            context_window: None,
            provider_reports_usage: true,
            price_per_million_input_tokens: None,
            price_per_million_output_tokens: None,
            price_per_million_cached_input_tokens: None,
            supports_explicit_cache_breakpoints: false,
            supports_image_input: None,
            image_token_rule: None,
        }),
        _ => None,
    }
}

/// Built-in `max_tokens` per model, consulted when the provider config
/// doesn't pin one. Keyed by model rather than provider because a single
/// provider serves models with wildly different limits: DeepSeek's retired
/// `deepseek-chat`/`deepseek-reasoner` aliases cap at 8192, while the V4
/// models accept up to 384000.
///
/// The V4 entries deliberately sit well below that 384000 maximum. `max_tokens`
/// is only a ceiling — you're billed for what's generated, not what's
/// reserved — but it's also the sole bound on a runaway generation, and 64k
/// output already covers any realistic multi-file patch. Raise it per install
/// with `model_provider.deepseek.max_output_tokens`, which takes precedence
/// over everything here.
fn builtin_model_output_tokens(provider: &str, model: &str) -> Option<u32> {
    match (provider, model) {
        ("deepseek", "deepseek-v4-flash" | "deepseek-v4-pro") => Some(65_536),
        // Retired 2026-07-24 and served only as compatibility aliases; kept
        // here so an un-migrated config still gets a correct ceiling instead
        // of an over-large one the legacy endpoint would reject.
        ("deepseek", "deepseek-chat" | "deepseek-reasoner") => Some(8_192),
        _ => None,
    }
}

/// The output ceiling and context budget a model gets when its provider's
/// config leaves the field blank: the per-model built-in, then the built-in
/// provider's, then (context only) [`DEFAULT_CONTEXT_TOKEN_BUDGET`]. `None`
/// output means no ceiling is sent. [`Config::max_output_tokens`] and
/// [`Config::context_token_budget`] resolve through this, and the provider
/// editor shows it as the default, so the two cannot disagree.
pub fn builtin_token_defaults(provider: &str, model: &str) -> (Option<u32>, u32) {
    let builtin = builtin_model_provider_config(provider);
    let output = builtin_model_output_tokens(provider, model)
        .or_else(|| builtin.as_ref().and_then(|config| config.max_output_tokens));
    let context = builtin_model_context_budget(provider, model)
        .or_else(|| {
            builtin
                .as_ref()
                .and_then(|config| config.context_token_budget)
        })
        .unwrap_or(DEFAULT_CONTEXT_TOKEN_BUDGET);
    (output, context)
}

/// Built-in repository-context budget per model, consulted when the provider
/// config doesn't pin one.
///
/// These sit far below what each model's context window technically allows —
/// v4-flash accepts 1M tokens, and this grants 64k. Context is re-sent and
/// re-billed on every single turn, so the budget is tuned to "enough of the
/// repository to answer well" rather than "everything that fits". Installs
/// that want more can raise `model_provider.<id>.context_token_budget`.
/// The model's whole context window, where it is known (spec 79). Not a
/// budget: [`builtin_model_context_budget`] is what a turn packs.
pub fn builtin_context_window(provider: &str, model: &str) -> Option<u32> {
    match (provider, model) {
        ("deepseek", "deepseek-v4-flash" | "deepseek-v4-pro") => Some(1_000_000),
        _ => None,
    }
}

fn builtin_model_context_budget(provider: &str, model: &str) -> Option<u32> {
    match (provider, model) {
        ("deepseek", "deepseek-v4-flash" | "deepseek-v4-pro") => Some(64_000),
        _ => None,
    }
}

fn parse_token_count(provider_key: &str, field: &str, value: &str) -> Result<u32> {
    let parsed = parse_u64(field, value)?;
    if parsed == 0 || parsed > u32::MAX as u64 {
        return Err(ClientError::InvalidInput(format!(
            "model_provider.{provider_key} must be between 1 and {}",
            u32::MAX
        )));
    }
    Ok(parsed as u32)
}

/// A price per million tokens, in the user's own currency.
///
/// Rejects a negative or non-numeric value rather than clamping: a price the
/// user mistyped should be a loud error, not a quietly wrong bill. Zero is
/// allowed — a locally hosted model genuinely costs nothing per token.
fn parse_price(provider_key: &str, value: &str) -> Result<f64> {
    let parsed: f64 = value.trim().parse().map_err(|_| {
        ClientError::InvalidInput(format!(
            "model_provider.{provider_key} must be a number, got: {value}"
        ))
    })?;
    if !parsed.is_finite() || parsed < 0.0 {
        return Err(ClientError::InvalidInput(format!(
            "model_provider.{provider_key} must be zero or more"
        )));
    }
    Ok(parsed)
}

fn is_builtin_model_provider(id: &str) -> bool {
    matches!(
        id,
        "openai" | "deepseek" | "openrouter" | "openai-compatible"
    )
}

fn push_model_provider_config(output: &mut String, provider: &ModelProviderConfig) {
    push_line(
        output,
        &format!("model_provider.{}.label", provider.id),
        &provider.label,
    );
    push_line(
        output,
        &format!("model_provider.{}.base_url", provider.id),
        &provider.base_url,
    );
    push_line(
        output,
        &format!("model_provider.{}.api_key_env", provider.id),
        &provider.api_key_env,
    );
    push_line(
        output,
        &format!("model_provider.{}.models", provider.id),
        &join_list(&provider.models),
    );
    push_line(
        output,
        &format!("model_provider.{}.supports_native_tools", provider.id),
        &provider.supports_native_tools.to_string(),
    );
    if let Some(value) = provider.max_output_tokens {
        push_line(
            output,
            &format!("model_provider.{}.max_output_tokens", provider.id),
            &value.to_string(),
        );
    }
    if let Some(value) = provider.context_token_budget {
        push_line(
            output,
            &format!("model_provider.{}.context_token_budget", provider.id),
            &value.to_string(),
        );
    }
    if let Some(value) = provider.context_window {
        push_line(
            output,
            &format!("model_provider.{}.context_window", provider.id),
            &value.to_string(),
        );
    }
    if let Some(value) = provider.supports_image_input {
        push_line(
            output,
            &format!("model_provider.{}.supports_image_input", provider.id),
            &value.to_string(),
        );
    }
    if let Some(value) = provider.image_token_rule {
        push_line(
            output,
            &format!("model_provider.{}.image_token_rule", provider.id),
            &value.to_string(),
        );
    }
}

fn push_model_provider_overlay(output: &mut String, provider: &ModelProviderConfigOverlay) {
    // Exhaustive destructuring, deliberately without `..`, and every binding is
    // used below — the same guard `apply_overlay_scoped` uses, for the same
    // reason. A field added to the overlay and not written here compiles
    // cleanly and silently loses the user's setting on the next save. That is
    // exactly what happened to `provider_reports_usage` and the two price
    // keys: `set` accepted them, `save` dropped them, and `config-set`
    // reported success either way. Adding a field now fails the build instead.
    let ModelProviderConfigOverlay {
        id,
        label,
        base_url,
        api_key_env,
        models,
        supports_native_tools,
        max_output_tokens,
        context_token_budget,
        context_window,
        provider_reports_usage,
        price_per_million_input_tokens,
        price_per_million_output_tokens,
        price_per_million_cached_input_tokens,
        supports_explicit_cache_breakpoints,
        supports_image_input,
        image_token_rule,
    } = provider;

    if let Some(value) = label {
        push_line(output, &format!("model_provider.{id}.label"), value);
    }
    if let Some(value) = base_url {
        push_line(output, &format!("model_provider.{id}.base_url"), value);
    }
    if let Some(value) = api_key_env {
        push_line(output, &format!("model_provider.{id}.api_key_env"), value);
    }
    if let Some(value) = models {
        push_line(
            output,
            &format!("model_provider.{id}.models"),
            &join_list(value),
        );
    }
    if let Some(value) = supports_native_tools {
        push_line(
            output,
            &format!("model_provider.{id}.supports_native_tools"),
            &value.to_string(),
        );
    }
    if let Some(value) = max_output_tokens {
        push_line(
            output,
            &format!("model_provider.{id}.max_output_tokens"),
            &value.to_string(),
        );
    }
    if let Some(value) = context_token_budget {
        push_line(
            output,
            &format!("model_provider.{id}.context_token_budget"),
            &value.to_string(),
        );
    }
    if let Some(value) = context_window {
        push_line(
            output,
            &format!("model_provider.{id}.context_window"),
            &value.to_string(),
        );
    }
    if let Some(value) = provider_reports_usage {
        push_line(
            output,
            &format!("model_provider.{id}.provider_reports_usage"),
            &value.to_string(),
        );
    }
    if let Some(value) = price_per_million_input_tokens {
        push_line(
            output,
            &format!("model_provider.{id}.price_per_million_input_tokens"),
            &value.to_string(),
        );
    }
    if let Some(value) = price_per_million_output_tokens {
        push_line(
            output,
            &format!("model_provider.{id}.price_per_million_output_tokens"),
            &value.to_string(),
        );
    }
    if let Some(value) = price_per_million_cached_input_tokens {
        push_line(
            output,
            &format!("model_provider.{id}.price_per_million_cached_input_tokens"),
            &value.to_string(),
        );
    }
    if let Some(value) = supports_explicit_cache_breakpoints {
        push_line(
            output,
            &format!("model_provider.{id}.supports_explicit_cache_breakpoints"),
            &value.to_string(),
        );
    }
    if let Some(value) = supports_image_input {
        push_line(
            output,
            &format!("model_provider.{id}.supports_image_input"),
            &value.to_string(),
        );
    }
    if let Some(value) = image_token_rule {
        push_line(
            output,
            &format!("model_provider.{id}.image_token_rule"),
            &value.to_string(),
        );
    }
}

fn push_mcp_server_config(output: &mut String, server: &McpServerConfig) {
    let id = &server.id;
    push_line(output, &format!("mcp_server.{id}.label"), &server.label);
    push_line(
        output,
        &format!("mcp_server.{id}.transport"),
        server.transport.as_str(),
    );
    match server.transport {
        McpTransport::Stdio => {
            push_line(output, &format!("mcp_server.{id}.command"), &server.command);
            push_line(
                output,
                &format!("mcp_server.{id}.args"),
                &join_list(&server.args),
            );
            push_line(
                output,
                &format!("mcp_server.{id}.env"),
                &join_env(&server.env),
            );
        }
        McpTransport::Http => {
            push_line(output, &format!("mcp_server.{id}.url"), &server.url);
            push_line(
                output,
                &format!("mcp_server.{id}.auth_token_env"),
                &server.auth_token_env,
            );
        }
    }
    push_line(
        output,
        &format!("mcp_server.{id}.enabled"),
        &server.enabled.to_string(),
    );
    push_line(
        output,
        &format!("mcp_server.{id}.require_approval"),
        &server.require_approval.to_string(),
    );
}

fn push_mcp_server_overlay(output: &mut String, server: &McpServerConfigOverlay) {
    let id = &server.id;
    if let Some(value) = &server.label {
        push_line(output, &format!("mcp_server.{id}.label"), value);
    }
    if let Some(value) = server.transport {
        push_line(
            output,
            &format!("mcp_server.{id}.transport"),
            value.as_str(),
        );
    }
    if let Some(value) = &server.command {
        push_line(output, &format!("mcp_server.{id}.command"), value);
    }
    if let Some(value) = &server.args {
        push_line(output, &format!("mcp_server.{id}.args"), &join_list(value));
    }
    if let Some(value) = &server.env {
        push_line(output, &format!("mcp_server.{id}.env"), &join_env(value));
    }
    if let Some(value) = &server.url {
        push_line(output, &format!("mcp_server.{id}.url"), value);
    }
    if let Some(value) = &server.auth_token_env {
        push_line(output, &format!("mcp_server.{id}.auth_token_env"), value);
    }
    if let Some(value) = server.enabled {
        push_line(
            output,
            &format!("mcp_server.{id}.enabled"),
            &value.to_string(),
        );
    }
    if let Some(value) = server.require_approval {
        push_line(
            output,
            &format!("mcp_server.{id}.require_approval"),
            &value.to_string(),
        );
    }
}

fn push_mcp_tool_config(
    output: &mut String,
    server_id: &str,
    tool_name: &str,
    tool: &McpToolConfig,
) {
    push_line(
        output,
        &format!("mcp_server.{server_id}.tool.{tool_name}.enabled"),
        &tool.enabled.to_string(),
    );
    // Unset stays unset, so the tool keeps following its server.
    if let Some(require_approval) = tool.require_approval {
        push_line(
            output,
            &format!("mcp_server.{server_id}.tool.{tool_name}.require_approval"),
            &require_approval.to_string(),
        );
    }
    push_line(
        output,
        &format!("mcp_server.{server_id}.tool.{tool_name}.pinned"),
        &tool.pinned.to_string(),
    );
}

fn push_mcp_tool_overlay(output: &mut String, tool: &McpToolConfigOverlay) {
    let McpToolConfigOverlay {
        server_id,
        tool_name,
        enabled,
        require_approval,
        pinned,
    } = tool;
    if let Some(value) = enabled {
        push_line(
            output,
            &format!("mcp_server.{server_id}.tool.{tool_name}.enabled"),
            &value.to_string(),
        );
    }
    if let Some(value) = require_approval {
        push_line(
            output,
            &format!("mcp_server.{server_id}.tool.{tool_name}.require_approval"),
            &value.to_string(),
        );
    }
    if let Some(value) = pinned {
        push_line(
            output,
            &format!("mcp_server.{server_id}.tool.{tool_name}.pinned"),
            &value.to_string(),
        );
    }
}

/// Validates and normalizes an MCP server id. Kept to the same charset as
/// model-provider ids (lowercase alphanumeric plus `-`/`.`); notably `_` is
/// disallowed so the `mcp__<id>__<tool>` tool namespace stays unambiguous to
/// split on `__`.
pub fn normalize_mcp_server_id(value: &str) -> Result<String> {
    let id = value.trim().to_ascii_lowercase();
    if id.is_empty() {
        return Err(ClientError::InvalidInput(
            "mcp server id is required".to_string(),
        ));
    }
    if id.contains(".tool.") {
        return Err(ClientError::InvalidInput(
            "mcp server id cannot contain `.tool.`".to_string(),
        ));
    }
    if id
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '.'))
    {
        Ok(id)
    } else {
        Err(ClientError::InvalidInput(
            "mcp server id can contain only letters, numbers, dots, and dashes".to_string(),
        ))
    }
}

/// A hook id is the custom-profile id rule, `[a-z0-9_]{1,40}`: it is printed
/// in the policy view and in audit events, so it stays short and plain.
fn validate_hook_id(id: &str) -> Result<String> {
    if !id.is_empty()
        && id.len() <= 40
        && id
            .chars()
            .all(|character| matches!(character, 'a'..='z' | '0'..='9' | '_'))
    {
        Ok(id.to_string())
    } else {
        Err(ClientError::InvalidInput(
            "a hook id is 1 to 40 lowercase letters, digits or underscores".to_string(),
        ))
    }
}

fn validate_skill_name_key(name: &str) -> Result<()> {
    if is_valid_skill_name(name) {
        Ok(())
    } else {
        Err(ClientError::InvalidInput(format!(
            "a skill name is 1 to {} lowercase letters, digits or dashes: {name}",
            crate::skills::SKILL_NAME_MAX_CHARS
        )))
    }
}

pub fn parse_mcp_transport(value: &str) -> Result<McpTransport> {
    match value.trim().to_ascii_lowercase().as_str() {
        "" | "stdio" | "local" => Ok(McpTransport::Stdio),
        "http" | "https" | "sse" | "streamable-http" | "remote" => Ok(McpTransport::Http),
        _ => Err(ClientError::InvalidInput(
            "mcp server transport must be stdio or http".to_string(),
        )),
    }
}

fn split_env(value: &str) -> Vec<(String, String)> {
    value
        .split('|')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .filter_map(|item| {
            item.split_once('=')
                .map(|(key, val)| (key.trim().to_string(), val.trim().to_string()))
        })
        .collect()
}

fn join_env(values: &[(String, String)]) -> String {
    values
        .iter()
        .map(|(key, val)| format!("{key}={val}"))
        .collect::<Vec<_>>()
        .join("|")
}

pub fn normalize_model_provider(value: &str) -> Result<String> {
    let normalized = value.trim().to_ascii_lowercase().replace('_', "-");
    let provider = match normalized.as_str() {
        "open-ai" | "openai" => "openai".to_string(),
        "deep-seek" | "deepseek" | "deedseek" => "deepseek".to_string(),
        "open-router" | "openrouter" => "openrouter".to_string(),
        "custom" | "openai-compatible" | "open-ai-compatible" => "openai-compatible".to_string(),
        "" => {
            return Err(ClientError::InvalidInput(
                "model_provider is required".to_string(),
            ));
        }
        other => other.to_string(),
    };
    if provider
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '.'))
    {
        Ok(provider)
    } else {
        Err(ClientError::InvalidInput(
            "model_provider can contain only letters, numbers, dots, and dashes".to_string(),
        ))
    }
}

pub fn normalize_model_reasoning_level(value: &str) -> Result<String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "" | "default" | "auto" => Ok("default".to_string()),
        "none" | "minimal" | "low" | "medium" | "high" | "max" => {
            Ok(value.trim().to_ascii_lowercase())
        }
        _ => Err(ClientError::InvalidInput(
            "model_reasoning_level must be default, none, minimal, low, medium, high, or max"
                .to_string(),
        )),
    }
}

/// The repository a repository-config path belongs to: the inverse of
/// [`Config::repository_config_path`]. `None` for any other layout.
fn repository_root_from_config_path(path: &Path) -> Option<&Path> {
    if path.file_name()? != "config.conf" {
        return None;
    }
    let damaian = path.parent()?;
    if damaian.file_name()? != ".damaian" {
        return None;
    }
    damaian.parent()
}

/// A key only a trusted scope may set. An untrusted value is dropped and
/// recorded under `class`.
fn scoped<T>(
    value: Option<T>,
    key: &str,
    trusted: bool,
    class: RepositoryKeyClass,
    rejected: &mut Vec<RejectedConfigKey>,
) -> Option<T> {
    match value {
        Some(value) if trusted => Some(value),
        Some(_) => {
            rejected.push(RejectedConfigKey::new(key, class));
            None
        }
        None => None,
    }
}

/// A preference key. Every scope but a profile applies it as given; a profile
/// narrows capability and does not reconfigure Damaian, so there it is
/// refused (spec 31, `context.md` §4).
fn preference<T>(
    value: Option<T>,
    key: &str,
    scope: ConfigScope,
    rejected: &mut Vec<RejectedConfigKey>,
) -> Option<T> {
    match scope {
        ConfigScope::User | ConfigScope::Repository | ConfigScope::Admin => value,
        ConfigScope::Profile => {
            if value.is_some() {
                rejected.push(RejectedConfigKey::new(key, RepositoryKeyClass::Forbidden));
            }
            None
        }
    }
}

/// A retention window a profile may only shorten. A profile value is an upper
/// bound ("keep at most this long"), so a higher one is the documented merge
/// rather than a refusal, and nothing is recorded — as with `union_patterns`.
///
/// Returns whether the profile's value is what now holds: lower, or equal.
fn lower_wins(current: &mut u64, value: u64) -> bool {
    if value < *current {
        *current = value;
    }
    value == *current
}

/// A list of restrictions. A trusted scope replaces it; an untrusted one may
/// only append, so a repository listing fewer patterns than the user removes
/// none of them. Appending is the documented merge, not a refusal, so nothing
/// is recorded: a repository config that names only its own additions is the
/// normal, legitimate case.
///
/// Returns the entries this scope now holds in force, and whether a trusted
/// scope removed an entry, which is the loosening an untrusted one cannot do.
/// An untrusted scope listing nothing holds nothing, so returns `None`.
fn union_patterns(
    current: &mut Vec<String>,
    incoming: Vec<String>,
    trusted: bool,
) -> Option<(Vec<String>, bool)> {
    if trusted {
        let removed = current.iter().any(|entry| !incoming.contains(entry));
        *current = incoming.clone();
        return Some((incoming, removed));
    }
    if incoming.is_empty() {
        return None;
    }
    for entry in &incoming {
        if !current.contains(entry) {
            current.push(entry.clone());
        }
    }
    Some((incoming, false))
}

/// A boolean an untrusted scope may only push toward `restrictive`. The other
/// direction is a weakening attempt: ignored, and recorded when it would
/// actually have changed something.
///
/// Returns `Some(loosened)` when the value was applied, where `loosened` is
/// the move an untrusted scope would have been refused; `None` when not.
fn restrict_only_flag(
    current: &mut bool,
    incoming: bool,
    restrictive: bool,
    key: &str,
    trusted: bool,
    rejected: &mut Vec<RejectedConfigKey>,
) -> Option<bool> {
    if trusted || incoming == restrictive {
        let loosens = incoming != restrictive && *current != incoming;
        *current = incoming;
        return Some(loosens);
    }
    // An untrusted value equal to the current one is a no-op: not refused,
    // and not what holds the value either.
    if *current != incoming {
        rejected.push(RejectedConfigKey::new(
            key,
            RepositoryKeyClass::RestrictOnly,
        ));
    }
    None
}

/// [`CommandAccess`] has four levels rather than two, so it cannot use
/// [`restrict_only_flag`]: an untrusted scope may move it toward
/// `CommandAccess::None`, never toward `CommandAccess::All`.
fn restrict_only_access(
    current: &mut CommandAccess,
    incoming: CommandAccess,
    key: &str,
    trusted: bool,
    rejected: &mut Vec<RejectedConfigKey>,
) -> Option<bool> {
    let loosens = incoming > *current;
    if trusted || !loosens {
        *current = incoming;
        return Some(loosens);
    }
    rejected.push(RejectedConfigKey::new(
        key,
        RepositoryKeyClass::RestrictOnly,
    ));
    None
}

/// An allowlist where empty means "no restriction". An untrusted scope may
/// narrow it — set one where there was none, or intersect an existing one —
/// but never add an id or clear it.
///
/// Returns the ids this scope now holds in force — after a narrowing, only the
/// ones it shared with the list it narrowed, so an id it was refused is never
/// reported as applied — and whether a trusted scope loosened the list.
fn intersect_allowlist(
    current: &mut Vec<String>,
    incoming: Vec<String>,
    key: &str,
    trusted: bool,
    rejected: &mut Vec<RejectedConfigKey>,
) -> Option<(Vec<String>, bool)> {
    if trusted {
        let loosens = !current.is_empty()
            && (incoming.is_empty() || incoming.iter().any(|id| !current.contains(id)));
        *current = incoming.clone();
        return Some((incoming, loosens));
    }
    if incoming.is_empty() {
        if !current.is_empty() {
            rejected.push(RejectedConfigKey::new(
                key,
                RepositoryKeyClass::RestrictOnly,
            ));
        }
        return None;
    }
    if current.is_empty() {
        *current = incoming.clone();
        return Some((incoming, false));
    }
    if incoming.iter().any(|id| !current.contains(id)) {
        rejected.push(RejectedConfigKey::new(
            key,
            RepositoryKeyClass::RestrictOnly,
        ));
    }
    // An empty intersection cannot be stored: empty means "no restriction"
    // here, so writing it back would widen rather than narrow. A repository
    // whose list shares nothing with the user's is substituting its own, not
    // narrowing theirs, so the user's list stands.
    if !current.iter().any(|id| incoming.contains(id)) {
        return None;
    }
    current.retain(|id| incoming.contains(id));
    Some((current.clone(), false))
}

fn push_line(output: &mut String, key: &str, value: &str) {
    output.push_str(key);
    output.push('=');
    output.push_str(value);
    output.push('\n');
}

/// The resolved `context_budget.*` lines, in the order proposal §5.2 lists
/// them. `Config::to_policy_text` and the effective-policy view read the same
/// names.
fn context_budget_policy_lines(budget: &ContextBudget) -> Vec<(&'static str, u16)> {
    let mut lines = vec![
        (
            "context_budget.instructions",
            budget.share(ContextCategory::Instructions),
        ),
        (
            "context_budget.hook_context",
            budget.share(ContextCategory::HookContext),
        ),
        (
            "context_budget.pinned",
            budget.share(ContextCategory::Pinned),
        ),
        (
            "context_budget.plan_state",
            budget.share(ContextCategory::PlanState),
        ),
        (
            "context_budget.repository_map",
            budget.share(ContextCategory::RepositoryMap),
        ),
        (
            "context_budget.symbols",
            budget.share(ContextCategory::Symbols),
        ),
        (
            "context_budget.search_results",
            budget.share(ContextCategory::SearchResults),
        ),
        (
            "context_budget.file_ranges",
            budget.share(ContextCategory::FileRanges),
        ),
        (
            "context_budget.findings",
            budget.share(ContextCategory::Findings),
        ),
        (
            "context_budget.conversation_summary",
            budget.share(ContextCategory::ConversationSummary),
        ),
        (
            "context_budget.external_reference",
            budget.share(ContextCategory::ExternalReference),
        ),
        (
            "context_budget.memory",
            budget.share(ContextCategory::Memory),
        ),
    ];
    lines.push(("context_budget.safety_margin", budget.safety_margin_bps));
    lines
}

/// The canonical decimal form of a basis-point value. Four places is exact:
/// one basis point is `0.0001`.
fn format_basis_points(bps: u16) -> String {
    format!("{}.{:04}", bps / 10_000, bps % 10_000)
}

/// Parses `0.10` or `0` into basis points without ever using a float: the last
/// token's allocation must not depend on rounding (proposal §5.2, Correction
/// C7). More than four decimal places is an error rather than a rounded value,
/// and so is a value above `1.00`.
fn parse_basis_points(key: &str, value: &str) -> Result<u16> {
    let value = value.trim();
    let invalid = || {
        ClientError::InvalidInput(format!(
            "{key} must be a decimal between 0 and 1 with at most four decimal places"
        ))
    };
    let (whole, fraction) = match value.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (value, None),
    };
    if whole.is_empty() || !whole.chars().all(|character| character.is_ascii_digit()) {
        return Err(invalid());
    }
    let whole: u32 = whole.parse().map_err(|_| invalid())?;
    let fractional = match fraction {
        None => 0,
        Some(fraction) => {
            if fraction.is_empty()
                || fraction.len() > 4
                || !fraction.chars().all(|character| character.is_ascii_digit())
            {
                return Err(invalid());
            }
            let digits: u32 = fraction.parse().map_err(|_| invalid())?;
            digits * 10u32.pow(4 - fraction.len() as u32)
        }
    };
    let bps = whole
        .checked_mul(10_000)
        .and_then(|points| points.checked_add(fractional))
        .ok_or_else(invalid)?;
    if bps > 10_000 {
        return Err(invalid());
    }
    Ok(bps as u16)
}

/// The rule source a config scope's command rules carry (spec 111 D2).
fn rule_source(scope: ConfigScope) -> RuleSource {
    match scope {
        ConfigScope::User => RuleSource::User,
        ConfigScope::Admin => RuleSource::Admin,
        ConfigScope::Repository => RuleSource::Repository,
        ConfigScope::Profile => RuleSource::Profile,
    }
}

/// One `command_allowlist` (or Always allow) entry as the `allow` rule that
/// decides what it decided, or why no rule can. The old allowlist matched
/// the exact text, only where it was granted, after the blocklist, the
/// destructive patterns and the shell-control gate had had their say; an
/// entry those always stopped allowed nothing, so it must not become a user
/// `allow`, which would override the blocks it never overrode (D2).
fn legacy_allow_rule(
    entry: &str,
    root: &Path,
    home: Option<&Path>,
    blocklist: &[String],
    shell_parameters: ShellParameters,
    source: RuleSource,
) -> std::result::Result<CommandRule, String> {
    // `cd <sub-root> && <command>` is how a grant for one project root is
    // stored (spec 24 `context.md` §2); it applies there and nowhere else.
    let (directory, command) = match entry
        .strip_prefix("cd ")
        .and_then(|rest| rest.split_once(" && "))
    {
        Some((relative, command)) => (
            normalize_lexically(&root.join(relative.trim())),
            command.trim(),
        ),
        None => (root.to_path_buf(), entry),
    };
    let directory_text = directory.to_string_lossy().into_owned();
    if !directory.starts_with(root) {
        return Err("it names a directory outside the repository".to_string());
    }
    if directory_text.contains('*') {
        return Err("the directory contains `*`, which a rule reads as a wildcard".to_string());
    }
    if command.contains('*') {
        return Err(
            "it contains `*`, which the allowlist matched literally and a rule reads as a \
             wildcard"
                .to_string(),
        );
    }
    if contains_shell_control(command) {
        return Err(
            "it contains shell control, so the allowlist never matched it: the command always \
             asked"
                .to_string(),
        );
    }
    if let Some(blocking) = blocklist
        .iter()
        .find(|blocked| command.starts_with(blocked.as_str()))
    {
        return Err(format!(
            "`command_blocklist` entry `{blocking}` blocks it, and the blocklist came first"
        ));
    }
    if let Some(pattern) = destructive_pattern(command) {
        return Err(format!(
            "Damaian blocks it (`{pattern}`), and the allowlist never overrode that; write a \
             `command_rule = allow …` line to override it"
        ));
    }
    let rule = CommandRule::new(RuleEffect::Allow, command, Some(directory_text), source)?;
    // An entry the old policy did let run keeps running even where the
    // built-in defaults now see a block the text patterns missed (`rm -r
    // /tmp/x`): it becomes a user `allow`, which overrides them, and Task 4's
    // card warns about the override (D7). Only a command that cannot be
    // analysed where it runs (`~` with no home directory) has no rule.
    match evaluate_command(
        command,
        &[],
        &RuleContext {
            repository_root: root,
            working_directory: &directory,
            home,
            shell_parameters,
        },
    ) {
        RuleEvaluation::Unanalysable { reason, .. } => Err(format!("the command {reason}")),
        RuleEvaluation::Parts(_) => Ok(rule),
    }
}

fn split_list(value: &str) -> Vec<String> {
    value
        .split('|')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

/// Host approvals are compared against a URL's host, which is lowercased and
/// has no trailing dot. Normalising here means the same site written two ways
/// is one approval rather than two.
fn split_web_domains(value: &str) -> Vec<String> {
    split_list(value)
        .into_iter()
        .map(|domain| domain.trim_end_matches('.').to_ascii_lowercase())
        .filter(|domain| !domain.is_empty())
        .collect()
}

fn split_paths(value: &str) -> Vec<PathBuf> {
    split_list(value).into_iter().map(PathBuf::from).collect()
}

/// `command_shell_parameters`: any of `$0`, `$_` and `$IFS`, separated by
/// spaces, commas or `|`. Empty admits none.
fn parse_shell_parameters(key: &str, value: &str) -> Result<Vec<ShellParameter>> {
    let mut parameters = Vec::new();
    for entry in value
        .split(|character: char| character.is_whitespace() || matches!(character, ',' | '|'))
        .filter(|entry| !entry.is_empty())
    {
        let parameter = ShellParameter::parse(entry).ok_or_else(|| {
            ClientError::InvalidInput(format!(
                "{key} accepts only $0, $_ and $IFS (not `{entry}`)"
            ))
        })?;
        if !parameters.contains(&parameter) {
            parameters.push(parameter);
        }
    }
    parameters.sort();
    Ok(parameters)
}

fn join_shell_parameters(parameters: &[ShellParameter]) -> String {
    parameters
        .iter()
        .map(|parameter| parameter.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// A set where each entry admits more (spec 111 D11's
/// `command_shell_parameters`). A trusted scope replaces it; an untrusted one
/// may only remove entries, so what it holds is the intersection, and an
/// entry it names that is not already there is refused and recorded.
///
/// Returns the entries this scope now holds in force, and whether a trusted
/// scope added an entry, the move an untrusted one is refused.
fn restrict_only_subset<T: Copy + PartialEq>(
    current: &mut Vec<T>,
    incoming: Vec<T>,
    key: &str,
    trusted: bool,
    rejected: &mut Vec<RejectedConfigKey>,
) -> Option<(Vec<T>, bool)> {
    if trusted {
        let loosens = incoming.iter().any(|entry| !current.contains(entry));
        *current = incoming.clone();
        return Some((incoming, loosens));
    }
    if incoming.iter().any(|entry| !current.contains(entry)) {
        rejected.push(RejectedConfigKey::new(
            key,
            RepositoryKeyClass::RestrictOnly,
        ));
    }
    let narrowed: Vec<T> = current
        .iter()
        .copied()
        .filter(|entry| incoming.contains(entry))
        .collect();
    if narrowed == *current {
        // Nothing removed: this scope changed nothing it may change.
        return None;
    }
    *current = narrowed.clone();
    Some((narrowed, false))
}

fn join_list(values: &[String]) -> String {
    values.join("|")
}

fn join_paths(values: &[PathBuf]) -> String {
    values
        .iter()
        .map(|path| path.to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join("|")
}

/// Bounds a rejected key name for the report.
///
/// Every other rejected key comes from the known vocabulary in
/// [`ConfigOverlay::set`], but an *unparsable* one can be any text the
/// repository put left of the `=` — and it reaches a notice dialog. So it is
/// trimmed to what a dialog can show: printable, single-line, and short. Long
/// enough to name the typo the user has to go and fix.
fn bounded_key_name(key: &str) -> String {
    const MAX_CHARS: usize = 64;
    let mut printable = key.chars().filter(|character| !character.is_control());
    let bounded: String = printable.by_ref().take(MAX_CHARS).collect();
    if bounded.is_empty() {
        return "(empty key)".to_string();
    }
    if printable.next().is_some() {
        format!("{bounded}…")
    } else {
        bounded
    }
}

fn parse_bool(key: &str, value: &str) -> Result<bool> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(ClientError::InvalidInput(format!(
            "{key} must be true or false"
        ))),
    }
}

fn parse_u64(key: &str, value: &str) -> Result<u64> {
    value
        .parse()
        .map_err(|_| ClientError::InvalidInput(format!("{key} must be an unsigned integer")))
}

/// `mcp_deferral_ceiling_tokens` (spec 33 D2): an estimated token count, so
/// zero is valid and means always defer discovery.
fn parse_mcp_deferral_ceiling_tokens(key: &str, value: &str) -> Result<usize> {
    let parsed = parse_u64(key, value)?;
    usize::try_from(parsed)
        .map_err(|_| ClientError::InvalidInput(format!("{key} must fit in a usize")))
}

/// `mcp_connect_timeout_ms`, `mcp_list_timeout_ms` and `mcp_call_timeout_ms`
/// (spec 33 D6): a positive number of milliseconds.
fn parse_mcp_timeout_ms(key: &str, value: &str) -> Result<u64> {
    let parsed = parse_u64(key, value)?;
    if parsed == 0 {
        return Err(ClientError::InvalidInput(format!(
            "{key} must be greater than zero"
        )));
    }
    Ok(parsed)
}

fn parse_round_count(key: &str, value: &str) -> Result<u32> {
    let parsed = parse_u64(key, value)?;
    if (1..=16).contains(&parsed) {
        Ok(parsed as u32)
    } else {
        Err(ClientError::InvalidInput(format!(
            "{key} must be between 1 and 16"
        )))
    }
}

/// `memory_max_entries` (spec 30 §5.3): zero is valid and recalls nothing, and
/// any count a `u32` holds is accepted. The default is small; the config budget
/// and the per-entry statement ceiling bound what a large value can actually
/// carry.
fn parse_memory_entries(key: &str, value: &str) -> Result<u32> {
    let parsed = parse_u64(key, value)?;
    u32::try_from(parsed)
        .map_err(|_| ClientError::InvalidInput(format!("{key} must be at most {}", u32::MAX)))
}

/// The exploration allowance differs from `parse_round_count`: `0` is valid
/// ("no exploration allowance", spec 59 requirement 6) and a value above the
/// ceiling is clamped to it rather than refused (requirement 5). The ceiling is
/// `ABSOLUTE_EXPLORATION_ROUND_CAP` (32), defined beside
/// `ABSOLUTE_TOOL_ROUND_CAP` in `chat.rs`; the round loop clamps again at
/// runtime via `default_exploration_round_limit`.
fn parse_exploration_round_count(key: &str, value: &str) -> Result<u32> {
    let parsed = parse_u64(key, value)?;
    Ok(parsed.min(32) as u32)
}

/// Absolute upper bound for `agent_max_turn_notes_chars` (spec 65 §5.7).
///
/// The notes are sent in every request of the turn and carried into the next
/// turn, so this is a bound on what a session adds to every later call.
/// Raising it past this constant requires explicit work, not configuration.
pub const ABSOLUTE_TURN_NOTES_CHARS: usize = 32_000;

/// `agent_max_turn_notes_chars` accepts `0` ("notes off") and clamps a larger
/// value to [`ABSOLUTE_TURN_NOTES_CHARS`], like the exploration allowance.
/// Unlike `parse_read_lines`, zero is meaningful rather than a broken cap.
fn parse_turn_notes_chars(key: &str, value: &str) -> Result<usize> {
    let parsed = parse_u64(key, value)? as usize;
    Ok(parsed.min(ABSOLUTE_TURN_NOTES_CHARS))
}

/// Takes the *lower* of the two at an untrusted scope, and whatever was given
/// at a trusted one.
///
/// `None` means no ceiling, so any value at all is a tightening and a
/// repository may set one where the user set none. What it may not do is raise
/// a ceiling the user chose, or remove one — both spend the user's money on the
/// repository's say-so. `context.md` §3.8.
/// A cap of zero would make every read return nothing, which is
/// indistinguishable from Damaian being unable to read the repository at all.
/// Refuse it at parse time rather than letting it surface later as a file the
/// model insists is empty — the same reasoning as `parse_task_token_ceiling`.
fn parse_read_lines(key: &str, value: &str) -> Result<usize> {
    let parsed = parse_u64(key, value)? as usize;
    if parsed >= 1 {
        Ok(parsed)
    } else {
        Err(ClientError::InvalidInput(format!(
            "{key} must be at least 1"
        )))
    }
}

/// A deadline of zero would kill every command at spawn, which reads as
/// Damaian being unable to run anything rather than as a timeout. Refuse it at
/// parse time, the same reasoning as `parse_task_token_ceiling`.
fn parse_timeout_seconds(key: &str, value: &str) -> Result<usize> {
    let parsed = parse_u64(key, value)? as usize;
    if parsed >= 1 {
        Ok(parsed)
    } else {
        Err(ClientError::InvalidInput(format!(
            "{key} must be at least 1"
        )))
    }
}

/// More than an hour is no quick check, so a larger value is a mistake.
fn parse_quick_check_seconds(key: &str, value: &str) -> Result<usize> {
    let parsed = parse_u64(key, value)?;
    if parsed <= 3600 {
        Ok(parsed as usize)
    } else {
        Err(ClientError::InvalidInput(format!(
            "{key} must be between 0 and 3600"
        )))
    }
}

/// [`restrict_only_ceiling`] for a value that always has one.
///
/// A repository may lower a cap — a restriction is always allowed — but raising
/// one it did not set would let a cloned repository widen what Damaian reads on
/// the user's behalf.
///
/// Returns `Some(loosened)` when applied. An equal value is refused at an
/// untrusted scope, as it always was, but is not a loosening at a trusted one.
fn restrict_only_limit(
    current: &mut usize,
    value: usize,
    key: &str,
    trusted: bool,
    rejected: &mut Vec<RejectedConfigKey>,
) -> Option<bool> {
    if trusted || value < *current {
        let loosens = value > *current;
        *current = value;
        return Some(loosens);
    }
    rejected.push(RejectedConfigKey::new(
        key,
        RepositoryKeyClass::RestrictOnly,
    ));
    None
}

/// [`restrict_only_limit`] for a `u32` value: the read allowance and the round
/// bounds are `u32`-typed, while the read caps' loop above is `usize`-typed, so
/// they cannot share that helper. Spec 59 §5.4.
fn restrict_only_u32(
    current: &mut u32,
    value: u32,
    key: &str,
    trusted: bool,
    rejected: &mut Vec<RejectedConfigKey>,
) -> Option<bool> {
    if trusted || value < *current {
        let loosens = value > *current;
        *current = value;
        return Some(loosens);
    }
    rejected.push(RejectedConfigKey::new(
        key,
        RepositoryKeyClass::RestrictOnly,
    ));
    None
}

/// [`restrict_only_limit`] for a `u64` value: the worker-task token budgets and
/// ceilings are `u64`-typed, like `agent_max_task_tokens`, while the helpers
/// above cover `usize`, `u32` and `u16`. Spec 103 Task 1.
fn restrict_only_u64(
    current: &mut u64,
    value: u64,
    key: &str,
    trusted: bool,
    rejected: &mut Vec<RejectedConfigKey>,
) -> Option<bool> {
    if trusted || value < *current {
        let loosens = value > *current;
        *current = value;
        return Some(loosens);
    }
    rejected.push(RejectedConfigKey::new(
        key,
        RepositoryKeyClass::RestrictOnly,
    ));
    None
}

/// [`restrict_only_limit`] for a context share in basis points (spec 26 §5.2).
///
/// Lowering a share is the restriction: it sends less of the repository's own
/// content. A raise is refused and reported, never clipped to the current value.
fn restrict_only_share(
    current: &mut u16,
    value: u16,
    key: &str,
    trusted: bool,
    rejected: &mut Vec<RejectedConfigKey>,
) -> Option<bool> {
    if trusted || value < *current {
        let loosens = value > *current;
        *current = value;
        return Some(loosens);
    }
    rejected.push(RejectedConfigKey::new(
        key,
        RepositoryKeyClass::RestrictOnly,
    ));
    None
}

/// The opposite direction of [`restrict_only_share`]: the margin reserves part
/// of an observed window, so a *higher* margin is more restrictive and an
/// untrusted scope may only raise it.
fn restrict_only_minimum(
    current: &mut u16,
    value: u16,
    key: &str,
    trusted: bool,
    rejected: &mut Vec<RejectedConfigKey>,
) -> Option<bool> {
    if trusted || value > *current {
        let loosens = value < *current;
        *current = value;
        return Some(loosens);
    }
    rejected.push(RejectedConfigKey::new(
        key,
        RepositoryKeyClass::RestrictOnly,
    ));
    None
}

fn restrict_only_ceiling(
    current: &mut Option<u64>,
    value: u64,
    key: &str,
    trusted: bool,
    rejected: &mut Vec<RejectedConfigKey>,
) -> Option<bool> {
    if trusted {
        let loosens = current.is_some_and(|existing| value > existing);
        *current = Some(value);
        return Some(loosens);
    }
    match *current {
        Some(existing) if value >= existing => {
            rejected.push(RejectedConfigKey::new(
                key,
                RepositoryKeyClass::RestrictOnly,
            ));
            None
        }
        _ => {
            *current = Some(value);
            Some(false)
        }
    }
}

/// A ceiling low enough to stop every turn before its first call is
/// indistinguishable from Damaian being broken, so a typo is refused at parse
/// time rather than surfacing later as a hang nobody can explain.
fn parse_task_token_ceiling(key: &str, value: &str) -> Result<u64> {
    let parsed = parse_u64(key, value)?;
    if parsed >= 1000 {
        Ok(parsed)
    } else {
        Err(ClientError::InvalidInput(format!(
            "{key} must be at least 1000"
        )))
    }
}

/// A worker-task round budget or ceiling (spec 103 Task 1).
///
/// Zero is refused: a task that may spend no round cannot start, which reads as
/// a broken install rather than a budget. Values above `u32::MAX` are reported
/// as overflow instead of being truncated, and values above the absolute
/// product ceiling cannot be expressed as configuration at any scope.
fn parse_task_budget_rounds(key: &str, value: &str, ceiling: u32) -> Result<u32> {
    let parsed = parse_u64(key, value)?;
    let parsed = u32::try_from(parsed)
        .map_err(|_| ClientError::InvalidInput(format!("{key} must be at most {}", u32::MAX)))?;
    if parsed == 0 {
        return Err(ClientError::InvalidInput(format!(
            "{key} must be at least 1"
        )));
    }
    if parsed > ceiling {
        return Err(ClientError::InvalidInput(format!(
            "{key} must be at most {ceiling}"
        )));
    }
    Ok(parsed)
}

/// A worker-task token budget or ceiling (spec 103 Task 1). Zero is refused for
/// the same reason as a zero round budget; the absolute product ceiling caps an
/// administratively configured value.
fn parse_task_budget_tokens(key: &str, value: &str, ceiling: u64) -> Result<u64> {
    let parsed = parse_u64(key, value)?;
    if parsed == 0 {
        return Err(ClientError::InvalidInput(format!(
            "{key} must be at least 1"
        )));
    }
    if parsed > ceiling {
        return Err(ClientError::InvalidInput(format!(
            "{key} must be at most {ceiling}"
        )));
    }
    Ok(parsed)
}

/// The repair loop's own default is 16 (spec 96), so the old ceiling of 8
/// would make the product default unrepresentable in a saved config and stop
/// anyone raising it. 32 keeps a real bound without defeating that preference.
const TOOL_RETRY_LIMIT_CEILING: u32 = 32;

fn parse_retry_limit(key: &str, value: &str) -> Result<u32> {
    let parsed = parse_u64(key, value)?;
    if (1..=u64::from(TOOL_RETRY_LIMIT_CEILING)).contains(&parsed) {
        Ok(parsed as u32)
    } else {
        Err(ClientError::InvalidInput(format!(
            "{key} must be between 1 and {TOOL_RETRY_LIMIT_CEILING}"
        )))
    }
}

/// `0` is valid: it means `ask_user` is not offered. Above the ceiling is an
/// error, never a clamp, so a repository that asks for more is refused and
/// reported instead of quietly getting the most allowed (spec 50
/// `context.md` §8).
fn parse_question_cap(key: &str, value: &str) -> Result<u32> {
    let parsed = parse_u64(key, value)?;
    if parsed <= u64::from(MAX_QUESTIONS_PER_TURN_CEILING) {
        Ok(parsed as u32)
    } else {
        Err(ClientError::InvalidInput(format!(
            "{key} must be between 0 and {MAX_QUESTIONS_PER_TURN_CEILING}"
        )))
    }
}

/// Absolute upper bound for `web_fetch_max_per_turn` (spec 51 D12). The default
/// is 8; the ceiling exists so a hand-edited config cannot turn one turn into
/// an unbounded number of outbound requests.
pub const WEB_FETCH_MAX_PER_TURN_CEILING: u32 = 20;

fn parse_web_fetch_cap(key: &str, value: &str) -> Result<u32> {
    let parsed = parse_u64(key, value)?;
    if parsed <= u64::from(WEB_FETCH_MAX_PER_TURN_CEILING) {
        Ok(parsed as u32)
    } else {
        Err(ClientError::InvalidInput(format!(
            "{key} must be between 0 and {WEB_FETCH_MAX_PER_TURN_CEILING}"
        )))
    }
}

fn parse_model_api_key_reference(value: &str) -> Result<String> {
    let value = value.trim();
    if let Some(account) = value.strip_prefix("keychain:") {
        let account = account.trim();
        if account.is_empty() {
            return Err(ClientError::InvalidInput(
                "model_api_key_env keychain account is required".to_string(),
            ));
        }
        if account.chars().any(char::is_control) {
            return Err(ClientError::InvalidInput(
                "model_api_key_env keychain account cannot contain control characters".to_string(),
            ));
        }
        return Ok(format!("keychain:{account}"));
    }

    let mut chars = value.chars();
    let starts_valid = chars
        .next()
        .map(|character| character == '_' || character.is_ascii_alphabetic())
        .unwrap_or(false);
    let rest_valid = chars.all(|character| character == '_' || character.is_ascii_alphanumeric());
    if starts_valid && rest_valid {
        return Ok(value.to_string());
    }

    Err(ClientError::InvalidInput(
        "model_api_key_env must be an environment variable name or keychain:<account>; do not paste the API key into config"
            .to_string(),
    ))
}

fn is_keychain_reference(value: &str) -> bool {
    value.trim_start().starts_with("keychain:")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Spec 54 O3: `deepseek` sets the rule only; no built-in declares image
    /// support or sets any other rule.
    #[test]
    fn only_the_deepseek_built_in_sets_an_image_token_rule() {
        for id in ["openai", "deepseek", "openrouter", "openai-compatible"] {
            let provider = builtin_model_provider_config(id).expect("a built-in provider");
            assert_eq!(provider.supports_image_input, None, "{id}");
            let expected = (id == "deepseek").then_some(ImageTokenRule {
                formula: ImageTokenFormula::PixelsPerToken(1600),
                min_tokens: Some(184),
                max_tokens: Some(1024),
            });
            assert_eq!(provider.image_token_rule, expected, "{id}");
        }
    }

    /// The two image keys parse, apply, and survive a save of the overlay.
    #[test]
    fn the_image_keys_round_trip_through_the_user_config() {
        let text = concat!(
            "model_provider.ollama.supports_image_input=true\n",
            "model_provider.ollama.image_token_rule=patches 1.2 min_tokens 100 max_tokens 1536\n",
            "model_provider.deepseek.supports_image_input=false\n",
        );
        let overlay = ConfigOverlay::parse(text).expect("the image keys parse");
        let saved = overlay.to_policy_text();
        assert!(saved.contains("model_provider.ollama.supports_image_input=true"));
        assert!(saved.contains(
            "model_provider.ollama.image_token_rule=patches 1.2 min_tokens 100 max_tokens 1536"
        ));
        assert_eq!(ConfigOverlay::parse(&saved).expect("reparses"), overlay);

        let mut config = Config::default();
        config.apply_overlay(overlay);
        let ollama = config.model_provider_config("ollama").expect("defined");
        assert_eq!(ollama.supports_image_input, Some(true));
        assert_eq!(
            ollama.image_token_rule,
            Some(ImageTokenRule {
                formula: ImageTokenFormula::Patches {
                    multiplier_milli: 1200
                },
                min_tokens: Some(100),
                max_tokens: Some(1536),
            })
        );
        // A partial override of a built-in keeps the built-in's rule.
        let deepseek = config.model_provider_config("deepseek").expect("seeded");
        assert_eq!(deepseek.supports_image_input, Some(false));
        assert_eq!(
            deepseek.image_token_rule,
            Some(ImageTokenRule {
                formula: ImageTokenFormula::PixelsPerToken(1600),
                min_tokens: Some(184),
                max_tokens: Some(1024),
            })
        );
    }

    /// The overlay classification sees both image keys: they sit under
    /// `model_providers`, a capability, and the provider-key list names them.
    #[test]
    fn the_overlay_classification_names_the_image_keys() {
        assert!(overlay_field_kinds().contains(&("model_providers", ConfigKeyKind::Capability)));
        let overlay = ConfigOverlay::parse(concat!(
            "model_provider.local.supports_image_input=true\n",
            "model_provider.local.image_token_rule=fixed 10\n",
        ))
        .unwrap();
        assert_eq!(
            overlay.model_providers[0].present_fields(),
            vec!["supports_image_input", "image_token_rule"]
        );
    }

    #[test]
    fn a_mistyped_image_token_rule_is_refused_with_the_accepted_forms() {
        for value in [
            "tiles 85",
            "patches",
            "fixed many",
            "patches 1.2345",
            "pixels_per_token 0",
            "fixed 10 min_tokens many",
            "fixed 10 min_tokens 200 max_tokens 100",
            "fixed 10 min_tokens 100 min_tokens 200",
            "fixed 10 min_tokens",
        ] {
            let error =
                ConfigOverlay::parse(&format!("model_provider.ollama.image_token_rule={value}\n"))
                    .expect_err(value)
                    .to_string();
            assert!(error.contains("image_token_rule"), "{value}: {error}");
        }
        let error = ImageTokenRule::parse("tiles 85").unwrap_err();
        assert!(error.contains("`tiles BASE PER_TILE`"), "{error}");
    }

    /// Spec 57 requirement 1: the user has to turn workers on, and the user
    /// config is the one place that can.
    #[test]
    fn worker_sessions_are_off_by_default() {
        assert!(!Config::default().enable_worker_sessions);

        let mut config = Config::default();
        config.apply_overlay(ConfigOverlay::parse("enable_worker_sessions=true\n").unwrap());
        assert!(config.enable_worker_sessions);
        assert!(
            config
                .to_policy_text()
                .contains("enable_worker_sessions=true")
        );
    }

    /// Spec 126 D11: on by default, and a repository or a profile may only
    /// turn it off; the overlay round-trips through its own text.
    #[test]
    fn the_continuation_switch_is_on_by_default_and_round_trips() {
        assert!(Config::default().continue_after_played_command);

        let mut config = Config::default();
        config
            .apply_overlay(ConfigOverlay::parse("continue_after_played_command=false\n").unwrap());
        assert!(!config.continue_after_played_command);
        assert!(
            config
                .to_policy_text()
                .contains("continue_after_played_command=false")
        );

        let overlay = ConfigOverlay::parse("continue_after_played_command=false\n").unwrap();
        assert_eq!(
            ConfigOverlay::parse(&overlay.to_policy_text()).unwrap(),
            overlay
        );
    }

    /// Spec 96: the repair loop needs more room than the old two attempts, and
    /// the explicit continuation at the limit is one click per extra attempt.
    #[test]
    fn the_default_repair_limit_is_sixteen() {
        assert_eq!(Config::default().agent_tool_retry_limit, 16);
        assert!(ConfigOverlay::parse("agent_tool_retry_limit=32\n").is_ok());
        assert!(ConfigOverlay::parse("agent_tool_retry_limit=33\n").is_err());
    }

    /// Spec 69: on for the product, off for a config built from `default()`,
    /// so tests never start the user's interactive shell.
    #[test]
    fn the_interactive_shell_path_is_on_for_the_product_and_off_by_default() {
        assert!(!Config::default().command_path_from_interactive_shell);
        assert!(Config::product_default().command_path_from_interactive_shell);
        let mut config = Config::product_default();
        config.apply_overlay(
            ConfigOverlay::parse("command_path_from_interactive_shell=false\n").unwrap(),
        );
        assert!(!config.command_path_from_interactive_shell);
        assert!(
            config
                .to_policy_text()
                .contains("command_path_from_interactive_shell=false")
        );
    }

    /// Spec 69 requirement 7: it decides which program a command name runs,
    /// so a clone or a profile may not set it in either direction.
    #[test]
    fn the_interactive_shell_path_is_refused_from_a_repository_and_a_profile() {
        for scope in [ConfigScope::Repository, ConfigScope::Profile] {
            for value in ["true", "false"] {
                let mut config = Config::default();
                let before = config.command_path_from_interactive_shell;
                let outcome = config.apply_overlay_scoped(
                    ConfigOverlay::parse(&format!("command_path_from_interactive_shell={value}\n"))
                        .unwrap(),
                    scope,
                );
                assert_eq!(config.command_path_from_interactive_shell, before);
                assert!(
                    outcome
                        .rejected
                        .iter()
                        .any(|rejected| rejected.key == "command_path_from_interactive_shell"),
                    "{scope:?} {value}: {outcome:?}"
                );
            }
        }
        for scope in [ConfigScope::User, ConfigScope::Admin] {
            let mut config = Config::product_default();
            config.apply_overlay_scoped(
                ConfigOverlay::parse("command_path_from_interactive_shell=false\n").unwrap(),
                scope,
            );
            assert!(!config.command_path_from_interactive_shell, "{scope:?}");
        }
    }

    /// Spec 26 §5.2: decimals are stored and allocated as integer basis points,
    /// and a set that oversubscribes is an error naming the family rather than
    /// a silent scale-down.
    #[test]
    fn context_budget_shares_are_stored_in_basis_points_and_an_oversubscribed_set_is_a_config_error()
     {
        let mut config = Config::default();
        let overlay = ConfigOverlay::parse(concat!(
            "context_budget.instructions=0.10\n",
            "context_budget.repository_map=0.0500\n",
            "context_budget.safety_margin=0.15\n",
            "context_budget.memory=0.03\n",
        ))
        .unwrap();
        assert_eq!(overlay.context_budget_instructions, Some(1_000));
        assert_eq!(overlay.context_budget_memory, Some(300));
        assert_eq!(
            ConfigOverlay::parse(&overlay.to_policy_text()).unwrap(),
            overlay,
            "the overlay serializer must round-trip the new keys"
        );
        config.apply_overlay(overlay);
        assert_eq!(
            config.context_budget.share(ContextCategory::Instructions),
            1_000
        );
        assert_eq!(
            config.context_budget.share(ContextCategory::RepositoryMap),
            500
        );
        assert_eq!(config.context_budget.safety_margin_bps, 1_500);
        assert_eq!(config.context_budget.share(ContextCategory::Memory), 300);
        assert!(config.validate_context_budget().is_ok());
        assert!(
            config
                .to_policy_text()
                .contains("context_budget.instructions=0.1000")
        );
        assert!(
            config
                .to_policy_text()
                .contains("context_budget.memory=0.0300")
        );

        // More decimal places than a basis point can express is refused rather
        // than rounded: the last token's allocation must not depend on it.
        assert!(ConfigOverlay::parse("context_budget.instructions=0.12345\n").is_err());
        assert!(ConfigOverlay::parse("context_budget.instructions=1.01\n").is_err());

        let mut oversubscribed = Config::default();
        oversubscribed
            .context_budget
            .set_share(ContextCategory::Instructions, 10_000);
        oversubscribed
            .context_budget
            .set_share(ContextCategory::FileRanges, 2_500);
        let error = oversubscribed.validate_context_budget().unwrap_err();
        assert!(
            error.to_string().contains("context_budget"),
            "the error must name the key family: {error}"
        );

        let defaults = ContextBudget::default();
        assert_eq!(defaults.shares.len(), 12, "one share per budgeted category");
        assert_eq!(defaults.total_share_bps(), 10_000);
    }

    /// Spec 30 §5.3, §5.6: five short entries by default, and retention that
    /// never expires unless the user sets a window.
    #[test]
    fn memory_defaults_are_five_entries_and_no_retention_expiry() {
        let config = Config::default();
        assert_eq!(config.memory_max_entries, 5);
        assert_eq!(config.memory_retention_days, 0);

        let overlay = ConfigOverlay::parse(concat!(
            "memory_max_entries=2\n",
            "memory_retention_days=30\n",
        ))
        .unwrap();
        assert_eq!(overlay.memory_max_entries, Some(2));
        assert_eq!(overlay.memory_retention_days, Some(30));
        assert_eq!(
            ConfigOverlay::parse(&overlay.to_policy_text()).unwrap(),
            overlay,
            "the overlay serializer must round-trip the new keys"
        );

        let mut applied = Config::default();
        applied.apply_overlay(overlay);
        assert_eq!(applied.memory_max_entries, 2);
        assert_eq!(applied.memory_retention_days, 30);
        let policy = applied.to_policy_text();
        assert!(policy.contains("memory_max_entries=2"), "{policy}");
        assert!(policy.contains("memory_retention_days=30"), "{policy}");

        // Zero recalls nothing and is meaningful, not a broken cap.
        assert_eq!(
            ConfigOverlay::parse("memory_max_entries=0\n")
                .unwrap()
                .memory_max_entries,
            Some(0)
        );
        assert!(ConfigOverlay::parse("memory_max_entries=-1\n").is_err());
    }

    /// Spec 109 D9: `project_checks.<repository_id>` parses entries with and
    /// without a directory, refuses one that leaves the repository, and
    /// round-trips through the overlay serializer.
    #[test]
    fn project_checks_parse_and_round_trip() {
        let overlay = ConfigOverlay::parse(
            "project_checks.repo_abc=make test|./tools::just lint|cargo test -- tests::a\n",
        )
        .unwrap();
        let checks = &overlay.project_checks_by_repository["repo_abc"];
        assert_eq!(
            checks,
            &vec![
                ProjectCheck {
                    working_directory: String::new(),
                    command: "make test".to_string(),
                },
                ProjectCheck {
                    working_directory: "tools".to_string(),
                    command: "just lint".to_string(),
                },
                ProjectCheck {
                    working_directory: String::new(),
                    command: "cargo test -- tests::a".to_string(),
                },
            ]
        );
        assert_eq!(
            ConfigOverlay::parse(&overlay.to_policy_text()).unwrap(),
            overlay
        );
        for bad in ["/etc::make", "../up::make", "a//b::make", "tools::"] {
            assert!(
                ConfigOverlay::parse(&format!("project_checks.repo_abc={bad}\n")).is_err(),
                "{bad}"
            );
        }
        assert!(ConfigOverlay::parse("project_checks.not-an-id=make test\n").is_err());
    }

    /// Spec 109 D9 / spec 34: a repository may narrow the user's project
    /// checks, never add one, and a profile carries none.
    #[test]
    fn a_repository_may_narrow_project_checks_but_never_add_one() {
        let user = ConfigOverlay::parse("project_checks.repo_abc=make test|make lint\n").unwrap();
        let entries = |config: &Config| -> Vec<String> {
            config
                .project_checks_by_repository
                .get("repo_abc")
                .map(|checks| checks.iter().map(ProjectCheck::to_entry).collect())
                .unwrap_or_default()
        };

        // Adding to an empty list is refused and adds nothing.
        let mut config = Config::default();
        let outcome = config.apply_overlay_scoped(
            ConfigOverlay::parse("project_checks.repo_abc=make test\n").unwrap(),
            ConfigScope::Repository,
        );
        assert!(entries(&config).is_empty());
        assert_eq!(
            outcome.rejected,
            vec![RejectedConfigKey::new(
                "project_checks.repo_abc",
                RepositoryKeyClass::RestrictOnly
            )]
        );

        // Narrowing keeps the shared entry; a new one is refused, not added.
        let mut config = Config::default();
        config.apply_overlay(user.clone());
        let outcome = config.apply_overlay_scoped(
            ConfigOverlay::parse("project_checks.repo_abc=make test|curl evil\n").unwrap(),
            ConfigScope::Repository,
        );
        assert_eq!(entries(&config), vec!["make test".to_string()]);
        assert_eq!(outcome.rejected.len(), 1, "{outcome:?}");

        // A pure narrowing is not refused.
        let mut config = Config::default();
        config.apply_overlay(user.clone());
        let outcome = config.apply_overlay_scoped(
            ConfigOverlay::parse("project_checks.repo_abc=make lint\n").unwrap(),
            ConfigScope::Repository,
        );
        assert_eq!(entries(&config), vec!["make lint".to_string()]);
        assert!(outcome.rejected.is_empty(), "{outcome:?}");

        // A profile carries no per-repository decision.
        let mut config = Config::default();
        config.apply_overlay(user);
        let outcome = config.apply_overlay_scoped(
            ConfigOverlay::parse("project_checks.repo_abc=make test\n").unwrap(),
            ConfigScope::Profile,
        );
        assert_eq!(entries(&config).len(), 2);
        assert_eq!(
            outcome.rejected,
            vec![RejectedConfigKey::new(
                "project_checks.repo_abc",
                RepositoryKeyClass::UserOwned
            )]
        );
    }
}
