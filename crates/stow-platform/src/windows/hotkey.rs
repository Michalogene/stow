//! Global hotkey string parser (e.g. `"Ctrl+Alt+Space"`) and Win32
//! `RegisterHotKey` / `UnregisterHotKey` RAII guard.

use crate::traits::PlatformError;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL,
    MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE,
    VK_F1, VK_HOME, VK_INSERT, VK_LEFT, VK_LWIN, VK_MENU, VK_NEXT, VK_OEM_2, VK_OEM_3,
    VK_OEM_COMMA, VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_RWIN,
    VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};

/// Parsed Windows global hotkey specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeySpec {
    /// Bitmask of `MOD_CONTROL`, `MOD_ALT`, `MOD_SHIFT`, `MOD_WIN`.
    pub modifiers: u32,
    /// Win32 virtual-key code (`VK_*`).
    pub vk: u32,
}

/// Parses a human-readable hotkey descriptor such as `"Ctrl+Alt+Space"` or
/// `"Win+Shift+D"` into a [`HotkeySpec`].
///
/// At least one modifier (`Ctrl`, `Alt`, `Shift`, or `Win`) and exactly one
/// primary key are required so a global hotkey never hijacks normal typing.
pub fn parse_hotkey(input: &str) -> Result<HotkeySpec, PlatformError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(PlatformError::Os(
            "Hotkey specification is empty".to_owned(),
        ));
    }

    let mut modifiers: u32 = 0;
    let mut vk: Option<u32> = None;

    for raw_part in trimmed.split('+') {
        let token = raw_part.trim();
        if token.is_empty() {
            return Err(PlatformError::Os(format!(
                "Invalid hotkey syntax (empty token) in '{input}'"
            )));
        }

        let upper = token.to_ascii_uppercase();
        match upper.as_str() {
            "CTRL" | "CONTROL" => modifiers |= MOD_CONTROL.0,
            "ALT" => modifiers |= MOD_ALT.0,
            "SHIFT" => modifiers |= MOD_SHIFT.0,
            "WIN" | "SUPER" | "META" => modifiers |= MOD_WIN.0,
            _ => {
                if vk.is_some() {
                    return Err(PlatformError::Os(format!(
                        "Hotkey '{input}' specifies multiple non-modifier keys"
                    )));
                }
                vk = Some(parse_vk(&upper).ok_or_else(|| {
                    PlatformError::Os(format!("Unknown hotkey key '{token}' in '{input}'"))
                })?);
            }
        }
    }

    if modifiers == 0 {
        return Err(PlatformError::Os(format!(
            "Hotkey '{input}' must include at least one modifier (Ctrl, Alt, Shift, or Win)"
        )));
    }

    let key =
        vk.ok_or_else(|| PlatformError::Os(format!("Hotkey '{input}' is missing a primary key")))?;

    Ok(HotkeySpec { modifiers, vk: key })
}

fn parse_vk(upper: &str) -> Option<u32> {
    if upper.len() == 1 {
        let ch = upper.as_bytes()[0];
        if ch.is_ascii_uppercase() || ch.is_ascii_digit() {
            return Some(ch as u32);
        }
    }

    if let Some(num_str) = upper.strip_prefix('F') {
        if let Ok(num) = num_str.parse::<u32>() {
            if (1..=24).contains(&num) {
                return Some(VK_F1.0 as u32 + (num - 1));
            }
        }
    }

    match upper {
        "SPACE" | "SPACEBAR" => Some(VK_SPACE.0 as u32),
        "TAB" => Some(VK_TAB.0 as u32),
        "ENTER" | "RETURN" => Some(VK_RETURN.0 as u32),
        "ESC" | "ESCAPE" => Some(VK_ESCAPE.0 as u32),
        "BACKSPACE" | "BACK" => Some(VK_BACK.0 as u32),
        "DELETE" | "DEL" => Some(VK_DELETE.0 as u32),
        "INSERT" | "INS" => Some(VK_INSERT.0 as u32),
        "HOME" => Some(VK_HOME.0 as u32),
        "END" => Some(VK_END.0 as u32),
        "PAGEUP" | "PGUP" => Some(VK_PRIOR.0 as u32),
        "PAGEDOWN" | "PGDN" => Some(VK_NEXT.0 as u32),
        "UP" => Some(VK_UP.0 as u32),
        "DOWN" => Some(VK_DOWN.0 as u32),
        "LEFT" => Some(VK_LEFT.0 as u32),
        "RIGHT" => Some(VK_RIGHT.0 as u32),
        "EQUALS" | "=" => Some(VK_OEM_PLUS.0 as u32),
        "MINUS" | "-" => Some(VK_OEM_MINUS.0 as u32),
        "COMMA" | "," => Some(VK_OEM_COMMA.0 as u32),
        "PERIOD" | "." => Some(VK_OEM_PERIOD.0 as u32),
        "SLASH" | "/" => Some(VK_OEM_2.0 as u32),
        "GRAVE" | "BACKTICK" | "TILDE" | "`" => Some(VK_OEM_3.0 as u32),
        _ => None,
    }
}

