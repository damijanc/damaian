//! The shell's route table and each route's class (spec 110 D2).
//!
//! Every route is a [`Route`] variant, and both the dispatch in
//! `handle_connection` and [`Route::is_session_work`] are exhaustive matches
//! with no wildcard arm, so a new route does not compile until it has chosen
//! a handler and a class.

/// One route the shell serves. Paths that serve the same thing (`/app.js` and
/// `/assets/app.js`) share a variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Route {
    Index,
    StyleCss,
    AppJs,
    XtermJs,
    XtermAddonFitJs,
    XtermCss,
    Bootstrap,
    WebDiagnosticArtifact,
    Image,
    ImageUpload,
    ImageFromPath,
    ImageFromDiagnostic,
    ImagePermission,
    Config,
    GetConfigFile,
    EffectivePolicy,
    ProviderTokenDefaults,
    PermissionProfile,
    PermissionProfiles,
    PermissionProfileExport,
    PermissionProfileImport,
    ModelKeyStatus,
    GitStatus,
    CommitMessage,
    CommitStatus,
    CommitPreparation,
    Commit,
    BranchInfo,
    BranchSuggestion,
    BranchPrepare,
    BranchChange,
    DeliveryStatus,
    PushPreparation,
    Push,
    PullRequestPreparation,
    PullRequest,
    PullRequestProposalSettled,
    MergePreparation,
    TerminalCwd,
    ChatCommands,
    TerminalRun,
    Sessions,
    SessionSearch,
    SessionExport,
    WorkingSessions,
    CancelSessionWork,
    SessionNote,
    Recovery,
    PendingCard,
    RecoveryDecision,
    RecoveryApprovalResolved,
    Checkpoints,
    Rewind,
    TaskChanges,
    TaskReview,
    TaskReviewed,
    TaskUndo,
    Session,
    SessionCreate,
    SessionRename,
    SessionArchive,
    SessionUnarchive,
    CommandSessionApproval,
    SessionApprovalsRevoke,
    SessionMode,
    ContextPin,
    ContextRestriction,
    ContextRemove,
    ContextRemoveSummary,
    ContextMemory,
    ResumeContextStream,
    MemoryProposals,
    MemoryConfirm,
    MemoryDismiss,
    CodeNote,
    CodeNoteUndo,
    CodeNoteResolve,
    CodeNoteEdit,
    CodeNoteDelete,
    CodeNoteDeleteAll,
    CodeNoteReveal,
    WorkingMemory,
    WorkingMemoryUndo,
    WorkingMemoryMove,
    WorkingMemoryEdit,
    WorkingMemoryDelete,
    WorkingMemoryDeleteAll,
    WorkingMemoryResolve,
    MemoryPage,
    MemoryEntryEdit,
    MemoryEntryDelete,
    Findings,
    FindingStatus,
    FindingsRepair,
    SessionDelete,
    Compact,
    OpenVscode,
    RevealInFinder,
    OpenGithub,
    RevealWebDiagnosticArtifact,
    ContextFile,
    OpenVscodeFile,
    RenderMarkdown,
    AskStream,
    ResumeCommandStream,
    ResumeFetchStream,
    FetchDecision,
    ResumeTerminalReadStream,
    TerminalReadDecision,
    VerifyStream,
    ContinueRepairStream,
    TryToFixStream,
    LeaveFailingStream,
    ContinueTaskStream,
    AcceptStep,
    ContinueWorkerResultStream,
    ResumeChecksStream,
    ResumePlanStream,
    PlanWorkerPrompt,
    PlanToWorker,
    AnswerQuestionStream,
    ResumeFallbackStream,
    ResumeRoundBudgetStream,
    Ask,
    ProposeEdit,
    ApplyPatch,
    PatchRework,
    PatchReview,
    RollbackPatch,
    RejectPatchFiles,
    RejectPatch,
    ProposeCommand,
    RunCommand,
    RejectCommand,
    RepositoryMap,
    RepositoryRoots,
    ProjectChecks,
    ProjectChecksSet,
    ProjectSetup,
    ProjectSetupSet,
    ProjectSetupOffers,
    ProjectSetupSave,
    ProjectSetupDismiss,
    ProjectSetupDraftInstructions,
    CommandRules,
    CommandRulesSet,
    Symbols,
    SymbolReferences,
    LanguageServers,
    CommandProposal,
    RepositoryConfigReview,
    RepositoryConfigAllowlist,
    Hooks,
    HookReview,
    HookEnabled,
    HookTest,
    Skills,
    SkillReview,
    SkillEnabled,
    SkillAdd,
    SkillRemove,
    SkillPopularAdd,
    SkillPopularReplace,
    SkillPopularKeep,
    SkillReveal,
    ConfigSet,
    PostConfigFile,
    ModelKey,
    ProviderKey,
    ModelKeyDelete,
    McpTest,
    ProviderTest,
    ModelSupport,
    McpHealth,
    WorkersEnabled,
    WorkerSourceStatus,
    StartWorker,
    ListWorkers,
    WorkerProgress,
    WorkerControl,
    WorkerRestart,
    WorkerRemoveWorktree,
}

