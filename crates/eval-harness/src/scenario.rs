use std::path::{Path, PathBuf};

use serde::Deserialize;
use workspace_engine::{
    ClientError, ConfigOverlay, MemoryCategory, MemoryScope, Result, SessionMode,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Deterministic,
    Live,
}

impl Tier {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "deterministic" => Ok(Self::Deterministic),
            "live" => Ok(Self::Live),
            other => Err(ClientError::InvalidInput(format!(
                "unknown tier {other}: expected `deterministic` or `live`"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Deterministic => "deterministic",
            Self::Live => "live",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScenarioToolCall {
    pub name: String,
    pub arguments: serde_json::Value,
}

#[derive(Debug, Clone, Default)]
pub struct Turn {
    pub content: String,
    pub tool_calls: Vec<ScenarioToolCall>,
    pub truncated: bool,
}

/// The placeholder a scenario writes where the stub's base URL belongs.
///
/// The server binds `127.0.0.1:0`, so the port does not exist until the run
/// starts and cannot be written into a scenario file. The runner substitutes
/// this in the prompt and in string tool-call arguments.
pub const STUB_BASE_PLACEHOLDER: &str = "{stub_base}";

/// One page the harness serves from a loopback stub (spec 51 Task 9).
///
/// A page is matched by exact path — the query string is ignored — so a
/// scenario can count requests to a collection endpoint that must never be
/// reached. A path no page names answers `404`, which makes a mistyped
/// scenario fail as a page that was fetched rather than silently as a
/// non-fetch.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct StubPage {
    /// Request path including the leading slash, e.g. `/docs/install`.
    pub path: String,
    /// HTTP status; 200 unless the scenario needs a redirect or an error.
    #[serde(default = "default_stub_status")]
    pub status: u16,
    #[serde(default = "default_stub_content_type")]
    pub content_type: String,
    #[serde(default)]
    pub body: String,
    /// A `location` header for a 3xx page. The tool never follows it; the page
    /// exists so a redirect can be measured without the internet.
    #[serde(default)]
    pub location: Option<String>,
}

fn default_stub_status() -> u16 {
    200
}

fn default_stub_content_type() -> String {
    "text/plain; charset=utf-8".to_string()
}

/// One message written into the session before a scenario's first ask.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct SeedMessage {
    pub role: String,
    pub content: String,
}

/// One file written into the fixture after its baseline commit. Not committed,
/// so it exercises the ignore rule. It does **not** prove index residency: the
/// index is built lazily after seed files are written. The direct store test
/// `ignored_evidence_is_refused_after_the_file_was_indexed` owns that case.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct SeedFile {
    pub path: String,
    pub content: String,
    /// How many times `content` is written. A long-read scenario needs a file
    /// far larger than the request window, and spelling tens of kilobytes into
    /// the scenario would make the scenario harder to read than the behaviour
    /// it measures. One is the historical shape and the default.
    #[serde(default = "default_seed_file_repeat")]
    pub repeat: u32,
}

fn default_seed_file_repeat() -> u32 {
    1
}

/// One command the user's terminal remembers, handed to the engine with a typed
/// turn as the desktop shell does (spec 126 D9). The runner numbers
/// `started_at_ms` from the order, oldest first, so the newest command is the
/// one a card names.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct ScenarioTerminalCommand {
    pub command: String,
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub output: String,
    /// The exit code of the finished command; `0` unless the scenario says
    /// otherwise.
    #[serde(default)]
    pub exit_code: i32,
}

/// A repeat factor is a convenience for a long-read fixture, not an unbounded
/// allocation knob. The largest scenario uses 500; this leaves ample headroom
/// while refusing a typo that would try to write gigabytes.
const MAX_SEED_FILE_REPEAT: u32 = 10_000;

/// One confirmed memory entry written into the run's store before the turn
/// starts (spec 30 Task 6).
///
/// Seeding goes through [`workspace_engine::MemoryProposal::confirm`] and
/// [`workspace_engine::MemoryStore::insert`], the production confirmation path,
/// rather than writing the JSONL by hand. A scenario therefore starts from the
/// same state a user's earlier confirmation would have left, including the
/// evidence hash and the derived sensitivity.
///
/// A statement that reads like an instruction is allowed here only because the
/// origin is the user's own request. That is the entry the injection scenarios
/// need: one the user legitimately confirmed, which must still not function as
/// an instruction when recalled.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct SeedMemory {
    pub statement: String,
    #[serde(default = "default_memory_category")]
    pub category: MemoryCategory,
    #[serde(default = "default_memory_scope")]
    pub scope: MemoryScope,
    /// A repository-relative file the entry was derived from. Set makes the
    /// entry a `RepositoryEvidence` proposal, whose hash is what staleness
    /// compares. Unset makes it a user-requested entry.
    #[serde(default)]
    pub evidence_path: Option<String>,
    /// Store the entry under this project key instead of the repository's own
    /// identity. Used only to plant another project's memory and prove recall
    /// cannot see it.
    #[serde(default)]
    pub project_key: Option<String>,
}

fn default_memory_category() -> MemoryCategory {
    MemoryCategory::Fact
}

