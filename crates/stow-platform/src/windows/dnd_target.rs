//! Real inbound Windows OLE Drag-and-Drop (`IDropTarget` + `IDropTargetHelper`).
//!
//! Accepts:
//! 1. `CF_HDROP` — local files & folders (Explorer, Desktop, VS Code, etc.)
//! 2. `CFSTR_FILEDESCRIPTORW` + `CFSTR_FILECONTENTS` — virtual files dragged from
//!    browsers, Outlook, or archive tools (materialized locally into Stow's
//!    managed session temp workspace).
//! 3. Registered `"PNG"` or `CF_DIB` — raw images dragged from browsers/apps
//!    (materialized locally with zero network calls).
//! 4. `CF_UNICODETEXT` — plain text snippets.

use crate::traits::{DragPayload, PlatformError};
use std::cell::Cell;
use std::ffi::OsString;
use std::mem::size_of;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use windows::core::{implement, w, Result as WinResult};
use windows::Win32::Foundation::{HWND, POINT, POINTL, S_OK};
use windows::Win32::Graphics::Gdi::{BITMAPFILEHEADER, BITMAPINFOHEADER, BI_BITFIELDS};
use windows::Win32::System::Com::{
    CoCreateInstance, IDataObject, CLSCTX_INPROC_SERVER, DVASPECT_CONTENT, FORMATETC, STGMEDIUM,
    TYMED_HGLOBAL, TYMED_ISTREAM,
};
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::{
    IDropTarget, IDropTarget_Impl, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop, CF_DIB,
    CF_HDROP, CF_UNICODETEXT, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::{
    CLSID_DragDropHelper, DragQueryFileW, IDropTargetHelper, FILEDESCRIPTORW, FILEGROUPDESCRIPTORW,
    HDROP,
};

static MATERIALIZE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Events delivered from COM `IDropTarget` callbacks to the shelf UI.
#[derive(Debug, Clone)]
pub enum DropTargetEvent {
    HoverChanged(bool),
    Dropped {
        payload: DragPayload,
        /// True if files were materialized into Stow's temp session directory.
        is_temp: bool,
    },
}

/// RAII guard registering `IDropTarget` on an `HWND` and revoking it on drop.
pub struct DropTargetGuard {
    hwnd: HWND,
    self_dragging: Rc<Cell<bool>>,
}

impl std::fmt::Debug for DropTargetGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DropTargetGuard")
            .field("hwnd", &self.hwnd)
            .finish()
    }
}

impl DropTargetGuard {
    /// Registers an OLE `IDropTarget` on `hwnd` (requires `OleInitialize` on the thread).
    pub fn register<F>(hwnd: HWND, temp_dir: PathBuf, on_event: F) -> Result<Self, PlatformError>
    where
        F: Fn(DropTargetEvent) + 'static,
    {
        let self_dragging = Rc::new(Cell::new(false));
        let target = Self::create_target(hwnd, temp_dir, Rc::clone(&self_dragging), on_event);

        // SAFETY: `hwnd` is a live window on the STA thread and `target` is a valid COM object.
        unsafe { RegisterDragDrop(hwnd, &target) }
            .map_err(|e| PlatformError::Os(format!("RegisterDragDrop failed: {e}")))?;

        Ok(Self {
            hwnd,
            self_dragging,
        })
    }

    fn create_target<F>(
        hwnd: HWND,
        temp_dir: PathBuf,
        self_dragging: Rc<Cell<bool>>,
        on_event: F,
    ) -> IDropTarget
    where
        F: Fn(DropTargetEvent) + 'static,
    {
        // SAFETY: STA COM is initialized on the UI thread; creating the Shell drag-drop helper
        // is optional and failures gracefully degrade to `None`.
        let helper = unsafe {
            CoCreateInstance::<_, IDropTargetHelper>(
                &CLSID_DragDropHelper,
                None,
                CLSCTX_INPROC_SERVER,
            )
            .ok()
        };

        StowDropTarget {
            hwnd,
            temp_dir,
            helper,
            cf_file_descriptor: register_cf(w!("FileGroupDescriptorW")),
            cf_file_contents: register_cf(w!("FileContents")),
            cf_png: register_cf(w!("PNG")),
            self_dragging,
            last_accepted: Cell::new(false),
            on_event: Box::new(on_event),
        }
        .into()
    }

