//! Manual test of the clipboard: prints the text in it, or replaces that with
//! the first argument and provides it until enter is pressed.

use input_clipboard::Clipboard;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    env_logger::init();
    let mut clipboard = Clipboard::new(None).await?;
    match std::env::args().nth(1) {
        Some(text) => {
            clipboard.write(text).await?;
            println!("copied, press enter to exit");
            std::io::stdin().read_line(&mut String::new())?;
        }
        None => println!("{:?}", clipboard.read().await?),
    }
    Ok(())
}
