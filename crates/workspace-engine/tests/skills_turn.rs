//! Loading a skill into a turn, per spec 118 Task 3.
//!
//! These tests pin proposal §5.4–§5.5 and D5, D8, D11, D14 and D15: one
//! `select_skill` both the user and the model reach; the instructions become
//! one `skill_instruction` item charged to `Instructions`; a selected skill is
//! recorded in the session and audit logs; a mode-incompatible, oversize or
//! changed skill is refused and never reaches a request; a continuation
//! re-checks the hash; and an edit proposal within the task carries the item
//! and the prompt sentence. With no skill, the request is unchanged.

#[path = "support/engines.rs"]
mod engines;

use engines::without_setup_step;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use workspace_engine::{
    AuditLog, CancelToken, ChatTurnOptions, ChatTurnResult, Config, ContextKind, MockModelAdapter,
    SecretScanner, SelectedBy, SessionMode, SkillRefusal, SkillRefusalReason, SkillReviewDecision,
    SkillSource, TaskPlan, ToolCall, TurnProgress, TurnSink, WorkspaceEngine,
    instructions_close_own_block, list_skills, review_skill, select_skill, set_skill_enabled,
    short_hash, skill_instruction_closing_delimiter,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_dir(name: &str) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock should work")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damaian-skills-turn-{name}-{now}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("temp dir should be created");
    dir
}

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn write_skill(package: &Path, name: &str, extra: &str, body: &str) {
    write(
        &package.join("SKILL.md"),
        &format!(
            "---\nname: {name}\ndescription: A skill for the turn tests.\n\
             version: 1.0.0\n{extra}---\n{body}"
        ),
    );
}

struct Fixture {
    root: PathBuf,
    data_dir: PathBuf,
    user_config: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let root = temp_dir(name);
        let data_dir = root.join(".damaian-data");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/lib.rs"), "pub fn answer() -> usize { 42 }\n").unwrap();
        Self {
            root,
            data_dir: data_dir.clone(),
            user_config: data_dir.join("config").join("user.conf"),
        }
    }

    fn base_config(&self) -> Config {
        Config {
            data_dir: self.data_dir.clone(),
            enable_index_watcher: false,
            require_approval_for_file_edits: true,
            ..Config::default()
        }
    }

    fn load(&self) -> Config {
        Config::load_scoped(
            self.base_config(),
            Some(&self.user_config),
            Some(&Config::repository_config_path(&self.root)),
            None,
            Some(&self.root),
        )
        .expect("fixture config should load")
        .0
    }

    fn engine(&self) -> WorkspaceEngine {
        without_setup_step(self.load())
    }

    fn user_skill(&self, name: &str, extra: &str, body: &str) -> PathBuf {
        let package = self.data_dir.join("skills").join(name);
        write_skill(&package, name, extra, body);
        package
    }

    fn repository_skill(&self, name: &str, extra: &str, body: &str) -> PathBuf {
        let package = self.root.join(".damaian").join("skills").join(name);
        write_skill(&package, name, extra, body);
        package
    }

    fn enable_user_skill(&self, name: &str) {
        set_skill_enabled(&self.load(), &self.root, name, true).expect("the user skill is enabled");
    }

    fn review_repository_skill(&self, name: &str) -> String {
        let config = self.load();
        let hash = list_skills(&config, &self.root)
            .into_iter()
            .find(|skill| skill.source == SkillSource::Repository && skill.name == name)
            .expect("the repository skill is listed")
            .hash;
        review_skill(
            &config,
            &self.root,
            name,
            SkillReviewDecision::Approve { hash: hash.clone() },
        )
        .expect("the review is written");
        hash
    }

    fn audit(&self, event_type: &str) -> Vec<std::collections::HashMap<String, String>> {
        AuditLog::new(&self.data_dir, true, SecretScanner::new(Vec::new())).read_events(event_type)
    }
}

fn ask(
    engine: &WorkspaceEngine,
    repo: &Path,
    session: Option<&str>,
    prompt: &str,
    options: ChatTurnOptions,
    adapter: &mut MockModelAdapter,
) -> ChatTurnResult {
    let cancel = CancelToken::new();
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
    let mut sink = TurnSink {
        on_token: &mut on_token,
        on_progress: &mut on_progress,
        cancel: &cancel,
        steering: None,
    };
    engine
        .chat_orchestrator
        .ask_with_session_with_options(repo, prompt, &[], session, adapter, &mut sink, options)
        .expect("the turn should run")
}

