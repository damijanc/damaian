//! The request that reworks a patch whose files changed after its preview
//! (spec 115 requirement 7), or one the user rejected and wants changed
//! (spec 120 requirement 18).
//!
//! Built here, like a findings repair (`finding::RepairRequest`), so the shell
//! only routes it: the window sends the rendered prompt as one turn in the
//! patch's own session, and the turn's new patch needs its own Apply.

use crate::edit::patch_diff_text;
use crate::patch_engine::{ChangedBy, ProposedPatch, StaleFile};

/// What `EditOrchestrator::patch_rework` and
/// `EditOrchestrator::rejected_patch_rework` answer.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchRework {
    pub patch_id: String,
    /// The conversation the rework turn runs in: the chat session the patch
    /// was proposed from.
    pub session_id: String,
    /// The model-facing request, or `None` when the session's mode or the
    /// permission profile does not allow proposing a patch.
    pub prompt: Option<String>,
    /// Why there is no prompt, as the refusal states it.
    pub reason: Option<String>,
    /// What Damaian says in the conversation as the rework starts, shown in
    /// place of the prompt (requirement 7: not text the user typed).
    pub notice: String,
    /// The files that changed, with what changed and who changed it. Empty for
    /// a rejected patch.
    pub stale_files: Vec<StaleFile>,
}

/// "`main.js` changed after this patch was made. Reworking it against the
/// current file."
pub fn rework_notice(files: &[StaleFile]) -> String {
    let names = files
        .iter()
        .map(|file| format!("`{}`", file_name(&file.path)))
        .collect::<Vec<_>>();
    let (subject, object) = match names.as_slice() {
        [] => ("Its files".to_string(), "the current files"),
        [one] => (one.clone(), "the current file"),
        [rest @ .., last] => (
            format!("{} and {last}", rest.join(", ")),
            "the current files",
        ),
    };
    format!("{subject} changed after this patch was made. Reworking it against {object}.")
}

/// The request the rework turn carries: the stale patch's summary and diff
/// (its intent), and for each stale file the change since and who made it.
pub fn render_rework_prompt(patch: &ProposedPatch, files: &[StaleFile]) -> String {
    let mut lines = vec![
        format!(
            "The patch \"{}\" (patch {}) was not applied: files it edits changed after it was \
             proposed, and Damaian never writes over a change made after a preview.",
            patch.summary, patch.id
        ),
        "Read each changed file as it is now, then propose a new patch against the current \
         files that keeps this patch's intent and keeps the other change. Do not undo the \
         other change. The new patch needs its own approval."
            .to_string(),
        String::new(),
        "Changed since the patch was made:".to_string(),
    ];
    if files.is_empty() {
        lines.push(
            "- (the files are no longer recorded; read the patch's files as they are now)"
                .to_string(),
        );
    }
    for file in files {
        lines.push(format!(
            "- {}, changed {}",
            file.path,
            changed_by_text(&file.changed_by)
        ));
        match &file.change_diff {
            Some(diff) => {
                lines.push("  The change since the patch was made:".to_string());
                lines.push("```diff".to_string());
                lines.push(diff.trim_end().to_string());
                lines.push("```".to_string());
            }
            None => lines.push(
                "  The change could not be rebuilt; read the file to see what it holds now."
                    .to_string(),
            ),
        }
    }
    lines.push(String::new());
    lines.push(
        "The patch that was not applied (its intent; it no longer fits the files):".to_string(),
    );
    lines.push("```diff".to_string());
    lines.push(patch_diff_text(patch).trim_end().to_string());
    lines.push("```".to_string());
    lines.join("\n")
}

/// "You rejected 2 files and asked for: use a fixed delay"
pub fn rejection_notice(patch: &ProposedPatch, changes: &str) -> String {
    let files = match patch.files.len() {
        1 => "1 file".to_string(),
        count => format!("{count} files"),
    };
    format!("You rejected {files} and asked for: {changes}")
}

/// The request after a rejection: what was rejected, with its diffs, and what
/// the user wants instead. The user's text is last, so nothing follows it that
/// could be read as part of it.
pub fn render_rejection_prompt(patch: &ProposedPatch, changes: &str) -> String {
    let mut lines = vec![
        format!(
            "The user rejected the patch \"{}\" (patch {}). Nothing of it was applied.",
            patch.summary, patch.id
        ),
        "Read the files as they are now, then propose a new patch that makes the changes the \
         user asks for at the end and otherwise keeps this patch's intent. The new patch needs \
         its own approval."
            .to_string(),
        String::new(),
        "Rejected files:".to_string(),
    ];
    lines.extend(patch.files.iter().map(|file| format!("- {}", file.path)));
    lines.extend([
        String::new(),
        "The rejected patch:".to_string(),
        "```diff".to_string(),
        patch_diff_text(patch).trim_end().to_string(),
        "```".to_string(),
        String::new(),
        "What the user wants instead:".to_string(),
        changes.to_string(),
    ]);
    lines.join("\n")
}

