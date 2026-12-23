//! Lets dialogs of other processes be attached to the window.

use gpui_kit::{AnyWindowHandle, AsyncApp};
use lan_mouse_ipc::WindowIdentifier;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};

/// Exports the window through xdg-foreign. The daemon passes the identifier to
/// the portals, which attach their permission prompts to the window.
pub async fn export_window(window: AnyWindowHandle, cx: &mut AsyncApp) -> Option<WindowIdentifier> {
    let handles = window.update(cx, |_, window, _| {
        let surface = HasWindowHandle::window_handle(window).ok()?.as_raw();
        let display = HasDisplayHandle::display_handle(window).ok()?.as_raw();
        Some((surface, display))
    });
    let (surface, display) = handles.ok()??;
    // Uses the pointers before it first waits, so the window still exists.
    let identifier = ashpd::WindowIdentifier::from_raw_handle(&surface, Some(&display)).await?;
    let handle = identifier.to_string().strip_prefix("wayland:")?.to_owned();
    // Dropping it would end the export. The compositor does that once the
    // window is closed, which on Linux also ends this process.
    std::mem::forget(identifier);
    Some(WindowIdentifier::Wayland(handle))
}
