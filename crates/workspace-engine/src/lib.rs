pub mod audit;
pub mod baseline;
pub mod branch;
pub mod cancel;
mod cargo_targets;
pub mod chat;
pub mod chat_commands;
pub mod check_failure;
pub mod checkpoint;
pub mod clarification;
pub mod code_notes;
pub mod command_parse;
pub mod command_policy;
pub mod command_purpose;
mod command_reads;
pub mod command_rules;
pub mod command_runner;
pub mod commit;
pub mod compaction;
pub mod completion;
pub mod config;
pub mod context_manager;
pub mod data_schema;
pub mod delivery;
pub mod diff;
pub mod edit;
pub mod effective_policy;
pub mod embeddings;
pub mod error;
pub mod external_reference;
pub mod fetch;
pub mod file_access;
pub mod finding;
pub mod git_service;
pub mod hash;
pub mod hooks;
pub mod ignore;
pub mod images;
pub mod index_cache;
pub mod indexer;
mod keyword_rank;
pub mod language;
pub mod lsp;
pub mod mcp;
pub mod mcp_health;
pub mod mcp_inventory;
pub mod mcp_server;
pub mod memory;
pub mod mode;
pub mod model;
pub mod navigation;
pub mod patch_engine;
pub mod patch_rework;
pub mod path_policy;
pub mod pending_decisions;
pub mod plan;
pub mod popular_skills;
pub mod pre_task_tree;
pub mod process_registry;
pub mod profile;
pub mod project_facts;
pub mod project_setup;
pub mod protected_paths;
pub mod provenance;
pub mod provider_capabilities;
pub mod provider_probe;
pub mod recovery;
mod render;
pub mod repair_scope;
pub mod repository_map;
pub mod repository_trust;
pub mod request_preparation;
pub mod secret_scanner;
pub mod session;
pub mod session_approval;
pub mod setup_checks;
pub mod shared_file;
pub mod shell_path;
pub mod skills;
pub mod stagnation;
pub mod steering;
pub mod symbol_index;
pub mod task_budget;
mod task_changes;
pub mod task_control;
pub mod task_outcomes;
pub mod task_segments;
pub mod tree_walk;
pub mod validation;
pub mod vector_index;
pub mod verification;
mod versioned_record;
pub mod visible_text;
pub mod web_diagnostics;
pub mod within_turn_compaction;
pub mod worker_progress;
pub mod working_memory;
pub mod workspace_engine;
pub mod worktree;
pub mod worktree_access;

