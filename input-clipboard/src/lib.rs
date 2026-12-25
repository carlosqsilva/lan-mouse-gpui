//! Access to text, images and files in the clipboard.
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

pub use content::Content;
pub use error::{ClipboardCreationError, ClipboardError};

#[cfg(wayland)]
mod wayland;

#[cfg(target_os = "macos")]
mod macos;

mod content;
/// fallback clipboard (not shared with other apps)
mod dummy;
mod error;

/// Larger contents are neither read nor written.
pub const MAX_SIZE: usize = 16 * 1024 * 1024;

/// The contents are provided by another app, which may hang.
/// Encoding a large image can take some time.
const TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });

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
    async fn read(&mut self) -> Result<Option<Content>, ClipboardError>;
    /// see [`Clipboard::write`]
    async fn write(&mut self, content: Content) -> Result<(), ClipboardError>;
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

    /// Returns what is in the clipboard. If there are several, files are
    /// preferred to text, and text to an image. `None` if it is empty, contains something else or was marked as
    /// secret by a password manager.
    pub async fn read(&mut self) -> Result<Option<Content>, ClipboardError> {
        with_timeout(self.backend.read()).await
    }

    /// Replaces the contents of the clipboard. On Wayland they may be lost
    /// when this process exits, as it provides them to other apps.
    pub async fn write(&mut self, content: Content) -> Result<(), ClipboardError> {
        if content.size() > MAX_SIZE {
            return Err(ClipboardError::TooLarge);
        }
        with_timeout(self.backend.write(content)).await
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
    async fn dummy_remembers_the_contents() {
        let mut clipboard = Clipboard::new(Some(BackendKind::Dummy)).await.unwrap();
        assert_eq!(clipboard.read().await.unwrap(), None);
        let before = clipboard.change();
        clipboard.write(Content::Text("text".into())).await.unwrap();
        assert_ne!(clipboard.change(), before);
        assert_eq!(
            clipboard.read().await.unwrap(),
            Some(Content::Text("text".into()))
        );
    }

    #[tokio::test]
    async fn large_contents_are_not_written() {
        let mut clipboard = Clipboard::new(Some(BackendKind::Dummy)).await.unwrap();
        let text = |size| Content::Text("a".repeat(size));
        let result = clipboard.write(text(MAX_SIZE + 1)).await;
        assert!(matches!(result, Err(ClipboardError::TooLarge)));
        assert_eq!(clipboard.read().await.unwrap(), None);
        clipboard.write(text(MAX_SIZE)).await.unwrap();
    }

    #[tokio::test]
    async fn hanging_apps_are_not_waited_for() {
        let result = with_timeout(std::future::pending::<Result<(), _>>()).await;
        assert!(matches!(result, Err(ClipboardError::Timeout(_))));
    }
}