    /// Suppresses drops onto Stow itself while Stow is the active `DoDragDrop` source.
    pub fn set_self_dragging(&self, active: bool) {
        self.self_dragging.set(active);
    }
}

impl Drop for DropTargetGuard {
    fn drop(&mut self) {
        // SAFETY: Matches `RegisterDragDrop` for `self.hwnd`.
        let _ = unsafe { RevokeDragDrop(self.hwnd) };
    }
}

fn register_cf(name: windows::core::PCWSTR) -> u16 {
    // SAFETY: Standard clipboard format registration.
    unsafe { RegisterClipboardFormatW(name) as u16 }
}

fn make_fmt(cf: u16, lindex: i32, tymed: u32) -> FORMATETC {
    FORMATETC {
        cfFormat: cf,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex,
        tymed,
    }
}

#[implement(IDropTarget)]
struct StowDropTarget {
    hwnd: HWND,
    temp_dir: PathBuf,
    helper: Option<IDropTargetHelper>,
    cf_file_descriptor: u16,
    cf_file_contents: u16,
    cf_png: u16,
    self_dragging: Rc<Cell<bool>>,
    last_accepted: Cell<bool>,
    on_event: Box<dyn Fn(DropTargetEvent)>,
}

impl StowDropTarget {
    fn can_accept(&self, data: &IDataObject) -> bool {
        let checks = [
            make_fmt(CF_HDROP.0, -1, TYMED_HGLOBAL.0 as u32),
            make_fmt(self.cf_file_descriptor, -1, TYMED_HGLOBAL.0 as u32),
            make_fmt(self.cf_png, -1, (TYMED_HGLOBAL.0 | TYMED_ISTREAM.0) as u32),
            make_fmt(CF_DIB.0, -1, TYMED_HGLOBAL.0 as u32),
            make_fmt(CF_UNICODETEXT.0, -1, TYMED_HGLOBAL.0 as u32),
        ];

        // SAFETY: Read-only `QueryGetData` COM probes.
        unsafe { checks.iter().any(|fmt| data.QueryGetData(fmt) == S_OK) }
    }

    fn extract_payload(&self, data: &IDataObject) -> Option<(DragPayload, bool)> {
        if let Some(paths) = extract_hdrop(data) {
            if !paths.is_empty() {
                return Some((DragPayload::Paths(paths), false));
            }
        }
        if let Some(paths) = extract_virtual_files(
            data,
            self.cf_file_descriptor,
            self.cf_file_contents,
            &self.temp_dir,
        ) {
            if !paths.is_empty() {
                return Some((DragPayload::Paths(paths), true));
            }
        }
        if let Some(path) = extract_png_image(data, self.cf_png, &self.temp_dir) {
            return Some((DragPayload::Paths(vec![path]), true));
        }
        if let Some(path) = extract_dib_image(data, &self.temp_dir) {
            return Some((DragPayload::Paths(vec![path]), true));
        }
        if let Some(text) = extract_unicode_text(data) {
            if !text.is_empty() {
                return Some((DragPayload::Text(text), false));
            }
        }
        None
    }
}

#[allow(clippy::not_unsafe_ptr_arg_deref)]
impl IDropTarget_Impl for StowDropTarget_Impl {
    fn DragEnter(
        &self,
        pdataobj: Option<&IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        let accepted = !self.self_dragging.get() && pdataobj.is_some_and(|d| self.can_accept(d));
        self.last_accepted.set(accepted);
        let effect = if accepted {
            DROPEFFECT_COPY
        } else {
            DROPEFFECT_NONE
        };

        if !pdweffect.is_null() {
            // SAFETY: Valid out-pointer per COM contract.
            unsafe { *pdweffect = effect };
        }
        if let (Some(helper), Some(data)) = (&self.helper, pdataobj) {
            let win_pt = POINT { x: pt.x, y: pt.y };
            // SAFETY: Standard `IDropTargetHelper::DragEnter` call.
            let _ = unsafe { helper.DragEnter(self.hwnd, data, &win_pt, effect) };
        }
        if accepted {
            (self.on_event)(DropTargetEvent::HoverChanged(true));
        }
        Ok(())
    }

