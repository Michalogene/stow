//! Native Windows Shell item helpers: open file with default app, reveal in
//! Windows Explorer, per-item context menu, and Windows UI language detection.

use crate::traits::PlatformError;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Globalization::GetUserDefaultUILanguage;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, PostMessageW, SetForegroundWindow,
    TrackPopupMenuEx, MF_ENABLED, MF_GRAYED, MF_SEPARATOR, MF_STRING, SW_SHOWNORMAL, TPM_NONOTIFY,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_NULL,
};

const ID_ITEM_OPEN: usize = 2001;
const ID_ITEM_REVEAL: usize = 2002;
const ID_ITEM_COPY: usize = 2003;
const ID_ITEM_REMOVE: usize = 2004;

/// Actions available from a shelf item's right-click context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemContextAction {
    Open,
    RevealInExplorer,
    Copy,
    Remove,
}

/// Localized menu strings passed into [`show_item_context_menu`].
#[derive(Debug, Clone, Copy)]
pub struct ItemContextLabels<'a> {
    pub open: &'a str,
    pub reveal: &'a str,
    pub copy: &'a str,
    pub remove: &'a str,
}

/// Returns `true` when the active Windows user UI language is French (`LANG_FRENCH = 0x0C`).
pub fn detect_system_is_french() -> bool {
    // SAFETY: Pure read-only Win32 locale query.
    let lang_id = unsafe { GetUserDefaultUILanguage() };
    (lang_id & 0x03FF) == 0x000C
}

/// Opens a file or folder with its default Windows application via `ShellExecuteW`.
pub fn open_path_default(path: &Path) -> Result<(), PlatformError> {
    let wide = to_wide_null(path);
    // SAFETY: Standard `ShellExecuteW` "open" invocation.
    let res = unsafe {
        ShellExecuteW(
            HWND::default(),
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (res.0 as isize) <= 32 {
        return Err(PlatformError::Os(format!(
            "ShellExecuteW failed with code {}",
            res.0 as isize
        )));
    }
    Ok(())
}

/// Opens Windows Explorer with `path` selected (`explorer.exe /select,"<path>"`).
pub fn reveal_in_explorer(path: &Path) -> Result<(), PlatformError> {
    let args = format!("/select,\"{}\"", path.display());
    let wide_args: Vec<u16> = args.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: Standard `ShellExecuteW` launch of Windows Explorer.
    let res = unsafe {
        ShellExecuteW(
            HWND::default(),
            w!("open"),
            w!("explorer.exe"),
            PCWSTR(wide_args.as_ptr()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (res.0 as isize) <= 32 {
        return Err(PlatformError::Os(format!(
            "Explorer reveal failed with code {}",
            res.0 as isize
        )));
    }
    Ok(())
}

/// Shows a native Win32 popup context menu for a single staged shelf item.
pub fn show_item_context_menu(
    hwnd: HWND,
    is_filesystem_item: bool,
    exists_on_disk: bool,
    labels: ItemContextLabels<'_>,
) -> Option<ItemContextAction> {
    let open_w = to_wide_str(labels.open);
    let reveal_w = to_wide_str(labels.reveal);
    let copy_w = to_wide_str(labels.copy);
    let remove_w = to_wide_str(labels.remove);

    // SAFETY: Standard Win32 popup menu creation, tracking, and cleanup.
    unsafe {
        let hmenu = CreatePopupMenu().ok()?;

        if is_filesystem_item {
            let fs_flags = MF_STRING
                | if exists_on_disk {
                    MF_ENABLED
                } else {
                    MF_GRAYED
                };
            let _ = AppendMenuW(hmenu, fs_flags, ID_ITEM_OPEN, PCWSTR(open_w.as_ptr()));
            let _ = AppendMenuW(hmenu, fs_flags, ID_ITEM_REVEAL, PCWSTR(reveal_w.as_ptr()));
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        }

        let _ = AppendMenuW(hmenu, MF_STRING, ID_ITEM_COPY, PCWSTR(copy_w.as_ptr()));
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(hmenu, MF_STRING, ID_ITEM_REMOVE, PCWSTR(remove_w.as_ptr()));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);

        let _ = SetForegroundWindow(hwnd);
        let chosen = TrackPopupMenuEx(
            hmenu,
            (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY).0,
            pt.x,
            pt.y,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(hmenu);

        match chosen.0 as usize {
            ID_ITEM_OPEN => Some(ItemContextAction::Open),
            ID_ITEM_REVEAL => Some(ItemContextAction::RevealInExplorer),
            ID_ITEM_COPY => Some(ItemContextAction::Copy),
            ID_ITEM_REMOVE => Some(ItemContextAction::Remove),
            _ => None,
        }
    }
}

fn to_wide_null(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn to_wide_str(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
