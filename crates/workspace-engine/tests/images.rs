//! Spec 54 Task 1: sniffing, normalising and the image store. Every image
//! here is generated in the test: solid colours, gradients and noise.

use image::codecs::gif::GifEncoder;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::webp::WebPEncoder;
use image::{
    Delay, DynamicImage, ExtendedColorType, Frame, GenericImageView, ImageEncoder, Rgb, RgbImage,
    Rgba, RgbaImage,
};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use workspace_engine::{
    ImageCaps, ImageError, ImageFormat, ImageProvenance, ImageRef, ImageStore, MAX_INPUT_BYTES,
    MAX_LONG_EDGE_PX, normalise, sniff,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_dir(name: &str) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock should work")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damaian-images-{name}-{now}-{}",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("temp dir should be created");
    dir
}

fn gradient(width: u32, height: u32) -> RgbImage {
    RgbImage::from_fn(width, height, |x, y| {
        Rgb([(x * 255 / width) as u8, (y * 255 / height) as u8, 128])
    })
}

/// Deterministic noise, which compresses badly: reaches the encoded cap.
fn noise(width: u32, height: u32) -> RgbImage {
    let mut state: u32 = 0x1234_5678;
    RgbImage::from_fn(width, height, |_, _| {
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        };
        Rgb([next(), next(), next()])
    })
}

fn png_bytes(image: &RgbImage) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(image.clone())
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

fn jpeg_bytes(image: &RgbImage) -> Vec<u8> {
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, 90)
        .encode_image(image)
        .unwrap();
    out
}

fn webp_bytes(image: &RgbImage) -> Vec<u8> {
    let mut out = Vec::new();
    WebPEncoder::new_lossless(&mut out)
        .write_image(
            image.as_raw(),
            image.width(),
            image.height(),
            ExtendedColorType::Rgb8,
        )
        .unwrap();
    out
}

fn gif_bytes(frames: &[Rgba<u8>], width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = GifEncoder::new(&mut out);
        encoder
            .encode_frames(frames.iter().map(|colour| {
                Frame::from_parts(
                    RgbaImage::from_pixel(width, height, *colour),
                    0,
                    0,
                    Delay::from_saturating_duration(Duration::from_millis(100)),
                )
            }))
            .unwrap();
    }
    out
}

fn decode(bytes: &[u8]) -> DynamicImage {
    image::load_from_memory(bytes).unwrap()
}

