use crate::command_parse::{PARAMETER_MARK, ShellParameters};
use crate::command_reads::{
    FileSetRead, GLOB_MARK, GitRead, LeftOut, blocked_read, files_named_by,
    protected_files_in_search,
};
use crate::command_rules::{
    BuiltInDefault, CommandRule, Decider, RuleContext, RuleEffect, RuleEvaluation, RuleVerdict,
    evaluate_command,
};
use crate::config::{CommandAccess, Config, ConfigScope, RepositoryConfigReport};
use crate::error::Result;
use crate::path_policy::PathPolicy;
use crate::repository_map::RootCommand;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CommandRisk {
    Low,
    Medium,
    High,
    Blocked,
}

impl CommandRisk {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Blocked => "blocked",
        }
    }
}

/// Why a command needs approval or is blocked, as a value rather than only a
/// display string (spec 62 §5.1). The set is closed: a new variant is a design
/// decision. `Setting` and `ProfileBlocked` are wired by Task 2; Task 1 lands
/// the classifier-branch and path-escalation causes.
///
/// `Serialize`/`Deserialize` exist so a stored proposal round-trips the values
/// themselves, not only [`Self::as_str`]'s names (spec 62 Task 5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalCause {
    /// Read back from proposals stored before command rules decided (spec
    /// 111 Task 4); a command is now denied by a [`Self::RuleDenied`].
    Blocklisted {
        rule: String,
    },
    /// Read back from proposals stored before command rules decided; a
    /// command is now blocked by a [`Self::BuiltInDefault`].
    Destructive {
        pattern: String,
    },
    /// A `deny` command rule decided (spec 111 D7). `rule` is the rule as
    /// written (`deny git push *`), `source` where it came from.
    RuleDenied {
        rule: String,
        source: String,
    },
    /// An `ask` command rule decided.
    RuleAsks {
        rule: String,
        source: String,
    },
    /// One of Damaian's built-in defaults blocked the command and no rule of
    /// the user's allows it (spec 111 D5). `name` is
    /// [`BuiltInDefault::as_str`]; `detail` what it saw ("recursive `rm` of
    /// `/`").
    BuiltInDefault {
        name: String,
        detail: String,
    },
    /// The command cannot be analysed, so it asks and no rule can allow it
    /// (spec 111 requirement 4). Only named when nothing else asks.
    Unanalysable {
        reason: String,
    },
    /// A read whose files Damaian could not list beforehand, so it cannot say
    /// that none of them is protected (spec 64 §5.8).
    UncheckedRead {
        reason: String,
    },
    ShellControl {
        constructs: String,
    },
    Docker,
    HighRisk {
        keyword: String,
    },
    Network {
        keyword: String,
    },
    Unknown {
        program: String,
    },
    RestrictedPath {
        path: String,
    },
    OutsideRepository {
        path: String,
    },
    Setting {
        key: String,
        source: Option<String>,
    },
    ProfileBlocked {
        access: CommandAccess,
    },
    /// A `before_tool` hook asked for a human before an otherwise automatic
    /// command (spec 32 `context.md` §4). The hook's own redacted reason is
    /// carried so the card names why, not merely that a hook was involved.
    HookRequested {
        hook: String,
        reason: String,
    },
}

impl ApprovalCause {
    /// The variant name, as it appears in the audit record (`shell_control`,
    /// `outside_repository`, …). The audit carries names only, so no command
    /// text or path from a cause reaches it.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Blocklisted { .. } => "blocklisted",
            Self::Destructive { .. } => "destructive",
            Self::RuleDenied { .. } => "rule_denied",
            Self::RuleAsks { .. } => "rule_asks",
            Self::BuiltInDefault { .. } => "built_in_default",
            Self::Unanalysable { .. } => "unanalysable",
            Self::UncheckedRead { .. } => "unchecked_read",
            Self::ShellControl { .. } => "shell_control",
            Self::Docker => "docker",
            Self::HighRisk { .. } => "high_risk",
            Self::Network { .. } => "network",
            Self::Unknown { .. } => "unknown",
            Self::RestrictedPath { .. } => "restricted_path",
            Self::OutsideRepository { .. } => "outside_repository",
            Self::Setting { .. } => "setting",
            Self::ProfileBlocked { .. } => "profile_blocked",
            Self::HookRequested { .. } => "hook_requested",
        }
    }

    /// The first line of an approval prompt, in plain words (spec 62 §5.1).
    pub fn plain_words(&self) -> String {
        match self {
            Self::Blocklisted { rule } => {
                format!("Blocked: matches *Commands that are always blocked* (`{rule}`)")
            }
            Self::Destructive { pattern } => format!("Blocked: `{pattern}` can destroy work"),
            Self::RuleDenied { rule, source } => {
                format!(
                    "Blocked by {} `{rule}` ({source} config)",
                    rule_owner(source)
                )
            }
            Self::RuleAsks { rule, source } => {
                format!(
                    "Asks first: {} `{rule}` ({source} config)",
                    rule_owner(source)
                )
            }
            Self::BuiltInDefault { detail, .. } => {
                format!("Blocked: Damaian would block this ({detail}); no rule of yours allows it")
            }
            Self::Unanalysable { reason } => format!(
                "Asks first: Damaian cannot analyse this command (it {reason}), so no rule can \
                 allow it"
            ),
            Self::UncheckedRead { reason } => {
                format!("Asks first: Damaian cannot check which files it reads ({reason})")
            }
            Self::ShellControl { constructs } => format!(
                "Asks first: uses {constructs} — Damaian never runs shell control without asking"
            ),
            Self::Docker => "Asks first: Docker commands always ask".to_string(),
            Self::HighRisk { keyword } => {
                format!("Asks first: `{keyword}` changes your system or repository")
            }
            Self::Network { keyword } => format!("Asks first: may use the network (`{keyword}`)"),
            Self::Unknown { program } => {
                format!("Asks first: Damaian does not know what `{program}` does")
            }
            Self::RestrictedPath { path } => {
                format!("Asks first: reads `{path}`, which the policy restricts")
            }
            Self::OutsideRepository { path } => {
                format!("Asks first: refers to `{path}`, outside the repository")
            }
            Self::Setting { key, source } => {
                let label = crate::effective_policy::rule_label(key).unwrap_or_else(|| key.clone());
                match source {
                    Some(source) => format!("Asks first: “{label}” is on (set by {source})"),
                    // No report was threaded in, so the source is unknown;
                    // claiming "default" would misattribute a key the user set.
                    None => format!("Asks first: “{label}” is on"),
                }
            }
            Self::ProfileBlocked { access } => format!(
                "Blocked: the permission profile allows {} commands only",
                access.as_str()
            ),
            Self::HookRequested { hook, reason } => {
                format!("Asks first: hook `{hook}` requested it: {reason}")
            }
        }
    }
}

/// "your rule", "repository rule": whose rule a card names (spec 111 D7).
fn rule_owner(source: &str) -> String {
    match source {
        "user" => "your rule".to_string(),
        "admin" => "the administrator's rule".to_string(),
        other => format!("{other} rule"),
    }
}

/// What decided a command under the command rules (spec 111 D7), for the
/// card and the audit: the rule as written and its source, or Damaian's
/// built-in default. Stored with the proposal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecidingRule {
    /// `allow`, `ask` or `deny`.
    pub effect: String,
    /// The rule as written (`allow rm -rf /tmp/**`), or for a built-in
    /// default what it saw (recursive `rm` of `/`).
    pub rule: String,
    /// `user`, `admin`, `repository`, `profile`, `session`, or `default`
    /// for a built-in default.
    pub source: String,
    /// The built-in block a user's `allow` lifted, when it did.
    pub overrides: Option<BuiltInOverride>,
}

/// A built-in default a rule of the user's overrode (D7): warned on the card
/// and audited as `command_rule_override`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuiltInOverride {
    /// [`BuiltInDefault::as_str`], the name the audit record carries.
    pub name: String,
    /// What the default saw: recursive `rm` of `/tmp`.
    pub detail: String,
}

impl DecidingRule {
    fn from_decider(decider: &Decider, effect: RuleVerdict) -> Self {
        let effect = match effect {
            RuleVerdict::Allow => "allow",
            RuleVerdict::Ask => "ask",
            _ => "deny",
        };
        match decider {
            Decider::Rule(rule) => Self {
                effect: effect.to_string(),
                rule: rule.text(),
                source: rule.source.as_str().to_string(),
                overrides: None,
            },
            Decider::BuiltIn(denial) => Self {
                effect: effect.to_string(),
                rule: denial.detail.clone(),
                source: "default".to_string(),
                overrides: None,
            },
        }
    }

    /// The card's line naming what decided: "Allowed by your rule `allow
    /// cargo test` (user config)".
    pub fn summary(&self) -> String {
        if self.source == "default" {
            return format!("Damaian's default: {}", self.rule);
        }
        if self.source == "session" {
            return "Approved for this session".to_string();
        }
        let verb = match self.effect.as_str() {
            "allow" => "Allowed by",
            "ask" => "Asked by",
            _ => "Denied by",
        };
        format!(
            "{verb} {} `{}` ({} config)",
            rule_owner(&self.source),
            self.rule,
            self.source
        )
    }

