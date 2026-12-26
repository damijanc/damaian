//! Attached images: sniffing, normalising and the content-addressed store
//! (spec 54 Task 1; proposal §5.1 and §5.4, context.md D4, O1 and O2).
//!
//! Every image a user pastes, drops or picks, and every diagnostic screenshot
//! a user includes, passes through [`normalise`] once and is stored by
//! [`ImageStore::put`] under `<data_dir>/images/<sha256>.<ext>`. The hash is of
//! the stored bytes, so audit, the session log and the request all name the
//! same thing. Nothing in this module takes a URL (proposal §5.4).
//!
//! Re-encoding rule. A JPEG is re-encoded as JPEG at
//! [`JPEG_QUALITY`]; every other format (PNG, a GIF's first frame, WebP) is
//! re-encoded as PNG, and a PNG still over the encoded cap is re-encoded as
//! JPEG at the same quality (O2). Re-encoding every image, even one already
//! under every cap, also drops whatever metadata the original carried
//! (camera, location, colour profile), so nothing beyond the pixels is sent.
//! The one piece of metadata that changes what the picture shows, a photo's
//! orientation, is applied to the pixels first.

use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageDecoder, ImageReader, Limits, RgbImage};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt::{Display, Formatter};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use crate::error::ClientError;
use crate::shared_file::write_replacing;

// The caps are the owner's decision O2 (docs/specs/54_image_input/context.md,
// accepted 2026-12-11): 2048 px is the largest edge the common vision APIs
// keep, and 5 MiB the smallest per-image limit among them. Change them there
// first.

/// Largest input accepted, in bytes, checked before anything is decoded.
pub const MAX_INPUT_BYTES: u64 = 20 * 1024 * 1024;
/// Longest edge kept, in pixels; a larger image is downscaled once to fit.
pub const MAX_LONG_EDGE_PX: u32 = 2048;
/// Largest stored (and sent) image, in bytes, after re-encoding.
pub const MAX_ENCODED_BYTES: u64 = 5 * 1024 * 1024;
/// JPEG quality for a JPEG input and for the PNG-to-JPEG fallback.
pub const JPEG_QUALITY: u8 = 85;
/// Most images one message may carry (enforced by the turn, spec 54 Task 5).
pub const MAX_IMAGES_PER_MESSAGE: usize = 4;

/// The caps [`normalise`] applies. [`ImageCaps::default`] is O2; tests pass
/// smaller ones to reach the fallback and refusal paths with small images.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageCaps {
    pub max_input_bytes: u64,
    pub max_long_edge_px: u32,
    pub max_encoded_bytes: u64,
    pub jpeg_quality: u8,
}

impl Default for ImageCaps {
    fn default() -> Self {
        Self {
            max_input_bytes: MAX_INPUT_BYTES,
            max_long_edge_px: MAX_LONG_EDGE_PX,
            max_encoded_bytes: MAX_ENCODED_BYTES,
            jpeg_quality: JPEG_QUALITY,
        }
    }
}

/// A stored image, as messages, session records and audit carry it. Never
/// the bytes (proposal §5.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageRef {
    /// SHA-256 of the stored bytes, lowercase hex; also the file name under
    /// `<data>/images/`. Never a repository path, and never a URL.
    pub hash: String,
    /// `image/png`, `image/jpeg`, `image/webp` or `image/gif`.
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
    pub provenance: ImageProvenance,
}

/// Who put the image in front of the model: the user, or an agent tool whose
/// screenshot the user chose to include (spec 54 §5.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ImageProvenance {
    UserAttached,
    AgentCaptured,
}

/// The four accepted formats, identified by their leading bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Gif,
    Webp,
}

impl ImageFormat {
    const ALL: [Self; 4] = [Self::Png, Self::Jpeg, Self::Gif, Self::Webp];

    pub fn mime_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
        }
    }

    pub fn from_mime_type(mime_type: &str) -> Option<Self> {
        Some(match mime_type {
            "image/png" => Self::Png,
            "image/jpeg" => Self::Jpeg,
            "image/gif" => Self::Gif,
            "image/webp" => Self::Webp,
            _ => return None,
        })
    }

    /// The stored file's extension.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Gif => "gif",
            Self::Webp => "webp",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::Gif => "GIF",
            Self::Webp => "WebP",
        }
    }

    fn codec(self) -> image::ImageFormat {
        match self {
            Self::Png => image::ImageFormat::Png,
            Self::Jpeg => image::ImageFormat::Jpeg,
            Self::Gif => image::ImageFormat::Gif,
            Self::Webp => image::ImageFormat::WebP,
        }
    }
}

