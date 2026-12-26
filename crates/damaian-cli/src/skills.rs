//! The skill commands (spec 118 Task 5).
//!
//! Everything a skill says is text somebody else may have written, and the
//! user reads it here to decide whether to trust it. So it is printed with
//! control and invisible characters spelled out ([`visible_text`]), and the
//! file itself behind a margin it cannot write past.

use std::io::Write;
use std::path::Path;

use workspace_engine::{
    AuditLog, ClientError, Config, DeclaredNeeds, MemoryNeed, NetworkNeed, Result, SelectedBy,
    SelectedSkill, SessionMode, SkillListing, SkillManifest, SkillPackageReview,
    SkillReviewDecision, SkillSource, SkillState, add_popular_skill, add_user_skill,
    audit_skill_refused, list_popular_skills, list_skills, read_package_for_review,
    read_popular_skill, remove_user_skill, review_skill, select_skill, set_skill_enabled,
    short_hash, visible_line, visible_text,
};

fn config_for(repo: &str) -> Result<Config> {
    Config::load_for_repository(Some(Path::new(repo)))
}

/// `skills <repo>`: every package in both locations, usable or not, then those
/// that ship with Damaian and are not among the user's own.
pub fn listing(repo: &str) -> Result<String> {
    let config = config_for(repo)?;
    let mut output = String::new();
    if !config.skills_enabled {
        output.push_str("skills are turned off (skills_enabled=false)\n");
    }
    let popular = list_popular_skills(&config);
    let listings = list_skills(&config, repo);
    if listings.is_empty() {
        output.push_str("no skills found\n");
    }
    for skill in listings {
        output.push_str(&format!(
            "{}  {}\n",
            heading(&skill.name, skill.source, skill.version.as_deref()),
            skill.state.as_str()
        ));
        if !skill.description.is_empty() {
            output.push_str(&format!("  {}\n", visible_line(&skill.description)));
        }
        if let SkillState::Invalid { reason } | SkillState::NotLoaded { reason } = &skill.state {
            output.push_str(&format!("  reason: {}\n", visible_line(reason)));
        }
        if skill.source == SkillSource::User
            && popular
                .iter()
                .any(|entry| entry.newer_version && entry.origin.name == skill.name)
        {
            output.push_str("  a newer version is available; see Settings > Skills in the app\n");
        }
    }
    let offered: Vec<_> = popular.iter().filter(|skill| !skill.in_use).collect();
    if !offered.is_empty() {
        output.push_str("\npopular skills (not used until skill-add --popular <name>):\n");
    }
    for skill in offered {
        let origin = &skill.origin;
        output.push_str(&format!(
            "{}  {}  {}{}\n  {}\n",
            origin.name,
            origin.source,
            origin.license,
            if origin.adapted {
                "  adapted by Damaian"
            } else {
                ""
            },
            origin.summary
        ));
    }
    Ok(output)
}

/// `skill-review <repo> <name> approve|decline`. An approval shows the whole
/// package and then asks, and it records the hash of what was shown: the
/// engine refuses it if the package changed in between.
pub fn review(repo: &str, name: &str, decision: &str) -> Result<String> {
    let config = config_for(repo)?;
    let decision = match decision {
        "decline" => SkillReviewDecision::Decline,
        "approve" => {
            let hash = show_repository_skill(&config, repo, name)?;
            if !confirm(&format!("Approve `{name}`?"))? {
                return Err(ClientError::InvalidInput(format!(
                    "Skill `{name}` was not approved"
                )));
            }
            SkillReviewDecision::Approve { hash }
        }
        _ => {
            return Err(ClientError::InvalidInput(
                "skill-review takes approve or decline".to_string(),
            ));
        }
    };
    let label = decision.as_str();
    let path = review_skill(&config, repo, name, decision)?;
    Ok(format!("{name} {label}\nwrote {}\n", path.display()))
}

