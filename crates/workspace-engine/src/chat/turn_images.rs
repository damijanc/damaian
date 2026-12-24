//! The images attached to a turn (spec 54): whether they may be sent, and what
//! is recorded about them. Sending them is the adapter's job.

use super::*;
use crate::context_manager::ManifestImage;
use crate::images::{ImageProvenance, ImageStore, MAX_IMAGES_PER_MESSAGE};
use crate::provider_capabilities::ImageInputPermission;

impl ChatOrchestrator {
    /// Refuses a turn whose images could not be sent, before it creates
    /// anything: no session, no task and no conversation compaction call.
    pub(super) fn check_turn_images(&self, images: &[ImageRef]) -> Result<()> {
        if images.len() > MAX_IMAGES_PER_MESSAGE {
            return Err(ClientError::InvalidInput(format!(
                "A message can carry at most {MAX_IMAGES_PER_MESSAGE} images; this one has {}.",
                images.len()
            )));
        }
        // References are recorded, so one that is not a stored image's name (a
        // URL, a path) is refused before it reaches a log.
        let store = ImageStore::new(&self.config.data_dir);
        for image in images {
            store.path_for(image)?;
        }
        match self.image_refusal(images.is_empty()) {
            Some(reason) => Err(ClientError::InvalidInput(reason)),
            None => Ok(()),
        }
    }

    /// Fails a turn whose messages carry images the active model does not
    /// accept (spec 54 D8).
    ///
    /// [`Self::check_turn_images`] ran when the turn started, but a paused turn
    /// can resume on another model: after a context review, any other pause, or
    /// an approved provider fallback. Removing the image instead would let the
    /// model answer about a picture it never received.
    pub(super) fn fail_turn_unless_images_allowed(
        &self,
        session: &Session,
        task: &Task,
        messages: &[ModelMessage],
        step_evidence: &[Evidence],
        plan_reminder_sent: bool,
        sink: &mut TurnSink<'_>,
    ) -> Result<()> {
        let no_images = messages.iter().all(|message| message.images.is_empty());
        let Some(reason) = self.image_refusal(no_images) else {
            return Ok(());
        };
        let mut plan = self
            .session_store
            .read_task_plan(&session.id, &task.id)
            .unwrap_or_default();
        // Best-effort, as for a provider failure: an unwritable plan must not
        // hide why the turn ended.
        let _ = self.settle_plan_at_turn_end(
            session,
            task,
            &mut plan,
            &mut step_evidence.to_vec(),
            plan_reminder_sent,
            "failed",
        );
        self.session_store
            .append_message(&session.id, Some(&task.id), "assistant", &reason)?;
        self.session_store.update_task_status_with_kind(
            task,
            TaskStatus::Failed,
            Some(&reason),
            Some("image_input_refused"),
        )?;
        if let Some(current) = plan.as_ref() {
            sink.plan_finished(current);
        }
        Err(ClientError::InvalidInput(reason))
    }

    fn image_refusal(&self, no_images: bool) -> Option<String> {
        if no_images {
            return None;
        }
        match self
            .config
            .image_input(&self.config.model_provider, &self.config.model_name)
        {
            ImageInputPermission::Allowed { .. } => None,
            ImageInputPermission::Refused { reason } => Some(reason),
        }
    }

    /// The manifest's row per image, at the active provider's rule.
    pub(super) fn manifest_images(&self, images: &[ImageRef]) -> Vec<ManifestImage> {
        let rule = self.config.image_token_rule();
        images
            .iter()
            .map(|image| ManifestImage {
                image: image.clone(),
                tokens: rule.estimate(image.width, image.height) as usize,
                estimated: true,
            })
            .collect()
    }

    /// One `image_included` audit event per image, written once per turn when
    /// the turn commits to sending (spec 54 D10). Never the content.
    pub(super) fn record_images_included(
        &self,
        session_id: &str,
        task_id: &str,
        images: &[ImageRef],
    ) -> Result<()> {
        for image in images {
            let provenance = match image.provenance {
                ImageProvenance::UserAttached => "userAttached",
                ImageProvenance::AgentCaptured => "agentCaptured",
            };
            self.audit_log.record(
                "image_included",
                &[
                    ("actor", "system".to_string()),
                    ("sessionId", session_id.to_string()),
                    ("taskId", task_id.to_string()),
                    ("hash", image.hash.clone()),
                    ("bytes", image.bytes.to_string()),
                    ("width", image.width.to_string()),
                    ("height", image.height.to_string()),
                    ("mimeType", image.mime_type.clone()),
                    ("provenance", provenance.to_string()),
                ],
            )?;
        }
        Ok(())
    }
}
