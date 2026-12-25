use std::time::Duration;

use thiserror::Error;

use crate::MAX_TEXT_SIZE;

#[derive(Debug, Error)]
pub enum ClipboardCreationError {
    #[cfg(wayland)]
    #[error("wayland clipboard: `{0}`")]
    Wayland(#[from] wl_clipboard_rs::paste::Error),
    #[error("clipboard did not respond within {0:?}")]
    Timeout(Duration),
    #[error("clipboard task failed: `{0}`")]
    Task(#[from] tokio::task::JoinError),
    #[error("no clipboard backend available")]
    NoAvailableBackend,
}

/// None of these include the contents of the clipboard, so they can be logged.
#[derive(Debug, Error)]
pub enum ClipboardError {
    #[cfg(wayland)]
    #[error("failed to read the wayland clipboard: `{0}`")]
    WaylandRead(#[from] wl_clipboard_rs::paste::Error),
    #[cfg(wayland)]
    #[error("failed to write the wayland clipboard: `{0}`")]
    WaylandWrite(#[from] wl_clipboard_rs::copy::Error),
    #[cfg(wayland)]
    #[error("io error: `{0}`")]
    Io(#[from] std::io::Error),
    #[cfg(target_os = "macos")]
    #[error("the pasteboard did not accept the text")]
    PasteboardWrite,
    #[error("the text is larger than {MAX_TEXT_SIZE} bytes")]
    TooLarge,
    /// e.g. because the app that owns the clipboard hangs
    #[error("clipboard did not respond within {0:?}")]
    Timeout(Duration),
    #[error("clipboard task failed: `{0}`")]
    Task(#[from] tokio::task::JoinError),
}
