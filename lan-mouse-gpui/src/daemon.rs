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
    ClientConfig, ClientHandle, ClientState, DisplayGeometry, FrontendEvent, FrontendRequest,
    FrontendRequestWriter, IpcError, Status, WindowIdentifier,
};

use crate::Service;

const RECONNECT_DELAY: Duration = Duration::from_secs(1);

/// how long a daemon that was just spawned may take until it is reported as not running
const START_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a daemon may take until capture and emulation are on. It reports
/// them as off until then, which is not worth a warning.
const SETTLE_TIME: Duration = Duration::from_secs(2);

/// Any device in the network can ask, so limit how much it can fill the window.
const MAX_REQUESTS: usize = 5;

/// An unknown device asks to control this computer.
pub struct NewRequest;

impl EventEmitter<NewRequest> for Daemon {}

/// A port that this computer could not listen on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortError {
    /// `None` if it was not requested by this window
    pub port: Option<u16>,
    /// another app is listening on it
    pub in_use: bool,
}

enum Message {
    Connected(FrontendRequestWriter),
    Event(Box<FrontendEvent>),
    Disconnected,
}

#[derive(Default)]
pub struct Daemon {
    service: Option<Box<dyn Service>>,
    writer: Option<FrontendRequestWriter>,
    /// the daemon was just spawned and is not expected to be connected yet
    pub starting: bool,
    /// what the daemon can attach permission prompts to, `None` until known
    window_id: Option<Option<WindowIdentifier>>,
    start_timeout: Option<Task<()>>,
    /// set while capture and emulation may only be off because of the start
    settling: Option<Task<()>>,
    /// the macOS permission to capture and emulate input
    pub accessibility: bool,
    pub clients: BTreeMap<ClientHandle, (ClientConfig, ClientState)>,
    /// displays of this computer, empty until reported by the daemon
    pub displays: Vec<DisplayGeometry>,
    /// `None` until reported by the daemon
    pub capture: Option<Status>,
    /// `None` until reported by the daemon
    pub emulation: Option<Status>,
    pub error: Option<String>,
    /// port this computer listens on
    pub port: Option<u16>,
    /// set if the port could not be changed
    pub port_error: Option<PortError>,
    /// port requested by this window that the daemon has not confirmed yet
    requested_port: Option<u16>,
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
    pub fn init(service: impl Service, cx: &mut App) {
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
            let mut this = Self {
                accessibility: true,
                // only Linux has something to wait for
                window_id: cfg!(not(target_os = "linux")).then_some(None),
                ..Self::default()
            };
            if service.is_owned() {
                this.set_starting(cx);
            }
            this.service = Some(Box::new(service));
            this
        });
        cx.set_global(GlobalDaemon(daemon));
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalDaemon>().0.clone()
    }

    pub fn is_connected(&self) -> bool {
        self.writer.is_some()
    }

    /// Whether capture and emulation are off, and not only until the daemon has
    /// started them.
    pub fn sharing_off(&self) -> (bool, bool) {
        let off = |status| self.settling.is_none() && status == Some(Status::Disabled);
        (off(self.capture), off(self.emulation))
    }

    fn settle(&mut self, cx: &mut Context<Self>) {
        // replaces, and thereby cancels, the previous one
        self.settling = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE_TIME).await;
            let _ = this.update(cx, |this, cx| {
                this.settling = None;
                cx.notify();
            });
        }));
    }

    fn set_starting(&mut self, cx: &mut Context<Self>) {
        self.starting = true;
        // the old daemon may have reported them as off
        self.settle(cx);
        self.start_timeout = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(START_TIMEOUT).await;
            let _ = this.update(cx, |this, cx| {
                this.starting = false;
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub fn start_service(&mut self, cx: &mut Context<Self>) {
        let Some(service) = &mut self.service else {
            return;
        };
        match service.start() {
            Ok(()) => self.set_starting(cx),
            Err(e) => log::error!("could not start the daemon: {e}"),
        }
    }

    pub fn stop_service(&mut self) {
        if let Some(Err(e)) = self.service.as_mut().map(|service| service.stop()) {
            log::error!("could not stop the daemon: {e}");
        }
    }

    /// Enables capture and emulation, e.g. after a permission was granted.
    pub fn retry_input(&mut self, cx: &mut Context<Self>) {
        let owned = self.service.as_ref().is_some_and(|s| s.is_owned());
        // macOS may not tell a running process about new permissions
        if cfg!(target_os = "macos") && (owned || !self.is_connected()) {
            self.stop_service();
            self.start_service(cx);
        } else {
            self.request(FrontendRequest::EnableCapture);
            self.request(FrontendRequest::EnableEmulation);
        }
    }

    #[cfg(target_os = "macos")]
    pub fn set_accessibility(&mut self, granted: bool, cx: &mut Context<Self>) {
        self.accessibility = granted;
        if granted {
            self.retry_input(cx);
        } else {
            // the daemon also exits by itself
            self.stop_service();
        }
        cx.notify();
    }

    #[cfg(target_os = "linux")]
    pub fn set_window_id(&mut self, id: Option<WindowIdentifier>) {
        self.window_id = Some(id);
        if self.is_connected() {
            self.send_window_id();
        }
    }

    /// A daemon started with `--wait-for-window` does nothing until it gets this.
    fn send_window_id(&mut self) {
        if let Some(id) = self.window_id.clone() {
            self.request(FrontendRequest::WindowIdentifier(id));
        }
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

    pub fn dismiss_error(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        cx.notify();
    }

    pub fn change_port(&mut self, port: u16) {
        self.requested_port = Some(port);
        self.request(FrontendRequest::ChangePort(port));
    }

    pub fn create_client(&mut self) {
        self.pending_creates += 1;
        self.request(FrontendRequest::Create);
    }

    /// The name the user gave a device when allowing it to control this computer.
    /// Known once this computer was connected to it.
    pub fn given_name(&self, state: &ClientState) -> Option<&str> {
        let name = self.authorized.get(state.fingerprint.as_ref()?)?.trim();
        (!name.is_empty()).then_some(name)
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
                self.starting = false;
                self.settle(cx);
                self.send_window_id();
                self.request(FrontendRequest::Sync);
            }
            Message::Disconnected => {
                log::warn!("lost the connection to the daemon");
                *self = Self {
                    service: self.service.take(),
                    starting: self.starting,
                    window_id: self.window_id.take(),
                    start_timeout: self.start_timeout.take(),
                    settling: self.settling.take(),
                    accessibility: self.accessibility,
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
            FrontendEvent::Displays(displays) => self.displays = displays,
            FrontendEvent::CaptureStatus(status) => self.capture = Some(status),
            FrontendEvent::EmulationStatus(status) => self.emulation = Some(status),
            FrontendEvent::Error(error) => self.error = Some(error),
            FrontendEvent::PortChanged(port, error) => {
                self.port = Some(port);
                let requested = self.requested_port.take();
                self.port_error = error.map(|error| {
                    log::warn!("could not change the port: {error}");
                    PortError {
                        port: requested,
                        // the error number depends on the system
                        in_use: error.to_lowercase().contains("in use"),
                    }
                });
            }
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
            FrontendEvent::DeviceConnected { .. }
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
    use super::{ClientHandle, Daemon, FrontendEvent, MAX_REQUESTS, PortError, Status, Task};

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
    fn sharing_is_not_off_while_the_daemon_starts() {
        let mut daemon = Daemon::default();
        assert_eq!(daemon.sharing_off(), (false, false));
        daemon.settling = Some(Task::ready(()));
        daemon.handle_event(FrontendEvent::CaptureStatus(Status::Disabled));
        assert_eq!(daemon.sharing_off(), (false, false));
        daemon.settling = None;
        assert_eq!(daemon.sharing_off(), (true, false));
        daemon.handle_event(FrontendEvent::CaptureStatus(Status::Enabled));
        assert_eq!(daemon.sharing_off(), (false, false));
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
    fn given_names_are_found_by_fingerprint() {
        let mut daemon = Daemon::default();
        let mut state = lan_mouse_ipc::ClientState::default();
        daemon.authorized = [("a", "laptop"), ("b", " ")]
            .map(|(fingerprint, name)| (fingerprint.into(), name.into()))
            .into();
        for (fingerprint, name) in [
            (None, None),
            (Some("a"), Some("laptop")),
            (Some("b"), None),
            (Some("c"), None),
        ] {
            state.fingerprint = fingerprint.map(Into::into);
            assert_eq!(daemon.given_name(&state), name);
        }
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
    fn a_failed_port_change_keeps_the_port() {
        let mut daemon = Daemon::default();
        for (port, error, in_use) in [
            (4300, "Address already in use (os error 48)", true),
            (80, "Permission denied (os error 13)", false),
        ] {
            daemon.change_port(port);
            daemon.handle_event(FrontendEvent::PortChanged(4242, Some(error.into())));
            assert_eq!(daemon.port, Some(4242));
            let port = Some(port);
            assert_eq!(daemon.port_error, Some(PortError { port, in_use }));
        }
        daemon.handle_event(FrontendEvent::PortChanged(5000, None));
        assert_eq!((daemon.port, daemon.port_error), (Some(5000), None));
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
