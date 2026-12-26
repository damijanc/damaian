//! Skill discovery, review and enable state, per spec 118 Task 2.
//!
//! These tests pin proposal §5.1–§5.3 and O2: a repository skill is inactive
//! until reviewed and active at exactly the package hash the user saw; any
//! file change makes it inactive again; a stale review is refused; a user
//! skill is off until enabled, then asks for review again only when its
//! declared needs change. A repository may turn skills off and may never
//! approve or enable one. Discovery executes nothing.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use workspace_engine::{
    AuditLog, Config, ConfigOverlay, RepositoryConfigReport, RepositoryKeyClass, SecretScanner,
    SkillListing, SkillReviewDecision, SkillSource, SkillState, add_user_skill,
    enable_shown_user_skill, list_skills, read_skill_for_review, remove_user_skill,
    repository_id_for_root, review_skill, set_skill_enabled,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_dir(name: &str) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock should work")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damaian-skills-state-{name}-{now}-{}-{}",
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

fn write_skill(package: &Path, name: &str, extra: &str) {
    write(
        &package.join("SKILL.md"),
        &format!(
            "---\nname: {name}\ndescription: A skill for the state tests.\n\
             version: 1.0.0\n{extra}---\n# Instructions\n\nDo the thing.\n"
        ),
    );
}

fn base_config(data_dir: &Path) -> Config {
    Config {
        data_dir: data_dir.to_path_buf(),
        enable_index_watcher: false,
        ..Config::default()
    }
}

struct Fixture {
    root: PathBuf,
    data_dir: PathBuf,
    user_config: PathBuf,
    repository_config: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let root = temp_dir(name);
        let data_dir = root.join(".damaian-data");
        let user_config = data_dir.join("config").join("user.conf");
        let repository_config = Config::repository_config_path(&root);
        Self {
            root,
            data_dir,
            user_config,
            repository_config,
        }
    }

    fn load(&self) -> (Config, RepositoryConfigReport) {
        Config::load_scoped(
            base_config(&self.data_dir),
            Some(&self.user_config),
            Some(&self.repository_config),
            None,
            Some(&self.root),
        )
        .expect("fixture config should load")
    }

    fn reload(&self) -> Config {
        self.load().0
    }

    fn repository_id(&self) -> String {
        repository_id_for_root(&self.root)
    }

    fn user_skill(&self, name: &str, extra: &str) -> PathBuf {
        let package = self.data_dir.join("skills").join(name);
        write_skill(&package, name, extra);
        package
    }

    fn repository_skill(&self, name: &str, extra: &str) -> PathBuf {
        let package = self.root.join(".damaian").join("skills").join(name);
        write_skill(&package, name, extra);
        package
    }

    fn write_repository_config(&self, content: &str) {
        write(&self.repository_config, content);
    }
}

fn listing<'a>(listings: &'a [SkillListing], source: SkillSource, name: &str) -> &'a SkillListing {
    listings
        .iter()
        .find(|skill| skill.source == source && skill.name == name)
        .unwrap_or_else(|| panic!("{name} ({source:?}) is not listed: {listings:?}"))
}

fn state_of(listings: &[SkillListing], source: SkillSource, name: &str) -> SkillState {
    listing(listings, source, name).state.clone()
}

fn events(data_dir: &Path, event_type: &str) -> Vec<std::collections::HashMap<String, String>> {
    AuditLog::new(data_dir, true, SecretScanner::new(Vec::new())).read_events(event_type)
}