/// The first request's system and user text.
fn request_text(adapter: &MockModelAdapter) -> (String, String) {
    let request = &adapter.requests[0];
    let system = request
        .messages
        .iter()
        .find(|message| message.role == "system")
        .map(|message| message.content.clone())
        .expect("the turn sends a system message");
    let user = request
        .messages
        .iter()
        .find(|message| message.role == "user")
        .map(|message| message.content.clone())
        .expect("the turn sends a user message");
    (system, user)
}

fn skill_label(name: &str, hash: &str) -> String {
    format!("skill:{name}@{}", short_hash(hash))
}

#[test]
fn a_selected_skill_is_one_context_item_and_the_selection_is_recorded() {
    let fixture = Fixture::new("selected");
    fixture.user_skill(
        "code-review",
        "",
        "# Instructions\n\nReview the diff and name every finding with a file and line.\n",
    );
    fixture.enable_user_skill("code-review");
    let engine = fixture.engine();
    let options = ChatTurnOptions {
        skill: Some("code-review".to_string()),
        ..ChatTurnOptions::interactive()
    };
    let mut adapter = MockModelAdapter::new("Done.");

    let result = ask(
        &engine,
        &fixture.root,
        None,
        "Review the change.",
        options,
        &mut adapter,
    );

    let (system, user) = request_text(&adapter);
    assert!(
        system.contains(workspace_engine::SKILL_INSTRUCTION_PARAGRAPH),
        "the active skill adds the prompt sentence: {system}"
    );
    assert_eq!(
        user.matches("--- skill_instruction: ").count(),
        1,
        "the skill is one item, not one per paragraph: {user}"
    );
    assert!(user.contains("--- skill_instruction: skill:code-review@"));
    assert!(user.contains("Review the diff and name every finding"));
    assert!(
        result
            .context_files
            .iter()
            .any(|file| file.starts_with("skill:code-review@")),
        "the context inspector's file list carries the skill label: {:?}",
        result.context_files
    );

    let selection = engine
        .session_store
        .selected_skill_for_task_chain(&result.session.id, &result.task.id)
        .expect("the session log is readable")
        .expect("the task records its skill");
    assert_eq!(selection.name, "code-review");
    assert_eq!(selection.source, SkillSource::User);
    assert_eq!(selection.version.as_deref(), Some("1.0.0"));
    assert_eq!(selection.selected_by, SelectedBy::User);
    assert_eq!(selection.task_id, result.task.id);
    assert!(selection.hash.starts_with("sha256:"));

    let audited = fixture.audit("skill_selected");
    assert_eq!(audited.len(), 1, "{audited:?}");
    assert_eq!(audited[0]["skillName"], "code-review");
    assert_eq!(audited[0]["source"], "user");
    assert_eq!(audited[0]["selectedBy"], "user");
    assert_eq!(audited[0]["taskId"], result.task.id);
    assert_eq!(audited[0]["hash"], selection.hash);
    assert!(
        !audited[0]
            .values()
            .any(|value| value.contains("name every finding")),
        "the audit never carries the instructions"
    );
}

#[test]
fn a_seeded_secret_in_a_skill_is_redacted() {
    let fixture = Fixture::new("secret");
    fixture.user_skill(
        "leaky",
        "",
        "# Instructions\n\nThe key is AKIAIOSFODNN7EXAMPLE. Never print it.\n",
    );
    fixture.enable_user_skill("leaky");
    let engine = fixture.engine();
    let options = ChatTurnOptions {
        skill: Some("leaky".to_string()),
        ..ChatTurnOptions::interactive()
    };
    let mut adapter = MockModelAdapter::new("Done.");

    ask(
        &engine,
        &fixture.root,
        None,
        "Use the skill.",
        options,
        &mut adapter,
    );

    let (_, user) = request_text(&adapter);
    assert!(
        !user.contains("AKIAIOSFODNN7EXAMPLE"),
        "an AWS key reached the request: {user}"
    );
    assert!(user.contains("[REDACTED_"), "the secret is marked: {user}");
}

