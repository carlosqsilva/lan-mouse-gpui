//! Connection to the lan-mouse daemon and the state it reports.
//!
//! Lives independently of the window, which can be closed on macOS.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    thread,
    time::Duration,
};

use futures::{StreamExt, channel::mpsc};
use gpui_kit::*;
use lan_mouse_ipc::{
    ClientConfig, ClientHandle, ClientState, FrontendEvent, FrontendRequest, FrontendRequestWriter,
    IpcError, Status,
};

const RECONNECT_DELAY: Duration = Duration::from_secs(1);

/// how long a daemon that was just spawned may take until it is reported as not running
const START_TIMEOUT: Duration = Duration::from_secs(5);

/// Any device in the network can ask, so limit how much it can fill the window.
const MAX_REQUESTS: usize = 5;

/// An unknown device asks to control this computer.
pub struct NewRequest;

impl EventEmitter<NewRequest> for Daemon {}

enum Message {
    Connected(FrontendRequestWriter),
    Event(Box<FrontendEvent>),
    Disconnected,
}

#[derive(Default)]
pub struct Daemon {
    writer: Option<FrontendRequestWriter>,
    /// the daemon was just spawned and is not expected to be connected yet
    pub starting: bool,
    pub clients: BTreeMap<ClientHandle, (ClientConfig, ClientState)>,
    /// `None` until reported by the daemon
    pub capture: Option<Status>,
    /// `None` until reported by the daemon
    pub emulation: Option<Status>,
    pub error: Option<String>,
    /// fingerprint of this computer
    pub fingerprint: Option<String>,
    /// names of the devices that may control this computer, by fingerprint
    pub authorized: HashMap<String, String>,
    /// fingerprints of unknown devices waiting for a decision
    pub requests: Vec<String>,
    /// requests not to be shown again until this app is restarted
    ignored: HashSet<String>,
    /// clients requested by this window that the daemon has not created yet
    pending_creates: usize,
    /// client created on request of this window, to be opened for editing
    created: Option<ClientHandle>,
}

struct GlobalDaemon(Entity<Daemon>);

impl Global for GlobalDaemon {}

