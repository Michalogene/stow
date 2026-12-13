//! Real outbound Windows OLE Drag-and-Drop (`IDataObject` + `IDropSource` +
//! `IDragSourceHelper` + `DoDragDrop`).
//!
//! Supports dragging files/folders (including items spread across different
//! drives/directories via `CF_HDROP`) and plain text snippets (`CF_UNICODETEXT`
//! / `CF_TEXT`) into Windows Explorer, Chrome, Discord, Slack, VS Code, and any
//! standard OLE drop target. Also implements `IDataObject::SetData` blob storage
//! so `IDragSourceHelper` renders rich native drag ghost thumbnails.

use crate::traits::{DragOutOutcome, DragPayload, PlatformError};
use std::cell::RefCell;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use windows::core::{implement, w, Error, Result as WinResult, HRESULT};
use windows::Win32::Foundation::{
    GlobalFree, BOOL, COLORREF, DATA_S_SAMEFORMATETC, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP,
    DRAGDROP_S_USEDEFAULTCURSORS, DV_E_DVASPECT, DV_E_FORMATETC, DV_E_LINDEX, DV_E_TYMED,
    E_NOTIMPL, E_POINTER, FALSE, HGLOBAL, HWND, POINT, SIZE, S_OK, TRUE,
};
use windows::Win32::Graphics::Gdi::{DeleteObject, HBITMAP};
use windows::Win32::System::Com::{
    CoCreateInstance, IAdviseSink, IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA,
    CLSCTX_INPROC_SERVER, DATADIR_GET, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, STGMEDIUM_0,
    TYMED_HGLOBAL,
};
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
};
use windows::Win32::System::Ole::{
    DoDragDrop, IDropSource, IDropSource_Impl, ReleaseStgMedium, CF_HDROP, CF_TEXT, CF_UNICODETEXT,
    DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Shell::{
    CLSID_DragDropHelper, IDragSourceHelper, SHCreateStdEnumFmtEtc, DROPFILES, SHDRAGIMAGE,
};

/// Optional drag-ghost bitmap passed to `IDragSourceHelper::InitializeFromBitmap`.
/// Ownership of `hbitmap` transfers to `IDragSourceHelper` if initialization succeeds.
#[derive(Debug)]
pub struct DragGhostBitmap {
    pub hbitmap: HBITMAP,
    pub width: i32,
    pub height: i32,
    pub offset_x: i32,
    pub offset_y: i32,
    pub color_key: u32,
}

fn cf_preferred_drop_effect() -> u16 {
    // SAFETY: Standard clipboard format registration returning a stable format ID.
    unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) as u16 }
}

fn make_format_etc(cf_format: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: cf_format,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

fn alloc_hglobal_bytes(bytes: &[u8]) -> WinResult<HGLOBAL> {
    // SAFETY: Allocates movable HGLOBAL, copies `bytes`, unlocks before returning.
    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len())?;
        let ptr = GlobalLock(hmem) as *mut u8;
        if ptr.is_null() {
            let _ = GlobalFree(hmem);
            return Err(Error::from_win32());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        let _ = GlobalUnlock(hmem);
        Ok(hmem)
    }
}

fn clone_hglobal(src: HGLOBAL) -> WinResult<HGLOBAL> {
    // SAFETY: Reads exact size of `src`, duplicates bytes into a fresh HGLOBAL.
    unsafe {
        let size = GlobalSize(src);
        let src_ptr = GlobalLock(src) as *const u8;
        if src_ptr.is_null() {
            return Err(Error::from_win32());
        }
        let dst = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, size);
        let res = match dst {
            Ok(hmem) => {
                let dst_ptr = GlobalLock(hmem) as *mut u8;
                if dst_ptr.is_null() {
                    let _ = GlobalFree(hmem);
                    Err(Error::from_win32())
                } else {
                    std::ptr::copy_nonoverlapping(src_ptr, dst_ptr, size);
                    let _ = GlobalUnlock(hmem);
                    Ok(hmem)
                }
            }
            Err(e) => Err(e),
        };
        let _ = GlobalUnlock(src);
        res
    }
}

