use async_trait::async_trait;
use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
use objc2_foundation::{NSString, ns_string};
use tokio::task::spawn_blocking;

use crate::{Backend, MAX_TEXT_SIZE, error::ClipboardError};

pub(crate) struct MacOsClipboard;

#[async_trait]
impl Backend for MacOsClipboard {
    fn change(&self) -> Option<u64> {
        // In contrast to reading the contents, this never asks for permission.
        let count = autoreleasepool(|_| NSPasteboard::generalPasteboard().changeCount());
        Some(count as u64)
    }

    async fn read(&mut self) -> Result<Option<String>, ClipboardError> {
        // blocks while the app that owns the clipboard provides the text
        spawn_blocking(|| autoreleasepool(|_| read())).await?
    }

    async fn write(&mut self, text: String) -> Result<(), ClipboardError> {
        spawn_blocking(move || autoreleasepool(|_| write(&text))).await?
    }
}

fn read() -> Result<Option<String>, ClipboardError> {
    let pasteboard = NSPasteboard::generalPasteboard();
    let change = pasteboard.changeCount();
    if is_secret(&pasteboard) {
        log::debug!("ignoring secret in the clipboard");
        return Ok(None);
    }
    // SAFETY: a constant that is always defined by AppKit
    let text = pasteboard.stringForType(unsafe { NSPasteboardTypeString });
    // A password could have been copied since checking the types above.
    if pasteboard.changeCount() != change && is_secret(&pasteboard) {
        return Ok(None);
    }
    match text.map(|t| t.to_string()) {
        Some(text) if text.len() > MAX_TEXT_SIZE => Err(ClipboardError::TooLarge),
        text => Ok(text),
    }
}

fn write(text: &str) -> Result<(), ClipboardError> {
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    // SAFETY: a constant that is always defined by AppKit
    let text_type = unsafe { NSPasteboardTypeString };
    if pasteboard.setString_forType(&NSString::from_str(text), text_type) {
        Ok(())
    } else {
        Err(ClipboardError::PasteboardWrite)
    }
}

/// Whether the contents are marked by a password manager, see <https://nspasteboard.org>
fn is_secret(pasteboard: &NSPasteboard) -> bool {
    let secret_types = [
        ns_string!("org.nspasteboard.ConcealedType"),
        ns_string!("org.nspasteboard.TransientType"),
    ];
    pasteboard
        .types()
        .is_some_and(|types| secret_types.iter().any(|t| types.containsObject(t)))
}
