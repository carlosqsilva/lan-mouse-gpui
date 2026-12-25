use async_trait::async_trait;

use crate::{Backend, error::ClipboardError};

/// Only remembers what was written to it.
#[derive(Default)]
pub(crate) struct DummyClipboard {
    text: Option<String>,
}

#[async_trait]
impl Backend for DummyClipboard {
    async fn read(&mut self) -> Result<Option<String>, ClipboardError> {
        Ok(self.text.clone())
    }

    async fn write(&mut self, text: String) -> Result<(), ClipboardError> {
        self.text = Some(text);
        Ok(())
    }
}