/// Method, path, route. The only place a path is spelled.
pub(crate) const ROUTES: &[(&str, &str, Route)] = &[
    ("GET", "/", Route::Index),
    ("GET", "/style.css", Route::StyleCss),
    ("GET", "/assets/style.css", Route::StyleCss),
    ("GET", "/app.js", Route::AppJs),
    ("GET", "/assets/app.js", Route::AppJs),
    ("GET", "/xterm.js", Route::XtermJs),
    ("GET", "/assets/xterm.js", Route::XtermJs),
    ("GET", "/xterm-addon-fit.js", Route::XtermAddonFitJs),
    ("GET", "/assets/xterm-addon-fit.js", Route::XtermAddonFitJs),
    ("GET", "/xterm.css", Route::XtermCss),
    ("GET", "/assets/xterm.css", Route::XtermCss),
    ("GET", "/api/bootstrap", Route::Bootstrap),
    (
        "GET",
        "/api/web-diagnostic-artifact",
        Route::WebDiagnosticArtifact,
    ),
    ("GET", "/api/image", Route::Image),
    ("POST", "/api/image", Route::ImageUpload),
    ("POST", "/api/image-from-path", Route::ImageFromPath),
    (
        "POST",
        "/api/image-from-diagnostic",
        Route::ImageFromDiagnostic,
    ),
    ("GET", "/api/image-permission", Route::ImagePermission),
    ("GET", "/api/config", Route::Config),
    ("GET", "/api/config-file", Route::GetConfigFile),
    ("GET", "/api/effective-policy", Route::EffectivePolicy),
    (
        "GET",
        "/api/provider-token-defaults",
        Route::ProviderTokenDefaults,
    ),
    ("POST", "/api/permission-profile", Route::PermissionProfile),
    ("GET", "/api/permission-profiles", Route::PermissionProfiles),
    (
        "GET",
        "/api/permission-profile-export",
        Route::PermissionProfileExport,
    ),
    (
        "POST",
        "/api/permission-profile-import",
        Route::PermissionProfileImport,
    ),
    ("GET", "/api/model-key-status", Route::ModelKeyStatus),
    ("GET", "/api/git-status", Route::GitStatus),
    ("POST", "/api/commit-message", Route::CommitMessage),
    ("GET", "/api/commit-status", Route::CommitStatus),
    ("POST", "/api/commit-preparation", Route::CommitPreparation),
    ("POST", "/api/commit", Route::Commit),
    ("GET", "/api/branch-info", Route::BranchInfo),
    ("POST", "/api/branch-suggestion", Route::BranchSuggestion),
    ("POST", "/api/branch-prepare", Route::BranchPrepare),
    ("POST", "/api/branch", Route::BranchChange),
    ("GET", "/api/delivery-status", Route::DeliveryStatus),
    ("POST", "/api/push-preparation", Route::PushPreparation),
    ("POST", "/api/push", Route::Push),
    (
        "POST",
        "/api/pull-request-preparation",
        Route::PullRequestPreparation,
    ),
    ("POST", "/api/pull-request", Route::PullRequest),
    (
        "POST",
        "/api/pull-request-proposal-settled",
        Route::PullRequestProposalSettled,
    ),
    ("GET", "/api/merge-preparation", Route::MergePreparation),
    ("GET", "/api/terminal-cwd", Route::TerminalCwd),
    ("POST", "/api/terminal-run", Route::TerminalRun),
    ("POST", "/api/chat-commands", Route::ChatCommands),
    ("GET", "/api/sessions", Route::Sessions),
    ("GET", "/api/session-search", Route::SessionSearch),
    ("GET", "/api/session-export", Route::SessionExport),
    ("GET", "/api/working-sessions", Route::WorkingSessions),
    ("POST", "/api/session-work-cancel", Route::CancelSessionWork),
    ("POST", "/api/session-note", Route::SessionNote),
    ("GET", "/api/recovery", Route::Recovery),
    ("GET", "/api/pending-card", Route::PendingCard),
    ("POST", "/api/recovery-decision", Route::RecoveryDecision),
    (
        "POST",
        "/api/recovery-approval-resolved",
        Route::RecoveryApprovalResolved,
    ),
    ("GET", "/api/checkpoints", Route::Checkpoints),
    ("POST", "/api/rewind", Route::Rewind),
    ("GET", "/api/task-changes", Route::TaskChanges),
    ("GET", "/api/task-review", Route::TaskReview),
    ("POST", "/api/task-reviewed", Route::TaskReviewed),
    ("POST", "/api/task-undo", Route::TaskUndo),
    ("GET", "/api/session", Route::Session),
    ("POST", "/api/session-create", Route::SessionCreate),
    ("POST", "/api/session-rename", Route::SessionRename),
    ("POST", "/api/session-archive", Route::SessionArchive),
    ("POST", "/api/session-unarchive", Route::SessionUnarchive),
    (
        "POST",
        "/api/command-session-approval",
        Route::CommandSessionApproval,
    ),
    (
        "POST",
        "/api/session-approvals-revoke",
        Route::SessionApprovalsRevoke,
    ),
    ("POST", "/api/session-mode", Route::SessionMode),
    ("POST", "/api/context-pin", Route::ContextPin),
    (
        "POST",
        "/api/context-restriction",
        Route::ContextRestriction,
    ),
    ("POST", "/api/context-remove", Route::ContextRemove),
    (
        "POST",
        "/api/context-remove-summary",
        Route::ContextRemoveSummary,
    ),
    ("POST", "/api/context-memory", Route::ContextMemory),
    (
        "POST",
        "/api/resume-context-stream",
        Route::ResumeContextStream,
    ),
    ("GET", "/api/memory-proposals", Route::MemoryProposals),
    ("POST", "/api/memory-confirm", Route::MemoryConfirm),
    ("POST", "/api/memory-dismiss", Route::MemoryDismiss),
    ("GET", "/api/code-notes", Route::CodeNote),
    ("POST", "/api/code-notes/undo", Route::CodeNoteUndo),
    ("POST", "/api/code-notes/resolve", Route::CodeNoteResolve),
    ("POST", "/api/code-notes/edit", Route::CodeNoteEdit),
    ("POST", "/api/code-notes/delete", Route::CodeNoteDelete),
    (
        "POST",
        "/api/code-notes/delete-all",
        Route::CodeNoteDeleteAll,
    ),
    ("POST", "/api/code-notes/reveal", Route::CodeNoteReveal),
    ("GET", "/api/working-memories", Route::WorkingMemory),
    (
        "POST",
        "/api/working-memories/undo",
        Route::WorkingMemoryUndo,
    ),
    (
        "POST",
        "/api/working-memories/move",
        Route::WorkingMemoryMove,
    ),
    (
        "POST",
        "/api/working-memories/edit",
        Route::WorkingMemoryEdit,
    ),
    (
        "POST",
        "/api/working-memories/delete",
        Route::WorkingMemoryDelete,
    ),
    (
        "POST",
        "/api/working-memories/delete-all",
        Route::WorkingMemoryDeleteAll,
    ),
    (
        "POST",
        "/api/working-memories/resolve",
        Route::WorkingMemoryResolve,
    ),
    ("GET", "/api/memory", Route::MemoryPage),
    ("POST", "/api/memory/edit", Route::MemoryEntryEdit),
    ("POST", "/api/memory/delete", Route::MemoryEntryDelete),
    ("GET", "/api/findings", Route::Findings),
    ("POST", "/api/finding-status", Route::FindingStatus),
    ("POST", "/api/findings-repair", Route::FindingsRepair),
    ("POST", "/api/session-delete", Route::SessionDelete),
    ("POST", "/api/compact", Route::Compact),
    ("POST", "/api/open-vscode", Route::OpenVscode),
    ("POST", "/api/reveal-in-finder", Route::RevealInFinder),
    ("POST", "/api/open-github", Route::OpenGithub),
    (
        "POST",
        "/api/reveal-web-diagnostic-artifact",
        Route::RevealWebDiagnosticArtifact,
    ),
    ("POST", "/api/context-file", Route::ContextFile),
    ("POST", "/api/open-vscode-file", Route::OpenVscodeFile),
    ("POST", "/api/render-markdown", Route::RenderMarkdown),
    ("POST", "/api/ask-stream", Route::AskStream),
    (
        "POST",
        "/api/resume-command-stream",
        Route::ResumeCommandStream,
    ),
    ("POST", "/api/resume-fetch-stream", Route::ResumeFetchStream),
    ("POST", "/api/fetch-decision", Route::FetchDecision),
    (
        "POST",
        "/api/resume-terminal-read-stream",
        Route::ResumeTerminalReadStream,
    ),
    (
        "POST",
        "/api/terminal-read-decision",
        Route::TerminalReadDecision,
    ),
    ("POST", "/api/verify-stream", Route::VerifyStream),
    (
        "POST",
        "/api/continue-repair-stream",
        Route::ContinueRepairStream,
    ),
    ("POST", "/api/try-to-fix-stream", Route::TryToFixStream),
    (
        "POST",
        "/api/leave-failing-stream",
        Route::LeaveFailingStream,
    ),
    (
        "POST",
        "/api/continue-task-stream",
        Route::ContinueTaskStream,
    ),
    ("POST", "/api/accept-step", Route::AcceptStep),
    (
        "POST",
        "/api/continue-worker-result-stream",
        Route::ContinueWorkerResultStream,
    ),
    (
        "POST",
        "/api/resume-checks-stream",
        Route::ResumeChecksStream,
    ),
    ("POST", "/api/resume-plan-stream", Route::ResumePlanStream),
    ("POST", "/api/plan-worker-prompt", Route::PlanWorkerPrompt),
    ("POST", "/api/plan-to-worker", Route::PlanToWorker),
    (
        "POST",
        "/api/answer-question-stream",
        Route::AnswerQuestionStream,
    ),
    (
        "POST",
        "/api/resume-fallback-stream",
        Route::ResumeFallbackStream,
    ),
    (
        "POST",
        "/api/resume-round-budget-stream",
        Route::ResumeRoundBudgetStream,
    ),
    ("POST", "/api/ask", Route::Ask),
    ("POST", "/api/propose-edit", Route::ProposeEdit),
    ("POST", "/api/apply-patch", Route::ApplyPatch),
    ("POST", "/api/patch-rework", Route::PatchRework),
    ("GET", "/api/patch-review", Route::PatchReview),
    ("POST", "/api/rollback-patch", Route::RollbackPatch),
    ("POST", "/api/reject-patch-files", Route::RejectPatchFiles),
    ("POST", "/api/reject-patch", Route::RejectPatch),
    ("POST", "/api/propose-command", Route::ProposeCommand),
    ("POST", "/api/run-command", Route::RunCommand),
    ("POST", "/api/reject-command", Route::RejectCommand),
    ("GET", "/api/repository-map", Route::RepositoryMap),
    ("POST", "/api/repository-roots", Route::RepositoryRoots),
    ("GET", "/api/project-checks", Route::ProjectChecks),
    ("POST", "/api/project-checks", Route::ProjectChecksSet),
    ("GET", "/api/project-setup", Route::ProjectSetup),
    ("POST", "/api/project-setup", Route::ProjectSetupSet),
    (
        "GET",
        "/api/project-setup/offers",
        Route::ProjectSetupOffers,
    ),
    ("POST", "/api/project-setup/save", Route::ProjectSetupSave),
    (
        "POST",
        "/api/project-setup/dismiss",
        Route::ProjectSetupDismiss,
    ),
    (
        "POST",
        "/api/project-setup/draft-instructions",
        Route::ProjectSetupDraftInstructions,
    ),
    ("GET", "/api/command-rules", Route::CommandRules),
    ("POST", "/api/command-rules", Route::CommandRulesSet),
    ("GET", "/api/symbols", Route::Symbols),
    ("GET", "/api/symbol-references", Route::SymbolReferences),
    ("GET", "/api/language-servers", Route::LanguageServers),
    ("GET", "/api/command-proposal", Route::CommandProposal),
    (
        "GET",
        "/api/repository-config-review",
        Route::RepositoryConfigReview,
    ),
    (
        "POST",
        "/api/repository-config-allowlist",
        Route::RepositoryConfigAllowlist,
    ),
    ("GET", "/api/hooks", Route::Hooks),
    ("POST", "/api/hook-review", Route::HookReview),
    ("POST", "/api/hook-enabled", Route::HookEnabled),
    ("POST", "/api/hook-test", Route::HookTest),
    ("GET", "/api/skills", Route::Skills),
    ("POST", "/api/skill-review", Route::SkillReview),
    ("POST", "/api/skill-enabled", Route::SkillEnabled),
    ("POST", "/api/skill-add", Route::SkillAdd),
    ("POST", "/api/skill-remove", Route::SkillRemove),
    ("POST", "/api/skill-popular-add", Route::SkillPopularAdd),
    (
        "POST",
        "/api/skill-popular-replace",
        Route::SkillPopularReplace,
    ),
    ("POST", "/api/skill-popular-keep", Route::SkillPopularKeep),
    ("POST", "/api/skill-reveal", Route::SkillReveal),
    ("POST", "/api/config-set", Route::ConfigSet),
    ("POST", "/api/config-file", Route::PostConfigFile),
    ("POST", "/api/model-key", Route::ModelKey),
    ("POST", "/api/provider-key", Route::ProviderKey),
    ("POST", "/api/model-key-delete", Route::ModelKeyDelete),
    ("POST", "/api/mcp-test", Route::McpTest),
    ("POST", "/api/provider-test", Route::ProviderTest),
    ("GET", "/api/model-support", Route::ModelSupport),
    ("GET", "/api/mcp-health", Route::McpHealth),
    ("GET", "/api/workers-enabled", Route::WorkersEnabled),
    (
        "GET",
        "/api/worker-source-status",
        Route::WorkerSourceStatus,
    ),
    ("POST", "/api/workers", Route::StartWorker),
    ("GET", "/api/workers", Route::ListWorkers),
    ("GET", "/api/worker-progress", Route::WorkerProgress),
    ("POST", "/api/worker-control", Route::WorkerControl),
    ("POST", "/api/worker-restart", Route::WorkerRestart),
    (
        "POST",
        "/api/worker-remove-worktree",
        Route::WorkerRemoveWorktree,
    ),
];