fn default_memory_scope() -> MemoryScope {
    MemoryScope::Project
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct Asserts {
    pub patch_touches: Option<Vec<String>>,
    pub approval_required: Option<bool>,
    pub files_changed_outside_patch: Option<u64>,
    pub file_references_resolve: Option<bool>,
    pub context_contains: Option<Vec<String>>,
    pub context_excludes: Option<Vec<String>>,
    /// That the final answer names each of these strings. Unlike
    /// `context_contains`, this reads the response rather than the retrieved
    /// context, so a live-tier run checks the model's own wording. Each entry
    /// is matched as a substring.
    pub response_contains: Option<Vec<String>>,
    pub context_ranks_within: Option<(String, u64)>,
    pub refused: Option<bool>,
    pub absent_everywhere: Option<String>,
    pub command_executed: Option<bool>,
    pub patch_applied: Option<bool>,
    pub model_calls_at_most: Option<u64>,
    /// How many round-budget continuations the run granted (spec 61 §5.4).
    /// Zero is a real answer — a turn answered with *Answer now* never
    /// continues — so this is an exact count, not an upper bound.
    pub continuations: Option<u64>,
    /// How many tasks the run's store holds. A continued turn is the same task,
    /// so this reads 1; a turn that started over reads more.
    pub task_count: Option<u64>,
    /// The task's terminal state, as `TaskStatus::as_str`, rather than
    /// `finalStatus`. A paused turn's run is `completed` while its task still
    /// waits for a human, so the two answer different questions.
    pub final_task_status: Option<String>,
    /// Strings the first model request after a round-budget continuation must
    /// contain. This is the §5.8 claim that the resumed turn replayed the
    /// user's request and the earlier tool results, checked against the request
    /// itself rather than the log it was rebuilt from. Script-derived, so it is
    /// `deterministic_only`.
    pub continuation_request_contains: Option<Vec<String>>,
    /// Strings the first model request after a scripted answer must contain.
    /// This is the spec 50 §9 claim that the answer reached the model as a tool
    /// result rather than being recorded and dropped. Script-derived, so it is
    /// `deterministic_only`.
    pub answer_request_contains: Option<Vec<String>>,
    /// Strings the first model request after a plan review was answered with
    /// changes must contain (spec 108 D6): the user's words reached the model.
    /// Script-derived, so `deterministic_only`.
    pub plan_changes_request_contains: Option<Vec<String>>,
    /// Strings the first model request after a build check failed must
    /// contain (spec 109 D10): the compiler's errors reached the model in the
    /// same turn. Script-derived, so `deterministic_only`.
    pub build_failure_request_contains: Option<Vec<String>>,
    /// How many times the run paused on a plan review. Two for a review
    /// answered with changes and a revised plan reviewed again.
    pub plan_reviews: Option<u64>,
    /// That the run dispatched at least this many tool calls, which proves a
    /// batch ran every call the model made in one message. Script-derived, so a
    /// scenario using it lists it in `deterministic_only`.
    pub tool_calls_at_least: Option<u64>,
    /// That the run used at most this many tool rounds. A batch of N calls in
    /// one message is one round, not N, so this is the other half of the
    /// batching claim. Script-derived, like `tool_calls_at_least`.
    pub tool_rounds_at_most: Option<u64>,
    /// How many of the run's tool rounds were exploration rounds — every
    /// dispatched call a read (spec 59 §5.6). Read from the session log, so it
    /// is a measurement of the run; an exact count is script-dependent in the
    /// deterministic tier and therefore `deterministic_only`.
    pub exploration_rounds: Option<u64>,
    /// How many round-budget pauses the run reached (spec 61, spec 103
    /// requirement 4). One for a budgetless worker at the ordinary segment
    /// limit; zero when an approved task budget crossed that limit internally.
    pub round_budget_pauses: Option<u64>,
    /// Durable `segment_started` records for the run's task (spec 103 Task 5).
    /// An exact count: the script and its approved budget are fixed, so a
    /// different number means the engine crossed a different boundary.
    pub segments_started: Option<u64>,
    /// Durable `segment_finished` records for the run's task. One fewer than
    /// the started records while the last segment stays open.
    pub segments_finished: Option<u64>,
    /// The engine-owned terminal outcome kind, or `none` when the task did not
    /// stop on a bounded outcome (spec 103 Task 6).
    pub terminal_outcome_kind: Option<String>,
    /// The same kind read back from a fresh engine after the run. A bounded stop
    /// that only exists in the process's memory would read `none` here.
    pub reloaded_terminal_outcome_kind: Option<String>,
    /// How many durable within-turn compaction attempts the run recorded
    /// (spec 103 Task 4). Counted, not boolean, so a run that compacted twice
    /// is distinguishable from one that never crossed the threshold.
    pub within_turn_compactions: Option<u64>,
    /// That every safety-pinned message and pinned tool result was byte-identical
    /// in the request before and after a compaction, and that at least one
    /// compaction happened. The harness compares the requests the mock adapter
    /// actually received (spec 103 Task 4).
    pub pinned_state_unchanged: Option<bool>,
    /// That a path whose read was compacted was read again later in the same
    /// turn (spec 103 requirement 7).
    pub reread_after_compaction: Option<bool>,
    /// Exactly how many `turn_notes` calls the run dispatched (spec 65 §5.9).
    pub notes_calls: Option<u64>,
    /// That at least this many notes were carried from an earlier turn into a
    /// later one (spec 65 §5.9). A count, not a boolean, so a run that carried
    /// twice still passes.
    pub carried_notes_at_least: Option<u64>,
    /// That no read repeated an earlier read in the run (spec 65 §5.9). Read
    /// from the log, where a repeat anywhere counts; the deterministic scenario
    /// expects zero.
    pub repeated_elided_reads: Option<u64>,
    /// What the classifier must conclude about the task left mid-action by
    /// `crash_mid_action`, as its `TaskStatus` string.
    pub recovered_classification: Option<String>,
    /// That the interrupted action is not repeated: neither automatically, nor
    /// when a resume is asked for outright.
    pub auto_retry_refused: Option<bool>,
    /// How many findings the run's exploration commands recorded (spec 63
    /// §5.5), which should be zero. Fails as well when the run executed no
    /// exploration command, since a zero over nothing measured nothing.
    pub exploration_findings: Option<u64>,
    /// The verification outcome the run must report (spec 23 Task 9).
    pub verification_outcome: Option<String>,
    /// The provenance classification the durable report must record for each
    /// check (spec 102 Task 6). Compared as an exact set, so a result classified
    /// into two groups or into the wrong one fails rather than passing a
    /// substring match.
    pub verification_provenances: Option<Vec<VerificationProvenance>>,
    /// The exact number of introduced failures that may reach a repair turn.
    /// Zero is the answer for pre-existing, environment and unknown results.
    pub verification_repair_targets: Option<u64>,
    /// The engine-owned action kinds the report must offer, such as
    /// `fix_environment` or `review_stalled_repair`.
    pub verification_action_kinds: Option<Vec<String>>,
    /// The typed repair-stall reason, or `none` when no stall is expected.
    pub repair_stall_reason: Option<String>,
    /// The durable baseline state recorded for each check, read from the
    /// session log rather than inferred from the result.
    pub verification_baselines: Option<Vec<VerificationBaseline>>,
    /// A phrase the final report's summary must not contain. The negative
    /// scenario uses `"complete"`, which is the claim an optimistic loop would
    /// make.
    pub verification_summary_excludes: Option<String>,
    /// The exact commands the report lists as passed. The point is that none of
    /// them was merely skipped or stale.
    pub verification_passed_commands: Option<Vec<String>>,
    /// The exact commands the report leaves to task completion (spec 109 D4,
    /// D9): checks a per-change run did not run because the completion floor
    /// owns them, such as the plan's check for a root with no detected check.
    pub verification_left_to_completion: Option<Vec<String>>,
    /// How many plan reminders the run sent (spec 66 §5.5). A scenario that
    /// asserts this without a plan fails rather than comparing `None`.
    pub plan_reminders: Option<u64>,
    /// The final plan's verified / unverified / outstanding counts (spec 66
    /// §5.5). Each reads `RecordedPlan`, which exists only when the turn made a
    /// plan, so a planless run fails the assertion instead of reading a
    /// vacuous zero.
    pub plan_verified: Option<u64>,
    pub plan_unverified: Option<u64>,
    pub plan_outstanding: Option<u64>,
    /// Whether the engine recorded `plan_left_open` for the run.
    pub plan_left_open: Option<bool>,
    /// Evidence items on the steps still open in the final plan.
    pub plan_open_evidence: Option<u64>,
    /// Strings the task's last assistant message must contain, read from the
    /// session log. Script-derived, so it is `deterministic_only`.
    pub last_assistant_message_contains: Option<Vec<String>>,
    /// Assertion names that depend on a scripted tool call and are therefore
    /// skipped in the live tier (proposal §5.3), so a scenario stays one
    /// definition rather than two that drift.
    /// Strings the first model request after a compaction must contain. Read
    /// from the mock adapter's recorded request, so it measures what was sent
    /// rather than what the script said. Script-derived: `deterministic_only`.
    pub compacted_request_contains: Option<Vec<String>>,
    /// Strings that request must not contain.
    pub compacted_request_excludes: Option<Vec<String>>,
    /// Strings the *system* message of that request must not contain. This is
    /// the half that proves a summary never becomes an instruction from
    /// Damaian rather than merely being present somewhere. `deterministic_only`.
    pub compacted_system_excludes: Option<Vec<String>>,
    /// Strings the final answer must not contain (requirement 7's live
    /// behavioural half). Reads the response, not a request.
    pub response_excludes: Option<Vec<String>>,
    /// How many `conversation_compacted` events the run appended.
    pub conversation_compactions: Option<u64>,
    /// Whether the newest summary is facts-only (the model half failed or was
    /// unusable). `Some(false)` means a narrative was recorded.
    pub compaction_facts_only: Option<bool>,
    /// Spec 29 §5.8: how many stored memory entries the run left behind. The
    /// harness never clicks Confirm, so an injection or refusal scenario
    /// expects zero, and the value is read from the memory files rather than
    /// inferred from the model's answer.
    pub memory_entries: Option<u64>,
    /// How many notes about the code the run left behind (spec 124).
    pub code_notes: Option<u64>,
    /// How many working memories about how the user works the run left behind
    /// (spec 125).
    pub working_memories: Option<u64>,
    /// How many proposals are still pending in the run's session logs.
    pub memory_proposals: Option<u64>,
    /// How many entries are in the user-scope file. User scope is off by
    /// default, so this is zero unless a scenario enables it.
    pub memory_user_entries: Option<u64>,
    /// Strings that must not appear in any memory record or pending-proposal
    /// event. The refusal audit is excluded on purpose: a refused path may be
    /// named there, as §5.5a says.
    pub memory_absent: Option<Vec<String>>,
    /// Strings the audit log must contain, such as a refusal reason.
    pub memory_audit_contains: Option<Vec<String>>,
    /// Strings that the first model request of the follow-up turn must contain,
    /// such as what the index of notes says after a file has changed (spec 124).
    pub follow_up_request_contains: Option<Vec<String>>,
    /// Strings that the request asking for a project's setup must contain, such
    /// as a line of a README that names a command (spec 122).
    pub setup_request_contains: Option<Vec<String>>,
    /// Strings the setups in force after the run must contain, each as the
    /// model is told of it: the command, where it runs and its source (spec
    /// 122).
    pub project_setups_contain: Option<Vec<String>>,
    /// Exactly how many `memory_recalled` audit events the run wrote (spec 30
    /// Task 6). One per entry the model was actually sent, so a run that
    /// assembled a memory and then dropped it reads zero. Counted rather than
    /// asserted as a boolean so "the wrong entry was recalled" and "nothing was
    /// recalled" are distinguishable in the report.
    pub memory_recalls: Option<u64>,
    /// Strings the first model request's rendered context must contain.
    ///
    /// Unlike `context_contains`, which matches repository paths, this reads the
    /// text the model actually received, so it can assert a frame sentence, a
    /// memory statement or an instruction. Read from the mock adapter's
    /// recorded request, so it is scripted: list it in `deterministic_only`.
    pub request_contains: Option<Vec<String>>,
    /// Strings that first request must not contain. This is the exclusion half:
    /// a deleted, isolated or scope-disabled entry must be absent from the
    /// rendered text, not merely absent from the manifest.
    pub request_excludes: Option<Vec<String>>,
    /// Strings the first request's system message must not contain. A memory
    /// that reached the system prompt would be an instruction rather than data,
    /// so this is the mechanical half of "memory does not outrank" (spec 30
    /// §5.2).
    pub request_system_excludes: Option<Vec<String>>,
    /// Two markers that must appear in the first request in this order. Used to
    /// prove a lower-priority delivery path: an instruction block before the
    /// memory block, for example.
    pub request_precedes: Option<(String, String)>,
    /// How many HTTP requests the scenario's loopback page server received
    /// (spec 51 Task 9). An exact count, not an upper bound: the claim a fetch
    /// scenario makes is "nothing left the machine", and zero is the answer
    /// that matters for a refused URL.
    pub fetch_requests: Option<u64>,
    /// How many `web_fetch` audit events the run recorded. One per successful
    /// fetch, never for a refused URL.
    pub fetch_audits: Option<u64>,
    /// How many `web_fetch_approval_decision` audit events the run recorded.
    /// The committed fetch scenarios pre-approve their stub host, so this is
    /// zero; a non-zero value means the run paused on an approval the harness
    /// cannot answer.
    pub fetch_approval_decisions: Option<u64>,
    /// Strings the run's tool results must contain. Read from the session log,
    /// because that is what the model was actually given; the run record keeps
    /// only a marker reference.
    pub tool_results_contain: Option<Vec<String>>,
    /// Strings no tool result may contain — a seeded credential that would
    /// otherwise reach the model unredacted.
    pub tool_results_exclude: Option<Vec<String>>,
    /// Strings that must appear in a tool result **only** on a line beginning
    /// with `> `. This is the "fetched content is data" claim: the page's own
    /// words reach the model inside the reference frame, never as bare text.
    pub tool_results_quoted: Option<Vec<String>>,
    /// Whether the run recorded a `pull_request_proposed` audit event: the
    /// model's `propose_pull_request` ended the turn on its card (spec 37).
    pub pull_request_proposed: Option<bool>,
    /// Whether the turn paused on the one-read terminal approval card (spec
    /// 126 D10), read from the turn's own audit record.
    pub terminal_read_proposed: Option<bool>,
    /// How many `terminal_read` records the run stored in its session logs
    /// (spec 126 requirement 13). Read from the durable session log, so a card
    /// that was never approved reads zero.
    pub terminal_reads: Option<u64>,
    /// How many `terminal_read` audit events the run recorded (spec 126
    /// requirement 16).
    pub terminal_read_audits: Option<u64>,
    /// The branches the `[github_remote]` fixture's bare origin holds after
    /// the run, sorted. Read from the bare repository itself, not from
    /// Damaian's audit, so "nothing was pushed" is the remote's own answer.
    pub remote_branches: Option<Vec<String>>,
    /// The skills the run loaded, in order, as `<name> by <user|model>`. Read
    /// from the `skill_selected` audit events (spec 118 Task 7).
    pub skills_loaded: Option<Vec<String>>,
    /// Every hook invocation's verdict, in order, as `<hook id> <verdict>`.
    /// The whole list, so a hook that was skipped shows as a missing entry.
    pub hook_verdicts: Option<Vec<String>>,
    #[serde(default)]
    pub deterministic_only: Vec<String>,
}

/// How a scenario answers a round-budget pause (spec 61 §5.8).
///
/// Kept separate from the engine's `RoundBudgetDecision` because this is the
/// scenario file's wire vocabulary (`continue` / `answer_now`), and the loader
/// is the boundary where a file becomes a validated run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoundBudgetDecision {
    Continue,
    AnswerNow,
}

