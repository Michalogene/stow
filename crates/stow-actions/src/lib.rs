//! Platform-agnostic local quick actions (ZIP compression, image compression,
//! Images-to-PDF, WebP conversion, lossless EXIF stripping, PDF merging) and
//! background job execution.

pub mod compress_action;
pub mod exif_action;
pub mod pdf_action;
pub mod webp_action;
pub mod worker;
pub mod zip_action;

use std::path::{Path, PathBuf};
use thiserror::Error;

/// Errors produced by local quick actions.
#[derive(Debug, Error)]
pub enum ActionError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("No eligible items for this action")]
    NoEligibleItems,
    #[error("Action failed: {0}")]
    Failed(String),
}

/// Sanitizes a filename stem so it is safe on Windows filesystems.
pub(crate) fn sanitize_stem(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "stow-output".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Allocates a non-colliding output file path inside `output_dir`.
pub(crate) fn unique_output_path(
    output_dir: &Path,
    stem: &str,
    ext: &str,
) -> Result<PathBuf, ActionError> {
    std::fs::create_dir_all(output_dir)?;
    let safe_stem = sanitize_stem(stem);
    let clean_ext = ext.trim_start_matches('.');
    let candidate = if clean_ext.is_empty() {
        output_dir.join(&safe_stem)
    } else {
        output_dir.join(format!("{safe_stem}.{clean_ext}"))
    };
    if !candidate.exists() {
        return Ok(candidate);
    }

    for idx in 1..10_000u32 {
        let numbered = if clean_ext.is_empty() {
            output_dir.join(format!("{safe_stem}-{idx}"))
        } else {
            output_dir.join(format!("{safe_stem}-{idx}.{clean_ext}"))
        };
        if !numbered.exists() {
            return Ok(numbered);
        }
    }

    Err(ActionError::Failed(
        "Could not allocate unique output filename".to_owned(),
    ))
}
