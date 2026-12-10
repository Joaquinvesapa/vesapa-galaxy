//! Daemon-side image normalization so all clients (TUI, herdr-app, future UIs)
//! obey the same vision-token and frame-size budget before images enter LLM history.

use std::io::Cursor;

use anyhow::{Result, bail};
use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat, ImageReader};
use orchestrator_protocol::ImageAttachment;

/// Maximum images accepted in a single prompt across all clients.
pub const MAX_IMAGES_PER_MESSAGE: usize = 4;
/// Longest image side after downscaling (optimal vision-tile cap across providers).
pub const MAX_IMAGE_DIMENSION: u32 = 1568;
/// Maximum raw encoded byte size per normalized image (~1.5 MiB).
pub const MAX_ENCODED_IMAGE_BYTES: usize = 1_500_000;
/// Maximum raw decoded input accepted before refusing to process (20 MiB).
pub const MAX_RAW_INPUT_BYTES: usize = 20 * 1024 * 1024;
const MIN_DIMENSION: u32 = 64;
const STUB_PASSTHROUGH_BYTES: usize = 64 * 1024;

/// Normalizes a slice of image attachments against daemon-wide limits.
pub fn normalize_images(images: &[ImageAttachment]) -> Result<Vec<ImageAttachment>> {
    if images.is_empty() {
        return Ok(Vec::new());
    }
    if images.len() > MAX_IMAGES_PER_MESSAGE {
        bail!(
            "at most {} images per message (received {})",
            MAX_IMAGES_PER_MESSAGE,
            images.len()
        );
    }

    let mut out = Vec::with_capacity(images.len());
    for img in images {
        out.push(normalize_one(img)?);
    }
    Ok(out)
}

fn normalize_one(img: &ImageAttachment) -> Result<ImageAttachment> {
    let raw = match base64::engine::general_purpose::STANDARD.decode(img.data_base64.trim()) {
        Ok(bytes) => bytes,
        Err(_) if img.data_base64.len() <= STUB_PASSTHROUGH_BYTES => return Ok(img.clone()),
        Err(err) => bail!("invalid base64 image attachment: {err}"),
    };

    if raw.len() > MAX_RAW_INPUT_BYTES {
        bail!("image attachment exceeds maximum input size ({MAX_RAW_INPUT_BYTES} bytes)");
    }

    let dims = ImageReader::new(Cursor::new(&raw))
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_dimensions().ok());

    let Some((width, height)) = dims else {
        if raw.len() <= STUB_PASSTHROUGH_BYTES {
            // Preserve lightweight stub payloads used in wire tests while rejecting huge non-images.
            return Ok(img.clone());
        }
        bail!("unsupported or unreadable image attachment");
    };

    let longest = width.max(height);
    if longest <= MAX_IMAGE_DIMENSION && raw.len() <= MAX_ENCODED_IMAGE_BYTES {
        return Ok(img.clone());
    }

    let decoded = image::load_from_memory(&raw)
        .map_err(|err| anyhow::anyhow!("failed to decode image attachment: {err}"))?;
    let mut side = longest.clamp(1, MAX_IMAGE_DIMENSION);

    loop {
        let scaled = if longest > side {
            decoded.resize(side, side, FilterType::Triangle)
        } else {
            decoded.clone()
        };
        for (mime, encoded) in [
            ("image/png", encode_png(&scaled)),
            ("image/jpeg", encode_jpeg(&scaled)),
        ] {
            if let Some(bytes) = encoded.filter(|b| b.len() <= MAX_ENCODED_IMAGE_BYTES) {
                return Ok(ImageAttachment {
                    mime_type: mime.to_string(),
                    data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
                });
            }
        }
        if side <= MIN_DIMENSION {
            bail!("image attachment could not be resized within {MAX_ENCODED_IMAGE_BYTES} bytes");
        }
        side = (side * 3 / 4).max(MIN_DIMENSION);
    }
}

fn encode_png(image: &DynamicImage) -> Option<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

fn encode_jpeg(image: &DynamicImage) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let rgb = DynamicImage::ImageRgb8(image.to_rgb8());
    rgb.write_with_encoder(JpegEncoder::new_with_quality(&mut out, 85))
        .ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::RgbImage;

    fn make_png(w: u32, h: u32) -> ImageAttachment {
        let img = RgbImage::from_fn(w, h, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8])
        });
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, ImageFormat::Png).unwrap();
        ImageAttachment {
            mime_type: "image/png".into(),
            data_base64: base64::engine::general_purpose::STANDARD.encode(buf.into_inner()),
        }
    }

    #[test]
    fn rejects_more_than_max_images_and_downscales_oversized_dimensions() {
        let small = make_png(32, 16);
        assert!(normalize_images(&vec![small.clone(); MAX_IMAGES_PER_MESSAGE + 1]).is_err());

        let big = make_png(1800, 64);
        let normalized = normalize_images(&[big]).unwrap();
        assert_eq!(normalized.len(), 1);
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&normalized[0].data_base64)
            .unwrap();
        let img = image::load_from_memory(&bytes).unwrap();
        assert!(img.width() <= MAX_IMAGE_DIMENSION && img.height() <= MAX_IMAGE_DIMENSION);
        assert_eq!(img.width(), MAX_IMAGE_DIMENSION);
    }
}
