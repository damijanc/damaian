//! The skill routes (spec 118 Task 6): list, show, review, toggle, add, remove.
//!
//! None of them runs a package file, and none can widen what a skill may do:
//! they call the engine functions the CLI calls. A package's own words leave
//! here through [`visible_text`], so the interface never has to know which
//! characters hide or reorder text.

use super::*;
use workspace_engine::{
    AuditLog, MemoryNeed, NetworkNeed, SecretScanner, SelectedBy, SessionMode, SkillListing,
    SkillManifest, SkillReviewDecision, SkillSource, SkillState, add_user_skill,
    audit_skill_refused, enable_shown_user_skill, list_skills, read_skill_for_review,
    remove_user_skill, review_skill, select_skill, set_skill_enabled, visible_line, visible_text,
};

fn state_name(state: &SkillState) -> &'static str {
    match state {
        SkillState::Active => "active",
        SkillState::PendingReview => "pending_review",
        SkillState::ChangedSinceReview => "changed_since_review",
        SkillState::Disabled => "disabled",
        SkillState::Shadowed => "shadowed",
        SkillState::Invalid { .. } => "invalid",
        SkillState::NotLoaded { .. } => "not_loaded",
    }
}

fn visible_lines(items: &[String]) -> Vec<String> {
    items.iter().map(|item| visible_line(item)).collect()
}

fn mode_names(modes: Option<&Vec<SessionMode>>) -> Option<Vec<&'static str>> {
    modes.map(|modes| modes.iter().map(|mode| mode.as_str()).collect())
}

fn listing_json(skill: &SkillListing) -> serde_json::Value {
    let reason = match &skill.state {
        SkillState::Invalid { reason } | SkillState::NotLoaded { reason } => {
            Some(visible_line(reason))
        }
        _ => None,
    };
    serde_json::json!({
        "name": visible_line(&skill.name),
        "source": skill.source.as_str(),
        "state": state_name(&skill.state),
        "reason": reason,
        "description": visible_line(&skill.description),
        "version": skill.version.as_deref().map(visible_line),
        // `null` is "any mode": the package declared none.
        "modes": mode_names(skill.declared.modes.as_ref()),
    })
}

/// Every installed skill as Settings and the composer list it. `added` names a
/// skill the request just installed.
fn skills_json(repo: &str, added: Option<&str>) -> Result<String, String> {
    if repo.trim().is_empty() {
        return Ok("{\"repositoryPath\":\"\",\"skillsEnabled\":true,\"skills\":[]}".to_string());
    }
    // Read here, after any write, so the answer carries what was just decided.
    let config = config_for_repo(repo)?;
    let skills: Vec<_> = list_skills(&config, repo)
        .iter()
        .map(listing_json)
        .collect();
    let mut body = serde_json::json!({
        "repositoryPath": repo,
        "skillsEnabled": config.skills_enabled,
        "skills": skills,
    });
    if let Some(name) = added {
        body["name"] = name.into();
    }
    Ok(body.to_string())
}

/// Everything requirement 5 asks the user to see before a decision, and the
/// hash that decision must send back.
fn review_json(repo: &str, source: &str, name: &str) -> Result<String, String> {
    let source = match source {
        "user" => SkillSource::User,
        "repository" => SkillSource::Repository,
        other => {
            return Err(format!(
                "A skill's source is user or repository, not {other}"
            ));
        }
    };
    let config = config_for_repo(repo)?;
    let shown = read_skill_for_review(&config, repo, source, name)
        .map_err(|error| visible_line(&error.to_string()))?;
    let manifest = &shown.package.manifest;
    let declared = &manifest.declared;
    let hosts = match &declared.network {
        NetworkNeed::None => Vec::new(),
        NetworkNeed::Hosts(hosts) => visible_lines(hosts),
    };
    // `null` is no memory; an empty list reads memory without naming a scope.
    let memory = match &declared.memory {
        MemoryNeed::None => None,
        MemoryNeed::Read(scopes) => Some(visible_lines(scopes)),
    };
    let ignored: Vec<_> = manifest
        .ignored_keys
        .iter()
        .map(|key| {
            serde_json::json!({
                "key": visible_line(key),
                "note": SkillManifest::ignored_key_note(key),
            })
        })
        .collect();
    Ok(serde_json::json!({
        "review": {
            "name": manifest.name,
            "source": source.as_str(),
            "version": manifest.version.as_deref().map(visible_line),
            "description": visible_line(&manifest.description),
            "location": visible_line(&shown.package.root.to_string_lossy()),
            "hash": shown.hash,
            "needs": {
                "modes": mode_names(declared.modes.as_ref()),
                "tools": visible_lines(&declared.tools),
                "commands": visible_lines(&declared.commands),
                "network": hosts,
                "memory": memory,
            },
            "ignoredKeys": ignored,
            "files": visible_lines(&shown.package.files),
            "skillMd": visible_text(&shown.skill_md),
        }
    })
    .to_string())
}

