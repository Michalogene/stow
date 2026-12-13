//! Recursive local ZIP compression (Deflate) for staged files and folders.

use crate::{unique_output_path, ActionError};
use std::collections::HashSet;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

/// Compresses all existing files and directories in `paths` into a single
/// Deflate `.zip` archive inside `output_dir`.
pub fn compress_to_zip(paths: &[PathBuf], output_dir: &Path) -> Result<PathBuf, ActionError> {
    let existing: Vec<&PathBuf> = paths.iter().filter(|p| p.exists()).collect();
    if existing.is_empty() {
        return Err(ActionError::NoEligibleItems);
    }

    let archive_stem = if existing.len() == 1 {
        existing[0]
            .file_stem()
            .or_else(|| existing[0].file_name())
            .and_then(|s| s.to_str())
            .unwrap_or("stow-archive")
            .to_owned()
    } else {
        format!("stow-archive-{}-items", existing.len())
    };

    let zip_path = unique_output_path(output_dir, &archive_stem, "zip")?;
    let file = File::create(&zip_path)?;
    let mut writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .unix_permissions(0o644);
    let dir_options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .unix_permissions(0o755);

    let mut used_roots = HashSet::new();

    for src in existing {
        let base_name = src
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("item")
            .to_owned();
        let root_name = deduplicate_root(&base_name, &mut used_roots);

        if src.is_dir() {
            add_directory_recursive(&mut writer, src, &root_name, options, dir_options)?;
        } else if src.is_file() {
            add_file(&mut writer, src, &root_name, options)?;
        }
    }

    writer
        .finish()
        .map_err(|e| ActionError::Failed(format!("ZIP finalization failed: {e}")))?;

    Ok(zip_path)
}

fn deduplicate_root(name: &str, used: &mut HashSet<String>) -> String {
    let lower = name.to_ascii_lowercase();
    if used.insert(lower) {
        return name.to_owned();
    }

    let path = Path::new(name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let ext = path.extension().and_then(|s| s.to_str());

    for idx in 1..10_000u32 {
        let candidate = match ext {
            Some(ext) => format!("{stem}-{idx}.{ext}"),
            None => format!("{stem}-{idx}"),
        };
        if used.insert(candidate.to_ascii_lowercase()) {
            return candidate;
        }
    }
    name.to_owned()
}

fn add_file(
    writer: &mut ZipWriter<File>,
    src: &Path,
    zip_entry_name: &str,
    options: SimpleFileOptions,
) -> Result<(), ActionError> {
    writer
        .start_file(zip_entry_name, options)
        .map_err(|e| ActionError::Failed(format!("ZIP start_file failed: {e}")))?;
    let mut input = File::open(src)?;
    io::copy(&mut input, writer)?;
    Ok(())
}

fn add_directory_recursive(
    writer: &mut ZipWriter<File>,
    dir: &Path,
    prefix: &str,
    file_options: SimpleFileOptions,
    dir_options: SimpleFileOptions,
) -> Result<(), ActionError> {
    let dir_entry = format!("{prefix}/");
    writer
        .add_directory(&dir_entry, dir_options)
        .map_err(|e| ActionError::Failed(format!("ZIP add_directory failed: {e}")))?;

    let mut entries: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        entries.push(entry?.path());
    }
    entries.sort();

    for path in entries {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let entry_name = format!("{prefix}/{name}");
        if path.is_dir() {
            add_directory_recursive(writer, &path, &entry_name, file_options, dir_options)?;
        } else if path.is_file() {
            add_file(writer, &path, &entry_name, file_options)?;
        }
    }

    Ok(())
}
