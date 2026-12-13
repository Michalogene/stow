//! Platform abstraction layer isolating OS-specific interop (COM/OLE
//! drag-and-drop, Raw Input, DWM, tray, hotkeys, fullscreen detection) from
//! Stow's cross-platform core.

pub mod traits;

#[cfg(windows)]
pub mod windows;
