//! System tray icon, through the StatusNotifierItem protocol.

use std::sync::OnceLock;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use ksni::{
    Icon, MenuItem, ToolTip, Tray,
    blocking::{Handle, TrayMethods},
    menu::StandardItem,
};

use crate::StatusItemEvent;

/// Not the app icon, which is black and invisible on a dark panel.
const ICON: &[u8] = include_bytes!("../../resources/tray-icon.png");

struct TrayIcon {
    events: UnboundedSender<StatusItemEvent>,
    icon: Icon,
}

impl TrayIcon {
    fn send(&self, event: StatusItemEvent) {
        // only fails while quitting
        let _ = self.events.unbounded_send(event);
    }
}

impl Tray for TrayIcon {
    fn id(&self) -> String {
        crate::APP_ID.into()
    }

    fn title(&self) -> String {
        "Lan Mouse".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![self.icon.clone()]
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: self.title(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(StatusItemEvent::Open);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let item = |label: &str, event| {
            StandardItem {
                label: label.into(),
                activate: Box::new(move |this: &mut Self| this.send(event)),
                ..Default::default()
            }
            .into()
        };
        vec![
            item("Open Lan Mouse", StatusItemEvent::Open),
            MenuItem::Separator,
            item("Quit Lan Mouse", StatusItemEvent::Quit),
        ]
    }
}

/// Fails if there is no system tray.
pub fn setup() -> Result<UnboundedReceiver<StatusItemEvent>, ksni::Error> {
    static HANDLE: OnceLock<Handle<TrayIcon>> = OnceLock::new();

    let (events, receiver) = unbounded();
    let handle = TrayIcon {
        events,
        icon: decode_icon(),
    }
    .spawn()?;
    // the icon disappears once the handle is dropped
    let _ = HANDLE.set(handle);
    Ok(receiver)
}

fn decode_icon() -> Icon {
    let image = image::load_from_memory_with_format(ICON, image::ImageFormat::Png)
        .expect("valid embedded icon")
        .into_rgba8();
    let (width, height) = image.dimensions();
    let mut data = image.into_raw();
    for pixel in data.as_chunks_mut::<4>().0 {
        // RGBA to ARGB
        pixel.rotate_right(1);
    }
    Icon {
        width: width as i32,
        height: height as i32,
        data,
    }
}

#[cfg(test)]
mod tests {
    use super::decode_icon;

    #[test]
    fn icon_is_argb() {
        let icon = decode_icon();
        assert_eq!(icon.data.len(), (icon.width * icon.height * 4) as usize);
        // transparent corner, white background inside
        assert_eq!(icon.data[0], 0);
        let top_center = ((3 * icon.width + icon.width / 2) * 4) as usize;
        assert_eq!(icon.data[top_center..][..4], [255; 4]);
    }
}
