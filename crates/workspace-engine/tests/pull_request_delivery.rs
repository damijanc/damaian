//! Push and pull-request delivery, per
//! `docs/specs/37_pull_request_creation/proposal.md`.
//!
//! Task 2 covers the push: preparation and its refusals, base resolution
//! (§5.3), the apply, force push being inexpressible (§5.4), and recovery of
//! an interrupted push (§5.5). Every push goes to a local bare repository
//! behind a github.com URL (`support/bare_remote.rs`); no test contacts a real
//! remote.

mod support;

use std::fs;
use support::bare_remote::BareRemote;
use workspace_engine::{
    BaseEvidence, BaseResolution, CancelToken, Config, DeliveryError, ExternalWrite, GitHubRepo,
    PullRequestTransportKind, PushPreparation, SessionMode, TaskStatus, WorkspaceEngine,
    classify_session, parse_github_remote, repository_id_for_root, resume_allowed,
};

struct Fixture {
    remote: BareRemote,
    engine: WorkspaceEngine,
    session_id: String,
}

impl Fixture {
    fn new(name: &str, origin_head: bool) -> Self {
        Self::with_config(name, origin_head, |_| {})
    }

    fn with_config(name: &str, origin_head: bool, change: impl FnOnce(&mut Config)) -> Self {
        let remote = BareRemote::new(name, origin_head);
        let engine = engine_for(&remote, change);
        let session = engine
            .session_store
            .create_session(&repository_id_for_root(&remote.repo), "Delivery")
            .unwrap();
        engine
            .session_store
            .set_session_mode(&session.id, SessionMode::Code, "user")
            .unwrap();
        Self {
            remote,
            engine,
            session_id: session.id,
        }
    }

    fn prepare(&self) -> PushPreparation {
        self.prepare_with_base(None)
    }

    fn prepare_with_base(&self, base: Option<&str>) -> PushPreparation {
        self.engine
            .delivery
            .prepare_push(&self.remote.repo, &self.session_id, base)
            .expect("preparation")
    }

    /// A branch with one commit beyond `main`, checked out.
    fn feature(&self, name: &str) -> String {
        self.remote.git(&["checkout", "-q", "-b", name]);
        self.remote
            .commit(&format!("{name}.txt"), "work\n", &format!("Work on {name}"))
    }

    fn push(
        &self,
        preparation: &PushPreparation,
    ) -> Result<workspace_engine::PushOutcome, DeliveryError> {
        self.engine.delivery.push(
            preparation.prepare_id.as_deref().expect("a record"),
            preparation.write.as_ref().expect("a push"),
            "local_user",
            &CancelToken::new(),
        )
    }

    fn audit(&self) -> String {
        let mut text = String::new();
        let dir = self.remote.base.join("data").join("audit");
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                text.push_str(&fs::read_to_string(entry.path()).unwrap_or_default());
            }
        }
        text
    }
}

fn engine_for(remote: &BareRemote, change: impl FnOnce(&mut Config)) -> WorkspaceEngine {
    let mut config = Config {
        data_dir: remote.base.join("data"),
        enable_index_watcher: false,
        // The pushes run through `CommandRunner`; resolving the user's
        // interactive `PATH` would only add a login shell to every test.
        command_path_from_interactive_shell: false,
        ..Config::default()
    };
    change(&mut config);
    WorkspaceEngine::new(config)
}

fn refusal_code(preparation: &PushPreparation) -> &str {
    assert!(!preparation.can_apply, "{preparation:?}");
    preparation.refusal_code.as_deref().unwrap_or("none")
}