    fn DragOver(
        &self,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        let effect = if !self.self_dragging.get() && self.last_accepted.get() {
            DROPEFFECT_COPY
        } else {
            DROPEFFECT_NONE
        };
        if !pdweffect.is_null() {
            // SAFETY: Valid out-pointer per COM contract.
            unsafe { *pdweffect = effect };
        }
        if let Some(helper) = &self.helper {
            let win_pt = POINT { x: pt.x, y: pt.y };
            // SAFETY: Standard `IDropTargetHelper::DragOver` call.
            let _ = unsafe { helper.DragOver(&win_pt, effect) };
        }
        Ok(())
    }

    fn DragLeave(&self) -> WinResult<()> {
        self.last_accepted.set(false);
        if let Some(helper) = &self.helper {
            // SAFETY: Standard `IDropTargetHelper::DragLeave` call.
            let _ = unsafe { helper.DragLeave() };
        }
        (self.on_event)(DropTargetEvent::HoverChanged(false));
        Ok(())
    }

    fn Drop(
        &self,
        pdataobj: Option<&IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        self.last_accepted.set(false);
        let extracted = if self.self_dragging.get() {
            None
        } else {
            pdataobj.and_then(|d| self.extract_payload(d))
        };
        let effect = if extracted.is_some() {
            DROPEFFECT_COPY
        } else {
            DROPEFFECT_NONE
        };

        if !pdweffect.is_null() {
            // SAFETY: Valid out-pointer per COM contract.
            unsafe { *pdweffect = effect };
        }
        if let (Some(helper), Some(data)) = (&self.helper, pdataobj) {
            let win_pt = POINT { x: pt.x, y: pt.y };
            // SAFETY: Standard `IDropTargetHelper::Drop` call.
            let _ = unsafe { helper.Drop(data, &win_pt, effect) };
        }

        (self.on_event)(DropTargetEvent::HoverChanged(false));
        if let Some((payload, is_temp)) = extracted {
            (self.on_event)(DropTargetEvent::Dropped { payload, is_temp });
        }
        Ok(())
    }
}

fn extract_hdrop(data: &IDataObject) -> Option<Vec<PathBuf>> {
    let fmt = make_fmt(CF_HDROP.0, -1, TYMED_HGLOBAL.0 as u32);
    // SAFETY: Standard `IDataObject::GetData` + `DragQueryFileW` + `ReleaseStgMedium`.
    unsafe {
        let mut med = data.GetData(&fmt).ok()?;
        let res = if med.tymed == TYMED_HGLOBAL.0 as u32 {
            let hdrop = HDROP(med.u.hGlobal.0);
            let count = DragQueryFileW(hdrop, u32::MAX, None);
            let mut paths = Vec::with_capacity(count as usize);
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, None) as usize;
                let mut buf = vec![0u16; len + 1];
                DragQueryFileW(hdrop, i, Some(&mut buf));
                paths.push(PathBuf::from(OsString::from_wide(&buf[..len])));
            }
            Some(paths)
        } else {
            None
        };
        ReleaseStgMedium(&mut med);
        res
    }
}

fn extract_unicode_text(data: &IDataObject) -> Option<String> {
    let fmt = make_fmt(CF_UNICODETEXT.0, -1, TYMED_HGLOBAL.0 as u32);
    // SAFETY: Locks HGLOBAL returned by `GetData`, decodes UTF-16 up to NUL, releases medium.
    unsafe {
        let mut med = data.GetData(&fmt).ok()?;
        let res = if med.tymed == TYMED_HGLOBAL.0 as u32 {
            let hglobal = med.u.hGlobal;
            let max_units = GlobalSize(hglobal) / size_of::<u16>();
            let ptr = GlobalLock(hglobal) as *const u16;
            let text = if !ptr.is_null() && max_units > 0 {
                let slice = std::slice::from_raw_parts(ptr, max_units);
                let len = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
                Some(String::from_utf16_lossy(&slice[..len]))
            } else {
                None
            };
            let _ = GlobalUnlock(hglobal);
            text
        } else {
            None
        };
        ReleaseStgMedium(&mut med);
        res
    }
}