fn build_hdrop_bytes(paths: &[PathBuf]) -> Vec<u8> {
    let header = DROPFILES {
        pFiles: size_of::<DROPFILES>() as u32,
        pt: POINT { x: 0, y: 0 },
        fNC: FALSE,
        fWide: TRUE,
    };

    let mut wide_paths: Vec<u16> = Vec::new();
    for path in paths {
        wide_paths.extend(path.as_os_str().encode_wide());
        wide_paths.push(0);
    }
    // Double-null terminator required by CF_HDROP.
    wide_paths.push(0);

    let total_bytes = size_of::<DROPFILES>() + wide_paths.len() * size_of::<u16>();
    let mut buf = Vec::with_capacity(total_bytes);

    // SAFETY: `DROPFILES` is a plain-old-data C struct with no padding invariants.
    let header_bytes = unsafe {
        std::slice::from_raw_parts(
            &header as *const DROPFILES as *const u8,
            size_of::<DROPFILES>(),
        )
    };
    buf.extend_from_slice(header_bytes);
    for unit in wide_paths {
        buf.extend_from_slice(&unit.to_le_bytes());
    }
    buf
}

fn build_utf16_bytes(text: &str) -> Vec<u8> {
    let mut buf = Vec::with_capacity((text.len() + 1) * 2);
    for unit in text.encode_utf16().chain(std::iter::once(0)) {
        buf.extend_from_slice(&unit.to_le_bytes());
    }
    buf
}

fn build_ansi_bytes(text: &str) -> Vec<u8> {
    let mut buf: Vec<u8> = text
        .bytes()
        .map(|b| if b == 0 { b' ' } else { b })
        .collect();
    buf.push(0);
    buf
}

struct StoredMedium {
    format: FORMATETC,
    medium: STGMEDIUM,
}

impl Drop for StoredMedium {
    fn drop(&mut self) {
        // SAFETY: We own every stored `STGMEDIUM` placed via `SetData`.
        unsafe {
            ReleaseStgMedium(&mut self.medium);
        }
    }
}

/// Custom COM `IDataObject` serving Stow's staged paths or text snippet plus
/// arbitrary `SetData` entries used by `IDragSourceHelper` and the Windows Shell.
#[implement(IDataObject)]
pub struct StowDataObject {
    payload: DragPayload,
    preferred_effect_cf: u16,
    extras: RefCell<Vec<StoredMedium>>,
}

impl std::fmt::Debug for StowDataObject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StowDataObject")
            .field("payload", &self.payload)
            .finish()
    }
}

impl StowDataObject {
    pub fn new(payload: DragPayload) -> Self {
        Self {
            payload,
            preferred_effect_cf: cf_preferred_drop_effect(),
            extras: RefCell::new(Vec::new()),
        }
    }

    fn matches_builtin(&self, fmt: &FORMATETC) -> Result<bool, HRESULT> {
        if fmt.dwAspect != DVASPECT_CONTENT.0 {
            return Err(DV_E_DVASPECT);
        }
        if fmt.lindex != -1 {
            return Err(DV_E_LINDEX);
        }

        let is_supported_cf = match &self.payload {
            DragPayload::Paths(paths) if !paths.is_empty() => {
                fmt.cfFormat == CF_HDROP.0 || fmt.cfFormat == self.preferred_effect_cf
            }
            DragPayload::Text(_) => fmt.cfFormat == CF_UNICODETEXT.0 || fmt.cfFormat == CF_TEXT.0,
            _ => false,
        };

        if !is_supported_cf {
            return Ok(false);
        }
        if (fmt.tymed & TYMED_HGLOBAL.0 as u32) == 0 {
            return Err(DV_E_TYMED);
        }
        Ok(true)
    }

    fn builtin_formats(&self) -> Vec<FORMATETC> {
        match &self.payload {
            DragPayload::Paths(paths) if !paths.is_empty() => vec![
                make_format_etc(CF_HDROP.0),
                make_format_etc(self.preferred_effect_cf),
            ],
            DragPayload::Text(_) => vec![
                make_format_etc(CF_UNICODETEXT.0),
                make_format_etc(CF_TEXT.0),
            ],
            _ => Vec::new(),
        }
    }