#[test]
fn a_repository_skill_is_pending_until_reviewed_and_inactive_after_any_change() {
    let fixture = Fixture::new("repository-review");
    fixture.repository_skill("code-review", "");

    let (config, _) = fixture.load();
    let listings = list_skills(&config, &fixture.root);
    let pending = listing(&listings, SkillSource::Repository, "code-review");
    assert_eq!(pending.state, SkillState::PendingReview);
    let approved_hash = pending.hash.clone();
    assert!(approved_hash.starts_with("sha256:"), "{approved_hash}");

    let path = review_skill(
        &config,
        &fixture.root,
        "code-review",
        SkillReviewDecision::Approve {
            hash: approved_hash.clone(),
        },
    )
    .expect("the review is written");
    assert_eq!(path, fixture.user_config);
    assert!(
        fs::read_to_string(&fixture.user_config)
            .unwrap()
            .contains(&format!(
                "skill_review.{}.code-review={approved_hash}",
                fixture.repository_id()
            ))
    );
    let reviewed = events(&fixture.data_dir, "skill_reviewed");
    assert_eq!(reviewed.len(), 1);
    assert_eq!(reviewed[0]["skillName"], "code-review");
    assert_eq!(reviewed[0]["decision"], "approved");
    assert_eq!(reviewed[0]["hash"], approved_hash);

    let config = fixture.reload();
    assert_eq!(
        state_of(
            &list_skills(&config, &fixture.root),
            SkillSource::Repository,
            "code-review"
        ),
        SkillState::Active
    );

    // Any file change, not only SKILL.md, makes it inactive again.
    write(
        &fixture
            .root
            .join(".damaian/skills/code-review/reference/notes.md"),
        "changed after review\n",
    );
    let config = fixture.reload();
    assert_eq!(
        state_of(
            &list_skills(&config, &fixture.root),
            SkillSource::Repository,
            "code-review"
        ),
        SkillState::ChangedSinceReview
    );

    // A review of the hash that was on screen before the change is refused,
    // and does not replace the approval.
    let error = review_skill(
        &config,
        &fixture.root,
        "code-review",
        SkillReviewDecision::Approve {
            hash: approved_hash.clone(),
        },
    )
    .unwrap_err();
    assert!(error.to_string().contains("changed since"), "{error}");
    assert_eq!(
        state_of(
            &list_skills(&fixture.reload(), &fixture.root),
            SkillSource::Repository,
            "code-review"
        ),
        SkillState::ChangedSinceReview
    );

    // Reviewing the current package activates it again.
    let current = listing(
        &list_skills(&fixture.reload(), &fixture.root),
        SkillSource::Repository,
        "code-review",
    )
    .hash
    .clone();
    review_skill(
        &fixture.reload(),
        &fixture.root,
        "code-review",
        SkillReviewDecision::Approve { hash: current },
    )
    .unwrap();
    assert_eq!(
        state_of(
            &list_skills(&fixture.reload(), &fixture.root),
            SkillSource::Repository,
            "code-review"
        ),
        SkillState::Active
    );
}

#[test]
fn a_repository_skill_shadowed_by_a_user_skill_is_never_the_user_skill() {
    let fixture = Fixture::new("shadowing");
    fixture.user_skill("code-review", "");
    fixture.repository_skill("code-review", "");

    let config = fixture.reload();
    set_skill_enabled(&config, &fixture.root, "code-review", true).unwrap();
    let repository_hash = listing(
        &list_skills(&fixture.reload(), &fixture.root),
        SkillSource::Repository,
        "code-review",
    )
    .hash
    .clone();
    review_skill(
        &fixture.reload(),
        &fixture.root,
        "code-review",
        SkillReviewDecision::Approve {
            hash: repository_hash,
        },
    )
    .unwrap();

    let listings = list_skills(&fixture.reload(), &fixture.root);
    assert_eq!(
        state_of(&listings, SkillSource::User, "code-review"),
        SkillState::Active
    );
    assert_eq!(
        state_of(&listings, SkillSource::Repository, "code-review"),
        SkillState::Shadowed,
        "the repository package must not take the user's name"
    );
}