    /// The warning a card shows when this rule lifted a built-in block (D7):
    /// "Damaian would block this: recursive `rm` of `/tmp`. Your rule `…`
    /// allows it."
    pub fn warning(&self) -> Option<String> {
        let overridden = self.overrides.as_ref()?;
        let owner = rule_owner(&self.source);
        let mut owner_capitalised = owner.chars();
        let owner = owner_capitalised
            .next()
            .map(|first| first.to_uppercase().collect::<String>() + owner_capitalised.as_str())
            .unwrap_or_default();
        Some(format!(
            "Damaian would block this: {}. {owner} `{}` allows it.",
            overridden.detail, self.rule
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandClassification {
    pub command: String,
    pub risk: CommandRisk,
    pub blocked: bool,
    pub requires_approval: bool,
    /// The rendered plain words of [`Self::causes`]; derived, never set
    /// directly, so the string and the value cannot drift (spec 62 §5.1).
    pub reasons: Vec<String>,
    /// Why the command needs approval or is blocked, most decisive first
    /// (blocking before approval). Empty for a command that runs without a
    /// reason, such as an allowlisted or admitted read-only command.
    pub causes: Vec<ApprovalCause>,
    pub expected_effects: String,
    pub may_use_network: bool,
    /// The command rule or built-in default that decided (spec 111 D7);
    /// `None` when no rule matched and Damaian's other defaults decided.
    pub rule: Option<DecidingRule>,
}

impl CommandClassification {
    fn new(
        command: String,
        risk: CommandRisk,
        blocked: bool,
        requires_approval: bool,
        causes: Vec<ApprovalCause>,
        expected_effects: String,
        may_use_network: bool,
    ) -> Self {
        let reasons = causes.iter().map(ApprovalCause::plain_words).collect();
        Self {
            command,
            risk,
            blocked,
            requires_approval,
            reasons,
            causes,
            expected_effects,
            may_use_network,
            rule: None,
        }
    }

    /// What Plan and Review mode allow, and what `command_access=read_only`
    /// allows: low risk, no approval, *and* read-only by its text. The third
    /// check stops the allowlist, which also yields low risk with no approval,
    /// from widening either one (spec 20 `context.md` §5). One function, so the
    /// mode and the profile cannot drift apart.
    pub(crate) fn is_read_only_without_approval(&self) -> bool {
        self.risk == CommandRisk::Low
            && !self.requires_approval
            && is_low_risk_read_only(&self.command)
    }
}

#[derive(Debug, Clone)]
pub struct ProjectCommand {
    pub name: String,
    pub command: String,
    pub risk: CommandRisk,
}

/// Every manifest that gives a directory project commands, in the order
/// `detect_project_commands` checks them. Root detection (spec 24) reads this
/// list, so a directory is a root exactly when it has something to run. A
/// test ties the two together (`every_root_manifest_gives_its_directory_a_command`).
pub const PROJECT_MANIFESTS: [&str; 8] = [
    "package.json",
    "pyproject.toml",
    "pytest.ini",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "go.mod",
    "Cargo.toml",
];

/// Lock files and the package manager each belongs to (spec 122 requirement
/// 27), in the order they decide within one directory. npm's come first: a
/// project that keeps one beside another manager's ran npm before Damaian
/// read lock files, and still does.
pub(crate) const LOCK_FILES: [(&str, &str); 6] = [
    ("package-lock.json", "npm"),
    ("npm-shrinkwrap.json", "npm"),
    ("pnpm-lock.yaml", "pnpm"),
    ("yarn.lock", "yarn"),
    ("bun.lock", "bun"),
    ("bun.lockb", "bun"),
];

/// Whether a file named `file_name` decides how another directory's commands
/// are run. The map's fingerprint covers these even when the index skips them
/// (`bun.lockb` is binary, a lock file may be too large).
pub(crate) fn selects_a_runner(file_name: &str) -> bool {
    LOCK_FILES
        .iter()
        .any(|(lock_file, _)| *lock_file == file_name)
        || matches!(file_name, "gradlew" | "mvnw")
}

/// `directory` and the directories above it, up to and including `boundary`.
/// Only `directory` when it is not inside `boundary`.
fn directories_up_to<'a>(
    directory: &'a Path,
    boundary: &Path,
) -> impl Iterator<Item = &'a Path> + use<'a> {
    let levels = directory
        .strip_prefix(boundary)
        .map_or(0, |inside| inside.components().count());
    directory.ancestors().take(levels + 1)
}

/// The package manager whose lock file is nearest above `directory`, npm when
/// there is none.
fn package_manager(directory: &Path, boundary: &Path) -> &'static str {
    directories_up_to(directory, boundary)
        .find_map(|level| {
            LOCK_FILES
                .iter()
                .find(|(lock_file, _)| level.join(lock_file).is_file())
        })
        .map_or("npm", |(_, manager)| manager)
}

/// How `directory` runs the build tool `tool`: by the project's own wrapper,
/// as a path relative to `directory`, or by name when there is none.
fn build_tool(directory: &Path, boundary: &Path, wrapper: &str, tool: &str) -> String {
    directories_up_to(directory, boundary)
        .position(|level| level.join(wrapper).is_file())
        .map_or_else(
            || tool.to_string(),
            |levels| match levels {
                0 => format!("./{wrapper}"),
                _ => format!("{}{wrapper}", "../".repeat(levels)),
            },
        )
}

#[derive(Debug, Clone)]
pub struct CommandPolicy {
    config: Config,
    /// Where each scalar policy key came from, derived from the
    /// [`RepositoryConfigReport`] at load time so the `Setting` cause can name
    /// the source without re-resolving config (spec 62 Correction C4). `None`
    /// when the policy was built from a bare [`Config`], in which case the
    /// source is unknown and the `Setting` plain words omit it.
    sources: Option<BTreeMap<String, ConfigScope>>,
    /// The report the policy was built with, so the migrated old command
    /// keys keep the source of the scope that set them (spec 111 D6).
    report: Option<RepositoryConfigReport>,
    /// The user's home directory, so `~` in a command or a rule resolves;
    /// without it such a command cannot be analysed (spec 111 Task 2).
    home: Option<PathBuf>,
    /// The old text checks (`command_blocklist`, `command_allowlist`, the
    /// destructive patterns) decide instead of the command rules. Only the
    /// equivalence corpus sets it, through [`Self::deciding_by_legacy_keys`].
    legacy_keys_decide: bool,
}

/// `$HOME`, when it names an absolute directory.
pub(crate) fn home_directory() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
}

impl CommandPolicy {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            sources: None,
            report: None,
            home: home_directory(),
            legacy_keys_decide: false,
        }
    }

    /// The policy as it decided before command rules (spec 111 Task 4): the
    /// old keys and the destructive text patterns. Kept only so
    /// `tests/command_rule_equivalence.rs` can replay the old decisions
    /// beside the rules; it goes with the old keys (D6).
    #[doc(hidden)]
    pub fn deciding_by_legacy_keys(mut self) -> Self {
        self.legacy_keys_decide = true;
        self
    }

    /// Replaces the home directory `~` resolves to, for tests that must not
    /// depend on the machine's.
    #[doc(hidden)]
    pub fn with_home(mut self, home: Option<PathBuf>) -> Self {
        self.home = home;
        self
    }

    /// [`Self::new`] with the source attribution `report` recorded, so the
    /// `Setting` cause can name user/repository/profile without a second
    /// resolver. A key absent from the report is left at its built-in default,
    /// which is still a real source worth naming.
    pub fn new_with_report(config: Config, report: &RepositoryConfigReport) -> Self {
        // `applied` is in scope order (user, repository, admin, profile), so
        // the last entry for a key is the scope that holds it now — the same
        // attribution `EffectivePolicy::from_load` derives.
        let sources = report
            .applied
            .iter()
            .map(|applied| (applied.key.clone(), applied.scope))
            .collect();
        Self {
            config,
            sources: Some(sources),
            report: Some(report.clone()),
            home: home_directory(),
            legacy_keys_decide: false,
        }
    }

    /// Every command rule in force for the repository at `repository_root`,
    /// in evaluation order within each source (D1, D10): the old keys read
    /// as rules first, then the `command_rule` lines, so the user's own
    /// rules win over a migrated entry of the same source.
    pub fn command_rules(&self, repository_root: &Path) -> Vec<CommandRule> {
        let mut rules = self
            .config
            .legacy_command_rules(repository_root, self.home.as_deref(), self.report.as_ref())
            .rules;
        rules.extend(self.config.command_rules.iter().cloned());
        rules.extend(self.session_rules());
        rules
    }

    /// The approvals of the session whose turn runs on this thread, as
    /// session rules (spec 109 D5, spec 111 D2), consulted last. None when no
    /// turn set a session, or when config turned the option off: a
    /// repository that disables it also stops earlier approvals applying.
    fn session_rules(&self) -> Vec<CommandRule> {
        if !self.config.session_command_approval {
            return Vec::new();
        }
        let Some(session_id) = crate::session_approval::current_session() else {
            return Vec::new();
        };
        crate::session::SessionStore::new(&self.config.data_dir)
            .command_session_approvals(&session_id)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|approval| {
                CommandRule::session(
                    &approval.command,
                    Path::new(&approval.directory),
                    self.home.as_deref(),
                    self.config.shell_parameters(),
                )
                .ok()
            })
            .collect()
    }

    /// Whether **Approve for this session** may be offered for `command` in
    /// `working_directory` (spec 109 D5): `Ok` when it may, otherwise why
    /// not, in words for the card.
    pub fn session_approvable(
        &self,
        command: &str,
        repository_root: &Path,
        working_directory: &Path,
    ) -> std::result::Result<(), String> {
        let classification = self.classify_at(command, repository_root, working_directory);
        match session_approval_refusal(
            &self.config,
            &classification.command,
            &classification.causes,
            classification.blocked,
            classification.requires_approval,
            repository_root,
            working_directory,
        ) {
            None => Ok(()),
            Some(reason) => Err(reason),
        }
    }

    /// The policy configuration in effect, so callers that need to reason
    /// about approval settings can do so without reloading it from disk and
    /// risking a different answer than the one this policy is enforcing.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// The `Setting` cause for a `require_approval_for_*` key, naming the key
    /// and where it came from (spec 62 §5.1).
    fn setting_cause(&self, key: &str) -> ApprovalCause {
        ApprovalCause::Setting {
            key: key.to_string(),
            source: self.setting_source(key),
        }
    }

    /// The source of `key` as a person reads it: `Some("user")`,
    /// `Some("repository")`, `Some("admin")`, `Some("profile")`, or
    /// `Some("default")` when a report was supplied and no scope set the key.
    /// `None` when no report was supplied, because the source is genuinely
    /// unknown then — reporting "default" would misattribute a key the user
    /// turned on themselves.
    fn setting_source(&self, key: &str) -> Option<String> {
        let sources = self.sources.as_ref()?;
        Some(
            sources
                .get(key)
                .map(|scope| scope_source(*scope))
                .unwrap_or("default")
                .to_string(),
        )
    }

    /// Classifies a command run at the repository root. Every caller that
    /// predates spec 24 passes the root, so this is [`Self::classify_at`]
    /// with the two halves of the location equal.
    pub fn classify(&self, command: &str, working_directory: &Path) -> CommandClassification {
        self.classify_at(command, working_directory, working_directory)
    }

    /// Classifies a command run in `working_directory`, inside the repository
    /// at `repository_root` (spec 24 `context.md` §1). Relative paths in the
    /// command resolve against the directory, but containment is checked
    /// against the repository root, and a directory other than the root only
    /// matches allowlist entries qualified with it (`context.md` §2). So a
    /// root changes where a command runs, never what it may reach or whether
    /// it needs approval.
    pub fn classify_at(
        &self,
        command: &str,
        repository_root: &Path,
        working_directory: &Path,
    ) -> CommandClassification {
        let location = relative_location(repository_root, working_directory);
        let (mut classification, admission) = self.classify_pattern(
            command,
            repository_root,
            working_directory,
            location.as_deref(),
        );
        // A command the user's rules allow runs as they decided (spec 111
        // D2): no outside-the-repository default asks about it, since `allow
        // rm -rf /tmp/**` names a place outside on purpose. The profile's
        // `command_access` below still applies: a profile only tightens.
        let allowed_by_rule = classification
            .rule
            .as_ref()
            .is_some_and(|rule| rule.effect == "allow");
        if !classification.blocked && !allowed_by_rule && location.is_none() {
            escalate(
                &mut classification,
                ApprovalCause::OutsideRepository {
                    path: working_directory.to_string_lossy().into_owned(),
                },
            );
        }
        if let Some(admission) = &admission {
            // Spec 64 requirements 3–4: an admitted read-only command's
            // paths, and the directory it runs in, go through the same
            // restricted patterns `read_file` honours. This replaces the
            // outside-root heuristic below for these commands.
            let path_policy = PathPolicy::new(&self.config);
            if let Some(relative) = location.as_deref()
                && let Some(restricted) = restricted_reach(&path_policy, relative, true)
            {
                escalate(
                    &mut classification,
                    ApprovalCause::RestrictedPath { path: restricted },
                );
            }
            // Requirement 6: a leading `cd <dir>` is held to the same rules
            // as the working directory, and everything after it runs, and
            // so resolves, there. It must name a directory that exists:
            // otherwise `cdable_vars` or `CDPATH` may find one elsewhere.
            for cause in self.admission_causes(admission, repository_root, working_directory) {
                escalate(&mut classification, cause);
            }
        } else if !classification.blocked
            && !allowed_by_rule
            && let Some(path) = escaping_path_outside_root(
                &classification.command,
                repository_root,
                working_directory,
            )
        {
            escalate(
                &mut classification,
                ApprovalCause::OutsideRepository { path },
            );
        }
        // After the whole classification, so the block never has to invent a
        // risk (spec 31 proposal §4) and sees the outside-root approval, the way
        // Plan mode does. After the allowlist too: Allow Always cannot outrank
        // a profile. The block is a `ProfileBlocked` cause (spec 62 §5.1), so
        // the reason and the value cannot drift.
        if !classification.blocked
            && !command_access_permits(self.config.command_access, &classification)
        {
            classification.blocked = true;
            let cause = ApprovalCause::ProfileBlocked {
                access: self.config.command_access,
            };
            classification.reasons.push(cause.plain_words());
            classification.causes.push(cause);
        }
        classification
    }

    /// Why the folder and the files of an admitted command make it ask. Empty
    /// when it may run.
    fn admission_causes(
        &self,
        admission: &Admission,
        repository_root: &Path,
        working_directory: &Path,
    ) -> Vec<ApprovalCause> {
        let path_policy = PathPolicy::new(&self.config);
        let mut causes = Vec::new();
        let mut directories = Vec::new();
        if let Some(target) = &admission.directory {
            let directory = normalize_lexically(&working_directory.join(target));
            if !directory.is_dir() {
                causes.push(ApprovalCause::Unknown {
                    program: "cd".to_string(),
                });
            }
            causes.extend(
                check_path_argument(
                    &path_policy,
                    repository_root,
                    working_directory,
                    &PathArgument::relative_to_working_directory(target),
                )
                .map(|finding| finding.cause(target)),
            );
            directories.push(directory);
        }
        // Without `cd`, or after a `;`, which runs even when `cd` failed.
        if directories.is_empty()
            || (admission.runs_when_cd_failed
                && directories[0] != normalize_lexically(working_directory))
        {
            directories.push(working_directory.to_path_buf());
        }
        for directory in &directories {
            for path in &admission.paths {
                let named = if path.text.contains(GLOB_MARK) {
                    match files_named_by(&path.text, repository_root, directory) {
                        Ok(files) => files
                            .into_iter()
                            .map(|text| PathArgument {
                                text,
                                ..path.clone()
                            })
                            .collect(),
                        Err(cause) => {
                            causes.push(cause);
                            continue;
                        }
                    }
                } else {
                    vec![path.clone()]
                };
                causes.extend(named.iter().find_map(|path| {
                    check_path_argument(&path_policy, repository_root, directory, path)
                        .map(|finding| finding.cause(&path.text))
                }));
            }
        }
        // Listing files costs time, so only a command that would run is worth
        // it.
        if causes.is_empty() && relative_location(repository_root, working_directory).is_some() {
            for directory in &directories {
                for read in &admission.reads {
                    causes.extend(blocked_read(read, &path_policy, repository_root, directory));
                }
            }
        }
        let mut outside = false;
        causes.retain(|cause| {
            !matches!(cause, ApprovalCause::OutsideRepository { .. })
                || !std::mem::replace(&mut outside, true)
        });
        causes
    }

    /// The protected files a folder search would read without naming them,
    /// when they are the only reason it asks. The model can leave them out, so
    /// the user need not be asked (spec 64 §5.9). Empty for every other
    /// command, also for one that names a protected file.
    pub(crate) fn protected_files_a_search_meets(
        &self,
        command: &str,
        repository_root: &Path,
        working_directory: &Path,
    ) -> Vec<String> {
        let classification = self.classify_at(command, repository_root, working_directory);
        let [ApprovalCause::RestrictedPath { path }] = classification.causes.as_slice() else {
            return Vec::new();
        };
        let ReadOnlyVerdict::Admitted(admission) = read_only_verdict(&classification.command)
        else {
            return Vec::new();
        };
        if classification.blocked || admission.runs_when_cd_failed {
            return Vec::new();
        }
        let directory = match &admission.directory {
            Some(target) => normalize_lexically(&working_directory.join(target)),
            None => working_directory.to_path_buf(),
        };
        let named_only = Admission {
            reads: Vec::new(),
            ..admission.clone()
        };
        if !self
            .admission_causes(&named_only, repository_root, working_directory)
            .is_empty()
        {
            return Vec::new();
        }
        let path_policy = PathPolicy::new(&self.config);
        let files: Vec<String> = admission
            .reads
            .iter()
            .flat_map(|read| {
                protected_files_in_search(read, &path_policy, repository_root, &directory)
            })
            .collect();
        // The cause may be another read's, such as a diff's.
        if files.contains(path) {
            files
        } else {
            Vec::new()
        }
    }

    /// `location` is the working directory relative to the repository root:
    /// `Some("")` at the root, `None` outside the repository. The second
    /// half is the `cd` directory and path arguments of a command admitted
    /// as read-only, which `classify_at` still has to check (spec 64
    /// requirements 3, 4 and 6); `None` for every other command.
    fn classify_pattern(
        &self,
        command: &str,
        repository_root: &Path,
        working_directory: &Path,
        location: Option<&str>,
    ) -> (CommandClassification, Option<Admission>) {
        let normalized = command.trim().to_string();
        let verdict = read_only_verdict(&normalized);
        let (classification, admitted_read_only) = if self.legacy_keys_decide {
            self.classify_by_legacy_keys(normalized, command, location, &verdict)
        } else {
            self.classify_text(
                normalized,
                command,
                repository_root,
                working_directory,
                &verdict,
            )
        };
        let admitted = match verdict {
            ReadOnlyVerdict::Admitted(admission) if admitted_read_only => Some(admission),
            _ => None,
        };
        (classification, admitted)
    }

    /// The command rules decide (spec 111 Task 4): a `deny` from any part
    /// blocks, an all-`allow` chain runs, an `ask` asks; a command no rule
    /// decides, and no built-in default blocks, goes to Damaian's other
    /// defaults ([`Self::classify_by_defaults`]: read-only admission, the
    /// approval causes). A command that cannot be analysed asks, or is
    /// blocked when its text starts like a `deny` (D12).
    fn classify_text(
        &self,
        normalized: String,
        command: &str,
        repository_root: &Path,
        working_directory: &Path,
        verdict: &ReadOnlyVerdict,
    ) -> (CommandClassification, bool) {
        let rules = self.command_rules(repository_root);
        let evaluation = evaluate_command(
            &normalized,
            &rules,
            &RuleContext {
                repository_root,
                working_directory,
                home: self.home.as_deref(),
                // The user's opt-in reaches the rules only; the read-only
                // boundary keeps the default set (D11).
                shell_parameters: self.config.shell_parameters(),
            },
        );
        match &evaluation {
            RuleEvaluation::Unanalysable {
                denied_by: Some(decider),
                ..
            } => (
                self.denied_classification(normalized, command, decider),
                false,
            ),
            RuleEvaluation::Unanalysable { reason, .. } => {
                let (mut classification, admitted) =
                    self.classify_by_defaults(normalized, command, verdict);
                // Requirement 4: it asks whatever the defaults say. They
                // already ask for nearly everything unanalysable, and then
                // their cause is the clearer one.
                let checked = admitted
                    && self.no_rule_limits(command, &rules, repository_root, working_directory);
                if !classification.requires_approval && !classification.blocked && !checked {
                    escalate(
                        &mut classification,
                        ApprovalCause::Unanalysable {
                            reason: reason.clone(),
                        },
                    );
                }
                (classification, admitted)
            }
            RuleEvaluation::Parts(parts) => match evaluation.verdict() {
                RuleVerdict::Deny => {
                    let decider = parts
                        .iter()
                        .find(|part| part.verdict == RuleVerdict::Deny)
                        .and_then(|part| part.decided_by.as_ref())
                        .expect("a denied part names what denied it");
                    (
                        self.denied_classification(normalized, command, decider),
                        false,
                    )
                }
                RuleVerdict::Allow => (
                    self.allowed_classification(normalized, command, parts),
                    false,
                ),
                RuleVerdict::Ask => {
                    let part = parts
                        .iter()
                        .find(|part| part.verdict == RuleVerdict::Ask)
                        .expect("an asking chain has an asking part");
                    let Some(Decider::Rule(rule)) = &part.decided_by else {
                        unreachable!("only a rule asks; a built-in default only denies")
                    };
                    let (mut classification, admitted) =
                        self.classify_by_defaults(normalized, command, verdict);
                    let cause = ApprovalCause::RuleAsks {
                        rule: rule.text(),
                        source: rule.source.as_str().to_string(),
                    };
                    // The rule is what decided, so it leads the causes; the
                    // defaults' own reasons follow it.
                    classification.requires_approval = true;
                    if classification.risk == CommandRisk::Low {
                        classification.risk = CommandRisk::Medium;
                    }
                    classification.reasons.insert(0, cause.plain_words());
                    classification.causes.insert(0, cause);
                    classification.rule = Some(DecidingRule::from_decider(
                        &Decider::Rule(rule.clone()),
                        RuleVerdict::Ask,
                    ));
                    (classification, admitted)
                }
                RuleVerdict::Default if session_check_with_filters(&normalized, parts) => (
                    self.allowed_classification(normalized, command, parts),
                    false,
                ),
                RuleVerdict::Default => self.classify_by_defaults(normalized, command, verdict),
            },
        }
    }

    /// Whether no rule makes an admitted read-only line ask that the rules
    /// could not analyse because of a `*` or a heading of `=` signs.
    ///
    /// The rules then see the line with each word quoted. A quoted `*` hides
    /// which files it stands for, so an `ask` or `deny` rule for the program
    /// keeps the line asking, whatever files the rule names. An `allow` rule
    /// has no say: the read-only boundary still checks the files.
    fn no_rule_limits(
        &self,
        command: &str,
        rules: &[CommandRule],
        repository_root: &Path,
        working_directory: &Path,
    ) -> bool {
        let Some(line) = shell_line(command.trim())
            .filter(|line| line.expansion.is_none() && line.parameter_words.is_empty())
        else {
            return false;
        };
        let limited = line
            .commands
            .iter()
            .filter(|words| words.iter().any(|word| word.contains(GLOB_MARK)))
            .any(|words| {
                rules
                    .iter()
                    .filter(|rule| rule.effect != RuleEffect::Allow)
                    .any(|rule| may_name_program(&rule.pattern, &words[0]))
            });
        if limited {
            return false;
        }
        let evaluation = evaluate_command(
            &quoted_line(&line),
            rules,
            &RuleContext {
                repository_root,
                working_directory,
                home: self.home.as_deref(),
                shell_parameters: self.config.shell_parameters(),
            },
        );
        matches!(
            evaluation.verdict(),
            RuleVerdict::Default | RuleVerdict::Allow
        )
    }

    /// Blocked by a `deny` rule or a built-in default.
    fn denied_classification(
        &self,
        normalized: String,
        command: &str,
        decider: &Decider,
    ) -> CommandClassification {
        let cause = match decider {
            Decider::Rule(rule) => ApprovalCause::RuleDenied {
                rule: rule.text(),
                source: rule.source.as_str().to_string(),
            },
            Decider::BuiltIn(denial) => ApprovalCause::BuiltInDefault {
                name: denial.default.as_str().to_string(),
                detail: denial.detail.clone(),
            },
        };
        let mut classification = CommandClassification::new(
            normalized,
            CommandRisk::Blocked,
            true,
            true,
            vec![cause],
            "Blocked by local policy".to_string(),
            may_use_network(command),
        );
        classification.rule = Some(DecidingRule::from_decider(decider, RuleVerdict::Deny));
        classification
    }

    /// Every part allowed by a rule of the user's (or admin's): it runs
    /// without asking unless every command must ask. The card names the
    /// rule of a part that lifted a built-in block first, so the warning is
    /// never hidden behind an ordinary allow (D7).
    fn allowed_classification(
        &self,
        normalized: String,
        command: &str,
        parts: &[crate::command_rules::PartDecision],
    ) -> CommandClassification {
        let deciding = parts
            .iter()
            .find(|part| part.overrides_built_in())
            .or_else(|| parts.first())
            .expect("an allowed chain has a part");
        let mut rule = deciding
            .decided_by
            .as_ref()
            .map(|decider| DecidingRule::from_decider(decider, RuleVerdict::Allow));
        let overridden = deciding
            .built_in
            .as_ref()
            .filter(|_| deciding.overrides_built_in());
        if let (Some(rule), Some(denial)) = (rule.as_mut(), overridden) {
            rule.overrides = Some(BuiltInOverride {
                name: denial.default.as_str().to_string(),
                detail: denial.detail.clone(),
            });
        }
        // The same as the old allowlist branch: `require_approval_for_all_commands`
        // still asks (spec 111 D10).
        let causes = if self.config.require_approval_for_all_commands {
            vec![self.setting_cause("require_approval_for_all_commands")]
        } else {
            Vec::new()
        };
        let mut classification = CommandClassification::new(
            normalized,
            // A lifted built-in block is still a dangerous command; the
            // risk says so even though it runs as the user decided.
            if overridden.is_some() {
                CommandRisk::High
            } else {
                CommandRisk::Low
            },
            false,
            self.config.require_approval_for_all_commands,
            causes,
            "Allowed by a command rule".to_string(),
            may_use_network(command),
        );
        classification.rule = rule;
        classification
    }

    /// The policy before command rules (spec 111 Task 4), for the
    /// equivalence corpus only ([`Self::deciding_by_legacy_keys`]): the
    /// blocklist prefix, the destructive text patterns and the exact
    /// allowlist, then Damaian's other defaults.
    fn classify_by_legacy_keys(
        &self,
        normalized: String,
        command: &str,
        location: Option<&str>,
        verdict: &ReadOnlyVerdict,
    ) -> (CommandClassification, bool) {
        if let Some(rule) = configured_prefix_match(&self.config.command_blocklist, &normalized) {
            return (
                CommandClassification::new(
                    normalized,
                    CommandRisk::Blocked,
                    true,
                    true,
                    vec![ApprovalCause::Blocklisted {
                        rule: rule.to_string(),
                    }],
                    "Blocked by local policy".to_string(),
                    may_use_network(command),
                ),
                false,
            );
        }
        if let Some(pattern) = destructive_pattern(&normalized) {
            return (
                CommandClassification::new(
                    normalized,
                    CommandRisk::Blocked,
                    true,
                    true,
                    vec![ApprovalCause::Destructive {
                        pattern: pattern.to_string(),
                    }],
                    "Blocked by local policy".to_string(),
                    may_use_network(command),
                ),
                false,
            );
        }

        // The allowlist was consulted after the shell-control gate.
        if contains_shell_control(&normalized) {
            return self.classify_by_defaults(normalized, command, verdict);
        }
        let allowlisted = match location {
            Some("") => configured_exact_matches(&self.config.command_allowlist, &normalized),
            Some(relative) => configured_exact_matches(
                &self.config.command_allowlist,
                &root_qualified_allowlist_entry(relative, &normalized),
            ),
            None => false,
        };
        if allowlisted {
            let causes = if self.config.require_approval_for_all_commands {
                vec![self.setting_cause("require_approval_for_all_commands")]
            } else {
                Vec::new()
            };
            return (
                CommandClassification::new(
                    normalized,
                    CommandRisk::Low,
                    false,
                    self.config.require_approval_for_all_commands,
                    causes,
                    "Configured safe command".to_string(),
                    false,
                ),
                false,
            );
        }
        self.classify_by_defaults(normalized, command, verdict)
    }

    /// Damaian's defaults for a command no command rule decided and no
    /// built-in default blocks: shell control asks unless the read-only
    /// boundary admits the pipeline (spec 64), then read-only admission and
    /// the approval causes (spec 62). The `bool` is whether the command was
    /// admitted as read-only, so `classify_at` checks its paths.
    fn classify_by_defaults(
        &self,
        normalized: String,
        command: &str,
        verdict: &ReadOnlyVerdict,
    ) -> (CommandClassification, bool) {
        if contains_shell_control(&normalized) {
            // Spec 64 requirement 6: the tokenizer, not this character scan,
            // decides. A read-only pipeline, or an admitted command with `|`
            // inside quotes, passes; every other operator, redirect and
            // substitution is still caught here.
            if matches!(verdict, ReadOnlyVerdict::Admitted(_)) {
                return (self.read_only_classification(normalized), true);
            }
            let constructs = shell_control_constructs(&normalized);
            return (
                CommandClassification::new(
                    normalized,
                    CommandRisk::High,
                    false,
                    true,
                    vec![ApprovalCause::ShellControl { constructs }],
                    "Potential chained or redirected command effects".to_string(),
                    may_use_network(command),
                ),
                false,
            );
        }

        match verdict {
            ReadOnlyVerdict::Admitted(_) => {
                return (self.read_only_classification(normalized), true);
            }
            // A read-only program outside its admitted form: an option that
            // writes or redirects (`--output`, `-C`), or text the shell
            // would rewrite. Its effects are unknown until reviewed, so it
            // names the program as unknown (spec 62 Correction C1).
            ReadOnlyVerdict::Refused(_) => {
                let program = first_word(&normalized);
                return (
                    CommandClassification::new(
                        normalized,
                        CommandRisk::High,
                        false,
                        true,
                        vec![ApprovalCause::Unknown { program }],
                        "Unknown effects until reviewed".to_string(),
                        may_use_network(command),
                    ),
                    false,
                );
            }
            ReadOnlyVerdict::NotReadOnly => {}
        }

        if is_validation_command(&normalized) {
            // A validation command asks only when a setting raises it, so the
            // cause names that setting (spec 62 §5.1). `require_approval_for_all_commands`
            // is the broader rule and wins when both are on.
            let causes = if self.config.require_approval_for_all_commands {
                vec![self.setting_cause("require_approval_for_all_commands")]
            } else if self.config.require_approval_for_risky_commands {
                vec![self.setting_cause("require_approval_for_risky_commands")]
            } else {
                Vec::new()
            };
            return (
                CommandClassification::new(
                    normalized,
                    CommandRisk::Medium,
                    false,
                    self.config.require_approval_for_all_commands
                        || self.config.require_approval_for_risky_commands,
                    causes,
                    "Runs project validation and may create local artifacts".to_string(),
                    false,
                ),
                false,
            );
        }

        if is_docker_command(&normalized) {
            return (
                CommandClassification::new(
                    normalized,
                    CommandRisk::High,
                    false,
                    true,
                    vec![ApprovalCause::Docker],
                    "Potential Docker daemon, workspace, network, or background-service effects"
                        .to_string(),
                    true,
                ),
                false,
            );
        }

        if let Some(keyword) = network_keyword(&normalized) {
            return (
                CommandClassification::new(
                    normalized,
                    CommandRisk::High,
                    false,
                    true,
                    vec![ApprovalCause::Network {
                        keyword: keyword.to_string(),
                    }],
                    "Potential workspace or external side effects".to_string(),
                    true,
                ),
                false,
            );
        }

        if let Some(keyword) = high_risk_keyword(&normalized) {
            return (
                CommandClassification::new(
                    normalized,
                    CommandRisk::High,
                    false,
                    true,
                    vec![ApprovalCause::HighRisk {
                        keyword: keyword.to_string(),
                    }],
                    "Potential workspace or external side effects".to_string(),
                    may_use_network(command),
                ),
                false,
            );
        }

        let program = first_word(&normalized);
        (
            CommandClassification::new(
                normalized,
                CommandRisk::High,
                false,
                true,
                vec![ApprovalCause::Unknown { program }],
                "Unknown effects until reviewed".to_string(),
                may_use_network(command),
            ),
            false,
        )
    }

    /// An admitted read-only command or pipeline (spec 64 §5.5): Low, and
    /// needing approval only when every command does, which is then a
    /// `Setting` cause naming that key (spec 62 §5.1). No other cause: a
    /// command that runs without asking has no "why approval" to name.
    fn read_only_classification(&self, normalized: String) -> CommandClassification {
        let causes = if self.config.require_approval_for_all_commands {
            vec![self.setting_cause("require_approval_for_all_commands")]
        } else {
            Vec::new()
        };
        CommandClassification::new(
            normalized,
            CommandRisk::Low,
            false,
            self.config.require_approval_for_all_commands,
            causes,
            "Reads workspace or Git metadata".to_string(),
            false,
        )
    }

    pub fn detect_project_commands(
        &self,
        root_path: impl AsRef<Path>,
    ) -> Result<Vec<ProjectCommand>> {
        let root = root_path.as_ref();
        self.detect_in(root, root, root)
    }

    /// The commands of the project root `root` (repository-relative, `""` for
    /// the repository root), each carrying the directory it runs in. Sorted
    /// by name (spec 24 §5.3).
    pub fn detect_root_commands(
        &self,
        repository_root: &Path,
        root: &str,
    ) -> Result<Vec<RootCommand>> {
        self.detect_root_commands_within(repository_root, "", root)
    }

    /// [`Self::detect_root_commands`] for a root inside the subproject
    /// `subproject` (repository-relative, `""` for none): a lock file or
    /// wrapper above the subproject belongs to another project and is not
    /// used (spec 122 requirement 27).
    pub(crate) fn detect_root_commands_within(
        &self,
        repository_root: &Path,
        subproject: &str,
        root: &str,
    ) -> Result<Vec<RootCommand>> {
        let boundary = if subproject.is_empty() {
            repository_root.to_path_buf()
        } else {
            repository_root.join(subproject)
        };
        let directory = if root.is_empty() {
            repository_root.to_path_buf()
        } else {
            repository_root.join(root)
        };
        let mut commands: Vec<RootCommand> = self
            .detect_in(repository_root, &boundary, &directory)?
            .into_iter()
            .map(|command| RootCommand {
                name: command.name,
                command: command.command,
                risk: command.risk,
                working_directory: root.to_string(),
            })
            .collect();
        commands.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.command.cmp(&b.command)));
        Ok(commands)
    }

    /// Detects the commands `directory`'s manifests give it, classified where
    /// they will run: inside `repository_root`, at `directory`. So a grant
    /// qualified with a sub-root counts for that root's commands (spec 24
    /// `context.md` §2). A package's scripts run with the package manager of
    /// the nearest lock file, and Gradle and Maven by the project's wrapper,
    /// both looked for from `directory` up to `boundary` (spec 122
    /// requirement 27).
    ///
    /// Finding a command is no reason to ask less about it: `pnpm run test`
    /// or `./gradlew test` is classified as it is when anyone types it.
    fn detect_in(
        &self,
        repository_root: &Path,
        boundary: &Path,
        directory: &Path,
    ) -> Result<Vec<ProjectCommand>> {
        let mut commands = Vec::new();
        let package_path = directory.join("package.json");
        if let Ok(package_json) = fs::read_to_string(package_path) {
            let manager = package_manager(directory, boundary);
            for name in ["test", "lint", "typecheck", "build", "format"] {
                if package_json.contains(&format!("\"{name}\"")) {
                    let command = format!("{manager} run {name}");
                    commands.push(ProjectCommand {
                        name: name.to_string(),
                        risk: self.classify_at(&command, repository_root, directory).risk,
                        command,
                    });
                }
            }
            if manager == "npm" && package_json.contains("\"test\"") {
                commands.push(ProjectCommand {
                    name: "test-shortcut".to_string(),
                    command: "npm test".to_string(),
                    risk: self
                        .classify_at("npm test", repository_root, directory)
                        .risk,
                });
            }
        }

        let maven = build_tool(directory, boundary, "mvnw", "mvn");
        let gradle = build_tool(directory, boundary, "gradlew", "gradle");
        for (file_name, command) in [
            ("pyproject.toml", "pytest".to_string()),
            ("pytest.ini", "pytest".to_string()),
            ("pom.xml", format!("{maven} test")),
            ("build.gradle", format!("{gradle} test")),
            ("build.gradle.kts", format!("{gradle} test")),
            ("go.mod", "go test ./...".to_string()),
            ("Cargo.toml", "cargo test".to_string()),
        ] {
            if directory.join(file_name).exists() {
                commands.push(ProjectCommand {
                    name: file_name.to_string(),
                    risk: self.classify_at(&command, repository_root, directory).risk,
                    command,
                });
            }
        }

        Ok(commands)
    }
}