/// Why an image was refused or could not be stored or read. Each message is
/// written to be shown to the user as is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageError {
    /// Over the input cap; refused before anything was decoded.
    TooLarge { bytes: u64, cap: u64 },
    /// Not a PNG, JPEG, GIF or WebP by its leading bytes.
    UnsupportedType,
    /// The leading bytes named a format, but the image did not decode.
    Undecodable { format: ImageFormat, reason: String },
    /// Still over the encoded cap after downscaling and the JPEG fallback.
    EncodedTooLarge { bytes: u64, cap: u64 },
    /// The reference's hash is not 64 lowercase hex characters.
    InvalidHash(String),
    /// The reference's MIME type is not one of the four formats.
    InvalidMimeType(String),
    /// No stored image has this hash.
    NotFound { hash: String },
    /// The stored file's bytes no longer hash to its name.
    Tampered { hash: String },
    /// Reading or writing the store failed.
    Io(String),
}

impl Display for ImageError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge { bytes, cap } => write!(
                formatter,
                "The image is {}; Damaian accepts images up to {}.",
                mebibytes(*bytes),
                mebibytes(*cap)
            ),
            Self::UnsupportedType => formatter.write_str(
                "This file is not a PNG, JPEG, GIF or WebP image, so it cannot be attached.",
            ),
            Self::Undecodable { format, reason } => write!(
                formatter,
                "The file looks like a {} image but could not be read: {reason}",
                format.label()
            ),
            Self::EncodedTooLarge { bytes, cap } => write!(
                formatter,
                "The image is still {} after downscaling and compressing it; \
                 Damaian sends images up to {}.",
                mebibytes(*bytes),
                mebibytes(*cap)
            ),
            Self::InvalidHash(hash) => write!(
                formatter,
                "\"{hash}\" is not a stored image's reference (expected 64 lowercase hex characters)."
            ),
            Self::InvalidMimeType(mime_type) => write!(
                formatter,
                "\"{mime_type}\" is not an image type Damaian stores."
            ),
            Self::NotFound { hash } => {
                write!(formatter, "The image {hash} is no longer stored.")
            }
            Self::Tampered { hash } => write!(
                formatter,
                "The stored image {hash} was changed on disk after it was attached, so it is not sent."
            ),
            Self::Io(message) => write!(formatter, "The image store failed: {message}"),
        }
    }
}

impl std::error::Error for ImageError {}

impl From<ImageError> for ClientError {
    fn from(error: ImageError) -> Self {
        match error {
            ImageError::Io(_) => ClientError::Io(error.to_string()),
            _ => ClientError::InvalidInput(error.to_string()),
        }
    }
}

fn mebibytes(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
}

/// The format named by the leading bytes, or `None`. The file name and
/// extension are never consulted.
pub fn sniff(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(ImageFormat::Png)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(ImageFormat::Jpeg)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(ImageFormat::Gif)
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some(ImageFormat::Webp)
    } else {
        None
    }
}

/// An image ready to store: the re-encoded bytes, their reference, and the
/// dimensions before any downscale so the UI can say "downscaled from W×H".
/// Only [`normalise`] makes one, so the reference always matches the bytes.
#[derive(Debug, Clone)]
pub struct Normalised {
    image: ImageRef,
    bytes: Vec<u8>,
    original_width: u32,
    original_height: u32,
}

