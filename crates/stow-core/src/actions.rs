use crate::model::{ItemKind, ShelfItem};

/// Local quick actions available contextually for the current shelf contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QuickAction {
    /// Compress all file/folder items into a single `.zip` archive.
    CompressZip,
    /// Compress / optimize image items to smaller JPEG files.
    CompressImages,
    /// Convert 1 or more image items into a single multi-page PDF document.
    ImagesToPdf,
    /// Batch convert image items to WebP format.
    ConvertToWebp,
    /// Batch convert WebP image items to PNG format.
    ConvertToPng,
    /// Strip EXIF / GPS / XMP metadata from image items.
    StripExif,
    /// Merge 2 or more PDF documents into a single PDF.
    MergePdfs,
    /// Copy file paths or text snippet content to the clipboard.
    CopyToClipboard,
}

impl QuickAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::CompressZip => "Compress to ZIP",
            Self::CompressImages => "Compress images",
            Self::ImagesToPdf => "Images to PDF",
            Self::ConvertToWebp => "Convert to WebP",
            Self::ConvertToPng => "Convert to PNG",
            Self::StripExif => "Strip EXIF",
            Self::MergePdfs => "Merge PDFs",
            Self::CopyToClipboard => "Copy",
        }
    }
}

/// Computes the ordered list of contextual quick actions relevant to `items`.
pub fn available_actions(items: &[ShelfItem]) -> Vec<QuickAction> {
    if items.is_empty() {
        return Vec::new();
    }

    let mut actions = Vec::new();
    let has_fs_items = items.iter().any(|i| i.path.is_some());
    let image_count = items.iter().filter(|i| i.kind == ItemKind::Image).count();
    let has_webp = items.iter().any(|i| {
        i.path
            .as_deref()
            .and_then(|p| p.extension())
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("webp"))
    });
    let pdf_count = items.iter().filter(|i| i.kind == ItemKind::Pdf).count();

    if has_fs_items {
        actions.push(QuickAction::CompressZip);
    }
    if image_count >= 1 {
        actions.push(QuickAction::CompressImages);
        actions.push(QuickAction::ImagesToPdf);
        if has_webp {
            actions.push(QuickAction::ConvertToPng);
        } else {
            actions.push(QuickAction::ConvertToWebp);
        }
        actions.push(QuickAction::StripExif);
    }
    if pdf_count >= 2 {
        actions.push(QuickAction::MergePdfs);
    }
    actions.push(QuickAction::CopyToClipboard);

    actions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ShelfState;
    use std::path::PathBuf;

    #[test]
    fn text_only_shows_copy_action() {
        let mut shelf = ShelfState::new();
        shelf.add_text("hello world".into());
        assert_eq!(
            available_actions(shelf.items()),
            vec![QuickAction::CopyToClipboard]
        );
    }

    #[test]
    fn single_pdf_does_not_show_merge() {
        let mut shelf = ShelfState::new();
        shelf.add_path(PathBuf::from("a.pdf"), false);
        let actions = available_actions(shelf.items());
        assert!(actions.contains(&QuickAction::CompressZip));
        assert!(!actions.contains(&QuickAction::MergePdfs));
    }

    #[test]
    fn two_pdfs_enable_merge() {
        let mut shelf = ShelfState::new();
        shelf.add_path(PathBuf::from("a.pdf"), false);
        shelf.add_path(PathBuf::from("b.pdf"), false);
        let actions = available_actions(shelf.items());
        assert!(actions.contains(&QuickAction::MergePdfs));
    }

    #[test]
    fn images_enable_compress_pdf_webp_and_exif() {
        let mut shelf = ShelfState::new();
        shelf.add_path(PathBuf::from("cat.png"), false);
        let actions = available_actions(shelf.items());
        assert!(actions.contains(&QuickAction::CompressImages));
        assert!(actions.contains(&QuickAction::ImagesToPdf));
        assert!(actions.contains(&QuickAction::ConvertToWebp));
        assert!(actions.contains(&QuickAction::StripExif));
        assert!(actions.contains(&QuickAction::CompressZip));
    }
}