#[test]
fn a_push_lands_and_sets_the_upstream() {
    let fixture = Fixture::new("lands", true);
    let local = fixture.feature("feature");
    let preparation = fixture.prepare();
    assert!(preparation.can_apply, "{preparation:?}");
    assert!(!preparation.already_pushed);
    assert_eq!(preparation.remote_oid, None);
    assert_eq!(
        preparation.repository,
        Some(parse_github_remote("https://github.com/acme/widget").unwrap())
    );
    let Some(ExternalWrite::PushBranch {
        remote,
        local_ref,
        remote_ref,
        local_oid,
        commits,
        set_upstream,
    }) = preparation.write.clone()
    else {
        panic!("a push write: {preparation:?}");
    };
    assert_eq!(remote, "origin");
    assert_eq!(local_ref, "refs/heads/feature");
    assert_eq!(remote_ref, "refs/heads/feature");
    assert_eq!(local_oid, local);
    assert_eq!(commits.len(), 1, "{commits:?}");
    assert!(commits[0].ends_with("Work on feature"), "{commits:?}");
    assert!(set_upstream);
    assert_eq!(fixture.remote.origin_branch("feature"), None);

    let outcome = fixture.push(&preparation).expect("push");
    assert_eq!(fixture.remote.origin_branch("feature"), Some(local.clone()));
    assert_eq!(
        fixture.remote.git(&["config", "branch.feature.merge"]),
        "refs/heads/feature"
    );
    assert_eq!(
        fixture.remote.git(&["config", "branch.feature.remote"]),
        "origin"
    );
    assert_eq!(outcome.git_commands.len(), 1);
    let command = &outcome.git_commands[0];
    assert!(
        command.contains(
            "'push' '--porcelain' '--set-upstream' '--' 'origin' 'refs/heads/feature:refs/heads/feature'"
        ),
        "{command}"
    );
    for forbidden in ["--force", "-f'", "--force-with-lease", "'+"] {
        assert!(!command.contains(forbidden), "{command}");
    }

    let record = fixture
        .engine
        .delivery
        .load_record(&outcome.prepare_id)
        .unwrap();
    assert_eq!(record.state, "pushed");
    assert!(record.task_id.is_some());
    assert_eq!(record.git_commands, outcome.git_commands);

    let audit = fixture.audit();
    assert!(audit.contains("git_push_prepared"), "{audit}");
    assert!(audit.contains("git_pushed"), "{audit}");
    assert!(
        !audit.contains("Work on feature"),
        "subjects are not audited"
    );
    fixture.remote.cleanup();
}

#[test]
fn an_applied_push_cannot_be_applied_twice() {
    let fixture = Fixture::new("twice", true);
    fixture.feature("feature");
    let preparation = fixture.prepare();
    fixture.push(&preparation).expect("first push");
    let error = fixture.push(&preparation).unwrap_err();
    assert_eq!(error.code(), "push_not_prepared", "{error:?}");
    fixture.remote.cleanup();
}

#[test]
fn a_push_record_needs_its_own_exact_approval() {
    let fixture = Fixture::new("approval", true);
    let local = fixture.feature("feature");
    let preparation = fixture.prepare();
    let prepare_id = preparation.prepare_id.clone().unwrap();
    let pull_request = ExternalWrite::CreatePullRequest {
        transport: PullRequestTransportKind::Gh,
        repository: parse_github_remote("https://github.com/acme/widget").unwrap(),
        base: "main".to_string(),
        head: "feature".to_string(),
        head_oid: local.clone(),
        title: "Title".to_string(),
        body_sha256: "0".repeat(64),
        body_bytes: 0,
        draft: false,
    };
    let error = fixture
        .engine
        .delivery
        .push(
            &prepare_id,
            &pull_request,
            "local_user",
            &CancelToken::new(),
        )
        .unwrap_err();
    assert_eq!(error.code(), "push_approval_mismatch");

    let Some(ExternalWrite::PushBranch {
        remote,
        local_ref,
        remote_ref,
        commits,
        set_upstream,
        ..
    }) = preparation.write.clone()
    else {
        panic!("a push");
    };
    let other = ExternalWrite::PushBranch {
        remote,
        local_ref,
        remote_ref,
        local_oid: "0".repeat(40),
        commits,
        set_upstream,
    };
    let error = fixture
        .engine
        .delivery
        .push(&prepare_id, &other, "local_user", &CancelToken::new())
        .unwrap_err();
    assert_eq!(error.code(), "push_approval_mismatch");
    assert_eq!(fixture.remote.origin_branch("feature"), None, "nothing ran");

    // The refusals did not consume the record: the exact approval still works.
    fixture.push(&preparation).expect("push");
    fixture.remote.cleanup();
}

#[test]
fn a_remote_that_moved_between_prepare_and_apply_is_reported_as_diverged() {
    let fixture = Fixture::new("moved", true);
    fixture.feature("feature");
    fixture.push(&fixture.prepare()).expect("the first push");
    fixture.remote.commit("more.txt", "more\n", "More work");
    let preparation = fixture.prepare();
    assert!(preparation.can_apply, "{preparation:?}");
    assert!(
        !preparation
            .write
            .as_ref()
            .map(|write| matches!(
                write,
                ExternalWrite::PushBranch {
                    set_upstream: true,
                    ..
                }
            ))
            .unwrap()
    );
    let theirs = fixture
        .remote
        .push_from_elsewhere("feature", "theirs.txt", "Someone else's work");

    let error = fixture.push(&preparation).unwrap_err();
    assert_eq!(error.code(), "push_diverged", "{error:?}");
    let message = error.message();
    assert!(message.contains("never force-pushes"), "{message}");
    assert!(message.contains("pull or rebase"), "{message}");
    assert_eq!(fixture.remote.origin_branch("feature"), Some(theirs));
    assert!(fixture.audit().contains("git_push_refused"));
    fixture.remote.cleanup();
}

