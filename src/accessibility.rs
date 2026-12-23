//! Exits the process when the macOS Accessibility permission is revoked.
//!
//! An event tap that is still active at that point can block all mouse and
//! keyboard input, and ending the process is the only reliable way to remove it.

use std::{ffi::c_uchar, thread, time::Duration};

const INTERVAL: Duration = Duration::from_secs(1);

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    // returns `Boolean`, which is not guaranteed to be a valid `bool`
    fn AXIsProcessTrusted() -> c_uchar;
}

fn is_trusted() -> bool {
    // the real permission can't be changed by tests
    #[cfg(feature = "gpui_driver")]
    if let Some(path) = std::env::var_os("LAN_MOUSE_TEST_ACCESSIBILITY") {
        return std::path::Path::new(&path).exists();
    }
    unsafe { AXIsProcessTrusted() != 0 }
}

/// Runs in its own thread, to work even if the event loop is stuck.
pub fn exit_when_revoked() {
    thread::spawn(|| {
        wait_until_revoked(is_trusted, || thread::sleep(INTERVAL));
        log::error!("accessibility permission was revoked, exiting to not block input");
        // skips exit handlers, which might wait for another thread
        unsafe { libc::_exit(1) };
    });
}

/// Does not return if the permission is missing from the start, only once it
/// was granted and is missing again.
fn wait_until_revoked(mut is_trusted: impl FnMut() -> bool, mut wait: impl FnMut()) {
    let mut was_trusted = false;
    loop {
        let trusted = is_trusted();
        if was_trusted && !trusted {
            return;
        }
        was_trusted = trusted;
        wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_revoked_permission_ends_waiting() {
        let mut states = [false, false, true, true, false, true].into_iter();
        wait_until_revoked(|| states.next().unwrap(), || {});
        assert_eq!(states.collect::<Vec<_>>(), [true]);
    }
}
