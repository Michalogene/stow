//! Windows 11 DWM visual surface helpers: Acrylic backdrop, extended glass
//! frame, native rounded corners, dark/light chrome, and clean hairline border.

use crate::traits::SystemTheme;
use std::ffi::c_void;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMSBT_TRANSIENTWINDOW,
    DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DWM_SYSTEMBACKDROP_TYPE,
};
use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
use windows::Win32::UI::Controls::MARGINS;

/// Active window backdrop capability reported by DWM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackdropMode {
    /// Windows 11 native Acrylic transient backdrop (`DWMSBT_TRANSIENTWINDOW`).
    Acrylic,
    /// Solid opaque surface fallback for Windows 10 or DWM-disabled environments.
    SolidFallback,
}

/// Configures the floating capsule window for native Windows 11 Acrylic glass:
/// - Extends DWM frame into the entire client area (`MARGINS { -1, -1, -1, -1 }`)
/// - Enables rounded corners (`DWMWCP_ROUND`)
/// - Applies Light/Dark immersive chrome (`DWMWA_USE_IMMERSIVE_DARK_MODE`)
/// - Requests `DWMSBT_TRANSIENTWINDOW` (Acrylic) with automatic fallback
/// - Hides the default DWM border (`DWMWA_COLOR_NONE`) so our Direct2D hairline
///   border can animate cleanly on `DragOver` without double-framing.
pub fn configure_capsule_surface(hwnd: HWND, theme: SystemTheme) -> BackdropMode {
    apply_theme_attributes(hwnd, theme);

    // SAFETY: Standard DWM calls on our owned top-level HWND.
    unsafe {
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const c_void,
            std::mem::size_of_val(&corner) as u32,
        );

        let no_border: u32 = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &no_border as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );

        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        let frame_ok = DwmExtendFrameIntoClientArea(hwnd, &margins).is_ok();

        let backdrop: DWM_SYSTEMBACKDROP_TYPE = DWMSBT_TRANSIENTWINDOW;
        let backdrop_ok = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &backdrop as *const _ as *const c_void,
            std::mem::size_of_val(&backdrop) as u32,
        )
        .is_ok();

        if frame_ok && backdrop_ok {
            BackdropMode::Acrylic
        } else {
            BackdropMode::SolidFallback
        }
    }
}

/// Updates DWM Dark/Light chrome attribute on `hwnd` (e.g. after `WM_SETTINGCHANGE`).
pub fn apply_theme_attributes(hwnd: HWND, theme: SystemTheme) {
    let dark: i32 = match theme {
        SystemTheme::Dark => 1,
        SystemTheme::Light => 0,
    };
    // SAFETY: Standard DWM window attribute on our live HWND.
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const i32 as *const c_void,
            std::mem::size_of::<i32>() as u32,
        )
    };
}

/// Hints to the Windows memory manager that idle pages may be trimmed from our
/// working set (called when the floating capsule hides into the System Tray).
pub fn trim_idle_working_set() {
    // SAFETY: Passing `usize::MAX` for both min and max is the documented Win32
    // convention for `SetProcessWorkingSetSize` to temporarily empty unused pages
    // from the current process's working set without imposing hard limits.
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}