/// Whether the user may permanently allowlist `command` straight from an
/// approval prompt.
///
/// Three exclusions, each for a different reason:
/// - Blocked commands are a policy decision, not an approval decision. There
///   is no approval that makes `rm -rf /` run.
/// - Shell-control commands would silently do nothing: `classify_pattern`
///   consults the allowlist *after* the shell-control gate, so the entry
///   could never match. `command_allowlist` is also pipe-separated on disk
///   ([`crate::config::ConfigOverlay`]), so a piped command cannot even
///   round-trip through the file.
/// - `require_approval_for_all_commands` means "prompt me for everything",
///   which an allowlist entry cannot satisfy — offering the option there
///   would promise something the policy then refuses to honor.
///
/// Since spec 111 Task 4 the grant is a user command rule of the exact
/// command, so a command no rule can say exactly is not eligible either: a
/// `*` (a rule reads it as a wildcard, so the grant would cover more than
/// was approved), or text the rule parser refuses (`$…`, a trailing `in
/// /dir`).
pub fn allow_always_eligible(config: &Config, command: &str, blocked: bool) -> bool {
    let command = command.trim();
    !blocked
        && !config.require_approval_for_all_commands
        && !contains_shell_control(command)
        && !command.contains('*')
        && CommandRule::new(
            crate::command_rules::RuleEffect::Allow,
            command,
            None,
            crate::command_rules::RuleSource::User,
        )
        .is_ok()
}

/// Why **Approve for this session** is not offered for a command the policy
/// classified with `causes` (spec 109 D5), or `None` when it is. Decided
/// from why the policy asks, never from a list of languages or tools: a
/// command qualifies only when Damaian does not know what its program does
/// (`Unknown`) or the ask-before-checks setting asks (`Setting`), it is not a
/// known writer of source files, and the repository is a Git checkout, so the
/// backstop can see what each run changed.
pub fn session_approval_refusal(
    config: &Config,
    command: &str,
    causes: &[ApprovalCause],
    blocked: bool,
    requires_approval: bool,
    repository_root: &Path,
    working_directory: &Path,
) -> Option<String> {
    if !config.session_command_approval {
        return Some("Approve for this session is turned off".to_string());
    }
    if blocked {
        return Some("the command is blocked".to_string());
    }
    if !requires_approval {
        return Some("the command runs without asking".to_string());
    }
    if config.require_approval_for_all_commands {
        return Some("every command asks, because Ask before every command is on".to_string());
    }
    for cause in causes {
        let refusal = match cause {
            ApprovalCause::Unknown { .. } => continue,
            ApprovalCause::Setting { key, .. } if key == "require_approval_for_risky_commands" => {
                continue;
            }
            ApprovalCause::ShellControl { .. } => {
                "it uses shell control (`&&`, `|`, `;` or a redirect)"
            }
            ApprovalCause::Network { .. } => "it may use the network",
            ApprovalCause::Docker => "it runs Docker",
            ApprovalCause::HighRisk { .. } => "it can change your system or repository",
            ApprovalCause::OutsideRepository { .. } => "it reaches outside the repository",
            ApprovalCause::RestrictedPath { .. } => "it reads a path the policy restricts",
            ApprovalCause::RuleAsks { .. } => "a command rule asks for it every time",
            ApprovalCause::Unanalysable { .. } => "Damaian cannot analyse it",
            ApprovalCause::UncheckedRead { .. } => "Damaian cannot check which files it reads",
            ApprovalCause::HookRequested { .. } => "a hook asked for approval",
            ApprovalCause::Setting { .. } => "a setting asks before every command",
            ApprovalCause::ProfileBlocked { .. }
            | ApprovalCause::Blocklisted { .. }
            | ApprovalCause::Destructive { .. }
            | ApprovalCause::RuleDenied { .. }
            | ApprovalCause::BuiltInDefault { .. } => "the command is blocked",
        };
        return Some(refusal.to_string());
    }
    if is_source_writing_command(command) {
        return Some(
            "it writes or removes files (a formatter, a `--fix`, or a program like `rm`)"
                .to_string(),
        );
    }
    if !crate::session_approval::is_git_checkout(repository_root) {
        return Some(
            "the repository is not a Git checkout, so Damaian cannot check what a run changed"
                .to_string(),
        );
    }
    CommandRule::session(
        command,
        working_directory,
        home_directory().as_deref(),
        config.shell_parameters(),
    )
    .err()
}

/// Whether `command` is one approved for this session with nothing added but
/// filters on its output (`cargo check 2>&1 | tail -80`). A filter reads only
/// what the approved part prints, so the approval still says everything that
/// runs (spec 109 D5).
fn session_check_with_filters(command: &str, parts: &[crate::command_rules::PartDecision]) -> bool {
    let Some(line) = shell_line(command).filter(|line| line.expansion.is_none()) else {
        return false;
    };
    let filters = line
        .commands
        .iter()
        .skip(1)
        .zip(&line.operators)
        .rev()
        .take_while(|(words, before)| {
            let words: Vec<&str> = words.iter().map(String::as_str).collect();
            **before == Operator::Pipe && !words.is_empty() && is_stdin_filter(&words)
        })
        .count();
    // None of the filters runs another program, so each is one part.
    filters > 0
        && parts.len() > filters
        && parts[..parts.len() - filters].iter().all(|part| {
            part.verdict == RuleVerdict::Allow
                && matches!(&part.decided_by, Some(Decider::Rule(rule))
                    if rule.source == crate::command_rules::RuleSource::Session)
        })
}

/// Whether `command_access` lets this command run. `Local` judges the text,
/// not `classification.may_use_network`, which the allowlist branch sets to
/// `false`. It is a name heuristic, not a sandbox (spec 31 `context.md` §7).
pub(crate) fn command_access_permits(
    access: CommandAccess,
    classification: &CommandClassification,
) -> bool {
    match access {
        CommandAccess::None => false,
        CommandAccess::ReadOnly => classification.is_read_only_without_approval(),
        CommandAccess::Local => !may_use_network(&classification.command),
        CommandAccess::All => true,
    }
}

fn escalate(classification: &mut CommandClassification, cause: ApprovalCause) {
    classification.requires_approval = true;
    if classification.risk == CommandRisk::Low {
        classification.risk = CommandRisk::Medium;
    }
    classification.reasons.push(cause.plain_words());
    classification.causes.push(cause);
}

/// The short source name a person reads in a `Setting` cause's plain words.
fn scope_source(scope: ConfigScope) -> &'static str {
    match scope {
        ConfigScope::User => "user",
        ConfigScope::Repository => "repository",
        ConfigScope::Admin => "admin",
        ConfigScope::Profile => "profile",
    }
}

/// The allowlist entry that authorises `command` in the directory `relative`
/// to the repository root, and nowhere else (spec 24 `context.md` §2).
///
/// The form cannot match a command anyone types: it contains `&&`, and
/// `classify_pattern` returns at the shell-control gate before it consults
/// the allowlist. So it only ever matches through this function, and it
/// still reads in the Settings policy view as the command it authorises.
pub(crate) fn root_qualified_allowlist_entry(relative: &str, command: &str) -> String {
    format!("cd {relative} && {command}")
}

/// `working_directory` relative to `repository_root`, with `/` separators,
/// computed lexically like the outside-root check. `Some("")` is the root
/// itself, and `None` means the directory is outside the repository.
pub(crate) fn relative_location(
    repository_root: &Path,
    working_directory: &Path,
) -> Option<String> {
    let root = normalize_lexically(repository_root);
    let directory = normalize_lexically(working_directory);
    let relative = directory.strip_prefix(&root).ok()?;
    let parts: Vec<String> = relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect();
    Some(parts.join("/"))
}

fn configured_prefix_match<'a>(patterns: &'a [String], command: &str) -> Option<&'a str> {
    patterns
        .iter()
        .find(|pattern| command.starts_with(pattern.as_str()))
        .map(String::as_str)
}

fn configured_exact_matches(patterns: &[String], command: &str) -> bool {
    patterns.iter().any(|pattern| pattern.trim() == command)
}

pub(crate) fn contains_shell_control(command: &str) -> bool {
    command.contains(';')
        || command.contains('&')
        || command.contains('|')
        || command.contains('`')
        || command.contains('<')
        || command.contains('>')
        || command.contains('\n')
        || command.contains('\r')
        || command.contains("$(")
}

/// The shell-control constructs in `command`, each wrapped in backticks and
/// joined with ", ", in the order they first appear. Called only when
/// [`contains_shell_control`] already matched, so it names at least one.
fn shell_control_constructs(command: &str) -> String {
    let characters: Vec<char> = command.chars().collect();
    let mut constructs: Vec<&'static str> = Vec::new();
    let mut index = 0;
    while index < characters.len() {
        let construct = match characters[index] {
            '&' if characters.get(index + 1) == Some(&'&') => {
                index += 1;
                Some("&&")
            }
            '&' => Some("&"),
            '|' if characters.get(index + 1) == Some(&'|') => {
                index += 1;
                Some("||")
            }
            '|' if characters.get(index + 1) == Some(&'&') => {
                index += 1;
                Some("|&")
            }
            '|' => Some("|"),
            ';' => Some(";"),
            '`' => Some("`"),
            '<' => Some("<"),
            '>' => Some(">"),
            '$' if characters.get(index + 1) == Some(&'(') => Some("$("),
            '\n' | '\r' => Some("newline"),
            _ => None,
        };
        if let Some(construct) = construct
            && !constructs.contains(&construct)
        {
            constructs.push(construct);
        }
        index += 1;
    }
    constructs
        .iter()
        .map(|construct| format!("`{construct}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The first word of a command: the program the classifier could not place.
fn first_word(command: &str) -> String {
    command
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_string()
}

/// The built-in destructive pattern `command` matches, if any (spec 10). The
/// name is the canonical pattern, not the exact text, so a family of
/// spellings shares one cause.
pub(crate) fn destructive_pattern(command: &str) -> Option<&'static str> {
    let trimmed = command.trim();
    if trimmed.starts_with("rm -rf /")
        || trimmed == "rm -rf ."
        || trimmed == "rm -rf ./"
        || trimmed == "rm -rf *"
        || trimmed == "rm -rf ~"
        || trimmed == "rm -rf \".\""
        || trimmed == "rm -rf '.'"
    {
        return Some("rm -rf");
    }
    if trimmed.contains("git reset --hard") {
        return Some("git reset --hard");
    }
    if trimmed.contains("git clean -fd") {
        return Some("git clean -fd");
    }
    if trimmed.starts_with("dd if=") {
        return Some("dd");
    }
    if trimmed.contains(" mkfs") {
        return Some("mkfs");
    }
    if trimmed == "shutdown" {
        return Some("shutdown");
    }
    if trimmed == "reboot" {
        return Some("reboot");
    }
    None
}

/// [`destructive_pattern`] as the built-in default it stands for. Only a
/// command that cannot be parsed is judged by its text this way (spec 111
/// D12): a parsed one goes through the defaults over parsed parts.
pub(crate) fn destructive_text_default(command: &str) -> Option<(BuiltInDefault, &'static str)> {
    let pattern = destructive_pattern(command)?;
    let default = match pattern {
        "rm -rf" => BuiltInDefault::RecursiveRemove,
        "git reset --hard" => BuiltInDefault::GitResetHard,
        "git clean -fd" => BuiltInDefault::GitCleanForce,
        "dd" => BuiltInDefault::DdToDevice,
        "mkfs" => BuiltInDefault::MakeFilesystem,
        "shutdown" => BuiltInDefault::Shutdown,
        _ => BuiltInDefault::Reboot,
    };
    Some((default, pattern))
}

/// Whether `command` is in the admitted read-only form (spec 64 §5.1–§5.2):
/// split into words with no shell expansion, an admitted program, and only
/// that program's admitted options. Says nothing about where its paths
/// lead; `classify_at` checks those against the repository.
pub(crate) fn is_low_risk_read_only(command: &str) -> bool {
    matches!(read_only_verdict(command), ReadOnlyVerdict::Admitted(_))
}

/// What the read-only boundary decides about a command's text (spec 64).
#[derive(Debug, Clone, PartialEq, Eq)]
enum ReadOnlyVerdict {
    /// Not one of the read-only programs; the later branches classify it.
    NotReadOnly,
    /// A read-only program in a form the boundary does not admit, so it
    /// needs approval. The reason is what the user is shown.
    Refused(String),
    /// Admitted; the `cd` directory and each path argument still have to
    /// pass requirements 3 and 4.
    Admitted(Admission),
}

/// What `classify_at` still has to check about an admitted command or
/// pipeline: where it runs and which paths it names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Admission {
    /// The `<dir>` of a leading `cd <dir>`, relative to the working
    /// directory. Every path argument resolves against it.
    directory: Option<String>,
    /// A `;` after the `cd`: what follows runs also when `cd` failed, in the
    /// working directory.
    runs_when_cd_failed: bool,
    paths: Vec<PathArgument>,
    /// Reads whose files the text does not name; each is listed and checked
    /// before the command may run unasked (spec 64 §5.8).
    reads: Vec<FileSetRead>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PathArgument {
    /// Each `*` the shell would expand is a [`GLOB_MARK`].
    text: String,
    /// The path half of `<rev>:<path>` is relative to the repository's top
    /// level unless it starts with `./` or `../`; everything else is
    /// relative to the working directory, as git and `ls` resolve them.
    from_repository_root: bool,
    /// `ls -R`: the path must not be the repository root (§5.2).
    recursive: bool,
}

impl PathArgument {
    fn relative_to_working_directory(text: &str) -> Self {
        Self {
            text: text.to_string(),
            from_repository_root: false,
            recursive: false,
        }
    }
}

/// The operators a read-only line may use (spec 64 requirement 6; spec 70
/// requirement 1 added `Sequence`). `Or` is produced only for the command
/// rules' chains (spec 111 D3); the read-only tokenizer still refuses `||`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Operator {
    And,
    Pipe,
    /// `;` or a newline. Judged like `&&`: every segment must be admitted on
    /// its own.
    Sequence,
    Or,
}

/// The command line as the shell will see it, or the reason it cannot be
/// known before the shell runs (spec 64 requirement 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShellLine {
    /// Each simple command's words; `operators[i]` joins `commands[i]` and
    /// `commands[i + 1]`. A command may be empty (`&& ls`), which the
    /// caller refuses.
    pub(crate) commands: Vec<Vec<String>>,
    pub(crate) operators: Vec<Operator>,
    /// The first expansion found anywhere in the line. The words are still
    /// returned, with the expanding characters left in, so the caller can
    /// tell which program was meant.
    pub(crate) expansion: Option<&'static str>,
    /// Like `expansion`, except that a home tilde (below) does not count:
    /// the command rules resolve `~` themselves (spec 111 D4), while the
    /// read-only boundary keeps refusing it.
    pub(crate) unanalysable: Option<&'static str>,
    /// `(command, word)` indexes of the words that begin with an unquoted
    /// `~` followed by `/` or nothing, which the shell replaces with the home
    /// directory. A quoted `'~/x'` is a literal name and is not listed.
    pub(crate) home_tilde: Vec<(usize, usize)>,
    /// `(command, word)` indexes of the words that hold an admitted shell
    /// parameter (spec 111 D11). For the command rules ([`chain_line`]) each
    /// such parameter is also preceded by [`PARAMETER_MARK`] in the word.
    pub(crate) parameter_words: Vec<(usize, usize)>,
}

/// `line` with every word in quotes, so that nothing in it expands.
fn quoted_line(line: &ShellLine) -> String {
    let mut text = String::new();
    for (index, words) in line.commands.iter().enumerate() {
        if index > 0 {
            text.push_str(match line.operators[index - 1] {
                Operator::And => " && ",
                Operator::Or => " || ",
                Operator::Sequence => " ; ",
                Operator::Pipe => " | ",
            });
        }
        for word in words {
            text.push('"');
            for character in word.chars() {
                match character {
                    GLOB_MARK => text.push('*'),
                    '"' | '\\' | '$' | '`' => text.extend(['\\', character]),
                    _ => text.push(character),
                }
            }
            text.push_str("\" ");
        }
    }
    text
}

/// Whether a rule's pattern may be about `program`, by its first word.
fn may_name_program(pattern: &str, program: &str) -> bool {
    let first = pattern.split_whitespace().next().unwrap_or_default();
    first.contains('*') || first.rsplit('/').next() == Some(program)
}

/// What `$` starts, read without consuming it (spec 111 D11).
enum Dollar {
    /// An admitted parameter: its text as written (`$?`, `${1}`, `$IFS`),
    /// and whether it may expand to nothing, which admits it only as a
    /// whole word.
    Parameter { text: String, whole_word_only: bool },
    /// `$NAME`, `${NAME}`, `${…:-…}`, `$((…))`, `$(…)`, a parameter the user
    /// has not turned on, or a `$` with nothing usable after it.
    Unanalysable,
}

/// Reads the parameter after a `$` from `rest` (the characters after it).
/// `$?`, `$#`, `$$` and `$-` always expand to something, so they may stand
/// inside a word; `$!`, `$@`, `$*`, `$1`–`$9` and the opt-in `$0`, `$_` and
/// `$IFS` may be empty (or, for `$IFS`, resplit the line), so only a whole
/// word may be one of them.
fn read_dollar(rest: &std::iter::Peekable<std::str::Chars>, opt_in: ShellParameters) -> Dollar {
    let mut ahead = rest.clone();
    let classify = |name: &str| -> Option<bool> {
        match name {
            "?" | "#" | "$" | "-" => Some(false),
            "!" | "@" | "*" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" => Some(true),
            _ => opt_in.admitted_name(name).map(|_| true),
        }
    };
    match ahead.next() {
        Some('{') => {
            let mut name = String::new();
            for character in ahead.by_ref() {
                if character == '}' {
                    return match classify(&name) {
                        Some(whole_word_only) => Dollar::Parameter {
                            text: format!("${{{name}}}"),
                            whole_word_only,
                        },
                        None => Dollar::Unanalysable,
                    };
                }
                name.push(character);
            }
            Dollar::Unanalysable
        }
        Some(first) if first == '_' || first.is_ascii_alphabetic() => {
            // A name runs as far as name characters go: `$IFSX` is `IFSX`.
            let mut name = first.to_string();
            while let Some(next) =
                ahead.next_if(|next| *next == '_' || next.is_ascii_alphanumeric())
            {
                name.push(next);
            }
            match classify(&name) {
                Some(whole_word_only) => Dollar::Parameter {
                    text: format!("${name}"),
                    whole_word_only,
                },
                None => Dollar::Unanalysable,
            }
        }
        Some(single) => match classify(&single.to_string()) {
            Some(whole_word_only) => Dollar::Parameter {
                text: format!("${single}"),
                whole_word_only,
            },
            None => Dollar::Unanalysable,
        },
        None => Dollar::Unanalysable,
    }
}

/// The admitted parameters in the word being read (spec 111 D11).
#[derive(Default)]
struct WordParameters {
    count: usize,
    /// The marked text of each parameter that may expand to nothing.
    whole_word_only: Vec<String>,
}

/// Splits `command` into simple commands and words the way a POSIX shell or
/// zsh would, without performing any expansion. `&&`, `|`, `;` and a newline
/// separate commands. A redirect to `/dev/null`, `2>&1` or `1>&2` is read and
/// dropped (spec 70 requirement 3). `None` means the text uses syntax this
/// tokenizer does not model (a backslash outside quotes, an unclosed quote, `||`, `&`, `|&`,
/// any other redirect), which is a parsing gap and so must ask rather than run
/// (spec 64 §5.1).
fn shell_line(command: &str) -> Option<ShellLine> {
    // The read-only boundary admits only D11's default set: Plan mode's
    // check (`is_low_risk_read_only`) cannot read `command_shell_parameters`,
    // and the two must decide alike.
    scan_shell_line(command, false, ShellParameters::default())
}

/// The same tokenizer for the command rules (spec 111 D3), which also split
/// chains at `||`, admit the opt-in shell parameters the user turned on, and
/// mark each admitted parameter in its word (D11). Everything else it
/// refuses stays refused, so a here-doc, a backslash or an unmodelled
/// redirect is still `None`: cannot analyse.
pub(crate) fn chain_line(command: &str, opt_in: ShellParameters) -> Option<ShellLine> {
    scan_shell_line(command, true, opt_in)
}