impl Normalised {
    pub fn image(&self) -> &ImageRef {
        &self.image
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn original_width(&self) -> u32 {
        self.original_width
    }

    pub fn original_height(&self) -> u32 {
        self.original_height
    }

    pub fn was_downscaled(&self) -> bool {
        (self.image.width, self.image.height) != (self.original_width, self.original_height)
    }
}

/// Sniffs, decodes (a GIF's first frame), downscales to the long-edge cap
/// preserving the aspect ratio, and re-encodes (module doc). Refuses an
/// input over the input cap before decoding it, and a result still over the
/// encoded cap.
pub fn normalise(
    bytes: &[u8],
    provenance: ImageProvenance,
    caps: ImageCaps,
) -> Result<Normalised, ImageError> {
    let input_len = bytes.len() as u64;
    if input_len > caps.max_input_bytes {
        return Err(ImageError::TooLarge {
            bytes: input_len,
            cap: caps.max_input_bytes,
        });
    }
    let format = sniff(bytes).ok_or(ImageError::UnsupportedType)?;
    let decoded = decode_upright(bytes, format).map_err(|error| ImageError::Undecodable {
        format,
        reason: error.to_string(),
    })?;
    let (original_width, original_height) = decoded.dimensions();

    let cap = caps.max_long_edge_px;
    let resized = if original_width.max(original_height) > cap {
        decoded.resize(cap, cap, FilterType::Triangle)
    } else {
        decoded
    };

    let (stored_format, encoded) = if format == ImageFormat::Jpeg {
        (ImageFormat::Jpeg, encode_jpeg(&resized, caps.jpeg_quality)?)
    } else {
        let png = encode_png(&resized)?;
        if png.len() as u64 > caps.max_encoded_bytes {
            (ImageFormat::Jpeg, encode_jpeg(&resized, caps.jpeg_quality)?)
        } else {
            (ImageFormat::Png, png)
        }
    };
    if encoded.len() as u64 > caps.max_encoded_bytes {
        return Err(ImageError::EncodedTooLarge {
            bytes: encoded.len() as u64,
            cap: caps.max_encoded_bytes,
        });
    }

    let (width, height) = resized.dimensions();
    Ok(Normalised {
        image: ImageRef {
            hash: sha256_hex(&encoded),
            mime_type: stored_format.mime_type().to_string(),
            width,
            height,
            bytes: encoded.len() as u64,
            provenance,
        },
        bytes: encoded,
        original_width,
        original_height,
    })
}

/// Decodes and applies the orientation a camera recorded, because re-encoding
/// drops that record and the photo would otherwise be stored on its side.
fn decode_upright(bytes: &[u8], format: ImageFormat) -> image::ImageResult<DynamicImage> {
    // The default limits (a 512 MiB allocation cap) bound what a small file
    // declaring enormous dimensions can make the decoder allocate.
    // `ImageReader::decode` checks the output buffer against them;
    // `into_decoder`, needed here for the orientation, leaves that to us.
    let mut limits = Limits::default();
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format.codec());
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder()?;
    limits.reserve(decoder.total_bytes())?;
    decoder.set_limits(limits)?;
    let orientation = decoder.orientation()?;
    let mut decoded = DynamicImage::from_decoder(decoder)?;
    decoded.apply_orientation(orientation);
    Ok(decoded)
}

fn encode_png(image: &DynamicImage) -> Result<Vec<u8>, ImageError> {
    // Eight bits per channel: a 16-bit PNG would double the bytes sent for
    // nothing a model can see.
    let normalised = if image.color().has_alpha() {
        DynamicImage::ImageRgba8(image.to_rgba8())
    } else {
        DynamicImage::ImageRgb8(image.to_rgb8())
    };
    let mut out = Cursor::new(Vec::new());
    normalised
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|error| ImageError::Io(format!("encoding PNG: {error}")))?;
    Ok(out.into_inner())
}

fn encode_jpeg(image: &DynamicImage, quality: u8) -> Result<Vec<u8>, ImageError> {
    let rgb = flatten_onto_white(image);
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
        .encode_image(&rgb)
        .map_err(|error| ImageError::Io(format!("encoding JPEG: {error}")))?;
    Ok(out)
}

