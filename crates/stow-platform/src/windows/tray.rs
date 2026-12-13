//! Native Windows System Tray icon (`Shell_NotifyIconW`) with an in-memory
//! rendered ARGB icon and contextual popup menu.

use crate::traits::PlatformError;
use std::ffi::c_void;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP, HDC,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos,
    PostMessageW, RegisterWindowMessageW, SetForegroundWindow, TrackPopupMenuEx, HICON, ICONINFO,
    MF_CHECKED, MF_ENABLED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, TPM_NONOTIFY,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_NULL,
};

const TRAY_UID: u32 = 1;

const ID_TOGGLE_VISIBILITY: usize = 1001;
const ID_PASTE_CLIPBOARD: usize = 1006;
const ID_TOGGLE_PAUSE_SHAKE: usize = 1002;
const ID_CLEAR_SHELF: usize = 1003;
const ID_TOGGLE_STARTUP: usize = 1004;
const ID_QUIT: usize = 1005;

/// Actions selectable from the System Tray context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ToggleVisibility,
    PasteClipboard,
    TogglePauseShake,
    ClearShelf,
    ToggleLaunchAtStartup,
    Quit,
}

impl TrayCommand {
    fn from_menu_id(id: u32) -> Option<Self> {
        match id as usize {
            ID_TOGGLE_VISIBILITY => Some(Self::ToggleVisibility),
            ID_PASTE_CLIPBOARD => Some(Self::PasteClipboard),
            ID_TOGGLE_PAUSE_SHAKE => Some(Self::TogglePauseShake),
            ID_CLEAR_SHELF => Some(Self::ClearShelf),
            ID_TOGGLE_STARTUP => Some(Self::ToggleLaunchAtStartup),
            ID_QUIT => Some(Self::Quit),
            _ => None,
        }
    }
}

/// Snapshot of application state used to render checkmarks and labels in the
/// tray context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrayMenuState {
    pub is_visible: bool,
    pub shake_paused: bool,
    pub has_items: bool,
    pub launch_at_startup: bool,
    pub french: bool,
}

/// Returns the broadcast window message ID sent by Explorer whenever the
/// taskbar is recreated (so the tray icon can be re-registered).
pub fn taskbar_created_message() -> u32 {
    // SAFETY: Standard Win32 message name registration.
    unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }
}

/// RAII wrapper around Stow's System Tray notification icon.
pub struct TrayIcon {
    hwnd: HWND,
    callback_msg: u32,
    hicon: HICON,
}

impl std::fmt::Debug for TrayIcon {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrayIcon")
            .field("hwnd", &self.hwnd)
            .field("callback_msg", &self.callback_msg)
            .finish()
    }
}

impl TrayIcon {
    /// Creates an in-memory Stow tray icon and registers it with the Windows
    /// notification area.
    pub fn new(hwnd: HWND, callback_msg: u32) -> Result<Self, PlatformError> {
        let hicon = create_stow_icon()?;
        let tray = Self {
            hwnd,
            callback_msg,
            hicon,
        };
        tray.add_to_shell()?;
        Ok(tray)
    }

    /// Re-registers the icon with the shell (e.g. after `TaskbarCreated`).
    pub fn recreate(&self) -> Result<(), PlatformError> {
        self.add_to_shell()
    }