fn scan_shell_line(command: &str, rules: bool, opt_in: ShellParameters) -> Option<ShellLine> {
    if command.contains(GLOB_MARK) {
        return None;
    }
    let admit_or = rules;
    let mark = rules;
    let mut commands = Vec::new();
    let mut operators = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut expansion = None;
    let mut unanalysable = None;
    let mut home_tilde = Vec::new();
    let mut parameter_words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    // Whether the word in progress has a quoted part: `'2'>x` is a word
    // followed by a redirect, not a redirect of descriptor 2.
    let mut word_quoted = false;
    let mut word_parameters = WordParameters::default();
    // The previous unquoted character, for the positions where `~` expands.
    let mut previous: Option<char> = None;
    let mut characters = command.chars().peekable();
    let note = |found: &'static str,
                expansion: &mut Option<&'static str>,
                unanalysable: &mut Option<&'static str>| {
        expansion.get_or_insert(found);
        unanalysable.get_or_insert(found);
    };
    // Ends the word in progress. A word holding a parameter is checked for
    // D11's placement: never the program word, never `cd`'s directory, and
    // a parameter that may expand to nothing only as the whole word.
    let finish_word = |current: &mut String,
                       words: &mut Vec<String>,
                       word_parameters: &mut WordParameters,
                       commands_len: usize,
                       parameter_words: &mut Vec<(usize, usize)>,
                       expansion: &mut Option<&'static str>,
                       unanalysable: &mut Option<&'static str>| {
        let parameters = std::mem::take(word_parameters);
        if parameters.count > 0 {
            if words.is_empty() {
                note("a shell parameter as the program", expansion, unanalysable);
            } else if words[0] == "cd" {
                note(
                    "a shell parameter as `cd`'s directory",
                    expansion,
                    unanalysable,
                );
            }
            let whole = match parameters.whole_word_only.as_slice() {
                [] => true,
                [only] => parameters.count == 1 && current == only,
                _ => false,
            };
            if !whole {
                note(
                    "`$!`, `$@`, `$*`, `$0`–`$9`, `$_` or `$IFS` inside a word, where it may \
                     expand to nothing",
                    expansion,
                    unanalysable,
                );
            }
            parameter_words.push((commands_len, words.len()));
        }
        words.push(std::mem::take(current));
    };
    while let Some(character) = characters.next() {
        match character {
            ' ' | '\t' => {
                if in_word {
                    finish_word(
                        &mut current,
                        &mut words,
                        &mut word_parameters,
                        commands.len(),
                        &mut parameter_words,
                        &mut expansion,
                        &mut unanalysable,
                    );
                    in_word = false;
                    word_quoted = false;
                }
                previous = None;
                continue;
            }
            ';' | '\n' => {
                if in_word {
                    finish_word(
                        &mut current,
                        &mut words,
                        &mut word_parameters,
                        commands.len(),
                        &mut parameter_words,
                        &mut expansion,
                        &mut unanalysable,
                    );
                    in_word = false;
                    word_quoted = false;
                }
                commands.push(std::mem::take(&mut words));
                operators.push(Operator::Sequence);
                previous = None;
                continue;
            }
            '>' => {
                // The descriptor is a bare `1` or `2` written against `>`;
                // any other word before it is the redirect's target name.
                let descriptor = if in_word {
                    if word_quoted || !matches!(current.as_str(), "1" | "2") {
                        return None;
                    }
                    in_word = false;
                    std::mem::take(&mut current)
                } else {
                    "1".to_string()
                };
                if characters.peek() == Some(&'>') {
                    return None;
                }
                while characters.peek() == Some(&' ') {
                    characters.next();
                }
                let mut target = String::new();
                if characters.peek() == Some(&'&') {
                    characters.next();
                    target.push('&');
                    while let Some(digit) = characters.next_if(char::is_ascii_digit) {
                        target.push(digit);
                    }
                } else {
                    while let Some(character) = characters.next_if(|character| {
                        !character.is_whitespace() && !matches!(character, ';' | '|' | '&')
                    }) {
                        target.push(character);
                    }
                }
                let admitted = target == "/dev/null"
                    || (descriptor == "2" && target == "&1")
                    || (descriptor == "1" && target == "&2");
                if !admitted {
                    return None;
                }
                previous = None;
                continue;
            }
            '&' | '|' => {
                let operator = match (character, characters.peek()) {
                    ('&', Some('&')) => {
                        characters.next();
                        Operator::And
                    }
                    ('|', Some('|')) if admit_or => {
                        characters.next();
                        Operator::Or
                    }
                    ('|', Some('|' | '&')) => return None,
                    ('|', _) => Operator::Pipe,
                    _ => return None,
                };
                if in_word {
                    finish_word(
                        &mut current,
                        &mut words,
                        &mut word_parameters,
                        commands.len(),
                        &mut parameter_words,
                        &mut expansion,
                        &mut unanalysable,
                    );
                    in_word = false;
                    word_quoted = false;
                }
                commands.push(std::mem::take(&mut words));
                operators.push(operator);
                previous = None;
                continue;
            }
            '\'' => {
                loop {
                    match characters.next()? {
                        '\'' => break,
                        quoted => current.push(quoted),
                    }
                }
                in_word = true;
                word_quoted = true;
                previous = Some('\'');
                continue;
            }
            '"' => {
                loop {
                    match characters.next()? {
                        '"' => break,
                        '$' => match read_dollar(&characters, opt_in) {
                            Dollar::Parameter {
                                text,
                                whole_word_only,
                            } => {
                                // The text after `$` has been read; skip it.
                                for _ in 1..text.chars().count() {
                                    characters.next();
                                }
                                push_parameter(
                                    &mut current,
                                    &mut word_parameters,
                                    &text,
                                    whole_word_only,
                                    mark,
                                );
                            }
                            Dollar::Unanalysable => {
                                note(
                                    "`$` or a backtick inside double quotes",
                                    &mut expansion,
                                    &mut unanalysable,
                                );
                                current.push('$');
                            }
                        },
                        '`' => {
                            note(
                                "`$` or a backtick inside double quotes",
                                &mut expansion,
                                &mut unanalysable,
                            );
                            current.push('`');
                        }
                        // Inside double quotes a backslash escapes only these;
                        // before anything else it stays as written. A
                        // backslash at the end of a line joins two lines,
                        // which is not modelled.
                        '\\' => match characters.peek() {
                            None | Some('\n' | '\r') => return None,
                            Some('$' | '`' | '"' | '\\') => {
                                current.push(characters.next().expect("peeked"));
                            }
                            Some(_) => current.push('\\'),
                        },
                        quoted => current.push(quoted),
                    }
                }
                in_word = true;
                word_quoted = true;
                previous = Some('"');
                continue;
            }
            '\\' | '<' | '\r' => return None,
            control if control.is_control() => return None,
            PARAMETER_MARK => note("a reserved character", &mut expansion, &mut unanalysable),
            '$' => match read_dollar(&characters, opt_in) {
                Dollar::Parameter {
                    text,
                    whole_word_only,
                } => {
                    for _ in 1..text.chars().count() {
                        characters.next();
                    }
                    push_parameter(
                        &mut current,
                        &mut word_parameters,
                        &text,
                        whole_word_only,
                        mark,
                    );
                    in_word = true;
                    previous = text.chars().last();
                    continue;
                }
                Dollar::Unanalysable => note("`$`", &mut expansion, &mut unanalysable),
            },
            '`' => note("a backtick", &mut expansion, &mut unanalysable),
            // Marked, so that a path argument can be told from a quoted `*`.
            // `**` means a recursion to some shells and `*` to others.
            '*' if !rules && previous != Some('*') && characters.peek() != Some(&'*') => {
                current.push(GLOB_MARK);
                in_word = true;
                previous = Some('*');
                continue;
            }
            '*' | '?' | '[' | '{' | '(' | ')' => {
                note(
                    "a glob, brace or parenthesis",
                    &mut expansion,
                    &mut unanalysable,
                );
            }
            // A word that is `~` or starts `~/` is the home directory, which
            // the command rules resolve (spec 111 D4). `~user` and a `~`
            // after `=` or `:` are not modelled.
            '~' if !in_word
                && characters.peek().is_none_or(|&next| {
                    next.is_whitespace() || matches!(next, '/' | ';' | '|' | '&' | '>')
                }) =>
            {
                expansion.get_or_insert("`~`");
                home_tilde.push((commands.len(), words.len()));
            }
            // Tilde expansion happens at the start of a word and, in
            // assignments and zsh's `magic_equal_subst`, after `=` or `:`.
            // Elsewhere (`HEAD~1`) the shell leaves it alone.
            '~' if !in_word || matches!(previous, Some('=' | ':')) => {
                note("`~`", &mut expansion, &mut unanalysable);
            }
            // zsh expands a word starting with `=` to a program's path
            // (`=ls` is `/bin/ls`), `^` starts a negated glob under
            // `extended_glob`, and `#` starts a comment.
            // `echo ===` is a heading. zsh fails on it, which reads nothing.
            '=' if !rules
                && !in_word
                && words.first().is_some_and(|program| program == "echo")
                && characters
                    .clone()
                    .take_while(|next| !next.is_whitespace() && !matches!(next, ';' | '|' | '&'))
                    .all(|next| next == '=') => {}
            '=' | '^' | '#' if !in_word => {
                note(
                    "`=`, `^` or `#` at the start of a word",
                    &mut expansion,
                    &mut unanalysable,
                );
            }
            _ => {}
        }
        current.push(character);
        in_word = true;
        previous = Some(character);
    }
    if in_word {
        finish_word(
            &mut current,
            &mut words,
            &mut word_parameters,
            commands.len(),
            &mut parameter_words,
            &mut expansion,
            &mut unanalysable,
        );
    }
    commands.push(words);
    // A trailing `;` or newline ends the line; it does not start an empty
    // command.
    if operators.last() == Some(&Operator::Sequence) && commands.last().is_some_and(Vec::is_empty) {
        commands.pop();
        operators.pop();
    }
    Some(ShellLine {
        commands,
        operators,
        expansion,
        unanalysable,
        home_tilde,
        parameter_words,
    })
}

/// Appends an admitted parameter to the word in progress: marked for the
/// command rules, so it never equals the same text quoted (D11).
fn push_parameter(
    current: &mut String,
    word_parameters: &mut WordParameters,
    text: &str,
    whole_word_only: bool,
    mark: bool,
) {
    let start = current.len();
    if mark {
        current.push(PARAMETER_MARK);
    }
    current.push_str(text);
    word_parameters.count += 1;
    if whole_word_only {
        word_parameters
            .whole_word_only
            .push(current[start..].to_string());
    }
}

const READ_ONLY_GIT_SUBCOMMANDS: [&str; 4] = ["status", "diff", "log", "show"];

/// Spec 70 requirement 5: listings that print names, hashes and counts,
/// never file contents.
const READ_ONLY_GIT_LISTINGS: [&str; 7] = [
    "worktree",
    "branch",
    "remote",
    "rev-parse",
    "rev-list",
    "for-each-ref",
    "merge-base",
];

/// git's global options that take the next word as their value, so the
/// subcommand can be found after them.
const GIT_GLOBAL_OPTIONS_WITH_VALUE: [&str; 6] = [
    "-c",
    "-C",
    "--git-dir",
    "--work-tree",
    "--namespace",
    "--config-env",
];

/// Whether `words` names one of the read-only programs, whatever its
/// options. Decides between `Refused` (ask) and `NotReadOnly` (let the
/// later branches decide), so `git -C /tmp commit` keeps its old answer.
///
/// Spec 70 requirement 9: a program it added (the file readers and the git
/// listings) is named only in an admitted form, so any other form of it —
/// `sed -i`, `grep -r`, `git branch -D` — is judged exactly as before.
fn names_read_only_program(words: &[&str]) -> bool {
    match words.first() {
        Some(&"pwd") | Some(&"ls") | Some(&"echo") => true,
        Some(&"git") => git_subcommand(&words[1..]).is_some_and(|(_, subcommand, arguments)| {
            READ_ONLY_GIT_SUBCOMMANDS.contains(&subcommand)
                || (READ_ONLY_GIT_LISTINGS.contains(&subcommand)
                    && matches!(
                        git_verdict(subcommand, &arguments),
                        ReadOnlyVerdict::Admitted(_)
                    ))
        }),
        Some(&("cat" | "head" | "tail" | "wc" | "sed" | "grep" | "awk")) => {
            file_read_admission(words).is_some()
        }
        Some(&"date") => is_admitted_date(words),
        _ => false,
    }
}

/// `date`, `date -u`, `date +FORMAT` and `date -u +FORMAT` (OBSERVATIONS 76,
/// spec 64 §5.2): they only print the time. Like spec 70's programs, `date`
/// is named only in these forms, so any other one — an operand, which sets the
/// clock, `-r <file>`, which reads a file, `-j`, `-f`, `-v` — is judged
/// exactly as before and asks.
fn is_admitted_date(words: &[&str]) -> bool {
    let is_format = |word: &str| word.starts_with('+');
    match words {
        ["date"] | ["date", "-u"] => true,
        ["date", format] | ["date", "-u", format] => is_format(format),
        _ => false,
    }
}

/// Splits git's arguments into its global options, the subcommand and the
/// subcommand's arguments.
fn git_subcommand<'a>(arguments: &[&'a str]) -> Option<(Vec<&'a str>, &'a str, Vec<&'a str>)> {
    let mut global = Vec::new();
    let mut index = 0;
    while let Some(word) = arguments.get(index) {
        if !word.starts_with('-') {
            return Some((global, word, arguments[index + 1..].to_vec()));
        }
        global.push(*word);
        index += if GIT_GLOBAL_OPTIONS_WITH_VALUE.contains(word) {
            2
        } else {
            1
        };
    }
    None
}

fn read_only_verdict(command: &str) -> ReadOnlyVerdict {
    let Some(line) = shell_line(command.trim()) else {
        let raw: Vec<&str> = command.split_whitespace().collect();
        return if names_read_only_program(&raw) || raw.first() == Some(&"cd") {
            ReadOnlyVerdict::Refused(
                "Command uses shell syntax the read-only check does not model (a backslash \
                 outside quotes, an unclosed quote, or an operator other than `&&` and `|`), so it needs review"
                    .to_string(),
            )
        } else {
            ReadOnlyVerdict::NotReadOnly
        };
    };
    let commands: Vec<Vec<&str>> = line
        .commands
        .iter()
        .map(|words| words.iter().map(String::as_str).collect())
        .collect();
    let first = commands[0].as_slice();
    let leading_cd = first.first() == Some(&"cd") && !line.operators.is_empty();
    if !leading_cd && !names_read_only_program(first) {
        return ReadOnlyVerdict::NotReadOnly;
    }
    if let Some(expansion) = line.expansion {
        return ReadOnlyVerdict::Refused(format!(
            "Command uses shell expansion ({expansion}), so the shell would run something other \
             than what was checked"
        ));
    }
    if line.operators.is_empty() {
        return command_verdict(first);
    }
    pipeline_verdict(&commands, &line.operators, leading_cd)
}

/// A read-only pipeline (spec 64 requirement 6, §5.5): an optional leading
/// `cd <dir> &&`, then `&&` segments that are each an admitted command
/// followed by any number of `| <filter>`. The shell gives `|` precedence
/// over `&&`, so `a | b && c` is `(a | b) && c`, which is what this reads.
fn pipeline_verdict(
    commands: &[Vec<&str>],
    operators: &[Operator],
    leading_cd: bool,
) -> ReadOnlyVerdict {
    let mut admission = Admission::default();
    let mut start = 0;
    if leading_cd {
        // `cd -`, `cd` alone, zsh's two-argument `cd old new` and options
        // all go somewhere other than the word they name.
        match commands[0].as_slice() {
            ["cd", directory]
                if !directory.is_empty()
                    && !directory.starts_with('-')
                    && !directory.contains(GLOB_MARK) =>
            {
                admission.directory = Some((*directory).to_string());
            }
            _ => {
                return ReadOnlyVerdict::Refused(
                    "Only `cd <dir>` with a single directory is admitted before a read-only \
                     command, so the command needs review"
                        .to_string(),
                );
            }
        }
        if operators[0] != Operator::And {
            return ReadOnlyVerdict::Refused(
                "`cd` is admitted only before `&&`, so the command needs review".to_string(),
            );
        }
        admission.runs_when_cd_failed = operators.contains(&Operator::Sequence);
        start = 1;
    }
    for (index, words) in commands.iter().enumerate().skip(start) {
        if words.is_empty() {
            return ReadOnlyVerdict::Refused(
                "Command has an operator with nothing on one side, so it needs review".to_string(),
            );
        }
        let after_pipe = index > 0 && operators[index - 1] == Operator::Pipe;
        if after_pipe {
            if !is_stdin_filter(words) {
                return ReadOnlyVerdict::Refused(format!(
                    "`{}` after `|` is not an admitted filter (stdin only, no file arguments), so \
                     the command needs review",
                    words.join(" ")
                ));
            }
            continue;
        }
        if !names_read_only_program(words) {
            return ReadOnlyVerdict::Refused(format!(
                "`{}` is not an admitted read-only command, so the command needs review",
                words.join(" ")
            ));
        }
        match command_verdict(words) {
            ReadOnlyVerdict::Admitted(segment) => {
                admission.paths.extend(segment.paths);
                admission.reads.extend(segment.reads);
            }
            refused => return refused,
        }
    }
    ReadOnlyVerdict::Admitted(admission)
}

/// The stdin-only filters of spec 64 requirement 7, with their listed
/// options and no file argument, so a filter reads nothing but the output
/// of the admitted command before it.
fn is_stdin_filter(words: &[&str]) -> bool {
    let (program, arguments) = words
        .split_first()
        .expect("the caller refuses empty commands");
    if words.iter().any(|word| word.contains(GLOB_MARK)) {
        return false;
    }
    match *program {
        "sort" => arguments.iter().all(|argument| flags_from(argument, "rnu")),
        "uniq" => arguments.iter().all(|argument| *argument == "-c"),
        "cut" => {
            let mut remaining = arguments.iter();
            while let Some(argument) = remaining.next() {
                let (option, attached) = match argument.get(..2) {
                    Some(option @ ("-d" | "-f" | "-c")) => (option, &argument[2..]),
                    _ => return false,
                };
                let value = if attached.is_empty() {
                    match remaining.next() {
                        Some(value) => *value,
                        None => return false,
                    }
                } else {
                    attached
                };
                let admitted = if option == "-d" {
                    value.chars().count() == 1
                } else {
                    !value.is_empty()
                        && value.chars().all(|character| {
                            character.is_ascii_digit() || matches!(character, ',' | '-')
                        })
                };
                if !admitted {
                    return false;
                }
            }
            true
        }
        // The file readers, in the forms that name no file.
        _ => read_operands(words)
            .is_some_and(|operands| operands.files.is_empty() && operands.search.is_none()),
    }
}

/// Whether `argument` is `-` and one or more of the `allowed` letters.
fn flags_from(argument: &str, allowed: &str) -> bool {
    argument
        .strip_prefix('-')
        .is_some_and(|flags| !flags.is_empty() && flags.chars().all(|flag| allowed.contains(flag)))
}

/// One admitted program's form (spec 64 §5.2). The caller has checked that
/// `words` names a read-only program and the line has no expansion.
fn command_verdict(words: &[&str]) -> ReadOnlyVerdict {
    let verdict = program_verdict(words);
    let ReadOnlyVerdict::Admitted(admission) = &verdict else {
        return verdict;
    };
    // A `*` the shell expands is admitted only where a file is named: there
    // Damaian can look up what it stands for.
    let patterns = words.iter().filter(|word| word.contains(GLOB_MARK)).count();
    let named = admission
        .paths
        .iter()
        .filter(|path| path.text.contains(GLOB_MARK))
        .count();
    if patterns != named || (patterns > 0 && words[0] == "git") {
        return refuse_argument(words[0], "*");
    }
    verdict
}

fn program_verdict(words: &[&str]) -> ReadOnlyVerdict {
    match words[0] {
        "pwd" if words.len() == 1 => ReadOnlyVerdict::Admitted(Admission::default()),
        "pwd" => refuse_argument("pwd", words[1]),
        "ls" => ls_verdict(&words[1..]),
        // Spec 70 requirement 4: expansion is already refused, so `echo`
        // prints only its literal words.
        "echo" => ReadOnlyVerdict::Admitted(Admission::default()),
        // `names_read_only_program` admitted the form; it names no path.
        "date" => ReadOnlyVerdict::Admitted(Admission::default()),
        "cat" | "head" | "tail" | "wc" | "sed" | "grep" | "awk" => match file_read_admission(words)
        {
            Some(admission) => ReadOnlyVerdict::Admitted(admission),
            None => refuse_argument(words[0], words.get(1).copied().unwrap_or_default()),
        },
        _ => git_command_verdict(&words[1..]),
    }
}

/// `git [--no-pager] [-C <dir>] <subcommand> …`. `-C` is held to a `cd`
/// directory's rules, and the subcommand's paths resolve against it (spec 70
/// requirement 6).
fn git_command_verdict(arguments: &[&str]) -> ReadOnlyVerdict {
    let mut directory = None;
    let mut index = 0;
    while let Some(word) = arguments.get(index).copied() {
        if !word.starts_with('-') {
            break;
        }
        match word {
            "--no-pager" => index += 1,
            "-C" if directory.is_none() => {
                match arguments.get(index + 1).copied() {
                    Some(value) if !value.is_empty() && !value.starts_with('-') => {
                        directory = Some(value);
                    }
                    _ => return refuse_argument("git", word),
                }
                index += 2;
            }
            _ => return refuse_argument("git", word),
        }
    }
    let Some(subcommand) = arguments.get(index).copied() else {
        return ReadOnlyVerdict::NotReadOnly;
    };
    let verdict = git_verdict(subcommand, &arguments[index + 1..]);
    let (Some(directory), ReadOnlyVerdict::Admitted(admission)) = (directory, &verdict) else {
        return verdict;
    };
    let mut paths = vec![PathArgument::relative_to_working_directory(directory)];
    for path in &admission.paths {
        // `<rev>:<path>` is relative to that worktree's top level, which the
        // check cannot place without running git.
        if path.from_repository_root {
            return ReadOnlyVerdict::Refused(
                "A `<rev>:<path>` argument under `git -C` names a path in another checkout, so \
                 the command needs review"
                    .to_string(),
            );
        }
        paths.push(PathArgument {
            text: format!("{}/{}", directory.trim_end_matches('/'), path.text),
            ..path.clone()
        });
    }
    let reads = admission
        .reads
        .iter()
        .cloned()
        .map(|read| match read {
            FileSetRead::Git(git) => FileSetRead::Git(GitRead {
                directory: Some(directory.to_string()),
                ..git
            }),
            search => search,
        })
        .collect();
    ReadOnlyVerdict::Admitted(Admission {
        directory: None,
        runs_when_cd_failed: false,
        paths,
        reads,
    })
}

fn refuse_argument(program: &str, argument: &str) -> ReadOnlyVerdict {
    ReadOnlyVerdict::Refused(format!(
        "`{argument}` is not an admitted argument for a read-only `{program}`, so the command \
         needs review"
    ))
}

/// `ls` with `-a`, `-l`, `-1`, `-d`, `-h` or `-R`, alone or combined, and
/// paths (spec 64 §5.2).
fn ls_verdict(arguments: &[&str]) -> ReadOnlyVerdict {
    let mut recursive = false;
    let mut paths = Vec::new();
    for argument in arguments {
        if let Some(flags) = argument.strip_prefix('-') {
            if flags.is_empty() || !flags.chars().all(|flag| "al1dhR".contains(flag)) {
                return refuse_argument("ls", argument);
            }
            recursive |= flags.contains('R');
        } else {
            paths.push(PathArgument::relative_to_working_directory(argument));
        }
    }
    if recursive {
        if paths.is_empty() {
            return ReadOnlyVerdict::Refused(
                "`ls -R` without a directory would list the whole repository, restricted \
                 directories included, so it needs review"
                    .to_string(),
            );
        }
        for path in &mut paths {
            path.recursive = true;
        }
    }
    ReadOnlyVerdict::Admitted(Admission {
        directory: None,
        runs_when_cd_failed: false,
        paths,
        reads: Vec::new(),
    })
}

fn is_count(word: &str) -> bool {
    !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_digit())
}