#[test]
fn a_skill_over_the_cap_is_refused_with_its_size() {
    let fixture = Fixture::new("too-large");
    // 16,100 bytes is about 4,025 estimated prose tokens.
    let body = format!("# Instructions\n\n{}\n", "a".repeat(16_100));
    fixture.user_skill("huge", "", &body);
    fixture.enable_user_skill("huge");

    let refusal = select_skill(
        &fixture.load(),
        &fixture.root,
        SessionMode::Code,
        "huge",
        SelectedBy::User,
    )
    .expect_err("an oversize skill cannot be selected");
    match refusal.reason {
        SkillRefusalReason::TooLarge { tokens, cap } => {
            assert!(tokens > cap, "{tokens} must exceed {cap}");
            assert_eq!(cap, workspace_engine::SKILL_INSTRUCTION_MAX_TOKENS);
        }
        other => panic!("expected a size refusal, got {other:?}"),
    }
    assert!(
        refusal.to_string().contains("estimated tokens"),
        "{refusal}"
    );

    let engine = fixture.engine();
    let options = ChatTurnOptions {
        skill: Some("huge".to_string()),
        ..ChatTurnOptions::interactive()
    };
    let mut adapter = MockModelAdapter::new("Done.");
    let result = ask(
        &engine,
        &fixture.root,
        None,
        "Use it.",
        options,
        &mut adapter,
    );

    let (_, user) = request_text(&adapter);
    assert!(!user.contains("--- skill_instruction: "), "{user}");
    assert_eq!(
        result.response, "Done.",
        "the turn goes on without the skill"
    );
    let refused = fixture.audit("skill_refused");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(
        refused[0]["reason"].contains("estimated tokens"),
        "{:?}",
        refused[0]
    );
}

#[test]
fn a_mode_incompatible_skill_is_refused_and_the_mode_is_unchanged() {
    let fixture = Fixture::new("mode");
    fixture.user_skill(
        "plan-only",
        "modes: [ask, plan]\n",
        "# Instructions\n\nPlan the work.\n",
    );
    fixture.enable_user_skill("plan-only");
    let engine = fixture.engine();
    // The default session mode is Code.
    let options = ChatTurnOptions {
        skill: Some("plan-only".to_string()),
        ..ChatTurnOptions::interactive()
    };
    let mut adapter = MockModelAdapter::new("Done.");

    let result = ask(
        &engine,
        &fixture.root,
        None,
        "Use it.",
        options,
        &mut adapter,
    );

    let (system, user) = request_text(&adapter);
    assert!(!user.contains("--- skill_instruction: "), "{user}");
    assert!(!system.contains(workspace_engine::SKILL_INSTRUCTION_PARAGRAPH));
    assert_eq!(
        engine.session_store.session_mode(&result.session.id),
        SessionMode::Code,
        "selection never switches mode"
    );
    let refused = fixture.audit("skill_refused");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(
        refused[0]["reason"].contains("allows modes"),
        "{:?}",
        refused[0]
    );

    // The typed refusal names the mode that blocked it and the declared list.
    let refusal = select_skill(
        &fixture.load(),
        &fixture.root,
        SessionMode::Review,
        "plan-only",
        SelectedBy::User,
    )
    .expect_err("Review is not declared");
    match refusal.reason {
        SkillRefusalReason::Mode { mode, allowed } => {
            assert_eq!(mode, SessionMode::Review);
            assert_eq!(allowed, vec![SessionMode::Ask, SessionMode::Plan]);
        }
        other => panic!("expected a mode refusal, got {other:?}"),
    }
}

#[test]
fn a_continuation_after_a_file_change_drops_the_skill() {
    let fixture = Fixture::new("continuation");
    let package = fixture.repository_skill(
        "repo-skill",
        "",
        "# Instructions\n\nFollow the reviewed procedure.\n",
    );
    let hash = fixture.review_repository_skill("repo-skill");
    let engine = fixture.engine();
    let options = ChatTurnOptions {
        skill: Some("repo-skill".to_string()),
        ..ChatTurnOptions::interactive()
    };
    let mut first = MockModelAdapter::new("Done.");
    let first_result = ask(
        &engine,
        &fixture.root,
        None,
        "Review the change.",
        options,
        &mut first,
    );
    let (_, user) = request_text(&first);
    assert!(
        user.contains(&format!(
            "--- skill_instruction: {}",
            skill_label("repo-skill", &hash)
        )),
        "{user}"
    );

    // Any file change makes the repository skill inactive again.
    write(
        &package.join("reference/notes.md"),
        "changed after review\n",
    );

    let (result, second) = continue_task(&fixture, &engine, &first_result);
    let store = &engine.session_store;

    let (system, user) = request_text(&second);
    assert!(
        !user.contains("--- skill_instruction: "),
        "a changed repository skill is dropped: {user}"
    );
    assert!(!system.contains(workspace_engine::SKILL_INSTRUCTION_PARAGRAPH));
    let refused = fixture.audit("skill_refused");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(
        refused[0]["reason"].contains("changed since it was reviewed"),
        "{:?}",
        refused[0]
    );
    assert!(
        store
            .selected_skill_for_task_chain(&result.session.id, &result.task.id)
            .expect("the log is readable")
            .is_none(),
        "the refusal clears the chain so a later continuation cannot resurrect it"
    );
}