#[test]
fn a_diverged_remote_branch_is_refused_at_preparation() {
    let fixture = Fixture::new("diverged", true);
    fixture.feature("feature");
    fixture.push(&fixture.prepare()).expect("the first push");
    fixture
        .remote
        .push_from_elsewhere("feature", "theirs.txt", "Someone else's work");
    fixture.remote.commit("mine.txt", "mine\n", "My work");
    let preparation = fixture.prepare();
    assert_eq!(refusal_code(&preparation), "push_diverged");
    assert!(preparation.prepare_id.is_none());
    fixture.remote.cleanup();
}

#[test]
fn a_remote_that_already_has_the_commit_is_already_pushed() {
    let fixture = Fixture::new("already", true);
    let local = fixture.feature("feature");
    fixture.remote.git(&["push", "-q", "origin", "feature"]);
    let preparation = fixture.prepare();
    assert!(preparation.already_pushed, "{preparation:?}");
    assert!(!preparation.can_apply);
    assert_eq!(preparation.refusal, None);
    assert_eq!(preparation.remote_oid, Some(local));
    let record = fixture
        .engine
        .delivery
        .load_record(preparation.prepare_id.as_deref().unwrap())
        .unwrap();
    assert_eq!(record.state, "already_pushed");
    let error = fixture.push(&preparation).unwrap_err();
    assert_eq!(error.code(), "push_not_prepared");
    fixture.remote.cleanup();
}

