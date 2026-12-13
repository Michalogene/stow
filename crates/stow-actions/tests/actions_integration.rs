//! Integration tests for `stow-actions` using on-the-fly generated fixtures.

use image::{ImageBuffer, ImageFormat, Rgb, Rgba};
use img_parts::jpeg::{markers, Jpeg, JpegSegment};
use img_parts::png::{Png, PngChunk};
use img_parts::webp::WebP;
use img_parts::{Bytes, ImageEXIF};
use lopdf::{content::Content, content::Operation, dictionary, Document, Object, Stream};
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use stow_actions::compress_action::compress_images;
use stow_actions::exif_action::strip_metadata_batch;
use stow_actions::pdf_action::{images_to_pdf, merge_pdfs};
use stow_actions::webp_action::{convert_images_to_png, convert_images_to_webp};
use stow_actions::worker::{ActionEvent, ActionWorker};
use stow_actions::zip_action::compress_to_zip;
use stow_actions::ActionError;
use stow_core::actions::QuickAction;
use stow_core::temp::TempWorkspace;

fn make_rgb_image(w: u32, h: u32) -> ImageBuffer<Rgb<u8>, Vec<u8>> {
    ImageBuffer::from_fn(w, h, |x, y| {
        Rgb([(x * 17) as u8, (y * 29) as u8, ((x + y) * 11) as u8])
    })
}

fn make_rgba_image(w: u32, h: u32) -> ImageBuffer<Rgba<u8>, Vec<u8>> {
    ImageBuffer::from_fn(w, h, |x, y| {
        Rgba([
            (x * 13) as u8,
            (y * 23) as u8,
            180,
            if (x + y) % 2 == 0 { 255 } else { 128 },
        ])
    })
}

/// Builds a valid multi-page PDF document with `page_count` distinct pages.
fn create_fixture_pdf(path: &Path, page_count: usize, tag: &str) {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! {
            "F1" => font_id,
        },
    });

    let mut kids = Vec::with_capacity(page_count);
    for idx in 0..page_count {
        let content = Content {
            operations: vec![
                Operation::new("BT", vec![]),
                Operation::new("Tf", vec!["F1".into(), 14.into()]),
                Operation::new("Td", vec![72.into(), 720.into()]),
                Operation::new(
                    "Tj",
                    vec![Object::string_literal(format!("{tag} page {}", idx + 1))],
                ),
                Operation::new("ET", vec![]),
            ],
        };
        let content_id = doc.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => resources_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        });
        kids.push(Object::Reference(page_id));
    }

    let pages = dictionary! {
        "Type" => "Pages",
        "Kids" => kids,
        "Count" => page_count as i64,
    };
    doc.objects.insert(pages_id, Object::Dictionary(pages));

    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc.save(path).expect("save fixture PDF");
}

#[test]
fn zip_compresses_files_and_recursive_directories() {
    let ws = TempWorkspace::new_system().expect("temp workspace");
    let src_dir = ws.session_dir().join("inputs");
    let out_dir = ws.session_dir().join("outputs");
    let nested = src_dir.join("project").join("sub");
    let empty_sub = src_dir.join("project").join("empty_dir");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::create_dir_all(&empty_sub).unwrap();

    let top_file = src_dir.join("readme.txt");
    let nested_file = nested.join("notes.md");
    std::fs::write(&top_file, b"Hello Stow ZIP!").unwrap();
    std::fs::write(&nested_file, b"# Nested content\nLine 2").unwrap();

    let zip_path = compress_to_zip(&[top_file, src_dir.join("project")], &out_dir)
        .expect("compress_to_zip succeeds");
    assert!(zip_path.exists());
    assert_eq!(zip_path.extension().and_then(|e| e.to_str()), Some("zip"));

    let file = File::open(&zip_path).expect("open zip");
    let mut archive = zip::ZipArchive::new(file).expect("parse zip");
    let mut contents = HashMap::new();
    let mut names = Vec::new();
    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx).unwrap();
        let name = entry.name().to_owned();
        names.push(name.clone());
        if !entry.is_dir() {
            let mut buf = Vec::new();
            entry.read_to_end(&mut buf).unwrap();
            contents.insert(name, buf);
        }
    }

    assert_eq!(
        contents.get("readme.txt").map(Vec::as_slice),
        Some(b"Hello Stow ZIP!".as_slice())
    );
    assert_eq!(
        contents.get("project/sub/notes.md").map(Vec::as_slice),
        Some(b"# Nested content\nLine 2".as_slice())
    );
    assert!(
        names.iter().any(|n| n == "project/empty_dir/"),
        "expected empty_dir entry in {names:?}"
    );
}