/// JPEG has no alpha. Dropping it would show whatever colour transparent
/// pixels happen to store (often black); a screenshot's transparency reads
/// best on white.
fn flatten_onto_white(image: &DynamicImage) -> RgbImage {
    if !image.color().has_alpha() {
        return image.to_rgb8();
    }
    let rgba = image.to_rgba8();
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let blend = |channel: u8| {
            let alpha = u32::from(a);
            ((u32::from(channel) * alpha + 255 * (255 - alpha) + 127) / 255) as u8
        };
        image::Rgb([blend(r), blend(g), blend(b)])
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// True for exactly 64 lowercase hex characters, the only form a stored
/// image's name takes. Anything else — a path, a URL, uppercase — is refused
/// before it is joined to a path.
pub fn is_valid_image_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Normalised images under `<data_dir>/images/`, one file per distinct
/// content, named by its hash.
#[derive(Debug, Clone)]
pub struct ImageStore {
    dir: PathBuf,
}

/// Where the bytes of an image being sent come from: the [`ImageStore`], or
/// the provider probe's own embedded image.
pub trait ImageSource {
    fn image_bytes(&self, image: &ImageRef) -> Result<Vec<u8>, ImageError>;
}

impl ImageSource for ImageStore {
    fn image_bytes(&self, image: &ImageRef) -> Result<Vec<u8>, ImageError> {
        self.read(image)
    }
}

impl ImageStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            dir: data_dir.join("images"),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Where `image` is stored, after validating its hash and MIME type.
    pub fn path_for(&self, image: &ImageRef) -> Result<PathBuf, ImageError> {
        if !is_valid_image_hash(&image.hash) {
            return Err(ImageError::InvalidHash(image.hash.clone()));
        }
        let format = ImageFormat::from_mime_type(&image.mime_type)
            .ok_or_else(|| ImageError::InvalidMimeType(image.mime_type.clone()))?;
        Ok(self
            .dir
            .join(format!("{}.{}", image.hash, format.extension())))
    }

    /// Stores `normalised` and returns its reference. Nothing is written when
    /// an intact file with this hash is already stored; a damaged one is
    /// replaced. Writes go through a temp file and a rename, so another
    /// process never reads half an image.
    pub fn put(&self, normalised: &Normalised) -> Result<ImageRef, ImageError> {
        let path = self.path_for(&normalised.image)?;
        // Before the image, so a captured image is never stored unmarked.
        if normalised.image.provenance == ImageProvenance::AgentCaptured {
            write_replacing(&self.captured_marker(&normalised.image.hash), b"")
                .map_err(|error| ImageError::Io(error.to_string()))?;
        }
        let intact = fs::read(&path)
            .map(|stored| sha256_hex(&stored) == normalised.image.hash)
            .unwrap_or(false);
        if !intact {
            write_replacing(&path, &normalised.bytes)
                .map_err(|error| ImageError::Io(error.to_string()))?;
        }
        Ok(normalised.image.clone())
    }

    /// The stored bytes of `image`, refused unless they still hash to its
    /// name.
    pub fn read(&self, image: &ImageRef) -> Result<Vec<u8>, ImageError> {
        let path = self.path_for(image)?;
        let bytes = fs::read(&path).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => ImageError::NotFound {
                hash: image.hash.clone(),
            },
            _ => ImageError::Io(format!("{}: {error}", path.display())),
        })?;
        if sha256_hex(&bytes) != image.hash {
            return Err(ImageError::Tampered {
                hash: image.hash.clone(),
            });
        }
        Ok(bytes)
    }

    /// The image stored under `hash`, with its bytes. The reference is rebuilt
    /// from what is stored, so a caller that names an image by hash alone
    /// (spec 54 Task 6) cannot misstate its type, size or provenance.
    pub fn find(&self, hash: &str) -> Result<(ImageRef, Vec<u8>), ImageError> {
        for format in ImageFormat::ALL {
            let mut image = ImageRef {
                hash: hash.to_string(),
                mime_type: format.mime_type().to_string(),
                width: 0,
                height: 0,
                bytes: 0,
                provenance: ImageProvenance::UserAttached,
            };
            let bytes = match self.read(&image) {
                Ok(bytes) => bytes,
                Err(ImageError::NotFound { .. }) => continue,
                Err(error) => return Err(error),
            };
            (image.width, image.height) =
                ImageReader::with_format(Cursor::new(&bytes), format.codec())
                    .into_dimensions()
                    .map_err(|error| ImageError::Undecodable {
                        format,
                        reason: error.to_string(),
                    })?;
            image.bytes = bytes.len() as u64;
            if self
                .captured_marker(hash)
                .try_exists()
                .map_err(|error| ImageError::Io(error.to_string()))?
            {
                image.provenance = ImageProvenance::AgentCaptured;
            }
            return Ok((image, bytes));
        }
        Err(ImageError::NotFound {
            hash: hash.to_string(),
        })
    }

    /// An empty file beside an image Damaian captured, because the bytes
    /// cannot say where they came from. Never removed: when the user attaches
    /// the same pixels, calling them captured is the safe mistake, and calling
    /// a screenshot the user's own is not.
    fn captured_marker(&self, hash: &str) -> PathBuf {
        self.dir.join(format!("{hash}.captured"))
    }
}
