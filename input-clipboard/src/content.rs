use std::{
    fmt::{self, Debug, Formatter},
    path::PathBuf,
};

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// What can be read from and written to the clipboard.
#[derive(Clone, PartialEq, Eq)]
pub enum Content {
    Text(String),
    /// an image encoded as PNG
    Png(Vec<u8>),
    /// Absolute paths of copied files and folders. They may not exist.
    Files(Vec<PathBuf>),
}

/// The contents must never be logged.
impl Debug for Content {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let kind = match self {
            Content::Text(_) => "Text",
            Content::Png(_) => "Png",
            Content::Files(files) => return write!(f, "Files({})", files.len()),
        };
        write!(f, "{kind}({} bytes)", self.size())
    }
}

impl Content {
    /// `None` if it is not valid UTF-8
    pub fn text(bytes: Vec<u8>) -> Option<Self> {
        String::from_utf8(bytes).ok().map(Self::Text)
    }

    /// `None` if it is not a PNG. The image itself is not checked.
    pub fn png(bytes: Vec<u8>) -> Option<Self> {
        bytes.starts_with(PNG_SIGNATURE).then_some(Self::Png(bytes))
    }

    /// Size in bytes. That of the paths, not of the files.
    pub fn size(&self) -> usize {
        match self {
            Content::Text(text) => text.len(),
            Content::Png(png) => png.len(),
            Content::Files(paths) => paths.iter().map(|p| p.as_os_str().len()).sum(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contents_are_checked() {
        assert_eq!(Content::text(vec![0xff]), None);
        assert_eq!(Content::text(b"a".into()), Some(Content::Text("a".into())));
        assert_eq!(Content::png(b"GIF89a".into()), None);
        assert!(Content::png(PNG_SIGNATURE.into()).is_some());
    }

    #[test]
    fn contents_are_not_in_the_debug_output() {
        let text = Content::Text("password".into());
        assert_eq!(format!("{text:?}"), "Text(8 bytes)");
        let files = Content::Files(vec!["/secret".into()]);
        assert_eq!(format!("{files:?}"), "Files(1)");
    }
}