#[test]
fn webp_converts_batch_of_multiple_image_formats() {
    let ws = TempWorkspace::new_system().expect("temp workspace");
    let src_dir = ws.session_dir().join("imgs");
    let out_dir = ws.session_dir().join("webp_out");
    std::fs::create_dir_all(&src_dir).unwrap();

    let png_path = src_dir.join("alpha.png");
    let jpg_path = src_dir.join("photo.jpg");
    let bmp_path = src_dir.join("bitmap.bmp");
    let gif_path = src_dir.join("anim.gif");
    let tiff_path = src_dir.join("scan.tiff");

    make_rgba_image(16, 12)
        .save_with_format(&png_path, ImageFormat::Png)
        .unwrap();
    make_rgb_image(20, 14)
        .save_with_format(&jpg_path, ImageFormat::Jpeg)
        .unwrap();
    make_rgb_image(12, 10)
        .save_with_format(&bmp_path, ImageFormat::Bmp)
        .unwrap();
    make_rgb_image(8, 8)
        .save_with_format(&gif_path, ImageFormat::Gif)
        .unwrap();
    make_rgb_image(10, 6)
        .save_with_format(&tiff_path, ImageFormat::Tiff)
        .unwrap();

    let inputs = vec![png_path, jpg_path, bmp_path, gif_path, tiff_path];
    let outputs = convert_images_to_webp(&inputs, &out_dir).expect("convert to webp");
    assert_eq!(outputs.len(), 5);

    let expected_dims = [(16, 12), (20, 14), (12, 10), (8, 8), (10, 6)];
    for (out, (ew, eh)) in outputs.iter().zip(expected_dims) {
        assert_eq!(out.extension().and_then(|e| e.to_str()), Some("webp"));
        let bytes = std::fs::read(out).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WEBP");

        let decoded = image::ImageReader::open(out)
            .unwrap()
            .with_guessed_format()
            .unwrap()
            .decode()
            .expect("WebP output must decode cleanly");
        assert_eq!((decoded.width(), decoded.height()), (ew, eh));
    }
}

