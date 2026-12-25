use async_trait::async_trait;
use objc2::rc::autoreleasepool;
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardTypePNG,
    NSPasteboardTypeString, NSPasteboardTypeTIFF,
};
use objc2_foundation::{NSData, NSDictionary, NSString, ns_string};
use tokio::task::spawn_blocking;

use crate::{Backend, Content, MAX_SIZE, error::ClipboardError};

pub(crate) struct MacOsClipboard;

#[async_trait]
impl Backend for MacOsClipboard {
    fn change(&self) -> Option<u64> {
        // In contrast to reading the contents, this never asks for permission.
        let count = autoreleasepool(|_| NSPasteboard::generalPasteboard().changeCount());
        Some(count as u64)
    }

    async fn read(&mut self) -> Result<Option<Content>, ClipboardError> {
        // blocks while the app that owns the clipboard provides the text
        spawn_blocking(|| autoreleasepool(|_| read())).await?
    }

    async fn write(&mut self, content: Content) -> Result<(), ClipboardError> {
        spawn_blocking(move || autoreleasepool(|_| write(&content))).await?
    }
}

fn read() -> Result<Option<Content>, ClipboardError> {
    let pasteboard = NSPasteboard::generalPasteboard();
    let change = pasteboard.changeCount();
    if is_secret(&pasteboard) {
        log::debug!("ignoring secret in the clipboard");
        return Ok(None);
    }
    let content = read_text(&pasteboard).or_else(|| read_png(&pasteboard));
    // A password could have been copied since checking the types above.
    if pasteboard.changeCount() != change && is_secret(&pasteboard) {
        return Ok(None);
    }
    match content {
        Some(content) if content.size() > MAX_SIZE => Err(ClipboardError::TooLarge),
        content => Ok(content),
    }
}

fn read_text(pasteboard: &NSPasteboard) -> Option<Content> {
    // SAFETY: a constant that is always defined by AppKit
    let text = pasteboard.stringForType(unsafe { NSPasteboardTypeString })?;
    Some(Content::Text(text.to_string()))
}

fn read_png(pasteboard: &NSPasteboard) -> Option<Content> {
    // SAFETY: constants that are always defined by AppKit
    let (png, tiff) = unsafe { (NSPasteboardTypePNG, NSPasteboardTypeTIFF) };
    let png = pasteboard.dataForType(png).or_else(|| {
        // the only format of some apps
        let image = NSBitmapImageRep::imageRepWithData(&*pasteboard.dataForType(tiff)?)?;
        // SAFETY: there are no properties that could have the wrong type
        unsafe {
            image.representationUsingType_properties(
                NSBitmapImageFileType::PNG,
                &NSDictionary::new(),
            )
        }
    })?;
    Content::png(png.to_vec())
}

fn write(content: &Content) -> Result<(), ClipboardError> {
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    // SAFETY: constants that are always defined by AppKit
    let (text_type, png_type) = unsafe { (NSPasteboardTypeString, NSPasteboardTypePNG) };
    let accepted = match content {
        Content::Text(text) => pasteboard.setString_forType(&NSString::from_str(text), text_type),
        Content::Png(png) => pasteboard.setData_forType(Some(&NSData::with_bytes(png)), png_type),
    };
    match accepted {
        true => Ok(()),
        false => Err(ClipboardError::PasteboardWrite),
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
