//! Native Windows clipboard helpers for copying text/paths AND pasting files
//! (`CF_HDROP`), screenshots/images (`CF_DIB`), or text (`CF_UNICODETEXT`) into Stow.

use crate::traits::{DragPayload, PlatformError};
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::Graphics::Gdi::{BITMAPINFOHEADER, BI_BITFIELDS};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::System::Ole::{CF_DIB, CF_HDROP, CF_UNICODETEXT};
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

static PASTE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Copies UTF-8 `text` onto the Windows clipboard as `CF_UNICODETEXT`.
pub fn copy_unicode_text(owner: Option<HWND>, text: &str) -> Result<(), PlatformError> {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    // SAFETY: Standard Win32 clipboard sequence. Ownership of `hmem` transfers
    // to Windows only when `SetClipboardData` succeeds; otherwise we free it.
    unsafe {
        let hmem: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, byte_len)
            .map_err(|e| PlatformError::Os(format!("GlobalAlloc failed: {e}")))?;

        let ptr = GlobalLock(hmem) as *mut u16;
        if ptr.is_null() {
            let _ = GlobalFree(hmem);
            return Err(PlatformError::Os("GlobalLock returned null".into()));
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        let _ = GlobalUnlock(hmem);

        if OpenClipboard(owner.unwrap_or_default()).is_err() {
            let _ = GlobalFree(hmem);
            return Err(PlatformError::Os("OpenClipboard failed".into()));
        }

        let result = (|| -> Result<(), PlatformError> {
            EmptyClipboard()
                .map_err(|e| PlatformError::Os(format!("EmptyClipboard failed: {e}")))?;
            SetClipboardData(CF_UNICODETEXT.0 as u32, HANDLE(hmem.0))
                .map_err(|e| PlatformError::Os(format!("SetClipboardData failed: {e}")))?;
            Ok(())
        })();

        let _ = CloseClipboard();

        if result.is_err() {
            let _ = GlobalFree(hmem);
        }
        result
    }
}

/// Reads the richest supported payload currently on the Windows clipboard:
/// 1. `CF_HDROP` (files/folders copied from Explorer) -> `(DragPayload::Paths, is_temp=false)`
/// 2. `CF_DIB` (screenshots from `Win+Shift+S` or copied browser images) -> materialized
///    `.bmp` in `temp_dir` with `is_temp=true`
/// 3. `CF_UNICODETEXT` (plain text) -> `(DragPayload::Text, is_temp=false)`
pub fn read_clipboard_payload(
    owner: Option<HWND>,
    temp_dir: &Path,
) -> Result<Option<(DragPayload, bool)>, PlatformError> {
    // SAFETY: Standard Win32 clipboard read lifecycle (`OpenClipboard`..`CloseClipboard`).
    unsafe {
        if OpenClipboard(owner.unwrap_or_default()).is_err() {
            return Err(PlatformError::Os("OpenClipboard failed".into()));
        }

        let res = (|| -> Result<Option<(DragPayload, bool)>, PlatformError> {
            // 1. Files / folders (`CF_HDROP`)
            if IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok() {
                if let Ok(handle) = GetClipboardData(CF_HDROP.0 as u32) {
                    let hdrop = HDROP(handle.0);
                    let count = DragQueryFileW(hdrop, u32::MAX, None);
                    if count > 0 {
                        let mut paths = Vec::with_capacity(count as usize);
                        for i in 0..count {
                            let len = DragQueryFileW(hdrop, i, None) as usize;
                            if len == 0 {
                                continue;
                            }
                            let mut buf = vec![0u16; len + 1];
                            DragQueryFileW(hdrop, i, Some(&mut buf));
                            paths.push(PathBuf::from(OsString::from_wide(&buf[..len])));
                        }
                        if !paths.is_empty() {
                            return Ok(Some((DragPayload::Paths(paths), false)));
                        }
                    }
                }
            }

            // 2. Bitmap / screenshot (`CF_DIB`)
            if IsClipboardFormatAvailable(CF_DIB.0 as u32).is_ok() {
                if let Ok(handle) = GetClipboardData(CF_DIB.0 as u32) {
                    let hmem = HGLOBAL(handle.0);
                    let size = GlobalSize(hmem);
                    let ptr = GlobalLock(hmem) as *const u8;
                    if !ptr.is_null() && size >= std::mem::size_of::<BITMAPINFOHEADER>() {
                        let dib_slice = std::slice::from_raw_parts(ptr, size);
                        let bmp = wrap_dib_as_bmp(dib_slice);
                        let _ = GlobalUnlock(hmem);
                        if let Some(bmp_bytes) = bmp {
                            let seq = PASTE_SEQ.fetch_add(1, Ordering::Relaxed);
                            let out_path = temp_dir.join(format!("clipboard-image-{seq}.bmp"));
                            std::fs::write(&out_path, bmp_bytes).map_err(|e| {
                                PlatformError::Os(format!("Failed writing clipboard image: {e}"))
                            })?;
                            return Ok(Some((DragPayload::Paths(vec![out_path]), true)));
                        }
                    } else if !ptr.is_null() {
                        let _ = GlobalUnlock(hmem);
                    }
                }
            }

            // 3. Unicode text (`CF_UNICODETEXT`)
            if IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_ok() {
                if let Ok(handle) = GetClipboardData(CF_UNICODETEXT.0 as u32) {
                    let hmem = HGLOBAL(handle.0);
                    let max_units = GlobalSize(hmem) / std::mem::size_of::<u16>();
                    let ptr = GlobalLock(hmem) as *const u16;
                    if !ptr.is_null() && max_units > 0 {
                        let mut len = 0usize;
                        while len < max_units && *ptr.add(len) != 0 {
                            len += 1;
                        }
                        let text = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
                        let _ = GlobalUnlock(hmem);
                        if !text.trim().is_empty() {
                            return Ok(Some((DragPayload::Text(text), false)));
                        }
                    } else if !ptr.is_null() {
                        let _ = GlobalUnlock(hmem);
                    }
                }
            }

            Ok(None)
        })();

        let _ = CloseClipboard();
        res
    }
}