#[test]
fn exif_strip_losslessly_removes_jpeg_png_and_webp_metadata() {
    let ws = TempWorkspace::new_system().expect("temp workspace");
    let src_dir = ws.session_dir().join("meta_in");
    let out_dir = ws.session_dir().join("meta_out");
    std::fs::create_dir_all(&src_dir).unwrap();

    // 1. JPEG with EXIF/GPS, XMP (APP1), IPTC (APP13), and COM comment.
    let base_jpg = src_dir.join("base.jpg");
    make_rgb_image(24, 18)
        .save_with_format(&base_jpg, ImageFormat::Jpeg)
        .unwrap();
    let mut jpeg = Jpeg::from_bytes(Bytes::from(std::fs::read(&base_jpg).unwrap())).unwrap();
    jpeg.set_exif(Some(Bytes::from_static(
        b"MM\x00*\x00\x00\x00\x08GPS_SECRET_48.8566N",
    )));
    // Insert metadata segments in the JPEG header (before SOS/image scan data).
    jpeg.segments_mut().insert(
        1,
        JpegSegment::new_with_contents(
            markers::APP1,
            Bytes::from_static(b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta>SECRET_XMP</x:xmpmeta>"),
        ),
    );
    jpeg.segments_mut().insert(
        2,
        JpegSegment::new_with_contents(
            markers::APP13,
            Bytes::from_static(b"Photoshop 3.0\0SECRET_IPTC"),
        ),
    );
    jpeg.segments_mut().insert(
        3,
        JpegSegment::new_with_contents(markers::COM, Bytes::from_static(b"SECRET_COMMENT")),
    );
    let dirty_jpg = src_dir.join("dirty.jpg");
    let mut jpg_bytes = Vec::new();
    jpeg.encoder().write_to(&mut jpg_bytes).unwrap();
    std::fs::write(&dirty_jpg, &jpg_bytes).unwrap();

    // 2. PNG with eXIf, tEXt, iTXt (XMP), and tIME chunks.
    let base_png = src_dir.join("base.png");
    make_rgba_image(16, 16)
        .save_with_format(&base_png, ImageFormat::Png)
        .unwrap();
    let mut png = Png::from_bytes(Bytes::from(std::fs::read(&base_png).unwrap())).unwrap();
    png.set_exif(Some(Bytes::from_static(
        b"MM\x00*\x00\x00\x00\x08PNG_GPS_COORDS",
    )));
    let insert_pos = png.chunks().len().saturating_sub(1);
    png.chunks_mut().insert(
        insert_pos,
        PngChunk::new(*b"tEXt", Bytes::from_static(b"Author\0SecretPerson")),
    );
    png.chunks_mut().insert(
        insert_pos,
        PngChunk::new(
            *b"iTXt",
            Bytes::from_static(b"XML:com.adobe.xmp\0\0\0\0\0<xmp>SECRET_PNG_XMP</xmp>"),
        ),
    );
    let dirty_png = src_dir.join("dirty.png");
    let mut png_bytes = Vec::new();
    png.encoder().write_to(&mut png_bytes).unwrap();
    std::fs::write(&dirty_png, &png_bytes).unwrap();

    // 3. WebP with EXIF chunk.
    let base_webp = src_dir.join("base.webp");
    make_rgb_image(14, 14)
        .save_with_format(&base_webp, ImageFormat::WebP)
        .unwrap();
    let mut webp = WebP::from_bytes(Bytes::from(std::fs::read(&base_webp).unwrap())).unwrap();
    webp.set_exif(Some(Bytes::from_static(
        b"MM\x00*\x00\x00\x00\x08WEBP_GPS_SECRET",
    )));
    let dirty_webp = src_dir.join("dirty.webp");
    let mut webp_bytes = Vec::new();
    webp.encoder().write_to(&mut webp_bytes).unwrap();
    std::fs::write(&dirty_webp, &webp_bytes).unwrap();

    // 4. Fallback format: BMP.
    let dirty_bmp = src_dir.join("plain.bmp");
    make_rgb_image(10, 10)
        .save_with_format(&dirty_bmp, ImageFormat::Bmp)
        .unwrap();

    let outputs = strip_metadata_batch(&[dirty_jpg, dirty_png, dirty_webp, dirty_bmp], &out_dir)
        .expect("strip_metadata_batch succeeds");
    assert_eq!(outputs.len(), 4);

    // Verify JPEG is clean & decodable.
    let clean_jpg_bytes = std::fs::read(&outputs[0]).unwrap();
    let clean_jpg = Jpeg::from_bytes(Bytes::copy_from_slice(&clean_jpg_bytes)).unwrap();
    assert!(clean_jpg.exif().is_none(), "JPEG EXIF must be removed");
    assert!(
        clean_jpg
            .segments()
            .iter()
            .all(|s| !matches!(s.marker(), markers::APP1 | markers::APP13 | markers::COM)),
        "JPEG APP1/APP13/COM segments must be absent"
    );
    assert!(!clean_jpg_bytes.windows(10).any(|w| w == b"GPS_SECRET"));
    assert!(!clean_jpg_bytes.windows(10).any(|w| w == b"SECRET_XMP"));
    let dec_jpg = image::load_from_memory(&clean_jpg_bytes).unwrap();
    assert_eq!((dec_jpg.width(), dec_jpg.height()), (24, 18));

    // Verify PNG is clean & decodable.
    let clean_png_bytes = std::fs::read(&outputs[1]).unwrap();
    let clean_png = Png::from_bytes(Bytes::copy_from_slice(&clean_png_bytes)).unwrap();
    assert!(clean_png.exif().is_none(), "PNG EXIF must be removed");
    assert!(
        clean_png
            .chunks()
            .iter()
            .all(|c| !matches!(&c.kind(), b"eXIf" | b"tEXt" | b"zTXt" | b"iTXt" | b"tIME")),
        "PNG metadata chunks must be absent"
    );
    assert!(!clean_png_bytes.windows(12).any(|w| w == b"SecretPerson"));
    let dec_png = image::load_from_memory(&clean_png_bytes).unwrap();
    assert_eq!((dec_png.width(), dec_png.height()), (16, 16));

    // Verify WebP is clean & decodable.
    let clean_webp_bytes = std::fs::read(&outputs[2]).unwrap();
    let clean_webp = WebP::from_bytes(Bytes::copy_from_slice(&clean_webp_bytes)).unwrap();
    assert!(clean_webp.exif().is_none(), "WebP EXIF must be removed");
    assert!(clean_webp.chunk_by_id(*b"EXIF").is_none());
    assert!(clean_webp.chunk_by_id(*b"XMP ").is_none());
    let dec_webp = image::load_from_memory(&clean_webp_bytes).unwrap();
    assert_eq!((dec_webp.width(), dec_webp.height()), (14, 14));

    // Verify BMP fallback is valid & decodable.
    let dec_bmp = image::open(&outputs[3]).unwrap();
    assert_eq!((dec_bmp.width(), dec_bmp.height()), (10, 10));
}

#[test]
fn pdf_merge_combines_multiple_pdfs_with_exact_page_count() {
    let ws = TempWorkspace::new_system().expect("temp workspace");
    let src_dir = ws.session_dir().join("pdfs");
    let out_dir = ws.session_dir().join("pdf_out");
    std::fs::create_dir_all(&src_dir).unwrap();

    let pdf_a = src_dir.join("first.pdf");
    let pdf_b = src_dir.join("second.pdf");
    let pdf_c = src_dir.join("third.pdf");
    create_fixture_pdf(&pdf_a, 2, "DocA");
    create_fixture_pdf(&pdf_b, 3, "DocB");
    create_fixture_pdf(&pdf_c, 1, "DocC");

    // Merging fewer than 2 PDFs must fail with NoEligibleItems.
    let err = merge_pdfs(std::slice::from_ref(&pdf_a), &out_dir).unwrap_err();
    assert!(matches!(err, ActionError::NoEligibleItems));

    let merged_path = merge_pdfs(&[pdf_a, pdf_b, pdf_c], &out_dir).expect("merge_pdfs succeeds");
    assert!(merged_path.exists());

    let loaded = Document::load(&merged_path).expect("merged PDF must parse cleanly");
    assert_eq!(loaded.get_pages().len(), 6);
}

#[test]
fn action_worker_executes_jobs_asynchronously_and_notifies_ui() {
    let ws = TempWorkspace::new_system().expect("temp workspace");
    let src_file = ws.session_dir().join("sample.txt");
    std::fs::write(&src_file, b"worker payload").unwrap();
    let out_dir = ws.session_dir().join("worker_out");

    let wake_count = Arc::new(AtomicUsize::new(0));
    let notify = Arc::new((Mutex::new(0usize), Condvar::new()));

    let wake_count_bg = Arc::clone(&wake_count);
    let notify_bg = Arc::clone(&notify);
    let worker = ActionWorker::spawn(out_dir, move || {
        wake_count_bg.fetch_add(1, Ordering::SeqCst);
        let (lock, cv) = &*notify_bg;
        let mut count = lock.lock().unwrap();
        *count += 1;
        cv.notify_all();
    })
    .expect("spawn worker");

    let ok_job = worker
        .submit_paths(QuickAction::CompressZip, vec![src_file])
        .expect("submit zip job");
    let fail_job = worker
        .submit_paths(
            QuickAction::MergePdfs,
            vec![PathBuf::from("nonexistent.pdf")],
        )
        .expect("submit failing pdf job");

    // Wait for all 4 events (Started + Completed for ok_job, Started + Failed for fail_job).
    let deadline = Instant::now() + Duration::from_secs(5);
    let (lock, cv) = &*notify;
    let mut guard = lock.lock().unwrap();
    while *guard < 4 {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for worker events");
        let (g, _) = cv.wait_timeout(guard, remaining).unwrap();
        guard = g;
    }
    drop(guard);

    let events = worker.drain_events();
    assert_eq!(events.len(), 4);
    assert!(wake_count.load(Ordering::SeqCst) >= 4);

    assert!(matches!(
        &events[0],
        ActionEvent::Started { id, action: QuickAction::CompressZip } if *id == ok_job
    ));
    assert!(matches!(
        &events[1],
        ActionEvent::Completed { id, action: QuickAction::CompressZip, outputs, .. }
            if *id == ok_job && outputs.len() == 1 && outputs[0].exists()
    ));
    assert!(matches!(
        &events[2],
        ActionEvent::Started { id, action: QuickAction::MergePdfs } if *id == fail_job
    ));
    assert!(matches!(
        &events[3],
        ActionEvent::Failed { id, action: QuickAction::MergePdfs, .. } if *id == fail_job
    ));
}

#[test]
fn compress_images_produces_decodable_jpegs_and_handles_alpha() {
    let ws = TempWorkspace::new_system().unwrap();
    let src_dir = ws.session_dir().join("src");
    let out_dir = ws.session_dir().join("out");
    std::fs::create_dir_all(&src_dir).unwrap();

    let png_path = src_dir.join("screenshot.png");
    make_rgba_image(64, 48)
        .save_with_format(&png_path, ImageFormat::Png)
        .unwrap();

    let outputs = compress_images(&[png_path], &out_dir).expect("compress_images succeeds");
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0].extension().and_then(|e| e.to_str()), Some("jpg"));

    let decoded = image::open(&outputs[0]).expect("compressed JPEG decodes cleanly");
    assert_eq!((decoded.width(), decoded.height()), (64, 48));
}