/// The subcommand's options per §5.2, then revisions, `<rev>:<path>`, `--`
/// and paths where the subcommand takes them.
fn git_verdict(subcommand: &str, arguments: &[&str]) -> ReadOnlyVerdict {
    if matches!(subcommand, "diff" | "show") {
        return git_contents_verdict(subcommand, arguments);
    }
    if READ_ONLY_GIT_LISTINGS.contains(&subcommand) {
        return git_listing_verdict(subcommand, arguments);
    }
    let program = format!("git {subcommand}");
    let mut paths = Vec::new();
    let mut index = 0;
    let mut after_separator = false;
    while let Some(argument) = arguments.get(index).copied() {
        index += 1;
        if after_separator || !argument.starts_with('-') {
            if subcommand == "status" {
                return refuse_argument(&program, argument);
            }
            match git_path_argument(argument, after_separator) {
                Some(path) => paths.extend(path),
                None => return refuse_argument(&program, argument),
            }
            continue;
        }
        if argument == "--" && subcommand != "status" {
            after_separator = true;
            continue;
        }
        let admitted = match subcommand {
            "status" => {
                matches!(
                    argument,
                    "--short"
                        | "--porcelain"
                        | "--porcelain=v1"
                        | "--branch"
                        | "--untracked-files=no"
                ) || argument.strip_prefix('-').is_some_and(|flags| {
                    !flags.is_empty() && flags.chars().all(|flag| matches!(flag, 's' | 'b'))
                })
            }
            "log" => {
                // Spec 64 requirement 5: `-p`/`--patch`/`-u` print file
                // contents; the `read_git_log` tool is the bounded, restricted
                // alternative, so these ask.
                if matches!(argument, "-p" | "--patch" | "-u") {
                    return ReadOnlyVerdict::Refused(format!(
                        "`git log {argument}` prints file contents, so it needs approval; use \
                         the `read_git_log` tool, which bounds its output and excludes restricted \
                         paths"
                    ));
                }
                if argument == "-n" {
                    let value = arguments.get(index).copied().unwrap_or_default();
                    index += 1;
                    is_count(value)
                } else {
                    matches!(
                        argument,
                        "--oneline"
                            | "--stat"
                            | "--name-only"
                            | "--name-status"
                            | "--decorate"
                            | "--graph"
                            | "--pretty"
                    ) || argument.starts_with("--format=")
                        || argument.starts_with("--pretty=")
                        || argument.strip_prefix("--max-count=").is_some_and(is_count)
                        || argument.strip_prefix("-n").is_some_and(is_count)
                        || argument.strip_prefix('-').is_some_and(is_count)
                }
            }
            // Anything else that reaches here is refused rather than panicking: a classifier
            // that crashes on an unexpected command must fail closed.
            _ => false,
        };
        if !admitted {
            return refuse_argument(&program, argument);
        }
    }
    ReadOnlyVerdict::Admitted(Admission {
        directory: None,
        runs_when_cd_failed: false,
        paths,
        reads: Vec::new(),
    })
}

/// `git diff` and `git show` (spec 64 §5.8). They print the contents of files
/// the text does not name, so the admission carries what to list before one
/// may run unasked. Options that write a file (`--output`) or start another
/// program (`--ext-diff`, `--textconv`) are not admitted.
fn git_contents_verdict(subcommand: &str, arguments: &[&str]) -> ReadOnlyVerdict {
    let program = format!("git {subcommand}");
    let show = subcommand == "show";
    let mut read = GitRead {
        directory: None,
        show,
        cached: false,
        positionals: Vec::new(),
        paths: Vec::new(),
        separated: false,
        only_files: false,
        prints_contents: true,
    };
    let mut checked = Vec::new();
    let mut names_files = false;
    let mut summary = false;
    let mut patch = false;
    let mut after_separator = false;
    for argument in arguments.iter().copied() {
        if after_separator || !argument.starts_with('-') {
            let names_revision_path = !after_separator && argument.contains(':');
            if names_revision_path && !show {
                return refuse_argument(&program, argument);
            }
            match git_path_argument(argument, after_separator) {
                Some(path) => checked.extend(path),
                None => return refuse_argument(&program, argument),
            }
            if after_separator {
                read.paths.push(argument.to_string());
            } else if names_revision_path {
                names_files = true;
            } else {
                read.positionals.push(argument.to_string());
            }
            continue;
        }
        match argument {
            "--" => {
                after_separator = true;
                read.separated = true;
            }
            "--cached" | "--staged" if !show => read.cached = true,
            "--stat" | "--numstat" | "--shortstat" | "--summary" | "--name-only"
            | "--name-status" | "--no-patch" | "-s" => summary = true,
            "-p" | "--patch" => patch = true,
            "--no-color" | "--no-ext-diff" | "--no-textconv" | "--no-renames" | "-w" | "-b" => {}
            "--oneline" | "--pretty" | "--decorate" if show => {}
            _ if show
                && (argument.starts_with("--format=") || argument.starts_with("--pretty=")) => {}
            // A number of context lines asks for the patch as well.
            _ if ["-U", "--unified="]
                .iter()
                .any(|option| argument.strip_prefix(option).is_some_and(is_count)) =>
            {
                patch = true;
            }
            _ => return refuse_argument(&program, argument),
        }
    }
    read.only_files = names_files && read.positionals.is_empty();
    read.prints_contents = patch || !summary;
    ReadOnlyVerdict::Admitted(Admission {
        directory: None,
        runs_when_cd_failed: false,
        paths: checked,
        reads: vec![FileSetRead::Git(read)],
    })
}

/// Spec 70 requirement 5: git listings that print names, hashes and counts.
/// Their positional arguments are revisions or ref patterns, path-checked as
/// any git positional is, since git decides what a word is only when it runs.
fn git_listing_verdict(subcommand: &str, arguments: &[&str]) -> ReadOnlyVerdict {
    let program = format!("git {subcommand}");
    let refuse = |argument: &str| refuse_argument(&program, argument);
    let only_flags = |allowed: &[&str]| {
        arguments
            .iter()
            .find(|argument| !allowed.contains(argument))
            .map_or(
                ReadOnlyVerdict::Admitted(Admission::default()),
                |argument| refuse(argument),
            )
    };
    match subcommand {
        "worktree" => match arguments.split_first() {
            Some((&"list", rest)) => match rest
                .iter()
                .find(|option| !matches!(**option, "--porcelain" | "-v" | "--verbose"))
            {
                Some(option) => refuse(option),
                None => ReadOnlyVerdict::Admitted(Admission::default()),
            },
            Some((other, _)) => refuse(other),
            None => refuse(""),
        },
        "branch" => only_flags(&[
            "-a",
            "--all",
            "-r",
            "--remotes",
            "-v",
            "-vv",
            "--verbose",
            "--list",
            "--show-current",
        ]),
        "remote" => only_flags(&["-v", "--verbose"]),
        _ => {
            let flag_admitted = |argument: &str| match subcommand {
                "rev-parse" => {
                    matches!(
                        argument,
                        "--short"
                            | "--abbrev-ref"
                            | "--verify"
                            | "-q"
                            | "--quiet"
                            | "--show-toplevel"
                            | "--git-dir"
                    ) || argument.strip_prefix("--short=").is_some_and(is_count)
                }
                "rev-list" => {
                    matches!(argument, "--count" | "--left-right")
                        || argument.strip_prefix("--max-count=").is_some_and(is_count)
                }
                "for-each-ref" => {
                    argument.starts_with("--sort=")
                        || argument.starts_with("--format=")
                        || argument.strip_prefix("--count=").is_some_and(is_count)
                }
                "merge-base" => argument == "--is-ancestor",
                _ => false,
            };
            let mut paths = Vec::new();
            for argument in arguments {
                if argument.starts_with('-') {
                    if !flag_admitted(argument) {
                        return refuse(argument);
                    }
                    continue;
                }
                match git_path_argument(argument, false) {
                    Some(path) => paths.extend(path),
                    None => return refuse(argument),
                }
            }
            ReadOnlyVerdict::Admitted(Admission {
                directory: None,
                runs_when_cd_failed: false,
                paths,
                reads: Vec::new(),
            })
        }
    }
}

/// The files a file reader names on its line, and what `grep -r` searches.
struct ReadOperands<'a> {
    files: Vec<&'a str>,
    search: Option<FileSetRead>,
}

/// Spec 70 requirement 8: `cat`, `head`, `tail`, `wc`, `sed -n`, `grep` and
/// `awk` reading files named on the line, in the listed forms only. `None` for
/// any other form, which then is judged as it was before spec 70 (requirement
/// 9). The files become path arguments, so each must pass the spec 64 path
/// check: inside the repository and clear of `restricted_patterns`.
fn file_read_admission(words: &[&str]) -> Option<Admission> {
    let ReadOperands { files, search } = read_operands(words)?;
    if files.is_empty() {
        return None;
    }
    Some(Admission {
        directory: None,
        runs_when_cd_failed: false,
        paths: files
            .into_iter()
            .map(PathArgument::relative_to_working_directory)
            .collect(),
        reads: search.into_iter().collect(),
    })
}

/// Reads a file reader's arguments. With no file it reads its standard input,
/// which is what a filter after `|` does.
fn read_operands<'a>(words: &[&'a str]) -> Option<ReadOperands<'a>> {
    let (program, arguments) = words.split_first()?;
    let mut files = Vec::new();
    let mut search = None;
    let mut remaining = arguments.iter().copied();
    match *program {
        "cat" => {
            for argument in remaining {
                if !argument.starts_with('-') {
                    files.push(argument);
                } else if !flags_from(argument, "nbestvAET") {
                    return None;
                }
            }
        }
        "head" | "tail" => {
            // `tail -n +3` is everything from line 3 on.
            let is_line_count = |count: &str| {
                is_count(count)
                    || (*program == "tail" && count.strip_prefix('+').is_some_and(is_count))
            };
            while let Some(argument) = remaining.next() {
                if argument == "-n" {
                    if !is_line_count(remaining.next()?) {
                        return None;
                    }
                } else if let Some(option) = argument.strip_prefix('-') {
                    let admitted = match option.strip_prefix('n') {
                        Some(count) => is_line_count(count),
                        None => is_count(option),
                    };
                    if !admitted {
                        return None;
                    }
                } else {
                    files.push(argument);
                }
            }
        }
        "wc" => {
            for argument in remaining {
                if argument.starts_with('-') {
                    if !flags_from(argument, "lwc") {
                        return None;
                    }
                } else {
                    files.push(argument);
                }
            }
        }
        "sed" => {
            let mut quiet = false;
            let mut script = None;
            for argument in remaining {
                if script.is_none() && argument.starts_with('-') {
                    if !flags_from(argument, "nE") {
                        return None;
                    }
                    quiet |= argument.contains('n');
                } else if script.is_none() {
                    script = Some(argument);
                } else if argument.starts_with('-') {
                    return None;
                } else {
                    files.push(argument);
                }
            }
            if !quiet || !is_print_only_sed_script(script?) {
                return None;
            }
        }
        "awk" => {
            if !is_line_number_awk_script(remaining.next()?) {
                return None;
            }
            for argument in remaining {
                // `name=value` sets a variable instead of naming a file.
                if argument.starts_with('-') || argument.contains('=') {
                    return None;
                }
                files.push(argument);
            }
        }
        "grep" => {
            let mut pattern_option = false;
            let mut recursive = false;
            let mut only = Vec::new();
            let mut left_out = LeftOut::default();
            let mut excludes = false;
            let mut excludes_folders = false;
            while let Some(argument) = remaining.next() {
                if matches!(argument, "-m" | "-A" | "-B" | "-C") {
                    if !is_count(remaining.next()?) {
                        return None;
                    }
                } else if argument == "-e" {
                    remaining.next()?;
                    pattern_option = true;
                } else if let Some(names) = argument.strip_prefix("--include=") {
                    only.push(included_ending(names)?);
                } else if let Some(names) = argument.strip_prefix("--exclude=") {
                    excludes = true;
                    left_out.exclude_files(names);
                } else if let Some(name) = argument.strip_prefix("--exclude-dir=") {
                    excludes_folders = true;
                    left_out.folders.push(name.to_string());
                } else if argument.starts_with('-') {
                    let attached_count = ["-m", "-A", "-B", "-C"]
                        .iter()
                        .any(|option| argument.strip_prefix(option).is_some_and(is_count));
                    if !attached_count && !flags_from(argument, "ivncEFlLhHwosqr") {
                        return None;
                    }
                    recursive |= !attached_count && argument.contains('r');
                } else {
                    files.push(argument);
                }
            }
            // With `-e` anywhere on the line every other word is a file;
            // without it the first one is the pattern.
            if !pattern_option {
                if files.is_empty() {
                    return None;
                }
                files.remove(0);
            }
            if !recursive && (excludes || excludes_folders || !only.is_empty()) {
                return None;
            }
            if recursive {
                if files.is_empty() {
                    files.push(".");
                }
                // With both kinds, a file neither one names may be searched,
                // and one that both name as well, so neither promises
                // anything. Folders are left out either way.
                if excludes && !only.is_empty() {
                    only.clear();
                    left_out.files.clear();
                }
                search = Some(FileSetRead::Search {
                    paths: files.iter().map(ToString::to_string).collect(),
                    only,
                    left_out,
                });
            }
        }
        _ => return None,
    }
    Some(ReadOperands { files, search })
}

/// An awk program that only prints lines chosen by their number: `NR==74`,
/// `NR>=62 && NR<=90`, `NR==2,NR==5`, with `{print}` or `{print $0}` or
/// nothing after it. Everything else awk can do, it can do to files and other
/// programs, so nothing else is read here.
fn is_line_number_awk_script(script: &str) -> bool {
    let condition = match script.trim_matches([' ', '\t']).split_once('{') {
        Some((condition, action)) => {
            let words: Vec<&str> = action
                .split([' ', '\t'])
                .filter(|w| !w.is_empty())
                .collect();
            if !matches!(words.concat().as_str(), "print}" | "print$0}") {
                return false;
            }
            condition
        }
        None => script,
    };
    let is_comparison = |text: &str| {
        let text = text.trim_matches([' ', '\t']);
        text.strip_prefix("NR").is_some_and(|rest| {
            let rest = rest.trim_start_matches([' ', '\t']);
            ["==", ">=", "<=", ">", "<"].iter().any(|operator| {
                rest.strip_prefix(operator)
                    .is_some_and(|number| is_count(number.trim_start_matches([' ', '\t'])))
            })
        })
    };
    let ends: Vec<&str> = condition.split(',').collect();
    ends.len() <= 2
        && ends.iter().all(|end| {
            end.split("&&")
                .flat_map(|part| part.split("||"))
                .all(is_comparison)
        })
}

/// How the names `--include` admits end: `*.rs` and `Cargo.toml` are read,
/// any other pattern is not.
fn included_ending(names: &str) -> Option<String> {
    let ending = names.strip_prefix('*').unwrap_or(names);
    (!ending.is_empty()
        && ending
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "._-".contains(character)))
    .then(|| ending.to_string())
}

/// A `sed -n` script that only prints: `;`-separated items, each an address
/// or `address,address` followed by `p`. An address is a line number, `$`, or
/// `/regex/`. The script is read from the start the way sed reads it, so a `;`
/// inside a regex does not end an item and `\/` does not end the regex:
/// otherwise `/a\/p;/w out/p` would pass and write a file.
fn is_print_only_sed_script(script: &str) -> bool {
    /// What follows the regex's closing `/`. `None` for a bracket expression
    /// with a `/`, a backslash or a `[` in it, whose end sed versions read
    /// differently.
    fn after_regex(body: &str) -> Option<&str> {
        let mut characters = body.char_indices();
        while let Some((index, character)) = characters.next() {
            match character {
                '/' => return Some(&body[index + 1..]),
                '\n' => return None,
                '\\' => {
                    if characters.next()?.1 == '\n' {
                        return None;
                    }
                }
                '[' => {
                    let mut members = 0;
                    loop {
                        match characters.next()?.1 {
                            '^' if members == 0 => {}
                            ']' if members == 0 => return None,
                            ']' => break,
                            '/' | '\\' | '[' | '\n' => return None,
                            _ => members += 1,
                        }
                    }
                }
                _ => {}
            }
        }
        None
    }
    fn after_address(text: &str) -> Option<&str> {
        if let Some(rest) = text.strip_prefix('$') {
            return Some(rest);
        }
        if let Some(body) = text.strip_prefix('/') {
            return after_regex(body);
        }
        let digits = text.bytes().take_while(u8::is_ascii_digit).count();
        (digits > 0).then(|| &text[digits..])
    }
    fn after_item(text: &str) -> Option<&str> {
        let mut rest = after_address(text.trim_start_matches([' ', '\t']))?;
        if let Some(second) = rest.strip_prefix(',') {
            rest = after_address(second)?;
        }
        Some(rest.strip_prefix('p')?.trim_start_matches([' ', '\t']))
    }
    let mut rest = script;
    loop {
        match after_item(rest) {
            Some("") => return true,
            Some(after) => match after.strip_prefix(';') {
                Some(next) => rest = next,
                None => return false,
            },
            None => return false,
        }
    }
}

/// A git positional argument: a revision, a range, `<rev>:<path>` or a
/// path. Every one is path-checked, since git decides between revision and
/// path only when it runs. `None` refuses it: git treats `*`, `?` and `[`
/// in a path as a glob of its own, and a pathspec starting with `:` or
/// containing `(` is magic, so neither is what the text says.
fn git_path_argument(argument: &str, after_separator: bool) -> Option<Option<PathArgument>> {
    if argument.contains(['*', '?', '[', '(']) {
        return None;
    }
    if after_separator {
        if argument.starts_with(':') {
            return None;
        }
        return Some(Some(PathArgument::relative_to_working_directory(argument)));
    }
    let Some((revision, path)) = argument.split_once(':') else {
        return Some(Some(PathArgument::relative_to_working_directory(argument)));
    };
    // `:<path>` and `:<stage>:<path>` name the index.
    let path = match path.split_once(':') {
        Some((stage, staged)) if revision.is_empty() && is_count(stage) => staged,
        _ => path,
    };
    if !revision.chars().all(|character| {
        character.is_ascii_alphanumeric()
            || matches!(character, '.' | '/' | '_' | '-' | '~' | '^' | '@')
    }) || revision.starts_with('-')
    {
        return None;
    }
    if path.is_empty() {
        return Some(None);
    }
    Some(Some(PathArgument {
        text: path.to_string(),
        from_repository_root: !(path.starts_with("./") || path.starts_with("../")),
        recursive: false,
    }))
}

/// Why an admitted command's path argument needs approval (spec 64 §5.3).
#[derive(Debug, Clone, PartialEq, Eq)]
enum PathFinding {
    OutsideRepository,
    Restricted(String),
    RecursiveRoot,
}

impl PathFinding {
    fn cause(self, text: &str) -> ApprovalCause {
        match self {
            Self::OutsideRepository => ApprovalCause::OutsideRepository {
                path: text.to_string(),
            },
            Self::Restricted(path) => ApprovalCause::RestrictedPath { path },
            Self::RecursiveRoot => ApprovalCause::RestrictedPath {
                path: text.to_string(),
            },
        }
    }
}

/// Resolves `argument` the way the program will and checks it against the
/// repository and `restricted_patterns`. Requirement 1 has already refused
/// expansion, so the text is what the program receives. A path that exists
/// is also checked after resolving symlinks, so a link cannot lead out of
/// the repository or into a restricted directory.
fn check_path_argument(
    path_policy: &PathPolicy,
    repository_root: &Path,
    working_directory: &Path,
    argument: &PathArgument,
) -> Option<PathFinding> {
    let base = if argument.from_repository_root {
        repository_root
    } else {
        working_directory
    };
    let candidate = base.join(&argument.text);
    let root = normalize_lexically(repository_root);
    let lexical = normalize_lexically(&candidate);
    let Ok(relative) = lexical.strip_prefix(&root) else {
        return Some(PathFinding::OutsideRepository);
    };
    let mut relatives = vec![slash_separated(relative)];
    if let (Ok(canonical_root), Ok(canonical)) = (
        fs::canonicalize(repository_root),
        fs::canonicalize(&candidate),
    ) {
        match canonical.strip_prefix(&canonical_root) {
            Ok(relative) => relatives.push(slash_separated(relative)),
            Err(_) => return Some(PathFinding::OutsideRepository),
        }
    }
    let is_directory = argument.text.ends_with('/') || candidate.is_dir();
    for relative in &relatives {
        if argument.recursive && relative.is_empty() {
            return Some(PathFinding::RecursiveRoot);
        }
        if let Some(restricted) = restricted_reach(path_policy, relative, is_directory) {
            return Some(PathFinding::Restricted(restricted));
        }
    }
    None
}

/// The restricted path `relative` reaches, if any: the path itself, one of
/// its ancestors, or its contents.
///
/// The default patterns restrict a directory's contents (`secrets/**`), not
/// its name, and `ls secrets` or `git diff -- secrets` reads exactly those
/// contents. So a path whose every child would be restricted counts as
/// restricted. The synthetic child's name cannot occur in a real path, so
/// only patterns that match any name below the path fire.
pub(crate) fn restricted_reach(
    path_policy: &PathPolicy,
    relative: &str,
    is_directory: bool,
) -> Option<String> {
    if relative.is_empty() {
        return None;
    }
    restricted_prefix(path_policy, relative, is_directory).or_else(|| {
        path_policy
            .is_restricted(&format!("{relative}/{SYNTHETIC_CHILD}"), false)
            .then(|| relative.to_string())
    })
}

const SYNTHETIC_CHILD: &str = "\u{0}";

fn slash_separated(relative: &Path) -> String {
    relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// The path itself or the first of its ancestors that `restricted_patterns`
/// matches: a file inside a restricted directory is restricted too.
fn restricted_prefix(
    path_policy: &PathPolicy,
    relative: &str,
    is_directory: bool,
) -> Option<String> {
    let segments: Vec<&str> = relative.split('/').collect();
    (1..=segments.len()).find_map(|length| {
        let prefix = segments[..length].join("/");
        let prefix_is_directory = length < segments.len() || is_directory;
        path_policy
            .is_restricted(&prefix, prefix_is_directory)
            .then_some(prefix)
    })
}

pub(crate) fn is_validation_command(command: &str) -> bool {
    command == "npm test"
        || command.starts_with("npm test ")
        || command.starts_with("npm run test")
        || command.starts_with("npm run lint")
        || command.starts_with("npm run typecheck")
        || command.starts_with("npm run build")
        || command.starts_with("npm run format")
        || command == "pytest"
        || command.starts_with("pytest ")
        || command.starts_with("python -m pytest")
        || command.starts_with("python3 -m pytest")
        || command.starts_with("mvn test")
        || command.starts_with("gradle test")
        || command.starts_with("go test ./...")
        || command.starts_with("cargo test")
}

/// Whether `command` is a project check as [`is_validation_command`] knows
/// them, also when the project's own package manager or build wrapper runs it
/// (`pnpm run test`, `../gradlew test`; spec 122).
///
/// For what a run means afterwards: its purpose and the `after_check` hook.
/// The policy must not read it. It asks more about these spellings than about
/// npm's, and knowing them is no reason to ask less.
pub(crate) fn is_project_check(command: &str) -> bool {
    if is_validation_command(command) {
        return true;
    }
    let Some((program, arguments)) = command.split_once(' ') else {
        return false;
    };
    let known = match program {
        "pnpm" | "yarn" | "bun" if arguments.starts_with("run ") => "npm",
        _ => match program.rsplit_once('/') {
            Some((_, "gradlew")) => "gradle",
            Some((_, "mvnw")) => "mvn",
            _ => return false,
        },
    };
    is_validation_command(&format!("{known} {arguments}"))
}

/// Whether `command` is a formatter, fixer, generator or file utility known
/// to write or remove files even though the policy asks about it only as an
/// unknown program or a check. A check-only invocation (`--check`, `--dry-run`)
/// writes nothing.
///
/// Spec 109 D5: such a command is never offered **Approve for this
/// session**. A hint list that may grow, not the definition of what
/// qualifies: the backstop after every covered run is.
pub(crate) fn is_source_writing_command(command: &str) -> bool {
    let normalized = command.trim().to_ascii_lowercase();
    if normalized.contains("--check") || normalized.contains("--dry-run") {
        return false;
    }
    let starts =
        |prefix: &str| normalized == prefix || normalized.starts_with(&format!("{prefix} "));
    starts("cargo fmt")
        || starts("rustfmt")
        || starts("gofmt")
        || starts("goimports")
        || starts("prettier")
        || starts("biome format")
        || starts("black")
        || starts("isort")
        || starts("clang-format")
        || starts("swiftformat")
        || starts("dart format")
        || ["npm", "pnpm", "yarn", "bun"].into_iter().any(|manager| {
            ["format", "fmt", "build"]
                .into_iter()
                .any(|script| starts(&format!("{manager} run {script}")))
        })
        || starts("yarn format")
        || starts("pnpm format")
        || normalized.contains(" --fix")
        || normalized.contains(" --write")
        || normalized.contains(" --bless")
        || normalized.contains(" --update-snapshots")
        // Programs whose job is to change files, which the policy may only
        // call unknown inside the repository.
        || [
            "rm", "rmdir", "mv", "cp", "touch", "mkdir", "ln", "truncate", "tee", "install",
            "patch", "unlink", "git add", "git rm", "git mv", "git apply", "git restore",
            "git stash", "git clean", "git am", "git cherry-pick", "git revert", "git tag",
        ]
        .into_iter()
        .any(starts)
        || ((starts("sed") || starts("perl")) && normalized.contains(" -i"))
}

fn is_docker_command(command: &str) -> bool {
    command == "docker"
        || command.starts_with("docker ")
        || command == "docker-compose"
        || command.starts_with("docker-compose ")
}

fn network_keyword(command: &str) -> Option<&'static str> {
    if runs_program(command, "gh") {
        return Some("gh");
    }
    [
        "curl",
        "wget",
        "git pull",
        "git push",
        "git fetch",
        "git clone",
        "npm install",
        "npm i ",
        "npm add",
        "yarn add",
        "yarn install",
        "pnpm add",
        "pnpm install",
        "pip install",
    ]
    .into_iter()
    .find(|keyword| command.contains(keyword))
    .or_else(|| package_fetch(command))
}

