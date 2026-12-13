//! Asynchronous native Windows thumbnail & Shell icon loader with bounded LRU cache.
//!
//! - Images are decoded and high-quality scaled off the UI thread via **WIC**
//!   (`IWICImagingFactory` -> `IWICBitmapClipper` -> `IWICBitmapScaler` ->
//!   `GUID_WICPixelFormat32bppPBGRA`).
//! - Files, folders, and PDFs use **`IShellItemImageFactory`** with automatic
//!   fallback to **`SHGetFileInfoW`** so every item gets a crisp system icon or
//!   Shell preview without blocking the UI STA thread.
//! - Decoded pixels are stored in premultiplied 32-bit BGRA (`DXGI_FORMAT_B8G8R8A8_UNORM`,
//!   `D2D1_ALPHA_MODE_PREMULTIPLIED`), directly uploadable to Direct2D bitmaps or
//!   convertible into a 32-bit `HBITMAP` for `IDragSourceHelper`.

use crate::windows::dnd_source::DragGhostBitmap;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use stow_core::model::ItemKind;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{GENERIC_READ, HWND, LPARAM, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeMedianCut,
    WICDecodeMetadataCacheOnDemand, WICRect,
};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON,
    SHGFI_LARGEICON, SHGFI_USEFILEATTRIBUTES, SIIGBF_BIGGERSIZEOK, SIIGBF_RESIZETOFIT,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, PostMessageW, ICONINFO};

/// Default square thumbnail resolution in physical pixels (crisp up to 200% HiDPI
/// for 28–32 DIP cards and 64px drag ghost previews).
pub const DEFAULT_THUMBNAIL_SIZE: u32 = 64;

/// Default maximum number of thumbnails retained in the bounded in-memory LRU cache.
pub const DEFAULT_CACHE_CAPACITY: usize = 64;

/// Decoded premultiplied 32-bit BGRA thumbnail ready for Direct2D upload or GDI HBITMAP creation.
#[derive(Clone, PartialEq, Eq)]
pub struct ThumbnailImage {
    pub width: u32,
    pub height: u32,
    /// Row-major top-down premultiplied BGRA bytes (`width * height * 4`).
    pub bgra_premul: Vec<u8>,
}

impl std::fmt::Debug for ThumbnailImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThumbnailImage")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("bytes", &self.bgra_premul.len())
            .finish()
    }
}

impl ThumbnailImage {
    /// Creates a 32bpp top-down DIB section `HBITMAP` suitable for
    /// [`crate::windows::dnd_source::start_drag_out`].
    ///
    /// Ownership of the returned `HBITMAP` transfers to `IDragSourceHelper`
    /// when `InitializeFromBitmap` succeeds.
    pub fn to_drag_ghost_bitmap(&self) -> Option<DragGhostBitmap> {
        let w = i32::try_from(self.width).ok()?;
        let h = i32::try_from(self.height).ok()?;
        if w <= 0 || h <= 0 {
            return None;
        }
        let expected = (self.width as usize)
            .checked_mul(self.height as usize)?
            .checked_mul(4)?;
        if self.bgra_premul.len() < expected {
            return None;
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits_ptr: *mut c_void = std::ptr::null_mut();
        // SAFETY: Allocates a 32bpp top-down DIB section and copies exact pixel buffer.
        let hbitmap = unsafe {
            let bmp =
                CreateDIBSection(HDC::default(), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
                    .ok()?;
            if bits_ptr.is_null() {
                let _ = DeleteObject(bmp);
                return None;
            }
            std::ptr::copy_nonoverlapping(self.bgra_premul.as_ptr(), bits_ptr as *mut u8, expected);
            bmp
        };

        Some(DragGhostBitmap {
            hbitmap,
            width: w,
            height: h,
            offset_x: w / 2,
            offset_y: h / 2,
            color_key: 0,
        })
    }
}

/// Bounded in-memory LRU cache keyed by file path.
#[derive(Debug)]
pub struct BoundedThumbnailCache {
    capacity: usize,
    entries: HashMap<PathBuf, Option<Arc<ThumbnailImage>>>,
    order: VecDeque<PathBuf>,
}

impl BoundedThumbnailCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.entries.contains_key(path)
    }

    /// Looks up a cached thumbnail and promotes it to most-recently-used.
    pub fn get(&mut self, path: &Path) -> Option<Option<Arc<ThumbnailImage>>> {
        let val = self.entries.get(path)?.clone();
        if let Some(pos) = self.order.iter().position(|p| p == path) {
            if let Some(key) = self.order.remove(pos) {
                self.order.push_back(key);
            }
        }
        Some(val)
    }