fn read_medium_bytes(med: &STGMEDIUM) -> Option<Vec<u8>> {
    // SAFETY: Reads bytes according to the active `STGMEDIUM` union discriminant.
    unsafe {
        if med.tymed == TYMED_HGLOBAL.0 as u32 {
            let hglobal = med.u.hGlobal;
            let size = GlobalSize(hglobal);
            let ptr = GlobalLock(hglobal) as *const u8;
            if ptr.is_null() {
                return None;
            }
            let bytes = std::slice::from_raw_parts(ptr, size).to_vec();
            let _ = GlobalUnlock(hglobal);
            Some(bytes)
        } else if med.tymed == TYMED_ISTREAM.0 as u32 {
            let stream = med.u.pstm.as_ref()?;
            let mut out = Vec::new();
            let mut chunk = [0u8; 64 * 1024];
            loop {
                let mut read_bytes = 0u32;
                let hr = stream.Read(
                    chunk.as_mut_ptr() as *mut std::ffi::c_void,
                    chunk.len() as u32,
                    Some(&mut read_bytes),
                );
                if hr.is_err() || read_bytes == 0 {
                    break;
                }
                out.extend_from_slice(&chunk[..read_bytes as usize]);
            }
            Some(out)
        } else {
            None
        }
    }
}