/// Commands that fetch packages (spec 122 requirement 18): the program, the
/// words that follow it, and the name the approval shows. No words means the
/// program with nothing but options, which for yarn is an install.
const PACKAGE_FETCHES: [(&str, &[&str], &str); 24] = [
    ("composer", &["install"], "composer install"),
    ("composer", &["update"], "composer update"),
    ("composer", &["require"], "composer require"),
    ("cargo", &["add"], "cargo add"),
    ("cargo", &["install"], "cargo install"),
    ("cargo", &["fetch"], "cargo fetch"),
    ("cargo", &["update"], "cargo update"),
    ("bundle", &["install"], "bundle install"),
    ("bundle", &["update"], "bundle update"),
    ("gem", &["install"], "gem install"),
    ("dotnet", &["restore"], "dotnet restore"),
    ("dotnet", &["add"], "dotnet add"),
    ("go", &["get"], "go get"),
    ("go", &["install"], "go install"),
    ("go", &["mod", "download"], "go mod download"),
    ("npm", &["ci"], "npm ci"),
    ("npm", &["i"], "npm i"),
    ("yarn", &[], "yarn"),
    ("pnpm", &["i"], "pnpm i"),
    ("bun", &["install"], "bun install"),
    ("bun", &["add"], "bun add"),
    ("pip3", &["install"], "pip3 install"),
    // Reached only with an option in between; the list above has the rest.
    ("yarn", &["install"], "yarn install"),
    ("yarn", &["add"], "yarn add"),
];

/// The [`PACKAGE_FETCHES`] entry `command` runs in some command position, so
/// `cd api && composer install` is found and `echo composer install` is not.
fn package_fetch(command: &str) -> Option<&'static str> {
    PACKAGE_FETCHES
        .into_iter()
        .find(|(program, words, _)| {
            program_arguments(command, program)
                .iter()
                .any(|arguments| runs_subcommand(arguments, words))
        })
        .map(|(_, _, keyword)| keyword)
}

/// Whether `arguments` name the subcommand `words`, or nothing but options
/// when `words` is empty.
///
/// Whether an option takes a value is not known, so the word after one may be
/// its value or the subcommand (`composer -d api install`, `npm --silent ci`).
/// Both readings are tried: a wrong one only asks.
fn runs_subcommand(arguments: &[&str], words: &[&str]) -> bool {
    let is_option = |word: &str| word.starts_with(['-', '+']);
    if words.is_empty() {
        return arguments.iter().all(|word| is_option(word));
    }
    for (position, word) in arguments.iter().enumerate() {
        if is_option(word) {
            continue;
        }
        let rest = &arguments[position..];
        if rest.len() >= words.len()
            && rest
                .iter()
                .zip(words)
                .all(|(word, expected)| word.eq_ignore_ascii_case(expected))
        {
            return true;
        }
        if position == 0 || !is_option(arguments[position - 1]) {
            return false;
        }
    }
    false
}

/// Whether `command` runs the program `name` in any command position: the
/// start of the command or of a chained, piped or substituted part, after
/// `VAR=value` assignments and launchers such as `env`, `sudo` or `bash -c`.
/// The program is compared by base name, ignoring case (macOS file names are
/// case-insensitive), so `/opt/homebrew/bin/gh` and `GH` are `gh` while
/// `ghost` or an argument that merely contains the text is not.
///
/// A name heuristic like the keyword lists beside it, not a parser: it exists
/// to tighten (spec 37 D9), so a spelling it misses is classified as it was
/// before, never more leniently.
fn runs_program(command: &str, name: &str) -> bool {
    !program_arguments(command, name).is_empty()
}

/// The arguments of every run of the program `name` that [`runs_program`]
/// finds in `command`, up to a redirect or a comment.
fn program_arguments<'a>(command: &'a str, name: &str) -> Vec<Vec<&'a str>> {
    // Programs that run the next word as a command.
    const LAUNCHERS: [&str; 13] = [
        "env", "command", "exec", "builtin", "sudo", "nohup", "time", "nice", "xargs", "eval",
        "sh", "bash", "zsh",
    ];
    command
        .split(|character| {
            matches!(
                character,
                ';' | '&' | '|' | '(' | ')' | '`' | '{' | '}' | '\n'
            )
        })
        .filter_map(|part| {
            let mut words = part.split_whitespace().map(|token| {
                token.trim_matches(|character| matches!(character, '"' | '\'' | '\\'))
            });
            while let Some(word) = words.next() {
                let is_assignment = word.split_once('=').is_some_and(|(key, _)| {
                    !key.is_empty()
                        && key
                            .chars()
                            .all(|character| character.is_ascii_alphanumeric() || character == '_')
                });
                if word.is_empty() || word.starts_with('-') || is_assignment {
                    continue;
                }
                let program = word.rsplit('/').next().unwrap_or(word);
                if program.eq_ignore_ascii_case(name) {
                    return Some(
                        words
                            .take_while(|word| !word.starts_with('#') && !word.contains(['<', '>']))
                            .filter(|word| !word.is_empty())
                            .collect(),
                    );
                }
                if !LAUNCHERS
                    .iter()
                    .any(|launcher| program.eq_ignore_ascii_case(launcher))
                {
                    return None;
                }
            }
            None
        })
        .collect()
}

fn high_risk_keyword(command: &str) -> Option<&'static str> {
    for keyword in [
        "chmod",
        "chown",
        "git commit",
        "git reset",
        "git checkout",
        "git switch",
        "git merge",
        "git rebase",
        "git branch",
    ] {
        if command.contains(keyword) {
            return Some(keyword);
        }
    }
    for shell in ["sh ", "bash ", "zsh "] {
        if command.starts_with(shell) {
            return Some(shell.trim());
        }
    }
    None
}

fn may_use_network(command: &str) -> bool {
    runs_program(command, "gh")
        || package_fetch(command).is_some()
        || [
            "curl",
            "wget",
            "npm",
            "pnpm",
            "yarn",
            "pip",
            "docker",
            "docker-compose",
            "git pull",
            "git push",
            "git fetch",
            "git clone",
        ]
        .iter()
        .any(|needle| command.contains(needle))
}

// Heuristic, not a security boundary: shell commands aren't sandboxed by path, so this only
// flags likely out-of-repo path arguments for the approval prompt shown to the user.
// Relative tokens resolve against the working directory, but the boundary is
// always the repository root: a sub-root never narrows or widens it. Returns
// the first token that escapes, so the caller can name it.
fn escaping_path_outside_root(
    command: &str,
    repository_root: &Path,
    working_directory: &Path,
) -> Option<String> {
    command
        .split_whitespace()
        .flat_map(|token| {
            let token = token.trim_matches(|character| matches!(character, '\'' | '"'));
            match token.split_once('=') {
                Some((_, value)) if !value.is_empty() => vec![token, value],
                _ => vec![token],
            }
        })
        .find(|token| token_escapes_root(token, repository_root, working_directory))
        .map(str::to_string)
}

fn token_escapes_root(token: &str, repository_root: &Path, working_directory: &Path) -> bool {
    if token.is_empty() || token.starts_with('-') {
        return false;
    }
    if !token.contains('/') && !token.contains("..") {
        return false;
    }
    if token.starts_with('~') {
        return true;
    }
    let candidate = Path::new(token);
    let absolute = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        working_directory.join(candidate)
    };
    !normalize_lexically(&absolute).starts_with(normalize_lexically(repository_root))
}

