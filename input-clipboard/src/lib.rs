//! Access to the text in the clipboard.
//!
//! Contents marked as secret by a password manager are never returned, and
//! contents must never be logged.

use std::{
    fmt::{self, Display},
    future::Future,
    time::Duration,
};

use async_trait::async_trait;
use tokio::time::{error::Elapsed, timeout};

pub use error::{ClipboardCreationError, ClipboardError};

#[cfg(wayland)]
mod wayland;

#[cfg(target_os = "macos")]
mod macos;

/// fallback clipboard (not shared with other apps)
mod dummy;
mod error;

/// Larger texts are neither read nor written.
pub const MAX_TEXT_SIZE: usize = 64 * 1024;

/// The contents are provided by another app, which may hang.
const TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackendKind {
    #[cfg(wayland)]
    Wayland,
    #[cfg(target_os = "macos")]
    MacOs,
    Dummy,
}

impl Display for BackendKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            #[cfg(wayland)]
            BackendKind::Wayland => write!(f, "wayland"),
            #[cfg(target_os = "macos")]
            BackendKind::MacOs => write!(f, "macos"),
            BackendKind::Dummy => write!(f, "dummy"),
        }
    }
}

#[async_trait]
trait Backend: Send {
    /// see [`Clipboard::change`]
    fn change(&self) -> Option<u64>;
    /// see [`Clipboard::read`]
    async fn read(&mut self) -> Result<Option<String>, ClipboardError>;
    /// see [`Clipboard::write`]
    async fn write(&mut self, text: String) -> Result<(), ClipboardError>;
}

pub struct Clipboard {
    backend: Box<dyn Backend>,
}

impl Clipboard {
    /// Uses the first backend that is available, unless one is given.
    pub async fn new(backend: Option<BackendKind>) -> Result<Self, ClipboardCreationError> {
        if let Some(backend) = backend {
            let clipboard = Self::with_backend(backend).await?;
            log::info!("using clipboard backend: {backend}");
            return Ok(clipboard);
        }

        for backend in [
            #[cfg(wayland)]
            BackendKind::Wayland,
            #[cfg(target_os = "macos")]
            BackendKind::MacOs,
            BackendKind::Dummy,
        ] {
            match Self::with_backend(backend).await {
                Ok(clipboard) => {
                    log::info!("using clipboard backend: {backend}");
                    return Ok(clipboard);
                }
                Err(e) => log::warn!("{e}"),
            }
        }

        Err(ClipboardCreationError::NoAvailableBackend)
    }

    async fn with_backend(backend: BackendKind) -> Result<Self, ClipboardCreationError> {
        let backend: Box<dyn Backend> = match backend {
            #[cfg(wayland)]
            BackendKind::Wayland => Box::new(
                timeout(TIMEOUT, wayland::WaylandClipboard::new())
                    .await
                    .map_err(|_| ClipboardCreationError::Timeout(TIMEOUT))??,
            ),
            #[cfg(target_os = "macos")]
            BackendKind::MacOs => Box::new(macos::MacOsClipboard),
            BackendKind::Dummy => Box::new(dummy::DummyClipboard::default()),
        };
        Ok(Self { backend })
    }

    /// Changes whenever something is copied, `None` if that is unknown. Tells
    /// whether to read the clipboard again, without accessing the contents.
    pub fn change(&self) -> Option<u64> {
        self.backend.change()
    }

    /// Returns the text in the clipboard. `None` if it is empty, contains
    /// something else or was marked as secret by a password manager.
    pub async fn read(&mut self) -> Result<Option<String>, ClipboardError> {
        with_timeout(self.backend.read()).await
    }

    /// Replaces the contents of the clipboard. On Wayland they may be lost
    /// when this process exits, as it provides them to other apps.
    pub async fn write(&mut self, text: String) -> Result<(), ClipboardError> {
        if text.len() > MAX_TEXT_SIZE {
            return Err(ClipboardError::TooLarge);
        }
        with_timeout(self.backend.write(text)).await
    }
}

async fn with_timeout<T>(
    operation: impl Future<Output = Result<T, ClipboardError>>,
) -> Result<T, ClipboardError> {
    timeout(TIMEOUT, operation)
        .await
        .unwrap_or_else(|_: Elapsed| Err(ClipboardError::Timeout(TIMEOUT)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn dummy_remembers_the_text() {
        let mut clipboard = Clipboard::new(Some(BackendKind::Dummy)).await.unwrap();
        assert_eq!(clipboard.read().await.unwrap(), None);
        let before = clipboard.change();
        clipboard.write("text".into()).await.unwrap();
        assert_ne!(clipboard.change(), before);
        assert_eq!(clipboard.read().await.unwrap().as_deref(), Some("text"));
    }

    #[tokio::test]
    async fn large_texts_are_not_written() {
        let mut clipboard = Clipboard::new(Some(BackendKind::Dummy)).await.unwrap();
        let result = clipboard.write("a".repeat(MAX_TEXT_SIZE + 1)).await;
        assert!(matches!(result, Err(ClipboardError::TooLarge)));
        assert_eq!(clipboard.read().await.unwrap(), None);
        clipboard.write("a".repeat(MAX_TEXT_SIZE)).await.unwrap();
    }

    #[tokio::test]
    async fn hanging_apps_are_not_waited_for() {
        let result = with_timeout(std::future::pending::<Result<(), _>>()).await;
        assert!(matches!(result, Err(ClipboardError::Timeout(_))));
    }
}
