use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Unique identifier for an item currently staged on the shelf.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ItemId(pub u64);

/// Classification of a staged shelf item, used for thumbnails and contextual actions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemKind {
    /// A regular file on disk.
    File,
    /// A directory on disk.
    Folder,
    /// An image file on disk (PNG, JPEG, WebP, BMP, GIF, TIFF, etc.).
    Image,
    /// A PDF document on disk.
    Pdf,
    /// A plain-text snippet (not backed by a user file unless exported).
    TextSnippet,
}

/// A single item held on the floating shelf.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShelfItem {
    pub id: ItemId,
    pub kind: ItemKind,
    /// Display title (file name or truncated text preview).
    pub label: String,
    /// File system path if backed by a file or folder.
    pub path: Option<PathBuf>,
    /// Inline text content for text snippets.
    pub text_content: Option<String>,
    /// Size in bytes (files) or UTF-8 byte length (text).
    pub byte_size: u64,
    /// True if this item was materialized by Stow in its managed temp directory.
    pub is_temp: bool,
}

impl ShelfItem {
    /// Classifies a path by metadata and extension.
    pub fn classify_path(path: &std::path::Path) -> ItemKind {
        if path.is_dir() {
            return ItemKind::Folder;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        match ext.as_deref() {
            Some("png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" | "tif" | "tiff") => {
                ItemKind::Image
            }
            Some("pdf") => ItemKind::Pdf,
            _ => ItemKind::File,
        }
    }
}

/// Core in-memory shelf collection.
#[derive(Debug, Default, Clone)]
pub struct ShelfState {
    next_id: u64,
    items: Vec<ShelfItem>,
}

impl ShelfState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn items(&self) -> &[ShelfItem] {
        &self.items
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Adds a filesystem path to the shelf (deduplicating identical existing paths).
    pub fn add_path(&mut self, path: PathBuf, is_temp: bool) -> ItemId {
        if let Some(existing) = self
            .items
            .iter()
            .find(|item| item.path.as_deref() == Some(path.as_path()))
        {
            return existing.id;
        }

        let id = self.alloc_id();
        let kind = ShelfItem::classify_path(&path);
        let label = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| path.display().to_string());
        let byte_size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);

        self.items.push(ShelfItem {
            id,
            kind,
            label,
            path: Some(path),
            text_content: None,
            byte_size,
            is_temp,
        });
        id
    }

    /// Adds a plain text snippet to the shelf.
    pub fn add_text(&mut self, content: String) -> ItemId {
        let id = self.alloc_id();
        let trimmed = content.trim();
        let first_line = trimmed.lines().next().unwrap_or("Text snippet");
        let label = if first_line.chars().count() > 40 {
            let truncated: String = first_line.chars().take(39).collect();
            format!("{truncated}…")
        } else {
            first_line.to_owned()
        };
        let byte_size = content.len() as u64;

        self.items.push(ShelfItem {
            id,
            kind: ItemKind::TextSnippet,
            label,
            path: None,
            text_content: Some(content),
            byte_size,
            is_temp: false,
        });
        id
    }

    pub fn remove(&mut self, id: ItemId) -> Option<ShelfItem> {
        let idx = self.items.iter().position(|item| item.id == id)?;
        Some(self.items.remove(idx))
    }

    pub fn clear(&mut self) -> Vec<ShelfItem> {
        std::mem::take(&mut self.items)
    }

    /// Reorders an item from `from_index` to `to_index` (preserving item IDs).
    /// Returns `true` if the order actually changed.
    pub fn move_item(&mut self, from_index: usize, to_index: usize) -> bool {
        if from_index >= self.items.len() || to_index >= self.items.len() || from_index == to_index
        {
            return false;
        }
        let item = self.items.remove(from_index);
        self.items.insert(to_index, item);
        true
    }

    /// Restores previously cleared items (used for Undo Clear), keeping `next_id`
    /// strictly above any restored item ID to prevent collisions.
    pub fn restore_items(&mut self, items: Vec<ShelfItem>) {
        if let Some(max_id) = items.iter().map(|i| i.id.0).max() {
            if max_id >= self.next_id {
                self.next_id = max_id;
            }
        }
        for item in items {
            if let Some(path) = &item.path {
                if self
                    .items
                    .iter()
                    .any(|existing| existing.path.as_deref() == Some(path.as_path()))
                {
                    continue;
                }
            }
            self.items.push(item);
        }
    }

    fn alloc_id(&mut self) -> ItemId {
        self.next_id += 1;
        ItemId(self.next_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedupes_identical_paths_and_classifies_extensions() {
        let mut shelf = ShelfState::new();
        let id1 = shelf.add_path(PathBuf::from("photo.JPG"), false);
        let id2 = shelf.add_path(PathBuf::from("photo.JPG"), false);
        let id3 = shelf.add_path(PathBuf::from("doc.pdf"), false);

        assert_eq!(id1, id2);
        assert_eq!(shelf.len(), 2);
        assert_eq!(shelf.items()[0].kind, ItemKind::Image);
        assert_eq!(shelf.items()[1].kind, ItemKind::Pdf);
        assert_ne!(id1, id3);
    }

    #[test]
    fn truncates_long_text_snippet_labels() {
        let mut shelf = ShelfState::new();
        let long = "a".repeat(60);
        shelf.add_text(long);
        assert_eq!(shelf.items()[0].kind, ItemKind::TextSnippet);
        assert!(shelf.items()[0].label.ends_with('…'));
        assert_eq!(shelf.items()[0].label.chars().count(), 40);
    }

    #[test]
    fn move_item_reorders_and_restore_items_recovers_cleared_stack() {
        let mut shelf = ShelfState::new();
        let a = shelf.add_path(PathBuf::from("a.pdf"), false);
        let b = shelf.add_path(PathBuf::from("b.pdf"), false);
        let c = shelf.add_path(PathBuf::from("c.pdf"), false);

        assert!(shelf.move_item(2, 0));
        let ids: Vec<_> = shelf.items().iter().map(|i| i.id).collect();
        assert_eq!(ids, vec![c, a, b]);
        assert!(!shelf.move_item(1, 1));
        assert!(!shelf.move_item(5, 0));

        let cleared = shelf.clear();
        assert!(shelf.is_empty());
        shelf.restore_items(cleared);
        let restored_ids: Vec<_> = shelf.items().iter().map(|i| i.id).collect();
        assert_eq!(restored_ids, vec![c, a, b]);
    }
}