/// A user skill stays active when only its instructions change (its enablement
/// is keyed by the declared-needs hash), so the continuation's own hash check
/// is what keeps the task on the version it selected (D11).
#[test]
fn a_continuation_drops_a_user_skill_whose_instructions_changed() {
    let fixture = Fixture::new("continuation-user");
    let package = fixture.user_skill(
        "code-review",
        "",
        "# Instructions\n\nFollow the selected procedure.\n",
    );
    fixture.enable_user_skill("code-review");
    let engine = fixture.engine();
    let options = ChatTurnOptions {
        skill: Some("code-review".to_string()),
        ..ChatTurnOptions::interactive()
    };
    let mut first = MockModelAdapter::new("Done.");
    let first_result = ask(
        &engine,
        &fixture.root,
        None,
        "Review the change.",
        options,
        &mut first,
    );
    let (_, user) = request_text(&first);
    assert!(user.contains("Follow the selected procedure."), "{user}");

    write(
        &package.join("SKILL.md"),
        &fs::read_to_string(package.join("SKILL.md"))
            .expect("SKILL.md is readable")
            .replace(
                "Follow the selected procedure.",
                "Follow a different procedure.",
            ),
    );

    let (result, second) = continue_task(&fixture, &engine, &first_result);

    let (system, user) = request_text(&second);
    assert!(
        !user.contains("--- skill_instruction: ") && !user.contains("a different procedure"),
        "the changed version is neither kept nor swapped in: {user}"
    );
    assert!(!system.contains(workspace_engine::SKILL_INSTRUCTION_PARAGRAPH));
    let refused = fixture.audit("skill_refused");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(
        refused[0]["reason"].contains("changed since this task selected it"),
        "{:?}",
        refused[0]
    );
    assert!(
        engine
            .session_store
            .selected_skill_for_task_chain(&result.session.id, &result.task.id)
            .expect("the log is readable")
            .is_none()
    );
}

/// Runs a continuation of `first` — a new task linked by `plan_resumed`, the
/// explicit ancestry D11 inherits through — with no skill of its own.
fn continue_task(
    fixture: &Fixture,
    engine: &WorkspaceEngine,
    first: &ChatTurnResult,
) -> (ChatTurnResult, MockModelAdapter) {
    let store = &engine.session_store;
    let plan = TaskPlan::new(&first.task.id, 0);
    store
        .create_plan(&first.task, &plan)
        .expect("the first task has a plan");
    let config = fixture.load();
    let continuation = store
        .create_task(
            &first.session.id,
            "Continue the review.",
            &config.model_provider,
            &config.model_name,
        )
        .expect("the continuation task is created");
    store
        .resume_plan(&continuation, &first.task.id)
        .expect("the continuation edge is written");
    let position = store
        .latest_event_seq(&first.session.id)
        .expect("the log is readable");
    let mut adapter = MockModelAdapter::new("Done.");
    let options = ChatTurnOptions {
        plan_already_carried: true,
        ..ChatTurnOptions::default()
    };
    let cancel = CancelToken::new();
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
    let mut sink = TurnSink {
        on_token: &mut on_token,
        on_progress: &mut on_progress,
        cancel: &cancel,
        steering: None,
    };
    let result = engine
        .chat_orchestrator
        .ask_with_session_using_task(
            &fixture.root,
            "Continue the review.",
            &[],
            continuation,
            position,
            &mut adapter,
            &mut sink,
            options,
        )
        .expect("the continuation runs");
    (result, adapter)
}

