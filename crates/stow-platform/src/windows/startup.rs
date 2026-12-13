//! Launch-at-startup registration under
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Stow`.

use crate::traits::PlatformError;
use std::path::Path;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, WIN32_ERROR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};

const RUN_SUBKEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const VALUE_NAME: PCWSTR = w!("Stow");

/// Formats the quoted command string stored in the Windows `Run` registry value.
pub fn format_run_command(exe_path: &Path) -> String {
    format!("\"{}\"", exe_path.display())
}

/// Returns `true` if the `Stow` entry currently exists in the user's `Run` key.
pub fn is_launch_at_startup_enabled() -> Result<bool, PlatformError> {
    let mut hkey = HKEY::default();
    // SAFETY: Standard read-only registry open on HKCU Run key.
    let status =
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_SUBKEY, 0, KEY_QUERY_VALUE, &mut hkey) };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(false);
    }
    if status != WIN32_ERROR(0) {
        return Err(PlatformError::Os(format!(
            "RegOpenKeyExW(Run) failed with code {}",
            status.0
        )));
    }

    let mut data_len: u32 = 0;
    // SAFETY: Querying existence and length of the `Stow` value.
    let query =
        unsafe { RegQueryValueExW(hkey, VALUE_NAME, None, None, None, Some(&mut data_len)) };
    // SAFETY: Always close opened registry handle.
    unsafe {
        let _ = RegCloseKey(hkey);
    }

    match query {
        WIN32_ERROR(0) => Ok(data_len > 0),
        err if err == ERROR_FILE_NOT_FOUND => Ok(false),
        err => Err(PlatformError::Os(format!(
            "RegQueryValueExW(Stow) failed with code {}",
            err.0
        ))),
    }
}

/// Enables or disables launching the current `stow.exe` at Windows sign-in.
pub fn set_launch_at_startup(enabled: bool) -> Result<(), PlatformError> {
    let exe_path = std::env::current_exe()
        .map_err(|e| PlatformError::Os(format!("Failed to locate current executable: {e}")))?;
    set_launch_at_startup_for_exe(enabled, &exe_path)
}

/// Enables or disables the `Run\Stow` registry value pointing to `exe_path`.
pub fn set_launch_at_startup_for_exe(enabled: bool, exe_path: &Path) -> Result<(), PlatformError> {
    let mut hkey = HKEY::default();
    // SAFETY: Opens HKCU Run key with write permission.
    let status =
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_SUBKEY, 0, KEY_SET_VALUE, &mut hkey) };
    if status != WIN32_ERROR(0) {
        return Err(PlatformError::Os(format!(
            "RegOpenKeyExW(Run, KEY_SET_VALUE) failed with code {}",
            status.0
        )));
    }

    let result = if enabled {
        let cmd = format_run_command(exe_path);
        let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: Reinterpreting UTF-16 slice as bytes for `REG_SZ`.
        let bytes = unsafe {
            std::slice::from_raw_parts(
                wide.as_ptr() as *const u8,
                wide.len() * std::mem::size_of::<u16>(),
            )
        };
        // SAFETY: Writing NUL-terminated UTF-16 string to HKCU\...\Run\Stow.
        let set_res = unsafe { RegSetValueExW(hkey, VALUE_NAME, 0, REG_SZ, Some(bytes)) };
        if set_res == WIN32_ERROR(0) {
            Ok(())
        } else {
            Err(PlatformError::Os(format!(
                "RegSetValueExW(Stow) failed with code {}",
                set_res.0
            )))
        }
    } else {
        // SAFETY: Removing HKCU\...\Run\Stow value if present.
        let del_res = unsafe { RegDeleteValueW(hkey, VALUE_NAME) };
        if del_res == WIN32_ERROR(0) || del_res == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(PlatformError::Os(format!(
                "RegDeleteValueW(Stow) failed with code {}",
                del_res.0
            )))
        }
    };

    // SAFETY: Closing opened registry key.
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn quotes_executable_path_with_spaces() {
        let p = PathBuf::from(r"C:\Program Files\Stow\stow.exe");
        assert_eq!(
            format_run_command(&p),
            r#""C:\Program Files\Stow\stow.exe""#
        );
    }
}
