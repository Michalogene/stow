//! Lossless metadata stripping (EXIF, GPS, XMP, IPTC, comments) for JPEG, PNG,
//! and WebP via `img-parts`, with clean re-encode fallback for other formats.

use crate::{unique_output_path, ActionError};
use image::{ImageFormat, ImageReader};
use img_parts::jpeg::{markers, Jpeg};
use img_parts::png::Png;
use img_parts::webp::WebP;
use img_parts::{Bytes, ImageEXIF};
use std::path::{Path, PathBuf};
use stow_core::model::{ItemKind, ShelfItem};

/// Strips EXIF / GPS / XMP / IPTC / comment metadata from every eligible image
/// in `paths`, writing cleaned copies into `output_dir`.
pub fn strip_metadata_batch(
    paths: &[PathBuf],
    output_dir: &Path,
) -> Result<Vec<PathBuf>, ActionError> {
    let eligible: Vec<&PathBuf> = paths
        .iter()
        .filter(|p| p.is_file() && ShelfItem::classify_path(p) == ItemKind::Image)
        .collect();

    if eligible.is_empty() {
        return Err(ActionError::NoEligibleItems);
    }

    let mut outputs = Vec::with_capacity(eligible.len());
    for src in eligible {
        outputs.push(strip_single_image(src, output_dir)?);
    }
    Ok(outputs)
}

/// Strips metadata from a single image file into `output_dir`.
pub fn strip_single_image(src: &Path, output_dir: &Path) -> Result<PathBuf, ActionError> {
    let raw = std::fs::read(src)?;
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("image");
    let clean_stem = format!("{stem}-clean");

    // Detect container format by magic bytes first, then fall back to extension.
    if is_jpeg(&raw) {
        let cleaned = strip_jpeg_lossless(&raw)?;
        let out_ext = if ext == "jpeg" { "jpeg" } else { "jpg" };
        let out_path = unique_output_path(output_dir, &clean_stem, out_ext)?;
        std::fs::write(&out_path, cleaned)?;
        return Ok(out_path);
    }

    if is_png(&raw) {
        let cleaned = strip_png_lossless(&raw)?;
        let out_path = unique_output_path(output_dir, &clean_stem, "png")?;
        std::fs::write(&out_path, cleaned)?;
        return Ok(out_path);
    }

    if is_webp(&raw) {
        let cleaned = strip_webp_lossless(&raw)?;
        let out_path = unique_output_path(output_dir, &clean_stem, "webp")?;
        std::fs::write(&out_path, cleaned)?;
        return Ok(out_path);
    }

    // Fallback for BMP, GIF, TIFF, etc.: clean decode + re-encode drops metadata.
    let reader = ImageReader::open(src)?.with_guessed_format()?;
    let format = reader.format().unwrap_or(ImageFormat::Png);
    let img = reader
        .decode()
        .map_err(|e| ActionError::Failed(format!("Failed to decode {}: {e}", src.display())))?;

    let (target_format, target_ext) = match format {
        ImageFormat::Bmp => (ImageFormat::Bmp, "bmp"),
        ImageFormat::Gif => (ImageFormat::Gif, "gif"),
        ImageFormat::Tiff => (ImageFormat::Tiff, "tiff"),
        ImageFormat::Jpeg => (ImageFormat::Jpeg, "jpg"),
        ImageFormat::WebP => (ImageFormat::WebP, "webp"),
        _ => (ImageFormat::Png, "png"),
    };

    let out_path = unique_output_path(output_dir, &clean_stem, target_ext)?;
    img.save_with_format(&out_path, target_format)
        .map_err(|e| {
            ActionError::Failed(format!("Failed to re-encode {}: {e}", out_path.display()))
        })?;
    Ok(out_path)
}

fn is_jpeg(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xD8
}

fn is_png(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
}

fn is_webp(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP"
}

fn strip_jpeg_lossless(raw: &[u8]) -> Result<Vec<u8>, ActionError> {
    let mut jpeg = Jpeg::from_bytes(Bytes::copy_from_slice(raw))
        .map_err(|e| ActionError::Failed(format!("Invalid JPEG structure: {e}")))?;

    // Remove EXIF/GPS/XMP (APP1), Picture Info/Ducky (APP12), IPTC/Photoshop (APP13),
    // and JPEG comments (COM), while preserving quantization/Huffman tables, pixel
    // scan data, JFIF (APP0), ICC color profiles (APP2), and Adobe transform (APP14).
    jpeg.set_exif(None);
    jpeg.segments_mut().retain(|seg| {
        !matches!(
            seg.marker(),
            markers::APP1 | markers::APP12 | markers::APP13 | markers::COM
        )
    });

    let mut out = Vec::with_capacity(raw.len());
    jpeg.encoder()
        .write_to(&mut out)
        .map_err(|e| ActionError::Failed(format!("Failed writing cleaned JPEG: {e}")))?;
    Ok(out)
}

fn strip_png_lossless(raw: &[u8]) -> Result<Vec<u8>, ActionError> {
    let mut png = Png::from_bytes(Bytes::copy_from_slice(raw))
        .map_err(|e| ActionError::Failed(format!("Invalid PNG structure: {e}")))?;

    // Remove eXIf, textual metadata (tEXt/zTXt/iTXt — including XMP), and timestamp (tIME).
    png.set_exif(None);
    png.chunks_mut().retain(|chunk| {
        !matches!(
            &chunk.kind(),
            b"eXIf" | b"tEXt" | b"zTXt" | b"iTXt" | b"tIME"
        )
    });

    let mut out = Vec::with_capacity(raw.len());
    png.encoder()
        .write_to(&mut out)
        .map_err(|e| ActionError::Failed(format!("Failed writing cleaned PNG: {e}")))?;
    Ok(out)
}

fn strip_webp_lossless(raw: &[u8]) -> Result<Vec<u8>, ActionError> {
    let mut webp = WebP::from_bytes(Bytes::copy_from_slice(raw))
        .map_err(|e| ActionError::Failed(format!("Invalid WebP structure: {e}")))?;

    // Remove EXIF and XMP metadata chunks without re-encoding image frames.
    // `set_exif(None)` updates the VP8X EXIF flag; we also remove any XMP chunk
    // and clear the VP8X XMP flag bit (0x04) if present.
    webp.set_exif(None);
    webp.remove_chunks_by_id(*b"EXIF");
    webp.remove_chunks_by_id(*b"XMP ");

    for chunk in webp.chunks_mut() {
        if chunk.id() == *b"VP8X" {
            if let Some(data) = chunk.content().data() {
                if !data.is_empty() && (data[0] & (0x08 | 0x04)) != 0 {
                    let mut updated = data.to_vec();
                    updated[0] &= !(0x08 | 0x04);
                    *chunk = img_parts::riff::RiffChunk::new(
                        *b"VP8X",
                        img_parts::riff::RiffContent::Data(Bytes::from(updated)),
                    );
                }
            }
        }
    }

    let mut out = Vec::with_capacity(raw.len());
    webp.encoder()
        .write_to(&mut out)
        .map_err(|e| ActionError::Failed(format!("Failed writing cleaned WebP: {e}")))?;
    Ok(out)
}
