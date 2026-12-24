//! Opening the app when the user logs in.
//!
//! macOS keeps the state and shows the app in the settings, where the user can
//! remove it as well.
#![allow(clashing_extern_declarations)]

use std::{
    env,
    ffi::{CStr, c_char},
    io, ptr,
};

use crate::macos_status_item::{Id, Sel, class, msg_send_id, objc_getClass, sel};

/// `SMAppServiceStatusEnabled`
const ENABLED: isize = 1;
/// `kAEOpenApplication`
const OPEN_APPLICATION: u32 = u32::from_be_bytes(*b"oapp");
/// `keyAEPropData`
const PROPERTY_DATA: u32 = u32::from_be_bytes(*b"prdt");
/// `keyAELaunchedAsLogInItem`
const LOGIN_ITEM: u32 = u32::from_be_bytes(*b"lgit");

/// Whether only the menu bar item should show up. Call while launching: macOS
/// tells only then that it opened the app because of the login.
pub fn is_hidden_start() -> bool {
    env::var_os("LAN_MOUSE_HIDDEN").is_some() || unsafe { is_opened_at_login() }
}

unsafe fn is_opened_at_login() -> bool {
    let manager = msg_send_id(
        class(c"NSAppleEventManager"),
        sel(c"sharedAppleEventManager"),
    );
    // messages to nil return zero
    let event = msg_send_id(manager, sel(c"currentAppleEvent"));
    let data = msg_send_id_u32(event, sel(c"paramDescriptorForKeyword:"), PROPERTY_DATA);
    msg_send_u32(event, sel(c"eventID")) == OPEN_APPLICATION
        && msg_send_u32(data, sel(c"enumCodeValue")) == LOGIN_ITEM
}

pub fn is_enabled() -> bool {
    unsafe { service().is_some_and(|service| status(service) == ENABLED) }
}

/// Takes effect at the next login.
pub fn set_enabled(enabled: bool) -> io::Result<()> {
    unsafe {
        let service = service().ok_or_else(|| io::Error::other("this needs macOS 13 or later"))?;
        let action = match enabled {
            true => c"registerAndReturnError:",
            false => c"unregisterAndReturnError:",
        };
        let mut error = ptr::null_mut();
        let done = msg_send_bool_out(service, sel(action), &mut error) != 0;
        // it is also an error if nothing had to be changed
        if done || (status(service) == ENABLED) == enabled {
            return Ok(());
        }
        Err(io::Error::other(description(error)))
    }
}

unsafe fn service() -> Option<Id> {
    let class = objc_getClass(c"SMAppService".as_ptr());
    let service = msg_send_id(class, sel(c"mainAppService"));
    (!service.is_null()).then_some(service)
}

unsafe fn status(service: Id) -> isize {
    msg_send_isize(service, sel(c"status"))
}

unsafe fn description(error: Id) -> String {
    let text = msg_send_id(error, sel(c"localizedDescription"));
    let text = msg_send_ptr(text, sel(c"UTF8String"));
    match text.is_null() {
        true => "unknown error".into(),
        false => CStr::from_ptr(text).to_string_lossy().into_owned(),
    }
}

#[link(name = "ServiceManagement", kind = "framework")]
extern "C" {}

#[link(name = "objc")]
extern "C" {
    #[link_name = "objc_msgSend"]
    fn msg_send_id_u32(receiver: Id, selector: Sel, value: u32) -> Id;
    #[link_name = "objc_msgSend"]
    fn msg_send_u32(receiver: Id, selector: Sel) -> u32;
    #[link_name = "objc_msgSend"]
    fn msg_send_isize(receiver: Id, selector: Sel) -> isize;
    #[link_name = "objc_msgSend"]
    fn msg_send_bool_out(receiver: Id, selector: Sel, error: *mut Id) -> i8;
    #[link_name = "objc_msgSend"]
    fn msg_send_ptr(receiver: Id, selector: Sel) -> *const c_char;
}