/// Result of polling keyboard state while the user is recording a custom hotkey
/// in the inline Settings panel (no focus theft and no global keyboard hook).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyPollResult {
    /// No complete modifier + primary key combination is pressed yet.
    Waiting,
    /// User pressed `Escape` to cancel recording.
    Cancelled,
    /// User pressed a valid shortcut combination (e.g. `"Ctrl+Shift+K"`).
    Captured(String),
}

fn is_vk_down(vk: i32) -> bool {
    // SAFETY: Read-only Win32 asynchronous key state query.
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

/// Polls currently held keys during active hotkey recording. Returns
/// [`HotkeyPollResult::Captured`] as soon as at least one modifier (`Ctrl`,
/// `Alt`, `Shift`, or `Win`) and a supported primary key are held together.
pub fn poll_pressed_hotkey_combo() -> HotkeyPollResult {
    if is_vk_down(VK_ESCAPE.0 as i32) {
        return HotkeyPollResult::Cancelled;
    }

    let ctrl = is_vk_down(VK_CONTROL.0 as i32);
    let alt = is_vk_down(VK_MENU.0 as i32);
    let shift = is_vk_down(VK_SHIFT.0 as i32);
    let win = is_vk_down(VK_LWIN.0 as i32) || is_vk_down(VK_RWIN.0 as i32);

    if !(ctrl || alt || shift || win) {
        return HotkeyPollResult::Waiting;
    }

    let primary = find_pressed_primary_key();
    let Some(key_name) = primary else {
        return HotkeyPollResult::Waiting;
    };

    let mut parts: Vec<&str> = Vec::with_capacity(5);
    if ctrl {
        parts.push("Ctrl");
    }
    if alt {
        parts.push("Alt");
    }
    if shift {
        parts.push("Shift");
    }
    if win {
        parts.push("Win");
    }
    parts.push(key_name);
    HotkeyPollResult::Captured(parts.join("+"))
}

fn find_pressed_primary_key() -> Option<&'static str> {
    const LETTERS: [&str; 26] = [
        "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R",
        "S", "T", "U", "V", "W", "X", "Y", "Z",
    ];
    for (idx, name) in LETTERS.iter().enumerate() {
        if is_vk_down(b'A' as i32 + idx as i32) {
            return Some(name);
        }
    }

    const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
    for (idx, name) in DIGITS.iter().enumerate() {
        if is_vk_down(b'0' as i32 + idx as i32) {
            return Some(name);
        }
    }

    const FKEYS: [&str; 12] = [
        "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
    ];
    for (idx, name) in FKEYS.iter().enumerate() {
        if is_vk_down(VK_F1.0 as i32 + idx as i32) {
            return Some(name);
        }
    }

    let named: [(i32, &str); 10] = [
        (VK_SPACE.0 as i32, "Space"),
        (VK_TAB.0 as i32, "Tab"),
        (VK_INSERT.0 as i32, "Insert"),
        (VK_DELETE.0 as i32, "Delete"),
        (VK_HOME.0 as i32, "Home"),
        (VK_END.0 as i32, "End"),
        (VK_UP.0 as i32, "Up"),
        (VK_DOWN.0 as i32, "Down"),
        (VK_LEFT.0 as i32, "Left"),
        (VK_RIGHT.0 as i32, "Right"),
    ];
    for (vk, name) in named {
        if is_vk_down(vk) {
            return Some(name);
        }
    }

    None
}