#[test]
fn images_to_pdf_combines_multiple_images_into_valid_multipage_pdf() {
    let ws = TempWorkspace::new_system().unwrap();
    let src_dir = ws.session_dir().join("src");
    let out_dir = ws.session_dir().join("out");
    std::fs::create_dir_all(&src_dir).unwrap();

    let img1 = src_dir.join("page1.png");
    let img2 = src_dir.join("page2.bmp");
    make_rgba_image(80, 60)
        .save_with_format(&img1, ImageFormat::Png)
        .unwrap();
    make_rgb_image(40, 90)
        .save_with_format(&img2, ImageFormat::Bmp)
        .unwrap();

    let pdf_path = images_to_pdf(&[img1, img2], &out_dir).expect("images_to_pdf succeeds");
    assert_eq!(pdf_path.extension().and_then(|e| e.to_str()), Some("pdf"));

    let loaded = Document::load(&pdf_path).expect("generated PDF parses cleanly with lopdf");
    assert_eq!(loaded.get_pages().len(), 2);
}

#[test]
fn webp_to_png_converts_staged_webp_to_valid_png() {
    let ws = TempWorkspace::new_system().unwrap();
    let src_dir = ws.session_dir().join("src");
    let out_dir = ws.session_dir().join("out");
    std::fs::create_dir_all(&src_dir).unwrap();

    let webp_path = src_dir.join("sticker.webp");
    make_rgba_image(32, 32)
        .save_with_format(&webp_path, ImageFormat::WebP)
        .unwrap();

    let outputs = convert_images_to_png(&[webp_path], &out_dir).expect("convert_images_to_png");
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0].extension().and_then(|e| e.to_str()), Some("png"));
    let decoded = image::open(&outputs[0]).expect("PNG decodes cleanly");
    assert_eq!((decoded.width(), decoded.height()), (32, 32));
}