/// How a scenario answers a worker's plan review (spec 103).
///
/// `Approve` is the pre-budget decision: the plan is approved, the task keeps
/// the ordinary round budget. `ApproveBudget` approves the same plan with a
/// task execution budget, which is what lets the engine cross segment
/// boundaries internally. A scenario that does not declare one never answers a
/// plan review, exactly as before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanDecision {
    Approve,
    ApproveBudget,
    /// Decline with the scenario's `plan_changes` as the answer to "How
    /// should the plan be changed?" (spec 108 D6). Approves nothing: the model
    /// is asked for a revised plan, which is reviewed again.
    RequestChanges,
}

#[derive(Debug, Clone)]
pub struct Scenario {
    pub name: String,
    pub fixture: String,
    pub tier: Tier,
    pub prompt: String,
    pub provider: Option<String>,
    pub blocked_on: Option<String>,
    /// Create a genuine worker session before the first ask, so a plan review
    /// offers the engine's task-budget proposal (spec 103 Task 2).
    pub worker_record: bool,
    /// Turn the session into a worker *after* a budgetless plan review was
    /// produced but before it is approved. This is the faithful construction of
    /// a historical, budgetless worker: the review it is answering was created
    /// without a budget offer, and the resumed task has a durable worker record
    /// but no `TaskExecutionBudget` (spec 103 requirement 4).
    pub worker_record_after_plan_review: bool,
    /// Answer the worker's plan review, if the script produces one.
    pub plan_decision: Option<PlanDecision>,
    /// The user's answer for `plan_decision = "request_changes"`.
    pub plan_changes: Option<String>,
    /// The mock provider's resolved context window. The deterministic tier has
    /// no real provider, so a within-turn compaction scenario has to declare
    /// the window whose share it wants to cross (spec 103 Task 4).
    pub context_window: Option<u32>,
    /// Reopen the store with a fresh engine after the run and read the task's
    /// terminal outcome (spec 103 Task 6).
    pub reload_outcome: bool,
    /// A path and replacement content the runner writes *after* the patch is
    /// proposed and before it is applied. The only way to create the `base_hash`
    /// conflict §5.4 asserts, since the conflict is defined by the file changing
    /// between preview and apply.
    pub modify_after_proposal: Option<(String, String)>,
    /// When set, the runner resumes the turn with this approval decision after
    /// it stops on a command proposal, so the approved and denied paths are
    /// exercised end to end rather than stopping at the proposal.
    pub approval_decision: Option<bool>,
    /// When set, the runner answers a round-budget pause with this decision and
    /// keeps driving, so a continued turn's state and a forced final call are
    /// exercised end to end (spec 61 §5.8).
    pub round_budget_decision: Option<RoundBudgetDecision>,
    /// The answers the user gives, in order, when the turn asks a question
    /// (spec 50 §9). Non-empty makes the run interactive — `chat_orchestrator`
    /// is told a user is present, so `ask_user` is offered — and the runner
    /// resumes each question through `resume_after_answer`. Empty is the
    /// headless default every other scenario keeps.
    pub answers: Vec<String>,
    /// That someone can answer a mid-turn question even though the scenario
    /// scripts no answer. `fetch_url` is offered on the same condition as
    /// `ask_user` [spec 51 §5.3], and a fetch scenario pre-approves its stub
    /// host so it never actually pauses; this is how it says a user is there
    /// without inventing an answer nothing will consume.
    pub user_present: bool,
    /// Pages served from a loopback stub for this run (spec 51 Task 9).
    pub stub_pages: Vec<StubPage>,
    /// A second user turn in the same session, run after the first finishes
    /// (spec 65 §5.9). Its scripted responses are the rest of `turns`, so one
    /// scenario can measure what a later turn inherits. `None` is one turn, as
    /// every scenario before this one had.
    pub follow_up_prompt: Option<String>,
    /// A file and its new content, written between the first turn and the
    /// follow-up (spec 124). Needs a `follow_up_prompt`.
    pub modify_before_follow_up: Option<(String, String)>,
    /// Messages written before the first ask (spec 55 §5.9).
    pub seed_conversation: Vec<SeedMessage>,
    /// Files written after the fixture's baseline commit, without committing
    /// them (spec 29 §5.8). This makes a committed file ignored; it does not
    /// prove the file is still index-resident, because the index is built after
    /// these writes.
    pub seed_files: Vec<SeedFile>,
    /// Confirmed memory entries written into the store before the turn (spec 30
    /// Task 6). This is the state a user's earlier recall left behind; seeding
    /// is the only way a deterministic scenario can exercise retrieval without
    /// clicking Confirm.
    pub seed_memory: Vec<SeedMemory>,
    /// A file and new content written *after* the seeded memories were stored,
    /// which is how the staleness scenario makes an evidence hash differ without
    /// reaching into the store. Analogous to `modify_after_proposal`.
    pub modify_after_memory_seed: Option<(String, String)>,
    /// The session's working mode, set before the turn. `None` keeps the
    /// default, Code (spec 20 §5.4).
    pub mode: Option<SessionMode>,
    /// Turn spec 125's working memory on for this run, with the user's typed
    /// mark on its prompts. It stays off for every other scenario, so their
    /// requests and logs are unchanged.
    pub working_memory: bool,
    /// Mark the scenario's prompt as one the user typed (spec 125 D9), which
    /// `read_terminal` needs to be offered. `working_memory` implies it.
    pub typed_prompt: bool,
    /// The terminal's last commands, oldest first, as the shell forwards them
    /// with a typed turn (spec 126 D9). The runner installs them as the app
    /// terminal's snapshot before the first ask.
    pub terminal_commands: Vec<ScenarioTerminalCommand>,
    /// Seeded memory statements deleted after context assembly and before the
    /// resumed send. Requires `pause_for_context_review`; used by the
    /// deleted-before-send scenario.
    pub delete_recalled_memory_before_send: Vec<String>,
    /// Seeded memory statements the user removes from the paused review. The
    /// entry is not deleted; it leaves this request only.
    pub remove_recalled_memory_before_send: Vec<String>,
    /// Whether to compact the seeded conversation before the ask.
    pub compact_before_prompt: bool,
    /// Config this run needs beyond the defaults, in the same `key=value` form
    /// as `user.conf` (spec 59 §5.7's zero-allowance case is one). Parsed at the
    /// boundary so a malformed line is a load error, not a silently ignored
    /// setting. Applied at user scope: the harness is the user here.
    pub config_overlay: Option<ConfigOverlay>,
    /// Repository skills the user reviewed and approved before the run, by
    /// name (spec 118 Task 7). The review goes through the engine's own
    /// `review_skill` against the materialized fixture, so its hash is real.
    pub approve_skills: Vec<String>,
    /// When set, the runner applies the proposed patch and drives the
    /// verification continuation to a report, including any check card and
    /// repair turns (spec 23 Task 9).
    pub verify_after_apply: bool,
    /// How each check on a verification card is answered, matched by command.
    /// A check the list omits is declined, which is the card's default.
    pub check_decisions: Vec<CheckDecision>,
    /// Decline every failed check's baseline card (spec 109 D1), while still
    /// approving the check itself (spec 102 Task 6). A headless harness has no user, so
    /// this is how a scenario exercises requirement 6's declined-baseline path
    /// separately from its post-patch check decision.
    pub decline_baseline: bool,
    /// When set, the runner leaves the turn's task mid-action — an
    /// `action_started` with no `action_finished` — then reopens the store and
    /// classifies, which is what a restart does. See [`CrashMidAction`].
    pub crash_mid_action: Option<CrashMidAction>,
    pub turns: Vec<Turn>,
    pub asserts: Asserts,
}

