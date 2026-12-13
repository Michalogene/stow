//! Windows system theme detection (`AppsUseLightTheme`) and `WM_SETTINGCHANGE`
//! refresh helpers.

use crate::traits::SystemTheme;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WIN32_ERROR};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE,
    REG_DWORD, REG_VALUE_TYPE,
};

const PERSONALIZE_SUBKEY: PCWSTR =
    w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
const APPS_USE_LIGHT_THEME: PCWSTR = w!("AppsUseLightTheme");

/// Detects the current Windows app theme preference from the registry
/// (`AppsUseLightTheme`). Falls back to [`SystemTheme::Dark`] if unavailable.
pub fn detect_system_theme() -> SystemTheme {
    let mut hkey = HKEY::default();
    // SAFETY: Read-only registry open on HKCU Personalize key.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PERSONALIZE_SUBKEY,
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        )
    };
    if status != WIN32_ERROR(0) {
        return SystemTheme::Dark;
    }

    let mut reg_type = REG_VALUE_TYPE(0);
    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: Querying DWORD value into properly aligned `u32` buffer.
    let query = unsafe {
        RegQueryValueExW(
            hkey,
            APPS_USE_LIGHT_THEME,
            None,
            Some(&mut reg_type),
            Some(&mut value as *mut u32 as *mut u8),
            Some(&mut size),
        )
    };
    // SAFETY: Always close opened registry handle.
    unsafe {
        let _ = RegCloseKey(hkey);
    }

    if query == WIN32_ERROR(0) && reg_type == REG_DWORD {
        if value == 0 {
            SystemTheme::Dark
        } else {
            SystemTheme::Light
        }
    } else {
        SystemTheme::Dark
    }
}

/// Applies the dark/light titlebar & chrome attribute (`DWMWA_USE_IMMERSIVE_DARK_MODE`)
/// to `hwnd`. Gracefully ignored on older Windows 10 builds.
pub fn apply_dwm_theme(hwnd: HWND, theme: SystemTheme) {
    let dark: i32 = match theme {
        SystemTheme::Dark => 1,
        SystemTheme::Light => 0,
    };
    // SAFETY: Standard DWM window attribute on our live HWND.
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const i32 as *const std::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        )
    };
}

/// Returns `true` if a `WM_SETTINGCHANGE` message (`lparam`) indicates a
/// Windows color/theme update (`"ImmersiveColorSet"` or broadcast null).
pub fn is_theme_setting_change(lparam: LPARAM) -> bool {
    if lparam.0 == 0 {
        return true;
    }
    // SAFETY: On `WM_SETTINGCHANGE`, a non-null `lparam` points to a
    // NUL-terminated UTF-16 policy/area name string owned by Windows.
    let ptr = lparam.0 as *const u16;
    let mut len = 0usize;
    while len < 128 {
        let ch = unsafe { *ptr.add(len) };
        if ch == 0 {
            break;
        }
        len += 1;
    }
    // SAFETY: `ptr` was validated up to `len` non-NUL `u16` elements above.
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    let area = String::from_utf16_lossy(slice);
    area.eq_ignore_ascii_case("ImmersiveColorSet")
        || area.eq_ignore_ascii_case("WindowsThemeElement")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_valid_theme_without_panicking() {
        let theme = detect_system_theme();
        assert!(matches!(theme, SystemTheme::Dark | SystemTheme::Light));
    }

    #[test]
    fn recognizes_immersive_color_set_setting_change() {
        let wide: Vec<u16> = "ImmersiveColorSet\0".encode_utf16().collect();
        assert!(is_theme_setting_change(LPARAM(wide.as_ptr() as isize)));
        assert!(is_theme_setting_change(LPARAM(0)));

        let other: Vec<u16> = "Environment\0".encode_utf16().collect();
        assert!(!is_theme_setting_change(LPARAM(other.as_ptr() as isize)));
    }
}