fn user(bytes: &[u8]) -> Result<workspace_engine::Normalised, ImageError> {
    normalise(bytes, ImageProvenance::UserAttached, ImageCaps::default())
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn each_format_is_sniffed_by_its_leading_bytes() {
    let image = gradient(16, 8);
    let red = Rgba([255, 0, 0, 255]);
    assert_eq!(sniff(&png_bytes(&image)), Some(ImageFormat::Png));
    assert_eq!(sniff(&jpeg_bytes(&image)), Some(ImageFormat::Jpeg));
    assert_eq!(sniff(&gif_bytes(&[red], 4, 4)), Some(ImageFormat::Gif));
    assert_eq!(sniff(&webp_bytes(&image)), Some(ImageFormat::Webp));

    for bytes in [
        png_bytes(&image),
        jpeg_bytes(&image),
        gif_bytes(&[red], 4, 4),
        webp_bytes(&image),
    ] {
        let normalised = user(&bytes).unwrap();
        assert_eq!(
            (normalised.image().width, normalised.image().height),
            if sniff(&bytes) == Some(ImageFormat::Gif) {
                (4, 4)
            } else {
                (16, 8)
            }
        );
    }
}

#[test]
fn a_png_named_jpg_is_sniffed_as_png() {
    let dir = temp_dir("named-jpg");
    let path = dir.join("screenshot.jpg");
    fs::write(&path, png_bytes(&gradient(8, 8))).unwrap();
    let bytes = fs::read(&path).unwrap();

    assert_eq!(sniff(&bytes), Some(ImageFormat::Png));
    assert_eq!(user(&bytes).unwrap().image().mime_type, "image/png");
}

#[test]
fn text_svg_pdf_and_a_truncated_header_are_refused_by_type() {
    let png = png_bytes(&gradient(8, 8));
    let refused: [&[u8]; 6] = [
        b"just some text, not an image\n",
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"></svg>"#,
        b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n1 0 obj\n",
        &png[..4],
        b"RIFF\0\0\0\0WEB",
        b"",
    ];
    for bytes in refused {
        assert_eq!(sniff(bytes), None, "{bytes:?}");
        assert_eq!(user(bytes).unwrap_err(), ImageError::UnsupportedType);
    }
    assert!(
        ImageError::UnsupportedType
            .to_string()
            .contains("not a PNG, JPEG, GIF or WebP")
    );
}

#[test]
fn a_known_header_that_does_not_decode_is_refused_with_the_reason() {
    let mut bytes = png_bytes(&gradient(8, 8));
    bytes.truncate(20);
    match user(&bytes).unwrap_err() {
        ImageError::Undecodable { format, .. } => assert_eq!(format, ImageFormat::Png),
        other => panic!("expected Undecodable, got {other:?}"),
    }
}

#[test]
fn an_oversize_input_is_refused_before_decoding() {
    // A PNG signature followed by garbage: decoding it would fail, so getting
    // `TooLarge` rather than `Undecodable` shows the cap is checked first.
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.resize(MAX_INPUT_BYTES as usize + 1, 0);

    let error = user(&bytes).unwrap_err();
    assert_eq!(
        error,
        ImageError::TooLarge {
            bytes: MAX_INPUT_BYTES + 1,
            cap: MAX_INPUT_BYTES,
        }
    );
    assert!(error.to_string().contains("20.0 MiB"), "{error}");
}

#[test]
fn a_retina_screenshot_is_downscaled_to_the_long_edge_cap() {
    let bytes = png_bytes(&gradient(2880, 1800));

    let normalised = user(&bytes).unwrap();

    assert_eq!(
        (normalised.original_width(), normalised.original_height()),
        (2880, 1800)
    );
    assert_eq!(
        (normalised.image().width, normalised.image().height),
        (MAX_LONG_EDGE_PX, 1280)
    );
    assert!(normalised.was_downscaled());
    assert_eq!(
        decode(normalised.bytes()).dimensions(),
        (MAX_LONG_EDGE_PX, 1280)
    );

    let small = user(&png_bytes(&gradient(100, 50))).unwrap();
    assert!(!small.was_downscaled());
}

#[test]
fn an_animated_gif_yields_its_first_frame() {
    let red = Rgba([255, 0, 0, 255]);
    let blue = Rgba([0, 0, 255, 255]);
    let bytes = gif_bytes(&[red, blue], 6, 4);

    let normalised = user(&bytes).unwrap();

    assert_eq!(normalised.image().mime_type, "image/png");
    let decoded = decode(normalised.bytes());
    assert_eq!(decoded.dimensions(), (6, 4));
    let pixel = decoded.to_rgb8().get_pixel(3, 2).0;
    assert_eq!(pixel, [255, 0, 0], "the first frame, not the second");
}

#[test]
fn a_jpeg_stays_jpeg_and_the_reference_describes_the_stored_bytes() {
    let normalised = normalise(
        &jpeg_bytes(&gradient(40, 30)),
        ImageProvenance::AgentCaptured,
        ImageCaps::default(),
    )
    .unwrap();
    let image = normalised.image();

    assert_eq!(image.mime_type, "image/jpeg");
    assert_eq!(image.provenance, ImageProvenance::AgentCaptured);
    assert_eq!(image.bytes, normalised.bytes().len() as u64);
    assert_eq!(image.hash.len(), 64);
    assert_eq!(sniff(normalised.bytes()), Some(ImageFormat::Jpeg));
}

#[test]
fn a_png_over_the_encoded_cap_falls_back_to_jpeg_else_is_refused() {
    let bytes = png_bytes(&noise(256, 256));
    let png_size = bytes.len() as u64;
    let fallback_caps = ImageCaps {
        max_encoded_bytes: png_size - 1,
        ..ImageCaps::default()
    };

    let normalised = normalise(&bytes, ImageProvenance::UserAttached, fallback_caps).unwrap();
    assert_eq!(normalised.image().mime_type, "image/jpeg");
    assert!(normalised.image().bytes <= fallback_caps.max_encoded_bytes);

    let tiny_caps = ImageCaps {
        max_encoded_bytes: 1024,
        ..ImageCaps::default()
    };
    match normalise(&bytes, ImageProvenance::UserAttached, tiny_caps).unwrap_err() {
        ImageError::EncodedTooLarge { cap, bytes } => {
            assert_eq!(cap, 1024);
            assert!(bytes > 1024);
        }
        other => panic!("expected EncodedTooLarge, got {other:?}"),
    }
}

#[test]
fn image_ref_serialises_in_camel_case() {
    let image = user(&png_bytes(&gradient(4, 4))).unwrap().image().clone();
    let json = serde_json::to_value(&image).unwrap();
    assert_eq!(json["mimeType"], "image/png");
    assert_eq!(json["provenance"], "userAttached");
    let back: ImageRef = serde_json::from_value(json).unwrap();
    assert_eq!(back, image);
}

#[test]
fn the_same_bytes_stored_twice_yield_one_file() {
    let data = temp_dir("stored-twice");
    let store = ImageStore::new(&data);
    let bytes = png_bytes(&gradient(32, 32));

    let first = store.put(&user(&bytes).unwrap()).unwrap();
    let second = store.put(&user(&bytes).unwrap()).unwrap();

    assert_eq!(first, second);
    assert_eq!(
        files_in(&data.join("images")),
        vec![format!("{}.png", first.hash)]
    );
    assert_eq!(
        store.read(&first).unwrap(),
        fs::read(store.path_for(&first).unwrap()).unwrap()
    );
}

#[test]
fn a_tampered_stored_file_is_refused_on_read() {
    let data = temp_dir("tampered");
    let store = ImageStore::new(&data);
    let image = store
        .put(&user(&png_bytes(&gradient(16, 16))).unwrap())
        .unwrap();
    let path = store.path_for(&image).unwrap();

    let mut bytes = fs::read(&path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xFF;
    fs::write(&path, bytes).unwrap();

    assert_eq!(
        store.read(&image).unwrap_err(),
        ImageError::Tampered {
            hash: image.hash.clone()
        }
    );

    fs::remove_file(&path).unwrap();
    assert_eq!(
        store.read(&image).unwrap_err(),
        ImageError::NotFound { hash: image.hash }
    );
}

#[test]
fn a_non_hex_or_path_like_hash_is_refused() {
    let data = temp_dir("hash");
    let store = ImageStore::new(&data);
    let valid = store
        .put(&user(&png_bytes(&gradient(8, 8))).unwrap())
        .unwrap();

    for hash in [
        "../../etc/passwd".to_string(),
        format!("../{}", &valid.hash[3..]),
        valid.hash.to_uppercase(),
        valid.hash[..63].to_string(),
        format!("{}0", valid.hash),
        format!("{}g", &valid.hash[..63]),
        "https://example.com/a.png".to_string(),
        String::new(),
    ] {
        let forged = ImageRef {
            hash: hash.clone(),
            ..valid.clone()
        };
        assert_eq!(
            store.read(&forged).unwrap_err(),
            ImageError::InvalidHash(hash.clone())
        );
        assert!(store.path_for(&forged).is_err());
    }

    let wrong_type = ImageRef {
        mime_type: "image/svg+xml".to_string(),
        ..valid
    };
    assert_eq!(
        store.read(&wrong_type).unwrap_err(),
        ImageError::InvalidMimeType("image/svg+xml".to_string())
    );
}

/// A turn names its images by hash alone (spec 54 Task 6), so the store must
/// give back the whole reference, who attached it included.
#[test]
fn a_stored_image_is_found_by_its_hash_alone() {
    let data = temp_dir("find");
    let store = ImageStore::new(&data);
    let png = store
        .put(&user(&png_bytes(&gradient(40, 20))).unwrap())
        .unwrap();
    let jpeg = store
        .put(&user(&jpeg_bytes(&gradient(24, 12))).unwrap())
        .unwrap();
    let screenshot = store
        .put(
            &normalise(
                &png_bytes(&gradient(30, 10)),
                ImageProvenance::AgentCaptured,
                ImageCaps::default(),
            )
            .unwrap(),
        )
        .unwrap();

    for image in [png, jpeg, screenshot] {
        let (found, bytes) = store.find(&image.hash).unwrap();
        assert_eq!(found, image);
        assert_eq!(bytes, store.read(&image).unwrap());
    }
}

/// The same pixels can arrive both ways, and are stored once. Calling a
/// screenshot Damaian took "attached by you" is the mistake that matters.
#[test]
fn an_image_damaian_captured_stays_captured_when_the_user_attaches_it_too() {
    let bytes = png_bytes(&gradient(30, 10));
    let captured = normalise(&bytes, ImageProvenance::AgentCaptured, ImageCaps::default()).unwrap();
    let attached = user(&bytes).unwrap();
    for (name, order) in [
        ("captured-first", [&captured, &attached]),
        ("attached-first", [&attached, &captured]),
    ] {
        let store = ImageStore::new(&temp_dir(name));
        for image in order {
            store.put(image).unwrap();
        }
        let (found, _) = store.find(&attached.image().hash).unwrap();
        assert_eq!(found.provenance, ImageProvenance::AgentCaptured, "{name}");
    }
}

#[test]
fn an_unknown_malformed_or_altered_image_is_not_found_by_hash() {
    let store = ImageStore::new(&temp_dir("find-refused"));
    let image = store
        .put(&user(&png_bytes(&gradient(16, 16))).unwrap())
        .unwrap();

    let unknown = "0".repeat(64);
    assert_eq!(
        store.find(&unknown).unwrap_err(),
        ImageError::NotFound { hash: unknown }
    );
    for malformed in ["", "../../etc/passwd", "https://example.com/a.png"] {
        assert_eq!(
            store.find(malformed).unwrap_err(),
            ImageError::InvalidHash(malformed.to_string())
        );
    }
    fs::write(store.path_for(&image).unwrap(), b"something else").unwrap();
    assert_eq!(
        store.find(&image.hash).unwrap_err(),
        ImageError::Tampered { hash: image.hash }
    );
}

/// `jpeg` with an EXIF block that says how the camera was held. Orientation 6
/// means "turn the stored pixels 90° clockwise to see the photo upright".
fn with_exif_orientation(jpeg: &[u8], orientation: u8) -> Vec<u8> {
    let mut exif = b"Exif\0\0MM\0\x2a\0\0\0\x08".to_vec();
    // One directory entry: tag 0x0112 (orientation), type SHORT, count 1.
    exif.extend([0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, orientation, 0, 0]);
    exif.extend([0, 0, 0, 0]);
    let mut out = jpeg[..2].to_vec();
    out.extend([0xFF, 0xE1]);
    out.extend(((exif.len() + 2) as u16).to_be_bytes());
    out.extend(exif);
    out.extend(&jpeg[2..]);
    out
}

#[test]
fn a_photo_is_stored_upright_and_without_its_metadata() {
    // Left half red, right half blue; turned 90° clockwise, red is on top.
    let sideways = RgbImage::from_fn(64, 32, |x, _| {
        if x < 32 {
            Rgb([255, 0, 0])
        } else {
            Rgb([0, 0, 255])
        }
    });
    let photo = with_exif_orientation(&jpeg_bytes(&sideways), 6);

    let normalised = user(&photo).unwrap();

    assert_eq!(
        (normalised.image().width, normalised.image().height),
        (32, 64)
    );
    assert_eq!(
        (normalised.original_width(), normalised.original_height()),
        (32, 64),
        "turning a photo upright is not a downscale"
    );
    assert!(!normalised.was_downscaled());
    let decoded = decode(normalised.bytes()).to_rgb8();
    let [top_red, _, top_blue] = decoded.get_pixel(16, 8).0;
    assert!(top_red > 200 && top_blue < 60, "red is on top");
    let [bottom_red, _, bottom_blue] = decoded.get_pixel(16, 56).0;
    assert!(bottom_blue > 200 && bottom_red < 60, "blue is below");
    assert!(
        !normalised
            .bytes()
            .windows(4)
            .any(|window| window == b"Exif"),
        "the metadata is not sent"
    );
}

#[test]
fn a_small_file_declaring_enormous_dimensions_is_refused() {
    // A valid PNG whose header claims 30,000 x 30,000 pixels: 2.7 GB decoded.
    let mut bytes = png_bytes(&gradient(8, 8));
    bytes[16..20].copy_from_slice(&30_000u32.to_be_bytes());
    bytes[20..24].copy_from_slice(&30_000u32.to_be_bytes());
    let crc = crc32(&bytes[12..29]);
    bytes[29..33].copy_from_slice(&crc.to_be_bytes());

    match user(&bytes).unwrap_err() {
        ImageError::Undecodable { reason, .. } => {
            assert!(reason.to_lowercase().contains("limit"), "{reason}")
        }
        other => panic!("expected Undecodable, got {other:?}"),
    }
}

/// PNG's chunk checksum, so the header above is valid apart from its size.
fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
            (crc >> 1) ^ (0xEDB8_8320 * (crc & 1))
        })
    })
}
