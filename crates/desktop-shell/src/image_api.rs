//! Routes for attached images (spec 54 Task 6): storing one from pasted bytes,
//! a local file or a diagnostic screenshot, serving a stored one, and whether
//! the selected model accepts any.
//!
//! None of them takes a URL (proposal §5.4), and storing an image sends
//! nothing: only a turn that names its hash does.

use super::*;
use workspace_engine::{
    ImageCaps, ImageError, ImageInputPermission, ImageInputSource, ImageProvenance, ImageRef,
    ImageStore, MAX_IMAGES_PER_MESSAGE, MAX_INPUT_BYTES, normalise,
};

/// Why an image was refused, with the status that says so.
struct Refusal {
    status: u16,
    message: String,
}

impl Refusal {
    fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: 400,
            message: message.into(),
        }
    }
}

impl From<String> for Refusal {
    fn from(message: String) -> Self {
        Self::bad_request(message)
    }
}

impl From<ImageError> for Refusal {
    fn from(error: ImageError) -> Self {
        let status = match error {
            ImageError::TooLarge { .. } | ImageError::EncodedTooLarge { .. } => 413,
            ImageError::UnsupportedType => 415,
            ImageError::NotFound { .. } => 404,
            ImageError::Io(_) => 500,
            ImageError::Undecodable { .. }
            | ImageError::InvalidHash(_)
            | ImageError::InvalidMimeType(_)
            | ImageError::Tampered { .. } => 400,
        };
        Self {
            status,
            message: error.to_string(),
        }
    }
}

/// Refuses a pasted image by its declared length, before its body is read.
pub(crate) fn check_upload_length(length: usize) -> Result<(), ImageError> {
    let bytes = length as u64;
    if bytes > MAX_INPUT_BYTES {
        return Err(ImageError::TooLarge {
            bytes,
            cap: MAX_INPUT_BYTES,
        });
    }
    Ok(())
}

/// `POST /api/image?repo=&model_provider=&model=`, the body being the image.
pub(crate) fn handle_image_upload(stream: &mut dyn Write, request: &Request) -> Result<(), String> {
    respond(
        stream,
        request,
        attach(
            &request.upload,
            ImageProvenance::UserAttached,
            &request.query,
        ),
    )
}

/// `POST /api/image-from-path` with `path`: a picked or dropped file.
pub(crate) fn handle_image_from_path(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let attached = required_form(&form, "path")
        .map_err(Refusal::from)
        .and_then(|path| read_image_file(Path::new(&path)))
        .and_then(|bytes| attach(&bytes, ImageProvenance::UserAttached, &form));
    respond(stream, request, attached)
}

/// `POST /api/image-from-diagnostic` with `session_id`, `diagnostic_id` and
/// `artifact`, its index in the diagnostic's report. The path comes from the
/// recorded diagnostic, never from the request. The artifact's kind is not
/// checked: a server that lists bare paths gives none, and anything that is
/// not an image is refused by type.
pub(crate) fn handle_image_from_diagnostic(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let form = parse_form(&request.body);
    let attached = diagnostic_screenshot(&form)
        .and_then(|path| read_image_file(&path))
        .and_then(|bytes| attach(&bytes, ImageProvenance::AgentCaptured, &form));
    respond(stream, request, attached)
}

/// `GET /api/image?hash=`.
pub(crate) fn handle_image(stream: &mut dyn Write, request: &Request) -> Result<(), String> {
    let store = ImageStore::new(&effective_data_dir()?);
    match store.find(&request.param("hash").unwrap_or_default()) {
        Ok((image, bytes)) => write_binary_response(stream, request, 200, &image.mime_type, &bytes),
        Err(error) => respond(stream, request, Err(error.into())),
    }
}

/// `GET /api/image-permission?repo=&model_provider=&model=`: whether the model
/// the composer has selected accepts images, and if not, why, worded to be
/// shown as is.
pub(crate) fn handle_image_permission(
    stream: &mut dyn Write,
    request: &Request,
) -> Result<(), String> {
    let repo = request.param("repo").unwrap_or_default();
    let (config, _) = config_for_repo_with_model_options(&repo, &request.query)?;
    let (source, reason) = match config.image_input(&config.model_provider, &config.model_name) {
        ImageInputPermission::Allowed { source, .. } => (
            Some(match source {
                ImageInputSource::Observed => "observed",
                ImageInputSource::Declared => "declared",
            }),
            None,
        ),
        ImageInputPermission::Refused { reason } => (None, Some(reason)),
    };
    let body = serde_json::json!({
        "provider": config.model_provider,
        "model": config.model_name,
        "allowed": reason.is_none(),
        "source": source,
        "reason": reason,
        "maxImages": MAX_IMAGES_PER_MESSAGE,
    });
    write_response(stream, request, 200, "application/json", &body.to_string())
}