#[test]
fn a_repository_cannot_record_a_review_or_enable_a_skill_but_may_turn_skills_off() {
    let fixture = Fixture::new("repository-overlay");
    let repository_id = fixture.repository_id();
    let hash = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    fixture.write_repository_config(&format!(
        "skill_review.{repository_id}.code-review={hash}\n\
         skill_enabled.user.code-review={hash}\n\
         skill_enabled.{repository_id}.code-review=off\n\
         skills_enabled=true\n"
    ));

    let (config, report) = fixture.load();
    assert!(config.skill_reviews_by_repository.is_empty());
    assert!(config.skill_enabled.user.is_empty());
    assert!(config.skill_enabled.by_repository.is_empty());
    assert!(
        config.skills_enabled,
        "a repository may not decide the switch either way"
    );
    let class = |key: &str| {
        report
            .rejected_keys
            .iter()
            .find(|rejected| rejected.key == key)
            .map(|rejected| rejected.class)
    };
    assert_eq!(
        class(&format!("skill_review.{repository_id}.code-review")),
        Some(RepositoryKeyClass::UserOwned)
    );
    assert_eq!(
        class("skill_enabled.user.code-review"),
        Some(RepositoryKeyClass::UserOwned)
    );
    assert_eq!(
        class(&format!("skill_enabled.{repository_id}.code-review")),
        Some(RepositoryKeyClass::UserOwned)
    );
    assert_eq!(
        class("skills_enabled"),
        Some(RepositoryKeyClass::RestrictOnly)
    );

    // Turning skills off is the one direction a repository may take.
    fixture.write_repository_config("skills_enabled=false\n");
    let (config, report) = fixture.load();
    assert!(!config.skills_enabled);
    assert!(
        report.rejected_keys.is_empty(),
        "{:?}",
        report.rejected_keys
    );
}

#[test]
fn a_user_skill_is_disabled_until_enabled_and_asks_again_only_when_needs_change() {
    let fixture = Fixture::new("user-enable");
    let package = fixture.user_skill("mine", "");

    let config = fixture.reload();
    assert_eq!(
        state_of(
            &list_skills(&config, &fixture.root),
            SkillSource::User,
            "mine"
        ),
        SkillState::Disabled
    );

    set_skill_enabled(&config, &fixture.root, "mine", true).expect("the enable is written");
    let enabled = events(&fixture.data_dir, "skill_enabled");
    assert_eq!(enabled.len(), 1);
    assert_eq!(enabled[0]["skillName"], "mine");
    assert_eq!(enabled[0]["source"], "user");
    let config = fixture.reload();
    assert_eq!(
        state_of(
            &list_skills(&config, &fixture.root),
            SkillSource::User,
            "mine"
        ),
        SkillState::Active
    );

    // Instructions-only change: still active, because only the needs hash is
    // stored for a user skill (O2).
    write_skill(&package, "mine", "");
    write(
        &package.join("SKILL.md"),
        "---\nname: mine\ndescription: A skill for the state tests.\nversion: 1.0.0\n---\n\
         # Instructions\n\nDo a different, longer thing now.\n",
    );
    let config = fixture.reload();
    assert_eq!(
        state_of(
            &list_skills(&config, &fixture.root),
            SkillSource::User,
            "mine"
        ),
        SkillState::Active
    );

    // A declared-needs change asks for review again.
    write_skill(&package, "mine", "tools: [read_file]\n");
    let config = fixture.reload();
    assert_eq!(
        state_of(
            &list_skills(&config, &fixture.root),
            SkillSource::User,
            "mine"
        ),
        SkillState::PendingReview
    );

    // Enabling again stores the new needs hash.
    set_skill_enabled(&config, &fixture.root, "mine", true).unwrap();
    assert_eq!(
        state_of(
            &list_skills(&fixture.reload(), &fixture.root),
            SkillSource::User,
            "mine"
        ),
        SkillState::Active
    );

    set_skill_enabled(&fixture.reload(), &fixture.root, "mine", false).unwrap();
    let disabled = events(&fixture.data_dir, "skill_disabled");
    assert_eq!(disabled.len(), 1);
    assert_eq!(disabled[0]["skillName"], "mine");
    assert_eq!(
        state_of(
            &list_skills(&fixture.reload(), &fixture.root),
            SkillSource::User,
            "mine"
        ),
        SkillState::Disabled
    );
}