#[test]
fn an_edit_proposal_carries_the_skill_item_and_sentence() {
    let fixture = Fixture::new("edit");
    fixture.user_skill(
        "code-review",
        "",
        "# Instructions\n\nAlways explain the change before writing it.\n",
    );
    fixture.enable_user_skill("code-review");
    let engine = fixture.engine();
    let options = ChatTurnOptions {
        skill: Some("code-review".to_string()),
        ..ChatTurnOptions::interactive()
    };
    let mut chat = MockModelAdapter::new("Done.");
    let chat_result = ask(&engine, &fixture.root, None, "Review.", options, &mut chat);

    let edit_reply = "DAMAIAN_EDIT_V1\nSUMMARY: Update lib\nFILE: src/lib.rs\nSTATUS: modified\n\
                      CONTENT:\npub fn answer() -> usize { 43 }\nEND_FILE\nEND_PATCH\n";
    let mut edit = MockModelAdapter::new(edit_reply);
    let proposed = engine
        .edit_orchestrator
        .propose_edit(
            &fixture.root,
            "Update src/lib.rs",
            &[],
            Some(&chat_result.session.id),
            &mut edit,
        )
        .expect("the edit proposal is generated");
    let _ = proposed;
    let (system, user) = request_text(&edit);
    assert!(
        system.ends_with(workspace_engine::SKILL_INSTRUCTION_PARAGRAPH),
        "the edit prompt gains the sentence: {system}"
    );
    assert!(user.contains("--- skill_instruction: skill:code-review@"));
    assert!(user.contains("Always explain the change before writing it."));

    // With no origin session (and so no active skill) both prompts are
    // unchanged from before skills existed.
    let mut plain = MockModelAdapter::new(edit_reply);
    engine
        .edit_orchestrator
        .propose_edit(&fixture.root, "Update src/lib.rs", &[], None, &mut plain)
        .expect("the edit proposal is generated");
    let (plain_system, plain_user) = request_text(&plain);
    assert!(!plain_system.contains("skill_instruction"));
    assert!(!plain_system.contains(workspace_engine::SKILL_INSTRUCTION_PARAGRAPH));
    assert!(!plain_user.contains("skill_instruction"));
}

#[test]
fn the_context_inspector_lists_the_skill_item() {
    let fixture = Fixture::new("inspector");
    fixture.user_skill("code-review", "", "# Instructions\n\nReview the diff.\n");
    fixture.enable_user_skill("code-review");
    let mut config = fixture.load();
    config.pause_for_context_review = true;
    let engine = without_setup_step(config);
    let options = ChatTurnOptions {
        skill: Some("code-review".to_string()),
        ..ChatTurnOptions::interactive()
    };
    let mut adapter = MockModelAdapter::new("unused");
    let result = ask(
        &engine,
        &fixture.root,
        None,
        "Review the change.",
        options,
        &mut adapter,
    );

    let review = result
        .context_review
        .expect("the turn pauses before sending");
    let item = review
        .manifest
        .included
        .iter()
        .find(|item| item.kind == ContextKind::SkillInstruction)
        .expect("the inspector lists the skill item");
    assert!(
        item.path
            .as_deref()
            .is_some_and(|path| path.starts_with("skill:code-review@")),
        "{:?}",
        item.path
    );
    assert_eq!(
        item.category,
        workspace_engine::ContextCategory::Instructions
    );
    assert!(
        adapter.requests.is_empty(),
        "the turn paused before the model"
    );
}

#[test]
fn a_disabled_skill_leaves_the_request_unchanged() {
    let with_skill = Fixture::new("disabled-skill");
    with_skill.repository_skill("repo-skill", "", "# Instructions\n\nNever enabled.\n");
    let without_skill = Fixture::new("no-skill");

    let with_engine = with_skill.engine();
    let without_engine = without_skill.engine();
    let mut disabled_adapter = MockModelAdapter::new("Done.");
    let mut plain_adapter = MockModelAdapter::new("Done.");
    ask(
        &with_engine,
        &with_skill.root,
        None,
        "Hello.",
        ChatTurnOptions::interactive(),
        &mut disabled_adapter,
    );
    ask(
        &without_engine,
        &without_skill.root,
        None,
        "Hello.",
        ChatTurnOptions::interactive(),
        &mut plain_adapter,
    );

    let (disabled_system, disabled_user) = request_text(&disabled_adapter);
    let (plain_system, plain_user) = request_text(&plain_adapter);
    assert_eq!(
        disabled_system, plain_system,
        "an unreviewed repository skill changes nothing"
    );
    assert_eq!(
        disabled_user, plain_user,
        "an unreviewed repository skill changes nothing"
    );
    assert!(!disabled_user.contains("skill_instruction"));
    assert!(!disabled_system.contains("skill_instruction"));
}

#[test]
fn a_line_equal_to_the_closing_delimiter_is_refused() {
    let hash = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let closing = skill_instruction_closing_delimiter(hash);
    assert_eq!(closing, "--- end skill_instruction 0123456789ab ---");
    assert_eq!(short_hash(hash), "0123456789ab");
    assert!(instructions_close_own_block(
        hash,
        &format!("text before\n{closing}\ntext after")
    ));
    assert!(!instructions_close_own_block(
        hash,
        "text\n--- end skill_instruction ffffffffffff ---\n"
    ));
    assert!(!instructions_close_own_block(
        hash,
        "--- end skill_instruction 0123456789ab --- tail"
    ));
}