/// The stored images a turn's `images` field names, one hash per line. Any
/// that cannot be resolved fails the request, so none is dropped.
pub(crate) fn turn_images(config: &Config, hashes: &str) -> Result<Vec<ImageRef>, String> {
    let store = ImageStore::new(&config.data_dir);
    hashes
        .lines()
        .map(str::trim)
        .filter(|hash| !hash.is_empty())
        .map(|hash| {
            store
                .find(hash)
                .map(|(image, _)| image)
                .map_err(|error| error.to_string())
        })
        .collect()
}

/// Normalises and stores `bytes`, and describes the result to the composer.
/// `options` names the repository and the selected model, whose rule gives the
/// estimate.
fn attach(
    bytes: &[u8],
    provenance: ImageProvenance,
    options: &HashMap<String, String>,
) -> Result<serde_json::Value, Refusal> {
    let repo = options.get("repo").map(String::as_str).unwrap_or_default();
    let (config, _) = config_for_repo_with_model_options(repo, options)?;
    let normalised = normalise(bytes, provenance, ImageCaps::default())?;
    let store = ImageStore::new(&config.data_dir);
    store.put(&normalised)?;
    // Read back, so the composer shows the provenance the turn will record.
    let (image, _) = store.find(&normalised.image().hash)?;
    Ok(serde_json::json!({
        "estimatedTokens": config.image_token_rule().estimate(image.width, image.height),
        "image": image,
        "originalWidth": normalised.original_width(),
        "originalHeight": normalised.original_height(),
        "downscaled": normalised.was_downscaled(),
    }))
}

/// Reads a local file once, up to the input cap. A URL is not an absolute
/// path, so it is refused here.
fn read_image_file(path: &Path) -> Result<Vec<u8>, Refusal> {
    if !path.is_absolute() {
        return Err(Refusal::bad_request(
            "An image is attached from a file on this Mac, by its full path.",
        ));
    }
    let unreadable = |error: std::io::Error| {
        Refusal::bad_request(format!("The image could not be read: {error}"))
    };
    // Checked before opening: opening a named pipe would wait for a writer.
    if !fs::metadata(path).map_err(unreadable)?.is_file() {
        return Err(Refusal::bad_request(
            "Only a file can be attached as an image.",
        ));
    }
    let file = fs::File::open(path).map_err(unreadable)?;
    let length = file.metadata().map_err(unreadable)?.len();
    if length > MAX_INPUT_BYTES {
        return Err(ImageError::TooLarge {
            bytes: length,
            cap: MAX_INPUT_BYTES,
        }
        .into());
    }
    // One byte past the cap, so a file that grew meanwhile is still refused.
    let mut bytes = Vec::new();
    file.take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(unreadable)?;
    Ok(bytes)
}

fn diagnostic_screenshot(form: &HashMap<String, String>) -> Result<PathBuf, Refusal> {
    let session_id = required_form(form, "session_id")?;
    let diagnostic_id = required_form(form, "diagnostic_id")?;
    let index: usize = required_form(form, "artifact")?
        .parse()
        .map_err(|_| Refusal::bad_request("artifact must be a number"))?;
    if !is_plain_id(&session_id) {
        return Err(Refusal::bad_request("Unknown session."));
    }
    let repo = form.get("repo").map(String::as_str).unwrap_or_default();
    let config = config_for_repo(repo)?;
    let artifact = SessionStore::new(&config.data_dir)
        .read_session_web_diagnostics(&session_id)
        .map_err(|error| error.to_string())?
        .into_values()
        .flatten()
        .find(|record| record.id == diagnostic_id)
        .and_then(|record| record.report.artifacts.into_iter().nth(index))
        .ok_or_else(|| {
            Refusal::bad_request("This conversation has no such diagnostic screenshot.")
        })?;
    Ok(web_diagnostic_artifact_path(&config, &artifact.path)?)
}

fn respond(
    stream: &mut dyn Write,
    request: &Request,
    outcome: Result<serde_json::Value, Refusal>,
) -> Result<(), String> {
    let (status, body) = match outcome {
        Ok(body) => (200, body.to_string()),
        Err(refusal) => (refusal.status, json_error(&refusal.message)),
    };
    write_response(stream, request, status, "application/json", &body)
}
