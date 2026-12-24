//! Starting Lan Mouse again shows the window of the running instance.
//!
//! Uses the standard `org.freedesktop.Application` D-Bus interface.

use std::{collections::HashMap, sync::OnceLock};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use zbus::{
    blocking::{Connection, connection::Builder},
    fdo::RequestNameFlags,
    zvariant::{OwnedValue, Value},
};

use crate::StatusItemEvent;

const PATH: &str = "/carlosqsilva/LanMouse";

struct Application {
    events: UnboundedSender<StatusItemEvent>,
}

#[zbus::interface(name = "org.freedesktop.Application")]
impl Application {
    fn activate(&self, _platform_data: HashMap<String, OwnedValue>) {
        // only fails while quitting
        let _ = self.events.unbounded_send(StatusItemEvent::Open);
    }
}

/// Tests must not find the instance of the user.
fn bus_name() -> String {
    #[cfg(feature = "driver")]
    if let Ok(name) = std::env::var("LAN_MOUSE_TEST_BUS_NAME") {
        return name;
    }
    crate::APP_ID.into()
}

/// Returns `None` after asking an already running instance to show its window.
pub fn acquire() -> zbus::Result<Option<UnboundedReceiver<StatusItemEvent>>> {
    // the name is released once the connection is dropped
    static CONNECTION: OnceLock<Connection> = OnceLock::new();

    let (events, receiver) = unbounded();
    let connection = Builder::session()?
        .serve_at(PATH, Application { events })?
        .build()?;
    let name = bus_name();
    match connection.request_name_with_flags(name.as_str(), RequestNameFlags::DoNotQueue.into()) {
        Ok(_) => {
            let _ = CONNECTION.set(connection);
            Ok(Some(receiver))
        }
        Err(zbus::Error::NameTaken) => {
            let platform_data = HashMap::<&str, Value>::new();
            connection.call_method(
                Some(name.as_str()),
                PATH,
                Some("org.freedesktop.Application"),
                "Activate",
                &(platform_data,),
            )?;
            Ok(None)
        }
        Err(e) => Err(e),
    }
}
