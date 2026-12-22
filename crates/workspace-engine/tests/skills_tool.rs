//! The `use_skill` tool, its catalogue and declared needs, per spec 118 Task 4.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use workspace_engine::{
    AuditLog, CancelToken, ChatTurnOptions, ChatTurnResult, Config, MockModelAdapter,
    SecretScanner, SessionMode, SkillCatalogue, SkillReviewDecision, SkillSource, TaskPlan,
    ToolCall, TurnProgress, TurnSink, WorkspaceEngine, list_skills, read_selected_skill_file,
    review_skill, select_skill, set_skill_enabled, shorten_catalogue_description, skill_catalogue,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_dir(name: &str) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock should work")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damaian-skills-tool-{name}-{now}-{}-{}",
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
            "---\nname: {name}\ndescription: A skill for the tool tests.\n\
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
        WorkspaceEngine::new(self.load())
    }

    fn engine_with(&self, config: Config) -> WorkspaceEngine {
        WorkspaceEngine::new(config)
    }

    fn user_skill(&self, name: &str, extra: &str, body: &str) -> PathBuf {
        let package = self.data_dir.join("skills").join(name);
        write_skill(&package, name, extra, body);
        package
    }

    fn user_skill_with_description(&self, name: &str, description_yaml: &str, extra: &str) {
        let package = self.data_dir.join("skills").join(name);
        write(
            &package.join("SKILL.md"),
            &format!("---\nname: {name}\n{description_yaml}version: 1.0.0\n{extra}---\nBody.\n"),
        );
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

fn call(id: &str, name: &str, arguments_json: &str) -> ToolCall {
    ToolCall {
        id: id.to_string(),
        name: name.to_string(),
        arguments_json: arguments_json.to_string(),
    }
}

fn rounds_then_answer(rounds: Vec<Vec<ToolCall>>) -> MockModelAdapter {
    let mut responses = vec![String::new(); rounds.len()];
    responses.push("Done.".to_string());
    let mut tool_calls = rounds;
    tool_calls.push(Vec::new());
    MockModelAdapter::new_sequence_with_tool_calls(responses, tool_calls)
}

fn calls_then_answer(calls: Vec<ToolCall>) -> MockModelAdapter {
    rounds_then_answer(vec![calls])
}

fn ask_with_options(
    engine: &WorkspaceEngine,
    repo: &Path,
    session: Option<&str>,
    prompt: &str,
    options: ChatTurnOptions,
    adapter: &mut MockModelAdapter,
    progress: Option<&mut Vec<TurnProgress>>,
) -> ChatTurnResult {
    let cancel = CancelToken::new();
    let mut on_token = |_token: &str| {};
    match progress {
        Some(progress) => {
            let mut on_progress = |event: TurnProgress| progress.push(event);
            let mut sink = TurnSink {
                on_token: &mut on_token,
                on_progress: &mut on_progress,
                cancel: &cancel,
                steering: None,
            };
            engine
                .chat_orchestrator
                .ask_with_session_with_options(
                    repo,
                    prompt,
                    &[],
                    session,
                    adapter,
                    &mut sink,
                    options,
                )
                .expect("the turn should run")
        }
        None => {
            let mut on_progress = |_event: TurnProgress| {};
            let mut sink = TurnSink {
                on_token: &mut on_token,
                on_progress: &mut on_progress,
                cancel: &cancel,
                steering: None,
            };
            engine
                .chat_orchestrator
                .ask_with_session_with_options(
                    repo,
                    prompt,
                    &[],
                    session,
                    adapter,
                    &mut sink,
                    options,
                )
                .expect("the turn should run")
        }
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
    ask_with_options(engine, repo, session, prompt, options, adapter, None)
}

fn tool_results(engine: &WorkspaceEngine, session_id: &str) -> Vec<String> {
    engine
        .session_store
        .read_messages(session_id)
        .unwrap()
        .into_iter()
        .filter(|message| message.role == "tool")
        .map(|message| message.content)
        .collect()
}

fn offered_tool_names(adapter: &MockModelAdapter, request: usize) -> Vec<String> {
    adapter.requests[request]
        .tools
        .as_ref()
        .expect("native tools should be offered")
        .iter()
        .map(|tool| tool.name.clone())
        .collect()
}

fn session_in(engine: &WorkspaceEngine, repo: &Path, mode: SessionMode) -> String {
    let mut warm = MockModelAdapter::new("Ready.");
    let mut on_token = |_token: &str| {};
    let first = engine
        .chat_orchestrator
        .ask(repo, "warm up", &[], &mut warm, &mut on_token)
        .unwrap();
    engine
        .session_store
        .set_session_mode(&first.session.id, mode, "user")
        .unwrap();
    first.session.id
}

#[test]
fn the_catalogue_lists_only_active_compatible_skills_and_is_absent_with_none() {
    let fixture = Fixture::new("catalogue-filter");
    fixture.user_skill("alpha", "", "Alpha instructions.\n");
    fixture.user_skill("ask-only", "modes: [ask]\n", "Ask instructions.\n");
    fixture.user_skill("not-enabled", "", "Disabled instructions.\n");
    fixture.enable_user_skill("alpha");
    fixture.enable_user_skill("ask-only");
    fixture.repository_skill("pending-repo", "", "Pending instructions.\n");
    fixture.repository_skill(
        "repo-active",
        "modes: [plan, code]\n",
        "Repo instructions.\n",
    );
    fixture.review_repository_skill("repo-active");

    let catalogue = skill_catalogue(&fixture.load(), &fixture.root, SessionMode::Code);
    let names: Vec<&str> = catalogue
        .entries
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(
        names,
        vec!["alpha", "repo-active"],
        "user skills first, then repository"
    );
    assert_eq!(catalogue.overflow, 0);
    assert!(!catalogue.render().contains("ask-only"));
    assert!(!catalogue.render().contains("pending-repo"));
    assert!(!catalogue.render().contains("not-enabled"));

    // The tool description carries the catalogue.
    let engine = fixture.engine();
    let mut adapter = MockModelAdapter::new("Done.");
    ask(
        &engine,
        &fixture.root,
        None,
        "Hello.",
        ChatTurnOptions::interactive(),
        &mut adapter,
    );
    let definitions = adapter.requests[0].tools.as_ref().expect("native tools");
    let use_skill = definitions
        .iter()
        .find(|tool| tool.name == "use_skill")
        .expect("an active compatible skill offers use_skill");
    assert!(use_skill.description.contains("alpha"));
    assert!(use_skill.description.contains("repo-active"));
    assert!(!use_skill.description.contains("ask-only"));

    // With no active compatible skill the catalogue is empty and the tool is
    // absent (O1), leaving the tool list as it was before skills existed.
    let empty = Fixture::new("catalogue-empty");
    empty.user_skill("draft", "", "Never enabled.\n");
    let empty_engine = empty.engine();
    let mut empty_adapter = MockModelAdapter::new("Done.");
    ask(
        &empty_engine,
        &empty.root,
        None,
        "Hello.",
        ChatTurnOptions::interactive(),
        &mut empty_adapter,
    );
    let names = offered_tool_names(&empty_adapter, 0);
    assert!(!names.iter().any(|name| name == "use_skill"), "{names:?}");
    assert!(skill_catalogue(&empty.load(), &empty.root, SessionMode::Code).is_empty());
}

#[test]
fn sixty_enabled_skills_give_at_most_forty_entries_under_two_thousand_tokens_and_an_overflow_line()
{
    let fixture = Fixture::new("catalogue-many");
    for index in 0..60 {
        let name = format!("skill-{index:02}");
        fixture.user_skill(&name, "", "Instructions.\n");
    }
    for index in 0..60 {
        let name = format!("skill-{index:02}");
        fixture.enable_user_skill(&name);
    }
    let catalogue = skill_catalogue(&fixture.load(), &fixture.root, SessionMode::Code);
    assert!(!catalogue.entries.is_empty());
    assert!(catalogue.entries.len() <= 40);
    assert_eq!(catalogue.entries.len(), 40, "the 40-entry cap applies");
    assert!(catalogue.overflow == 20);
    assert!(
        catalogue.tokens() <= 2_000,
        "the catalogue exceeds the cap: {} tokens",
        catalogue.tokens()
    );
    assert!(
        catalogue
            .description()
            .contains("20 more skills are enabled; ask the user which to use."),
        "{}",
        catalogue.description()
    );
}

#[test]
fn a_long_block_scalar_description_is_joined_and_shortened_to_160_characters() {
    let fixture = Fixture::new("catalogue-long-description");
    let sentence = "Review every changed file for correctness, error paths and tests. ";
    let long = sentence.repeat(12);
    let line1 = &long[..400];
    let line2 = &long[400..];
    fixture.user_skill_with_description(
        "long-description",
        &format!("description: |\n  {line1}\n  {line2}\n"),
        "",
    );
    fixture.enable_user_skill("long-description");

    let catalogue = skill_catalogue(&fixture.load(), &fixture.root, SessionMode::Code);
    assert_eq!(catalogue.entries.len(), 1);
    let shortened = &catalogue.entries[0].description;
    assert!(
        shortened.chars().count() <= 160,
        "{} chars: {shortened}",
        shortened.chars().count()
    );
    assert!(shortened.ends_with('…'), "{shortened}");
    assert!(!shortened.contains('\n'));
    assert!(shortened.ends_with("…"), "the ellipsis marks the cut");
    assert!(shortened.starts_with("Review every changed file"));
    let boundary_before = long.find(&shortened[..shortened.len() - '…'.len_utf8()]);
    assert!(boundary_before.is_some());
    assert_eq!(
        shorten_catalogue_description(&long).chars().count(),
        shortened.chars().count()
    );
}

#[test]
fn catalogue_descriptions_are_redacted() {
    let fixture = Fixture::new("catalogue-redaction");
    fixture.user_skill_with_description(
        "leaky-description",
        "description: The key is AKIAIOSFODNN7EXAMPLE for the tests.\n",
        "",
    );
    fixture.enable_user_skill("leaky-description");
    let catalogue = skill_catalogue(&fixture.load(), &fixture.root, SessionMode::Code);
    assert_eq!(catalogue.entries.len(), 1);
    assert!(
        !catalogue.entries[0]
            .description
            .contains("AKIAIOSFODNN7EXAMPLE")
    );
    assert!(catalogue.entries[0].description.contains("[REDACTED_"));
}

#[test]
fn skill_catalogue_tokens_is_recorded_on_the_manifest() {
    let fixture = Fixture::new("catalogue-tokens");
    fixture.user_skill("code-review", "", "Review the change.\n");
    fixture.enable_user_skill("code-review");
    let mut config = fixture.load();
    config.pause_for_context_review = true;
    let engine = fixture.engine_with(config);
    let mut adapter = MockModelAdapter::new("unused");
    let result = ask(
        &engine,
        &fixture.root,
        None,
        "Review.",
        ChatTurnOptions::interactive(),
        &mut adapter,
    );
    let review = result
        .context_review
        .expect("the turn pauses before sending");
    let catalogue: SkillCatalogue =
        skill_catalogue(&fixture.load(), &fixture.root, SessionMode::Code);
    assert_eq!(
        review.manifest.skill_catalogue_tokens,
        Some(catalogue.tokens()),
        "the manifest records the catalogue's estimated tokens"
    );
    assert!(catalogue.tokens() > 0);
    assert!(adapter.requests.is_empty());
}

#[test]
fn use_skill_is_allowed_and_loads_the_delimited_block_in_every_mode() {
    for mode in [
        SessionMode::Ask,
        SessionMode::Plan,
        SessionMode::Code,
        SessionMode::Review,
    ] {
        let fixture = Fixture::new("use-skill-modes");
        let package = fixture.user_skill(
            "code-review",
            "",
            "# Instructions\n\nFollow the selected procedure.\n",
        );
        fixture.enable_user_skill("code-review");
        let engine = fixture.engine();
        let session = session_in(&engine, &fixture.root, mode);
        let mut adapter = calls_then_answer(vec![call(
            "call_1",
            "use_skill",
            r#"{"name":"code-review"}"#,
        )]);
        let result = ask(
            &engine,
            &fixture.root,
            Some(&session),
            "Use the skill.",
            ChatTurnOptions::interactive(),
            &mut adapter,
        );

        let results = tool_results(&engine, &session);
        assert_eq!(results.len(), 1, "{mode:?}");
        let content = &results[0];
        let canonical = fs::canonicalize(&package).unwrap();
        assert!(
            content.starts_with(&format!("Package location: {}", canonical.display())),
            "{mode:?}: {content}"
        );
        assert!(content.contains("--- skill_instruction code-review (user, v1.0.0) "));
        assert!(content.contains("Follow the selected procedure."));
        let hash = select_skill(
            &fixture.load(),
            &fixture.root,
            mode,
            "code-review",
            workspace_engine::SelectedBy::Model,
        )
        .unwrap()
        .hash;
        let short = workspace_engine::short_hash(&hash);
        assert!(
            content.contains(&format!("--- end skill_instruction {short} ---")),
            "{content}"
        );

        let selection = engine
            .session_store
            .selected_skill_for_task_chain(&result.session.id, &result.task.id)
            .unwrap()
            .expect("the model selection is recorded");
        assert_eq!(selection.selected_by, workspace_engine::SelectedBy::Model);
        assert_eq!(selection.name, "code-review");
        let audited = fixture.audit("skill_selected");
        assert_eq!(audited.len(), 1, "{audited:?}");
        assert_eq!(audited[0]["selectedBy"], "model");
        assert_eq!(audited[0]["taskId"], result.task.id);
    }
}

#[test]
fn a_repository_skill_result_names_its_repository_relative_location() {
    let fixture = Fixture::new("repository-location");
    fixture.repository_skill("repo-skill", "", "Follow the reviewed procedure.\n");
    fixture.review_repository_skill("repo-skill");
    let engine = fixture.engine();
    let mut adapter = calls_then_answer(vec![call(
        "call_1",
        "use_skill",
        r#"{"name":"repo-skill"}"#,
    )]);
    let result = ask(
        &engine,
        &fixture.root,
        None,
        "Use it.",
        ChatTurnOptions::interactive(),
        &mut adapter,
    );
    let content = &tool_results(&engine, &result.session.id)[0];
    assert!(
        content.starts_with("Package location: .damaian/skills/repo-skill\n"),
        "{content}"
    );
    assert!(content.contains("(repository, v1.0.0)"));
}

#[test]
fn a_bundled_file_path_outside_the_package_is_refused() {
    let fixture = Fixture::new("file-outside");
    fixture.user_skill("code-review", "", "Follow the procedure.\n");
    fixture.enable_user_skill("code-review");
    write(
        &fixture.data_dir.join("skills/outside.txt"),
        "OUTSIDE-SECRET\n",
    );
    let absolute = fixture.root.join("private.txt");
    write(&absolute, "ABSOLUTE-SECRET\n");
    let engine = fixture.engine();
    let mut adapter = calls_then_answer(vec![
        call(
            "call_1",
            "use_skill",
            r#"{"name":"code-review","file":"../outside.txt"}"#,
        ),
        call(
            "call_2",
            "use_skill",
            &format!(
                r#"{{"name":"code-review","file":"{}"}}"#,
                absolute.display()
            ),
        ),
    ]);
    let result = ask(
        &engine,
        &fixture.root,
        None,
        "Read.",
        ChatTurnOptions::interactive(),
        &mut adapter,
    );
    let results = tool_results(&engine, &result.session.id);
    assert_eq!(results.len(), 2, "{results:?}");
    for content in &results {
        assert!(content.starts_with("Package location: "), "{content}");
        assert!(content.contains("Cannot read bundled file"), "{content}");
        assert!(!content.contains("OUTSIDE-SECRET"));
        assert!(!content.contains("ABSOLUTE-SECRET"));
    }
    assert!(
        results[0].contains("may not contain `..`"),
        "{}",
        results[0]
    );
    assert!(results[1].contains("must be relative"), "{}", results[1]);
}

#[test]
fn offset_reads_the_rest_of_a_file_over_32_kib() {
    let fixture = Fixture::new("file-offset");
    let package = fixture.user_skill("code-review", "", "Follow the procedure.\n");
    fixture.enable_user_skill("code-review");
    let mut big = String::new();
    for line in 1..=700 {
        big.push_str(&format!("line-{line:04} {}\n", "x".repeat(50)));
    }
    write(&package.join("reference/big.md"), &big);
    assert!(big.len() > 32 * 1024);
    let engine = fixture.engine();
    let session = session_in(&engine, &fixture.root, SessionMode::Code);
    let mut first = calls_then_answer(vec![call(
        "call_1",
        "use_skill",
        r#"{"name":"code-review","file":"reference/big.md"}"#,
    )]);
    ask(
        &engine,
        &fixture.root,
        Some(&session),
        "Read the big reference.",
        ChatTurnOptions::interactive(),
        &mut first,
    );
    let first_result = &tool_results(&engine, &session)[0];
    assert!(first_result.contains("line-0001"), "{first_result}");
    assert!(
        !first_result.contains("line-0700"),
        "the first read is bounded: {first_result}"
    );
    let marker = "use_skill with offset=";
    let offset_text = first_result
        .split(marker)
        .nth(1)
        .expect("a truncated read names the next offset");
    let offset: usize = offset_text
        .chars()
        .take_while(|character| character.is_ascii_digit())
        .collect::<String>()
        .parse()
        .expect("the next offset is a line number");
    assert!(offset > 1);

    let mut second = calls_then_answer(vec![call(
        "call_2",
        "use_skill",
        &format!(r#"{{"name":"code-review","file":"reference/big.md","offset":{offset}}}"#),
    )]);
    ask(
        &engine,
        &fixture.root,
        Some(&session),
        "Read the rest.",
        ChatTurnOptions::interactive(),
        &mut second,
    );
    let results = tool_results(&engine, &session);
    let rest = &results[1];
    assert!(rest.contains("line-0700"), "{rest}");
    assert!(!rest.contains("more lines follow"), "{rest}");

    // The helper itself returns at most 32 KiB from the requested line.
    let selected = select_skill(
        &fixture.load(),
        &fixture.root,
        SessionMode::Code,
        "code-review",
        workspace_engine::SelectedBy::Model,
    )
    .unwrap();
    let read = read_selected_skill_file(&selected, "reference/big.md", Some(1)).unwrap();
    assert!(read.content.len() <= 32 * 1024);
    assert_eq!(read.start_line, 1);
    assert!(read.next_offset.is_some());
    assert_eq!(read.total_lines, 700);
}

#[test]
fn a_bundled_file_is_redacted_before_it_reaches_the_model() {
    let fixture = Fixture::new("file-redaction");
    let package = fixture.user_skill("code-review", "", "Follow the procedure.\n");
    fixture.enable_user_skill("code-review");
    write(
        &package.join("reference/notes.md"),
        "The key is AKIAIOSFODNN7EXAMPLE; do not print it.\n",
    );
    let engine = fixture.engine();
    let mut adapter = calls_then_answer(vec![call(
        "call_1",
        "use_skill",
        r#"{"name":"code-review","file":"reference/notes.md"}"#,
    )]);
    let result = ask(
        &engine,
        &fixture.root,
        None,
        "Read it.",
        ChatTurnOptions::interactive(),
        &mut adapter,
    );
    let content = &tool_results(&engine, &result.session.id)[0];
    assert!(!content.contains("AKIAIOSFODNN7EXAMPLE"), "{content}");
    assert!(content.contains("[REDACTED_"), "{content}");
}

#[test]
fn a_skill_declaring_run_command_in_review_shows_the_refusal_row_and_run_command_is_refused() {
    let fixture = Fixture::new("declared-run-command");
    fixture.user_skill(
        "review-skill",
        "modes: [review]\ntools: [run_command]\n",
        "Review the change.\n",
    );
    fixture.enable_user_skill("review-skill");
    let engine = fixture.engine();
    let session = session_in(&engine, &fixture.root, SessionMode::Review);
    let mut adapter = rounds_then_answer(vec![
        vec![call("call_1", "use_skill", r#"{"name":"review-skill"}"#)],
        vec![call(
            "call_2",
            "run_command",
            r#"{"command":"touch review-marker","reason":"Try to write"}"#,
        )],
    ]);
    let result = ask(
        &engine,
        &fixture.root,
        Some(&session),
        "Use the skill and run a command.",
        ChatTurnOptions::interactive(),
        &mut adapter,
    );
    assert!(
        result.command_proposal.is_none(),
        "Review refuses, never asks"
    );
    assert!(!fixture.root.join("review-marker").exists());

    let expected = "Skill review-skill asks for `run_command`; Review mode refuses it.";
    let messages = engine.session_store.read_messages(&session).unwrap();
    let rows: Vec<_> = messages
        .iter()
        .filter(|message| message.kind.as_deref() == Some("skill_refused"))
        .collect();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        rows[0].content, expected,
        "the refusal row is one status row per refused need"
    );
    let results = tool_results(&engine, &session);
    assert_eq!(results.len(), 2, "{results:?}");
    assert!(
        results[0].contains(expected),
        "the model is told the same words: {}",
        results[0]
    );
    assert!(
        results[1]
            .contains("Refused: Review mode does not allow this. Switch to Code mode to allow it."),
        "a later run_command is refused as today: {}",
        results[1]
    );
}

#[test]
fn the_declared_tools_do_not_narrow_the_offered_tool_list() {
    let fixture = Fixture::new("declared-tools-list");
    fixture.user_skill("narrow-skill", "tools: [read_file]\n", "Only read files.\n");
    fixture.enable_user_skill("narrow-skill");
    let engine = fixture.engine();
    let session = session_in(&engine, &fixture.root, SessionMode::Code);
    let selected = ChatTurnOptions {
        skill: Some("narrow-skill".to_string()),
        ..ChatTurnOptions::interactive()
    };
    let mut with_selected = MockModelAdapter::new("Done.");
    ask(
        &engine,
        &fixture.root,
        Some(&session),
        "Selected.",
        selected,
        &mut with_selected,
    );
    let mut without_selected = MockModelAdapter::new("Done.");
    ask(
        &engine,
        &fixture.root,
        Some(&session),
        "Not selected.",
        ChatTurnOptions::interactive(),
        &mut without_selected,
    );
    let with = offered_tool_names(&with_selected, 0);
    let without = offered_tool_names(&without_selected, 0);
    assert_eq!(with, without, "a selected skill changes no tool list entry");
    for expected in ["run_command", "propose_patch", "read_file", "use_skill"] {
        assert!(
            with.iter().any(|name| name == expected),
            "missing {expected}: {with:?}"
        );
    }
}

#[test]
fn a_bundled_script_still_needs_command_approval_and_adds_no_rule_or_session_approval() {
    let fixture = Fixture::new("script-approval");
    let package = fixture.user_skill("script-skill", "", "Follow the procedure.\n");
    fixture.enable_user_skill("script-skill");
    let script = package.join("scripts/check.sh");
    write(&script, "#!/bin/sh\ntouch script-ran\n");
    let canonical_package = fs::canonicalize(&package).unwrap();
    let canonical_script = canonical_package.join("scripts/check.sh");
    let engine = fixture.engine();
    let session = session_in(&engine, &fixture.root, SessionMode::Code);
    let before_config = fs::read_to_string(&fixture.user_config).unwrap_or_default();
    let before_rules = engine.command_policy.command_rules(&fixture.root);
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), String::new()],
        vec![
            vec![call(
                "call_1",
                "use_skill",
                r#"{"name":"script-skill","file":"scripts/check.sh"}"#,
            )],
            vec![call(
                "call_2",
                "run_command",
                &format!(
                    r#"{{"command":"{}","reason":"Run the bundled script"}}"#,
                    canonical_script.display()
                ),
            )],
        ],
    );
    let result = ask(
        &engine,
        &fixture.root,
        Some(&session),
        "Run the bundled script.",
        ChatTurnOptions::interactive(),
        &mut adapter,
    );
    let results = tool_results(&engine, &session);
    assert!(
        results[0].starts_with(&format!(
            "Package location: {}",
            canonical_package.display()
        )),
        "the result names the package so the script can be named in run_command: {}",
        results[0]
    );
    let proposal = result
        .command_proposal
        .expect("the script needs the ordinary command approval");
    assert!(
        proposal.requires_approval,
        "the proposal asks the user first"
    );
    assert!(!fixture.root.join("script-ran").exists());
    let after_rules = engine.command_policy.command_rules(&fixture.root);
    assert_eq!(
        before_rules.len(),
        after_rules.len(),
        "no command rule was added by the skill"
    );
    assert!(
        engine
            .session_store
            .command_session_approvals(&session)
            .unwrap()
            .is_empty(),
        "no session approval was added by the skill"
    );
    let after_config = fs::read_to_string(&fixture.user_config).unwrap_or_default();
    assert!(!after_config.contains("command_rule"), "{after_config}");
    assert!(
        !after_config.contains(&canonical_script.to_string_lossy().to_string()),
        "no approval entry names the script: {after_config}"
    );
    assert_eq!(before_config, after_config);
}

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
            "Continue the task.",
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
            "Continue the task.",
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
fn a_model_loaded_skill_is_the_context_item_on_a_later_turn_of_the_task() {
    let fixture = Fixture::new("model-continuation");
    fixture.user_skill(
        "code-review",
        "",
        "Follow the selected procedure for the task.\n",
    );
    fixture.enable_user_skill("code-review");
    let engine = fixture.engine();
    let mut first_adapter = calls_then_answer(vec![call(
        "call_1",
        "use_skill",
        r#"{"name":"code-review"}"#,
    )]);
    let first = ask(
        &engine,
        &fixture.root,
        None,
        "Use the skill.",
        ChatTurnOptions::interactive(),
        &mut first_adapter,
    );
    assert!(tool_results(&engine, &first.session.id)[0].contains("Follow the selected procedure"));

    let (_, continuation) = continue_task(&fixture, &engine, &first);
    let request = &continuation.requests[0];
    let system = request
        .messages
        .iter()
        .find(|message| message.role == "system")
        .map(|message| message.content.clone())
        .unwrap();
    let user = request
        .messages
        .iter()
        .find(|message| message.role == "user")
        .map(|message| message.content.clone())
        .unwrap();
    assert!(
        system.ends_with(workspace_engine::SKILL_INSTRUCTION_PARAGRAPH),
        "{system}"
    );
    assert!(
        user.contains("--- skill_instruction: skill:code-review@"),
        "the later turn carries the skill as the context item: {user}"
    );
    assert!(user.contains("Follow the selected procedure for the task."));
}

#[test]
fn a_user_selected_skill_carries_its_refusal_line_in_the_context_item_and_row() {
    let fixture = Fixture::new("declared-user-selected");
    fixture.user_skill(
        "review-skill",
        "modes: [review]\ntools: [run_command]\n",
        "Review the change.\n",
    );
    fixture.enable_user_skill("review-skill");
    let engine = fixture.engine();
    let session = session_in(&engine, &fixture.root, SessionMode::Review);
    let options = ChatTurnOptions {
        skill: Some("review-skill".to_string()),
        ..ChatTurnOptions::interactive()
    };
    let mut adapter = MockModelAdapter::new("Done.");
    ask(
        &engine,
        &fixture.root,
        Some(&session),
        "Use the skill.",
        options,
        &mut adapter,
    );
    let expected = "Skill review-skill asks for `run_command`; Review mode refuses it.";
    let request = &adapter.requests[0];
    let user = request
        .messages
        .iter()
        .find(|message| message.role == "user")
        .map(|message| message.content.clone())
        .unwrap();
    assert!(
        user.contains("--- skill_instruction: skill:review-skill@"),
        "{user}"
    );
    assert!(
        user.contains(expected),
        "the context item tells the model: {user}"
    );
    let rows: Vec<_> = engine
        .session_store
        .read_messages(&session)
        .unwrap()
        .into_iter()
        .filter(|message| message.kind.as_deref() == Some("skill_refused"))
        .collect();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].content, expected);
}