/// Prints the repository's package and returns the hash it had.
fn show_repository_skill(config: &Config, repo: &str, name: &str) -> Result<String> {
    let listings = list_skills(config, repo);
    let find = |source| {
        listings
            .iter()
            .find(|skill| skill.source == source && skill.name == name)
    };
    let Some(skill) = find(SkillSource::Repository) else {
        return Err(ClientError::InvalidInput(
            if find(SkillSource::User).is_some() {
                format!(
                    "Skill `{name}` is your own, so it needs no review; turn it on with \
                     skill-enable"
                )
            } else {
                format!("Skill `{name}` is not defined by this repository")
            },
        ));
    };
    refuse_unreadable(skill)?;
    let folder = Path::new(repo).join(".damaian").join("skills").join(name);
    let (text, hash) = package_text(&folder, SkillSource::Repository)?;
    print!("{text}");
    Ok(hash)
}

/// `skill-enable` and `skill-disable`. Turning on one of the user's own skills
/// shows it first; a repository skill was shown by its review.
pub fn set_enabled(repo: &str, name: &str, enabled: bool) -> Result<String> {
    let config = config_for(repo)?;
    let is_user_skill = |skill: &&SkillListing| skill.source == SkillSource::User;
    let mut output = String::new();
    if enabled
        && let Some(skill) = list_skills(&config, repo)
            .iter()
            .filter(is_user_skill)
            .find(|skill| skill.name == name)
    {
        refuse_unreadable(skill)?;
        let folder = config.data_dir.join("skills").join(name);
        output.push_str(&package_text(&folder, SkillSource::User)?.0);
    }
    let path = set_skill_enabled(&config, repo, name, enabled)?;

    // Reloaded, because switching a repository skill on does not approve it.
    let listings = list_skills(&config_for(repo)?, repo);
    let state = listings
        .iter()
        .find(|skill| skill.name == name)
        .map(|skill| skill.state.clone());
    if let Some(state) = state {
        output.push_str(&format!("{name} is now {}\n", state.as_str()));
        if enabled
            && matches!(
                state,
                SkillState::PendingReview | SkillState::ChangedSinceReview
            )
        {
            output.push_str("  it can be used after skill-review approves it\n");
        }
    }
    output.push_str(&format!("wrote {}\n", path.display()));
    Ok(output)
}

/// `skill-add <folder>`: copies a folder into the user's own skills.
pub fn add(folder: &str) -> Result<String> {
    let config = Config::load_for_repository(None)?;
    Ok(added(&add_user_skill(&config, folder)?))
}

/// `skill-add --popular <name>`: the user's own copy of a skill that ships with
/// Damaian. `skill-enable` shows it, as it does any other.
pub fn add_popular(name: &str) -> Result<String> {
    let config = Config::load_for_repository(None)?;
    let hash = read_popular_skill(name)?.hash;
    Ok(added(&add_popular_skill(&config, name, &hash)?))
}

fn added(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    format!(
        "{name} added\nwrote {}\nit is disabled until skill-enable turns it on\n",
        path.display()
    )
}

/// `skill-remove <name>`. The current folder stands in for the repository; it
/// only decides whether the refusal can say the skill belongs to one.
pub fn remove(name: &str) -> Result<String> {
    let config = Config::load_for_repository(None)?;
    let path = remove_user_skill(&config, std::env::current_dir()?, name)?;
    Ok(format!("{name} removed\ndeleted {}\n", path.display()))
}

/// Takes `--skill <name>` off an `ask` command line. It counts only before the
/// prompt, on either side of `<repo>`, because a prompt may mention the flag.
pub fn take_ask_skill(args: &mut Vec<String>) -> Result<Option<String>> {
    let Some(index) = [1, 2]
        .into_iter()
        .find(|index| args.get(*index).is_some_and(|arg| arg == "--skill"))
    else {
        return Ok(None);
    };
    if index + 1 >= args.len() {
        return Err(ClientError::InvalidInput(
            "--skill needs a skill name".to_string(),
        ));
    }
    let name = args.remove(index + 1);
    args.remove(index);
    Ok(Some(name))
}

