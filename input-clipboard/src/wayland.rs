//! Uses the data-control protocol, which works without a window or focus.

use std::{
    ffi::OsStr,
    os::{fd::OwnedFd, unix::ffi::OsStrExt},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread,
};

use async_trait::async_trait;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, percent_encode};
use tokio::{io::AsyncReadExt, net::unix::pipe, task::spawn_blocking};
use wl_clipboard_rs::{
    copy::{self, Source},
    paste::{self, ClipboardType, Seat, get_contents, get_mime_types_ordered},
    watch::{CancelHandle, Watcher},
};

use crate::{
    Backend, Content, MAX_SIZE,
    error::{ClipboardCreationError, ClipboardError},
};

/// Offered by password managers, together with the password.
const SECRET_HINT: &str = "x-kde-passwordManagerHint";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Files,
    Text,
    Png,
}

const FILES_TYPE: &str = "text/uri-list";
const TEXT_TYPE: &str = "text/plain;charset=utf-8";
const PNG_TYPE: &str = "image/png";

/// The preferred type first. Files are also offered as text, which contains their
/// paths. Only plain text encoded as UTF-8, not every `text/*`, as that includes
/// e.g. HTML.
const TYPES: [(&str, Kind); 5] = [
    (FILES_TYPE, Kind::Files),
    (TEXT_TYPE, Kind::Text),
    ("UTF8_STRING", Kind::Text),
    ("text/plain", Kind::Text),
    (PNG_TYPE, Kind::Png),
];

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

    async fn read(&mut self) -> Result<Option<Content>, ClipboardError> {
        let mut contents = read(true).await?;
        if let Some((Kind::Files, list)) = &contents {
            if let Some(paths) = parse_uri_list(list) {
                return Ok(Some(Content::Files(paths)));
            }
            // e.g. the address of a website, which is also offered as text
            contents = read(false).await?;
        }
        let Some((kind, bytes)) = contents else {
            return Ok(None);
        };
        let content = match kind {
            Kind::Text => Content::text(bytes),
            Kind::Png => Content::png(bytes),
            Kind::Files => None,
        };
        if content.is_none() {
            log::debug!("the contents of the clipboard are not valid ({kind:?})");
        }
        Ok(content)
    }

    async fn write(&mut self, content: Content) -> Result<(), ClipboardError> {
        // Continues to run in a background thread, which provides the contents to
        // other apps until something else is copied.
        spawn_blocking(move || {
            let (mime_type, bytes) = match content {
                Content::Text(text) => (TEXT_TYPE, text.into_bytes()),
                Content::Png(png) => (PNG_TYPE, png),
                Content::Files(paths) => (FILES_TYPE, to_uri_list(&paths).into_bytes()),
            };
            copy::Options::new().copy(
                Source::Bytes(bytes.into()),
                copy::MimeType::Specific(mime_type.into()),
            )
        })
        .await??;
        Ok(())
    }
}

/// returns the contents and their type, `None` if there is nothing to share
async fn read(accept_files: bool) -> Result<Option<(Kind, Vec<u8>)>, ClipboardError> {
    let Some((kind, pipe)) = spawn_blocking(move || request(accept_files)).await?? else {
        return Ok(None);
    };
    // The app that owns the clipboard writes to this pipe and may never
    // finish. In contrast to a blocking read, this can be cancelled.
    let pipe = pipe::Receiver::from_owned_fd(pipe)?;
    let mut bytes = Vec::new();
    // one more byte to notice if it is too large
    pipe.take(MAX_SIZE as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > MAX_SIZE {
        return Err(ClipboardError::TooLarge);
    }
    Ok(Some((kind, bytes)))
}

/// Not encoded: these have no special meaning in a path.
const PATH: AsciiSet = NON_ALPHANUMERIC
    .remove(b'/')
    .remove(b'.')
    .remove(b'-')
    .remove(b'_')
    .remove(b'~');

fn to_uri_list(paths: &[PathBuf]) -> String {
    let uri = |path: &PathBuf| {
        let path = percent_encode(path.as_os_str().as_bytes(), &PATH);
        format!("file://{path}\r\n")
    };
    paths.iter().map(uri).collect()
}

/// `None` unless all of them are files on this device
fn parse_uri_list(list: &[u8]) -> Option<Vec<PathBuf>> {
    let paths = str::from_utf8(list)
        .ok()?
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|uri| {
            let path = uri.strip_prefix("file:")?;
            let path = match path.strip_prefix("//") {
                Some(path) => path.strip_prefix("localhost").unwrap_or(path),
                None => path,
            };
            let path: Vec<u8> = percent_decode_str(path).collect();
            let path = Path::new(OsStr::from_bytes(&path));
            path.is_absolute().then(|| path.to_owned())
        })
        .collect::<Option<Vec<_>>>()?;
    (!paths.is_empty()).then_some(paths)
}

