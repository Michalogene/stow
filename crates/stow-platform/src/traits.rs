use std::path::PathBuf;
use thiserror::Error;

/// Physical screen coordinate (pixels).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenPoint {
    pub x: i32,
    pub y: i32,
}

/// Physical screen rectangle (pixels).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Payload dropped onto the shelf or dragged out of the shelf.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DragPayload {
    /// One or more filesystem paths (files and/or directories).
    Paths(Vec<PathBuf>),
    /// Plain UTF-8 text snippet.
    Text(String),
}

/// Outcome of an outbound OS drag-and-drop operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragOutOutcome {
    Copied,
    Moved,
    Linked,
    Cancelled,
}

/// OS system theme preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemTheme {
    Light,
    Dark,
}

/// Errors returned by platform services.
#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("OS error: {0}")]
    Os(String),
    #[error("Unsupported operation on this platform")]
    Unsupported,
}
