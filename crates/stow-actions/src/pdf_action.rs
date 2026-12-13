//! Local PDF merging (2+ PDF documents -> 1 valid PDF) via pure-Rust `lopdf`.

use crate::{unique_output_path, ActionError};
use lopdf::{Dictionary, Document, Object, ObjectId};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use stow_core::model::{ItemKind, ShelfItem};

/// Merges 2 or more PDF files in `paths` (in order) into a single valid PDF
/// written inside `output_dir`.
pub fn merge_pdfs(paths: &[PathBuf], output_dir: &Path) -> Result<PathBuf, ActionError> {
    let pdf_paths: Vec<&PathBuf> = paths
        .iter()
        .filter(|p| p.is_file() && ShelfItem::classify_path(p) == ItemKind::Pdf)
        .collect();

    if pdf_paths.len() < 2 {
        return Err(ActionError::NoEligibleItems);
    }

    let mut max_id: u32 = 1;
    let mut ordered_page_ids: Vec<ObjectId> = Vec::new();
    let mut documents_pages: BTreeMap<ObjectId, Object> = BTreeMap::new();
    let mut documents_objects: BTreeMap<ObjectId, Object> = BTreeMap::new();
    let mut target_version = "1.5".to_owned();

    for path in &pdf_paths {
        let mut doc = Document::load(path).map_err(|e| {
            ActionError::Failed(format!("Failed to load PDF {}: {e}", path.display()))
        })?;

        if doc.version > target_version {
            target_version = doc.version.clone();
        }

        // Materialize inherited attributes (`/Resources`, `/MediaBox`, `/CropBox`, `/Rotate`)
        // directly onto each page before discarding the source `/Pages` tree.
        let page_map = doc.get_pages();
        for &page_id in page_map.values() {
            materialize_inherited_page_attrs(&mut doc, page_id);
        }

        doc.renumber_objects_with(max_id);
        max_id = doc.max_id + 1;

        for (_, page_id) in doc.get_pages() {
            if let Ok(page_obj) = doc.get_object(page_id) {
                ordered_page_ids.push(page_id);
                documents_pages.insert(page_id, page_obj.to_owned());
            }
        }

        documents_objects.extend(doc.objects);
    }

    if ordered_page_ids.is_empty() {
        return Err(ActionError::Failed(
            "Input PDFs contained zero pages".to_owned(),
        ));
    }

    let mut merged = Document::with_version(target_version);
    merged.max_id = max_id;

    // Copy all non-Catalog, non-Pages objects into the merged document.
    for (object_id, object) in documents_objects {
        match object.type_name().unwrap_or("") {
            "Catalog" | "Pages" => {
                // Replaced by the unified merged catalog and root Pages node below.
            }
            "Page" => {
                // Inserted explicitly from `documents_pages` with updated `/Parent`.
            }
            "Outlines" | "Outline" => {
                // Skip source bookmarks that may reference old catalog trees.
            }
            _ => {
                merged.objects.insert(object_id, object);
            }
        }
    }

    let pages_id = merged.new_object_id();
    let catalog_id = merged.new_object_id();

    let kids: Vec<Object> = ordered_page_ids
        .iter()
        .map(|&id| Object::Reference(id))
        .collect();

    for &page_id in &ordered_page_ids {
        if let Some(mut page_obj) = documents_pages.remove(&page_id) {
            if let Ok(dict) = page_obj.as_dict_mut() {
                dict.set("Parent", Object::Reference(pages_id));
            }
            merged.objects.insert(page_id, page_obj);
        }
    }

    let mut pages_dict = Dictionary::new();
    pages_dict.set("Type", Object::Name(b"Pages".to_vec()));
    pages_dict.set("Count", Object::Integer(ordered_page_ids.len() as i64));
    pages_dict.set("Kids", Object::Array(kids));
    merged
        .objects
        .insert(pages_id, Object::Dictionary(pages_dict));

    let mut catalog_dict = Dictionary::new();
    catalog_dict.set("Type", Object::Name(b"Catalog".to_vec()));
    catalog_dict.set("Pages", Object::Reference(pages_id));
    merged
        .objects
        .insert(catalog_id, Object::Dictionary(catalog_dict));

    merged.trailer.set("Root", Object::Reference(catalog_id));
    merged.renumber_objects();
    merged.adjust_zero_pages();

    let out_path = unique_output_path(output_dir, "merged", "pdf")?;
    merged
        .save(&out_path)
        .map_err(|e| ActionError::Failed(format!("Failed to save merged PDF: {e}")))?;

    Ok(out_path)
}

/// Copies inheritable PDF page attributes from ancestor `/Pages` nodes down to
/// `page_id` so the page remains self-contained after re-parenting.
fn materialize_inherited_page_attrs(doc: &mut Document, page_id: ObjectId) {
    const INHERITABLE: &[&[u8]] = &[b"Resources", b"MediaBox", b"CropBox", b"Rotate"];

    let mut missing: Vec<(&[u8], Object)> = Vec::new();
    let Ok(page_dict) = doc.get_dictionary(page_id) else {
        return;
    };

    for &key in INHERITABLE {
        if page_dict.has(key) {
            continue;
        }
        // Walk up `/Parent` chain to locate an inherited value.
        let mut cursor = page_dict.get(b"Parent").and_then(Object::as_reference).ok();
        let mut depth = 0;
        while let Some(parent_id) = cursor {
            depth += 1;
            if depth > 32 {
                break;
            }
            let Ok(parent_dict) = doc.get_dictionary(parent_id) else {
                break;
            };
            if let Ok(val) = parent_dict.get(key) {
                missing.push((key, val.to_owned()));
                break;
            }
            cursor = parent_dict
                .get(b"Parent")
                .and_then(Object::as_reference)
                .ok();
        }
    }

    if !missing.is_empty() {
        if let Ok(page_dict) = doc.get_dictionary_mut(page_id) {
            for (key, val) in missing {
                page_dict.set(key, val);
            }
        }
    }
}
