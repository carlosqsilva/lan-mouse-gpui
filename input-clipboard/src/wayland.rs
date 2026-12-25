//! Uses the data-control protocol, which works without a window or focus.

use std::{
    os::fd::OwnedFd,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread,
};

use async_trait::async_trait;
use tokio::{io::AsyncReadExt, net::unix::pipe, task::spawn_blocking};
use wl_clipboard_rs::{
    copy::{self, Source},
    paste::{self, ClipboardType, Seat, get_contents, get_mime_types_ordered},
    watch::{CancelHandle, Watcher},
};

use crate::{
    Backend, MAX_TEXT_SIZE,
    error::{ClipboardCreationError, ClipboardError},
};

/// Offered by password managers, together with the password.
const SECRET_HINT: &str = "x-kde-passwordManagerHint";

/// Plain text encoded as UTF-8, the preferred type first. Not every `text/*`,
/// as that includes e.g. HTML and the URIs of copied files.
const TEXT_TYPES: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];

pub(crate) struct WaylandClipboard {
    changes: Changes,
}

/// Counts how often something was copied.
struct Changes {
    /// only held by this and the running thread
    count: Arc<AtomicU64>,
    cancel: CancelHandle,
}

impl Changes {
    fn watch() -> Result<Self, paste::Error> {
        let mut watcher = Watcher::new(ClipboardType::Regular.into(), Seat::Unspecified)?;
        let cancel = watcher.cancel_handle();
        let count = Arc::new(AtomicU64::new(0));
        let counter = count.clone();
        thread::spawn(move || {
            loop {
                match watcher.next_event() {
                    Ok(Some(_)) => counter.fetch_add(1, Ordering::Relaxed),
                    Ok(None) => return,
                    Err(e) => return log::warn!("can't notice changes of the clipboard: {e}"),
                };
            }
        });
        Ok(Self { count, cancel })
    }

    /// `None` if the thread has ended
    fn count(&self) -> Option<u64> {
        (Arc::strong_count(&self.count) > 1).then(|| self.count.load(Ordering::Relaxed))
    }
}

impl Drop for Changes {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl WaylandClipboard {
    /// fails if the compositor does not support the required protocol
    pub(crate) async fn new() -> Result<Self, ClipboardCreationError> {
        let changes = spawn_blocking(Changes::watch).await??;
        Ok(Self { changes })
    }
}

#[async_trait]
impl Backend for WaylandClipboard {
    fn change(&self) -> Option<u64> {
        self.changes.count()
    }

    async fn read(&mut self) -> Result<Option<String>, ClipboardError> {
        let Some(pipe) = spawn_blocking(request_text).await?? else {
            return Ok(None);
        };
        // The app that owns the clipboard writes to this pipe and may never
        // finish. In contrast to a blocking read, this can be cancelled.
        let pipe = pipe::Receiver::from_owned_fd(pipe)?;
        let mut text = Vec::new();
        // one more byte to notice if it is too large
        pipe.take(MAX_TEXT_SIZE as u64 + 1)
            .read_to_end(&mut text)
            .await?;
        if text.len() > MAX_TEXT_SIZE {
            return Err(ClipboardError::TooLarge);
        }
        let text = String::from_utf8(text).ok();
        if text.is_none() {
            log::debug!("the text in the clipboard is not valid UTF-8");
        }
        Ok(text)
    }

    async fn write(&mut self, text: String) -> Result<(), ClipboardError> {
        // Continues to run in a background thread, which provides the text to
        // other apps until something else is copied.
        spawn_blocking(move || {
            copy::Options::new().copy(
                Source::Bytes(text.into_bytes().into()),
                copy::MimeType::Specific(TEXT_TYPES[0].into()),
            )
        })
        .await??;
        Ok(())
    }
}

/// empty if there is nothing in the clipboard
fn offered_types() -> Result<Vec<String>, paste::Error> {
    match get_mime_types_ordered(ClipboardType::Regular, Seat::Unspecified) {
        Err(paste::Error::ClipboardEmpty) => Ok(vec![]),
        types => types,
    }
}

/// Returns a pipe to read the text from, `None` if there is no text to share.
fn request_text() -> Result<Option<OwnedFd>, paste::Error> {
    let Some(text_type) = text_type(&offered_types()?) else {
        return Ok(None);
    };
    let mime_type = paste::MimeType::Specific(text_type);
    let pipe = match get_contents(ClipboardType::Regular, Seat::Unspecified, mime_type) {
        Ok((pipe, _)) => pipe,
        Err(paste::Error::ClipboardEmpty | paste::Error::NoMimeType) => return Ok(None),
        Err(e) => return Err(e),
    };
    // A password could have been copied since checking the types above.
    if is_secret(&offered_types()?) {
        return Ok(None);
    }
    Ok(Some(pipe.into()))
}

fn is_secret(offered: &[String]) -> bool {
    offered.iter().any(|t| t == SECRET_HINT)
}

/// the type to request, `None` if there is no text or it is secret
fn text_type(offered: &[String]) -> Option<&'static str> {
    if is_secret(offered) {
        log::debug!("ignoring secret in the clipboard");
        return None;
    }
    TEXT_TYPES
        .into_iter()
        .find(|t| offered.iter().any(|o| o == t))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_type_of(offered: &[&str]) -> Option<&'static str> {
        let offered: Vec<_> = offered.iter().map(|t| t.to_string()).collect();
        text_type(&offered)
    }

    #[test]
    fn utf8_is_preferred() {
        assert_eq!(
            text_type_of(&["text/html", "text/plain", "text/plain;charset=utf-8"]),
            Some("text/plain;charset=utf-8")
        );
        assert_eq!(text_type_of(&["text/plain"]), Some("text/plain"));
    }

    #[test]
    fn only_plain_text_is_shared() {
        assert_eq!(text_type_of(&[]), None);
        assert_eq!(
            text_type_of(&["text/html", "text/uri-list", "image/png"]),
            None
        );
    }

    #[test]
    fn secrets_are_not_shared() {
        assert_eq!(text_type_of(&["text/plain", SECRET_HINT]), None);
    }
}