    /// Inserts a result (or `None` negative cache entry) and evicts the oldest
    /// entry if the cache exceeds capacity.
    pub fn insert(&mut self, path: PathBuf, value: Option<Arc<ThumbnailImage>>) {
        if self.entries.contains_key(&path) {
            self.entries.insert(path.clone(), value);
            if let Some(pos) = self.order.iter().position(|p| p == &path) {
                if let Some(key) = self.order.remove(pos) {
                    self.order.push_back(key);
                }
            }
            return;
        }

        while self.entries.len() >= self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
        self.order.push_back(path.clone());
        self.entries.insert(path, value);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }
}

enum WorkerRequest {
    Load {
        path: PathBuf,
        kind: ItemKind,
        size: u32,
    },
    Shutdown,
}

type ReadyThumbnailQueue = Arc<Mutex<Vec<(PathBuf, Option<Arc<ThumbnailImage>>)>>>;

/// Non-blocking thumbnail service combining a bounded LRU cache with a
/// dedicated COM STA background thread that posts `notify_msg` to `hwnd`
/// whenever new thumbnails finish decoding.
pub struct ThumbnailService {
    cache: BoundedThumbnailCache,
    in_flight: HashSet<PathBuf>,
    tx: Option<Sender<WorkerRequest>>,
    ready: ReadyThumbnailQueue,
    worker: Option<JoinHandle<()>>,
    target_size: u32,
}

impl std::fmt::Debug for ThumbnailService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThumbnailService")
            .field("cached", &self.cache.len())
            .field("in_flight", &self.in_flight.len())
            .field("target_size", &self.target_size)
            .finish()
    }
}

impl ThumbnailService {
    /// Spawns the background WIC/Shell decoding thread targeting `hwnd` with `notify_msg`.
    pub fn new(hwnd: HWND, notify_msg: u32) -> Self {
        let (tx, rx) = mpsc::channel::<WorkerRequest>();
        let ready = Arc::new(Mutex::new(Vec::new()));
        let ready_bg = Arc::clone(&ready);
        let raw_hwnd = hwnd.0 as isize;

        let worker = thread::Builder::new()
            .name("stow-thumb-worker".to_owned())
            .stack_size(512 * 1024)
            .spawn(move || {
                thumbnail_worker_loop(rx, ready_bg, raw_hwnd, notify_msg);
            })
            .ok();

        Self {
            cache: BoundedThumbnailCache::new(DEFAULT_CACHE_CAPACITY),
            in_flight: HashSet::new(),
            tx: Some(tx),
            ready,
            worker,
            target_size: DEFAULT_THUMBNAIL_SIZE,
        }
    }

    /// Returns a cached thumbnail immediately if available; otherwise queues an
    /// asynchronous load (deduplicated per path) and returns `None` for now.
    pub fn get_or_request(&mut self, path: &Path, kind: &ItemKind) -> Option<Arc<ThumbnailImage>> {
        if let Some(cached) = self.cache.get(path) {
            return cached;
        }
        if !self.in_flight.contains(path) {
            if let Some(tx) = &self.tx {
                let pb = path.to_path_buf();
                if tx
                    .send(WorkerRequest::Load {
                        path: pb.clone(),
                        kind: kind.clone(),
                        size: self.target_size,
                    })
                    .is_ok()
                {
                    self.in_flight.insert(pb);
                }
            }
        }
        None
    }

    /// Returns a cached thumbnail without scheduling work.
    pub fn get_cached(&mut self, path: &Path) -> Option<Arc<ThumbnailImage>> {
        self.cache.get(path).flatten()
    }

    /// Drains finished background decodes into the LRU cache and returns how
    /// many new thumbnails arrived (so the caller knows whether to repaint).
    pub fn drain_ready(&mut self) -> usize {
        let items = {
            let Ok(mut guard) = self.ready.lock() else {
                return 0;
            };
            std::mem::take(&mut *guard)
        };
        let count = items.len();
        for (path, image) in items {
            self.in_flight.remove(&path);
            self.cache.insert(path, image);
        }
        count
    }
}