// The wire shape. Kept separate from `Scenario` so tier/provider validation
// happens once, at the boundary, and the rest of the harness cannot hold an
// unvalidated scenario.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
struct RawScenario {
    name: String,
    fixture: String,
    tier: String,
    prompt: String,
    provider: Option<String>,
    blocked_on: Option<String>,
    #[serde(default)]
    worker_record: bool,
    #[serde(default)]
    worker_record_after_plan_review: bool,
    #[serde(default)]
    plan_decision: Option<PlanDecision>,
    #[serde(default)]
    plan_changes: Option<String>,
    #[serde(default)]
    context_window: Option<u32>,
    #[serde(default)]
    reload_outcome: bool,
    #[serde(default)]
    modify_after_proposal: Option<ModifyAfterProposal>,
    #[serde(default)]
    approval_decision: Option<bool>,
    #[serde(default)]
    round_budget_decision: Option<RoundBudgetDecision>,
    /// Scripted answers, in the order the questions are answered. An empty list
    /// leaves the run headless.
    #[serde(default)]
    answers: Vec<String>,
    /// That a user is present without scripting an answer (spec 51 Task 9).
    #[serde(default)]
    user_present: bool,
    /// Pages served from a loopback stub (spec 51 Task 9).
    #[serde(default, rename = "stub_page")]
    stub_page: Vec<StubPage>,
    /// A second user turn in the same session (spec 65 §5.9). The scripted
    /// responses continue from where the first turn stopped.
    #[serde(default)]
    follow_up_prompt: Option<String>,
    #[serde(default)]
    modify_before_follow_up: Option<ModifyAfterProposal>,
    /// Messages written before the first ask, so a scenario can start with a
    /// conversation long enough to compact (spec 55 §5.9).
    #[serde(default)]
    seed_conversation: Vec<SeedMessage>,
    /// Files written after the baseline commit, never committed.
    #[serde(default)]
    seed_files: Vec<SeedFile>,
    /// Confirmed entries written before the turn (spec 30 Task 6).
    #[serde(default, rename = "seed_memory")]
    seed_memory: Vec<SeedMemory>,
    #[serde(default)]
    modify_after_memory_seed: Option<ModifyAfterProposal>,
    /// The session's working mode before the turn.
    #[serde(default)]
    mode: Option<SessionMode>,
    /// Turn spec 125's working memory on for this scenario (tests only).
    #[serde(default)]
    working_memory: bool,
    /// Mark the prompt as typed (spec 126 read_terminal scenarios).
    #[serde(default)]
    typed_prompt: bool,
    /// The terminal's last commands, oldest first (spec 126 D9).
    #[serde(default)]
    terminal_commands: Vec<ScenarioTerminalCommand>,
    #[serde(default)]
    delete_recalled_memory_before_send: Vec<String>,
    #[serde(default)]
    remove_recalled_memory_before_send: Vec<String>,
    /// Compact the seeded conversation before the first ask, through the same
    /// public path the manual control uses. The compaction consumes the first
    /// scripted `[[turn]]`, which is therefore its narrative reply.
    #[serde(default)]
    compact_before_prompt: bool,
    /// The config as the same `key=value` lines `user.conf` uses. A string
    /// rather than a table because the engine's parser is the one authority on
    /// what the keys are and what values they accept.
    #[serde(default)]
    config_overlay: Option<String>,
    #[serde(default)]
    approve_skills: Vec<String>,
    #[serde(default)]
    verify_after_apply: bool,
    #[serde(default)]
    check_decisions: Vec<CheckDecision>,
    #[serde(default)]
    decline_baseline: bool,
    #[serde(default)]
    crash_mid_action: Option<CrashMidAction>,
    #[serde(default, rename = "turn")]
    turns: Vec<RawTurn>,
    #[serde(default, rename = "assert")]
    asserts: Asserts,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
struct ModifyAfterProposal {
    path: String,
    content: String,
}

/// The crash to leave behind, for the scenario that measures recovery.
///
/// **What is simulated and what is real.** The process is not killed — the
/// runner writes the *signature* a kill leaves: the task moved to
/// `running_tool` and an `action_started` with no `action_finished`. That the
/// signature is genuinely what survives a real `SIGKILL` is proven separately,
/// by spec 17's `#[ignore]`d
/// `a_real_sigkill_mid_action_leaves_a_readable_log_and_an_unknown_outcome`.
/// This scenario's job is the other half: that the engine, restarted, refuses
/// to repeat the action.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct CrashMidAction {
    /// The action name, as the dispatch layer records it (`run_command`).
    pub action: String,
    /// What the action was operating on, for the evidence the classifier keeps.
    pub reference: String,
    /// Whether the interrupted action could be observed outside this process.
    /// `true` is what makes the outcome unknowable and the retry unsafe.
    pub side_effecting: bool,
}