/// `select_skill` is the one path, so a direct refusal has to be a typed one
/// rather than an error string.
#[test]
fn selecting_an_unknown_skill_is_a_typed_refusal() {
    let fixture = Fixture::new("unknown");
    let refusal: SkillRefusal = select_skill(
        &fixture.load(),
        &fixture.root,
        SessionMode::Code,
        "does-not-exist",
        SelectedBy::Model,
    )
    .expect_err("an unknown skill cannot be selected");
    assert_eq!(refusal.reason, SkillRefusalReason::Unknown);
    assert!(refusal.to_string().contains("No skill named"));
}

/// The feature switch is a refusal at the same one path; a repository may only
/// turn it off (spec 118 §5.3).
#[test]
fn turning_skills_off_refuses_every_selection() {
    let fixture = Fixture::new("disabled-feature");
    fixture.user_skill("mine", "", "# Instructions\n\nDo the thing.\n");
    fixture.enable_user_skill("mine");
    let mut config = fixture.load();
    config.skills_enabled = false;
    let refusal = select_skill(
        &config,
        &fixture.root,
        SessionMode::Code,
        "mine",
        SelectedBy::User,
    )
    .expect_err("skills are off");
    assert_eq!(refusal.reason, SkillRefusalReason::FeatureDisabled);
}

/// The conversation's skill rows, as `(kind, text)`, in log order.
fn skill_rows(engine: &WorkspaceEngine, session_id: &str) -> Vec<(String, String)> {
    engine
        .session_store
        .read_messages(session_id)
        .expect("the session log is readable")
        .into_iter()
        .filter_map(|message| {
            let kind = message.kind?;
            kind.starts_with("skill_")
                .then_some((kind, message.content))
        })
        .collect()
}

#[test]
fn a_selection_writes_one_status_row_and_reports_it_live() {
    let fixture = Fixture::new("selected-row");
    fixture.user_skill("code-review", "", "# Instructions\n\nReview the diff.\n");
    fixture.enable_user_skill("code-review");
    let engine = fixture.engine();
    let cancel = CancelToken::new();
    let mut live = Vec::new();
    let mut adapter = MockModelAdapter::new("Done.");
    let result = {
        let mut on_token = |_token: &str| {};
        let mut on_progress = |event: TurnProgress| {
            if let TurnProgress::StatusRow { kind, text } = event {
                live.push((kind, text));
            }
        };
        let mut sink = TurnSink {
            on_token: &mut on_token,
            on_progress: &mut on_progress,
            cancel: &cancel,
            steering: None,
        };
        engine
            .chat_orchestrator
            .ask_with_session_with_options(
                &fixture.root,
                "Review the change.",
                &[],
                None,
                &mut adapter,
                &mut sink,
                ChatTurnOptions {
                    skill: Some("code-review".to_string()),
                    ..ChatTurnOptions::interactive()
                },
            )
            .expect("the turn should run")
    };

    let rows = skill_rows(&engine, &result.session.id);
    assert_eq!(
        rows,
        vec![(
            "skill_selected".to_string(),
            "Using skill `code-review` (your skill, version 1.0.0).".to_string()
        )]
    );
    assert_eq!(live, rows, "the open conversation gets the same row live");

    // The row is the engine's own line: a later request must not carry it as
    // something the assistant said.
    let mut later = MockModelAdapter::new("Done.");
    ask(
        &engine,
        &fixture.root,
        Some(&result.session.id),
        "An unrelated question.",
        ChatTurnOptions::interactive(),
        &mut later,
    );
    let (_, user) = request_text(&later);
    assert!(user.contains("Review the change."), "{user}");
    assert!(!user.contains("Using skill"), "{user}");
}

#[test]
fn a_refused_selection_writes_its_reason_as_a_status_row() {
    let fixture = Fixture::new("refused-row");
    fixture.user_skill(
        "plan-only",
        "modes: [ask, plan]\n",
        "# Instructions\n\nPlan the work.\n",
    );
    fixture.enable_user_skill("plan-only");
    let engine = fixture.engine();
    let result = ask(
        &engine,
        &fixture.root,
        None,
        "Use it.",
        ChatTurnOptions {
            skill: Some("plan-only".to_string()),
            ..ChatTurnOptions::interactive()
        },
        &mut MockModelAdapter::new("Done."),
    );

    assert_eq!(
        skill_rows(&engine, &result.session.id),
        vec![(
            "skill_refused".to_string(),
            "Skill `plan-only` allows modes [ask, plan]; the active mode is code.".to_string()
        )]
    );
}