/// Checks the skill named for `ask` before anything is sent, and says on
/// stderr which package is used and which of its needs are refused.
///
/// The engine would record a refusal and answer without the skill. Here the
/// user named it on the command line and has no card to see that on, so the
/// command stops instead of paying for an answer they did not ask for.
pub fn check_for_ask(config: &Config, audit_log: &AuditLog, repo: &str, name: &str) -> Result<()> {
    // The mode every new session starts in.
    let selected: SelectedSkill =
        match select_skill(config, repo, SessionMode::Code, name, SelectedBy::User) {
            Ok(selected) => selected,
            Err(refusal) => {
                // No task exists yet for the refusal to belong to.
                audit_skill_refused(audit_log, &refusal, "")?;
                return Err(ClientError::InvalidInput(visible_line(
                    &refusal.to_string(),
                )));
            }
        };
    eprintln!("skill={}@{}", selected.name, short_hash(&selected.hash));
    for notice in &selected.need_notices {
        eprintln!("{}", visible_line(&notice.message));
    }
    Ok(())
}

fn refuse_unreadable(skill: &SkillListing) -> Result<()> {
    match &skill.state {
        SkillState::Invalid { reason } | SkillState::NotLoaded { reason } => {
            Err(ClientError::InvalidInput(format!(
                "Skill `{}` cannot be used: {}",
                skill.name,
                visible_line(reason)
            )))
        }
        _ => Ok(()),
    }
}

/// Everything requirement 5 asks the user to see, and the package's hash. The
/// hash is taken before the text is read, so a file changed while this runs
/// makes the approval stale instead of approving unseen text.
fn package_text(folder: &Path, source: SkillSource) -> Result<(String, String)> {
    let invalid = |error: workspace_engine::InvalidSkill| {
        ClientError::InvalidInput(visible_line(&error.reason))
    };
    let SkillPackageReview {
        package,
        skill_md,
        hash,
    } = read_package_for_review(folder).map_err(invalid)?;
    let manifest = &package.manifest;

    let mut output = format!(
        "{}\nlocation: {}\nhash: {hash}\n",
        heading(&manifest.name, source, manifest.version.as_deref()),
        package.root.display()
    );
    output.push_str(&needs_text(&manifest.declared));
    if !manifest.ignored_keys.is_empty() {
        output.push_str("ignored keys:\n");
        for key in &manifest.ignored_keys {
            let note = SkillManifest::ignored_key_note(key)
                .map(|note| format!(" ({note})"))
                .unwrap_or_default();
            output.push_str(&format!("  {}{note}\n", visible_line(key)));
        }
    }
    output.push_str("files:\n");
    for file in &package.files {
        output.push_str(&format!("  {}\n", visible_line(file)));
    }
    output.push_str("SKILL.md:\n");
    for line in visible_text(&skill_md).lines() {
        output.push_str(&format!("  | {line}\n"));
    }
    Ok((output, hash))
}

fn needs_text(declared: &DeclaredNeeds) -> String {
    let list = |items: &[String]| {
        if items.is_empty() {
            "none".to_string()
        } else {
            visible_line(&items.join(", "))
        }
    };
    let modes = match &declared.modes {
        None => "all".to_string(),
        Some(modes) => list(
            &modes
                .iter()
                .map(|mode| mode.as_str().to_string())
                .collect::<Vec<_>>(),
        ),
    };
    let network = match &declared.network {
        NetworkNeed::None => "none".to_string(),
        NetworkNeed::Hosts(hosts) => list(hosts),
    };
    let memory = match &declared.memory {
        MemoryNeed::None => "none".to_string(),
        MemoryNeed::Read(scopes) => format!("read {}", list(scopes)),
    };
    format!(
        "declared needs (checked when it is used, never granted):\n  modes: {modes}\n  tools: {}\n  \
         commands: {}\n  network: {network}\n  memory: {memory}\n",
        list(&declared.tools),
        list(&declared.commands),
    )
}

fn heading(name: &str, source: SkillSource, version: Option<&str>) -> String {
    format!(
        "{}  {}  {}",
        visible_line(name),
        source.as_str(),
        version.map_or_else(|| "-".to_string(), visible_line)
    )
}

/// Asks on stderr. Only a typed yes approves; an empty or closed stdin does
/// not.
fn confirm(question: &str) -> Result<bool> {
    std::io::stdout().flush()?;
    eprint!("{question} [y/N] ");
    std::io::stderr().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(matches!(
        line.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}