    fn clone_stored_medium(src: &STGMEDIUM) -> WinResult<STGMEDIUM> {
        if src.tymed == TYMED_HGLOBAL.0 as u32 {
            // SAFETY: `tymed == TYMED_HGLOBAL` guarantees `u.hGlobal` is active.
            let src_hglobal = unsafe { src.u.hGlobal };
            let cloned = clone_hglobal(src_hglobal)?;
            Ok(STGMEDIUM {
                tymed: TYMED_HGLOBAL.0 as u32,
                u: STGMEDIUM_0 { hGlobal: cloned },
                pUnkForRelease: std::mem::ManuallyDrop::new(None),
            })
        } else {
            Err(Error::from(DV_E_TYMED))
        }
    }
}

#[allow(clippy::not_unsafe_ptr_arg_deref)]
impl IDataObject_Impl for StowDataObject_Impl {
    fn GetData(&self, pformatetcin: *const FORMATETC) -> WinResult<STGMEDIUM> {
        if pformatetcin.is_null() {
            return Err(Error::from(E_POINTER));
        }
        // SAFETY: Non-null pointer guaranteed by caller per COM contract.
        let fmt = unsafe { &*pformatetcin };

        // 1. Check built-in payload formats.
        match self.matches_builtin(fmt) {
            Ok(true) => {
                let bytes = match &self.payload {
                    DragPayload::Paths(paths) if fmt.cfFormat == CF_HDROP.0 => {
                        build_hdrop_bytes(paths)
                    }
                    DragPayload::Paths(_) if fmt.cfFormat == self.preferred_effect_cf => {
                        DROPEFFECT_COPY.0.to_le_bytes().to_vec()
                    }
                    DragPayload::Text(text) if fmt.cfFormat == CF_UNICODETEXT.0 => {
                        build_utf16_bytes(text)
                    }
                    DragPayload::Text(text) if fmt.cfFormat == CF_TEXT.0 => build_ansi_bytes(text),
                    _ => return Err(Error::from(DV_E_FORMATETC)),
                };
                let hmem = alloc_hglobal_bytes(&bytes)?;
                return Ok(STGMEDIUM {
                    tymed: TYMED_HGLOBAL.0 as u32,
                    u: STGMEDIUM_0 { hGlobal: hmem },
                    pUnkForRelease: std::mem::ManuallyDrop::new(None),
                });
            }
            Err(hr) => {
                // Fall through to extras if an extra format uses a different aspect/tymed,
                // otherwise return the specific error below.
                let extras = self.extras.borrow();
                if let Some(found) = extras.iter().find(|e| {
                    e.format.cfFormat == fmt.cfFormat
                        && e.format.dwAspect == fmt.dwAspect
                        && e.format.lindex == fmt.lindex
                        && (e.format.tymed & fmt.tymed) != 0
                }) {
                    return StowDataObject::clone_stored_medium(&found.medium);
                }
                return Err(Error::from(hr));
            }
            Ok(false) => {}
        }

        // 2. Check dynamic formats stored via `SetData` (e.g., `DragImageBits`).
        let extras = self.extras.borrow();
        if let Some(found) = extras.iter().find(|e| {
            e.format.cfFormat == fmt.cfFormat
                && e.format.dwAspect == fmt.dwAspect
                && e.format.lindex == fmt.lindex
                && (e.format.tymed & fmt.tymed) != 0
        }) {
            return StowDataObject::clone_stored_medium(&found.medium);
        }

        Err(Error::from(DV_E_FORMATETC))
    }