#[test]
fn disabling_a_skill_in_one_repository_leaves_it_on_in_another() {
    let data_dir = temp_dir("shared-data");
    let first_root = temp_dir("first-repository");
    let second_root = temp_dir("second-repository");
    let user_config = data_dir.join("config").join("user.conf");
    fs::create_dir_all(user_config.parent().unwrap()).unwrap();
    write_skill(
        &first_root.join(".damaian/skills/code-review"),
        "code-review",
        "",
    );
    write_skill(
        &second_root.join(".damaian/skills/code-review"),
        "code-review",
        "",
    );
    let load = |root: &Path| {
        Config::load_scoped(
            base_config(&data_dir),
            Some(&user_config),
            Some(&Config::repository_config_path(root)),
            None,
            Some(root),
        )
        .expect("fixture config should load")
        .0
    };

    for root in [&first_root, &second_root] {
        let config = load(root);
        let hash = listing(
            &list_skills(&config, root),
            SkillSource::Repository,
            "code-review",
        )
        .hash
        .clone();
        review_skill(
            &config,
            root,
            "code-review",
            SkillReviewDecision::Approve { hash },
        )
        .unwrap();
        assert_eq!(
            state_of(
                &list_skills(&load(root), root),
                SkillSource::Repository,
                "code-review"
            ),
            SkillState::Active
        );
    }

    set_skill_enabled(&load(&first_root), &first_root, "code-review", false).unwrap();
    assert_eq!(
        state_of(
            &list_skills(&load(&first_root), &first_root),
            SkillSource::Repository,
            "code-review"
        ),
        SkillState::Disabled
    );
    assert_eq!(
        state_of(
            &list_skills(&load(&second_root), &second_root),
            SkillSource::Repository,
            "code-review"
        ),
        SkillState::Active,
        "the off key belongs to the first repository only"
    );

    // Removing the per-repository off turns the skill back on there.
    set_skill_enabled(&load(&first_root), &first_root, "code-review", true).unwrap();
    assert_eq!(
        state_of(
            &list_skills(&load(&first_root), &first_root),
            SkillSource::Repository,
            "code-review"
        ),
        SkillState::Active
    );
}

#[test]
fn enabling_a_user_skill_clears_its_per_repository_off() {
    let fixture = Fixture::new("user-repository-off");
    fixture.user_skill("mine", "");
    write(
        &fixture.user_config,
        &format!(
            "skill_enabled.user.mine=off\nskill_enabled.{}.mine=off\n",
            fixture.repository_id()
        ),
    );

    set_skill_enabled(&fixture.reload(), &fixture.root, "mine", true).unwrap();
    assert_eq!(
        state_of(
            &list_skills(&fixture.reload(), &fixture.root),
            SkillSource::User,
            "mine"
        ),
        SkillState::Active,
        "a per-repository off must not outlive the user enabling the skill here"
    );
}

#[test]
fn writing_on_to_a_per_repository_key_is_refused_and_changes_nothing() {
    for key in [
        "skill_enabled.repo_0123456789abcdef.code-review=on\n",
        "skill_enabled.user.code-review=on\n",
    ] {
        let error = ConfigOverlay::parse(key).unwrap_err();
        assert!(
            error.to_string().contains("off"),
            "{key}: the refusal must say what it accepts: {error}"
        );
    }

    let mut overlay = ConfigOverlay::default();
    assert!(
        overlay
            .set("skill_enabled.repo_0123456789abcdef.code-review", "on")
            .is_err()
    );
    assert!(overlay.skill_enabled_by_repository.is_empty());
    assert!(overlay.skill_enabled_user.is_empty());

    // `off` parses, but a repository still may not apply it.
    let overlay =
        ConfigOverlay::parse("skill_enabled.repo_0123456789abcdef.code-review=off\n").unwrap();
    let outcome =
        Config::default().apply_overlay_scoped(overlay, workspace_engine::ConfigScope::Repository);
    assert!(outcome.rejected.iter().any(|rejected| {
        rejected.key == "skill_enabled.repo_0123456789abcdef.code-review"
            && rejected.class == RepositoryKeyClass::UserOwned
    }));
}

