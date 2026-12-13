//! Local image compression (batch optimize / resize large images to compact JPEG)
//! via pure-Rust `image`.

use crate::{unique_output_path, ActionError};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, Rgb, RgbImage};
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use stow_core::model::{ItemKind, ShelfItem};

/// Maximum dimension (longest edge in pixels) preserved during quick compression.
const MAX_DIMENSION: u32 = 2048;
/// Balanced JPEG quality (high visual fidelity with major file-size reduction).
const JPEG_QUALITY: u8 = 80;

/// Compresses every image in `paths` into an optimized JPEG written inside `output_dir`.
pub fn compress_images(paths: &[PathBuf], output_dir: &Path) -> Result<Vec<PathBuf>, ActionError> {
    let image_paths: Vec<&PathBuf> = paths
        .iter()
        .filter(|p| p.is_file() && ShelfItem::classify_path(p) == ItemKind::Image)
        .collect();

    if image_paths.is_empty() {
        return Err(ActionError::NoEligibleItems);
    }

    let mut outputs = Vec::with_capacity(image_paths.len());

    for src in image_paths {
        let img = image::open(src)
            .map_err(|e| ActionError::Failed(format!("Failed to decode {}: {e}", src.display())))?;

        let resized = downscale_if_needed(img, MAX_DIMENSION);
        let rgb = flatten_to_rgb(&resized);

        let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("image");
        let out_path = unique_output_path(output_dir, &format!("{stem}-compressed"), "jpg")?;

        let file = File::create(&out_path)?;
        let mut writer = BufWriter::new(file);
        let mut encoder = JpegEncoder::new_with_quality(&mut writer, JPEG_QUALITY);
        encoder
            .encode_image(&rgb)
            .map_err(|e| ActionError::Failed(format!("JPEG compression failed: {e}")))?;

        outputs.push(out_path);
    }

    Ok(outputs)
}

/// Downscales `img` preserving aspect ratio only if its longest edge exceeds `max_dim`.
fn downscale_if_needed(img: DynamicImage, max_dim: u32) -> DynamicImage {
    let (w, h) = (img.width(), img.height());
    if w <= max_dim && h <= max_dim {
        return img;
    }
    img.resize(max_dim, max_dim, FilterType::Lanczos3)
}

/// Flattens RGBA transparency over a clean white background for JPEG encoding.
pub(crate) fn flatten_to_rgb(img: &DynamicImage) -> RgbImage {
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut out = RgbImage::new(w, h);
    for (x, y, px) in rgba.enumerate_pixels() {
        let a = px[3] as u16;
        if a == 255 {
            out.put_pixel(x, y, Rgb([px[0], px[1], px[2]]));
        } else {
            let inv = 255 - a;
            let r = ((px[0] as u16 * a + 255 * inv + 127) / 255) as u8;
            let g = ((px[1] as u16 * a + 255 * inv + 127) / 255) as u8;
            let b = ((px[2] as u16 * a + 255 * inv + 127) / 255) as u8;
            out.put_pixel(x, y, Rgb([r, g, b]));
        }
    }
    out
}
