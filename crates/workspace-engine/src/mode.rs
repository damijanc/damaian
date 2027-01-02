use crate::chat::ToolAction;
use crate::command_policy::{CommandClassification, command_access_permits};
use crate::config::CommandAccess;
use crate::profile::ProfileCapabilities;
use serde::{Deserialize, Serialize};

/// A session's working mode. Bounds what the model can do this turn,
/// structurally rather than by instruction — `mode_permits` is the single
/// place mode and tool identity are crossed; every enforcement layer calls
/// through it rather than re-implementing any part of the matrix
/// (`proposal.md` §5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionMode {
    Ask,
    Plan,
    Code,
    Review,
}

impl SessionMode {
    /// The wire form embedded in a hand-built session-log JSON payload,
    /// matching `CommandRisk::as_str()`'s convention (`command_policy.rs`).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Plan => "plan",
            Self::Code => "code",
            Self::Review => "review",
        }
    }

    /// The inverse of [`Self::as_str`]. `None` for anything else, so a caller
    /// must reject an unknown value rather than default it to a mode.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "ask" => Some(Self::Ask),
            "plan" => Some(Self::Plan),
            "code" => Some(Self::Code),
            "review" => Some(Self::Review),
            _ => None,
        }
    }

    /// The name a person reads, as the mode control labels it.
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Ask => "Ask",
            Self::Plan => "Plan",
            Self::Code => "Code",
            Self::Review => "Review",
        }
    }
}

/// The result of asking whether a mode permits an action. `Refused` names
/// both the mode that blocked it and the most permissive mode that would
/// allow it, so a refusal message never has to re-derive that pairing from
/// the matrix itself (`proposal.md` §5.6).
///
/// For `run_command`, `allowed_in` on a refusal is the most permissive mode
/// that allows *this command's classification* — not the most permissive
/// mode for `run_command` in general. A mutating command's `allowed_in` is
/// always `Code`, even though Plan would allow a read-only command; this is
/// the classification-dependent nature of that row, not an approximation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Permission {
    Allowed,
    Refused {
        blocked_by: SessionMode,
        allowed_in: SessionMode,
    },
    /// The mode allows the action and the resolved profile capabilities do
    /// not (spec 31). Switching mode cannot help, so it names no mode.
    RefusedByProfile {
        limit: ProfileLimit,
    },
}

/// The one capability setting that refused an action. It names the resolved
/// value, not the profile, because user, repository or admin config can
/// narrow the same key (spec 31 Task 5, deviation 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProfileLimit {
    FileEdits,
    CommandAccess(CommandAccess),
    BrowserDiagnostics,
    MutatingMcpTools,
    McpDisabled,
    RemoteWrites,
}

impl ProfileLimit {
    pub(crate) fn setting(self) -> String {
        match self {
            Self::FileEdits => "allow_file_edits=false".to_string(),
            Self::CommandAccess(access) => format!("command_access={}", access.as_str()),
            Self::BrowserDiagnostics => "allow_browser_diagnostics=false".to_string(),
            Self::MutatingMcpTools => "allow_mutating_mcp_tools=false".to_string(),
            Self::McpDisabled => "mcp_enabled=false".to_string(),
            Self::RemoteWrites => "allow_remote_writes=false".to_string(),
        }
    }
}

impl Permission {
    pub(crate) fn is_allowed(&self) -> bool {
        matches!(self, Permission::Allowed)
    }
}

/// The one wording every Layer 3 refusal point uses (`proposal.md` §5.6:
/// "which mode blocked it and what mode would allow it"), so nine call sites
/// cannot drift into nine phrasings. A profile refusal names its setting and
/// says the mode is not the cause (spec 31 `context.md` §5), so the user is
/// not sent to switch modes for nothing. Only ever called on a refusal, so an
/// `Allowed` here is a caller bug, and it panics rather than inventing a
/// message for it.
pub(crate) fn refusal_message(refused: Permission) -> String {
    match refused {
        Permission::Refused {
            blocked_by,
            allowed_in,
        } => format!(
            "Refused: {} mode does not allow this. Switch to {} mode to allow it.",
            blocked_by.label(),
            allowed_in.label()
        ),
        Permission::RefusedByProfile { limit } => format!(
            "Refused: the permission profile does not allow this ({}). \
             Switching mode will not allow it.",
            limit.setting()
        ),
        Permission::Allowed => unreachable!("refusal_message called on an allowed permission"),
    }
}