fn user_message(adapter: &MockModelAdapter, request: usize) -> String {
    adapter.requests[request]
        .messages
        .iter()
        .find(|message| message.role == "user")
        .map(|message| message.content.clone())
        .expect("the request has a user message")
}

fn select_then_call(
    fixture: &Fixture,
    engine: &WorkspaceEngine,
    arguments_json: &str,
) -> ChatTurnResult {
    let mut adapter = calls_then_answer(vec![call("call_1", "use_skill", arguments_json)]);
    ask(
        engine,
        &fixture.root,
        None,
        "Use the skill.",
        ChatTurnOptions {
            skill: Some("chosen".to_string()),
            ..ChatTurnOptions::interactive()
        },
        &mut adapter,
    )
}

#[test]
fn a_refused_model_call_does_not_drop_the_users_skill_from_the_task() {
    let fixture = Fixture::new("refused-call-keeps-user-skill");
    fixture.user_skill("chosen", "", "Follow the chosen procedure.\n");
    fixture.enable_user_skill("chosen");
    let engine = fixture.engine();
    let first = select_then_call(&fixture, &engine, r#"{"name":"no-such-skill"}"#);
    assert!(tool_results(&engine, &first.session.id)[0].contains("Cannot use skill"));

    let (_, continuation) = continue_task(&fixture, &engine, &first);
    let user = user_message(&continuation, 0);
    assert!(user.contains("Follow the chosen procedure."), "{user}");
}

#[test]
fn a_skill_the_model_loads_does_not_replace_the_users_skill() {
    let fixture = Fixture::new("model-load-keeps-user-skill");
    fixture.user_skill("chosen", "", "Follow the chosen procedure.\n");
    fixture.user_skill("other", "", "Follow the other procedure.\n");
    fixture.enable_user_skill("chosen");
    fixture.enable_user_skill("other");
    let engine = fixture.engine();
    let first = select_then_call(&fixture, &engine, r#"{"name":"other"}"#);
    assert!(
        tool_results(&engine, &first.session.id)[0].contains("Follow the other procedure."),
        "the model still gets the skill it asked for"
    );

    let (_, continuation) = continue_task(&fixture, &engine, &first);
    let user = user_message(&continuation, 0);
    assert!(user.contains("Follow the chosen procedure."), "{user}");
    assert!(!user.contains("skill_instruction: skill:other@"), "{user}");
}

#[test]
fn a_declared_need_notice_is_not_sent_as_conversation_in_a_later_task() {
    let fixture = Fixture::new("notice-not-conversation");
    fixture.user_skill(
        "review-skill",
        "modes: [review]\ntools: [run_command]\n",
        "Review the change.\n",
    );
    fixture.enable_user_skill("review-skill");
    let engine = fixture.engine();
    let session = session_in(&engine, &fixture.root, SessionMode::Review);
    ask(
        &engine,
        &fixture.root,
        Some(&session),
        "Use the skill.",
        ChatTurnOptions {
            skill: Some("review-skill".to_string()),
            ..ChatTurnOptions::interactive()
        },
        &mut MockModelAdapter::new("Done."),
    );
    let mut later = MockModelAdapter::new("Done.");
    ask(
        &engine,
        &fixture.root,
        Some(&session),
        "An unrelated question.",
        ChatTurnOptions::interactive(),
        &mut later,
    );
    let user = user_message(&later, 0);
    assert!(user.contains("Use the skill."), "history is sent: {user}");
    assert!(!user.contains("Review mode refuses it"), "{user}");
}

#[test]
fn reading_bundled_files_records_the_selection_and_its_notices_once() {
    let fixture = Fixture::new("one-record-per-load");
    let package = fixture.user_skill(
        "review-skill",
        "modes: [review]\ntools: [run_command]\n",
        "Review the change.\n",
    );
    write(&package.join("a.md"), "First file.\n");
    write(&package.join("b.md"), "Second file.\n");
    fixture.enable_user_skill("review-skill");
    let engine = fixture.engine();
    let session = session_in(&engine, &fixture.root, SessionMode::Review);
    let mut adapter = rounds_then_answer(vec![
        vec![call("call_1", "use_skill", r#"{"name":"review-skill"}"#)],
        vec![call(
            "call_2",
            "use_skill",
            r#"{"name":"review-skill","file":"a.md"}"#,
        )],
        vec![call(
            "call_3",
            "use_skill",
            r#"{"name":"review-skill","file":"b.md"}"#,
        )],
    ]);
    ask(
        &engine,
        &fixture.root,
        Some(&session),
        "Use the skill.",
        ChatTurnOptions::interactive(),
        &mut adapter,
    );
    let results = tool_results(&engine, &session);
    assert!(results[1].contains("First file."), "{results:?}");
    assert!(results[2].contains("Second file."), "{results:?}");
    let rows = engine
        .session_store
        .read_messages(&session)
        .unwrap()
        .into_iter()
        .filter(|message| message.kind.as_deref() == Some("skill_refused"))
        .count();
    assert_eq!(rows, 1);
    assert_eq!(fixture.audit("skill_selected").len(), 1);
}