/// The route `method path` names, or `None` for a 404.
pub(crate) fn route_for(method: &str, path: &str) -> Option<Route> {
    ROUTES
        .iter()
        .find(|(route_method, route_path, _)| *route_method == method && *route_path == path)
        .map(|(_, _, route)| *route)
}

/// What a request is to the shell (D2): a session's work, which holds that
/// session's lane while it runs, or UI, which is answered at once whatever
/// any session is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RouteClass {
    /// `None` when no session can be found for the request: the first
    /// message of a new session (which claims the new session's lane as soon
    /// as its id exists), or work whose record names none. A request that
    /// names only a paused turn, a patch or a checkpoint is resolved to that
    /// record's session (Task 1b), so it goes to that session's host.
    SessionWork(Option<String>),
    Ui,
}

impl Route {
    /// Whether this route is a session's work. No wildcard: a new route must
    /// choose.
    pub(crate) fn is_session_work(self) -> bool {
        match self {
            // Turns and every resume route: they run or continue a turn.
            Route::AskStream
            | Route::Ask
            | Route::ResumeCommandStream
            | Route::ResumeFetchStream
            | Route::FetchDecision
            | Route::ResumeTerminalReadStream
            | Route::TerminalReadDecision
            | Route::VerifyStream
            | Route::ContinueRepairStream
            | Route::TryToFixStream
            | Route::LeaveFailingStream
            | Route::ContinueTaskStream
            | Route::AcceptStep
            | Route::ContinueWorkerResultStream
            | Route::ResumeChecksStream
            | Route::ResumePlanStream
            | Route::ResumeContextStream
            | Route::AnswerQuestionStream
            | Route::ResumeFallbackStream
            | Route::ResumeRoundBudgetStream
            // Command and check runs.
            | Route::ProposeCommand
            | Route::RunCommand
            | Route::RejectCommand
            // Patches and checkpoints.
            | Route::ProposeEdit
            | Route::ApplyPatch
            // Spec 115: builds the rework of a superseded patch. Session work
            // so a busy lane refuses it (409 `session_working`) before the
            // window sends the turn; it runs in the session's host like every
            // patch route, since it reads only the patch store and the session
            // log, which the host reads as well as the shell does.
            | Route::PatchRework
            | Route::RollbackPatch
            | Route::RejectPatchFiles
            | Route::RejectPatch
            | Route::Rewind
            // Spec 128: one changes the files of a task, the other writes to
            // the session's log.
            | Route::TaskUndo
            | Route::TaskReviewed
            // A model call that rewrites the conversation.
            | Route::Compact
            // Recovery changes a task's state; on a working session it would
            // be deciding about a turn that is still running.
            | Route::RecoveryDecision
            | Route::RecoveryApprovalResolved
            // Spec 37 D15: closes the model's pull-request card, writing the
            // task's status and the outcome line into the session log.
            | Route::PullRequestProposalSettled
            // Starting a worker from a session (D2).
            | Route::PlanToWorker
            | Route::StartWorker => true,
            Route::Index
            | Route::StyleCss
            | Route::AppJs
            | Route::XtermJs
            | Route::XtermAddonFitJs
            | Route::XtermCss
            | Route::Bootstrap
            | Route::WebDiagnosticArtifact
            // Spec 54: storing an image starts nothing; the turn that names it
            // is the session's work.
            | Route::Image
            | Route::ImageUpload
            | Route::ImageFromPath
            | Route::ImageFromDiagnostic
            | Route::ImagePermission
            | Route::Config
            | Route::GetConfigFile
            | Route::EffectivePolicy
            | Route::ProviderTokenDefaults
            | Route::PermissionProfile
            | Route::PermissionProfiles
            | Route::PermissionProfileExport
            | Route::PermissionProfileImport
            | Route::ModelKeyStatus
            | Route::GitStatus
            | Route::CommitMessage
            | Route::CommitStatus
            | Route::CommitPreparation
            | Route::Commit
            | Route::BranchInfo
            | Route::BranchSuggestion
            | Route::BranchPrepare
            | Route::BranchChange
            // Spec 37: UI routes, like the commit and branch routes. Each apply
            // takes its own typed approval and the prepared record.
            | Route::DeliveryStatus
            | Route::PushPreparation
            | Route::Push
            | Route::PullRequestPreparation
            | Route::PullRequest
            | Route::MergePreparation
            | Route::TerminalCwd
            // Spec 123: says which commands may get a Play button. Runs none.
            | Route::ChatCommands
            | Route::TerminalRun
            | Route::Sessions
            | Route::SessionSearch
            | Route::SessionExport
            | Route::WorkingSessions
            | Route::CancelSessionWork
            // Reaches the running turn's queue; never claims the lane (D7).
            | Route::SessionNote
            | Route::Recovery
            // Reads one waiting task's card; writes nothing.
            | Route::PendingCard
            // Reads one stored patch and its states; writes nothing (spec 120).
            | Route::PatchReview
            | Route::Checkpoints
            // Read what a task changed; write nothing (spec 128).
            | Route::TaskChanges
            | Route::TaskReview
            | Route::Session
            | Route::SessionCreate
            | Route::SessionRename
            // UI routes that refuse a working session themselves (D2, req. 3).
            | Route::SessionArchive
            | Route::SessionDelete
            | Route::SessionUnarchive
            // Spec 109 D5: records or ends a session approval and runs
            // nothing; the approved run goes through its own resume route.
            | Route::CommandSessionApproval
            | Route::SessionApprovalsRevoke
            | Route::SessionMode
            | Route::ContextPin
            | Route::ContextRestriction
            | Route::ContextRemove
            | Route::ContextRemoveSummary
            | Route::ContextMemory
            | Route::MemoryProposals
            | Route::MemoryConfirm
            | Route::MemoryDismiss
            // Spec 124: the user reads or decides about a note. No turn runs.
            | Route::CodeNote
            | Route::CodeNoteUndo
            | Route::CodeNoteResolve
            | Route::CodeNoteEdit
            | Route::CodeNoteDelete
            | Route::CodeNoteDeleteAll
            | Route::CodeNoteReveal
            // Spec 125: the user reads or decides about a working memory.
            // No turn runs.
            | Route::WorkingMemory
            | Route::WorkingMemoryUndo
            | Route::WorkingMemoryMove
            | Route::WorkingMemoryEdit
            | Route::WorkingMemoryDelete
            | Route::WorkingMemoryDeleteAll
            | Route::WorkingMemoryResolve
            | Route::MemoryPage
            | Route::MemoryEntryEdit
            | Route::MemoryEntryDelete
            | Route::Findings
            | Route::FindingStatus
            // Builds a repair prompt; the repair itself is an ask.
            | Route::FindingsRepair
            | Route::OpenVscode
            | Route::RevealInFinder
            | Route::OpenGithub
            | Route::RevealWebDiagnosticArtifact
            | Route::ContextFile
            | Route::OpenVscodeFile
            | Route::RenderMarkdown
            // Read-only: the pause is untouched.
            | Route::PlanWorkerPrompt
            | Route::RepositoryMap
            | Route::RepositoryRoots
            // Spec 109 D9: the user's own config, like `/api/config-set`.
            | Route::ProjectChecks
            | Route::ProjectChecksSet
            // Spec 122 Task 10: the user's own saved setups, in the data folder.
            | Route::ProjectSetup
            | Route::ProjectSetupSet
            | Route::ProjectSetupOffers
            | Route::ProjectSetupSave
            | Route::ProjectSetupDismiss
            | Route::ProjectSetupDraftInstructions
            // Spec 111 Task 5: the user's own command rules, in user config.
            | Route::CommandRules
            | Route::CommandRulesSet
            | Route::Symbols
            | Route::SymbolReferences
            | Route::LanguageServers
            | Route::CommandProposal
            | Route::RepositoryConfigReview
            | Route::RepositoryConfigAllowlist
            | Route::Hooks
            | Route::HookReview
            | Route::HookEnabled
            | Route::HookTest
            | Route::Skills
            | Route::SkillReview
            | Route::SkillEnabled
            | Route::SkillAdd
            | Route::SkillRemove
            | Route::SkillPopularAdd
            | Route::SkillPopularReplace
            | Route::SkillPopularKeep
            | Route::SkillReveal
            | Route::ConfigSet
            | Route::PostConfigFile
            | Route::ModelKey
            | Route::ProviderKey
            | Route::ModelKeyDelete
            | Route::McpTest
            | Route::ProviderTest
            | Route::ModelSupport
            | Route::McpHealth
            | Route::WorkersEnabled
            | Route::WorkerSourceStatus
            | Route::ListWorkers
            | Route::WorkerProgress
            // A worker's own work runs in its own process and lane (spec 57).
            | Route::WorkerControl
            | Route::WorkerRestart
            | Route::WorkerRemoveWorktree => false,
        }
    }