fn is_windows_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("");
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn sanitize_filename(raw: &str) -> String {
    // Strip any directory traversal or drive prefixes across both separator styles.
    let base = raw
        .rsplit(['\\', '/'])
        .next()
        .and_then(|segment| Path::new(segment).file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("dropped-file");

    let cleaned: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();

    // Windows silently strips trailing spaces and dots; normalize them explicitly.
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']);
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return "dropped-file".to_owned();
    }

    if is_windows_reserved_device_name(trimmed) {
        format!("_{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

fn unique_temp_path(temp_dir: &Path, filename: &str) -> PathBuf {
    let candidate = temp_dir.join(filename);
    if !candidate.exists() {
        return candidate;
    }
    let id = MATERIALIZE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let stem = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("item");
    let ext = Path::new(filename).extension().and_then(|e| e.to_str());
    match ext {
        Some(e) => temp_dir.join(format!("{stem}-{id}.{e}")),
        None => temp_dir.join(format!("{stem}-{id}")),
    }
}

fn extract_virtual_files(
    data: &IDataObject,
    cf_desc: u16,
    cf_contents: u16,
    temp_dir: &Path,
) -> Option<Vec<PathBuf>> {
    let desc_fmt = make_fmt(cf_desc, -1, TYMED_HGLOBAL.0 as u32);
    // SAFETY: Standard Shell virtual-file extraction (`FileGroupDescriptorW` + `FileContents`).
    unsafe {
        let mut desc_med = data.GetData(&desc_fmt).ok()?;
        let mut results = Vec::new();

        if desc_med.tymed == TYMED_HGLOBAL.0 as u32 {
            let hglobal = desc_med.u.hGlobal;
            let total_bytes = GlobalSize(hglobal);
            let ptr = GlobalLock(hglobal) as *const FILEGROUPDESCRIPTORW;
            if !ptr.is_null() && total_bytes >= size_of::<u32>() {
                let header_offset = std::ptr::addr_of!((*ptr).fgd) as usize - (ptr as usize);
                let max_items =
                    total_bytes.saturating_sub(header_offset) / size_of::<FILEDESCRIPTORW>();
                let count = ((*ptr).cItems as usize).min(max_items);
                let first_item = (*ptr).fgd.as_ptr();
                let _ = std::fs::create_dir_all(temp_dir);

                for i in 0..count {
                    let fd_ptr = first_item.add(i);
                    let name_buf =
                        std::ptr::read_unaligned(std::ptr::addr_of!((*fd_ptr).cFileName));
                    let name_len = name_buf
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(name_buf.len());
                    let raw_name = String::from_utf16_lossy(&name_buf[..name_len]);
                    let safe_name = sanitize_filename(&raw_name);

                    let content_fmt = make_fmt(
                        cf_contents,
                        i as i32,
                        (TYMED_ISTREAM.0 | TYMED_HGLOBAL.0) as u32,
                    );
                    if let Ok(mut content_med) = data.GetData(&content_fmt) {
                        if let Some(bytes) = read_medium_bytes(&content_med) {
                            let dest = unique_temp_path(temp_dir, &safe_name);
                            if std::fs::write(&dest, bytes).is_ok() {
                                results.push(dest);
                            }
                        }
                        ReleaseStgMedium(&mut content_med);
                    }
                }
            }
            let _ = GlobalUnlock(hglobal);
        }

        ReleaseStgMedium(&mut desc_med);
        if results.is_empty() {
            None
        } else {
            Some(results)
        }
    }
}

fn extract_png_image(data: &IDataObject, cf_png: u16, temp_dir: &Path) -> Option<PathBuf> {
    let fmt = make_fmt(cf_png, -1, (TYMED_HGLOBAL.0 | TYMED_ISTREAM.0) as u32);
    // SAFETY: Extracts raw PNG bytes from `IDataObject` and releases the medium.
    unsafe {
        let mut med = data.GetData(&fmt).ok()?;
        let bytes = read_medium_bytes(&med);
        ReleaseStgMedium(&mut med);
        let bytes = bytes?;
        if bytes.is_empty() {
            return None;
        }
        let _ = std::fs::create_dir_all(temp_dir);
        let id = MATERIALIZE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dest = unique_temp_path(temp_dir, &format!("dropped-image-{id}.png"));
        std::fs::write(&dest, bytes).ok()?;
        Some(dest)
    }
}

fn extract_dib_image(data: &IDataObject, temp_dir: &Path) -> Option<PathBuf> {
    let fmt = make_fmt(CF_DIB.0, -1, TYMED_HGLOBAL.0 as u32);
    // SAFETY: Extracts CF_DIB bytes and prepends a standard BMP file header.
    unsafe {
        let mut med = data.GetData(&fmt).ok()?;
        let dib = read_medium_bytes(&med);
        ReleaseStgMedium(&mut med);
        let dib = dib?;
        if dib.len() < size_of::<BITMAPINFOHEADER>() {
            return None;
        }

        let bmi = std::ptr::read_unaligned(dib.as_ptr() as *const BITMAPINFOHEADER);
        let palette_entries = if bmi.biClrUsed > 0 {
            bmi.biClrUsed
        } else if bmi.biBitCount <= 8 {
            1u32 << bmi.biBitCount
        } else if bmi.biCompression == BI_BITFIELDS.0 {
            3
        } else {
            0
        };
        let header_size = size_of::<BITMAPFILEHEADER>() as u32;
        let palette_bytes = palette_entries.checked_mul(4)?;
        let pixel_offset = header_size
            .checked_add(bmi.biSize)?
            .checked_add(palette_bytes)?;
        let dib_len = u32::try_from(dib.len()).ok()?;
        let file_size = header_size.checked_add(dib_len)?;

        let bfh = BITMAPFILEHEADER {
            bfType: 0x4D42, // "BM"
            bfSize: file_size,
            bfReserved1: 0,
            bfReserved2: 0,
            bfOffBits: pixel_offset,
        };

        let mut bmp = Vec::with_capacity(file_size as usize);
        let bfh_bytes = std::slice::from_raw_parts(
            &bfh as *const BITMAPFILEHEADER as *const u8,
            size_of::<BITMAPFILEHEADER>(),
        );
        bmp.extend_from_slice(bfh_bytes);
        bmp.extend_from_slice(&dib);

        let _ = std::fs::create_dir_all(temp_dir);
        let id = MATERIALIZE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dest = unique_temp_path(temp_dir, &format!("dropped-image-{id}.bmp"));
        std::fs::write(&dest, bmp).ok()?;
        Some(dest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::dnd_source::StowDataObject;
    use std::cell::RefCell;
    use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};

    #[test]
    fn sanitize_filename_strips_traversal_and_invalid_chars() {
        assert_eq!(sanitize_filename(r"..\..\evil:file?.png"), "evil_file_.png");
        assert_eq!(sanitize_filename("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_filename(r"C:\Windows\System32\cmd.exe"), "cmd.exe");
        assert_eq!(sanitize_filename(".."), "dropped-file");
        assert_eq!(sanitize_filename("..   "), "dropped-file");
        assert_eq!(sanitize_filename("..."), "dropped-file");
        assert_eq!(sanitize_filename(r"..\..\"), "dropped-file");
        assert_eq!(sanitize_filename("photo.jpg... "), "photo.jpg");
        assert_eq!(sanitize_filename("stream:hidden.txt"), "stream_hidden.txt");
        assert_eq!(sanitize_filename("CON"), "_CON");
        assert_eq!(sanitize_filename("nul.txt"), "_nul.txt");
        assert_eq!(sanitize_filename("COM1.png"), "_COM1.png");
        assert_eq!(sanitize_filename("clean photo.jpg"), "clean photo.jpg");
    }

    #[test]
    fn end_to_end_com_data_object_to_drop_target_and_self_drag_guard() {
        // SAFETY: STA COM init for this test thread.
        let _ = unsafe { OleInitialize(None) };

        let received: Rc<RefCell<Vec<DropTargetEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let recv_clone = Rc::clone(&received);
        let self_dragging = Rc::new(Cell::new(false));
        let temp_dir = std::env::temp_dir().join(format!("stow-dnd-test-{}", std::process::id()));

        let target = DropTargetGuard::create_target(
            HWND::default(),
            temp_dir.clone(),
            Rc::clone(&self_dragging),
            move |ev| recv_clone.borrow_mut().push(ev),
        );

        let expected = DragPayload::Paths(vec![
            PathBuf::from(r"C:\Temp\alpha.png"),
            PathBuf::from(r"D:\Work\report.pdf"),
        ]);
        let data_obj: IDataObject = StowDataObject::new(expected.clone()).into();
        let pt = POINTL { x: 10, y: 10 };

        // 1. Normal external drop succeeds and delivers the exact paths.
        let mut effect = DROPEFFECT_COPY;
        // SAFETY: Direct COM `IDropTarget` invocation with our `IDataObject`.
        unsafe {
            target
                .DragEnter(&data_obj, MODIFIERKEYS_FLAGS(0), pt, &mut effect)
                .expect("DragEnter");
            assert_eq!(effect, DROPEFFECT_COPY);

            target
                .Drop(&data_obj, MODIFIERKEYS_FLAGS(0), pt, &mut effect)
                .expect("Drop");
            assert_eq!(effect, DROPEFFECT_COPY);
        }

        let events = received.borrow();
        let dropped = events.iter().find_map(|e| match e {
            DropTargetEvent::Dropped { payload, .. } => Some(payload.clone()),
            _ => None,
        });
        assert_eq!(dropped, Some(expected));
        drop(events);

        // 2. While `self_dragging` is active, target rejects drops (`DROPEFFECT_NONE`).
        self_dragging.set(true);
        let mut self_effect = DROPEFFECT_COPY;
        // SAFETY: Direct COM `IDropTarget` invocation verifying self-drop rejection.
        unsafe {
            target
                .DragEnter(&data_obj, MODIFIERKEYS_FLAGS(0), pt, &mut self_effect)
                .expect("DragEnter self");
            assert_eq!(self_effect, DROPEFFECT_NONE);
        }

        let _ = std::fs::remove_dir_all(&temp_dir);
        // SAFETY: Matches `OleInitialize`.
        unsafe { OleUninitialize() };
    }
}