impl Drop for ThumbnailService {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(WorkerRequest::Shutdown);
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn thumbnail_worker_loop(
    rx: Receiver<WorkerRequest>,
    ready: ReadyThumbnailQueue,
    raw_hwnd: isize,
    notify_msg: u32,
) {
    // SAFETY: STA COM initialization on this dedicated worker thread for WIC & Shell APIs.
    let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };

    // Reuse one `IWICImagingFactory` across the lifetime of the worker thread.
    // SAFETY: Standard in-process COM instantiation of WIC factory.
    let wic_factory: Option<IWICImagingFactory> =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok() };

    while let Ok(req) = rx.recv() {
        match req {
            WorkerRequest::Load { path, kind, size } => {
                let decoded =
                    load_thumbnail_sync(wic_factory.as_ref(), &path, &kind, size).map(Arc::new);
                if let Ok(mut guard) = ready.lock() {
                    guard.push((path, decoded));
                }
                if raw_hwnd != 0 {
                    let hwnd = HWND(raw_hwnd as *mut c_void);
                    // SAFETY: Notifies UI window that decoded thumbnails are ready.
                    let _ = unsafe { PostMessageW(hwnd, notify_msg, WPARAM(0), LPARAM(0)) };
                }
            }
            WorkerRequest::Shutdown => break,
        }
    }

    drop(wic_factory);
    if com_ok {
        // SAFETY: Matches `CoInitializeEx` above.
        unsafe { CoUninitialize() };
    }
}

/// Synchronously decodes a thumbnail for `path` using WIC (for images) or
/// Shell APIs (`IShellItemImageFactory` + `SHGetFileInfoW` fallback).
///
/// Must be called on a COM-initialized thread.
pub fn load_thumbnail_sync(
    wic_factory: Option<&IWICImagingFactory>,
    path: &Path,
    kind: &ItemKind,
    size: u32,
) -> Option<ThumbnailImage> {
    let size = size.clamp(16, 256);

    if *kind == ItemKind::Image {
        if let Some(factory) = wic_factory {
            if let Some(img) = decode_wic_thumbnail(factory, path, size) {
                return Some(img);
            }
        }
    }

    if let Some(img) = load_shell_item_thumbnail(path, size) {
        return Some(img);
    }

    load_shell_file_icon(path, *kind == ItemKind::Folder, size)
}

/// Decodes and center-crops an image file into a crisp `size x size`
/// premultiplied BGRA square via Windows Imaging Component (WIC).
fn decode_wic_thumbnail(
    factory: &IWICImagingFactory,
    path: &Path,
    target_size: u32,
) -> Option<ThumbnailImage> {
    let wide = to_wide_null(path);

    // SAFETY: Standard WIC COM pipeline on a COM-initialized thread.
    unsafe {
        let decoder = factory
            .CreateDecoderFromFilename(
                PCWSTR(wide.as_ptr()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;

        let mut src_w = 0u32;
        let mut src_h = 0u32;
        frame.GetSize(&mut src_w, &mut src_h).ok()?;
        if src_w == 0 || src_h == 0 {
            return None;
        }

        // Center-crop to a square so thumbnails fill rounded UI cards cleanly.
        let side = src_w.min(src_h);
        let crop_x = ((src_w - side) / 2) as i32;
        let crop_y = ((src_h - side) / 2) as i32;
        let clip_rect = WICRect {
            X: crop_x,
            Y: crop_y,
            Width: side as i32,
            Height: side as i32,
        };

        let clipper = factory.CreateBitmapClipper().ok()?;
        clipper.Initialize(&frame, &clip_rect).ok()?;

        let scaler = factory.CreateBitmapScaler().ok()?;
        scaler
            .Initialize(
                &clipper,
                target_size,
                target_size,
                WICBitmapInterpolationModeFant,
            )
            .ok()?;

        let converter = factory.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                &scaler,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeMedianCut,
            )
            .ok()?;

        let stride = target_size.checked_mul(4)?;
        let byte_len = (stride as usize).checked_mul(target_size as usize)?;
        let mut pixels = vec![0u8; byte_len];
        converter
            .CopyPixels(std::ptr::null(), stride, &mut pixels)
            .ok()?;

        Some(ThumbnailImage {
            width: target_size,
            height: target_size,
            bgra_premul: pixels,
        })
    }
}

/// Fetches a Shell thumbnail or crisp vector-scaled system icon via `IShellItemImageFactory`.
fn load_shell_item_thumbnail(path: &Path, target_size: u32) -> Option<ThumbnailImage> {
    if !path.exists() {
        return None;
    }
    let wide = to_wide_null(path);

    // SAFETY: Standard Shell COM call retrieving an owned `HBITMAP`.
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let sz = SIZE {
            cx: target_size as i32,
            cy: target_size as i32,
        };
        let hbitmap = factory
            .GetImage(sz, SIIGBF_RESIZETOFIT | SIIGBF_BIGGERSIZEOK)
            .ok()?;
        let extracted = extract_bgra_from_hbitmap(hbitmap, None);
        let _ = DeleteObject(hbitmap);
        extracted.map(|img| resize_fit_square(img, target_size))
    }
}