pub(crate) fn handle_skills(stream: &mut dyn Write, request: &Request) -> Result<(), String> {
    let repo = request.param("repo").unwrap_or_default();
    let body = match request.param("name") {
        Some(name) => review_json(&repo, &required_param(request, "source")?, &name)?,
        None => skills_json(&repo, None)?,
    };
    write_response(stream, request, 200, "application/json", &body)
}

pub(crate) fn handle_skill_review(stream: &mut dyn Write, request: &Request) -> Result<(), String> {
    let form = parse_form(&request.body);
    let repo = required_form(&form, "repo")?;
    let name = required_form(&form, "name")?;
    let decision = match required_form(&form, "decision")?.as_str() {
        "approve" => SkillReviewDecision::Approve {
            hash: required_form(&form, "hash")?,
        },
        "decline" => SkillReviewDecision::Decline,
        other => {
            return Err(format!(
                "A skill review decision is approve or decline, not {other}"
            ));
        }
    };
    review_skill(&config_for_repo(&repo)?, &repo, &name, decision)
        .map_err(|error| error.to_string())?;
    write_response(
        stream,
        request,
        200,
        "application/json",
        &skills_json(&repo, None)?,
    )
}

pub(crate) fn handle_skill_enabled(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let repo = required_form(&form, "repo")?;
    let name = required_form(&form, "name")?;
    let enabled = match required_form(&form, "enabled")?.as_str() {
        "true" | "1" => true,
        "false" | "0" => false,
        other => return Err(format!("A skill toggle is true or false, not {other}")),
    };
    let config = config_for_repo(&repo)?;
    // A user skill has no separate review: turning it on is the approval, so
    // it carries the hash of what was shown. A repository skill's approval is
    // stored on its own, and this only lifts the per-repository `off`.
    let is_user_skill = list_skills(&config, &repo)
        .iter()
        .any(|skill| skill.source == SkillSource::User && skill.name == name);
    if enabled && is_user_skill {
        let hash = required_form(&form, "hash")?;
        enable_shown_user_skill(&config, &repo, &name, &hash)
    } else {
        set_skill_enabled(&config, &repo, &name, enabled)
    }
    .map_err(|error| error.to_string())?;
    write_response(
        stream,
        request,
        200,
        "application/json",
        &skills_json(&repo, None)?,
    )
}

pub(crate) fn handle_skill_add(stream: &mut dyn Write, request: &Request) -> Result<(), String> {
    let form = parse_form(&request.body);
    let repo = required_form(&form, "repo")?;
    let folder = required_form(&form, "folder")?;
    if !Path::new(&folder).is_absolute() {
        return Err("A skill is added from an absolute folder path".to_string());
    }
    let installed = add_user_skill(&config_for_repo(&repo)?, &folder)
        .map_err(|error| visible_line(&error.to_string()))?;
    let name = installed
        .file_name()
        .map(|name| name.to_string_lossy().to_string());
    write_response(
        stream,
        request,
        200,
        "application/json",
        &skills_json(&repo, name.as_deref())?,
    )
}

pub(crate) fn handle_skill_remove(stream: &mut dyn Write, request: &Request) -> Result<(), String> {
    let form = parse_form(&request.body);
    let repo = required_form(&form, "repo")?;
    let name = required_form(&form, "name")?;
    remove_user_skill(&config_for_repo(&repo)?, &repo, &name).map_err(|error| error.to_string())?;
    write_response(
        stream,
        request,
        200,
        "application/json",
        &skills_json(&repo, None)?,
    )
}

/// The skill a chat request names, if it names one.
pub(crate) fn requested_skill(form: &HashMap<String, String>) -> Option<String> {
    form.get("skill")
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

/// Stops a chat request whose skill cannot be used, before a session, a turn
/// or a stream exists: the user asked for the skill, so the message is not
/// sent without it. The engine selects again inside the turn, so a package
/// that changes in between is still refused there.
///
/// Answered as a plain error rather than through the turn's stream, whose
/// failures are reworded when they read like a provider's (a skill may well be
/// called `timeout-repair`).
pub(crate) fn refuse_unusable_skill(form: &HashMap<String, String>) -> Result<(), String> {
    let Some(name) = requested_skill(form) else {
        return Ok(());
    };
    let repo = required_form(form, "repo")?;
    let config = config_for_repo(&repo)?;
    let mode = form
        .get("session_id")
        .filter(|session| !session.is_empty())
        .map_or(Ok(SessionMode::Code), |session| {
            default_engine().map(|engine| engine.session_store.session_mode(session))
        })?;
    let Err(refusal) = select_skill(&config, &repo, mode, &name, SelectedBy::User) else {
        return Ok(());
    };
    let log = AuditLog::with_retention(
        &config.data_dir,
        config.audit_enabled,
        config.audit_retention_days,
        SecretScanner::new(config.secret_patterns.clone()),
    );
    audit_skill_refused(&log, &refusal, "").map_err(|error| error.to_string())?;
    Err(visible_line(&refusal.status_line()))
}