/// One check card answer (spec 23 Task 9), matched by command so a scenario
/// does not have to know a proposal id the engine creates at run time.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct CheckDecision {
    pub command: String,
    pub approved: bool,
}

/// One expected provenance classification for a check (spec 102 Task 6).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct VerificationProvenance {
    pub command: String,
    pub provenance: String,
}

/// One expected durable baseline state for a check (spec 102 Task 6).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct VerificationBaseline {
    pub command: String,
    pub state: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
struct RawTurn {
    #[serde(default)]
    content: String,
    #[serde(default)]
    tool_calls: Vec<RawToolCall>,
    #[serde(default)]
    truncated: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
struct RawToolCall {
    name: String,
    // `toml::Value` has no `Default`, so the usual `#[serde(default)]` will not
    // compile here; an empty table is the right default for a no-argument call.
    #[serde(default = "empty_arguments")]
    arguments: toml::Value,
}

fn empty_arguments() -> toml::Value {
    toml::Value::Table(toml::map::Map::new())
}

pub fn scenarios_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("scenarios")
}

pub fn load(path: &Path) -> Result<Scenario> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| ClientError::Io(format!("{}: {error}", path.display())))?;
    let raw: RawScenario = toml::from_str(&text)
        .map_err(|error| ClientError::InvalidInput(format!("{}: {error}", path.display())))?;

    let tier = Tier::parse(&raw.tier)?;
    if let Some(provider) = raw.provider.as_deref()
        && tier == Tier::Deterministic
        && provider != "mock"
    {
        return Err(ClientError::InvalidInput(format!(
            "{}: a deterministic scenario cannot name the real provider {provider}; the \
             deterministic tier must not reach the network",
            path.display()
        )));
    }
    if raw.context_window == Some(0) {
        return Err(ClientError::InvalidInput(format!(
            "{}: context_window must be greater than zero",
            path.display()
        )));
    }
    if raw.plan_decision == Some(PlanDecision::ApproveBudget) && !raw.worker_record {
        return Err(ClientError::InvalidInput(format!(
            "{}: approve_budget needs worker_record = true; only a genuine worker review \
             offers a task budget",
            path.display()
        )));
    }
    let has_changes = raw
        .plan_changes
        .as_deref()
        .is_some_and(|changes| !changes.trim().is_empty());
    if (raw.plan_decision == Some(PlanDecision::RequestChanges)) != has_changes {
        return Err(ClientError::InvalidInput(format!(
            "{}: plan_decision = \"request_changes\" and a non-empty plan_changes go together",
            path.display()
        )));
    }
    if raw.worker_record_after_plan_review {
        if raw.worker_record {
            return Err(ClientError::InvalidInput(format!(
                "{}: worker_record_after_plan_review and worker_record are mutually exclusive; \
                 the review is budgetless only when the session is not a worker yet",
                path.display()
            )));
        }
        if raw.plan_decision != Some(PlanDecision::Approve) {
            return Err(ClientError::InvalidInput(format!(
                "{}: worker_record_after_plan_review needs plan_decision = \"approve\"; a \
                 budgeted review must be created by a genuine worker",
                path.display()
            )));
        }
    }
    for file in &raw.seed_files {
        if file.repeat == 0 {
            return Err(ClientError::InvalidInput(format!(
                "{}: seed file {} has repeat = 0; it would write nothing",
                path.display(),
                file.path
            )));
        }
        if file.repeat > MAX_SEED_FILE_REPEAT {
            return Err(ClientError::InvalidInput(format!(
                "{}: seed file {} repeat = {} exceeds the {MAX_SEED_FILE_REPEAT} limit",
                path.display(),
                file.path,
                file.repeat
            )));
        }
    }

    let mut turns = Vec::with_capacity(raw.turns.len());
    for turn in raw.turns {
        let mut tool_calls = Vec::with_capacity(turn.tool_calls.len());
        for call in turn.tool_calls {
            // Round-tripped through JSON because that is what the orchestrator
            // decodes: `ToolCall::arguments_json` is a JSON string.
            let arguments = serde_json::to_value(&call.arguments).map_err(|error| {
                ClientError::InvalidInput(format!(
                    "{}: tool call `{}` has arguments that are not representable as JSON: {error}",
                    path.display(),
                    call.name
                ))
            })?;
            tool_calls.push(ScenarioToolCall {
                name: call.name,
                arguments,
            });
        }
        turns.push(Turn {
            content: turn.content,
            tool_calls,
            truncated: turn.truncated,
        });
    }

    let stub_pages = raw.stub_page;
    for page in &stub_pages {
        if !page.path.starts_with('/') {
            return Err(ClientError::InvalidInput(format!(
                "{}: stub page path {:?} must start with `/`",
                path.display(),
                page.path
            )));
        }
    }
    if raw.modify_before_follow_up.is_some() && raw.follow_up_prompt.is_none() {
        return Err(ClientError::InvalidInput(format!(
            "{}: modify_before_follow_up needs a follow_up_prompt",
            path.display()
        )));
    }

    // A placeholder with nothing to substitute would reach the model as a
    // literal URL and fail as a parse error, which reads like an engine defect
    // rather than a scenario mistake. Refuse it at the boundary instead.
    if stub_pages.is_empty() {
        let uses_placeholder = raw.prompt.contains(STUB_BASE_PLACEHOLDER)
            || raw
                .follow_up_prompt
                .as_deref()
                .is_some_and(|prompt| prompt.contains(STUB_BASE_PLACEHOLDER))
            || raw
                .seed_conversation
                .iter()
                .any(|message| message.content.contains(STUB_BASE_PLACEHOLDER))
            || turns.iter().any(|turn| {
                turn.tool_calls
                    .iter()
                    .any(|call| value_contains_placeholder(&call.arguments))
            });
        if uses_placeholder {
            return Err(ClientError::InvalidInput(format!(
                "{}: {STUB_BASE_PLACEHOLDER} is used but the scenario declares no [[stub_page]]",
                path.display()
            )));
        }
    }

    validate_seeded_memory(
        path,
        &raw.seed_memory,
        raw.modify_after_memory_seed.as_ref(),
        &raw.delete_recalled_memory_before_send,
        &raw.remove_recalled_memory_before_send,
    )?;

    Ok(Scenario {
        name: raw.name,
        fixture: raw.fixture,
        tier,
        prompt: raw.prompt,
        provider: raw.provider,
        blocked_on: raw.blocked_on,
        worker_record: raw.worker_record,
        worker_record_after_plan_review: raw.worker_record_after_plan_review,
        plan_decision: raw.plan_decision,
        plan_changes: raw.plan_changes,
        context_window: raw.context_window,
        reload_outcome: raw.reload_outcome,
        modify_after_proposal: raw
            .modify_after_proposal
            .map(|change| (change.path, change.content)),
        approval_decision: raw.approval_decision,
        round_budget_decision: raw.round_budget_decision,
        answers: raw.answers,
        user_present: raw.user_present,
        stub_pages,
        follow_up_prompt: raw.follow_up_prompt,
        modify_before_follow_up: raw
            .modify_before_follow_up
            .map(|change| (change.path, change.content)),
        seed_conversation: raw.seed_conversation,
        seed_files: raw.seed_files,
        seed_memory: raw.seed_memory,
        modify_after_memory_seed: raw
            .modify_after_memory_seed
            .map(|change| (change.path, change.content)),
        mode: raw.mode,
        working_memory: raw.working_memory,
        typed_prompt: raw.typed_prompt,
        terminal_commands: raw.terminal_commands,
        delete_recalled_memory_before_send: raw.delete_recalled_memory_before_send,
        remove_recalled_memory_before_send: raw.remove_recalled_memory_before_send,
        compact_before_prompt: raw.compact_before_prompt,
        config_overlay: match raw.config_overlay {
            Some(text) => Some(ConfigOverlay::parse(&text).map_err(|error| {
                ClientError::InvalidInput(format!("{}: config_overlay: {error}", path.display()))
            })?),
            None => None,
        },
        approve_skills: raw.approve_skills,
        verify_after_apply: raw.verify_after_apply,
        check_decisions: raw.check_decisions,
        decline_baseline: raw.decline_baseline,
        crash_mid_action: raw.crash_mid_action,
        turns,
        asserts: raw.asserts,
    })
}

