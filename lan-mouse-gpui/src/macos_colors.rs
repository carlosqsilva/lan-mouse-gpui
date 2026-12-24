//! The colors chosen in the System Settings.
#![allow(clashing_extern_declarations)]

use std::{
    ffi::{CStr, c_char, c_double, c_void},
    sync::OnceLock,
};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gpui_kit::Rgba;

use crate::{
    macos_status_item::{Class, Id, Sel, class, msg_send_id, msg_send_id_id, nsstring, sel},
    style::SystemColors,
};

static CHANGES: OnceLock<UnboundedSender<()>> = OnceLock::new();

/// The colors for light or dark windows. Call on the main thread.
pub fn read(dark: bool) -> SystemColors {
    let appearance = match dark {
        true => c"NSAppearanceNameDarkAqua",
        false => c"NSAppearanceNameAqua",
    };
    unsafe {
        let nsappearance = class(c"NSAppearance");
        let previous = msg_send_id(nsappearance, sel(c"currentAppearance"));
        let previous = msg_send_id(previous, sel(c"retain"));
        let appearance =
            msg_send_id_id(nsappearance, sel(c"appearanceNamed:"), nsstring(appearance));
        // the system colors resolve to different values depending on it
        msg_send_id_id(nsappearance, sel(c"setCurrentAppearance:"), appearance);
        let colors = SystemColors {
            accent: color(c"controlAccentColor"),
            window_bg: color(c"windowBackgroundColor"),
            text: color(c"labelColor"),
            text_secondary: color(c"secondaryLabelColor"),
            separator: color(c"separatorColor"),
        };
        msg_send_id_id(nsappearance, sel(c"setCurrentAppearance:"), previous);
        msg_send_id(previous, sel(c"release"));
        log::debug!("system colors, dark: {dark}: {colors:?}");
        colors
    }
}

unsafe fn color(name: &CStr) -> Option<Rgba> {
    let color = msg_send_id(class(c"NSColor"), sel(name));
    let srgb = msg_send_id(class(c"NSColorSpace"), sel(c"sRGBColorSpace"));
    let color = msg_send_id_id(color, sel(c"colorUsingColorSpace:"), srgb);
    if color.is_null() {
        return None;
    }
    let component = |name| msg_send_f64(color, sel(name)) as f32;
    Some(Rgba {
        r: component(c"redComponent"),
        g: component(c"greenComponent"),
        b: component(c"blueComponent"),
        a: component(c"alphaComponent"),
    })
}

/// Sends a message whenever the colors may have changed. Call only once.
pub fn watch() -> UnboundedReceiver<()> {
    let (sender, receiver) = unbounded();
    if CHANGES.set(sender).is_err() {
        log::warn!("already watching the system colors");
        return receiver;
    }
    unsafe {
        let observer =
            objc_allocateClassPair(class(c"NSObject"), c"LanMouseColorObserver".as_ptr(), 0);
        assert!(!observer.is_null(), "failed to allocate color observer");
        class_addMethod(
            observer,
            sel(c"colorsChanged:"),
            colors_changed as *const c_void,
            c"v@:@".as_ptr(),
        );
        objc_registerClassPair(observer);
        // never released, it observes until the app quits
        let observer = msg_send_id(msg_send_id(observer, sel(c"alloc")), sel(c"init"));
        let center = msg_send_id(class(c"NSNotificationCenter"), sel(c"defaultCenter"));
        msg_send_add_observer(
            center,
            sel(c"addObserver:selector:name:object:"),
            observer,
            sel(c"colorsChanged:"),
            nsstring(c"NSSystemColorsDidChangeNotification"),
            std::ptr::null_mut(),
        );
    }
    receiver
}

extern "C" fn colors_changed(_this: Id, _cmd: Sel, _notification: Id) {
    if let Some(changes) = CHANGES.get() {
        let _ = changes.unbounded_send(());
    }
}

#[link(name = "objc")]
extern "C" {
    fn objc_allocateClassPair(superclass: Class, name: *const c_char, extra_bytes: usize) -> Class;
    fn objc_registerClassPair(class: Class);
    fn class_addMethod(class: Class, name: Sel, imp: *const c_void, types: *const c_char) -> i8;
    #[link_name = "objc_msgSend"]
    fn msg_send_f64(receiver: Id, selector: Sel) -> c_double;
    #[link_name = "objc_msgSend"]
    fn msg_send_add_observer(
        receiver: Id,
        selector: Sel,
        observer: Id,
        action: Sel,
        name: Id,
        object: Id,
    );
}
