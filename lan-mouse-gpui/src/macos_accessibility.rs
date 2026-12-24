//! The macOS Accessibility permission, required to capture and emulate input.
//!
//! On macOS 13 and later it includes Input Monitoring and posting events, so
//! it is the only permission users have to care about.

use std::ffi::{c_uchar, c_void};
use std::process::Command;
use std::ptr;

const SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";

const PRIVACY_URL: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy";

type CFTypeRef = *const c_void;

// These return `Boolean`, which is not guaranteed to be a valid `bool`.
#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    static kAXTrustedCheckOptionPrompt: CFTypeRef;
    fn AXIsProcessTrusted() -> c_uchar;
    fn AXIsProcessTrustedWithOptions(options: CFTypeRef) -> c_uchar;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGRequestListenEventAccess() -> c_uchar;
    fn CGRequestPostEventAccess() -> c_uchar;
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: u64,
        callback: extern "C" fn(CFTypeRef, u32, CFTypeRef, CFTypeRef) -> CFTypeRef,
        user_info: *const c_void,
    ) -> CFTypeRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    static kCFBooleanTrue: CFTypeRef;
    fn CFDictionaryCreate(
        allocator: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFTypeRef;
    fn CFMachPortInvalidate(port: CFTypeRef);
    fn CFRelease(value: CFTypeRef);
}

/// A file that exists while the permission is "granted": the real permission
/// can't be changed by tests.
#[cfg(feature = "driver")]
fn test_file() -> Option<std::path::PathBuf> {
    std::env::var_os("LAN_MOUSE_TEST_ACCESSIBILITY").map(Into::into)
}

pub fn is_granted() -> bool {
    #[cfg(feature = "driver")]
    if let Some(file) = test_file() {
        return file.exists();
    }
    unsafe { AXIsProcessTrusted() != 0 }
}

/// Lets macOS ask for the permission if it is missing. Otherwise makes sure
/// that this app is listed in the related sections of the System Settings.
///
/// Never does both: the latter would show a second dialog.
pub fn request() {
    #[cfg(feature = "driver")]
    if test_file().is_some() {
        return;
    }
    if is_granted() {
        log::debug!("registering for input monitoring and posting events");
        unsafe {
            register_input_monitoring();
            CGRequestPostEventAccess();
        }
    } else {
        log::info!("asking for the accessibility permission");
        unsafe { show_prompt() };
    }
}

unsafe fn show_prompt() {
    let options = CFDictionaryCreate(
        ptr::null(),
        &kAXTrustedCheckOptionPrompt,
        &kCFBooleanTrue,
        1,
        &kCFTypeDictionaryKeyCallBacks,
        &kCFTypeDictionaryValueCallBacks,
    );
    AXIsProcessTrustedWithOptions(options);
    CFRelease(options);
}

/// The request alone does not always list the app, but trying to create an
/// event tap does. A session tap, unlike a HID tap, never shows a dialog about
/// the Accessibility permission.
unsafe fn register_input_monitoring() {
    const SESSION_EVENT_TAP: u32 = 1;
    const HEAD_INSERT: u32 = 0;
    const LISTEN_ONLY: u32 = 1;
    const KEY_DOWN_MASK: u64 = 1 << 10;

    extern "C" fn ignore(_: CFTypeRef, _: u32, event: CFTypeRef, _: CFTypeRef) -> CFTypeRef {
        event
    }

    CGRequestListenEventAccess();
    let tap = CGEventTapCreate(
        SESSION_EVENT_TAP,
        HEAD_INSERT,
        LISTEN_ONLY,
        KEY_DOWN_MASK,
        ignore,
        ptr::null(),
    );
    if !tap.is_null() {
        // Releasing it is not enough to remove the tap. macOS would keep sending
        // it keys that it never handles, and type them again when this app quits.
        CFMachPortInvalidate(tap);
        CFRelease(tap);
    }
}

pub fn open_settings() {
    open(SETTINGS_URL);
}

/// There is no known link to its Local Network section.
pub fn open_privacy_settings() {
    open(PRIVACY_URL);
}

fn open(url: &str) {
    if let Err(e) = Command::new("/usr/bin/open").arg(url).spawn() {
        log::error!("could not open the System Settings: {e}");
    }
}