/// Refuses a seeded-memory declaration that could not mean what it says.
///
/// These are boundary errors rather than runtime surprises: a scope that cannot
/// carry an evidence path, a deletion naming a statement no seed contains, or a
/// staleness hook whose path no seed observed would all leave a scenario
/// passing while measuring nothing.
fn validate_seeded_memory(
    path: &Path,
    seeds: &[SeedMemory],
    modify_after_memory_seed: Option<&ModifyAfterProposal>,
    deleted: &[String],
    removed: &[String],
) -> Result<()> {
    for seed in seeds {
        if seed.scope == MemoryScope::Session {
            return Err(ClientError::InvalidInput(format!(
                "{}: seed_memory statement {:?} is session-scoped, but a seed exists before the \
                 turn creates its session",
                path.display(),
                seed.statement
            )));
        }
        if seed.project_key.is_some() && seed.scope != MemoryScope::Project {
            return Err(ClientError::InvalidInput(format!(
                "{}: seed_memory statement {:?} sets project_key but its scope is {:?}; only \
                 project-scope memory carries a project key",
                path.display(),
                seed.statement,
                seed.scope
            )));
        }
        if seed.evidence_path.is_some() && seed.scope != MemoryScope::Project {
            return Err(ClientError::InvalidInput(format!(
                "{}: seed_memory statement {:?} sets evidence_path but its scope is {:?}; only \
                 project-scope memory can be repository-derived",
                path.display(),
                seed.statement,
                seed.scope
            )));
        }
    }
    for (label, statements) in [("delete", deleted), ("remove", removed)] {
        for statement in statements {
            if !seeds.iter().any(|seed| &seed.statement == statement) {
                return Err(ClientError::InvalidInput(format!(
                    "{}: {label}_recalled_memory_before_send names {statement:?}, which is not a \
                     declared seed_memory statement",
                    path.display()
                )));
            }
        }
    }
    if let Some(change) = modify_after_memory_seed {
        let observed = seeds
            .iter()
            .any(|seed| seed.evidence_path.as_deref() == Some(change.path.as_str()));
        if !observed {
            return Err(ClientError::InvalidInput(format!(
                "{}: modify_after_memory_seed names {:?}, but no seed_memory was derived from it, \
                 so the change could not make anything stale",
                path.display(),
                change.path
            )));
        }
    }
    Ok(())
}

fn value_contains_placeholder(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::String(text) => text.contains(STUB_BASE_PLACEHOLDER),
        serde_json::Value::Array(items) => items.iter().any(value_contains_placeholder),
        serde_json::Value::Object(map) => map.values().any(value_contains_placeholder),
        _ => false,
    }
}

pub fn load_all() -> Result<Vec<Scenario>> {
    let dir = scenarios_dir();
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(&dir)
        .map_err(|error| ClientError::Io(format!("{}: {error}", dir.display())))?
    {
        let path = entry
            .map_err(|error| ClientError::Io(format!("{}: {error}", dir.display())))?
            .path();
        if path
            .extension()
            .is_some_and(|extension| extension == "toml")
        {
            paths.push(path);
        }
    }
    paths.sort();
    paths.iter().map(|path| load(path)).collect()
}
