//! The model's `propose_pull_request` tool, per
//! `docs/specs/37_pull_request_creation/proposal.md` and Task 7.
//!
//! The tool only prepares: it never pushes or publishes. The turn ends on a
//! card that waits on its own approval kind, `pull_request`; the push and the
//! publication stay the user's two separate approvals. Every push target is a
//! local bare repository behind a github.com URL (`support/bare_remote.rs`),
//! and `gh` points at a path that does not exist, so no test reaches GitHub.

mod support;

use std::fs;
use support::bare_remote::BareRemote;
use workspace_engine::{
    CancelToken, ChatTurnOptions, ChatTurnResult, Config, MockModelAdapter, ModelAdapter,
    ModelProviderConfig, PullRequestProposalOutcome, SessionMode, TaskStatus, ToolCall,
    TurnProgress, TurnSink, WorkspaceEngine, repository_id_for_root,
};

const TOOL: &str = "propose_pull_request";
const SECRET: &str = "AKIAIOSFODNN7EXAMPLE";

fn native_provider(id: &str) -> ModelProviderConfig {
    ModelProviderConfig {
        id: id.to_string(),
        label: id.to_string(),
        base_url: String::new(),
        api_key_env: String::new(),
        models: Vec::new(),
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
    }
}

fn engine_for(remote: &BareRemote, change: impl FnOnce(&mut Config)) -> WorkspaceEngine {
    let mut config = Config {
        data_dir: remote.base.join("data"),
        enable_index_watcher: false,
        // Preparation runs Git through `CommandRunner`; resolving the user's
        // interactive `PATH` would only add a login shell to every test.
        command_path_from_interactive_shell: false,
        ..Config::default()
    };
    config
        .model_providers
        .push(native_provider(&config.model_provider));
    change(&mut config);
    let mut engine = WorkspaceEngine::new(config);
    // No test may reach a real `gh`.
    let delivery = engine
        .delivery
        .clone()
        .with_gh_program("/nonexistent/damaian-test-gh");
    engine.delivery = delivery.clone();
    engine.chat_orchestrator.set_delivery_engine(delivery);
    engine
}

struct Fixture {
    remote: BareRemote,
    engine: WorkspaceEngine,
    session_id: String,
}

impl Fixture {
    fn new(name: &str, mode: SessionMode, change: impl FnOnce(&mut Config)) -> Self {
        let remote = BareRemote::new(name, true);
        let engine = engine_for(&remote, change);
        let session = engine
            .session_store
            .create_session(&repository_id_for_root(&remote.repo), "Pull request")
            .unwrap();
        engine
            .session_store
            .set_session_mode(&session.id, mode, "user")
            .unwrap();
        Self {
            remote,
            engine,
            session_id: session.id,
        }
    }

    /// A branch with one commit beyond `main`, checked out.
    fn feature(&self) {
        self.remote
            .git(&["checkout", "-q", "-b", "feature/greeting"]);
        self.remote
            .commit("greeting.txt", "hello\n", "Add a greeting");
    }

    fn turn(&self, adapter: &mut dyn ModelAdapter) -> ChatTurnResult {
        let cancel = CancelToken::new();
        let mut on_token = |_token: &str| {};
        let mut on_progress = |_event: TurnProgress| {};
        let mut sink = TurnSink {
            on_token: &mut on_token,
            on_progress: &mut on_progress,
            cancel: &cancel,
            steering: None,
        };
        self.engine
            .chat_orchestrator
            .ask_with_session_with_options(
                &self.remote.repo,
                "Open a pull request for this work.",
                &[],
                Some(&self.session_id),
                adapter,
                &mut sink,
                ChatTurnOptions::interactive(),
            )
            .expect("the turn should finish")
    }

    fn offered(&self) -> Vec<String> {
        let mut adapter = MockModelAdapter::new("Done.");
        self.turn(&mut adapter);
        adapter.requests[0]
            .tools
            .as_ref()
            .expect("the provider offers native tools")
            .iter()
            .map(|tool| tool.name.clone())
            .collect()
    }

    fn audit(&self) -> String {
        fs::read_to_string(self.remote.base.join("data/audit/events.jsonl")).unwrap_or_default()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.remote.cleanup();
    }
}

fn proposing(summary: &str) -> MockModelAdapter {
    let arguments = serde_json::json!({
        "title": "Add a greeting",
        "summary": summary,
        "base": "main",
    });
    MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "Nothing to add.".to_string()],
        vec![
            vec![ToolCall {
                id: "call_pr".to_string(),
                name: TOOL.to_string(),
                arguments_json: arguments.to_string(),
            }],
            Vec::new(),
        ],
    )
}