/// Removes `.` and `..` without touching the filesystem, so symlinks are not
/// followed; `..` at the root stays at the root, as the kernel resolves it.
pub(crate) fn normalize_lexically(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                result.pop();
            }
            Component::CurDir => {}
            other => result.push(other.as_os_str()),
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{
        ApprovalCause, CommandPolicy, CommandRisk, Config, allow_always_eligible,
        contains_shell_control, escaping_path_outside_root, may_use_network, network_keyword,
        runs_program,
    };
    use std::path::Path;

    /// Spec 37 D9: `gh` is found in every command position and nowhere else.
    #[test]
    fn runs_program_matches_the_program_name_in_command_position() {
        for command in [
            "gh pr create",
            "gh",
            "GH pr list",
            "/usr/local/bin/gh api user",
            "FOO=1 BAR=2 gh pr list",
            "env -i gh pr list",
            "sudo gh auth status",
            "cd sub && gh pr create",
            "cargo test; gh pr create",
            "git log | xargs gh issue view",
            "echo $(gh pr view --json url)",
            "bash -c \"gh pr create --fill\"",
            "sh -lc 'gh api user'",
        ] {
            assert!(runs_program(command, "gh"), "{command}");
            assert!(may_use_network(command), "{command}");
            assert_eq!(network_keyword(command), Some("gh"), "{command}");
        }
        for command in [
            "ghost",
            "ghost run",
            "light on",
            "echo gh",
            "grep gh src",
            "git commit -m \"gh support\"",
            "ls gh/",
            "./ghq list",
            "cat ghost.txt",
            "high --gh",
        ] {
            assert!(!runs_program(command, "gh"), "{command}");
        }
        assert!(!may_use_network("light on"));
        assert_eq!(network_keyword("ghost run"), None);
    }

    /// Spec 122 requirement 18: a command that fetches packages names the
    /// network in every command position, whatever options come first.
    #[test]
    fn network_marks_cover_the_commands_that_fetch_packages() {
        for (command, keyword) in [
            ("composer install", "composer install"),
            ("composer update", "composer update"),
            ("composer require monolog/monolog", "composer require"),
            ("composer --no-interaction install", "composer install"),
            ("composer -d api install", "composer install"),
            ("/usr/local/bin/composer install", "composer install"),
            (
                "COMPOSER_NO_INTERACTION=1 composer install",
                "composer install",
            ),
            ("cargo add serde", "cargo add"),
            ("cargo install cargo-nextest", "cargo install"),
            ("cargo fetch", "cargo fetch"),
            ("cargo update", "cargo update"),
            ("cargo +nightly install x", "cargo install"),
            ("bundle install", "bundle install"),
            ("bundle update", "bundle update"),
            ("gem install rake", "gem install"),
            ("dotnet restore", "dotnet restore"),
            ("dotnet add package Serilog", "dotnet add"),
            ("go get example.com/x", "go get"),
            ("go install example.com/x@latest", "go install"),
            ("go mod download", "go mod download"),
            ("npm ci", "npm ci"),
            ("npm --prefix web ci", "npm ci"),
            ("npm i", "npm i"),
            ("yarn", "yarn"),
            ("yarn --frozen-lockfile", "yarn"),
            ("pnpm i", "pnpm i"),
            ("bun install", "bun install"),
            ("bun add zod", "bun add"),
            ("pip3 install requests", "pip3 install"),
        ] {
            assert_eq!(network_keyword(command), Some(keyword), "{command}");
            assert!(may_use_network(command), "{command}");
            let chained = format!("cd api && {command}");
            assert!(may_use_network(&chained), "{chained}");
        }
    }

    #[test]
    fn network_marks_leave_commands_that_fetch_nothing_alone() {
        for command in [
            "echo composer install",
            "grep -rn 'composer install' docs",
            "composer validate",
            "composer test install",
            "cargo test install",
            "cargo build",
            "bundle exec rake",
            "gem list",
            "dotnet test",
            "go test ./...",
            "go mod verify download",
            "bun run install-hooks",
            "bun run test",
            "ls bundle install",
            "./gradlew test",
        ] {
            assert_eq!(network_keyword(command), None, "{command}");
            assert!(!may_use_network(command), "{command}");
        }
        // Their package managers count as networked by name, as before, but
        // these commands fetch nothing and name no network cause.
        for command in ["yarn test", "yarn run test", "npm run ci", "pnpm run test"] {
            assert_eq!(network_keyword(command), None, "{command}");
        }
    }

    /// Everything the policy called networked before spec 122 still is.
    #[test]
    fn network_marks_from_before_are_kept() {
        for keyword in [
            "curl",
            "wget",
            "git pull",
            "git push",
            "git fetch",
            "git clone",
            "npm install",
            "npm i ",
            "npm add",
            "yarn add",
            "yarn install",
            "pnpm add",
            "pnpm install",
            "pip install",
        ] {
            // `pnpm add` is named by the `npm add` inside it.
            let expected = Some(
                keyword
                    .strip_prefix('p')
                    .filter(|rest| rest.starts_with("npm")),
            )
            .flatten()
            .unwrap_or(keyword);
            let command = format!("{keyword} x");
            assert_eq!(network_keyword(&command), Some(expected), "{command}");
            let argument = format!("echo {keyword} x");
            assert_eq!(network_keyword(&argument), Some(expected), "{argument}");
        }
        for command in ["npm test", "pnpm x", "yarn x", "pip list", "docker ps"] {
            assert!(may_use_network(command), "{command}");
        }
    }

    /// A mark only adds: each command was High and asked before (an unknown
    /// program), and is High and asks now, with the network as the reason.
    #[test]
    fn a_network_mark_never_lowers_the_risk() {
        let root = Path::new("/Users/example/project");
        let policy = CommandPolicy::new(Config {
            require_approval_for_risky_commands: false,
            ..Config::default()
        });
        for command in [
            "composer install",
            "composer update",
            "composer require x/y",
            "cargo add serde",
            "cargo install x",
            "cargo fetch",
            "cargo update",
            "bundle install",
            "bundle update",
            "gem install rake",
            "dotnet restore",
            "dotnet add package X",
            "go get x",
            "go install x",
            "go mod download",
            "npm ci",
            "npm i",
            "yarn",
            "pnpm i",
            "bun install",
            "bun add zod",
            "pip3 install x",
        ] {
            let classification = policy.classify(command, root);
            assert_eq!(classification.risk, CommandRisk::High, "{command}");
            assert!(classification.requires_approval, "{command}");
            assert!(classification.may_use_network, "{command}");
            assert!(
                matches!(classification.causes[..], [ApprovalCause::Network { .. }]),
                "{command}: {:?}",
                classification.causes
            );
            let chained = policy.classify(&format!("cd api && {command}"), root);
            assert_eq!(chained.risk, CommandRisk::High, "{command}");
            assert!(chained.requires_approval && chained.may_use_network);
        }
    }

    /// The commands detection now finds for other managers and the wrappers
    /// were High and asked before it found them. Finding one is no reason to
    /// ask less.
    #[test]
    fn detected_manager_and_wrapper_commands_keep_asking() {
        let root = Path::new("/Users/example/project");
        let policy = CommandPolicy::new(Config {
            require_approval_for_risky_commands: false,
            ..Config::default()
        });
        for command in [
            "pnpm run test",
            "yarn run test",
            "bun run test",
            "./gradlew test",
            "./mvnw test",
        ] {
            let classification = policy.classify(command, root);
            assert_eq!(classification.risk, CommandRisk::High, "{command}");
            assert!(classification.requires_approval, "{command}");
        }
    }

    #[test]
    fn allows_permanent_approval_for_ordinary_commands() {
        let config = Config::default();
        assert!(allow_always_eligible(&config, "npm test", false));
        // High risk is still eligible: the user is explicitly opting in.
        assert!(allow_always_eligible(&config, "git push", false));
        // Leading/trailing whitespace must not change the verdict, since the
        // stored entry is trimmed too.
        assert!(allow_always_eligible(&config, "  cargo test  ", false));
    }

    #[test]
    fn refuses_permanent_approval_for_blocked_commands() {
        let config = Config::default();
        assert!(!allow_always_eligible(&config, "rm -rf /", true));
    }

    #[test]
    fn refuses_permanent_approval_for_shell_control_commands() {
        let config = Config::default();
        // The allowlist is consulted after the shell-control gate, so an entry
        // for any of these could never match.
        assert!(!allow_always_eligible(&config, "cat a.txt | grep b", false));
        assert!(!allow_always_eligible(
            &config,
            "npm test && npm run lint",
            false
        ));
        assert!(!allow_always_eligible(&config, "echo hi > out.txt", false));
        assert!(!allow_always_eligible(&config, "echo $(whoami)", false));
    }

    #[test]
    fn refuses_permanent_approval_when_all_commands_need_approval() {
        let config = Config {
            require_approval_for_all_commands: true,
            ..Config::default()
        };
        assert!(!allow_always_eligible(&config, "npm test", false));
    }

    #[test]
    fn detects_line_breaks_as_shell_control() {
        assert!(contains_shell_control("npm test\ncat /etc/passwd"));
        assert!(contains_shell_control("npm test\rcat /etc/passwd"));
    }

    #[test]
    fn detects_relative_traversal_outside_root() {
        let root = Path::new("/Users/example/project");
        assert!(escaping_path_outside_root("cat ../secrets/id_rsa", root, root).is_some());
        assert!(escaping_path_outside_root("ls ../../other-project", root, root).is_some());
    }

    #[test]
    fn detects_absolute_path_outside_root() {
        let root = Path::new("/Users/example/project");
        assert!(escaping_path_outside_root("cat /etc/passwd", root, root).is_some());
        assert!(escaping_path_outside_root("cat ~/secrets.txt", root, root).is_some());
    }

    /// Spec 64 §6, "Tightening". Each command is classified at a repository
    /// that exists, so symlink resolution and restricted directories are
    /// exercised for real.
    mod read_only_boundary {
        use super::super::{
            ApprovalCause, CommandClassification, CommandPolicy, CommandRisk, Operator,
            ReadOnlyVerdict, ShellLine, is_low_risk_read_only, read_only_verdict, shell_line,
        };
        use crate::config::Config;
        use std::fs;
        use std::path::PathBuf;

        struct Repository {
            root: PathBuf,
        }

        impl Repository {
            fn new(name: &str) -> Self {
                let root = std::env::temp_dir().join(format!(
                    "damaian-read-only-boundary-{name}-{}",
                    std::process::id()
                ));
                let _ = fs::remove_dir_all(&root);
                fs::create_dir_all(root.join("crates/engine")).unwrap();
                fs::create_dir_all(root.join("secrets")).unwrap();
                fs::write(root.join("secrets/token"), "x").unwrap();
                fs::write(root.join("README.md"), "readme").unwrap();
                Self { root }
            }

            fn classify(&self, command: &str) -> CommandClassification {
                CommandPolicy::new(Config::default()).classify(command, &self.root)
            }

            fn classify_in(&self, command: &str, directory: &str) -> CommandClassification {
                CommandPolicy::new(Config::default()).classify_at(
                    command,
                    &self.root,
                    &self.root.join(directory),
                )
            }
        }

        impl Drop for Repository {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.root);
            }
        }

        fn runs_unasked(classification: &CommandClassification) -> bool {
            classification.risk == CommandRisk::Low && !classification.requires_approval
        }

        /// Needs approval, and is refused in Plan and Review, which admit
        /// exactly what `is_read_only_without_approval` does (requirement 8).
        fn assert_needs_approval(classification: &CommandClassification) {
            assert!(
                classification.requires_approval,
                "{}: {:?}",
                classification.command, classification.reasons
            );
            assert!(
                !classification.is_read_only_without_approval(),
                "{} would run in Plan or Review",
                classification.command
            );
        }

        #[test]
        fn options_that_write_a_file_need_approval() {
            let repo = Repository::new("output");
            for command in ["git diff --output=README.md", "git log --output=x"] {
                assert_needs_approval(&repo.classify(command));
            }
        }

        #[test]
        fn shell_expansion_needs_approval() {
            let repo = Repository::new("expansion");
            for command in [
                "ls $HOME/.ssh",
                "git diff --no-index $HOME/x README.md",
                "ls ~",
                "ls ?",
                "ls \"$HOME\"",
                "ls =ls",
                "git log --pretty=~/x",
            ] {
                let classification = repo.classify(command);
                assert_needs_approval(&classification);
                // Spec 62 Correction C1: a spec-64 read-only refusal maps to
                // `Unknown`, naming the program rather than the expansion.
                assert!(
                    classification
                        .causes
                        .iter()
                        .any(|cause| matches!(cause, ApprovalCause::Unknown { .. })),
                    "{command}: {:?}",
                    classification.causes
                );
            }
            // A backtick is caught earlier, by the shell-control gate.
            assert_needs_approval(&repo.classify("git log --format=`id`"));
        }

        /// Spec 111 D11: the shared tokenizer admits the default shell
        /// parameters as argument words, so a read-only line that prints an
        /// exit status is read-only.
        #[test]
        fn default_shell_parameters_are_admitted_as_read_only_arguments() {
            let repo = Repository::new("parameters");
            for command in [
                "ls; echo $?",
                "echo $?",
                "echo \"exit $?\"",
                "git status && echo \"$#\" ${1}",
                "ls crates | head -n 5; echo $?",
            ] {
                let classification = repo.classify(command);
                assert!(
                    runs_unasked(&classification),
                    "{command}: {:?}",
                    classification.reasons
                );
                assert!(classification.is_read_only_without_approval(), "{command}");
            }
            for command in [
                // Program word, `cd`'s directory, inside a path.
                "ls && $1",
                "cd $1 && ls",
                "ls crates/$1",
                // The opt-in ones belong to the command rules only, so the
                // read-only boundary never admits them, whatever the setting.
                "echo $0",
                "echo $_",
                "echo $IFS",
                // Every other `$` form.
                "echo $HOME",
                "echo ${1:-x}",
            ] {
                assert_needs_approval(&repo.classify(command));
            }
            let config = Config {
                command_shell_parameters: crate::command_parse::ShellParameter::ALL.to_vec(),
                ..Config::default()
            };
            let classification = CommandPolicy::new(config).classify("echo $0", &repo.root);
            assert_needs_approval(&classification);
        }

        #[test]
        fn restricted_paths_need_approval_with_the_restricted_path_reason() {
            let repo = Repository::new("restricted");
            for (command, restricted) in [
                ("ls secrets/", "secrets"),
                ("ls secrets", "secrets"),
                ("git log -- secrets/token", "secrets/token"),
            ] {
                let classification = repo.classify(command);
                assert_needs_approval(&classification);
                assert!(
                    classification
                        .causes
                        .contains(&ApprovalCause::RestrictedPath {
                            path: restricted.to_string()
                        }),
                    "{command}: {:?}",
                    classification.causes
                );
            }
        }

        #[test]
        fn git_options_that_change_what_git_reads_or_runs_need_approval() {
            let repo = Repository::new("git-options");
            for command in [
                "git -c core.pager=x log",
                "git --git-dir=x log",
                "git --work-tree=/tmp status",
                "git --exec-path=/tmp log",
                "git diff --no-index a b",
                "git diff --ext-diff",
                "git show --textconv HEAD",
                "git log --since=yesterday",
                "git status --ignored",
            ] {
                let classification = repo.classify(command);
                assert_needs_approval(&classification);
                assert_eq!(classification.risk, CommandRisk::High, "{command}");
            }
            // Spec 70 requirement 6: `-C` is path-checked like a `cd`
            // directory, so outside the repository it asks for that reason.
            let classification = repo.classify("git -C /tmp status");
            assert_needs_approval(&classification);
            assert!(
                classification
                    .causes
                    .iter()
                    .any(|cause| matches!(cause, ApprovalCause::OutsideRepository { .. })),
                "{:?}",
                classification.causes
            );
        }

        /// `git log -p`/`--patch`/`-u` ask (requirement 5; §5.8 changed that
        /// for `git diff` and `git show` only). Spec 62 maps the refusal to
        /// `Unknown` (Correction C1); the pointer to `read_git_diff`/
        /// `read_git_log` now lives in the model-facing `run_command`
        /// description, not the classifier's reason string (Task 3).
        #[test]
        fn git_log_patch_asks() {
            let repo = Repository::new("after-60");
            for command in ["git log -p", "git log --patch -n 3", "git log -u"] {
                let classification = repo.classify(command);
                assert_needs_approval(&classification);
                assert_eq!(classification.risk, CommandRisk::High, "{command}");
                assert_eq!(
                    classification.causes,
                    vec![ApprovalCause::Unknown {
                        program: "git".to_string()
                    }],
                    "{command}: {:?}",
                    classification.causes
                );
            }
        }

        #[test]
        fn the_everyday_read_only_commands_still_run_unasked() {
            let repo = Repository::new("everyday");
            for command in [
                "git status --short",
                "git status -sb",
                "git log --oneline -n 5",
                "git log --oneline -5",
                "git --no-pager log --stat main..HEAD",
                "git log --format='%h %s' -- crates",
                "ls crates",
                "ls -la crates/engine",
                "ls -R crates",
                "ls",
                "pwd",
            ] {
                let classification = repo.classify(command);
                assert!(
                    runs_unasked(&classification),
                    "{command}: {:?}",
                    classification.reasons
                );
                assert!(classification.is_read_only_without_approval(), "{command}");
            }
        }

        /// OBSERVATIONS 76: `date` that only prints the time runs unasked; any
        /// other form still asks, because an operand sets the clock and `-r`
        /// reads a file.
        #[test]
        fn date_runs_unasked_only_when_it_prints_the_time() {
            let repo = Repository::new("date");
            for command in [
                "date",
                "date -u",
                "date +%F",
                "date -u +%Y-%m-%dT%H:%M:%SZ",
                "date '+%F %T'",
                "date +%F | head -1",
                "cd crates && date +%F",
            ] {
                let classification = repo.classify(command);
                assert!(
                    runs_unasked(&classification),
                    "{command}: {:?}",
                    classification.reasons
                );
                assert!(classification.is_read_only_without_approval(), "{command}");
            }
            for command in [
                "date 010100002030",
                "date -r Cargo.toml",
                "date -r 0",
                "date -u 010100002030",
                "date +%F +%T",
                "date -j -f %s 0 +%F",
                "date -v+1d +%F",
                "date -n 0101",
                "date -s now",
                "date -u -u",
                "date +$(touch x)",
                "date \"+$HOME\"",
                "ls && date 010100002030",
            ] {
                assert_needs_approval(&repo.classify(command));
            }
        }

        #[test]
        fn paths_outside_the_repository_need_approval() {
            let repo = Repository::new("outside");
            for command in ["ls /etc", "ls ../", "git log /etc/passwd"] {
                let classification = repo.classify(command);
                assert_needs_approval(&classification);
                assert!(
                    classification
                        .causes
                        .iter()
                        .any(|cause| matches!(cause, ApprovalCause::OutsideRepository { .. })),
                    "{command}: {:?}",
                    classification.causes
                );
            }
        }

        /// `<rev>:<path>` is relative to the top level; `./` makes it
        /// relative to the working directory, as git resolves it.
        #[test]
        fn a_revision_path_resolves_where_git_resolves_it() {
            let repo = Repository::new("rev-path");
            assert!(runs_unasked(
                &repo.classify_in("git log HEAD:README.md", "crates")
            ));
            assert_needs_approval(&repo.classify_in("git log HEAD:../../.env", "crates"));
            assert_needs_approval(&repo.classify_in("ls ../secrets", "crates"));
        }

        #[test]
        fn a_symlink_out_of_the_repository_needs_approval() {
            let repo = Repository::new("symlink");
            let outside = std::env::temp_dir();
            std::os::unix::fs::symlink(&outside, repo.root.join("escape")).unwrap();
            assert_needs_approval(&repo.classify("ls escape"));
        }

        #[test]
        fn ls_recursive_needs_a_directory_other_than_the_root() {
            let repo = Repository::new("recursive");
            assert_needs_approval(&repo.classify("ls -R"));
            assert_needs_approval(&repo.classify("ls -R ."));
            assert!(runs_unasked(&repo.classify("ls -R crates")));
        }

        /// Requirement 4: the directory a read-only command runs in is held
        /// to the restricted patterns, as `resolve_command_directory` does.
        #[test]
        fn a_restricted_working_directory_needs_approval() {
            let repo = Repository::new("restricted-wd");
            assert_needs_approval(&repo.classify_in("ls", "secrets"));
        }

        #[test]
        fn git_globs_and_pathspec_magic_need_approval() {
            let repo = Repository::new("pathspec");
            for command in [
                "git diff -- '*.env'",
                "git log -- ':(glob)**'",
                "git diff -- :!README.md",
            ] {
                assert_needs_approval(&repo.classify(command));
            }
        }

        /// Requirement 6 renamed `shell_words` to `shell_line`, which also
        /// splits on `&&` and `|`; a line without them is one command.
        #[test]
        fn the_tokenizer_splits_quotes_without_expanding() {
            assert_eq!(
                shell_line("git log --format='%h $x' \"a b\" ''"),
                Some(ShellLine {
                    commands: vec![vec![
                        "git".to_string(),
                        "log".to_string(),
                        "--format=%h $x".to_string(),
                        "a b".to_string(),
                        String::new(),
                    ]],
                    operators: Vec::new(),
                    expansion: None,
                    unanalysable: None,
                    home_tilde: Vec::new(),
                    parameter_words: Vec::new(),
                })
            );
            assert_eq!(
                shell_line("git diff HEAD~1").unwrap().expansion,
                None,
                "`~` inside a word is not tilde expansion"
            );
            assert!(shell_line("ls 'unclosed").is_none());
            assert!(shell_line("ls a\\ b").is_none());
            assert!(shell_line("ls a{b,c}").unwrap().expansion.is_some());
            assert!(shell_line("ls #x").unwrap().expansion.is_some());
        }

        /// The prefix match admitted anything that started with an admitted
        /// program; the boundary does not.
        #[test]
        fn is_low_risk_read_only_judges_the_whole_command() {
            assert!(is_low_risk_read_only("git status"));
            assert!(!is_low_risk_read_only("git status --ignored"));
            assert!(!is_low_risk_read_only("git statusx"));
            assert!(!is_low_risk_read_only("pwd -P"));
            assert!(!is_low_risk_read_only("ls --color=always"));
            // Spec 70 requirement 7: a bare `head` filter is admitted.
            assert!(is_low_risk_read_only("git status | head"));
            assert!(!is_low_risk_read_only("git status | head -x"));
        }

        // Spec 64 §6, "Pipelines" (requirements 6–7).

        #[test]
        fn a_cd_into_the_repository_and_a_chain_of_admitted_commands_run_unasked() {
            let repo = Repository::new("pipeline-cd");
            fs::create_dir_all(repo.root.join(".claude/worktrees/x")).unwrap();
            let classification = repo.classify(
                "cd .claude/worktrees/x && git status --short && git log --oneline -n 5 | head -n 3",
            );
            assert!(
                runs_unasked(&classification),
                "{:?}",
                classification.reasons
            );
            assert!(classification.is_read_only_without_approval());
            assert!(!classification.may_use_network);
        }

        #[test]
        fn an_admitted_command_piped_through_filters_runs_unasked() {
            let repo = Repository::new("pipeline-filters");
            for command in [
                "git log --oneline | grep -i fix | wc -l",
                "git log --oneline | head -n 3",
                "git log --oneline | tail -n3",
                "git log --name-only --format= | sort | uniq -c | sort -rn | head -n 10",
                "git status --porcelain | cut -d ' ' -f 2",
                "git log --format='%h,%s' | cut -d, -f1-2",
                "git log --oneline | grep -vE 'wip|fixup'",
                "git log --oneline | grep -F -c '[x]'",
                "ls crates | wc -lw",
                "ls&&pwd|wc -c",
                "git status -sb && git log --stat | tail -n 1",
                // Quoted `|` is a word, not an operator.
                "git log --format='%h|%s' -n 3",
            ] {
                let classification = repo.classify(command);
                assert!(
                    runs_unasked(&classification),
                    "{command}: {:?}",
                    classification.reasons
                );
                assert!(classification.is_read_only_without_approval(), "{command}");
            }
        }

        #[test]
        fn pipelines_outside_the_admitted_shape_need_approval() {
            let repo = Repository::new("pipeline-refused");
            for command in [
                "git log --oneline | grep fix secrets.txt",
                "ls | xargs cat",
                "git status; rm x",
                "git status || true",
                "git log > out.txt",
                "cd /tmp && ls",
                // Every other operator and form.
                "git status & rm x",
                "git status |& head -n 1",
                "git status && rm x",
                "git status && npm test",
                "git status | sh",
                "git status && cd crates && ls",
                "cd crates | ls",
                "cd crates",
                "cd crates engine && ls",
                "cd - && ls",
                "cd && ls",
                "&& ls",
                "ls &&",
                "ls | | head -n 1",
                "git log < x",
                "git log $(id) | head -n 1",
                "git log | grep x *",
                "cd ~ && ls",
                // Filters with options or arguments outside requirement 7
                // (spec 70 admitted a bare `head`).
                "git log | head -c 10",
                "git log | tail -f",
                "git log | head -n 3 x",
                "git log | wc -m",
                "git log | sort -o out.txt",
                "git log | uniq -c out.txt",
                "git log | cut -d ab -f 1",
                "git log | grep -r x",
                "git log | grep",
                "git log | grep --count x",
                // The command before `|` is still held to requirements 1–3.
                "git log --output=x | head -n 1",
                "git show HEAD:.env | head -n 1",
            ] {
                assert_needs_approval(&repo.classify(command));
            }
        }

        #[test]
        fn a_cd_is_held_to_the_working_directory_rules() {
            let repo = Repository::new("pipeline-cd-rules");
            let restricted = repo.classify("cd secrets && ls");
            assert_needs_approval(&restricted);
            assert!(
                restricted.causes.contains(&ApprovalCause::RestrictedPath {
                    path: "secrets".to_string()
                }),
                "{:?}",
                restricted.causes
            );
            let outside = repo.classify("cd .. && ls");
            assert_needs_approval(&outside);
            assert!(
                outside
                    .causes
                    .iter()
                    .any(|cause| matches!(cause, ApprovalCause::OutsideRepository { .. })),
                "{:?}",
                outside.causes
            );
            // A directory that does not exist could be found through `CDPATH`.
            assert_needs_approval(&repo.classify("cd missing && ls"));
            let outside_directory = std::env::temp_dir();
            std::os::unix::fs::symlink(&outside_directory, repo.root.join("escape")).unwrap();
            assert_needs_approval(&repo.classify("cd escape && ls"));
            // From a sub-root, `cd` resolves against the working directory.
            assert!(runs_unasked(&repo.classify_in("cd engine && ls", "crates")));
            assert_needs_approval(&repo.classify_in("cd ../secrets && ls", "crates"));
        }

        #[test]
        fn paths_after_a_cd_resolve_in_the_cd_directory() {
            let repo = Repository::new("pipeline-cd-paths");
            assert!(runs_unasked(&repo.classify("cd crates && ls engine")));
            // The path half of `<rev>:<path>` is still from the top level.
            assert!(runs_unasked(
                &repo.classify("cd crates && git log HEAD:README.md | head -n 5")
            ));
            let restricted = repo.classify("cd crates && ls ../secrets");
            assert_needs_approval(&restricted);
            assert!(
                restricted.causes.contains(&ApprovalCause::RestrictedPath {
                    path: "secrets".to_string()
                }),
                "{:?}",
                restricted.causes
            );
            assert_needs_approval(&repo.classify("cd crates && ls ../.."));
            assert_needs_approval(&repo.classify("cd crates && ls -R .."));
        }

        /// §5.5: a pipeline is Low like a single admitted command, so it
        /// asks exactly when every command does.
        #[test]
        fn a_pipeline_asks_when_every_command_must() {
            let repo = Repository::new("pipeline-all");
            let classification = CommandPolicy::new(Config {
                require_approval_for_all_commands: true,
                ..Config::default()
            })
            .classify("git log --oneline | head -n 3", &repo.root);
            assert_eq!(classification.risk, CommandRisk::Low);
            assert!(classification.requires_approval);
        }

        #[test]
        fn the_tokenizer_splits_on_and_and_pipe_only() {
            let line = shell_line("cd x&&git log 'a|b' | head -n 1").unwrap();
            assert_eq!(
                line.commands,
                vec![
                    vec!["cd".to_string(), "x".to_string()],
                    vec!["git".to_string(), "log".to_string(), "a|b".to_string()],
                    vec!["head".to_string(), "-n".to_string(), "1".to_string()],
                ]
            );
            assert_eq!(line.operators, vec![Operator::And, Operator::Pipe]);
            for refused in [
                "a || b",
                "a |& b",
                "a & b",
                "a &| b",
                "a > b",
                "a >> /dev/null",
                "a < b",
                "a 2>x",
                "a &> /dev/null",
                "a 2>&3",
                "a '2'>/dev/null",
                "a\rb",
            ] {
                assert!(shell_line(refused).is_none(), "{refused}");
            }
            // Spec 70 requirements 1 and 3: `;` and a newline separate
            // commands, a trailing one ends the line, and the admitted
            // redirects are dropped from the words.
            let line = shell_line("a 2>/dev/null; b >/dev/null 2>&1\nc 2> /dev/null;").unwrap();
            assert_eq!(
                line.commands,
                vec![
                    vec!["a".to_string()],
                    vec!["b".to_string()],
                    vec!["c".to_string()],
                ]
            );
            assert_eq!(line.operators, vec![Operator::Sequence, Operator::Sequence]);
        }

        // Spec 64 §5.8: reads whose files the text does not name.

        /// A checkout with one commit, `.env` and `secrets/token` untracked.
        fn checkout(name: &str) -> Repository {
            let repo = Repository::new(name);
            fs::write(repo.root.join(".env"), "TOKEN=x\n").unwrap();
            fs::write(repo.root.join("crates/engine/lib.rs"), "fn a() {}\n").unwrap();
            repo.git(&["init", "-q", "-b", "main"]);
            repo.git(&["add", "README.md", "crates"]);
            repo.commit("first");
            repo
        }

        impl Repository {
            fn git(&self, arguments: &[&str]) -> String {
                let output = std::process::Command::new("git")
                    .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                    .args(["-c", "commit.gpgsign=false", "-C"])
                    .arg(&self.root)
                    .args(arguments)
                    .output()
                    .unwrap();
                assert!(output.status.success(), "{arguments:?}: {output:?}");
                String::from_utf8(output.stdout).unwrap().trim().to_string()
            }

            fn commit(&self, message: &str) {
                self.git(&["commit", "-q", "-m", message]);
            }

            fn assert_runs(&self, commands: &[&str]) {
                for command in commands {
                    let classification = self.classify(command);
                    assert!(
                        runs_unasked(&classification),
                        "{command}: {:?}",
                        classification.reasons
                    );
                    assert!(classification.is_read_only_without_approval(), "{command}");
                }
            }

            fn assert_asks(&self, commands: &[&str], cause: &str) {
                for command in commands {
                    let classification = self.classify(command);
                    assert_needs_approval(&classification);
                    assert_eq!(classification.causes[0].as_str(), cause, "{command}");
                }
            }
        }

        #[test]
        fn a_backslash_in_double_quotes_is_part_of_the_word() {
            let repo = Repository::new("backslash");
            repo.assert_runs(&[
                r#"grep -n "a\|b" README.md"#,
                r#"grep -n "fn a\(\)\." README.md | head -5"#,
                r#"grep -n "say \"hi\"" README.md"#,
                r#"grep -n "\$HOME" README.md"#,
            ]);
            assert_eq!(
                shell_line(r#"grep "a\|b\"c\$d\\e""#).unwrap().commands,
                vec![vec!["grep".to_string(), r#"a\|b"c$d\e"#.to_string()]]
            );
            for command in [
                "grep -n a\\|b README.md",
                "grep -n \"a\\\nb\" README.md",
                r#"grep -n "a\\$(id)" README.md"#,
                r#"grep -n "a\\" README.md; rm x""#,
                r#"grep -n "a\\"; rm x"#,
            ] {
                assert_needs_approval(&repo.classify(command));
            }
        }

        // Spec 64 §5.9: more harmless reads.

        #[test]
        fn more_filters_run_unasked() {
            let repo = Repository::new("more-filters");
            repo.assert_runs(&[
                "sed -n '1,5p' README.md | cut -c1-200",
                "git log | cut -c 1-3,7-",
                "grep -n x README.md | sed -n '1,60p'",
                "sed -n 1,6p README.md | cat -vet",
                "sed -n 1,6p README.md | cat -A | head -10",
                "cat -n README.md | tail -n +3",
                "grep -n '^fn' README.md | grep -A1 -B 2 test | head -60",
                "git log --oneline | grep -o -e x -e y",
                "git log --oneline | awk 'NR<=3'",
            ]);
            for command in [
                "git log | cut -c 1-3 README.md",
                "git log | cut -c x",
                "git log | cut --output-delimiter=x -c1",
                "git log | sed -n '1,5p' README.md",
                "git log | sed '1,5p'",
                "git log | sed -n 'w out'",
                "git log | sed -i -n 1p",
                "git log | cat README.md",
                "git log | cat -l",
                "git log | cat -",
                "git log | grep -f patterns",
                "git log | grep -r x",
                "git log | grep x .env",
                "git log | awk 'NR==1' README.md",
                "git log | tail +3",
                "git log | tee out",
                "git log | cut -c1-*",
            ] {
                assert_needs_approval(&repo.classify(command));
            }
        }

        #[test]
        fn awk_runs_only_when_it_picks_lines_by_number() {
            let repo = Repository::new("awk");
            repo.assert_runs(&[
                "awk 'NR==74' README.md",
                "awk 'NR>=62 && NR<=90' README.md | cut -c1-1200",
                "awk 'NR==2,NR==5' README.md",
                "awk 'NR==2 || NR == 5 {print}' README.md",
                "awk 'NR>3{ print $0 }' README.md",
            ]);
            repo.assert_asks(
                &["awk 'NR==1' .env", "awk 'NR==1' secrets/token"],
                "restricted_path",
            );
            for command in [
                "awk 'NR==1'",
                "awk 'NR==1' ../x",
                "awk '{print}' README.md",
                "awk 'NR>1 {print > \"out\"}' README.md",
                "awk 'NR>1 {system(\"rm x\")}' README.md",
                "awk 'NR>1 {print | \"sh\"}' README.md",
                "awk 'NR>\"out\"' README.md",
                "awk 'NR==1;{getline < \".env\"; print}' README.md",
                "awk 'NR==1' FS=x README.md",
                "awk -f prog README.md",
                "awk -v x=1 'NR==1' README.md",
                "awk 'NR==1 &&' README.md",
                "awk 'NR==1,NR==2,NR==3' README.md",
                "awk 'NR==1\nsystem(1)' README.md",
                "awk \"NR==$1\" README.md",
            ] {
                assert_needs_approval(&repo.classify(command));
            }
        }

        #[test]
        fn a_file_pattern_runs_when_no_file_it_names_is_protected() {
            let repo = checkout("pattern");
            fs::create_dir_all(repo.root.join("crates/shell/src")).unwrap();
            fs::write(repo.root.join("crates/shell/src/a.rs"), "x").unwrap();
            fs::write(repo.root.join("crates/shell/src/b.rs"), "x").unwrap();
            repo.assert_runs(&[
                "grep -n x crates/shell/src/*.rs | head -5",
                "grep -rn x crates/*/src",
                "grep -rn x crates/*",
                "grep -n x crates/*/src/a*.rs README.md",
                "wc -l crates/shell/src/*",
                "cat crates/engine/*.rs",
                "sed -n 1,3p R*.md",
                "ls crates/*/src/*.rs",
                "ls crates/*/",
                "cd crates && grep -n x shell/src/*.rs",
                "awk 'NR==1' crates/engine/l*b.rs",
                // Quoted, the star is part of the pattern, not of a path.
                "grep -n 'x*' README.md",
            ]);
            repo.assert_asks(
                &[
                    "grep -n x *",
                    "ls *",
                    "cat s*/token",
                    "cat secrets/*",
                    "cat secret*/*",
                    "cat S*/tok*",
                    "grep -rn x s*",
                ],
                "restricted_path",
            );
            repo.assert_asks(
                &["cat ../*", "ls /tmp/*", "cat crates/../../*"],
                "outside_repository",
            );
            repo.assert_asks(
                &[
                    "cat crates/*.nothing",
                    "ls missing/*",
                    "ls .*",
                    "ls crates/.*",
                ],
                "unchecked_read",
            );
            for command in [
                "cat crates/**/*.rs",
                "cat crates/engine/lib.r?",
                "cat crates/engine/[l]*.rs",
                "cat crates/{engine,shell}/*",
                "cat crates/*~x",
                "cat crates/*^x",
                "cat crates/*#",
                "cat crates/é*",
                "grep x* README.md",
                "grep -n -e x* README.md",
                "sed -n *p README.md",
                "sed -n /x*/p README.md",
                "head -n * README.md",
                "echo *",
                "cd c* && ls",
                "c*t README.md",
                "git diff -- crates/*",
                "git log *.md",
                "git -C c* status",
                "date +*",
                "ls crates | grep x*",
                "ls $HOME/*",
                "ls ~/*",
            ] {
                assert_needs_approval(&repo.classify(command));
            }
        }

        #[test]
        fn a_file_pattern_cannot_reach_out_through_a_link_or_an_option() {
            let repo = checkout("pattern-escape");
            let outside = Repository::new("pattern-escape-outside");
            fs::write(outside.root.join("x"), "x").unwrap();
            fs::create_dir_all(repo.root.join("links")).unwrap();
            std::os::unix::fs::symlink(&outside.root, repo.root.join("links/out")).unwrap();
            repo.assert_asks(
                &["ls links/*", "cat links/*/x*", "grep -rn x links/*"],
                "outside_repository",
            );
            std::os::unix::fs::symlink(repo.root.join(".env"), repo.root.join("crates/plain"))
                .unwrap();
            repo.assert_asks(&["cat crates/pl*"], "restricted_path");
            // A file name that the program would read as an option.
            fs::create_dir_all(repo.root.join("odd")).unwrap();
            fs::write(repo.root.join("odd/-f.env"), "x").unwrap();
            assert_needs_approval(&repo.classify_in("grep x *", "odd"));
            assert!(runs_unasked(&repo.classify("wc -l odd/*")));
        }

        /// After `;` the rest runs even when `cd` failed, so its files must be
        /// fine in both folders.
        #[test]
        fn a_sequence_after_cd_is_checked_in_both_folders() {
            let repo = checkout("cd-sequence");
            let root = repo.root.to_string_lossy().into_owned();
            repo.assert_runs(&[
                &format!("cd {root} && grep -n x README.md | head -5; git status --short"),
                "cd crates && ls engine; echo done",
                "cd crates && pwd; ls",
            ]);
            fs::create_dir_all(repo.root.join("crates/up")).unwrap();
            repo.assert_asks(&["cd crates && ls; cat .env"], "restricted_path");
            repo.assert_asks(&["cd crates && ls; ls .."], "outside_repository");
            repo.assert_asks(&["cd crates && ls; grep -rn x ."], "restricted_path");
            assert_needs_approval(&repo.classify("cd missing && ls; ls"));
            assert_needs_approval(&repo.classify("cd crates && ls; rm x"));
            assert_needs_approval(&repo.classify("cd crates && cd engine; ls"));
        }

        /// The rules cannot see which files a `*` stands for, so a rule that
        /// limits the program keeps it asking.
        #[test]
        fn a_rule_that_limits_the_program_outranks_a_file_pattern() {
            let repo = checkout("pattern-rules");
            let classify = |rule: &str, command: &str| {
                let command_rules = vec![
                    crate::command_rules::CommandRule::parse(
                        rule,
                        crate::command_rules::RuleSource::User,
                    )
                    .unwrap(),
                ];
                CommandPolicy::new(Config {
                    command_rules,
                    ..Config::default()
                })
                .classify(command, &repo.root)
            };
            for rule in ["deny cat crates/engine/**", "ask cat *", "deny /bin/cat *"] {
                assert_needs_approval(&classify(rule, "cat crates/engine/*.rs"));
                assert_needs_approval(&classify(rule, "ls crates; cat crates/engine/*.rs"));
            }
            assert_needs_approval(&classify("ask ls *", "cat crates/engine/*.rs; ls crates"));
            assert_needs_approval(&classify("deny echo *", "echo ===; ls crates"));
            for rule in ["deny rm *", "allow cat *"] {
                assert!(runs_unasked(&classify(rule, "cat crates/engine/*.rs")));
            }
            assert_needs_approval(&classify("allow cat *", "cat secrets/*"));
        }

        #[test]
        fn a_line_of_equals_signs_is_a_heading() {
            let repo = Repository::new("heading");
            repo.assert_runs(&["ls crates; echo ===; pwd", "echo ====== ; ls crates"]);
            for command in [
                "echo =ls",
                "echo ==x",
                "grep === README.md",
                "=== x",
                "ls ===",
            ] {
                assert_needs_approval(&repo.classify(command));
            }
        }

        #[test]
        fn a_folder_search_leaves_out_what_it_excludes() {
            let repo = checkout("search-exclude");
            fs::create_dir_all(repo.root.join("crates/a/secrets")).unwrap();
            fs::write(repo.root.join("crates/a/secrets/c.txt"), "x").unwrap();
            fs::write(repo.root.join("crates/a/key.pem"), "x").unwrap();
            repo.assert_runs(&[
                "grep -rn x crates --exclude-dir=secrets --exclude=key.pem",
                "grep -rn x crates --exclude-dir=secrets --exclude='*.pem'",
                "grep -rn x crates --exclude-dir=secrets --include='*.rs'",
                "grep -rn x . --exclude-dir=secrets --exclude=.env --exclude=key.pem",
                "grep -rn x crates --exclude-dir=a",
            ]);
            repo.assert_asks(
                &[
                    "grep -rn x crates --exclude=key.pem",
                    "grep -rn x crates --exclude-dir=secrets",
                    // Matched by the exact name, as grep does.
                    "grep -rn x crates --exclude-dir=SECRETS --exclude=key.pem",
                    "grep -rn x crates --exclude-dir=a/secrets --exclude=key.pem",
                    "grep -rn x crates --exclude-dir=secrets/ --exclude=key.pem",
                    "grep -rn x crates --exclude-dir=secrets --exclude=ey.pem",
                    // Beside `--include`, grep may read the file again.
                    "grep -rn x crates --exclude-dir=secrets --exclude=key.pem --include='*.pem'",
                    // The folder it starts in is searched by some versions.
                    "grep -rn x secrets --exclude-dir=secrets",
                ],
                "restricted_path",
            );
        }

        #[test]
        fn a_search_names_the_protected_files_it_meets() {
            let repo = checkout("search-names");
            let meets = |command: &str| {
                CommandPolicy::new(Config::default())
                    .protected_files_a_search_meets(command, &repo.root, &repo.root)
            };
            let mut all = meets("grep -rn x . | head -5");
            all.sort();
            assert_eq!(all, [".env", "secrets/token"]);
            assert_eq!(meets("cd . && grep -rn x ."), meets("grep -rn x ."));
            assert_eq!(meets("grep -rn x . --exclude-dir=secrets"), [".env"]);
            for command in [
                "grep -rn x crates",
                // The file is named, so the model knows about it.
                "grep -rn x secrets",
                "grep -rn x .env",
                "cat .env",
                "cat s*/token",
                "grep -rn x . ; rm y",
                "grep -rn x ..",
                "npm test",
            ] {
                assert!(meets(command).is_empty(), "{command}");
            }
        }

        /// With `-e` the first word is a file as well, wherever `-e` stands.
        #[test]
        fn a_file_before_a_grep_pattern_option_is_checked() {
            let repo = Repository::new("grep-option");
            repo.assert_asks(
                &[
                    "grep .env -e TOKEN README.md",
                    "grep -r .env -e TOKEN README.md",
                    "grep secrets/token README.md -e x",
                ],
                "restricted_path",
            );
            repo.assert_runs(&["grep README.md -e TOKEN", "grep .env README.md"]);
        }

        /// A `;` inside a regex, or an escaped `/`, must not hide a command:
        /// the first of these wrote `out/p` without asking.
        #[test]
        fn a_sed_regex_cannot_hide_a_write() {
            let repo = Repository::new("sed-regex");
            for command in [
                r"sed -n '/a\/p;/w out/p' README.md",
                r#"sed -n "/a\/p;/w out/p" README.md"#,
                "sed -n '/[/p;/]/w out/p' README.md",
                "sed -n '/[]/]/w out/p' README.md",
                "sed -n '/[[:alpha:]/]/w out/p' README.md",
                "sed -n '/a/w out' README.md",
                "sed -n '1p;' README.md",
            ] {
                assert_needs_approval(&repo.classify(command));
            }
            repo.assert_runs(&[
                r"sed -n '/a\/b/p' README.md",
                "sed -n '/a;b/,/[a-z]x/p; 3p' README.md",
            ]);
        }

        #[test]
        fn a_folder_search_runs_when_it_reads_no_protected_file() {
            let repo = checkout("search");
            repo.assert_runs(&[
                "grep -rn fn crates",
                "grep -rn fn crates/ README.md | grep -v x | head -5",
                "grep -rn fn . --include='*.rs'",
                "grep -rn fn --include=lib.rs",
                "cd crates && grep -rn fn",
                "grep -rn fn crates --exclude-dir=target",
            ]);
            repo.assert_asks(
                &[
                    "grep -rn x .",
                    "grep -rn x",
                    "grep -rn x . --include='*.env'",
                    // `--exclude` first lets every other file in again.
                    "grep -rn x . --exclude=a --include='*.rs'",
                    "grep -rn x secrets",
                    "grep -rn x crates; grep -rn x .",
                ],
                "restricted_path",
            );
            repo.assert_asks(&["grep -rn x .."], "outside_repository");
            repo.assert_asks(&["grep -rn x missing"], "unchecked_read");
            for command in [
                "grep -Rn x crates",
                "grep -rn x crates --include='[a-z]*'",
                "grep -rn x crates -f patterns",
            ] {
                assert_needs_approval(&repo.classify(command));
            }
        }

        #[test]
        fn a_folder_search_sees_protected_files_at_any_depth() {
            let repo = checkout("search-depth");
            fs::create_dir_all(repo.root.join("crates/a/secrets/b")).unwrap();
            repo.assert_runs(&["grep -rn x crates"]);
            fs::write(repo.root.join("crates/a/secrets/b/c.rs"), "x").unwrap();
            repo.assert_asks(
                &["grep -rn x crates", "grep -rn x crates --include='*.rs'"],
                "restricted_path",
            );
            repo.assert_runs(&["grep -rn x crates --include='*.toml'"]);
        }

        #[test]
        fn git_diff_and_show_run_when_they_touch_no_protected_file() {
            let repo = checkout("git-contents");
            fs::write(repo.root.join("README.md"), "changed\n").unwrap();
            repo.assert_runs(&[
                "git diff",
                "git diff README.md",
                "git diff -U5 -- README.md crates",
                "git diff --cached",
                "git diff HEAD --stat",
                "git diff main..HEAD",
                "git status --short; echo ----; git diff --stat",
                "git diff | head -50",
                "cd crates && git diff ../README.md",
                "git -C crates diff",
                "git show",
                "git show HEAD",
                "git show --stat HEAD",
                "git show HEAD:README.md | head -5",
                "git show --format=%s HEAD -- crates",
            ]);
        }

        #[test]
        fn git_diff_and_show_ask_when_they_touch_a_protected_file() {
            let repo = checkout("git-protected");
            repo.git(&["add", "-f", ".env"]);
            repo.assert_asks(&["git diff --cached", "git diff HEAD"], "restricted_path");
            repo.assert_runs(&["git diff", "git diff --cached --stat"]);
            repo.commit("adds a protected file");
            repo.assert_asks(
                &[
                    "git show",
                    "git show HEAD",
                    "git diff HEAD~1",
                    "git diff HEAD~1..HEAD",
                    "cd crates && git show",
                    "git diff --stat -U3 HEAD~1",
                    "git show HEAD:.env",
                    "git show --stat HEAD:.env",
                    "git diff HEAD~1 -- .env",
                ],
                "restricted_path",
            );
            repo.assert_runs(&["git show HEAD -- README.md", "git show --stat"]);
            // Moved to an ordinary name, the old name still counts.
            repo.git(&["mv", ".env", "plain.txt"]);
            repo.assert_asks(&["git diff --cached"], "restricted_path");
            // The content by its bare id has no name to check.
            let content = repo.git(&["rev-parse", "HEAD:.env"]);
            repo.assert_asks(
                &[
                    &format!("git show {content}"),
                    &format!("git show --stat {content}"),
                    &format!("git diff {content} {content}"),
                ],
                "unchecked_read",
            );
            fs::write(repo.root.join(&content), "x").unwrap();
            repo.assert_asks(&[&format!("git show {content} --")], "unchecked_read");
        }

        #[test]
        fn a_merge_that_brings_a_protected_file_asks() {
            let repo = checkout("git-merge");
            repo.git(&["checkout", "-q", "-b", "side"]);
            repo.git(&["add", "-f", ".env"]);
            repo.commit("side");
            repo.git(&["checkout", "-q", "main"]);
            repo.git(&["merge", "-q", "--no-ff", "-m", "merge", "side"]);
            repo.assert_asks(&["git show"], "restricted_path");
        }

        #[test]
        fn git_diff_asks_when_its_files_cannot_be_known() {
            let plain = Repository::new("git-none");
            plain.assert_asks(&["git diff", "git diff README.md crates"], "unchecked_read");
            let repo = checkout("git-unknown");
            repo.assert_asks(&["git diff nowhere", "git show nowhere"], "unchecked_read");
            for command in [
                "git diff --ext-diff",
                "git show --textconv",
                "git diff --output=x",
                "git diff --submodule=diff",
                "git diff HEAD:README.md HEAD:README.md",
                "git log -p",
            ] {
                assert_needs_approval(&repo.classify(command));
            }
            // A program set in the configuration would run on the files.
            for (key, value) in [
                ("diff.external", "cat"),
                ("diff.pdf.textconv", "cat"),
                ("diff.submodule", "diff"),
            ] {
                repo.git(&["config", key, value]);
                repo.assert_asks(&["git diff", "git show"], "unchecked_read");
                repo.assert_runs(&["git diff --stat"]);
                repo.git(&["config", "--unset", key]);
            }
        }

        /// The opened folder may be part of a larger checkout.
        #[test]
        fn git_diff_asks_when_it_reaches_outside_the_opened_folder() {
            let repo = checkout("git-subfolder");
            fs::write(repo.root.join("README.md"), "changed\n").unwrap();
            let classify = |command: &str| {
                let folder = repo.root.join("crates");
                CommandPolicy::new(Config::default()).classify(command, &folder)
            };
            assert_eq!(
                classify("git diff").causes[0].as_str(),
                "outside_repository"
            );
            assert!(runs_unasked(&classify("git diff -- engine")));
        }

        // Spec 70: `;` sequences, `echo`, `/dev/null` redirects, git
        // listings, `git -C`, and named-file reads.

        #[test]
        fn the_motivating_sequences_run_unasked() {
            let repo = Repository::new("sequences");
            fs::write(repo.root.join("CHANGELOG.md"), "# Changelog\n").unwrap();
            for command in [
                "echo '=== CHANGELOG Unreleased ==='; sed -n '1,80p' CHANGELOG.md",
                "git log --oneline -20 2>/dev/null; echo \"---\"; git branch -a; echo \"---\"; git remote -v",
                "git worktree list --porcelain | head -30",
                "git rev-list --left-right --count main...HEAD",
                "git for-each-ref --sort=-committerdate '--format=%(refname:short)' refs/heads",
                "git rev-parse --abbrev-ref HEAD; git merge-base --is-ancestor main HEAD",
                "ls src | head",
                "ls src | tail -80",
                "pwd\nls -la\n",
                "echo done;",
            ] {
                let classification = repo.classify(command);
                assert!(
                    runs_unasked(&classification),
                    "{command}: {:?}",
                    classification.reasons
                );
            }
        }

        #[test]
        fn named_file_reads_inside_the_repository_run_unasked() {
            let repo = Repository::new("file-reads");
            fs::write(repo.root.join("notes.md"), "a\nb\n").unwrap();
            fs::create_dir_all(repo.root.join("src")).unwrap();
            fs::write(repo.root.join("src/lib.rs"), "").unwrap();
            for command in [
                "cat notes.md",
                "cat -n notes.md src/lib.rs",
                "head -n 5 notes.md",
                "head -20 notes.md",
                "tail -n3 notes.md",
                "wc -l notes.md",
                "sed -n '1,40p' notes.md",
                "sed -n '/^## /p;$p' notes.md",
                "sed -nE '3p' notes.md",
                "grep -n Status notes.md",
                "grep -c -e Status notes.md src/lib.rs",
                "grep -A 2 -B2 -m 1 TODO notes.md",
                "grep -nE '^## (Task|Status)' notes.md | head -20",
                "cd src && cat lib.rs",
            ] {
                let classification = repo.classify(command);
                assert!(
                    runs_unasked(&classification),
                    "{command}: {:?}",
                    classification.reasons
                );
            }
        }

        #[test]
        fn reads_outside_their_admitted_form_still_ask() {
            let repo = Repository::new("file-reads-refused");
            fs::write(repo.root.join("notes.md"), "a\n").unwrap();
            fs::create_dir_all(repo.root.join("secrets")).unwrap();
            fs::write(repo.root.join("secrets/key.txt"), "k\n").unwrap();
            fs::write(repo.root.join(".env"), "TOKEN=x\n").unwrap();
            for command in [
                // Restricted, or outside the repository.
                "cat .env",
                "sed -n 1p secrets/key.txt",
                "head -n 5 ../outside.txt",
                "cat /etc/hosts",
                "grep x notes.md .env",
                // Forms that are not plain reads of named files.
                "grep -r x .",
                "grep -R x src",
                "grep --include=*.md x notes.md",
                "grep -f patterns notes.md",
                "grep x",
                "cat",
                "sed -n 'w out' notes.md",
                "sed -n '1p;w out' notes.md",
                "sed -n '1e date' notes.md",
                "sed '1p' notes.md",
                "sed -i s/a/b/ notes.md",
                "tail -f notes.md",
                "tail -r notes.md",
                "cat notes.md > copy.md",
                "echo $HOME",
                "echo hi > f",
                "echo \"$(id)\"",
                // `cd` followed by `;`, where a failed `cd` runs the rest
                // elsewhere (requirement 2).
                "cd src; ls",
                "cd src && ls; ls ..",
                // Git listings outside their forms.
                "git branch -D old",
                "git branch new-branch",
                "git remote add x y",
                "git worktree add ../x",
                "git rev-parse --git-path x --output y",
                "git -C src show HEAD:lib.rs",
                "git -C src -C . status",
                "git status; rm x",
            ] {
                let classification = repo.classify(command);
                assert_needs_approval(&classification);
            }
        }

        /// Requirement 9: a form of a program spec 70 added that it does not
        /// admit is classified exactly as before spec 70, not as an unknown
        /// read-only program.
        #[test]
        fn an_unadmitted_form_of_a_new_program_is_judged_as_before() {
            for command in [
                "sed -i s/a/b/ notes.md",
                "grep -R x .",
                "git branch -D old",
                "cat",
            ] {
                assert_eq!(
                    read_only_verdict(command),
                    ReadOnlyVerdict::NotReadOnly,
                    "{command}"
                );
            }
        }

        #[test]
        fn git_dash_c_resolves_paths_against_its_directory() {
            let repo = Repository::new("git-dash-c");
            fs::create_dir_all(repo.root.join("sub/secrets")).unwrap();
            assert!(runs_unasked(&repo.classify("git -C src status --short")));
            assert!(runs_unasked(
                &repo.classify("git -C sub log --oneline -n 3")
            ));
            assert_needs_approval(&repo.classify("git -C sub log -- secrets"));
            assert_needs_approval(&repo.classify("git -C secrets status"));
        }

        #[test]
        fn is_low_risk_read_only_judges_the_whole_pipeline() {
            assert!(is_low_risk_read_only("git status | head -n 1"));
            assert!(is_low_risk_read_only("cd crates && ls"));
            assert!(!is_low_risk_read_only("git status | head -n 1 && rm x"));
        }
    }

    #[test]
    fn does_not_flag_paths_inside_root() {
        let root = Path::new("/Users/example/project");
        assert!(escaping_path_outside_root("cat src/main.rs", root, root).is_none());
        assert!(
            escaping_path_outside_root("cat /Users/example/project/src/main.rs", root, root)
                .is_none()
        );
        assert!(escaping_path_outside_root("git status --short", root, root).is_none());
    }

    /// Spec 109 D5: the writer hint list. Every entry is never offered
    /// **Approve for this session**; a check-only spelling of a formatter is
    /// not a writer.
    #[test]
    fn known_writers_are_source_writing_and_check_spellings_are_not() {
        for command in [
            "cargo fmt",
            "cargo fmt --all",
            "rustfmt src/lib.rs",
            "gofmt -w .",
            "goimports -w .",
            "prettier src",
            "biome format .",
            "black .",
            "isort .",
            "clang-format -i a.c",
            "swiftformat .",
            "dart format .",
            "npm run format",
            "npm run fmt",
            "npm run build",
            "yarn format",
            "pnpm format",
            "pnpm run format",
            "yarn run build",
            "bun run fmt",
            "cargo clippy --fix",
            "eslint --fix .",
            "prettier --write .",
            "cargo insta test --bless",
            "playwright test --update-snapshots",
            "rm -rf build",
            "rmdir build",
            "mv a b",
            "cp a b",
            "touch a",
            "mkdir a",
            "ln -s a b",
            "truncate -s 0 a",
            "tee a",
            "install -m 644 a b",
            "patch -p1",
            "unlink a",
            "git add .",
            "git rm a",
            "git mv a b",
            "git apply x.patch",
            "git restore a",
            "git stash",
            "git clean -n",
            "git am x.patch",
            "git cherry-pick abc",
            "git revert abc",
            "git tag v1",
            "sed -i s/a/b/ f",
            "perl -i -pe s/a/b/ f",
        ] {
            assert!(
                crate::command_policy::is_source_writing_command(command),
                "{command}"
            );
        }
        for command in [
            "cargo fmt --all -- --check",
            "prettier --check .",
            "black --check .",
            "rustfmt --check src/lib.rs",
            "cargo test",
            "stack test",
            "go test ./...",
            "sed s/a/b/ f",
            "rmx",
            "cargo build --dry-run",
        ] {
            assert!(
                !crate::command_policy::is_source_writing_command(command),
                "{command}"
            );
        }
    }

    /// The reason is shown as plain text, so a setting's name is quoted with
    /// typographic quotes rather than asterisks, which would show literally.
    #[test]
    fn a_setting_cause_quotes_the_setting_name() {
        let cause = |source: Option<&str>| ApprovalCause::Setting {
            key: "require_approval_for_risky_commands".to_string(),
            source: source.map(str::to_string),
        };
        assert_eq!(
            cause(Some("default")).plain_words(),
            "Asks first: “Ask before test, build and lint commands” is on (set by default)"
        );
        assert_eq!(
            cause(None).plain_words(),
            "Asks first: “Ask before test, build and lint commands” is on"
        );
    }
}
