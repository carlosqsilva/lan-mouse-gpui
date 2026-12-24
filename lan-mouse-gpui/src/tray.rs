//! System tray icon, through the StatusNotifierItem protocol.

use std::{env, ffi::OsString, path::PathBuf, sync::OnceLock};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use ksni::{
    Icon, MenuItem, ToolTip, Tray,
    blocking::{Handle, TrayMethods},
    menu::StandardItem,
};

use crate::StatusItemEvent;

/// Drawn in the text color of the panel. Has to be installed, as only the name
/// is sent: `resources/icons` in the repository.
fn icon_name() -> String {
    format!("{}-tray-symbolic", crate::APP_ID)
}

/// Shown if the icon above is not installed, can't adapt to the panel.
const ICON: &[u8] = include_bytes!("../../resources/tray-icon.png");

struct TrayIcon {
    events: UnboundedSender<StatusItemEvent>,
    /// `None` if the icon can be found by its name. Plasma ignores the name if
    /// there is a pixmap.
    fallback: Option<Icon>,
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

    fn icon_name(&self) -> String {
        match self.fallback {
            Some(_) => String::new(),
            None => icon_name(),
        }
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.fallback.iter().cloned().collect()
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
        fallback: (!is_installed(icon_dirs())).then(decode_icon),
    }
    .spawn()?;
    // the icon disappears once the handle is dropped
    let _ = HANDLE.set(handle);
    Ok(receiver)
}

/// Where the panel looks for icons.
fn icon_dirs() -> Vec<PathBuf> {
    let non_empty = |name| env::var_os(name).filter(|value| !value.is_empty());
    let home = non_empty("XDG_DATA_HOME").map(PathBuf::from).or_else(|| {
        let home = non_empty("HOME")?;
        Some(PathBuf::from(home).join(".local/share"))
    });
    let dirs =
        non_empty("XDG_DATA_DIRS").unwrap_or_else(|| OsString::from("/usr/local/share:/usr/share"));
    // only this app sees the files inside of its AppImage
    let app_image = non_empty("APPDIR").map(PathBuf::from);
    home.into_iter()
        .chain(env::split_paths(&dirs))
        .filter(|dir| !app_image.as_ref().is_some_and(|app| dir.starts_with(app)))
        .collect()
}

fn is_installed(dirs: Vec<PathBuf>) -> bool {
    let file = format!("icons/hicolor/22x22/status/{}.svg", icon_name());
    dirs.iter().any(|dir| dir.join(&file).is_file())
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
    use super::{decode_icon, is_installed};
    use std::path::Path;

    #[test]
    fn icon_is_argb() {
        let icon = decode_icon();
        assert_eq!(icon.data.len(), (icon.width * icon.height * 4) as usize);
        // transparent corner, opaque center
        assert_eq!(icon.data[0], 0);
        let center = ((icon.height / 2 * icon.width + icon.width / 2) * 4) as usize;
        assert_eq!(icon.data[center], 255);
    }

    #[test]
    fn installed_icon_is_found() {
        let resources = Path::new(env!("CARGO_MANIFEST_DIR")).join("../resources");
        assert!(is_installed(vec!["/nonexistent".into(), resources]));
        assert!(!is_installed(vec!["/nonexistent".into()]));
    }
}