/// RAII guard for a registered Win32 global hotkey (`WM_HOTKEY`).
pub struct GlobalHotkey {
    hwnd: HWND,
    id: i32,
    spec: HotkeySpec,
}

impl std::fmt::Debug for GlobalHotkey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GlobalHotkey")
            .field("id", &self.id)
            .field("spec", &self.spec)
            .finish()
    }
}

impl GlobalHotkey {
    /// Registers a global hotkey parsed from `descriptor` for `hwnd`.
    pub fn register_str(hwnd: HWND, id: i32, descriptor: &str) -> Result<Self, PlatformError> {
        let spec = parse_hotkey(descriptor)?;
        Self::register(hwnd, id, spec)
    }

    /// Registers `spec` with `MOD_NOREPEAT` so holding the shortcut does not
    /// continuously toggle the shelf.
    pub fn register(hwnd: HWND, id: i32, spec: HotkeySpec) -> Result<Self, PlatformError> {
        let mods = HOT_KEY_MODIFIERS(spec.modifiers | MOD_NOREPEAT.0);
        // SAFETY: Valid HWND and hotkey ID; unregistered on Drop.
        unsafe { RegisterHotKey(hwnd, id, mods, spec.vk) }
            .map_err(|e| PlatformError::Os(format!("RegisterHotKey failed: {e}")))?;
        Ok(Self { hwnd, id, spec })
    }

    pub fn id(&self) -> i32 {
        self.id
    }

    pub fn spec(&self) -> HotkeySpec {
        self.spec
    }
}

impl Drop for GlobalHotkey {
    fn drop(&mut self) {
        // SAFETY: Matches successful `RegisterHotKey` on the same HWND and ID.
        let _ = unsafe { UnregisterHotKey(self.hwnd, self.id) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_F12;

    #[test]
    fn parses_default_ctrl_alt_space() {
        let spec = parse_hotkey("Ctrl+Alt+Space").expect("valid hotkey");
        assert_eq!(spec.modifiers, MOD_CONTROL.0 | MOD_ALT.0);
        assert_eq!(spec.vk, VK_SPACE.0 as u32);
    }

    #[test]
    fn parses_case_insensitive_aliases_and_whitespace() {
        let spec = parse_hotkey(" control + shift + d ").expect("valid hotkey");
        assert_eq!(spec.modifiers, MOD_CONTROL.0 | MOD_SHIFT.0);
        assert_eq!(spec.vk, b'D' as u32);

        let fn_spec = parse_hotkey("Win+Alt+F12").expect("valid fn hotkey");
        assert_eq!(fn_spec.modifiers, MOD_WIN.0 | MOD_ALT.0);
        assert_eq!(fn_spec.vk, VK_F12.0 as u32);

        let digit_spec = parse_hotkey("Alt+5").expect("valid digit hotkey");
        assert_eq!(digit_spec.modifiers, MOD_ALT.0);
        assert_eq!(digit_spec.vk, b'5' as u32);
    }

    #[test]
    fn rejects_invalid_hotkeys() {
        assert!(parse_hotkey("").is_err());
        assert!(parse_hotkey("   ").is_err());
        assert!(parse_hotkey("Space").is_err()); // no modifier
        assert!(parse_hotkey("Ctrl+Alt").is_err()); // no primary key
        assert!(parse_hotkey("Ctrl+A+B").is_err()); // two primary keys
        assert!(parse_hotkey("Ctrl+Alt+").is_err()); // trailing plus
        assert!(parse_hotkey("Ctrl+NotAKey").is_err()); // unknown key
        assert!(parse_hotkey("Ctrl+F25").is_err()); // out-of-range F-key
    }
}