#[test]
fn preparation_refuses_each_unsafe_state() {
    // Not Code mode.
    let fixture = Fixture::new("modes", true);
    fixture.feature("feature");
    for mode in [SessionMode::Ask, SessionMode::Plan, SessionMode::Review] {
        fixture
            .engine
            .session_store
            .set_session_mode(&fixture.session_id, mode, "user")
            .unwrap();
        assert_eq!(refusal_code(&fixture.prepare()), "delivery_not_code_mode");
    }
    fixture.remote.cleanup();

    // The capability is off.
    let fixture = Fixture::with_config("capability", true, |config| {
        config.allow_remote_writes = false;
    });
    fixture.feature("feature");
    assert_eq!(
        refusal_code(&fixture.prepare()),
        "delivery_remote_writes_off"
    );
    fixture.remote.cleanup();

    // A detached HEAD.
    let fixture = Fixture::new("detached", true);
    fixture.feature("feature");
    fixture.remote.git(&["checkout", "-q", "--detach"]);
    assert_eq!(refusal_code(&fixture.prepare()), "push_detached_head");
    fixture.remote.cleanup();

    // A merge in progress.
    let fixture = Fixture::new("merging", true);
    fixture.remote.commit("conflict.txt", "a\n", "base");
    fixture.remote.git(&["checkout", "-q", "-b", "other"]);
    fixture.remote.commit("conflict.txt", "other\n", "other");
    fixture
        .remote
        .git(&["checkout", "-q", "-b", "feature", "main"]);
    fixture
        .remote
        .commit("conflict.txt", "feature\n", "feature");
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(&fixture.remote.repo)
        .args(["merge", "other"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(refusal_code(&fixture.prepare()), "push_git_state");
    fixture.remote.cleanup();

    // Not a github.com remote.
    let fixture = Fixture::new("gitlab", true);
    fixture.feature("feature");
    fixture.remote.git(&[
        "remote",
        "set-url",
        "origin",
        "https://gitlab.com/acme/widget.git",
    ]);
    assert_eq!(refusal_code(&fixture.prepare()), "push_unsupported_remote");
    fixture.remote.cleanup();

    // The head is the remote's default branch.
    let fixture = Fixture::new("default", true);
    fixture.remote.commit("main.txt", "main\n", "On main");
    assert_eq!(refusal_code(&fixture.prepare()), "push_head_is_default");
    fixture.remote.cleanup();

    // The head is the base the user named.
    let fixture = Fixture::new("base", false);
    fixture.feature("feature");
    assert_eq!(
        refusal_code(&fixture.prepare_with_base(Some("feature"))),
        "push_head_is_base"
    );
    assert_eq!(
        refusal_code(&fixture.prepare_with_base(Some("--force"))),
        "push_invalid_base"
    );
    fixture.remote.cleanup();
}

#[test]
fn the_base_is_asked_for_without_evidence() {
    let fixture = Fixture::new("ask", false);
    // The push updates `refs/remotes/origin/release` itself. No fetch: since
    // Git 2.48 a fetch also creates `origin/HEAD` (`followRemoteHEAD`), which
    // is the evidence this test needs to be absent.
    fixture
        .remote
        .git(&["push", "-q", "origin", "main:release"]);
    assert_eq!(
        fixture.remote.git(&[
            "for-each-ref",
            "--format=%(refname)",
            "refs/remotes/origin/HEAD"
        ]),
        ""
    );
    fixture.feature("feature");
    let preparation = fixture.prepare();
    assert!(preparation.can_apply, "the push does not need a base");
    let Some(BaseResolution::Ask { candidates }) = preparation.base.clone() else {
        panic!("a question: {preparation:?}");
    };
    assert_eq!(candidates, vec!["main".to_string(), "release".to_string()]);
    // Without a base the card lists what the remote does not have.
    let Some(ExternalWrite::PushBranch { commits, .. }) = &preparation.write else {
        panic!("a push");
    };
    assert_eq!(commits.len(), 1, "{commits:?}");
    fixture.remote.cleanup();
}

#[test]
fn origin_head_alone_is_offered_as_the_base() {
    let fixture = Fixture::new("origin-head", true);
    fixture.feature("feature");
    assert_eq!(
        fixture.prepare().base,
        Some(BaseResolution::Resolved {
            base: "main".to_string(),
            evidence: vec![BaseEvidence::RemoteDefault {
                remote: "origin".to_string()
            }],
        })
    );
    fixture.remote.cleanup();
}

/// Create `name` from `HEAD` through spec 36's engine, so a branch record
/// exists, and switch to it with one commit.
fn create_through_branch_engine(fixture: &Fixture, name: &str) -> String {
    let preparation = fixture
        .engine
        .branch
        .prepare_create(&fixture.remote.repo, name, None, &fixture.session_id)
        .unwrap();
    assert!(preparation.can_apply, "{preparation:?}");
    fixture
        .engine
        .branch
        .apply(
            &preparation.prepare_id,
            &preparation.mutation,
            "local_user",
            false,
        )
        .unwrap();
    fixture.remote.git(&["checkout", "-q", name]);
    fixture
        .remote
        .commit(&format!("{name}.txt"), "work\n", &format!("Work on {name}"))
}

#[test]
fn a_branch_record_is_base_evidence() {
    let fixture = Fixture::new("record", false);
    create_through_branch_engine(&fixture, "feature");
    let preparation = fixture.prepare();
    let Some(BaseResolution::Resolved { base, evidence }) = preparation.base.clone() else {
        panic!("resolved: {preparation:?}");
    };
    assert_eq!(base, "main");
    assert!(
        matches!(evidence.as_slice(), [BaseEvidence::BranchRecord { start_point, .. }] if start_point == "HEAD"),
        "{evidence:?}"
    );
    fixture.remote.cleanup();
}

#[test]
fn a_branch_record_and_origin_head_that_agree_are_both_named() {
    let fixture = Fixture::new("agree", true);
    create_through_branch_engine(&fixture, "feature");
    let Some(BaseResolution::Resolved { base, evidence }) = fixture.prepare().base else {
        panic!("resolved");
    };
    assert_eq!(base, "main");
    assert_eq!(evidence.len(), 2, "{evidence:?}");
    fixture.remote.cleanup();
}

#[test]
fn a_branch_record_and_origin_head_that_disagree_ask() {
    let fixture = Fixture::new("disagree", true);
    fixture.remote.git(&["checkout", "-q", "-b", "develop"]);
    fixture.remote.commit("develop.txt", "d\n", "Develop");
    fixture
        .remote
        .git(&["push", "-q", "-u", "origin", "develop"]);
    create_through_branch_engine(&fixture, "feature");
    let preparation = fixture.prepare();
    let Some(BaseResolution::Ask { candidates }) = preparation.base.clone() else {
        panic!("a question: {preparation:?}");
    };
    assert_eq!(
        &candidates[..2],
        &["develop".to_string(), "main".to_string()]
    );
    fixture.remote.cleanup();
}

#[test]
fn a_dangling_push_marker_is_unknown_and_inspection_reads_the_remote() {
    let fixture = Fixture::new("dangling", true);
    let local = fixture.feature("feature");
    let preparation = fixture.prepare();
    let prepare_id = preparation.prepare_id.clone().unwrap();

    // What `push` does before Git runs, then a crash.
    let store = &fixture.engine.session_store;
    let task = store
        .create_task(&fixture.session_id, "", "mock", "mock")
        .unwrap();
    let task_id = task.id.clone();
    let task = store
        .update_task_status(&task, TaskStatus::RunningTool, None)
        .unwrap();
    let _marker = store
        .start_action(&task, "git_push", &prepare_id, true)
        .unwrap();
    let recovered =
        classify_session(store, &fixture.engine.audit_log, &fixture.session_id).unwrap();
    let push = recovered
        .iter()
        .find(|recovered| recovered.task_id == task_id)
        .expect("the push task is recovered");
    assert_eq!(push.classification, TaskStatus::UnknownExternalOutcome);
    assert!(!resume_allowed(push));

    let inspection = fixture.engine.delivery.inspect_push(&prepare_id).unwrap();
    assert_eq!(inspection.outcome, "not_landed", "{inspection:?}");
    assert_eq!(inspection.actual_oid, None);
    assert_eq!(
        fixture.remote.origin_branch("feature"),
        None,
        "inspection never pushes"
    );

    // The push did reach the remote before the crash.
    fixture.remote.git(&["push", "-q", "origin", "feature"]);
    let inspection = fixture.engine.delivery.inspect_push(&prepare_id).unwrap();
    assert_eq!(inspection.outcome, "landed", "{inspection:?}");
    assert_eq!(inspection.actual_oid, Some(local));

    // Someone else moved it further.
    fixture
        .remote
        .push_from_elsewhere("feature", "theirs.txt", "Theirs");
    let inspection = fixture.engine.delivery.inspect_push(&prepare_id).unwrap();
    assert_eq!(inspection.outcome, "other_ref_state", "{inspection:?}");
    fixture.remote.cleanup();
}

#[test]
fn a_repository_record_survives_a_round_trip() {
    let repo: GitHubRepo = parse_github_remote("git@github.com:acme/widget.git").unwrap();
    let json = serde_json::to_string(&repo).unwrap();
    assert_eq!(json, r#"{"owner":"acme","name":"widget"}"#);
    assert_eq!(serde_json::from_str::<GitHubRepo>(&json).unwrap(), repo);
}

#[test]
fn a_remote_name_that_reads_as_an_option_is_refused() {
    // Preparation: `branch.<b>.remote` comes from the repository's own config.
    for name in ["--force", "--receive-pack=touch pwned", "-f"] {
        let fixture = Fixture::new("option-remote", true);
        fixture.feature("feature");
        fixture.remote.git(&[
            "config",
            &format!("remote.{name}.url"),
            support::bare_remote::GITHUB_URL,
        ]);
        fixture
            .remote
            .git(&["config", "branch.feature.remote", name]);
        let preparation = fixture.prepare();
        assert_eq!(refusal_code(&preparation), "push_invalid_remote", "{name}");
        assert!(preparation.prepare_id.is_none());
        assert_eq!(fixture.remote.origin_branch("feature"), None);
        fixture.remote.cleanup();
    }

    // Apply: a record whose remote was rewritten on disk is refused too.
    let fixture = Fixture::new("option-record", true);
    fixture.feature("feature");
    let preparation = fixture.prepare();
    let prepare_id = preparation.prepare_id.clone().unwrap();
    let path = fixture
        .remote
        .base
        .join("data")
        .join("delivery")
        .join(format!("{prepare_id}.json"));
    let tampered = fs::read_to_string(&path)
        .unwrap()
        .replace(r#""remote": "origin""#, r#""remote": "--force""#);
    assert!(tampered.contains(r#""remote": "--force""#));
    fs::write(&path, tampered).unwrap();
    let write = fixture
        .engine
        .delivery
        .load_record(&prepare_id)
        .unwrap()
        .write;
    let error = fixture
        .engine
        .delivery
        .push(&prepare_id, &write, "local_user", &CancelToken::new())
        .unwrap_err();
    assert_eq!(error.code(), "push_invalid_remote", "{error:?}");
    assert_eq!(fixture.remote.origin_branch("feature"), None, "nothing ran");
    fixture.remote.cleanup();
}