pub use audit::AuditLog;
pub use baseline::{
    BaselineBatch, BaselineCheck, BaselineCoordinator, BaselinePreparation, BaselineProgress,
    BaselineResumeOutcome, TaskBaselines,
};
pub use branch::{
    BRANCH_SLUG_MAX_CHARS, BranchEngine, BranchError, BranchInspection, BranchOutcome,
    BranchPreparation, BranchRecord, BranchSuggestion, GitMutation, MergePreparation,
    RebasePreparation, slugify_branch_title, suggest_branch_name, validate_branch_prefix,
};
pub use cancel::CancelToken;
pub use chat::agent_command_proposal;
pub use chat::{
    AgentCheckBatch, AgentCommandProposal, AgentContextReview, AgentFallbackProposal,
    AgentFetchProposal, AgentPatchProposal, AgentPlanProposal, AgentPullRequestProposal,
    AgentQuestionProposal, AgentRoundBudgetProposal, BUILD_CHECK_CARD_TITLE, ChatOrchestrator,
    ChatTurnOptions, ChatTurnResult, CheckBatchHeading, CodeMemoryPage, CodeNoteChange,
    CodeNoteChoice, CodeNoteContent, CodeNoteLine, CodeNoteRow, CodeNoteStepView, CodeNoteUndo,
    CodeNoteView, ContextDecision, DeletableCodeNotes, DeletableWorkingMemories,
    DeletableWorkingMemoryScope, FetchComponentFlag, FetchDecision, McpTokenResolver,
    MemoryDisplayEntry, PausedTurns, PendingFetchCall, PendingTerminalRead, PhaseKind,
    PlanRevisionCheck, PlanRevisionStep, PlanWorkerPrompt, PullRequestProposalOutcome,
    ResumeDecisionOptions, RoundBudgetDecision, RoundBudgetPause, TurnPhase, TurnProgress,
    TurnSink, UnreadableCodeNote, UnreadableWorkingMemory, WorkingMemoryChange,
    WorkingMemoryContent, WorkingMemoryLine, WorkingMemoryMove, WorkingMemoryPage,
    WorkingMemoryRow, WorkingMemoryUndo, WorkingMemoryView, load_pull_request_proposal,
};
pub use chat_commands::{
    CONTINUED_AFTER_COMMAND_NOTICE, CONTINUED_AFTER_COMMAND_PROMPT, ChatCommandRun,
    ChatCommandState, Playable, STORED_OUTPUT_CHARS, playable, runs_for_turn, stored_run,
};
pub use checkpoint::{
    CheckpointConversation, CheckpointExclusion, CheckpointFile, CheckpointManifest,
    CheckpointOrigin, CheckpointPath, CheckpointRequest, CheckpointRestoreOptions,
    CheckpointRestoreResult, CheckpointStore, CommandCensus, PendingApproval,
};
pub use clarification::{
    ANSWER_MAX_CHARS, AskUserInput, MAX_QUESTIONS_PER_TURN_CEILING, OPTION_MAX_CHARS, OPTIONS_MAX,
    OPTIONS_MIN, PendingDecision, PendingQuestionRef, QUESTION_MAX_CHARS, QuestionState,
    validate_answer,
};
pub use code_notes::{
    CodeNote, CodeNoteStore, NewNote, NoteCheck, NoteError, NotePlace, NoteRefusal, NoteRepository,
    NoteResult, NoteStep, NoteTexts, OpenRepositories, PlaceProtection, PlaceState,
    ProtectionRules, SeenNote, StoredNote, UndoOutcome, check_place,
};
pub use command_policy::{
    ApprovalCause, CommandClassification, CommandPolicy, CommandRisk, PROJECT_MANIFESTS,
    allow_always_eligible,
};
pub use command_purpose::{CommandPurpose, command_purpose};
pub use command_rules::{
    BuiltInDefault, BuiltInDenial, CommandRule, Decider, PartDecision, RuleContext, RuleEffect,
    RuleEvaluation, RuleSource, RuleVerdict, evaluate_command,
};
pub use command_runner::{CommandExecution, CommandRunOptions, CommandRunner, CommandTermination};
pub use commit::{
    CommitCandidate, CommitCandidateSource, CommitEngine, CommitError, CommitHookOutcome,
    CommitOutcome, CommitPreparation, CommitRecord, CommitRequest, CommitStatus,
    CommitVerification, GIT_COMMIT_HOOKS, GitHookInfo, GitHookReport,
};
pub use compaction::{
    ApprovalDigest, ConversationSummary, ConversationView, Narrative, PlanStepDigest,
    ValidationDigest, bound_objective, narrative_prompt, parse_narrative, transcript_for_summary,
};
pub use completion::{
    COMPLETION_SETTLEMENT_ACTION, CompletionAcceptance, CompletionFacts, CompletionGateReport,
    CompletionGateService, CompletionReason, CompletionReasonCode, CompletionSettlement,
    CompletionSettlementMarker, CompletionWaiver, SettledCompletion,
};
pub use config::{
    AppliedKey, CommandAccess, Config, ConfigKeyKind, ConfigOverlay, ConfigScope, CostEstimate,
    DEFAULT_CONTEXT_TOKEN_BUDGET, HookConfig, HookConfigOverlay, HookEvent, HookMode, HookReview,
    HookSource, LANGUAGE_SERVER_LANGUAGES, MAX_HOOK_TIMEOUT_MS, McpServerConfig,
    McpServerConfigOverlay, McpToolConfig, McpToolConfigOverlay, McpTransport, ModelProviderConfig,
    ModelProviderConfigOverlay, OverlayOutcome, ProjectCheck, PullRequestMcpServer,
    RejectedConfigKey, RepositoryConfigReport, RepositoryKeyClass, SkillEnablements, SkillReview,
    UserSkillEnablement, builtin_context_window, builtin_token_defaults, normalize_mcp_server_id,
    normalize_model_provider, normalize_model_reasoning_level, overlay_field_kinds,
    parse_mcp_transport,
};
pub use context_manager::{
    CategoryUsage, CollectionSource, ContextBudget, ContextCategory, ContextItem, ContextKind,
    ContextManager, ContextManifest, ContextPlan, ContextRequest, ConversationSummaryUsage,
    EffectiveLimit, ExclusionRecord, IncludedRef, LimitSource, ManifestImage, MemoryRecallRef,
    PreparedContext, PromptSection, PromptSectionName, RepositoryMapSource, SymbolProvenanceCounts,
    SymbolSource, TokenEstimate,
};
pub use data_schema::{
    CURRENT_DATA_SCHEMA_VERSION, DataSchemaError, DataSchemaOutcome, ensure_data_dir_schema,
};
pub use delivery::{
    BaseEvidence, BaseResolution, ChangeArea, DeliveryEngine, DeliveryError, DeliveryRecord,
    DeliveryStatus, ExternalWrite, GIT_PUSH_ACTION, GhPullRequestTransport,
    MCP_CREATE_PULL_REQUEST_TOOL, MCP_LIST_PULL_REQUESTS_TOOL, McpPullRequestTransport,
    McpTokenLookup, NO_CHECKS_RUN, PULL_REQUEST_CREATE_ACTION, PullRequestDraft, PullRequestInputs,
    PullRequestInspection, PullRequestOutcome, PullRequestPayload, PullRequestPreparation,
    PullRequestRequest, PullRequestTransport, PullRequestTransportError, PullRequestTransportKind,
    PushInspection, PushOutcome, PushPreparation, RemoteAccess, ReportedPullRequest,
    TransportContext, TransportSelection, gh_create_args, gh_list_args, pull_request_link,
    push_args,
};
pub use diff::{DiffLine, Hunk, create_unified_diff, diff_file, reconstruct_content};
pub use edit::{
    EditOrchestrator, EditProposalResult, GeneratedEdit, PatchStore, SessionPatch,
    SessionPatchFile, parse_generated_edit, patch_diff_text, patch_hunk_summary,
};
pub use effective_policy::{
    EffectivePolicy, PolicyEntry, PolicyRule, PolicySource, RefusedBy, RefusedRequest, SourceKind,
    rule_label,
};
pub use error::{ClientError, ProviderRefusal, Result};
pub use external_reference::{
    ContentKind, ConvertedResponse, ConvertedText, Decision, EXTERNAL_CONTENT_NOTICE,
    ExternalReference, ExternalUrl, HostAllowlist, InjectionCategory, InjectionMarker, Inspection,
    InspectionFlags, LongComponent, MAX_REFERENCE_TEXT_BYTES, ReadFileContent, RedirectTarget,
    RefusalReason, UrlComponent, UrlParseError, UrlScheme, detect_injection_markers, html_to_text,
    inspect, redirect_target,
};
pub use fetch::{CurlFetchTransport, DEFAULT_MAX_RESPONSE_BYTES, FetchOutcome};
pub use file_access::{FileAccessController, FileRead, LineRange, ReadWindow};
pub use git_service::{
    BranchInfo, BranchNameCheck, DiffOptions, GitFileStatus, GitHubRepo, GitReadCaps, GitService,
    GitStatus, GitSummary, UnreachableWorktree, WorktreeListing, WorktreeListingEntry,
    parse_github_remote,
};
pub use hash::repository_id_for_root;
pub use hooks::{
    HookActivation, HookContext, HookDispatcher, HookEnvelope, HookEnvelopeParts, HookFailureKind,
    HookFinding, HookOutcome, HookResponse, RequestedCommand, activation, hook_definition_hash,
};
pub use images::{
    ImageCaps, ImageError, ImageFormat, ImageProvenance, ImageRef, ImageSource, ImageStore,
    JPEG_QUALITY, MAX_ENCODED_BYTES, MAX_IMAGES_PER_MESSAGE, MAX_INPUT_BYTES, MAX_LONG_EDGE_PX,
    Normalised, is_valid_image_hash, normalise, sniff,
};
pub use index_cache::IndexCache;
pub use indexer::{ProjectIndexer, RepositoryIndex, SearchResult};
pub use language::{Declaration, SymbolKind, extract_declarations};
pub use lsp::{
    DefinitionPass, DefinitionPassReport, FileDiagnostics, LANGUAGE_SERVER_IDLE_SECS,
    LANGUAGE_SERVER_REQUEST_TIMEOUT, LANGUAGE_SERVER_SHUTDOWN_GRACE, LanguageServerError,
    LanguageServerHub, LanguageServerLaunch, LanguageServerLimits, LanguageServerState,
    LanguageServerStatus, LspClient, LspEvent, LspRequest, MAX_LSP_MESSAGE_BYTES, Position,
    RepositoryUris, findings_from_diagnostics, read_message, run_definition_pass,
    symbol_kind_from_lsp, symbol_refs_from_locations, symbols_from_document_symbols, write_message,
};
pub use mcp::{
    MCP_HISTORY_EXCERPT_CHARS, McpApprovalDecision, McpClient, McpRuntime, McpServerHealth,
    McpServerRuntime, McpTimeouts, McpTool, McpToolResult, mcp_history_excerpt,
    namespaced_tool_name, parse_namespaced_tool_name, redact_json_text,
};
pub use mcp_health::{
    MCP_FAILED_AFTER_CONSECUTIVE_FAILURES, McpHealthObservation, clear_mcp_health,
    mcp_health_observation, mcp_health_snapshot, mcp_server_health, merge_mcp_health,
};
pub use mcp_inventory::{
    McpDeferralDecision, McpInventoryTool, McpServerInventory, McpToolInventory, McpToolSurface,
    decide_deferral, estimate_mcp_tool_tokens,
};
pub use memory::{
    EvidenceRef, EvidenceRefusal, ExplicitMemoryRequest, ExplicitMemoryRequestOutcome,
    MAX_SUGGESTIONS_PER_TASK, MEMORY_SCHEMA_VERSION, MemoryCategory, MemoryEntry, MemoryError,
    MemoryExpiry, MemoryMatchReason, MemoryProposal, MemoryProposalGate, MemoryProvenance,
    MemoryRefusal, MemoryResult, MemorySchemaOutcome, MemoryScope, MemoryState, MemoryStore,
    MemoryStoreConfig, MemoryTarget, ProjectIdentity, ProjectKeySource, ProposalOrigin,
    ProposalOutcome, RecallExclusion, RecallExclusionReason, RecalledMemory, STATEMENT_MAX_CHARS,
    Sensitivity, UserConfirmation, Verification, evidence_ref_for, explicit_memory_request,
    explicit_memory_request_outcome, is_instruction_shaped, normalize_remote_url,
    normalize_statement,
};
pub use mode::SessionMode;
pub use model::{
    CurlModelTransport, MockModelAdapter, MockModelTransport, ModelAdapter, ModelMessage,
    ModelRequest, ModelRun, ModelTransport, OpenAICompatibleAdapter, ResponseMeta, TokenUsage,
    ToolCall, ToolDefinition, UsageSource, estimate_request_tokens, extract_model_tokens,
    model_request_json, supported_reasoning_levels,
};
pub use navigation::{DirectoryListing, NavigationController};
pub use patch_engine::{
    ChangedBy, FileModifiedEvent, GeneratedSecretWarning, PatchApplyResult, PatchEngine,
    PatchRollbackResult, ProposedChange, ProposedFilePatch, ProposedPatch, StaleFile, StalePatch,
    parse_hunk_selection,
};
pub use patch_rework::{PatchRework, render_rework_prompt, rework_notice};
pub use path_policy::PathPolicy;
pub use pending_decisions::{
    SupersededDecision, keep_newest_pending_decision, settle_older_pending_decisions,
};
pub use plan::{
    Evidence, PLANNED_CHECK_VERSION, PatchedFile, PlanReport, PlanStep, PlannedCheck, ReportedStep,
    StepOutcome, StepStatus, TaskPhase, TaskPlan, normalize_planned_check_directory,
};
pub use popular_skills::{
    NewerPopularVersion, PopularSkillListing, PopularSkillOrigin, PopularSkillReview,
    add_popular_skill, keep_own_skill_version, list_popular_skills, newer_popular_version,
    read_popular_skill, replace_with_popular_skill,
};
pub use process_registry::{
    ProcessIdentity, ProcessKind, ProcessRegistry, RegisteredProcess, RegistrationHandle,
    SweepDecision, SweepReport, SweepScope,
};
pub use profile::{
    ProfileCapabilities, ProfileId, ProfileImport, ProfileImportReview, ProfileSelection,
    custom_profile_ids, export_profile, import_profile, profile_import_base, review_profile_import,
    review_profile_rejections, select_profile, split_profile_keys,
};
pub use project_facts::{FactKind, ProjectFact, ProjectFacts, collect_facts};
pub use project_setup::{
    CheckKind, CommandHistory, CommandOrigin, OfferedSetup, ProjectSetup, RunsIn,
    SETUP_COMMAND_MAX_CHARS, SETUP_MAX_COMMANDS, SETUP_MAX_NOTES, SETUP_NOTE_MAX_CHARS,
    SetupChange, SetupCommand, SetupPart, SetupStore, TESTS_PLACEHOLDER, TaskOffer, TaskOfferKind,
    changed_sources, changed_tests, check_setup, draft_instructions_prompt, edit_setup,
    fill_related, recheck_sources, record_setup_run, remember_declared_setup, runnable_command,
    save_offered_setup, save_setup, task_offers, user_setup, verify_sources,
};
pub use protected_paths::{
    PROTECTED_PATH_PROMPT_PHRASES, ProtectedPath, ProtectedPathAction, ProtectedPathError,
    ProtectedPathKind, ProtectedPathPromptError, ProtectedPathPromptOutcome,
    ProtectedPathPromptResult, ProtectedPathRefusal, ProtectedPathRow, ProtectedPathSource,
    TASK_PROTECTED_PATHS_EVENT, TaskProtectedPathUpdate, TaskProtectedPaths,
    TaskProtectedPathsControl, TaskProtectedPathsEvent, canonicalize_protected_path,
    parse_protected_path_prompt, protected_path_update_outcome, resolve_active_protected_path,
};
pub use provenance::{
    MAX_REPAIR_FINDING_DETAILS_BYTES, MAX_REPAIR_TOTAL_DETAILS_BYTES, PostPatchResult,
    ProvenanceCheck, ProvenanceClassification, ProvenancePartition,
    REPAIR_FINDING_DETAILS_TRUNCATED, REPAIR_TOTAL_DETAILS_TRUNCATED, RepairTarget,
    VerificationAction, VerificationActionKind, baseline_line, build_partitions, classify,
    provenance_action, provenance_count, provenance_label, provenance_reason, provenance_summary,
    render_repair_request, repair_targets, without_tests_passing_alone,
};
pub use provider_capabilities::{
    CAPABILITY_STORE_FILE, CAPABILITY_STORE_VERSION, Capability, CapabilityState, CapabilityStore,
    DEFAULT_IMAGE_PIXELS_PER_TOKEN, ImageCalibration, ImageInputPermission, ImageInputSource,
    ImageTokenFormula, ImageTokenRule, MAX_REASON_CHARS, ModelCapabilityProfile, Observation,
    PublishedLimits, Reason, TruncationCheck, normalize_base_url,
};
pub use provider_probe::{
    PROBE_TOKEN, PROBE_VERSION, ProbeOptions, ProbeStep, ollama_truncation_warning, probe,
    probe_with_options, run_provider_test, store_provider_test,
};
pub use recovery::{
    PendingVerification, QUESTION_WAITING_HEADLINE, ReattachedApproval, RecoveredTask, abandon,
    classify_all, classify_session, headline, mark_failed, pending_verifications,
    read_pending_approval, reattach_pending_approvals, resume, resume_allowed,
    resume_blocked_reason,
};
pub use render::{
    render_markdown_to_ansi, render_markdown_to_html, render_markdown_to_html_with_file_links,
};
pub use repair_scope::{
    RepairScopeAction, RepairScopeActionKind, RepairScopeReasonGroup, RepairScopeReasonKind,
    RepairScopeReview,
};
pub use repository_map::{
    Degradation, DetectedRoot, ExcludedPath, ExclusionReason, MAX_ROOT_DEPTH, MapLoad, ProjectRoot,
    REPOSITORY_MAP_SCHEMA_VERSION, RebuildReason, RenderedMap, RepositoryMap, RepositoryMapStore,
    RootCommand, RootDetection, RootEvidence, RootOverride, RootOverrideEdit, VENDOR_DIRECTORIES,
    detect_roots, edit_root_overrides,
};
pub use repository_trust::{
    RepositoryAllowlistMigration, RepositoryConfigNotice, RepositoryTrustStore,
};
pub use request_preparation::{
    RequestPreparationInput, RequestPreparationOutcome, WITHIN_TURN_REQUEST_FORMAT_VERSION,
    WithinTurnCompactionAttempt, WithinTurnCompactionAttemptOutcome, prepare_request,
    request_threshold_tokens,
};
pub use secret_scanner::{Redaction, SecretFinding, SecretScanner};
pub use session::{
    ARCHIVE_RUNNING_WORKER_REFUSAL, ActionMarker, ArchivedFilter, CallModel, ChatMessage,
    CommandSessionApproval, ConsumedWorkerReturn, ContextPin, ContinuedTask, DanglingAction,
    ExportFormat, HandedPlan, MAX_STORED_THINKING_CHARS, MCP_SERVER_ORIGIN, MessageThinking,
    OriginFilter, PatchEvents, PatchFileDecision, PatchFileReview, PatchFileState, PatchRolledBack,
    PatchSuperseded, PendingApprovalRef, PlanApproval, SearchOptions, Session, SessionSearchHit,
    SessionSearchResult, SessionStore, Task, TaskModel, TaskStatus, TaskTerminalSettlement,
    TaskUsage, TurnNotes, TurnNotice, USER_ORIGIN, WorkerRecord, WorkerReturn,
    validate_plan_approval,
};
pub use session::{
    CodeNoteEvent, CodeNoteEventKind, CodeNoteFile, SetupQuestion, WorkingMemoryEvent,
    WorkingMemoryEventKind,
};
pub use setup_checks::{
    CheckScope, KnownDuration, OfferedCheck, SetupCheck, SetupPartSelection, SetupSelection,
    plan_setup_checks,
};
pub use skills::{
    ALLOWED_TOOLS_NOTE, DeclaredNeedNotice, DeclaredNeeds, InvalidSkill, MemoryNeed, NetworkNeed,
    SKILL_BUNDLED_FILE_MAX_BYTES, SKILL_CATALOGUE_DESCRIPTION_MAX_CHARS, SKILL_CATALOGUE_INTRO,
    SKILL_CATALOGUE_MAX_ENTRIES, SKILL_CATALOGUE_MAX_TOKENS, SKILL_INSTRUCTION_MAX_TOKENS,
    SKILL_INSTRUCTION_PARAGRAPH, SKILL_PACKAGES_PER_LOCATION_LIMIT, SelectedBy, SelectedSkill,
    SkillCatalogue, SkillCatalogueEntry, SkillFileRead, SkillListing, SkillManifest, SkillPackage,
    SkillPackageReview, SkillRefusal, SkillRefusalReason, SkillRefusalRecord, SkillReviewDecision,
    SkillSelection, SkillSource, SkillState, add_user_skill, audit_skill_refused,
    audit_skill_selected, enable_shown_user_skill, instructions_close_own_block,
    is_valid_skill_name, list_skills, load_package, read_package_for_review,
    read_selected_skill_file, read_skill_for_review, rehash, remove_user_skill,
    render_skill_instruction_block, resolve_package_file, review_skill, select_skill,
    set_skill_enabled, short_hash, shorten_catalogue_description, skill_catalogue,
    skill_instruction_closing_delimiter, skill_needs_hash, skill_package_hash, user_skill_folder,
};
pub use stagnation::{
    RepairStall, RepairStallReason, detect_repair_stall, proposed_patch_digest, repair_state_entry,
    task_diff_digest,
};
pub use steering::{SteeringNote, TurnSteering};
pub use symbol_index::{
    CachedRelationSet, HEURISTIC_HEDGE, MERGE_LINE_TOLERANCE, MatchQuality, Provenance, Relation,
    RelationKind, RelationTarget, RenderedSymbols, SYMBOL_INDEX_SCHEMA_VERSION, Symbol, SymbolFile,
    SymbolIndex, SymbolIndexStore, SymbolLoad, SymbolMatch, SymbolRef, SymbolReferences, merge,
    symbol_matches_json, symbol_references_json,
};
pub use task_budget::{
    ABSOLUTE_TASK_ACTION_ROUND_CEILING, ABSOLUTE_TASK_EXPLORATION_ROUND_CEILING,
    ABSOLUTE_TASK_INPUT_TOKEN_CEILING, ABSOLUTE_TASK_OUTPUT_TOKEN_CEILING, TaskBudgetDimension,
    TaskBudgetPolicy, TaskBudgetReview, TaskBudgetReviewRow, TaskExecutionBudget,
};
pub use task_changes::{
    ChangedLines, SessionTaskChanges, TaskChanges, TaskChangesReviewed, TaskChangesUndone,
    TaskFileChange, TaskFileReview, TaskFileStatus, TaskUndo,
};
pub use task_control::{
    BlockedStepChoice, PendingDecisionFacts, PendingDecisionKind, TaskAction, TaskActionInput,
    TaskActionTransport, TaskCommand, TaskComposer, TaskControl, TaskControlService,
    TaskOutcomeKind, TaskReasonGroup, TaskReasonGroupKind, TurnIndicatorState, TurnPendingDecision,
    TurnPresentation, TurnStopNotice, WORKER_STALE_PROGRESS_AFTER_MS, WorkerBoardGroup, WorkerDot,
    WorkerProcessState, WorkerSuggestion, WorkerTaskFacts, continuation_prompt,
    continuation_prompt_for, group_completion_reasons, pending_decision_presentation,
    returned_task_control, returned_task_control_with_outcome, turn_presentation,
    turn_presentation_with_outcome,
};
pub use task_outcomes::{
    TASK_TERMINAL_OUTCOME_FORMAT_VERSION, TaskCompactionFacts, TaskOutcomeFigures,
    TaskSegmentSnapshot, TaskTerminalOutcome, TaskTerminalOutcomeKind, approved_action_round_cap,
    approved_exploration_round_cap, dimension_label,
};
pub use task_segments::{
    SegmentContinuationDecision, SegmentContinuationInput, SegmentDeclineReason,
    SegmentProgressInput, SegmentTokenTotals, SegmentTotals, StoredTaskSegment,
    TASK_SEGMENT_FORMAT_VERSION, TaskRequestTokenAuthority, TaskSegmentEvent, TaskSegmentFinished,
    TaskSegmentPauseState, TaskSegmentStarted, authorize_task_request, decide_segment_continuation,
    progress_digest, task_request_output_cap,
};
pub use tree_walk::{WalkEvent, WalkFile, WalkSkip};
pub use validation::{
    CommandProposal, CommandRunRecord, CommandStore, ValidationOrchestrator,
    command_approval_prompt, resolve_command_directory,
};
pub use verification::{
    BROWSER_CHECK_PREFIX, BuildError, BuildErrors, BuildRecord, BuildReport, CARGO_BUILD_CHECK,
    CheckBaseline, CheckId, CheckOutcome, CheckProvenanceRecord, CheckReuse, CheckRun,
    CheckTermination, DeclaredFloor, DeclaredSource, DeferredCheck, FAILURE_FINGERPRINT_VERSION,
    FailedCheck, FailureFingerprint, FailureProvenance, FindingEvidence,
    GENERIC_IDENTITY_TAIL_TRUNCATED, IsolatedRerun, IsolatedRerunOutcome,
    MAX_GENERIC_IDENTITY_TAIL_BYTES, MAX_REPAIR_STATE_ENTRIES, RepairStateEntry, ReportBaseline,
    ReportDisplay, ScopedSelection, Selection, SkipReason, SkippedCheck, SubprojectResult,
    SubprojectState, Verdict, VerdictKind, VerificationDue, VerificationEvent, VerificationOutcome,
    VerificationReport, VerificationState, baseline_finished_label, baseline_result_word,
    build_checks_for_change, detected_checks_of_roots, floor_checks_with_declared,
    fold_verification, is_documentation, plan_floor_of_roots, propose_checks,
    propose_scoped_checks, scoped_selection, select_roots, undecided_actions,
};
pub use visible_text::{visible_line, visible_text};
pub use web_diagnostics::{
    WEB_SCENARIO_ACTIONS, WebConsoleEntry, WebDiagnosticArtifact, WebDiagnosticCall,
    WebDiagnosticDetails, WebDiagnosticKind, WebDiagnosticRecord, WebDiagnosticReport,
    WebDiagnosticsRunner, WebDiagnosticsRunnerHandle, WebDomSummary, WebFailedRequest,
    WebScenarioStep, WebSourceLocation, url_host,
};
pub use within_turn_compaction::{
    CompactedResultFact, CompactedToolKind, CompletedToolCall, CompletedToolRound,
    MAX_MANIFEST_EXCERPT_CHARS, ToolIdentity, ToolIdentityKind, ToolResultOutcome,
    WITHIN_TURN_MANIFEST_VERSION, WithinTurnCompaction, WithinTurnCompactionInvalidInput,
    WithinTurnCompactionOutcome, WithinTurnCompactionRefusal, WithinTurnCompactionRequest,
    compact_within_turn,
};
pub use working_memory::{
    NewWorkingMemory, SeenWorkingMemory, StoredWorkingMemory, WORKING_MEMORIES_PER_SCOPE,
    WORKING_MEMORY_HOW_TO_APPLY_MAX_CHARS, WORKING_MEMORY_KEPT_VERSIONS,
    WORKING_MEMORY_REASON_MAX_CHARS, WORKING_MEMORY_TEXT_MAX_CHARS, WORKING_MEMORY_TITLE_MAX_CHARS,
    WorkingMemory, WorkingMemoryError, WorkingMemoryFieldLimit, WorkingMemoryKind,
    WorkingMemoryRefusal, WorkingMemoryResult, WorkingMemoryScope, WorkingMemoryStore,
    WorkingMemoryTexts, grants_permission,
};
pub use workspace_engine::WorkspaceEngine;
