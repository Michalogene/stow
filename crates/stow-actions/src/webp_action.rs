//! Batch local image conversion to WebP (pure Rust via `image`).

use crate::{unique_output_path, ActionError};
use image::{DynamicImage, ImageFormat, ImageReader};
use std::path::{Path, PathBuf};
use stow_core::model::{ItemKind, ShelfItem};

/// Converts all eligible image files in `paths` (PNG, JPEG, BMP, GIF, TIFF, WebP)
/// into `.webp` files inside `output_dir`.
pub fn convert_images_to_webp(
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
        let decoded = ImageReader::open(src)?
            .with_guessed_format()?
            .decode()
            .map_err(|e| ActionError::Failed(format!("Failed to decode {}: {e}", src.display())))?;

        // Ensure pixel format is directly supported by pure-Rust WebP encoder (RGB8 / RGBA8).
        let normalized = if decoded.color().has_alpha() {
            DynamicImage::ImageRgba8(decoded.to_rgba8())
        } else {
            DynamicImage::ImageRgb8(decoded.to_rgb8())
        };

        let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("image");
        let out_path = unique_output_path(output_dir, stem, "webp")?;

        normalized
            .save_with_format(&out_path, ImageFormat::WebP)
            .map_err(|e| {
                ActionError::Failed(format!("Failed to encode WebP {}: {e}", out_path.display()))
            })?;

        outputs.push(out_path);
    }

    Ok(outputs)
}

/// Converts all eligible image files in `paths` into `.png` files inside `output_dir`.
pub fn convert_images_to_png(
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
        let decoded = ImageReader::open(src)?
            .with_guessed_format()?
            .decode()
            .map_err(|e| ActionError::Failed(format!("Failed to decode {}: {e}", src.display())))?;

        let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("image");
        let out_path = unique_output_path(output_dir, stem, "png")?;

        decoded
            .save_with_format(&out_path, ImageFormat::Png)
            .map_err(|e| {
                ActionError::Failed(format!("Failed to encode PNG {}: {e}", out_path.display()))
            })?;

        outputs.push(out_path);
    }

    Ok(outputs)
}