impl Daemon {
    /// Connects in the background, and again whenever the connection is lost.
    pub fn init(starting: bool, cx: &mut App) {
        let (tx, mut rx) = mpsc::unbounded();
        thread::spawn(move || run_connection(tx));
        let daemon = cx.new(|cx| {
            cx.spawn(async move |this: WeakEntity<Self>, cx| {
                while let Some(message) = rx.next().await {
                    if this
                        .update(cx, |this, cx| this.handle(message, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
            cx.spawn(async move |this: WeakEntity<Self>, cx| {
                cx.background_executor().timer(START_TIMEOUT).await;
                let _ = this.update(cx, |this, cx| {
                    this.starting = false;
                    cx.notify();
                });
            })
            .detach();
            Self {
                starting,
                ..Self::default()
            }
        });
        cx.set_global(GlobalDaemon(daemon));
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalDaemon>().0.clone()
    }

    pub fn is_connected(&self) -> bool {
        self.writer.is_some()
    }

    pub fn request(&mut self, request: FrontendRequest) {
        let Some(writer) = &mut self.writer else {
            log::warn!("not connected to the daemon, dropping {request:?}");
            return;
        };
        // a broken connection is reported by the reader as well
        if let Err(e) = writer.request(request) {
            log::error!("could not send request to the daemon: {e}");
        }
    }

    pub fn create_client(&mut self) {
        self.pending_creates += 1;
        self.request(FrontendRequest::Create);
    }

    pub fn ignore_request(&mut self, fingerprint: &str) {
        self.requests.retain(|request| request != fingerprint);
        self.ignored.insert(fingerprint.to_owned());
    }

    /// Returns whether the request is new.
    fn add_request(&mut self, fingerprint: String) -> bool {
        let new = !self.ignored.contains(&fingerprint)
            && !self.authorized.contains_key(&fingerprint)
            && !self.requests.contains(&fingerprint)
            && self.requests.len() < MAX_REQUESTS;
        if new {
            log::info!("unknown device asks to connect: {fingerprint}");
            self.requests.push(fingerprint);
        }
        new
    }

    /// The client to open for editing, returned only once.
    pub fn take_created(&mut self) -> Option<ClientHandle> {
        self.created.take()
    }

    fn handle(&mut self, message: Message, cx: &mut Context<Self>) {
        match message {
            Message::Connected(writer) => {
                log::info!("connected to the daemon");
                self.writer = Some(writer);
                // A daemon started with `--wait-for-window` does nothing until it gets this.
                self.request(FrontendRequest::WindowIdentifier(None));
                self.request(FrontendRequest::Sync);
            }
            Message::Disconnected => {
                log::warn!("lost the connection to the daemon");
                *self = Self {
                    ignored: std::mem::take(&mut self.ignored),
                    ..Self::default()
                };
            }
            Message::Event(event) => match *event {
                FrontendEvent::ConnectionAttempt { fingerprint } => {
                    if self.add_request(fingerprint) {
                        cx.emit(NewRequest);
                    }
                }
                event => self.handle_event(event),
            },
        }
        cx.notify();
    }

    fn handle_event(&mut self, event: FrontendEvent) {
        log::debug!("{event:?}");
        match event {
            FrontendEvent::Created(handle, config, state) => {
                self.clients.insert(handle, (config, state));
                if self.pending_creates > 0 {
                    self.pending_creates -= 1;
                    self.created = Some(handle);
                }
            }
            FrontendEvent::State(handle, config, state) => {
                self.clients.insert(handle, (config, state));
            }
            FrontendEvent::Deleted(handle) | FrontendEvent::NoSuchClient(handle) => {
                self.clients.remove(&handle);
            }
            FrontendEvent::Enumerate(clients) => {
                self.clients = clients
                    .into_iter()
                    .map(|(handle, config, state)| (handle, (config, state)))
                    .collect();
            }
            FrontendEvent::CaptureStatus(status) => self.capture = Some(status),
            FrontendEvent::EmulationStatus(status) => self.emulation = Some(status),
            FrontendEvent::Error(error) => self.error = Some(error),
            FrontendEvent::PublicKeyFingerprint(fingerprint) => {
                self.fingerprint = Some(fingerprint);
            }
            FrontendEvent::AuthorizedUpdated(authorized) => {
                self.requests
                    .retain(|request| !authorized.contains_key(request));
                self.ignored
                    .retain(|ignored| !authorized.contains_key(ignored));
                self.authorized = authorized;
            }
            // not shown by this frontend yet
            FrontendEvent::PortChanged(..)
            | FrontendEvent::DeviceConnected { .. }
            | FrontendEvent::DeviceEntered { .. }
            | FrontendEvent::IncomingDisconnected(_)
            | FrontendEvent::ConnectionAttempt { .. } => {}
        }
    }
}

/// Runs until the receiver is dropped.
fn run_connection(tx: mpsc::UnboundedSender<Message>) {
    loop {
        // waits until the daemon is running
        let (mut reader, writer) = match lan_mouse_ipc::connect() {
            Ok(connection) => connection,
            Err(e) => return log::error!("could not connect to the daemon: {e}"),
        };
        if tx.unbounded_send(Message::Connected(writer)).is_err() {
            return;
        }
        while let Some(event) = reader.next_event() {
            match event {
                Ok(event) => {
                    if tx.unbounded_send(Message::Event(event.into())).is_err() {
                        return;
                    }
                }
                // e.g. an event added by a newer daemon
                Err(IpcError::Json(e)) => log::warn!("ignoring unknown event: {e}"),
                Err(e) => {
                    log::error!("{e}");
                    break;
                }
            }
        }
        if tx.unbounded_send(Message::Disconnected).is_err() {
            return;
        }
        thread::sleep(RECONNECT_DELAY);
    }
}

#[cfg(test)]
mod tests {
    // not a glob: `gpui_kit::test` would replace the standard `#[test]`
    use super::{ClientHandle, Daemon, FrontendEvent, MAX_REQUESTS};

    fn created(handle: ClientHandle) -> FrontendEvent {
        FrontendEvent::Created(handle, Default::default(), Default::default())
    }

    #[test]
    fn only_requested_clients_are_opened_for_editing() {
        let mut daemon = Daemon::default();
        // e.g. created by the CLI
        daemon.handle_event(created(0));
        assert_eq!(daemon.take_created(), None);

        daemon.create_client();
        daemon.handle_event(created(1));
        assert_eq!(daemon.take_created(), Some(1));
        assert_eq!(daemon.take_created(), None);
        assert_eq!(daemon.clients.len(), 2);
    }

    #[test]
    fn unknown_devices_are_requested_once() {
        let mut daemon = Daemon::default();
        assert!(daemon.add_request("a".into()));
        assert!(!daemon.add_request("a".into()));

        daemon.ignore_request("a");
        assert!(daemon.requests.is_empty());
        assert!(!daemon.add_request("a".into()));

        assert!(daemon.add_request("b".into()));
        let authorized = [("b".to_owned(), "laptop".to_owned())].into();
        daemon.handle_event(FrontendEvent::AuthorizedUpdated(authorized));
        assert!(daemon.requests.is_empty());
        assert!(!daemon.add_request("b".into()));

        // asks again after it was removed
        daemon.handle_event(FrontendEvent::AuthorizedUpdated(Default::default()));
        assert!(daemon.add_request("b".into()));
    }

    #[test]
    fn requests_are_limited() {
        let mut daemon = Daemon::default();
        for i in 0..2 * MAX_REQUESTS {
            daemon.add_request(i.to_string());
        }
        assert_eq!(daemon.requests.len(), MAX_REQUESTS);
    }

    #[test]
    fn enumerate_replaces_all_clients() {
        let mut daemon = Daemon::default();
        daemon.handle_event(created(0));
        let client = (3, Default::default(), Default::default());
        daemon.handle_event(FrontendEvent::Enumerate(vec![client]));
        assert_eq!(daemon.clients.keys().collect::<Vec<_>>(), [&3]);
        daemon.handle_event(FrontendEvent::Deleted(3));
        assert!(daemon.clients.is_empty());
    }
}