fn changed_by_text(changed_by: &ChangedBy) -> String {
    match changed_by {
        ChangedBy::Patch {
            patch_id,
            session_title,
            ..
        } if !session_title.is_empty() => {
            format!("by Damaian patch {patch_id}, applied in the session \"{session_title}\"")
        }
        ChangedBy::Patch { patch_id, .. } => format!("by Damaian patch {patch_id}"),
        ChangedBy::Outside => "outside Damaian (an editor, a command or git)".to_string(),
        ChangedBy::Unknown => "by an unknown source (the audit log is off)".to_string(),
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patch_engine::ProposedFilePatch;

    fn stale(path: &str, diff: Option<&str>, changed_by: ChangedBy) -> StaleFile {
        StaleFile {
            path: path.to_string(),
            change_diff: diff.map(str::to_string),
            changed_by,
        }
    }

    fn patch() -> ProposedPatch {
        ProposedPatch {
            id: "patch-2".to_string(),
            task_id: Some("task-2".to_string()),
            session_id: "session-2".to_string(),
            origin_session_id: String::new(),
            summary: "Add a pause key".to_string(),
            status: crate::edit::PATCH_SUPERSEDED.to_string(),
            created_at_ms: 1,
            files: vec![ProposedFilePatch {
                path: "static/js/main.js".to_string(),
                status: "modified".to_string(),
                base_hash: Some("base".to_string()),
                new_content: "pause\n".to_string(),
                new_hash: "new".to_string(),
                diff: "@@ -1 +1 @@\n-run\n+pause\n".to_string(),
                hunks: Vec::new(),
            }],
            repair_scope: None,
        }
    }

    #[test]
    fn the_notice_names_each_changed_file_by_its_name() {
        let one = [stale("static/js/main.js", None, ChangedBy::Outside)];
        assert_eq!(
            rework_notice(&one),
            "`main.js` changed after this patch was made. Reworking it against the current file."
        );
        let three = [
            stale("a.js", None, ChangedBy::Outside),
            stale("b/b.js", None, ChangedBy::Outside),
            stale("c.js", None, ChangedBy::Outside),
        ];
        assert_eq!(
            rework_notice(&three),
            "`a.js`, `b.js` and `c.js` changed after this patch was made. Reworking it against \
             the current files."
        );
    }

    #[test]
    fn the_prompt_carries_the_intent_and_each_change_with_who_made_it() {
        let files = [
            stale(
                "static/js/main.js",
                Some("@@ -1 +1 @@\n-run\n+walk\n"),
                ChangedBy::Patch {
                    patch_id: "patch-1".to_string(),
                    session_id: "session-1".to_string(),
                    session_title: "Review the snake game".to_string(),
                    at_ms: 5,
                },
            ),
            stale("static/js/game.js", None, ChangedBy::Outside),
        ];
        let prompt = render_rework_prompt(&patch(), &files);
        assert!(
            prompt.contains("\"Add a pause key\" (patch patch-2)"),
            "{prompt}"
        );
        assert!(prompt.contains("keeps this patch's intent and keeps the other change"));
        assert!(prompt.contains(
            "- static/js/main.js, changed by Damaian patch patch-1, applied in the session \
             \"Review the snake game\""
        ));
        assert!(prompt.contains("-run\n+walk"), "the change since: {prompt}");
        assert!(prompt.contains("static/js/game.js, changed outside Damaian"));
        assert!(prompt.contains("The change could not be rebuilt"));
        assert!(
            prompt.contains("-run\n+pause"),
            "the stale patch's diff: {prompt}"
        );
        assert!(prompt.contains("needs its own approval"));
    }

    #[test]
    fn a_rejection_names_the_files_and_ends_with_what_the_user_wants() {
        let patch = patch();
        assert_eq!(
            rejection_notice(&patch, "a fixed delay"),
            "You rejected 1 file and asked for: a fixed delay"
        );
        let prompt = render_rejection_prompt(&patch, "a fixed delay");
        for part in [
            "\"Add a pause key\" (patch patch-2)",
            "- static/js/main.js",
            "-run\n+pause",
            "needs its own approval",
        ] {
            assert!(prompt.contains(part), "{part} in {prompt}");
        }
        assert!(
            prompt.ends_with("What the user wants instead:\na fixed delay"),
            "{prompt}"
        );
    }
}