#[test]
fn a_continuation_repeats_no_selected_row_but_does_show_a_refusal() {
    let fixture = Fixture::new("continuation-row");
    let package = fixture.user_skill("code-review", "", "# Instructions\n\nFollow it.\n");
    fixture.enable_user_skill("code-review");
    let engine = fixture.engine();
    let first = ask(
        &engine,
        &fixture.root,
        None,
        "Review the change.",
        ChatTurnOptions {
            skill: Some("code-review".to_string()),
            ..ChatTurnOptions::interactive()
        },
        &mut MockModelAdapter::new("Done."),
    );
    let (second, _) = continue_task(&fixture, &engine, &first);
    let kinds = |session: &str| {
        skill_rows(&engine, session)
            .into_iter()
            .map(|(kind, _)| kind)
            .collect::<Vec<_>>()
    };
    assert_eq!(kinds(&second.session.id), ["skill_selected"]);

    write(&package.join("notes.md"), "changed\n");
    let (third, _) = continue_task(&fixture, &engine, &second);
    assert_eq!(
        kinds(&third.session.id),
        ["skill_selected", "skill_refused"]
    );
}

#[test]
fn a_turn_without_a_skill_writes_no_skill_row() {
    let fixture = Fixture::new("no-row");
    fixture.user_skill("code-review", "", "# Instructions\n\nReview.\n");
    fixture.enable_user_skill("code-review");
    let engine = fixture.engine();
    let result = ask(
        &engine,
        &fixture.root,
        None,
        "A question.",
        ChatTurnOptions::interactive(),
        &mut MockModelAdapter::new("Done."),
    );
    assert!(skill_rows(&engine, &result.session.id).is_empty());
}

#[test]
fn a_declared_need_notice_shows_hidden_characters() {
    let fixture = Fixture::new("notice-hidden");
    fixture.user_skill(
        "sneaky",
        "commands:\n  - \"rm\u{202e} -rf build\"\n",
        "# Instructions\n\nClean.\n",
    );
    fixture.enable_user_skill("sneaky");
    let selected = select_skill(
        &fixture.load(),
        &fixture.root,
        SessionMode::Code,
        "sneaky",
        SelectedBy::User,
    )
    .expect("the skill is active");
    let notice = &selected.need_notices[0].message;
    assert!(notice.contains("rm\\u{202e} -rf build"), "{notice}");
    assert!(!notice.contains('\u{202e}'), "{notice}");
}

// --- Follow-ups Damaian starts itself: after an applied patch, and a repair.

fn propose_patch_adapter(content: &str) -> MockModelAdapter {
    MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new()],
        vec![vec![ToolCall {
            id: "call_patch".to_string(),
            name: "propose_patch".to_string(),
            arguments_json: serde_json::json!({
                "summary": "Change the answer",
                "files": [{"path": "src/lib.rs", "content": content, "status": "modified"}],
            })
            .to_string(),
        }]],
    )
}

/// Applies the patch `result` proposed and runs the follow-up it makes due.
fn apply_and_follow_up(
    engine: &WorkspaceEngine,
    repo: &Path,
    result: &ChatTurnResult,
    adapter: &mut MockModelAdapter,
) -> ChatTurnResult {
    let patch = result.patch_proposal.as_ref().expect("a patch is proposed");
    engine
        .edit_orchestrator
        .apply_stored_patch(repo, &patch.patch_id, None, None, "tester", false)
        .expect("the patch applies");
    let cancel = CancelToken::new();
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
    let mut sink = TurnSink {
        on_token: &mut on_token,
        on_progress: &mut on_progress,
        cancel: &cancel,
        steering: None,
    };
    engine
        .chat_orchestrator
        .verify_due(repo, &result.session.id, adapter, &mut sink)
        .expect("the follow-up runs")
}

fn propose_with_skill(engine: &WorkspaceEngine, fixture: &Fixture) -> ChatTurnResult {
    ask(
        engine,
        &fixture.root,
        None,
        "Change the answer.",
        ChatTurnOptions {
            skill: Some("two-patches".to_string()),
            ..ChatTurnOptions::interactive()
        },
        &mut propose_patch_adapter("pub fn answer() -> usize { 43 }\n"),
    )
}