#[test]
fn the_tool_is_offered_only_in_code_mode_with_remote_writes_on() {
    let code = Fixture::new("offer-code", SessionMode::Code, |_| {});
    assert!(code.offered().iter().any(|name| name == TOOL));

    for mode in [SessionMode::Ask, SessionMode::Plan, SessionMode::Review] {
        let fixture = Fixture::new("offer-mode", mode, |_| {});
        assert!(
            !fixture.offered().iter().any(|name| name == TOOL),
            "{mode:?} must not offer {TOOL}"
        );
    }

    let off = Fixture::new("offer-off", SessionMode::Code, |config| {
        config.allow_remote_writes = false;
    });
    assert!(!off.offered().iter().any(|name| name == TOOL));
}

#[test]
fn a_proposal_prepares_without_pushing_and_waits_on_its_own_approval() {
    let fixture = Fixture::new("propose", SessionMode::Code, |_| {});
    fixture.feature();
    let mut adapter = proposing(&format!("Adds a greeting. Key: {SECRET}"));
    let result = fixture.turn(&mut adapter);

    // The turn ends on the card: one model request, nothing after the tool.
    assert_eq!(adapter.requests.len(), 1);
    let proposal = result
        .pull_request_proposal
        .expect("the turn should end on a pull request card");
    assert_eq!(proposal.title, "Add a greeting");
    assert_eq!(proposal.base.as_deref(), Some("main"));
    assert!(proposal.draft, "draft defaults to true");
    assert!(!proposal.summary.contains(SECRET), "{}", proposal.summary);
    assert!(!proposal.push.already_pushed);
    assert!(proposal.pull_request.is_none());
    assert!(result.response.contains("nothing has been pushed"));

    // Nothing was pushed or published.
    assert_eq!(fixture.remote.origin_branch("feature/greeting"), None);
    let audit = fixture.audit();
    assert!(audit.contains("pull_request_proposed"));
    assert!(!audit.contains("git_pushed"), "{audit}");
    assert!(!audit.contains("pull_request_created"), "{audit}");
    assert!(!audit.contains(SECRET));

    // The task waits on the `pull_request` approval, not on a push.
    assert_eq!(result.task.status, TaskStatus::WaitingForApproval);
    let pending = fixture
        .engine
        .session_store
        .pending_approval_for(&fixture.session_id, &result.task.id)
        .unwrap()
        .expect("a pending approval");
    assert_eq!(pending.kind, "pull_request");
    assert_eq!(pending.proposal_id, proposal.id);

    // The saved proposal carries the redacted text too.
    let saved = workspace_engine::load_pull_request_proposal(
        &fixture.remote.base.join("data"),
        &proposal.id,
    )
    .unwrap();
    assert!(!saved.summary.contains(SECRET));

    // A claimed pull request the delivery engine never created is refused.
    let claimed = fixture
        .engine
        .chat_orchestrator
        .settle_pull_request_proposal(
            &fixture.session_id,
            &result.task.id,
            &proposal.id,
            PullRequestProposalOutcome::Created {
                pull_request_id: "not-a-record".to_string(),
            },
        );
    assert!(claimed.is_err());

    // Closing it settles the task, once.
    let task = fixture
        .engine
        .chat_orchestrator
        .settle_pull_request_proposal(
            &fixture.session_id,
            &result.task.id,
            &proposal.id,
            PullRequestProposalOutcome::Closed,
        )
        .unwrap();
    assert_eq!(task.status, TaskStatus::Cancelled);
    assert!(
        fixture
            .engine
            .chat_orchestrator
            .settle_pull_request_proposal(
                &fixture.session_id,
                &result.task.id,
                &proposal.id,
                PullRequestProposalOutcome::Closed,
            )
            .is_err()
    );
    assert_eq!(fixture.remote.origin_branch("feature/greeting"), None);
}

#[test]
fn a_refused_preparation_reaches_the_model_as_a_tool_error() {
    let fixture = Fixture::new("refused", SessionMode::Code, |_| {});
    fixture.feature();
    fixture.remote.git(&["remote", "remove", "origin"]);
    let mut adapter = proposing("Adds a greeting.");
    let result = fixture.turn(&mut adapter);

    assert!(result.pull_request_proposal.is_none());
    assert_eq!(adapter.requests.len(), 2, "the model sees the refusal");
    let seen = format!("{:?}", adapter.requests[1].messages);
    assert!(seen.contains("Nothing was pushed or published"), "{seen}");
    assert!(!fixture.audit().contains("pull_request_proposed"));
}
