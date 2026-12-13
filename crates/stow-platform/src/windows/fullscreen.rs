//! Fullscreen game and presentation mode detection.
//!
//! Keeps Stow completely silent during exclusive Direct3D games, borderless
//! fullscreen games, and presentation mode without installing hooks or
//! inspecting other processes' memory.

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetDesktopWindow, GetForegroundWindow, GetShellWindow, GetWindowLongW,
    GetWindowRect, GWL_STYLE, WS_CAPTION,
};

/// Returns `true` if a fullscreen game, exclusive D3D app, or presentation mode
/// is currently active and Stow should suppress shake summoning.
pub fn is_fullscreen_app_active() -> bool {
    // 1. Official Windows Shell query for D3D exclusive fullscreen / presentation.
    //    Note: We intentionally do NOT treat `QUNS_BUSY` as a fullscreen game
    //    because Windows 11 can report `QUNS_BUSY` during Focus Assist / desktop
    //    states and would silently block shake-to-summon.
    // SAFETY: `SHQueryUserNotificationState` takes no pointers and returns a plain enum.
    if let Ok(state) = unsafe { SHQueryUserNotificationState() } {
        if state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_PRESENTATION_MODE {
            return true;
        }
    }

    // 2. Fallback heuristic for borderless windowed fullscreen games:
    //    covers the full monitor bounds AND lacks a standard window caption.
    is_foreground_borderless_fullscreen()
}

fn is_foreground_borderless_fullscreen() -> bool {
    // SAFETY: Read-only Win32 window queries on the current foreground HWND.
    unsafe {
        let fg: HWND = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        if fg == GetDesktopWindow() || fg == GetShellWindow() {
            return false;
        }

        // Ignore Windows desktop & shell chrome windows.
        let mut class_buf = [0u16; 128];
        let len = GetClassNameW(fg, &mut class_buf) as usize;
        if len > 0 {
            let class_name = String::from_utf16_lossy(&class_buf[..len]);
            if matches!(
                class_name.as_str(),
                "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "Windows.UI.Core.CoreWindow"
            ) {
                return false;
            }
        }

        let style = GetWindowLongW(fg, GWL_STYLE) as u32;
        let has_caption = (style & WS_CAPTION.0) == WS_CAPTION.0;
        if has_caption {
            // Normal maximized apps (even with auto-hidden taskbar) have a caption.
            return false;
        }

        let mut win_rect = RECT::default();
        if GetWindowRect(fg, &mut win_rect).is_err() {
            return false;
        }

        let hmon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        if hmon.is_invalid() {
            return false;
        }
        let mut mon_info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut mon_info).as_bool() {
            return false;
        }

        let mon = mon_info.rcMonitor;
        win_rect.left <= mon.left
            && win_rect.top <= mon.top
            && win_rect.right >= mon.right
            && win_rect.bottom >= mon.bottom
    }
}