    fn GetDataHere(
        &self,
        _pformatetc: *const FORMATETC,
        _pmedium: *mut STGMEDIUM,
    ) -> WinResult<()> {
        Err(Error::from(E_NOTIMPL))
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
        if pformatetc.is_null() {
            return E_POINTER;
        }
        // SAFETY: Non-null pointer checked above.
        let fmt = unsafe { &*pformatetc };

        match self.matches_builtin(fmt) {
            Ok(true) => return S_OK,
            Ok(false) => {}
            Err(hr) => {
                let extras = self.extras.borrow();
                let found = extras.iter().any(|e| {
                    e.format.cfFormat == fmt.cfFormat
                        && e.format.dwAspect == fmt.dwAspect
                        && e.format.lindex == fmt.lindex
                        && (e.format.tymed & fmt.tymed) != 0
                });
                return if found { S_OK } else { hr };
            }
        }

        let extras = self.extras.borrow();
        let found = extras.iter().any(|e| {
            e.format.cfFormat == fmt.cfFormat
                && e.format.dwAspect == fmt.dwAspect
                && e.format.lindex == fmt.lindex
                && (e.format.tymed & fmt.tymed) != 0
        });
        if found {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    }

    fn GetCanonicalFormatEtc(
        &self,
        _pformatectin: *const FORMATETC,
        pformatetcout: *mut FORMATETC,
    ) -> HRESULT {
        if pformatetcout.is_null() {
            return E_POINTER;
        }
        // SAFETY: Setting `ptd = null` as required by the COM `GetCanonicalFormatEtc` contract.
        unsafe {
            (*pformatetcout).ptd = std::ptr::null_mut();
        }
        DATA_S_SAMEFORMATETC
    }

    fn SetData(
        &self,
        pformatetc: *const FORMATETC,
        pmedium: *const STGMEDIUM,
        frelease: BOOL,
    ) -> WinResult<()> {
        if pformatetc.is_null() || pmedium.is_null() {
            return Err(Error::from(E_POINTER));
        }
        // SAFETY: Valid COM pointers checked above.
        let mut fmt = unsafe { *pformatetc };
        fmt.ptd = std::ptr::null_mut();

        let owned_medium = if frelease.as_bool() {
            // Caller transfers ownership directly to us; we must copy the struct
            // bitwise without duplicating ownership.
            // SAFETY: Ownership of `*pmedium` is transferred to `StoredMedium`.
            unsafe { std::ptr::read(pmedium) }
        } else {
            // Caller retains ownership; clone HGLOBAL data.
            // SAFETY: Valid pointer checked above.
            let src = unsafe { &*pmedium };
            StowDataObject::clone_stored_medium(src)?
        };

        let mut extras = self.extras.borrow_mut();
        if let Some(existing) = extras.iter_mut().find(|e| {
            e.format.cfFormat == fmt.cfFormat
                && e.format.dwAspect == fmt.dwAspect
                && e.format.lindex == fmt.lindex
        }) {
            // Drop old StoredMedium cleanly by replacing it.
            *existing = StoredMedium {
                format: fmt,
                medium: owned_medium,
            };
        } else {
            extras.push(StoredMedium {
                format: fmt,
                medium: owned_medium,
            });
        }

        Ok(())
    }

    fn EnumFormatEtc(&self, dwdirection: u32) -> WinResult<IEnumFORMATETC> {
        if dwdirection != DATADIR_GET.0 as u32 {
            return Err(Error::from(E_NOTIMPL));
        }

        let mut formats = self.builtin_formats();
        for extra in self.extras.borrow().iter() {
            if !formats
                .iter()
                .any(|f| f.cfFormat == extra.format.cfFormat && f.lindex == extra.format.lindex)
            {
                formats.push(extra.format);
            }
        }

        // SAFETY: `SHCreateStdEnumFmtEtc` returns a standard Shell-compliant enumerator.
        unsafe { SHCreateStdEnumFmtEtc(&formats) }
    }

    fn DAdvise(
        &self,
        _pformatetc: *const FORMATETC,
        _advf: u32,
        _padvsink: Option<&IAdviseSink>,
    ) -> WinResult<u32> {
        Err(Error::from(E_NOTIMPL))
    }

    fn DUnadvise(&self, _dwconnection: u32) -> WinResult<()> {
        Err(Error::from(E_NOTIMPL))
    }

    fn EnumDAdvise(&self) -> WinResult<IEnumSTATDATA> {
        Err(Error::from(E_NOTIMPL))
    }
}

/// Standard COM `IDropSource` completing on primary button release and cancelling on Escape.
#[implement(IDropSource)]
struct StowDropSource;

impl IDropSource_Impl for StowDropSource_Impl {
    fn QueryContinueDrag(&self, fescapepressed: BOOL, grfkeystate: MODIFIERKEYS_FLAGS) -> HRESULT {
        if fescapepressed.as_bool() {
            return DRAGDROP_S_CANCEL;
        }
        if (grfkeystate.0 & MK_LBUTTON.0) == 0 {
            return DRAGDROP_S_DROP;
        }
        S_OK
    }

    fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// Runs a real synchronous Windows OLE `DoDragDrop` loop from the UI STA thread.
///
/// Must be invoked on a thread initialized with `OleInitialize`.
pub fn start_drag_out(
    hwnd: HWND,
    payload: DragPayload,
    ghost: Option<DragGhostBitmap>,
) -> Result<DragOutOutcome, PlatformError> {
    let data_obj: IDataObject = StowDataObject::new(payload).into();
    let drop_source: IDropSource = StowDropSource.into();

    // Attach optional native Shell drag image via `IDragSourceHelper`.
    // SAFETY: Standard COM instantiation of `CLSID_DragDropHelper` on STA thread.
    unsafe {
        let mut owned_ghost = ghost;
        if let Ok(helper) = CoCreateInstance::<_, IDragSourceHelper>(
            &CLSID_DragDropHelper,
            None,
            CLSCTX_INPROC_SERVER,
        ) {
            if let Some(bmp) = owned_ghost.take() {
                let sh_img = SHDRAGIMAGE {
                    sizeDragImage: SIZE {
                        cx: bmp.width,
                        cy: bmp.height,
                    },
                    ptOffset: POINT {
                        x: bmp.offset_x,
                        y: bmp.offset_y,
                    },
                    hbmpDragImage: bmp.hbitmap,
                    crColorKey: COLORREF(bmp.color_key),
                };
                // Per MSDN, `InitializeFromBitmap` takes ownership of `hbmpDragImage`
                // on success; on failure, the caller must delete it to prevent leaks.
                if helper.InitializeFromBitmap(&sh_img, &data_obj).is_err() {
                    let _ = DeleteObject(bmp.hbitmap);
                }
            } else if !hwnd.0.is_null() {
                let pt = POINT::default();
                let _ = helper.InitializeFromWindow(hwnd, Some(&pt), &data_obj);
            }
        }
        if let Some(bmp) = owned_ghost {
            let _ = DeleteObject(bmp.hbitmap);
        }
    }

    let allowed = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
    let mut effect = DROPEFFECT(0);

    // SAFETY: Both COM objects are valid and live for the duration of `DoDragDrop`.
    let hr = unsafe { DoDragDrop(&data_obj, &drop_source, allowed, &mut effect) };

    if hr == DRAGDROP_S_DROP {
        if (effect.0 & DROPEFFECT_MOVE.0) != 0 {
            Ok(DragOutOutcome::Moved)
        } else if (effect.0 & DROPEFFECT_LINK.0) != 0 {
            Ok(DragOutOutcome::Linked)
        } else if (effect.0 & DROPEFFECT_COPY.0) != 0 {
            Ok(DragOutOutcome::Copied)
        } else {
            Ok(DragOutOutcome::Cancelled)
        }
    } else if hr == DRAGDROP_S_CANCEL || hr == S_OK {
        Ok(DragOutOutcome::Cancelled)
    } else {
        Err(PlatformError::Os(format!(
            "DoDragDrop failed with HRESULT 0x{:08X}",
            hr.0 as u32
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

    struct OleGuard;
    impl OleGuard {
        fn init() -> Self {
            // SAFETY: STA OLE init for COM tests on this test thread.
            let _ = unsafe { OleInitialize(None) };
            Self
        }
    }
    impl Drop for OleGuard {
        fn drop(&mut self) {
            // SAFETY: Matches `OleInitialize`.
            unsafe { OleUninitialize() };
        }
    }

    #[test]
    fn data_object_hdrop_round_trip_preserves_multi_drive_unicode_paths() {
        let _ole = OleGuard::init();
        let paths = vec![
            PathBuf::from(r"C:\Samples\Documents\résumé final.pdf"),
            PathBuf::from(r"D:\Photos\été 2026\plage.png"),
        ];
        let obj: IDataObject = StowDataObject::new(DragPayload::Paths(paths.clone())).into();

        let fmt = make_format_etc(CF_HDROP.0);
        // SAFETY: Valid COM call on our `IDataObject`.
        unsafe {
            assert_eq!(obj.QueryGetData(&fmt), S_OK);
            let mut med = obj.GetData(&fmt).expect("GetData(CF_HDROP)");
            assert_eq!(med.tymed, TYMED_HGLOBAL.0 as u32);

            let hdrop = HDROP(med.u.hGlobal.0);
            let count = DragQueryFileW(hdrop, u32::MAX, None);
            assert_eq!(count as usize, paths.len());

            let mut decoded = Vec::new();
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, None) as usize;
                let mut buf = vec![0u16; len + 1];
                DragQueryFileW(hdrop, i, Some(&mut buf));
                decoded.push(PathBuf::from(OsString::from_wide(&buf[..len])));
            }
            ReleaseStgMedium(&mut med);
            assert_eq!(decoded, paths);
        }
    }

    #[test]
    fn data_object_unicode_text_round_trip() {
        let _ole = OleGuard::init();
        let text = "Hello Stow — café 🚀".to_owned();
        let obj: IDataObject = StowDataObject::new(DragPayload::Text(text.clone())).into();

        let fmt = make_format_etc(CF_UNICODETEXT.0);
        // SAFETY: Valid COM call on our `IDataObject`.
        unsafe {
            assert_eq!(obj.QueryGetData(&fmt), S_OK);
            let mut med = obj.GetData(&fmt).expect("GetData(CF_UNICODETEXT)");
            let ptr = GlobalLock(med.u.hGlobal) as *const u16;
            assert!(!ptr.is_null());
            let mut len = 0usize;
            while *ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            let decoded = String::from_utf16_lossy(slice);
            let _ = GlobalUnlock(med.u.hGlobal);
            ReleaseStgMedium(&mut med);
            assert_eq!(decoded, text);
        }
    }

    #[test]
    fn data_object_set_data_and_enum_format_etc_work_for_drag_helper() {
        let _ole = OleGuard::init();
        let obj: IDataObject =
            StowDataObject::new(DragPayload::Paths(vec![PathBuf::from(r"C:\test.txt")])).into();

        // SAFETY: Valid COM calls verifying `SetData` + `GetData` + `EnumFormatEtc`.
        unsafe {
            let custom_cf = RegisterClipboardFormatW(w!("StowTestDragImageBits")) as u16;
            let fmt = make_format_etc(custom_cf);
            let payload_bytes = [0xDEu8, 0xAD, 0xBE, 0xEF];
            let hmem = alloc_hglobal_bytes(&payload_bytes).expect("alloc");
            let med = STGMEDIUM {
                tymed: TYMED_HGLOBAL.0 as u32,
                u: STGMEDIUM_0 { hGlobal: hmem },
                pUnkForRelease: std::mem::ManuallyDrop::new(None),
            };
            obj.SetData(&fmt, &med, TRUE).expect("SetData");

            assert_eq!(obj.QueryGetData(&fmt), S_OK);
            let mut read_back = obj.GetData(&fmt).expect("GetData custom");
            let ptr = GlobalLock(read_back.u.hGlobal) as *const u8;
            let slice = std::slice::from_raw_parts(ptr, payload_bytes.len());
            assert_eq!(slice, &payload_bytes);
            let _ = GlobalUnlock(read_back.u.hGlobal);
            ReleaseStgMedium(&mut read_back);

            // Verify EnumFormatEtc lists CF_HDROP, Preferred DropEffect, and our custom format.
            let enumerator = obj
                .EnumFormatEtc(DATADIR_GET.0 as u32)
                .expect("EnumFormatEtc");
            let mut out = [FORMATETC::default(); 8];
            let mut fetched = 0u32;
            let _ = enumerator.Next(&mut out, Some(&mut fetched));
            let cfs: Vec<u16> = out[..fetched as usize].iter().map(|f| f.cfFormat).collect();
            assert!(cfs.contains(&CF_HDROP.0));
            assert!(cfs.contains(&custom_cf));
        }
    }
}