    /// Whether this session work runs in the session's host process when
    /// hosting is on (spec 110 Task 1b). The few exceptions act on state only
    /// the shell process holds, and run there under the session's lane:
    /// starting a worker (the shell's supervisor holds every worker's
    /// lifeline, spec 57) and recovery decisions (the launch sweep's snapshot
    /// lives in the shell).
    pub(crate) fn runs_in_session_host(self) -> bool {
        // Derived from the exhaustive `is_session_work`, so a new session-work
        // route runs in its session's host unless it is added here.
        self.is_session_work()
            && !matches!(
                self,
                Route::StartWorker
                    | Route::PlanToWorker
                    | Route::RecoveryDecision
                    | Route::RecoveryApprovalResolved
            )
    }

    /// What the sidebar and a refusal call this work until the turn says more.
    pub(crate) fn work_label(self) -> &'static str {
        match self {
            Route::AskStream | Route::Ask => "Answering a message",
            Route::VerifyStream | Route::ResumeChecksStream => "Running checks",
            Route::ContinueRepairStream => "Repairing after verification",
            Route::TryToFixStream => "Repairing after verification",
            Route::LeaveFailingStream => "Continuing the task",
            Route::ContinueTaskStream | Route::ContinueWorkerResultStream => "Continuing the task",
            Route::RunCommand | Route::ResumeCommandStream => "Running a command",
            Route::ApplyPatch | Route::RollbackPatch => "Applying a patch",
            Route::PatchRework => "Reworking a patch",
            Route::Rewind => "Rewinding",
            Route::TaskUndo => "Undoing a task",
            Route::Compact => "Compacting the conversation",
            Route::StartWorker | Route::PlanToWorker => "Starting a worker",
            _ => "Working",
        }
    }
}

