//! Windows-specific platform services (OLE DnD, Raw Input, Fullscreen detection,
//! Mixed-DPI monitors, Clipboard, System Tray, Hotkeys, Startup, Named Pipe IPC,
//! and System Theme detection).

pub mod clipboard;
pub mod dnd_source;
pub mod dnd_target;
pub mod dwm;
pub mod fullscreen;
pub mod hotkey;
pub mod ipc_pipe;
pub mod monitor;
pub mod raw_input;
pub mod shell_ops;
pub mod startup;
pub mod theme;
pub mod thumbnails;
pub mod tray;