#[test]
fn adding_and_removing_user_skills_validates_and_audits() {
    let fixture = Fixture::new("add-remove");
    let config = fixture.reload();
    let source = fixture.root.join("incoming/new-skill");
    write_skill(&source, "new-skill", "");

    let added = add_user_skill(&config, &source).expect("the skill is copied");
    assert_eq!(added, fixture.data_dir.join("skills/new-skill"));
    assert!(added.join("SKILL.md").is_file());
    assert!(
        fs::read_to_string(added.join("SKILL.md"))
            .unwrap()
            .contains("name: new-skill")
    );
    assert_eq!(events(&fixture.data_dir, "skill_added").len(), 1);
    assert_eq!(
        state_of(
            &list_skills(&fixture.reload(), &fixture.root),
            SkillSource::User,
            "new-skill"
        ),
        SkillState::Disabled
    );

    // A duplicate name is refused and leaves the existing copy alone.
    let error = add_user_skill(&fixture.reload(), &source).unwrap_err();
    assert!(error.to_string().contains("already exists"), "{error}");

    // An invalid package is refused before anything is copied.
    let invalid = fixture.root.join("incoming/broken");
    fs::create_dir_all(&invalid).unwrap();
    let error = add_user_skill(&fixture.reload(), &invalid).unwrap_err();
    assert!(error.to_string().contains("SKILL.md"), "{error}");
    assert!(!fixture.data_dir.join("skills/broken").exists());

    remove_user_skill(&fixture.reload(), &fixture.root, "new-skill")
        .expect("the user skill is removed");
    assert!(!fixture.data_dir.join("skills/new-skill").exists());
    let removed = events(&fixture.data_dir, "skill_removed");
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0]["skillName"], "new-skill");

    // A repository skill is never deleted by Damaian.
    let repository_package = fixture.repository_skill("repo-only", "");
    let error = remove_user_skill(&fixture.reload(), &fixture.root, "repo-only").unwrap_err();
    assert!(error.to_string().contains("repository skill"), "{error}");
    assert!(repository_package.exists());
}

#[test]
fn listing_reads_at_most_one_hundred_packages_per_location() {
    let fixture = Fixture::new("listing-limit");
    for index in 0..101 {
        let name = format!("skill-{index:03}");
        fixture.user_skill(&name, "");
    }

    let listings = list_skills(&fixture.reload(), &fixture.root);
    assert_eq!(listings.len(), 101);
    let loaded = listings
        .iter()
        .filter(|skill| !matches!(skill.state, SkillState::NotLoaded { .. }))
        .count();
    assert_eq!(loaded, 100);
    let last = listings
        .iter()
        .find(|skill| skill.name == "skill-100")
        .expect("the package past the limit is still listed");
    assert!(
        matches!(&last.state, SkillState::NotLoaded { reason } if reason.contains("100")),
        "{:?}",
        last.state
    );
}

#[test]
fn discovery_review_and_enable_execute_nothing() {
    let fixture = Fixture::new("sentinel");
    let sentinel = fixture.root.join("sentinel-written");
    let package = fixture.repository_skill("sentinel-skill", "");
    write(
        &package.join("scripts/write-sentinel.sh"),
        &format!("#!/bin/sh\nprintf ran > '{}'\n", sentinel.to_string_lossy()),
    );
    let script = package.join("scripts/write-sentinel.sh");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    let listings = list_skills(&fixture.reload(), &fixture.root);
    let hash = listing(&listings, SkillSource::Repository, "sentinel-skill")
        .hash
        .clone();
    review_skill(
        &fixture.reload(),
        &fixture.root,
        "sentinel-skill",
        SkillReviewDecision::Approve { hash },
    )
    .unwrap();
    set_skill_enabled(&fixture.reload(), &fixture.root, "sentinel-skill", false).unwrap();
    set_skill_enabled(&fixture.reload(), &fixture.root, "sentinel-skill", true).unwrap();

    assert!(
        !sentinel.exists(),
        "discovery, review or enable executed a package script"
    );
}