/// Wraps a raw Win32 `CF_DIB` buffer in a standard 14-byte `BITMAPFILEHEADER`
/// so it forms a valid `.bmp` file readable by WIC, Explorer, and image tools.
fn wrap_dib_as_bmp(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < std::mem::size_of::<BITMAPINFOHEADER>() {
        return None;
    }
    let header_size = u32::from_le_bytes(dib[0..4].try_into().ok()?);
    if header_size < 40 || header_size as usize > dib.len() {
        return None;
    }
    let bit_count = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);
    let clr_used = u32::from_le_bytes(dib[32..36].try_into().ok()?);

    let palette_bytes: u32 = if clr_used > 0 {
        clr_used.checked_mul(4)?
    } else if bit_count <= 8 {
        (1u32 << bit_count).checked_mul(4)?
    } else if header_size == 40 && compression == BI_BITFIELDS.0 {
        // 3 DWORD color masks follow BITMAPINFOHEADER when compression == BI_BITFIELDS.
        12
    } else {
        0
    };

    let pixel_offset = 14u32.checked_add(header_size)?.checked_add(palette_bytes)?;
    let file_size = 14u32.checked_add(u32::try_from(dib.len()).ok()?)?;

    let mut out = Vec::with_capacity(file_size as usize);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&file_size.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&pixel_offset.to_le_bytes());
    out.extend_from_slice(dib);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_raw_dib_into_valid_bmp_header() {
        let mut dib = vec![0u8; 40 + 16];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes()); // biSize
        dib[4..8].copy_from_slice(&2i32.to_le_bytes()); // width
        dib[8..12].copy_from_slice(&2i32.to_le_bytes()); // height
        dib[12..14].copy_from_slice(&1u16.to_le_bytes()); // planes
        dib[14..16].copy_from_slice(&32u16.to_le_bytes()); // bpp
        let bmp = wrap_dib_as_bmp(&dib).expect("valid bmp");
        assert_eq!(&bmp[0..2], b"BM");
        assert_eq!(u32::from_le_bytes(bmp[2..6].try_into().unwrap()), 14 + 56);
        assert_eq!(u32::from_le_bytes(bmp[10..14].try_into().unwrap()), 54);
    }
}