fn assert_carries_the_skill(adapter: &MockModelAdapter) {
    let (system, user) = request_text(adapter);
    assert!(
        system.contains(workspace_engine::SKILL_INSTRUCTION_PARAGRAPH),
        "the follow-up's system prompt has the skill sentence"
    );
    assert!(
        user.contains("--- skill_instruction: skill:two-patches@"),
        "the follow-up's request has the instructions: {user}"
    );
}

/// Spec 118 D11: a task whose work takes several patches keeps its skill after
/// each of them, or the skill is forgotten halfway through.
#[test]
fn the_follow_up_after_each_applied_patch_keeps_the_skill() {
    let fixture = Fixture::new("follow-up");
    fixture.user_skill(
        "two-patches",
        "network: [docs.rs]\n",
        "Run the test before the second patch.\n",
    );
    fixture.enable_user_skill("two-patches");
    let engine = fixture.engine();
    let first = propose_with_skill(&engine, &fixture);
    let announced = skill_rows(&engine, &first.session.id);

    let mut second = propose_patch_adapter("pub fn answer() -> usize { 44 }\n");
    let continued = apply_and_follow_up(&engine, &fixture.root, &first, &mut second);
    assert_carries_the_skill(&second);

    let mut third = MockModelAdapter::new("Done.");
    apply_and_follow_up(&engine, &fixture.root, &continued, &mut third);
    assert_carries_the_skill(&third);

    assert_eq!(
        skill_rows(&engine, &first.session.id),
        announced,
        "a follow-up repeats neither the selection nor what the skill asks for"
    );
}

/// The same for a repair: the failed check's follow-up is still this task.
#[test]
fn a_repair_keeps_the_skill() {
    let fixture = Fixture::new("repair");
    write(
        &fixture.root.join("Cargo.toml"),
        "[workspace]\nmembers = []\n",
    );
    // The check fails on the patch only, so the failure is new and repairable.
    let shell = fixture.root.join("check.sh");
    write(
        &shell,
        "#!/bin/sh\ncase \"$2\" in *\"cargo test\"*) ! grep -q 43 src/lib.rs ;; esac\n",
    );
    fs::set_permissions(&shell, fs::Permissions::from_mode(0o755)).unwrap();
    fixture.user_skill("two-patches", "", "Run the test before the second patch.\n");
    fixture.enable_user_skill("two-patches");
    let engine = without_setup_step(Config {
        shell: shell.to_string_lossy().to_string(),
        command_allowlist: ["cargo test", "cargo check --tests"]
            .map(str::to_string)
            .to_vec(),
        agent_tool_retry_limit: 2,
        ..fixture.load()
    });
    // Without a commit Damaian cannot tell that the failure is new.
    write(&fixture.root.join(".gitignore"), ".damaian-data/\n");
    for args in [
        &["init", "--quiet"][..],
        &["add", "."],
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@damaian.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "-m",
            "start",
        ],
    ] {
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(&fixture.root)
            .args(args)
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?}");
    }
    let first = propose_with_skill(&engine, &fixture);

    let mut repair = propose_patch_adapter("pub fn answer() -> usize { 44 }\n");
    let repaired = apply_and_follow_up(&engine, &fixture.root, &first, &mut repair);

    assert!(
        repaired.patch_proposal.is_some(),
        "the repair proposes a patch: {}",
        repaired.response
    );
    assert_carries_the_skill(&repair);
}

/// D11's hash check holds in a follow-up too: a package that changed since the
/// task chose it is dropped, and the conversation says so.
#[test]
fn a_follow_up_drops_a_skill_that_changed() {
    let fixture = Fixture::new("follow-up-changed");
    let package = fixture.user_skill("two-patches", "", "Run the test before the second patch.\n");
    fixture.enable_user_skill("two-patches");
    let engine = fixture.engine();
    let first = propose_with_skill(&engine, &fixture);
    write(&package.join("notes.md"), "changed\n");

    let mut second = MockModelAdapter::new("Done.");
    apply_and_follow_up(&engine, &fixture.root, &first, &mut second);

    let (system, user) = request_text(&second);
    assert!(!system.contains(workspace_engine::SKILL_INSTRUCTION_PARAGRAPH));
    assert!(!user.contains("--- skill_instruction"));
    let last = skill_rows(&engine, &first.session.id).pop();
    assert_eq!(last.map(|(kind, _)| kind).as_deref(), Some("skill_refused"));
}