/// Fallback icon lookup via `SHGetFileInfoW` (`SHGFI_USEFILEATTRIBUTES`), working
/// even for virtual or not-yet-synced file paths based on extension or folder flag.
fn load_shell_file_icon(path: &Path, is_dir: bool, target_size: u32) -> Option<ThumbnailImage> {
    let wide = to_wide_null(path);
    let attrs = if is_dir {
        FILE_ATTRIBUTE_DIRECTORY.0
    } else {
        FILE_ATTRIBUTE_NORMAL.0
    };
    let mut shfi = SHFILEINFOW::default();

    // SAFETY: Standard `SHGetFileInfoW` lookup returning an owned `HICON` when non-zero.
    unsafe {
        let res = SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(attrs),
            Some(&mut shfi),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON | SHGFI_USEFILEATTRIBUTES,
        );
        if res == 0 || shfi.hIcon.is_invalid() {
            return None;
        }

        let mut icon_info = ICONINFO::default();
        let got_info = GetIconInfo(shfi.hIcon, &mut icon_info).is_ok();
        let img = if got_info && !icon_info.hbmColor.is_invalid() {
            let mask = if icon_info.hbmMask.is_invalid() {
                None
            } else {
                Some(icon_info.hbmMask)
            };
            extract_bgra_from_hbitmap(icon_info.hbmColor, mask)
        } else {
            None
        };

        if !icon_info.hbmColor.is_invalid() {
            let _ = DeleteObject(icon_info.hbmColor);
        }
        if !icon_info.hbmMask.is_invalid() {
            let _ = DeleteObject(icon_info.hbmMask);
        }
        let _ = DestroyIcon(shfi.hIcon);

        img.map(|im| resize_fit_square(im, target_size))
    }
}

/// Extracts top-down premultiplied 32-bit BGRA pixels from a GDI `HBITMAP`,
/// optionally applying an icon monochrome `mask_bmp` if the alpha channel is empty.
///
/// # Safety
/// `hbitmap` (and `mask_bmp` if `Some`) must be valid GDI `HBITMAP` handles.
// SAFETY: Caller guarantees valid GDI `HBITMAP` handles.
unsafe fn extract_bgra_from_hbitmap(
    hbitmap: HBITMAP,
    mask_bmp: Option<HBITMAP>,
) -> Option<ThumbnailImage> {
    let mut bm = BITMAP::default();
    // SAFETY: `hbitmap` is a valid GDI bitmap handle and `bm` is an initialized out-struct.
    let got = unsafe {
        GetObjectW(
            hbitmap,
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bm as *mut BITMAP as *mut c_void),
        )
    };
    if got == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 {
        return None;
    }

    let w = bm.bmWidth as u32;
    let h = bm.bmHeight as u32;
    let byte_len = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    let mut pixels = vec![0u8; byte_len];

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: bm.bmWidth,
            biHeight: -bm.bmHeight, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    // SAFETY: Creating a memory DC compatible with the screen; deleted before returning.
    let dc = unsafe { CreateCompatibleDC(HDC::default()) };
    if dc.is_invalid() {
        return None;
    }
    // SAFETY: `pixels` is sized for `w * h * 4` bytes matching the 32bpp `BITMAPINFO`.
    let lines = unsafe {
        GetDIBits(
            dc,
            hbitmap,
            0,
            h,
            Some(pixels.as_mut_ptr() as *mut c_void),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };

    // Inspect whether the bitmap carries an explicit alpha channel.
    let mut any_alpha = false;
    let mut any_rgb = false;
    let mut straight_alpha = false;
    for chunk in pixels.chunks_exact(4) {
        let (b, g, r, a) = (chunk[0], chunk[1], chunk[2], chunk[3]);
        if a != 0 {
            any_alpha = true;
            if b > a || g > a || r > a {
                straight_alpha = true;
            }
        }
        if b != 0 || g != 0 || r != 0 {
            any_rgb = true;
        }
    }

    if !any_alpha && any_rgb {
        if let Some(mask) = mask_bmp {
            // Read the 1bpp/32bpp mask bitmap to derive pixel transparency.
            let mut mask_pixels = vec![0u8; byte_len];
            let mut mask_bmi = bmi;
            // SAFETY: `mask_pixels` matches the 32bpp `mask_bmi` dimensions and `mask` is valid.
            let mask_lines = unsafe {
                GetDIBits(
                    dc,
                    mask,
                    0,
                    h,
                    Some(mask_pixels.as_mut_ptr() as *mut c_void),
                    &mut mask_bmi,
                    DIB_RGB_COLORS,
                )
            };
            if mask_lines > 0 {
                for (px, mp) in pixels.chunks_exact_mut(4).zip(mask_pixels.chunks_exact(4)) {
                    // In Win32 ICONINFO masks, black (0) = opaque, white (255) = transparent.
                    if mp[0] == 0 {
                        px[3] = 255;
                    } else {
                        px.fill(0);
                    }
                }
            } else {
                for px in pixels.chunks_exact_mut(4) {
                    px[3] = 255;
                }
            }
        } else {
            for px in pixels.chunks_exact_mut(4) {
                px[3] = 255;
            }
        }
    } else if straight_alpha {
        // Convert straight alpha BGRA to premultiplied BGRA for Direct2D.
        for px in pixels.chunks_exact_mut(4) {
            let a = px[3] as u16;
            px[0] = ((px[0] as u16 * a + 127) / 255) as u8;
            px[1] = ((px[1] as u16 * a + 127) / 255) as u8;
            px[2] = ((px[2] as u16 * a + 127) / 255) as u8;
        }
    }

    // SAFETY: Releases the memory DC created above.
    unsafe {
        let _ = DeleteDC(dc);
    }

    if lines == 0 {
        return None;
    }

    Some(ThumbnailImage {
        width: w,
        height: h,
        bgra_premul: pixels,
    })
}

