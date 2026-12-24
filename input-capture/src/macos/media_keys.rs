//! Volume, brightness and media keys.
//!
//! macOS does not report them as key presses, but as `NSEventTypeSystemDefined`
//! events. [`CGEventType`](core_graphics::event::CGEventType) does not include
//! that type, so passing them to a `CGEventTap` would be undefined behavior.
//! They need an event tap of their own.

use super::{InputCaptureState, MacosCaptureCreationError};
use crate::{CaptureEvent, Position};
use core_foundation::{
    base::TCFType,
    mach_port::{CFMachPort, CFMachPortInvalidate, CFMachPortRef},
    runloop::{CFRunLoop, kCFRunLoopCommonModes},
};
use input_event::{Event, KeyboardEvent, scancode::Linux};
use libc::c_void;
use std::{ffi::c_char, ptr, sync::Arc};
use tokio::sync::{Mutex, mpsc::Sender};

const SYSTEM_DEFINED: u32 = 14;
const TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
/// `NX_SUBTYPE_AUX_CONTROL_BUTTONS`
const AUX_CONTROL_BUTTONS: i16 = 8;

type CGEventRef = *mut c_void;
type Id = *mut c_void;
type Sel = *mut c_void;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: u64,
        callback: extern "C" fn(*const c_void, u32, CGEventRef, *mut c_void) -> CGEventRef,
        user_info: *mut c_void,
    ) -> CFMachPortRef;
    fn CGEventTapEnable(tap: *mut c_void, enable: bool);
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {}

#[link(name = "objc")]
#[allow(clashing_extern_declarations)]
extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
    #[link_name = "objc_msgSend"]
    fn msg_send_id_ptr(receiver: Id, selector: Sel, value: *mut c_void) -> Id;
    #[link_name = "objc_msgSend"]
    fn msg_send_i16(receiver: Id, selector: Sel) -> i16;
    #[link_name = "objc_msgSend"]
    fn msg_send_isize(receiver: Id, selector: Sel) -> isize;
}

struct Context {
    state: Arc<Mutex<InputCaptureState>>,
    event_tx: Sender<(Position, CaptureEvent)>,
    port: CFMachPortRef,
}

/// Captures the keys while it exists, on the run loop of the current thread.
pub(super) struct MediaKeyTap {
    port: CFMachPort,
    context: *mut Context,
}

impl MediaKeyTap {
    pub(super) fn new(
        state: Arc<Mutex<InputCaptureState>>,
        event_tx: Sender<(Position, CaptureEvent)>,
    ) -> Result<Self, MacosCaptureCreationError> {
        const SESSION_EVENT_TAP: u32 = 1;
        const HEAD_INSERT: u32 = 0;
        const DEFAULT_OPTIONS: u32 = 0;

        let context = Box::into_raw(Box::new(Context {
            state,
            event_tx,
            port: ptr::null_mut(),
        }));
        // SAFETY: `context` lives until the tap is invalidated in `drop`. The
        // callback only runs on this thread, while its run loop is running.
        unsafe {
            let port = CGEventTapCreate(
                SESSION_EVENT_TAP,
                HEAD_INSERT,
                DEFAULT_OPTIONS,
                1 << SYSTEM_DEFINED,
                callback,
                context.cast(),
            );
            if port.is_null() {
                drop(Box::from_raw(context));
                return Err(MacosCaptureCreationError::EventTapCreation);
            }
            (*context).port = port;
            let tap = Self {
                port: CFMachPort::wrap_under_create_rule(port),
                context,
            };
            let source = tap
                .port
                .create_runloop_source(0)
                .map_err(|_| MacosCaptureCreationError::EventTapCreation)?;
            CFRunLoop::get_current().add_source(&source, kCFRunLoopCommonModes);
            Ok(tap)
        }
    }
}