/// `profile ∩ mode` (spec 31 `context.md` §5): the mode first, then the
/// profile, and the first refusal wins. Every refusal point calls this, or
/// `profile_permits` alone where there is no session to read a mode from.
pub(crate) fn permits(
    mode: SessionMode,
    capabilities: &ProfileCapabilities,
    action: &ToolAction,
    command: Option<&CommandClassification>,
    mcp_tool_read_only: Option<bool>,
) -> Permission {
    match mode_permits(mode, action, command, mcp_tool_read_only) {
        Permission::Allowed => profile_permits(capabilities, action, command),
        refused => refused,
    }
}

/// The profile axis alone: the resolved capability keys crossed with the tool
/// class. Commands use spec 31 Task 4's `command_access_permits`, not the
/// classification's `blocked`, which also means the blocklist, a local policy
/// verdict that keeps its own blocked-proposal path. Every variant is named,
/// so a new tool class has to be placed here.
///
/// It takes no read-only claim: a server's `readOnlyHint` is its own assertion
/// and must not carry a call past the user's profile (spec 33 D1). Only the
/// mode layer reads the claim, and only to decide what is offered.
pub(crate) fn profile_permits(
    capabilities: &ProfileCapabilities,
    action: &ToolAction,
    command: Option<&CommandClassification>,
) -> Permission {
    let limit = match action {
        ToolAction::ReadFile { .. }
        | ToolAction::ListDirectory { .. }
        | ToolAction::SearchContent { .. }
        | ToolAction::SearchCodebase { .. }
        | ToolAction::ReadGitStatus { .. }
        | ToolAction::ReadGitDiff { .. }
        | ToolAction::ListWorktrees { .. }
        | ToolAction::ReadGitLog { .. }
        | ToolAction::ProposePlan(_)
        | ToolAction::CompleteStep
        // No capability key covers asking or note-taking: neither reads
        // repository state, writes anything outside the session log, nor
        // authorises anything.
        | ToolAction::AskUser(_)
        | ToolAction::TurnNotes { .. }
        | ToolAction::ProposeMemory { .. }
        // Spec 124: a note about the code authorises nothing either.
        | ToolAction::SaveCodeNote(_)
        | ToolAction::OpenCodeNote(_)
        // Spec 125: a working memory authorises nothing either.
        | ToolAction::SaveMemory(_)
        | ToolAction::OpenMemory(_)
        // Spec 126: reading the terminal changes nothing in the project.
        | ToolAction::TerminalRead(_)
        // Spec 122: nor does a setup, whose commands each keep their approval.
        | ToolAction::ProposeSetup(_)
        | ToolAction::SelectTests(_)
        // Spec 118 §5.4: loading a skill reads text the user enabled; it
        // grants nothing, so no capability key covers it.
        | ToolAction::UseSkill { .. } => None,
        // Spec 51: no capability key covers a fetch. Mode is the gate (Code
        // only), and the host allowlist is the user's, already folded into the
        // effective config — a profile may remove the tool by leaving Code, not
        // by deciding which hosts are reachable.
        ToolAction::FetchUrl { .. } => None,
        // Spec 37 D7: pushing and publishing are writes to someone else's
        // server. Proposing one is withheld where neither could be approved.
        ToolAction::ProposePullRequest(_) => {
            (!capabilities.allow_remote_writes).then_some(ProfileLimit::RemoteWrites)
        }
        ToolAction::ProposePatch(_) | ToolAction::EditFile { .. } => {
            (!capabilities.allow_file_edits).then_some(ProfileLimit::FileEdits)
        }
        ToolAction::Command(_) => {
            let classification = command.expect(
                "profile_permits called with ToolAction::Command and no \
                 CommandClassification",
            );
            (!command_access_permits(capabilities.command_access, classification))
                .then_some(ProfileLimit::CommandAccess(capabilities.command_access))
        }
        ToolAction::WebDiagnostic(_) => {
            (!capabilities.allow_browser_diagnostics).then_some(ProfileLimit::BrowserDiagnostics)
        }
        // Spec 33 §5.1: searching reveals tool names only, and only a
        // profile with MCP on may reach them; whether a found tool may then be
        // *called* is the `McpCall` arm's decision, unchanged.
        ToolAction::McpToolSearch { .. } => {
            (!capabilities.mcp_enabled).then_some(ProfileLimit::McpDisabled)
        }
        ToolAction::McpCall { .. } => {
            if !capabilities.mcp_enabled {
                Some(ProfileLimit::McpDisabled)
            } else if !capabilities.allow_mutating_mcp_tools {
                // Spec 33 D1: refused whatever the server claims about the tool.
                Some(ProfileLimit::MutatingMcpTools)
            } else {
                None
            }
        }
    };
    limit.map_or(Permission::Allowed, |limit| Permission::RefusedByProfile {
        limit,
    })
}