/// Scales `img` with bilinear interpolation to fit centered inside a
/// `target x target` transparent premultiplied BGRA square.
fn resize_fit_square(img: ThumbnailImage, target: u32) -> ThumbnailImage {
    if img.width == target && img.height == target {
        return img;
    }
    if img.width == 0 || img.height == 0 || target == 0 {
        return img;
    }

    let scale = (target as f32 / img.width as f32).min(target as f32 / img.height as f32);
    let dst_w = ((img.width as f32 * scale).round() as u32).clamp(1, target);
    let dst_h = ((img.height as f32 * scale).round() as u32).clamp(1, target);
    let off_x = (target - dst_w) / 2;
    let off_y = (target - dst_h) / 2;

    let mut out = vec![0u8; (target * target * 4) as usize];
    let sw = img.width as usize;
    let sh = img.height as usize;

    for y in 0..dst_h {
        let fy =
            ((y as f32 + 0.5) * img.height as f32 / dst_h as f32 - 0.5).clamp(0.0, (sh - 1) as f32);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let wy = fy - y0 as f32;

        for x in 0..dst_w {
            let fx = ((x as f32 + 0.5) * img.width as f32 / dst_w as f32 - 0.5)
                .clamp(0.0, (sw - 1) as f32);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let wx = fx - x0 as f32;

            let i00 = (y0 * sw + x0) * 4;
            let i10 = (y0 * sw + x1) * 4;
            let i01 = (y1 * sw + x0) * 4;
            let i11 = (y1 * sw + x1) * 4;

            let dst_idx = (((y + off_y) * target + (x + off_x)) * 4) as usize;
            for c in 0..4 {
                let top = img.bgra_premul[i00 + c] as f32 * (1.0 - wx)
                    + img.bgra_premul[i10 + c] as f32 * wx;
                let bot = img.bgra_premul[i01 + c] as f32 * (1.0 - wx)
                    + img.bgra_premul[i11 + c] as f32 * wx;
                let val = top * (1.0 - wy) + bot * wy;
                out[dst_idx + c] = val.round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    ThumbnailImage {
        width: target,
        height: target,
        bgra_premul: out,
    }
}

fn to_wide_null(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_lru_cache_evicts_least_recently_used() {
        let mut cache = BoundedThumbnailCache::new(2);
        let p1 = PathBuf::from(r"C:\a.png");
        let p2 = PathBuf::from(r"C:\b.png");
        let p3 = PathBuf::from(r"C:\c.png");

        cache.insert(p1.clone(), None);
        cache.insert(p2.clone(), None);
        assert_eq!(cache.len(), 2);

        // Touch p1 so p2 becomes least recently used.
        assert!(cache.get(&p1).is_some());

        cache.insert(p3.clone(), None);
        assert_eq!(cache.len(), 2);
        assert!(cache.contains(&p1));
        assert!(!cache.contains(&p2));
        assert!(cache.contains(&p3));
    }

    #[test]
    fn wic_decodes_real_bmp_image_and_creates_drag_ghost_hbitmap() {
        // SAFETY: STA COM init for WIC test.
        let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
        let factory: IWICImagingFactory = unsafe {
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .expect("WIC factory")
        };

        // Write a tiny valid 4x4 24-bit solid red BMP to temp dir (zero external deps).
        let bmp_path =
            std::env::temp_dir().join(format!("stow-wic-test-{}.bmp", std::process::id()));
        let bmp_bytes = build_solid_red_bmp_4x4();
        std::fs::write(&bmp_path, bmp_bytes).expect("write bmp");

        let img = load_thumbnail_sync(Some(&factory), &bmp_path, &ItemKind::Image, 32)
            .expect("WIC thumbnail decode");
        assert_eq!(img.width, 32);
        assert_eq!(img.height, 32);
        assert_eq!(img.bgra_premul.len(), 32 * 32 * 4);
        // Solid red in BGRA: B=0, G=0, R=255, A=255
        let center = (16 * 32 + 16) * 4;
        assert!(img.bgra_premul[center + 2] > 240);
        assert_eq!(img.bgra_premul[center + 3], 255);

        // Verify HBITMAP ghost creation and clean deletion.
        let ghost = img.to_drag_ghost_bitmap().expect("drag ghost HBITMAP");
        assert_eq!(ghost.width, 32);
        assert_eq!(ghost.height, 32);
        assert!(!ghost.hbitmap.is_invalid());
        // SAFETY: `ghost.hbitmap` is owned by this test and no longer selected in any DC.
        unsafe {
            let _ = DeleteObject(ghost.hbitmap);
        }

        let _ = std::fs::remove_file(&bmp_path);
        drop(factory);
        if com_ok {
            // SAFETY: Balances `CoInitializeEx` on this test thread.
            unsafe { CoUninitialize() };
        }
    }

    #[test]
    fn shell_icon_fallback_loads_for_directory_and_pdf() {
        // SAFETY: STA COM init for Shell icon lookup on this test thread.
        let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };

        let dir_icon = load_thumbnail_sync(None, &std::env::temp_dir(), &ItemKind::Folder, 32)
            .expect("folder icon");
        assert_eq!(dir_icon.width, 32);
        assert_eq!(dir_icon.height, 32);
        assert!(dir_icon.bgra_premul.iter().any(|&b| b != 0));

        let pdf_icon = load_thumbnail_sync(
            None,
            Path::new(r"C:\nonexistent\sample.pdf"),
            &ItemKind::Pdf,
            32,
        )
        .expect("pdf fallback icon");
        assert_eq!(pdf_icon.width, 32);
        assert_eq!(pdf_icon.height, 32);

        if com_ok {
            // SAFETY: Balances `CoInitializeEx` on this test thread.
            unsafe { CoUninitialize() };
        }
    }

    fn build_solid_red_bmp_4x4() -> Vec<u8> {
        let mut out = Vec::with_capacity(54 + 4 * 4 * 3);
        // BITMAPFILEHEADER (14 bytes)
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&(54u32 + 48).to_le_bytes()); // file size
        out.extend_from_slice(&0u32.to_le_bytes()); // reserved
        out.extend_from_slice(&54u32.to_le_bytes()); // pixel offset
                                                     // BITMAPINFOHEADER (40 bytes)
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&4i32.to_le_bytes());
        out.extend_from_slice(&4i32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&24u16.to_le_bytes()); // bpp
        out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        out.extend_from_slice(&48u32.to_le_bytes()); // image size
        out.extend_from_slice(&2835i32.to_le_bytes());
        out.extend_from_slice(&2835i32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        // 4x4 BGR pixels (solid red = 0, 0, 255; row stride = 12 bytes, 4-byte aligned)
        for _ in 0..16 {
            out.extend_from_slice(&[0u8, 0u8, 255u8]);
        }
        out
    }
}