impl Drop for MediaKeyTap {
    fn drop(&mut self) {
        // SAFETY: the callback is not called anymore once the port is invalid
        unsafe {
            CFMachPortInvalidate(self.port.as_concrete_TypeRef());
            drop(Box::from_raw(self.context));
        }
    }
}

extern "C" fn callback(
    _proxy: *const c_void,
    event_type: u32,
    event: CGEventRef,
    context: *mut c_void,
) -> CGEventRef {
    // SAFETY: see `MediaKeyTap::new`
    let context = unsafe { &*context.cast::<Context>() };
    if event_type == TAP_DISABLED_BY_TIMEOUT {
        log::warn!("media key tap disabled by timeout, enabling it again");
        unsafe { CGEventTapEnable(context.port.cast(), true) };
        return event;
    }
    if event_type != SYSTEM_DEFINED {
        return event;
    }
    let Some(position) = context.state.blocking_lock().current_pos else {
        return event;
    };
    // SAFETY: `event` is valid during the callback
    let Some((key, state)) = (unsafe { read(event) }).and_then(decode) else {
        return event;
    };
    let key = Event::Keyboard(KeyboardEvent::Key {
        time: 0,
        key: key as u32,
        state,
    });
    // fails if the capture was just dropped
    let _ = context
        .event_tx
        .blocking_send((position, CaptureEvent::Input(key)));
    ptr::null_mut()
}

/// `data1` of the event if it is about one of the keys. Only `NSEvent` has
/// a documented way to get it.
unsafe fn read(event: CGEventRef) -> Option<isize> {
    let pool = objc_autoreleasePoolPush();
    let ns_event = msg_send_id_ptr(
        objc_getClass(c"NSEvent".as_ptr()),
        sel_registerName(c"eventWithCGEvent:".as_ptr()),
        event,
    );
    let data = (!ns_event.is_null()
        && msg_send_i16(ns_event, sel_registerName(c"subtype".as_ptr())) == AUX_CONTROL_BUTTONS)
        .then(|| msg_send_isize(ns_event, sel_registerName(c"data1".as_ptr())));
    objc_autoreleasePoolPop(pool);
    data
}

/// The key and whether it is pressed. `None` for keys without an equivalent,
/// which macOS continues to handle.
fn decode(data: isize) -> Option<(Linux, u8)> {
    // `NX_KEYTYPE_*` in `IOKit/hidsystem/ev_keymap.h`
    let key = match (data >> 16) & 0xffff {
        0 => Linux::KeyVolumeUp,
        1 => Linux::KeyVolumeDown,
        2 => Linux::KeyBrightnessUp,
        3 => Linux::KeyBrightnessDown,
        7 => Linux::KeyMute,
        16 => Linux::KeyPlayPause,
        // the keys next to it send the latter on newer keyboards
        17 | 19 => Linux::KeyNextSong,
        18 | 20 => Linux::KeyPreviousSong,
        21 => Linux::KeyKbdIllumUp,
        22 => Linux::KeyKbdIllumDown,
        23 => Linux::KeyKbdIllumToggle,
        _ => return None,
    };
    match (data >> 8) & 0xff {
        0xa => Some((key, 1)),
        0xb => Some((key, 0)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_decoded() {
        assert_eq!(decode(0x0000_0a00), Some((Linux::KeyVolumeUp, 1)));
        // repeated while it is held
        assert_eq!(decode(0x0000_0a01), Some((Linux::KeyVolumeUp, 1)));
        assert_eq!(decode(0x0000_0b00), Some((Linux::KeyVolumeUp, 0)));
        assert_eq!(decode(0x0007_0a00), Some((Linux::KeyMute, 1)));
        assert_eq!(decode(0x0013_0b00), Some((Linux::KeyNextSong, 0)));
    }

    #[test]
    fn other_events_are_left_to_macos() {
        // the power key and an unknown state
        assert_eq!(decode(0x0006_0a00), None);
        assert_eq!(decode(0x0000_0c00), None);
    }
}