/// The permission matrix from `proposal.md` §5.1, extended per
/// `context.md` §1 for the tools added since the flat spec was written. The
/// single place mode and tool identity are crossed — every other layer
/// (Layer 1's tool-list filtering, Layer 2's envelope omission, Layer 3's
/// per-action refusal) calls this rather than re-implementing any part of
/// it.
///
/// `command` must be `Some` for a `ToolAction::Command` — every call site
/// must classify the command before asking whether the mode permits it, so
/// this panics rather than silently defaulting when it is `None`. Every
/// other variant ignores `command`.
///
/// Plan and Review allow a command only when it is `Low` risk, needs no
/// approval, *and* `is_low_risk_read_only` accepts its text. The first two
/// fields are not enough on their own. `classify_pattern` gives an
/// allowlisted command (say `npm run build`) the same `risk: Low,
/// requires_approval: false` as `git status`, because that is how the
/// allowlist skips the approval prompt. Reading only those two fields would
/// let `command_allowlist` widen a mode, which `proposal.md` §5.3 forbids
/// (`context.md` §5). So do not drop the third check to "simplify" this.
///
/// `mcp_tool_read_only` is the server's `annotations.readOnlyHint` for a
/// `ToolAction::McpCall`'s specific tool (`McpRuntime::tool_read_only_hint`).
/// Only `Some(true)` widens the call beyond Code — `Some(false)` and `None`
/// (no claim made) both stay mutation-class, the same "silence is not a
/// green light" posture spec 49 used for cache reporting (`context.md` §2).
/// Every other variant ignores it.
pub(crate) fn mode_permits(
    mode: SessionMode,
    action: &ToolAction,
    command: Option<&CommandClassification>,
    mcp_tool_read_only: Option<bool>,
) -> Permission {
    use SessionMode::*;

    match action {
        ToolAction::ReadFile { .. }
        | ToolAction::ListDirectory { .. }
        | ToolAction::SearchContent { .. }
        | ToolAction::SearchCodebase { .. }
        | ToolAction::ReadGitStatus { .. }
        | ToolAction::ReadGitDiff { .. }
        | ToolAction::ListWorktrees { .. }
        | ToolAction::ReadGitLog { .. } => Permission::Allowed,

        // Spec 50: asking is allowed in every mode. Whether anyone can answer
        // narrows the offer in `chat.rs`; it never widens a mode.
        // Spec 65: writing notes is allowed in every mode, beside the reads it
        // records findings from. It writes only the turn's own notes.
        // Spec 33 §5.1: a search calls no MCP tool, so it is allowed in every
        // mode; the found tool still meets the `McpCall` row when called.
        ToolAction::AskUser(_)
        | ToolAction::TurnNotes { .. }
        | ToolAction::ProposeMemory { .. }
        // Spec 124 D6: questions about how something works are mostly asked in
        // Ask mode, and a note changes nothing in the project.
        | ToolAction::SaveCodeNote(_)
        | ToolAction::OpenCodeNote(_)
        // Spec 125: saving or opening what the user said changes nothing in the project.
        | ToolAction::SaveMemory(_)
        | ToolAction::OpenMemory(_)
        // Spec 126 requirement 15: read-only, so in every mode.
        | ToolAction::TerminalRead(_)
        | ToolAction::McpToolSearch { .. }
        // Spec 118 §5.4: `use_skill` only reads a skill's text or one bundled
        // file inside the package; it is allowed in every mode, like
        // `mcp_tool_search`.
        | ToolAction::UseSkill { .. } => Permission::Allowed,

        // Spec 122: a setup and the choice of tests are for checking a change,
        // which only Code makes.
        ToolAction::ProposePatch(_)
        | ToolAction::EditFile { .. }
        | ToolAction::ProposeSetup(_)
        | ToolAction::SelectTests(_) => {
            if mode == Code {
                Permission::Allowed
            } else {
                Permission::Refused {
                    blocked_by: mode,
                    allowed_in: Code,
                }
            }
        }

        // Spec 51 §5.3: a fetch chooses what leaves the machine, so it is as
        // side-effecting as a command. Code is the only mode where a request
        // could be approved; a pre-approved host does not widen that, because
        // the tool's own offer is filtered through this same answer.
        // Spec 37 D15: a pull request is proposed only where its push and
        // publication could be approved, which is Code.
        ToolAction::FetchUrl { .. } | ToolAction::ProposePullRequest(_) => {
            if mode == Code {
                Permission::Allowed
            } else {
                Permission::Refused {
                    blocked_by: mode,
                    allowed_in: Code,
                }
            }
        }

        ToolAction::ProposePlan(_) | ToolAction::CompleteStep => match mode {
            Plan | Code => Permission::Allowed,
            Ask | Review => Permission::Refused {
                blocked_by: mode,
                allowed_in: Plan,
            },
        },

        ToolAction::Command(_) => {
            let classification = command.expect(
                "mode_permits called with ToolAction::Command and no \
                 CommandClassification — every Command call site must \
                 classify the command before asking whether the mode \
                 permits it",
            );
            let read_only_no_approval = classification.is_read_only_without_approval();
            match mode {
                Ask => Permission::Refused {
                    blocked_by: Ask,
                    allowed_in: Plan,
                },
                Code => Permission::Allowed,
                Plan | Review if read_only_no_approval => Permission::Allowed,
                Plan | Review => Permission::Refused {
                    blocked_by: mode,
                    allowed_in: Code,
                },
            }
        }

        ToolAction::WebDiagnostic(_) => match mode {
            Code | Review => Permission::Allowed,
            Ask | Plan => Permission::Refused {
                blocked_by: mode,
                allowed_in: Code,
            },
        },

        ToolAction::McpCall { .. } => {
            if mcp_tool_read_only == Some(true) || mode == Code {
                Permission::Allowed
            } else {
                Permission::Refused {
                    blocked_by: mode,
                    allowed_in: Code,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::chat::{CommandRequest, ToolAction};
    use crate::command_policy::{CommandClassification, CommandRisk};
    use crate::config::{CommandAccess, Config, ConfigScope};
    use crate::edit::GeneratedEdit;
    use crate::mode::{
        Permission, ProfileLimit, SessionMode, mode_permits, permits, refusal_message,
    };
    use crate::profile::ProfileId;
    use crate::web_diagnostics::{WebDiagnosticCall, WebDiagnosticKind};

    fn read_only_command() -> CommandClassification {
        CommandClassification {
            command: "git status".to_string(),
            risk: CommandRisk::Low,
            blocked: false,
            requires_approval: false,
            reasons: vec![],
            causes: vec![],
            expected_effects: String::new(),
            may_use_network: false,
            rule: None,
        }
    }

    fn approval_required_command() -> CommandClassification {
        CommandClassification {
            command: "npm install".to_string(),
            risk: CommandRisk::Medium,
            blocked: false,
            requires_approval: true,
            reasons: vec![],
            causes: vec![],
            expected_effects: String::new(),
            may_use_network: true,
            rule: None,
        }
    }

    /// The desktop shell's mode endpoint parses what `session_json` wrote,
    /// so a mode that cannot read its own wire form back is unselectable.
    #[test]
    fn session_mode_parses_its_own_as_str_output_for_all_four_modes() {
        for mode in [
            SessionMode::Ask,
            SessionMode::Plan,
            SessionMode::Code,
            SessionMode::Review,
        ] {
            assert_eq!(SessionMode::parse(mode.as_str()), Some(mode));
        }
        assert_eq!(SessionMode::parse("sideways"), None);
        assert_eq!(SessionMode::parse("Code"), None);
    }

    /// The work package's primary artifact per `proposal.md` §6, extended by
    /// spec 31 Task 5: every mode × the four built-in profiles × every tool
    /// class. Each class has a mode row (spec 20 `proposal.md` §5.1 plus
    /// `context.md` §1's extension) and a profile row (spec 31 `context.md`
    /// §3). `permits` allows exactly where both rows allow, and when the mode
    /// refuses, the mode is the one named.
    #[test]
    fn the_permission_matrix_matches_the_spec_table() {
        use SessionMode::*;
        const T: bool = true;
        const F: bool = false;
        let modes = [Ask, Plan, Code, Review];
        let profiles = [
            ProfileId::ReadOnly,
            ProfileId::SafeLocal,
            ProfileId::Full,
            ProfileId::OfflinePrivate,
        ];
        // The real overlays at the real scope, not a hand-copied table.
        let capabilities_of = |profile: &ProfileId| {
            let mut config = Config::default();
            let (overlay, refused) = profile.overlay(&config.data_dir).unwrap();
            assert!(refused.is_empty());
            config.apply_overlay_scoped(overlay, ConfigScope::Profile);
            config.profile_capabilities()
        };
        let command = |text: &str| {
            ToolAction::Command(CommandRequest {
                command: text.into(),
                reason: String::new(),
                working_directory: None,
            })
        };
        let mcp = || ToolAction::McpCall {
            server_id: "sentry".into(),
            tool_name: "search_issues".into(),
            arguments_json: "{}".into(),
        };
        let git_status = read_only_command();
        let touch = CommandClassification {
            command: "touch x".to_string(),
            risk: CommandRisk::Medium,
            requires_approval: true,
            ..read_only_command()
        };
        let curl = CommandClassification {
            command: "curl example.com".to_string(),
            risk: CommandRisk::High,
            requires_approval: true,
            may_use_network: true,
            ..read_only_command()
        };

        // (action, classification, MCP hint,
        //  allowed in [Ask, Plan, Code, Review],
        //  allowed under [read_only, safe_local, full, offline_private])
        #[allow(clippy::type_complexity)]
        let rows: Vec<(
            ToolAction,
            Option<&CommandClassification>,
            Option<bool>,
            [bool; 4],
            [bool; 4],
        )> = vec![
            (
                ToolAction::ReadFile {
                    path: "x".into(),
                    range: None,
                    worktree: None,
                },
                None,
                None,
                [T, T, T, T],
                [T, T, T, T],
            ),
            (
                ToolAction::ListDirectory {
                    dir: None,
                    depth: None,
                    worktree: None,
                },
                None,
                None,
                [T, T, T, T],
                [T, T, T, T],
            ),
            (
                ToolAction::SearchContent {
                    pattern: "x".into(),
                    path_glob: None,
                    max_matches: None,
                    worktree: None,
                },
                None,
                None,
                [T, T, T, T],
                [T, T, T, T],
            ),
            (
                ToolAction::SearchCodebase {
                    query: "x".into(),
                    semantic: false,
                    limit: 8,
                },
                None,
                None,
                [T, T, T, T],
                [T, T, T, T],
            ),
            (
                ToolAction::ReadGitStatus { worktree: None },
                None,
                None,
                [T, T, T, T],
                [T, T, T, T],
            ),
            (
                ToolAction::ReadGitDiff {
                    staged: false,
                    worktree: None,
                    paths: Vec::new(),
                    stat: false,
                    base: None,
                },
                None,
                None,
                [T, T, T, T],
                [T, T, T, T],
            ),
            (
                ToolAction::ListWorktrees { base: None },
                None,
                None,
                [T, T, T, T],
                [T, T, T, T],
            ),
            (
                ToolAction::ReadGitLog {
                    worktree: None,
                    base: None,
                    max_count: None,
                },
                None,
                None,
                [T, T, T, T],
                [T, T, T, T],
            ),
            (
                ToolAction::ProposePatch(GeneratedEdit {
                    summary: "x".into(),
                    changes: vec![],
                }),
                None,
                None,
                [F, F, T, F],
                [F, T, T, T],
            ),
            (
                ToolAction::EditFile {
                    summary: "x".into(),
                    edits: vec![],
                },
                None,
                None,
                [F, F, T, F],
                [F, T, T, T],
            ),
            // Deviation 7: no capability key covers planning.
            (
                ToolAction::ProposePlan(vec![]),
                None,
                None,
                [F, T, T, F],
                [T, T, T, T],
            ),
            (
                ToolAction::CompleteStep,
                None,
                None,
                [F, T, T, F],
                [T, T, T, T],
            ),
            // Spec 50: asking is offered in every mode and under every
            // profile. Whether a user is present narrows the offer in
            // `chat.rs`, never here.
            (
                ToolAction::AskUser(crate::clarification::AskUserInput {
                    question: "x".into(),
                    options: vec!["a".into(), "b".into()],
                    allow_free_text: false,
                }),
                None,
                None,
                [T, T, T, T],
                [T, T, T, T],
            ),
            // Spec 51: a fetch is Code only, like a side-effecting command —
            // and no capability key covers it, so every profile allows it in
            // Code. The host allowlist is the user's, not the profile's.
            (
                ToolAction::FetchUrl {
                    url: "https://docs.rs/".into(),
                },
                None,
                None,
                [F, F, T, F],
                [T, T, T, T],
            ),
            // Spec 37 D7/D15: proposing a pull request is Code only, and only
            // Full keeps `allow_remote_writes` on.
            (
                ToolAction::ProposePullRequest(crate::chat::PullRequestProposalInput {
                    title: "x".into(),
                    summary: "y".into(),
                    base: None,
                    issues: None,
                    draft: true,
                }),
                None,
                None,
                [F, F, T, F],
                [F, F, T, F],
            ),
            (
                command("git status"),
                Some(&git_status),
                None,
                [F, T, T, T],
                [F, T, T, T],
            ),
            (
                command("touch x"),
                Some(&touch),
                None,
                [F, F, T, F],
                [F, T, T, T],
            ),
            (
                command("curl example.com"),
                Some(&curl),
                None,
                [F, F, T, F],
                [F, F, T, F],
            ),
            (
                ToolAction::WebDiagnostic(WebDiagnosticCall {
                    kind: WebDiagnosticKind::Inspect,
                    url: "http://localhost".into(),
                    arguments_json: "{}".into(),
                    session_id: None,
                    task_id: None,
                }),
                None,
                None,
                [F, F, T, T],
                [F, T, T, F],
            ),
            // Offline private turns MCP off altogether. Spec 33 D1: a
            // read-only claim widens the mode axis only, never the profile.
            (mcp(), None, Some(true), [T, T, T, T], [F, T, T, F]),
            (mcp(), None, Some(false), [F, F, T, F], [F, T, T, F]),
            (mcp(), None, None, [F, F, T, F], [F, T, T, F]),
        ];

        for (action, classification, hint, mode_row, profile_row) in &rows {
            for (mode, mode_allows) in modes.iter().zip(mode_row) {
                let mode_only = mode_permits(*mode, action, *classification, *hint);
                assert_eq!(
                    mode_only.is_allowed(),
                    *mode_allows,
                    "{mode:?} on {action:?} {hint:?}"
                );
                for (profile, profile_allows) in profiles.iter().zip(profile_row) {
                    let permission = permits(
                        *mode,
                        &capabilities_of(profile),
                        action,
                        *classification,
                        *hint,
                    );
                    let context =
                        format!("{mode:?} under {} on {action:?} {hint:?}", profile.as_str());
                    match (mode_allows, profile_allows) {
                        (true, true) => assert_eq!(permission, Permission::Allowed, "{context}"),
                        (true, false) => assert!(
                            matches!(permission, Permission::RefusedByProfile { .. }),
                            "{context}: {permission:?}"
                        ),
                        // The mode is asked first, so it is the axis named.
                        (false, _) => assert_eq!(permission, mode_only, "{context}"),
                    }
                    if *profile == ProfileId::Full {
                        assert_eq!(permission, mode_only, "Full changes nothing: {context}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_profile_refusal_names_the_setting_and_says_mode_will_not_help() {
        let message = refusal_message(Permission::RefusedByProfile {
            limit: ProfileLimit::FileEdits,
        });
        assert_eq!(
            message,
            "Refused: the permission profile does not allow this (allow_file_edits=false). \
             Switching mode will not allow it."
        );
        let message = refusal_message(Permission::RefusedByProfile {
            limit: ProfileLimit::CommandAccess(CommandAccess::Local),
        });
        assert!(message.contains("(command_access=local)"), "{message}");
        assert!(!message.contains(" mode does not"), "{message}");
    }

    /// Each limit names the key that refused, so a refusal can be traced to
    /// one setting.
    #[test]
    fn each_profile_limit_names_its_own_key() {
        let names = [
            (ProfileLimit::FileEdits, "allow_file_edits=false"),
            (
                ProfileLimit::CommandAccess(CommandAccess::None),
                "command_access=none",
            ),
            (
                ProfileLimit::BrowserDiagnostics,
                "allow_browser_diagnostics=false",
            ),
            (
                ProfileLimit::MutatingMcpTools,
                "allow_mutating_mcp_tools=false",
            ),
            (ProfileLimit::McpDisabled, "mcp_enabled=false"),
        ];
        for (limit, setting) in names {
            assert!(
                refusal_message(Permission::RefusedByProfile { limit })
                    .contains(&format!("({setting})")),
                "{limit:?}"
            );
        }
    }

    /// Silence is not a green light (`context.md` §2, the same posture spec
    /// 49 used for cache reporting): a server that made no read-only claim
    /// stays mutation-class, not "assume safe."
    #[test]
    fn an_mcp_call_with_no_read_only_signal_is_treated_as_mutation_class() {
        let action = ToolAction::McpCall {
            server_id: "sentry".into(),
            tool_name: "search_issues".into(),
            arguments_json: "{}".into(),
        };
        assert!(!mode_permits(SessionMode::Ask, &action, None, None).is_allowed());
        assert!(!mode_permits(SessionMode::Plan, &action, None, None).is_allowed());
        assert!(!mode_permits(SessionMode::Review, &action, None, None).is_allowed());
        assert!(mode_permits(SessionMode::Code, &action, None, None).is_allowed());
    }

    #[test]
    fn ask_offers_no_commands_at_all_not_even_read_only_ones() {
        let action = ToolAction::Command(CommandRequest {
            command: "git status".into(),
            reason: String::new(),
            working_directory: None,
        });
        assert!(
            !mode_permits(SessionMode::Ask, &action, Some(&read_only_command()), None).is_allowed()
        );
    }

    #[test]
    fn plan_permits_a_read_only_command_that_needs_no_approval() {
        let action = ToolAction::Command(CommandRequest {
            command: "git status".into(),
            reason: String::new(),
            working_directory: None,
        });
        assert!(
            mode_permits(SessionMode::Plan, &action, Some(&read_only_command()), None).is_allowed()
        );
    }

    /// §5.3's sharpest case: a command that would need approval is refused
    /// outright in Plan, never turned into an approval card.
    #[test]
    fn plan_refuses_a_command_that_would_require_approval_even_if_low_risk() {
        let mut classification = read_only_command();
        classification.requires_approval = true;
        let action = ToolAction::Command(CommandRequest {
            command: "git status".into(),
            reason: String::new(),
            working_directory: None,
        });
        assert!(
            !mode_permits(SessionMode::Plan, &action, Some(&classification), None).is_allowed()
        );
    }

    /// Spec 64 requirement 8: Plan and Review use the tightened read-only
    /// definition, because they read the same classification.
    #[test]
    fn plan_and_review_refuse_commands_the_read_only_boundary_refuses() {
        let policy = crate::command_policy::CommandPolicy::new(crate::config::Config::default());
        let root = std::path::Path::new("/Users/example/project");
        let permits = |mode: SessionMode, command: &str| {
            let action = ToolAction::Command(CommandRequest {
                command: command.into(),
                reason: String::new(),
                working_directory: None,
            });
            let classification = policy.classify(command, root);
            mode_permits(mode, &action, Some(&classification), None).is_allowed()
        };
        for mode in [SessionMode::Plan, SessionMode::Review] {
            for command in [
                "git diff --output=README.md",
                "git log --output=x",
                "ls $HOME/.ssh",
                "git show HEAD:.env",
                "git -C /tmp status",
                // Nothing says which files these cover here: the folder is not
                // a checkout (spec 64 §5.8).
                "git diff",
                "git show HEAD",
                "git log -p",
            ] {
                assert!(!permits(mode, command), "{mode:?} ran {command}");
            }
            assert!(permits(mode, "git log --oneline -n 5"), "{mode:?}");
        }
    }

    #[test]
    fn plan_refuses_a_mutating_command() {
        let action = ToolAction::Command(CommandRequest {
            command: "npm install".into(),
            reason: String::new(),
            working_directory: None,
        });
        assert!(
            !mode_permits(
                SessionMode::Plan,
                &action,
                Some(&approval_required_command()),
                None
            )
            .is_allowed()
        );
    }

    #[test]
    fn code_permits_any_command_classification() {
        let action = ToolAction::Command(CommandRequest {
            command: "npm install".into(),
            reason: String::new(),
            working_directory: None,
        });
        assert!(
            mode_permits(
                SessionMode::Code,
                &action,
                Some(&approval_required_command()),
                None
            )
            .is_allowed()
        );
    }

    #[test]
    fn review_permits_a_read_only_command_but_not_a_mutating_one() {
        let read = ToolAction::Command(CommandRequest {
            command: "git status".into(),
            reason: String::new(),
            working_directory: None,
        });
        let mutate = ToolAction::Command(CommandRequest {
            command: "npm install".into(),
            reason: String::new(),
            working_directory: None,
        });
        assert!(
            mode_permits(SessionMode::Review, &read, Some(&read_only_command()), None).is_allowed()
        );
        assert!(
            !mode_permits(
                SessionMode::Review,
                &mutate,
                Some(&approval_required_command()),
                None
            )
            .is_allowed()
        );
    }

    /// Exactly what `classify_pattern`'s allowlist branch returns for an
    /// allowlisted `npm run build` under the default configuration — the
    /// same `risk`/`requires_approval` as a genuinely read-only command,
    /// which is why those two fields alone cannot decide Plan/Review.
    fn allowlisted_mutating_command() -> CommandClassification {
        CommandClassification {
            command: "npm run build".to_string(),
            risk: CommandRisk::Low,
            blocked: false,
            requires_approval: false,
            reasons: vec!["Command matches configured allowlist".to_string()],
            causes: vec![],
            expected_effects: "Configured safe command".to_string(),
            may_use_network: false,
            rule: None,
        }
    }

    /// `proposal.md` §5.3: `command_allowlist` does not widen a mode.
    #[test]
    fn an_allowlisted_mutating_command_is_still_refused_in_plan() {
        let action = ToolAction::Command(CommandRequest {
            command: "npm run build".into(),
            reason: String::new(),
            working_directory: None,
        });
        assert_eq!(
            mode_permits(
                SessionMode::Plan,
                &action,
                Some(&allowlisted_mutating_command()),
                None
            ),
            Permission::Refused {
                blocked_by: SessionMode::Plan,
                allowed_in: SessionMode::Code,
            }
        );
    }

    #[test]
    fn an_allowlisted_mutating_command_is_still_refused_in_review() {
        let action = ToolAction::Command(CommandRequest {
            command: "npm run build".into(),
            reason: String::new(),
            working_directory: None,
        });
        assert_eq!(
            mode_permits(
                SessionMode::Review,
                &action,
                Some(&allowlisted_mutating_command()),
                None
            ),
            Permission::Refused {
                blocked_by: SessionMode::Review,
                allowed_in: SessionMode::Code,
            }
        );
    }

    /// Compile-time only: `mode_permits` reads this predicate directly, so it
    /// must stay visible to this module.
    #[test]
    fn is_low_risk_read_only_is_visible_to_mode_rs() {
        assert!(crate::command_policy::is_low_risk_read_only("git status"));
        assert!(!crate::command_policy::is_low_risk_read_only(
            "npm run build"
        ));
    }

    /// A refusal names both the mode that blocked the action and the mode
    /// that would allow it (`proposal.md` §5.6), so the UI never has to
    /// re-derive that pairing from the matrix itself.
    #[test]
    fn a_refusal_names_the_blocking_mode_and_the_permitting_mode() {
        let action = ToolAction::ProposePatch(GeneratedEdit {
            summary: "x".into(),
            changes: vec![],
        });
        let Permission::Refused {
            blocked_by,
            allowed_in,
        } = mode_permits(SessionMode::Ask, &action, None, None)
        else {
            panic!("expected a refusal");
        };
        assert_eq!(blocked_by, SessionMode::Ask);
        assert_eq!(allowed_in, SessionMode::Code);
    }

    #[test]
    fn a_refusal_message_names_both_modes_in_the_words_a_person_reads() {
        let message = refusal_message(Permission::Refused {
            blocked_by: SessionMode::Review,
            allowed_in: SessionMode::Code,
        });
        assert_eq!(
            message,
            "Refused: Review mode does not allow this. Switch to Code mode to allow it."
        );
    }

    /// Every call site has just matched a refusal, so an `Allowed` reaching
    /// the helper is a caller bug — loud, not a made-up message.
    #[test]
    fn a_refusal_message_for_an_allowed_permission_panics() {
        assert!(std::panic::catch_unwind(|| refusal_message(Permission::Allowed)).is_err());
    }

    /// `run_command` needs the command's own classification to decide,
    /// unlike every other tool — the compile-time proof that a caller
    /// cannot omit it for a `Command` action and get a silent default.
    #[test]
    fn a_command_action_without_a_classification_panics_rather_than_defaulting() {
        let action = ToolAction::Command(CommandRequest {
            command: "git status".into(),
            reason: String::new(),
            working_directory: None,
        });
        let result =
            std::panic::catch_unwind(|| mode_permits(SessionMode::Plan, &action, None, None));
        assert!(result.is_err());
    }
}
