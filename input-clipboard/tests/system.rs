//! Uses the clipboard of the system and replaces its contents, so this has to be
//! run explicitly: `cargo test -p input-clipboard -- --ignored`
#![cfg(any(all(target_os = "linux", feature = "wayland"), target_os = "macos"))]

use input_clipboard::{BackendKind, Clipboard, Content, MAX_SIZE};

#[tokio::test]
#[ignore = "replaces the contents of the clipboard"]
async fn contents_are_shared_between_instances() {
    #[cfg(target_os = "linux")]
    let backend = BackendKind::Wayland;
    #[cfg(target_os = "macos")]
    let backend = BackendKind::MacOs;

    let mut writer = Clipboard::new(Some(backend)).await.unwrap();
    let mut reader = Clipboard::new(Some(backend)).await.unwrap();
    let text = |text: &str| Content::Text(text.into());
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.resize(MAX_SIZE, 1);
    // nothing changes by reading
    reader.read().await.unwrap();
    let change = reader.change().unwrap();
    reader.read().await.unwrap();
    assert_eq!(reader.change(), Some(change));

    for content in [
        text("first"),
        text("ünïcödé 🖱\nwith newline\n"),
        text(&"a".repeat(MAX_SIZE)),
        Content::png(png).unwrap(),
        Content::Files(vec!["/usr/ä b.txt".into(), "/usr/#2".into()]),
    ] {
        writer.write(content.clone()).await.unwrap();
        assert!(reader.read().await.unwrap() == Some(content));
    }
    // noticed in the background
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_ne!(reader.change(), Some(change));
}
