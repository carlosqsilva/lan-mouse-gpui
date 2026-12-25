use async_trait::async_trait;

use crate::{Backend, error::ClipboardError};

/// Only remembers what was written to it.
#[derive(Default)]
pub(crate) struct DummyClipboard {
    text: Option<String>,
    writes: u64,
}

#[async_trait]
impl Backend for DummyClipboard {
    fn change(&self) -> Option<u64> {
        Some(self.writes)
    }

    async fn read(&mut self) -> Result<Option<String>, ClipboardError> {
        Ok(self.text.clone())
    }

    async fn write(&mut self, text: String) -> Result<(), ClipboardError> {
        self.text = Some(text);
        self.writes += 1;
        Ok(())
    }
}