    fn build_nid(&self) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_UID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: self.callback_msg,
            hIcon: self.hicon,
            ..Default::default()
        };
        let tip: Vec<u16> = "Stow — Floating Shelf".encode_utf16().collect();
        let len = tip.len().min(nid.szTip.len().saturating_sub(1));
        nid.szTip[..len].copy_from_slice(&tip[..len]);
        nid
    }

    fn add_to_shell(&self) -> Result<(), PlatformError> {
        let nid = self.build_nid();
        // SAFETY: Valid initialized `NOTIFYICONDATAW` pointing to our HWND and HICON.
        let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool();
        if !ok {
            return Err(PlatformError::Os(
                "Shell_NotifyIconW(NIM_ADD) failed".to_owned(),
            ));
        }
        Ok(())
    }

    /// Displays the native Win32 popup context menu at the cursor position and
    /// returns the selected [`TrayCommand`], if any.
    pub fn show_context_menu(&self, state: TrayMenuState) -> Option<TrayCommand> {
        // SAFETY: Standard Win32 popup menu creation, tracking, and cleanup.
        unsafe {
            let hmenu = CreatePopupMenu().ok()?;

            let toggle_label: PCWSTR = match (state.french, state.is_visible) {
                (true, true) => w!("Masquer l'étagère"),
                (true, false) => w!("Afficher l'étagère"),
                (false, true) => w!("Hide Shelf"),
                (false, false) => w!("Show Shelf"),
            };
            let _ = AppendMenuW(hmenu, MF_STRING, ID_TOGGLE_VISIBILITY, toggle_label);

            let paste_label: PCWSTR = if state.french {
                w!("Coller depuis le presse-papiers")
            } else {
                w!("Paste from Clipboard")
            };
            let _ = AppendMenuW(hmenu, MF_STRING, ID_PASTE_CLIPBOARD, paste_label);
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());

            let pause_flags = MF_STRING
                | if state.shake_paused {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                };
            let pause_label: PCWSTR = if state.french {
                w!("Mettre la secousse en pause")
            } else {
                w!("Pause Shake Detection")
            };
            let _ = AppendMenuW(hmenu, pause_flags, ID_TOGGLE_PAUSE_SHAKE, pause_label);

            let clear_flags = MF_STRING
                | if state.has_items {
                    MF_ENABLED
                } else {
                    MF_GRAYED
                };
            let clear_label: PCWSTR = if state.french {
                w!("Vider l'étagère")
            } else {
                w!("Clear Shelf")
            };
            let _ = AppendMenuW(hmenu, clear_flags, ID_CLEAR_SHELF, clear_label);

            let startup_flags = MF_STRING
                | if state.launch_at_startup {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                };
            let startup_label: PCWSTR = if state.french {
                w!("Lancer au démarrage de Windows")
            } else {
                w!("Launch at Startup")
            };
            let _ = AppendMenuW(hmenu, startup_flags, ID_TOGGLE_STARTUP, startup_label);

            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
            let quit_label: PCWSTR = if state.french {
                w!("Quitter Stow")
            } else {
                w!("Quit Stow")
            };
            let _ = AppendMenuW(hmenu, MF_STRING, ID_QUIT, quit_label);

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);

            // Documented Win32 requirement so clicking outside dismisses the menu.
            let _ = SetForegroundWindow(self.hwnd);
            let chosen = TrackPopupMenuEx(
                hmenu,
                (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY).0,
                pt.x,
                pt.y,
                self.hwnd,
                None,
            );
            let _ = PostMessageW(self.hwnd, WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(hmenu);

            if chosen.0 > 0 {
                TrayCommand::from_menu_id(chosen.0 as u32)
            } else {
                None
            }
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_UID,
            ..Default::default()
        };
        // SAFETY: Removes our tray icon and frees the in-memory HICON.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            let _ = DestroyIcon(self.hicon);
        }
    }
}