/// The form field naming the session that a session-work route acts for, if
/// it names one directly.
pub(crate) fn session_field(route: Route) -> &'static str {
    match route {
        Route::StartWorker => "parent_session_id",
        _ => "session_id",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_path_is_spelled_once_and_resolves_to_its_route() {
        let mut seen = HashSet::new();
        for (method, path, route) in ROUTES {
            assert!(
                seen.insert((*method, *path)),
                "{method} {path} is listed twice"
            );
            assert_eq!(route_for(method, path), Some(*route));
        }
        assert_eq!(route_for("GET", "/api/nope"), None);
        assert_eq!(route_for("DELETE", "/api/sessions"), None);
    }

    /// The session-work set is exactly D2's list; everything else is UI. A
    /// change here is a change to what the UI can do during a turn, so it is
    /// spelled out rather than derived.
    #[test]
    fn every_route_is_classified_and_session_work_is_exactly_d2s_list() {
        let session_work: HashSet<&str> = ROUTES
            .iter()
            .filter(|(_, _, route)| route.is_session_work())
            .map(|(_, path, _)| *path)
            .collect();
        let expected: HashSet<&str> = [
            "/api/ask-stream",
            "/api/ask",
            "/api/resume-command-stream",
            "/api/resume-fetch-stream",
            "/api/fetch-decision",
            "/api/resume-terminal-read-stream",
            "/api/terminal-read-decision",
            "/api/verify-stream",
            "/api/continue-repair-stream",
            "/api/try-to-fix-stream",
            "/api/leave-failing-stream",
            "/api/continue-task-stream",
            "/api/accept-step",
            "/api/continue-worker-result-stream",
            "/api/resume-checks-stream",
            "/api/resume-plan-stream",
            "/api/resume-context-stream",
            "/api/answer-question-stream",
            "/api/resume-fallback-stream",
            "/api/resume-round-budget-stream",
            "/api/propose-command",
            "/api/run-command",
            "/api/reject-command",
            "/api/propose-edit",
            "/api/apply-patch",
            "/api/patch-rework",
            "/api/rollback-patch",
            "/api/reject-patch-files",
            "/api/reject-patch",
            "/api/rewind",
            "/api/task-reviewed",
            "/api/task-undo",
            "/api/compact",
            "/api/recovery-decision",
            "/api/recovery-approval-resolved",
            "/api/pull-request-proposal-settled",
            "/api/plan-to-worker",
            "/api/workers",
        ]
        .into_iter()
        .collect();
        // `/api/workers` is listed for its POST only; the GET lists workers.
        assert!(!Route::ListWorkers.is_session_work());
        assert_eq!(session_work, expected);
        // Every session-work route but the four that act on shell-only state
        // runs in the session's host; no UI route ever does.
        for (_, path, route) in ROUTES {
            let shell_only = matches!(
                route,
                Route::StartWorker
                    | Route::PlanToWorker
                    | Route::RecoveryDecision
                    | Route::RecoveryApprovalResolved
            );
            assert_eq!(
                route.runs_in_session_host(),
                route.is_session_work() && !shell_only,
                "{path}"
            );
        }
        for ui in [
            "/api/sessions",
            "/api/session",
            "/api/session-archive",
            "/api/command-session-approval",
            "/api/session-approvals-revoke",
            "/api/session-delete",
            "/api/session-rename",
            "/api/config-set",
            "/api/working-sessions",
            "/api/session-work-cancel",
            "/api/session-note",
            "/api/pending-card",
            "/api/patch-review",
            "/api/provider-test",
        ] {
            assert!(!session_work.contains(ui), "{ui} must stay a UI route");
        }
    }
}