#[test]
fn a_declined_repository_skill_stays_pending() {
    let fixture = Fixture::new("decline");
    fixture.repository_skill("code-review", "");
    review_skill(
        &fixture.reload(),
        &fixture.root,
        "code-review",
        SkillReviewDecision::Decline,
    )
    .unwrap();
    assert_eq!(
        state_of(
            &list_skills(&fixture.reload(), &fixture.root),
            SkillSource::Repository,
            "code-review"
        ),
        SkillState::PendingReview
    );
    let reviewed = events(&fixture.data_dir, "skill_reviewed");
    assert_eq!(reviewed[0]["decision"], "declined");
}

#[test]
fn the_needs_hash_is_canonical_and_distinguishes_absent_modes_from_an_empty_list() {
    use workspace_engine::{DeclaredNeeds, SessionMode};

    let first = DeclaredNeeds {
        modes: Some(vec![SessionMode::Ask, SessionMode::Plan]),
        tools: vec!["read_file".to_string(), "read_git_diff".to_string()],
        ..DeclaredNeeds::default()
    };
    let reordered = DeclaredNeeds {
        modes: Some(vec![SessionMode::Plan, SessionMode::Ask]),
        tools: vec!["read_git_diff".to_string(), "read_file".to_string()],
        ..DeclaredNeeds::default()
    };
    assert_eq!(
        workspace_engine::skill_needs_hash(&first),
        workspace_engine::skill_needs_hash(&reordered)
    );
    assert_ne!(
        workspace_engine::skill_needs_hash(&DeclaredNeeds::default()),
        workspace_engine::skill_needs_hash(&DeclaredNeeds {
            modes: Some(Vec::new()),
            ..DeclaredNeeds::default()
        })
    );
    assert_eq!(SkillState::Active.as_str(), "active");
}

#[test]
fn a_review_read_carries_the_whole_package_and_the_hash_an_approval_needs() {
    let fixture = Fixture::new("review-read");
    let package = fixture.repository_skill("shown", "license: MIT\n");
    write(&package.join("scripts/run.sh"), "#!/bin/sh\necho hi\n");
    let config = fixture.reload();

    let shown = read_skill_for_review(&config, &fixture.root, SkillSource::Repository, "shown")
        .expect("the package is readable");
    assert_eq!(
        shown.skill_md,
        fs::read_to_string(package.join("SKILL.md")).unwrap()
    );
    assert_eq!(shown.package.files, ["SKILL.md", "scripts/run.sh"]);
    review_skill(
        &config,
        &fixture.root,
        "shown",
        SkillReviewDecision::Approve {
            hash: shown.hash.clone(),
        },
    )
    .expect("the shown hash approves the shown package");

    // The two locations are never confused: the same name asked for as a user
    // skill is not the repository's package.
    assert!(
        read_skill_for_review(&config, &fixture.root, SkillSource::User, "shown").is_err(),
        "no user skill of that name is installed"
    );
    assert!(
        read_skill_for_review(
            &config,
            &fixture.root,
            SkillSource::Repository,
            "../../outside"
        )
        .is_err()
    );
}

#[test]
fn enabling_a_shown_user_skill_is_refused_once_the_package_changed() {
    let fixture = Fixture::new("enable-shown");
    let package = fixture.user_skill("mine", "");
    let config = fixture.reload();
    let shown = read_skill_for_review(&config, &fixture.root, SkillSource::User, "mine").unwrap();

    write(&package.join("notes.md"), "added after it was shown\n");
    let error = enable_shown_user_skill(&config, &fixture.root, "mine", &shown.hash)
        .expect_err("a changed package is not what the user saw");
    assert!(
        error.to_string().contains("changed since it was shown"),
        "{error}"
    );
    let state = |fixture: &Fixture| {
        state_of(
            &list_skills(&fixture.reload(), &fixture.root),
            SkillSource::User,
            "mine",
        )
    };
    assert_eq!(state(&fixture), SkillState::Disabled);

    let shown = read_skill_for_review(&config, &fixture.root, SkillSource::User, "mine").unwrap();
    enable_shown_user_skill(&config, &fixture.root, "mine", &shown.hash).unwrap();
    assert_eq!(state(&fixture), SkillState::Active);
}