/// Generates a crisp 32x32 ARGB Stow icon directly in memory (zero external `.ico` files).
fn create_stow_icon() -> Result<HICON, PlatformError> {
    const SIZE: i32 = 32;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SIZE,
            biHeight: -SIZE, // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits_ptr: *mut c_void = std::ptr::null_mut();
    // SAFETY: Creates a 32x32 32-bit BGRA DIB section, paints Stow's minimalist
    // rounded shelf glyph, and constructs an HICON via `CreateIconIndirect`.
    unsafe {
        let color_bmp: HBITMAP =
            CreateDIBSection(HDC::default(), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
                .map_err(|e| PlatformError::Os(format!("CreateDIBSection failed: {e}")))?;

        if bits_ptr.is_null() {
            let _ = DeleteObject(color_bmp);
            return Err(PlatformError::Os(
                "CreateDIBSection returned null pixel buffer".to_owned(),
            ));
        }

        let pixels = std::slice::from_raw_parts_mut(bits_ptr as *mut u32, (SIZE * SIZE) as usize);
        paint_icon_pixels(pixels, SIZE as usize);

        // 1-bit all-zero AND mask (alpha channel in `color_bmp` controls transparency).
        let mask_bytes = vec![0u8; ((SIZE * SIZE) / 8) as usize];
        let mask_bmp: HBITMAP =
            CreateBitmap(SIZE, SIZE, 1, 1, Some(mask_bytes.as_ptr() as *const c_void));

        let icon_info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let icon_res = CreateIconIndirect(&icon_info);
        let _ = DeleteObject(color_bmp);
        let _ = DeleteObject(mask_bmp);

        icon_res.map_err(|e| PlatformError::Os(format!("CreateIconIndirect failed: {e}")))
    }
}

/// Renders Stow's Pocket Dock icon (obsidian squircle, peeking coral & white cards,
/// and electric-blue notched pocket) into a 32-bit BGRA buffer.
fn paint_icon_pixels(pixels: &mut [u32], size: usize) {
    let inv = 1.0 / (size as f32);
    let aa = 1.15 * inv;

    let sd_rbox = |px: f32, py: f32, bx: f32, by: f32, r: f32| -> f32 {
        let qx = px.abs() - (bx - r);
        let qy = py.abs() - (by - r);
        qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
    };
    let smoothstep = |e0: f32, e1: f32, x: f32| -> f32 {
        let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    let lerp = |a: f32, b: f32, t: f32| -> f32 { a + (b - a) * t };
    let bgra = |r: f32, g: f32, b: f32, a: f32| -> u32 {
        let rb = r.round().clamp(0.0, 255.0) as u32;
        let gb = g.round().clamp(0.0, 255.0) as u32;
        let bb = b.round().clamp(0.0, 255.0) as u32;
        let ab = a.round().clamp(0.0, 255.0) as u32;
        bb | (gb << 8) | (rb << 16) | (ab << 24)
    };

    for y in 0..size {
        let v = (y as f32 + 0.5) * inv;
        for x in 0..size {
            let u = (x as f32 + 0.5) * inv;
            let idx = y * size + x;

            let d_outer = sd_rbox(u - 0.5, v - 0.5, 0.453, 0.453, 0.226);
            let outer_cov = smoothstep(aa, -aa, d_outer);
            if outer_cov <= 0.001 {
                pixels[idx] = 0;
                continue;
            }

            let mut r = lerp(30.0, 11.0, v);
            let mut g = lerp(41.0, 17.0, v);
            let mut b = lerp(59.0, 32.0, v);

            // Crisp hairline border
            let border = smoothstep(0.045, 0.015, -d_outer) * smoothstep(0.0, 0.01, -d_outer);
            r = lerp(r, 255.0, border * 0.26);
            g = lerp(g, 255.0, border * 0.26);
            b = lerp(b, 255.0, border * 0.26);

            // Peeking coral card
            let c_coral = smoothstep(aa, -aa, sd_rbox(u - 0.5, v - 0.359, 0.219, 0.172, 0.078));
            r = lerp(r, 255.0, c_coral);
            g = lerp(g, 102.0, c_coral);
            b = lerp(b, 46.0, c_coral);

            // Peeking white card
            let c_white = smoothstep(aa, -aa, sd_rbox(u - 0.5, v - 0.461, 0.273, 0.172, 0.086));
            r = lerp(r, 248.0, c_white);
            g = lerp(g, 250.0, c_white);
            b = lerp(b, 252.0, c_white);

            // Electric-blue notched pocket
            let d_pbox = sd_rbox(u - 0.5, v - 0.617, 0.328, 0.203, 0.135);
            let d_notch = ((u - 0.5).powi(2) + (v - 0.414).powi(2)).sqrt() - 0.105;
            let c_pocket = smoothstep(aa, -aa, d_pbox.max(-d_notch));
            let pt = ((v - 0.41) / 0.41).clamp(0.0, 1.0);
            r = lerp(r, lerp(59.0, 29.0, pt), c_pocket);
            g = lerp(g, lerp(130.0, 78.0, pt), c_pocket);
            b = lerp(b, lerp(246.0, 216.0, pt), c_pocket);

            // Subtle grip pill
            let c_grip = smoothstep(aa, -aa, sd_rbox(u - 0.5, v - 0.684, 0.094, 0.022, 0.020));
            r = lerp(r, 255.0, c_grip * 0.48);
            g = lerp(g, 255.0, c_grip * 0.48);
            b = lerp(b, 255.0, c_grip * 0.48);

            pixels[idx] = bgra(r, g, b, outer_cov * 255.0);
        }
    }
}
