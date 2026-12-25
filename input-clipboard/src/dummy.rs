use async_trait::async_trait;

use crate::{Backend, Content, error::ClipboardError};

/// Only remembers what was written to it.
#[derive(Default)]
pub(crate) struct DummyClipboard {
    content: Option<Content>,
    writes: u64,
}

#[async_trait]
impl Backend for DummyClipboard {
    fn change(&self) -> Option<u64> {
        Some(self.writes)
    }

    async fn read(&mut self) -> Result<Option<Content>, ClipboardError> {
        Ok(self.content.clone())
    }

    async fn write(&mut self, content: Content) -> Result<(), ClipboardError> {
        self.content = Some(content);
        self.writes += 1;
        Ok(())
    }
}