/// empty if there is nothing in the clipboard
fn offered_types() -> Result<Vec<String>, paste::Error> {
    match get_mime_types_ordered(ClipboardType::Regular, Seat::Unspecified) {
        Err(paste::Error::ClipboardEmpty) => Ok(vec![]),
        types => types,
    }
}

/// Returns a pipe to read the contents from, `None` if there is nothing to share.
fn request(accept_files: bool) -> Result<Option<(Kind, OwnedFd)>, paste::Error> {
    let Some((mime_type, kind)) = preferred_type(&offered_types()?, accept_files) else {
        return Ok(None);
    };
    let mime_type = paste::MimeType::Specific(mime_type);
    let pipe = match get_contents(ClipboardType::Regular, Seat::Unspecified, mime_type) {
        Ok((pipe, _)) => pipe,
        Err(paste::Error::ClipboardEmpty | paste::Error::NoMimeType) => return Ok(None),
        Err(e) => return Err(e),
    };
    // A password could have been copied since checking the types above.
    if is_secret(&offered_types()?) {
        return Ok(None);
    }
    Ok(Some((kind, pipe.into())))
}

fn is_secret(offered: &[String]) -> bool {
    offered.iter().any(|t| t == SECRET_HINT)
}

/// the type to request, `None` if there is nothing to share or it is secret
fn preferred_type(offered: &[String], accept_files: bool) -> Option<(&'static str, Kind)> {
    if is_secret(offered) {
        log::debug!("ignoring secret in the clipboard");
        return None;
    }
    TYPES
        .into_iter()
        .filter(|(_, kind)| accept_files || *kind != Kind::Files)
        .find(|(t, _)| offered.iter().any(|o| o == t))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn type_of(offered: &[&str]) -> Option<&'static str> {
        let offered: Vec<_> = offered.iter().map(|t| t.to_string()).collect();
        preferred_type(&offered, true).map(|(t, _)| t)
    }

    #[test]
    fn utf8_is_preferred() {
        assert_eq!(
            type_of(&["text/html", "text/plain", "text/plain;charset=utf-8"]),
            Some("text/plain;charset=utf-8")
        );
        assert_eq!(type_of(&["text/plain"]), Some("text/plain"));
    }

    #[test]
    fn only_some_types_are_shared() {
        assert_eq!(type_of(&[]), None);
        assert_eq!(type_of(&["text/html"]), None);
        let files = ["text/plain", "text/uri-list"];
        assert_eq!(type_of(&files), Some("text/uri-list"));
        let files = files.map(String::from);
        assert_eq!(
            preferred_type(&files, false),
            Some(("text/plain", Kind::Text))
        );
        assert_eq!(type_of(&["text/html", "image/png"]), Some("image/png"));
        assert_eq!(type_of(&["image/png", "text/plain"]), Some("text/plain"));
    }

    #[test]
    fn uri_lists() {
        let paths = ["/a b/ü%20#?.txt", "/new\nline"].map(PathBuf::from);
        let list = to_uri_list(&paths);
        assert_eq!(
            list,
            "file:///a%20b/%C3%BC%2520%23%3F.txt\r\nfile:///new%0Aline\r\n"
        );
        assert_eq!(parse_uri_list(list.as_bytes()), Some(paths.to_vec()));

        let parse = |list: &str| parse_uri_list(list.as_bytes());
        for list in ["# comment\nfile:///a", "file:/a", "file://localhost/a\r\n"] {
            assert_eq!(parse(list), Some(vec!["/a".into()]), "{list}");
        }
        for list in [
            "",
            "https://a/b",
            "file:///a\nhttps://a",
            "file://nas/a",
            "file://",
            "/a",
        ] {
            assert_eq!(parse(list), None, "{list}");
        }
    }

    #[test]
    fn secrets_are_not_shared() {
        assert_eq!(type_of(&["text/plain", SECRET_HINT]), None);
        assert_eq!(type_of(&["image/png", SECRET_HINT]), None);
    }
}
