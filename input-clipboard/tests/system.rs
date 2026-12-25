//! Uses the clipboard of the system and replaces its contents, so this has to be
//! run explicitly: `cargo test -p input-clipboard -- --ignored`
#![cfg(any(all(target_os = "linux", feature = "wayland"), target_os = "macos"))]

use input_clipboard::{BackendKind, Clipboard, MAX_TEXT_SIZE};

#[tokio::test]
#[ignore = "replaces the contents of the clipboard"]
async fn text_is_shared_between_instances() {
    #[cfg(target_os = "linux")]
    let backend = BackendKind::Wayland;
    #[cfg(target_os = "macos")]
    let backend = BackendKind::MacOs;

    let mut writer = Clipboard::new(Some(backend)).await.unwrap();
    let mut reader = Clipboard::new(Some(backend)).await.unwrap();
    let large = "a".repeat(MAX_TEXT_SIZE);
    // nothing changes by reading
    reader.read().await.unwrap();
    let change = reader.change().unwrap();
    reader.read().await.unwrap();
    assert_eq!(reader.change(), Some(change));

    for text in ["first", "ünïcödé 🖱\nwith newline\n", &large] {
        writer.write(text.into()).await.unwrap();
        assert_eq!(reader.read().await.unwrap().as_deref(), Some(text));
    }
    // noticed in the background
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_ne!(reader.change(), Some(change));
}
