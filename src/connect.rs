use crate::client::{Arrangement, ClientManager, Placement};
use crate::clipboard::{ClipboardPeer, SharedClipboard};
use crate::config::local_commit;
use crate::crypto::generate_fingerprint;
use crate::dtls::{self, DtlsConn, DtlsError, DtlsReceiver};
use crate::layout::Place;
use crate::listen::decode_event;
use dimpl::DtlsCertificate;
use lan_mouse_ipc::{ClientHandle, DEFAULT_PORT, DisplayGeometry, PlacementReply, Position};
use lan_mouse_proto::{
    ClipboardPart, Layout, LayoutDevice, LayoutPlace, MAX_EVENT_SIZE, PlacementResult, ProtoEvent,
};
use local_channel::mpsc::{Receiver, Sender, channel};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    net::SocketAddr,
    rc::Rc,
    time::{Duration, Instant},
};
use thiserror::Error;
use tokio::{
    sync::Mutex,
    task::{JoinSet, spawn_local},
};

#[derive(Debug, Error)]
pub(crate) enum LanMouseConnectionError {
    #[error(transparent)]
    Dtls(#[from] DtlsError),
    #[error("not connected")]
    NotConnected,
    #[error("no IP address found for this device")]
    NoAddress,
    #[error("emulation is disabled on the target device")]
    TargetEmulationDisabled,
    #[error("it refused the connection, allow this computer in Lan Mouse there")]
    Refused,
    #[error("connection timed out")]
    Timeout,
    #[error("the device has another fingerprint than before: {0}")]
    UnexpectedFingerprint(String),
}

type Connection = (DtlsConn, DtlsReceiver);

const DEFAULT_CONNECTION_TIMEOUT: Duration = Duration::from_secs(5);

const MIN_RETRY_DELAY: Duration = Duration::from_millis(500);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(5);

/// Every mouse event at a screen edge asks for a connection. Without a delay an
/// attempt that fails immediately is repeated hundreds of times per second.
#[derive(Clone, Copy, Debug)]
struct Retry {
    delay: Duration,
    at: Instant,
}

impl Retry {
    fn after(previous: Option<Retry>, now: Instant) -> Self {
        let delay = previous.map_or(MIN_RETRY_DELAY, |r| (r.delay * 2).min(MAX_RETRY_DELAY));
        Self {
            delay,
            at: now + delay,
        }
    }
}

type Retries = Rc<RefCell<HashMap<ClientHandle, Retry>>>;

/// `expected`: fingerprint the device has to have
async fn connect(
    addr: SocketAddr,
    cert: DtlsCertificate,
    expected: Option<String>,
) -> Result<(Connection, SocketAddr), (SocketAddr, LanMouseConnectionError)> {
    log::info!("connecting to {addr} ...");
    let authorize = Rc::new(move |cert: &[u8]| {
        expected
            .as_ref()
            .is_none_or(|fp| generate_fingerprint(cert).eq_ignore_ascii_case(fp))
    });
    let conn = dtls::connect(addr, cert, authorize);
    match tokio::time::timeout(DEFAULT_CONNECTION_TIMEOUT, conn).await {
        Ok(Ok(conn)) => Ok((conn, addr)),
        // sent if our certificate is not authorized
        Ok(Err(DtlsError::Refused)) => Err((addr, LanMouseConnectionError::Refused)),
        Ok(Err(DtlsError::Unauthorized { certificate })) => {
            let fingerprint = generate_fingerprint(&certificate);
            Err((
                addr,
                LanMouseConnectionError::UnexpectedFingerprint(fingerprint),
            ))
        }
        Ok(Err(e)) => Err((addr, e.into())),
        Err(_) => Err((addr, LanMouseConnectionError::Timeout)),
    }
}

async fn connect_any(
    addrs: &[SocketAddr],
    cert: DtlsCertificate,
    expected: Option<String>,
) -> Result<(Connection, SocketAddr), LanMouseConnectionError> {
    let mut error = LanMouseConnectionError::NoAddress;
    let mut joinset = JoinSet::new();
    for &addr in addrs {
        joinset.spawn_local(connect(addr, cert.clone(), expected.clone()));
    }
    loop {
        match joinset.join_next().await {
            None => return Err(error),
            Some(r) => match r.expect("join error") {
                Ok(conn) => return Ok(conn),
                Err((a, e)) => {
                    log::warn!("failed to connect to {a}: `{e}`");
                    // more important than another address without an answer
                    if !matches!(error, LanMouseConnectionError::UnexpectedFingerprint(_)) {
                        error = e;
                    }
                }
            },
        };
    }
}

/// Several clients may share an address, e.g. to reach the same device from two
/// sides. Each has its own connection, as replies are attributed to the client
/// that owns the connection they arrive on.
type ConnectionKey = (ClientHandle, SocketAddr);
type Connections = HashMap<ConnectionKey, (DtlsConn, ClipboardPeer)>;

pub(crate) struct LanMouseConnection {
    cert: DtlsCertificate,
    client_manager: ClientManager,
    clipboard: SharedClipboard,
    conns: Rc<Mutex<Connections>>,
    connecting: Rc<Mutex<HashSet<ClientHandle>>>,
    retries: Retries,
    recv_rx: Receiver<(ClientHandle, ProtoEvent)>,
    recv_tx: Sender<(ClientHandle, ProtoEvent)>,
    ping_response: Rc<RefCell<HashSet<ConnectionKey>>>,
}

impl LanMouseConnection {
    pub(crate) fn new(
        cert: DtlsCertificate,
        client_manager: ClientManager,
        clipboard: SharedClipboard,
    ) -> Self {
        let (recv_tx, recv_rx) = channel();
        Self {
            cert,
            client_manager,
            clipboard,
            conns: Default::default(),
            connecting: Default::default(),
            retries: Default::default(),
            recv_rx,
            recv_tx,
            ping_response: Default::default(),
        }
    }

    pub(crate) async fn recv(&mut self) -> (ClientHandle, ProtoEvent) {
        self.recv_rx.recv().await.expect("channel closed")
    }

    pub(crate) async fn send(
        &self,
        event: ProtoEvent,
        handle: ClientHandle,
    ) -> Result<(), LanMouseConnectionError> {
        let (buf, len): ([u8; MAX_EVENT_SIZE], usize) = event.into();
        let buf = &buf[..len];
        if let Some(addr) = self.client_manager.active_addr(handle) {
            let conn = {
                let conns = self.conns.lock().await;
                conns.get(&(handle, addr)).cloned()
            };
            if let Some((conn, _)) = conn {
                if !self.client_manager.alive(handle) {
                    return Err(LanMouseConnectionError::TargetEmulationDisabled);
                }
                match conn.send(buf) {
                    Ok(_) => {}
                    Err(e) => {
                        log::warn!("client {handle} failed to send: {e}");
                        disconnect(&self.client_manager, handle, addr, &self.conns).await;
                    }
                }
                log::trace!("{event} >->->->->- {addr}");
                return Ok(());
            }
        }

        // give up for now if the last attempt just failed
        let retry = self.retries.borrow().get(&handle).copied();
        if retry.is_some_and(|r| Instant::now() < r.at) {
            return Err(LanMouseConnectionError::NotConnected);
        }

        self.start_connecting(handle).await;
        Err(LanMouseConnectionError::NotConnected)
    }

    /// Connects in the background if there is no connection, even if the last
    /// attempt just failed. Must not be called for each input event.
    pub(crate) async fn connect(&self, handle: ClientHandle) {
        if let Some(addr) = self.client_manager.active_addr(handle) {
            if self.conns.lock().await.contains_key(&(handle, addr)) {
                return;
            }
        }
        self.start_connecting(handle).await;
    }

    /// The client was entered. Sends the clipboard, if it is shared.
    pub(crate) async fn enter_clipboard(&self, handle: ClientHandle) {
        if let Some(clipboard) = self.clipboard_peer(handle).await {
            clipboard.enter();
        }
    }

    /// The client was left. Asks for its clipboard, if it is shared.
    pub(crate) async fn leave_clipboard(&self, handle: ClientHandle) {
        if let Some(clipboard) = self.clipboard_peer(handle).await {
            clipboard.leave();
        }
    }

    async fn clipboard_peer(&self, handle: ClientHandle) -> Option<ClipboardPeer> {
        // v0.11.0 disconnects when it receives unknown messages
        if !self.client_manager.shares_clipboard(handle)
            || !self.client_manager.has_peer_commit(handle)
        {
            return None;
        }
        let addr = self.client_manager.active_addr(handle)?;
        let conns = self.conns.lock().await;
        conns
            .get(&(handle, addr))
            .map(|(_, clipboard)| clipboard.clone())
    }

    async fn start_connecting(&self, handle: ClientHandle) {
        // check if we are already trying to connect
        let mut connecting = self.connecting.lock().await;
        if !connecting.contains(&handle) {
            connecting.insert(handle);
            // connect in the background
            spawn_local(connect_to_handle(
                self.client_manager.clone(),
                self.cert.clone(),
                self.clipboard.clone(),
                handle,
                self.conns.clone(),
                self.connecting.clone(),
                self.retries.clone(),
                self.recv_tx.clone(),
                self.ping_response.clone(),
            ));
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn connect_to_handle(
    client_manager: ClientManager,
    cert: DtlsCertificate,
    clipboard: SharedClipboard,
    handle: ClientHandle,
    conns: Rc<Mutex<Connections>>,
    connecting: Rc<Mutex<HashSet<ClientHandle>>>,
    retries: Retries,
    tx: Sender<(ClientHandle, ProtoEvent)>,
    ping_response: Rc<RefCell<HashSet<ConnectionKey>>>,
) -> Result<(), LanMouseConnectionError> {
    log::info!("client {handle} connecting ...");
    // sending did not work, figure out active conn.
    if let Some(addrs) = client_manager.get_ips(handle) {
        let port = client_manager.get_port(handle).unwrap_or(DEFAULT_PORT);
        let addrs = addrs
            .into_iter()
            .map(|a| SocketAddr::new(a, port))
            .collect::<Vec<_>>();
        log::info!("client ({handle}) connecting ... (ips: {addrs:?})");
        let expected = client_manager.fingerprint(handle);
        let res = connect_any(&addrs, cert, expected).await;
        let ((conn, receiver), addr) = match res {
            Ok(c) => c,
            Err(e) => {
                let previous = retries.borrow().get(&handle).copied();
                let retry = Retry::after(previous, Instant::now());
                log::info!("client ({handle}) next attempt in {:?}", retry.delay);
                retries.borrow_mut().insert(handle, retry);
                client_manager.set_connect_error(handle, Some(e.to_string()));
                if let LanMouseConnectionError::UnexpectedFingerprint(fingerprint) = &e {
                    client_manager.set_new_fingerprint(handle, fingerprint.clone());
                }
                connecting.lock().await.remove(&handle);
                return Err(e);
            }
        };
        log::info!("client ({handle}) connected @ {addr}");
        retries.borrow_mut().remove(&handle);
        client_manager.set_connect_error(handle, None);
        client_manager.set_active_addr(handle, Some(addr));
        let fingerprint = generate_fingerprint(conn.peer_certificate());
        client_manager.set_fingerprint(handle, fingerprint);
        let clipboard = ClipboardPeer::new(conn.clone(), addr, clipboard);
        let connection = (conn.clone(), clipboard.clone());
        conns.lock().await.insert((handle, addr), connection);
        connecting.lock().await.remove(&handle);

        // Do not initiate Hello from the connect side: v0.11.0 listeners break
        // their read loop on unknown EventType::Hello, tearing down the
        // connection (#559). Instead, modern listeners send Hello on Accept and
        // `receive_loop` replies with our commit hash once it receives one.

        // poll connection for active
        spawn_local(ping_pong(
            client_manager.clone(),
            (handle, addr),
            conn.clone(),
            ping_response.clone(),
        ));

        // receiver
        spawn_local(receive_loop(
            client_manager,
            handle,
            addr,
            conn,
            receiver,
            clipboard,
            conns,
            tx,
            ping_response.clone(),
        ));
        return Ok(());
    }
    connecting.lock().await.remove(&handle);
    Err(LanMouseConnectionError::NotConnected)
}

/// A client may not answer because it runs an older version.
const MAX_PLACEMENT_ATTEMPTS: u32 = 5;
/// The first attempt can be too early to know the version of the client.
const MAX_ARRANGEMENT_ATTEMPTS: u32 = 4;

/// Counts how often the same change was sent.
#[derive(Default)]
struct Attempts {
    time: u64,
    count: u32,
}

impl Attempts {
    /// whether to send the change with the given time (again)
    fn next(&mut self, time: u64, max: u32) -> bool {
        if self.time != time {
            *self = Self { time, count: 0 };
        }
        let is_left = self.count < max;
        self.count += u32::from(is_left);
        is_left
    }
}

/// Repeats changes of the arrangement until they are answered.
#[derive(Default)]
struct ChangeSender {
    arrangement: Attempts,
    placement: Attempts,
}

impl ChangeSender {
    /// Returns the messages to send now.
    ///
    /// Older versions only know [`ProtoEvent::Placement`]. It is sent if there is
    /// no answer to the entire arrangement, as that includes it.
    fn next(
        &mut self,
        client_manager: &ClientManager,
        handle: ClientHandle,
        addr: SocketAddr,
    ) -> Vec<ProtoEvent> {
        if let Some(time) = client_manager.unsent_arrangement_time(handle) {
            if self.arrangement.next(time, MAX_ARRANGEMENT_ATTEMPTS) {
                // v0.11.0 disconnects when it receives unknown messages
                let is_supported = client_manager.has_peer_commit(handle);
                return is_supported
                    .then(|| client_manager.unsent_arrangement(handle, addr))
                    .flatten()
                    .map(|arrangement| to_layout(arrangement).events().collect())
                    .unwrap_or_default();
            }
        }
        client_manager
            .unsent_placement(handle, addr)
            .filter(|p| self.placement.next(p.time, MAX_PLACEMENT_ATTEMPTS))
            .map(|Placement { pos, range, time }| ProtoEvent::Placement {
                // where this device is, from the view of the client
                pos: to_proto_pos(pos.opposite()),
                range: range.mirrored(),
                time,
            })
            .into_iter()
            .collect()
    }
}

fn to_layout(arrangement: Arrangement) -> Layout {
    let to_place = |Place { pos, range, bounds }| LayoutPlace {
        pos: to_proto_pos(pos),
        range,
        bounds,
    };
    let others = arrangement.others.into_iter();
    Layout {
        time: arrangement.time,
        sender: to_place(arrangement.sender),
        others: others
            .map(|(id, place)| LayoutDevice {
                id,
                place: to_place(place),
            })
            .collect(),
    }
}

fn to_proto_pos(pos: Position) -> lan_mouse_proto::Position {
    match pos {
        Position::Left => lan_mouse_proto::Position::Left,
        Position::Right => lan_mouse_proto::Position::Right,
        Position::Top => lan_mouse_proto::Position::Top,
        Position::Bottom => lan_mouse_proto::Position::Bottom,
    }
}

async fn ping_pong(
    client_manager: ClientManager,
    key: ConnectionKey,
    conn: DtlsConn,
    ping_response: Rc<RefCell<HashSet<ConnectionKey>>>,
) {
    let (handle, addr) = key;
    let mut changes = ChangeSender::default();
    loop {
        let (buf, len) = ProtoEvent::Ping.into();

        // send 4 pings, at least one must be answered
        for _ in 0..4 {
            if !client_manager.contains(handle) {
                log::info!("client {handle} was removed, closing connection to {addr}");
                conn.close().await;
                return;
            }
            if let Err(e) = conn.send(&buf[..len]) {
                log::warn!("{addr}: send error `{e}`, closing connection");
                conn.close().await;
                break;
            }
            log::trace!("PING >->->->->- {addr}");

            for event in changes.next(&client_manager, handle, addr) {
                log::debug!("{event} >->->->->- {addr}");
                let (buf, len): ([u8; MAX_EVENT_SIZE], usize) = event.into();
                // a broken connection is handled by the next ping
                let _ = conn.send(&buf[..len]);
            }

            tokio::time::sleep(Duration::from_millis(500)).await;
        }

        if !ping_response.borrow_mut().remove(&key) {
            log::warn!("{addr} did not respond, closing connection");
            conn.close().await;
            return;
        }
    }
}

/// Collects the displays of a peer, which are sent one by one.
#[derive(Default)]
struct PeerDisplays(Vec<Option<DisplayGeometry>>);

impl PeerDisplays {
    /// returns all displays once they are complete
    fn insert(
        &mut self,
        index: u8,
        count: u8,
        display: DisplayGeometry,
    ) -> Option<Vec<DisplayGeometry>> {
        if self.0.len() != count as usize {
            self.0 = vec![None; count as usize];
        }
        *self.0.get_mut(index as usize)? = Some(display);
        self.0.iter().copied().collect()
    }
}

#[allow(clippy::too_many_arguments)]
async fn receive_loop(
    client_manager: ClientManager,
    handle: ClientHandle,
    addr: SocketAddr,
    conn: DtlsConn,
    mut receiver: DtlsReceiver,
    clipboard: ClipboardPeer,
    conns: Rc<Mutex<Connections>>,
    tx: Sender<(ClientHandle, ProtoEvent)>,
    ping_response: Rc<RefCell<HashSet<ConnectionKey>>>,
) {
    let mut sent_hello = false;
    let mut displays = PeerDisplays::default();
    while let Some(message) = receiver.recv().await {
        if let Some(part) = ClipboardPart::decode(&message) {
            match part {
                Ok(part) if client_manager.shares_clipboard(handle) => clipboard.handle_part(part),
                Ok(_) => log::debug!("ignoring clipboard of {addr}: it is not shared"),
                Err(e) => log::debug!("ignoring clipboard of {addr}: {e}"),
            }
            continue;
        }
        match decode_event(&message) {
            Ok(event) => {
                log::trace!("{addr} <==<==<== {event}");
                match event {
                    ProtoEvent::Pong(b) => {
                        client_manager.set_active_addr(handle, Some(addr));
                        client_manager.set_alive(handle, b);
                        ping_response.borrow_mut().insert((handle, addr));
                    }
                    ProtoEvent::Hello { commit } => {
                        client_manager.set_peer_commit(handle, Some(commit));
                        if !sent_hello {
                            sent_hello = true;
                            let (buf, len): ([u8; MAX_EVENT_SIZE], usize) = ProtoEvent::Hello {
                                commit: local_commit(),
                            }
                            .into();
                            if let Err(e) = conn.send(&buf[..len]) {
                                log::debug!("hello reply to {addr} failed: {e}");
                            }
                        }
                    }
                    ProtoEvent::Display {
                        index,
                        count,
                        display,
                    } => {
                        if let Some(displays) = displays.insert(index, count, display) {
                            client_manager.set_displays(handle, displays);
                        }
                    }
                    ProtoEvent::PlacementAck { time, result } => {
                        let reply = to_reply(result);
                        log::info!("client {handle} was told about its place: {reply:?}");
                        client_manager.set_placement_reply(handle, time, reply);
                    }
                    ProtoEvent::LayoutAck { time, result } => {
                        let reply = to_reply(result);
                        log::info!(
                            "client {handle} was told how the devices are arranged: {reply:?}"
                        );
                        client_manager.set_arrangement_reply(handle, time, reply);
                    }
                    ProtoEvent::ClipboardAck { .. } | ProtoEvent::ClipboardRequestAck { .. } => {
                        clipboard.handle_event(event)
                    }
                    // only the controlling device decides about the clipboard
                    ProtoEvent::ClipboardRequest { .. } => {
                        log::debug!("ignoring clipboard request of {addr}")
                    }
                    event => tx.send((handle, event)).expect("channel closed"),
                }
            }
            // Skip undecodable datagrams without dropping the
            // connection. Each DTLS recv is one framed message, so
            // skipping is safe and keeps us forward-compatible with
            // peers that send event types we don't yet know about.
            Err(e) => log::debug!("ignoring undecodable event from {addr}: {e}"),
        }
    }
    disconnect(&client_manager, handle, addr, &conns).await;
}

fn to_reply(result: PlacementResult) -> PlacementReply {
    match result {
        PlacementResult::Applied => PlacementReply::Applied,
        PlacementResult::Kept => PlacementReply::Kept,
        PlacementResult::Unknown => PlacementReply::Unknown,
    }
}

async fn disconnect(
    client_manager: &ClientManager,
    handle: ClientHandle,
    addr: SocketAddr,
    conns: &Mutex<Connections>,
) {
    log::warn!("client ({handle}) @ {addr} connection closed");
    conns.lock().await.remove(&(handle, addr));
    client_manager.set_active_addr(handle, None);
    client_manager.set_peer_commit(handle, None);
    let active: Vec<ConnectionKey> = conns.lock().await.keys().copied().collect();
    log::info!("active connections: {active:?}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        crypto::certificate_fingerprint,
        dtls::DtlsListener,
        listen::{LanMouseListener, ListenEvent},
    };
    use dimpl::certificate::generate_self_signed_certificate;
    use futures::StreamExt;
    use lan_mouse_ipc::EdgeRange;
    use std::{
        future::Future,
        net::{IpAddr, Ipv4Addr},
        sync::{Arc, RwLock},
    };
    use tokio::{task::LocalSet, time::timeout};

    #[tokio::test]
    async fn only_the_expected_device_is_connected_to() {
        let test = async {
            let certificate = || generate_self_signed_certificate().unwrap();
            let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let addr = socket.local_addr().unwrap();
            drop(socket);
            let cert = certificate();
            let fingerprint = certificate_fingerprint(&cert);
            let _listener = DtlsListener::bind(addr, cert, Rc::new(|_| true))
                .await
                .unwrap();

            // the first connection, the known device, and another way to write it
            let upper = fingerprint.to_uppercase();
            for expected in [None, Some(fingerprint.clone()), Some(upper)] {
                let result = connect_any(&[addr], certificate(), expected).await;
                assert!(result.is_ok());
            }

            // an error of another address does not hide it
            let unused = SocketAddr::from(([127, 0, 0, 1], 9));
            let other = Some(certificate_fingerprint(&certificate()));
            match connect_any(&[addr, unused], certificate(), other).await {
                Err(LanMouseConnectionError::UnexpectedFingerprint(fp)) => {
                    assert_eq!(fp, fingerprint)
                }
                Err(e) => panic!("{e}"),
                Ok(_) => panic!("connected to an unknown device"),
            }
        };
        tokio::task::LocalSet::new().run_until(test).await;
    }

    fn display(x: i32) -> DisplayGeometry {
        DisplayGeometry {
            x,
            y: 0,
            width: 100,
            height: 100,
        }
    }

    fn moved_client(displays: &[DisplayGeometry]) -> (ClientManager, ClientHandle, SocketAddr) {
        let clients = ClientManager::default();
        clients.set_local_displays(displays.to_vec());
        let handle = clients.add_client();
        clients.set_fix_ips(handle, vec![[10, 0, 0, 1].into()]);
        clients.activate_client(handle);
        let half = EdgeRange::new(0., 0.5).unwrap();
        clients.set_placement(handle, Position::Bottom, half);
        clients.share_arrangement();
        (clients, handle, ([10, 0, 0, 1], 4242).into())
    }

    fn assert_placement(events: &[ProtoEvent]) {
        let [ProtoEvent::Placement { pos, range, .. }] = events else {
            panic!("not a placement: {events:?}");
        };
        assert_eq!(*pos, lan_mouse_proto::Position::Top);
        assert_eq!(*range, EdgeRange::new(0., 2.).unwrap());
    }

    #[test]
    fn placements_are_mirrored_and_repeated_a_few_times() {
        // without the own displays, the entire arrangement is not known
        let (clients, handle, addr) = moved_client(&[]);
        let mut sender = ChangeSender::default();
        for pos in [Position::Left, Position::Bottom] {
            // a new change is sent as often
            clients.set_placement(handle, pos, EdgeRange::new(0., 0.5).unwrap());
            for _ in 0..MAX_PLACEMENT_ATTEMPTS {
                let events = sender.next(&clients, handle, addr);
                assert!(matches!(events[..], [ProtoEvent::Placement { .. }]));
                if pos == Position::Bottom {
                    assert_placement(&events);
                }
            }
            assert!(sender.next(&clients, handle, addr).is_empty());
        }
    }

    #[test]
    fn older_versions_get_the_placement_after_the_arrangement() {
        let (clients, handle, addr) = moved_client(&[display(0)]);
        let mut sender = ChangeSender::default();
        // the version is not known yet
        assert!(sender.next(&clients, handle, addr).is_empty());
        clients.set_peer_commit(handle, Some(*b"01234567"));
        for _ in 1..MAX_ARRANGEMENT_ATTEMPTS {
            let events = sender.next(&clients, handle, addr);
            assert!(events.len() > 1);
            let is_layout = |e: &ProtoEvent| matches!(e, ProtoEvent::Layout { .. });
            assert!(events.iter().all(is_layout));
        }
        for _ in 0..MAX_PLACEMENT_ATTEMPTS {
            assert_placement(&sender.next(&clients, handle, addr));
        }
        assert!(sender.next(&clients, handle, addr).is_empty());
    }

    #[test]
    fn nothing_is_sent_after_the_arrangement_was_answered() {
        let (clients, handle, addr) = moved_client(&[display(0)]);
        clients.set_peer_commit(handle, Some(*b"01234567"));
        let mut sender = ChangeSender::default();
        assert!(!sender.next(&clients, handle, addr).is_empty());
        let time = clients.unsent_arrangement_time(handle).unwrap();
        clients.set_arrangement_reply(handle, time, PlacementReply::Applied);
        assert!(sender.next(&clients, handle, addr).is_empty());
    }

    #[test]
    fn displays_are_reported_once_complete() {
        let mut displays = PeerDisplays::default();
        // out of order and duplicated
        assert_eq!(displays.insert(1, 2, display(100)), None);
        assert_eq!(displays.insert(1, 2, display(100)), None);
        let both = Some(vec![display(0), display(100)]);
        assert_eq!(displays.insert(0, 2, display(0)), both);
        // sent again, one was moved
        let moved = Some(vec![display(0), display(-100)]);
        assert_eq!(displays.insert(1, 2, display(-100)), moved);
    }

    #[test]
    fn a_changed_display_count_starts_over() {
        let mut displays = PeerDisplays::default();
        assert_eq!(displays.insert(0, 1, display(0)), Some(vec![display(0)]));
        assert_eq!(displays.insert(1, 2, display(100)), None);
        assert_eq!(displays.insert(0, 1, display(5)), Some(vec![display(5)]));
    }

    #[test]
    fn retry_delay_grows_up_to_the_maximum() {
        let now = Instant::now();
        let mut retry = None;
        let delays: Vec<_> = (0..6)
            .map(|_| {
                let next = Retry::after(retry, now);
                assert_eq!(next.at, now + next.delay);
                retry = Some(next);
                next.delay.as_millis()
            })
            .collect();
        assert_eq!(delays, [500, 1000, 2000, 4000, 5000, 5000]);
    }

    const LOCALHOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

    /// Answers like a device with active emulation.
    async fn run_device(mut listener: LanMouseListener) {
        while let Some(event) = listener.next().await {
            if let ListenEvent::Msg { event, addr } = event {
                match event {
                    ProtoEvent::Ping => listener.reply(addr, ProtoEvent::Pong(true)).await,
                    ProtoEvent::Enter(_) => listener.reply(addr, ProtoEvent::Ack(0)).await,
                    _ => {}
                }
            }
        }
    }

    /// Starts a device that accepts `cert` and returns the port it listens on.
    async fn start_device(cert: &DtlsCertificate) -> u16 {
        let authorized = HashMap::from([(certificate_fingerprint(cert), "test".to_owned())]);
        let port = std::net::UdpSocket::bind((LOCALHOST, 0))
            .and_then(|s| s.local_addr())
            .unwrap()
            .port();
        let own_cert = generate_self_signed_certificate().unwrap();
        let listener = LanMouseListener::new(
            port,
            own_cert,
            Arc::new(RwLock::new(authorized)),
            SharedClipboard::default(),
        )
        .await
        .unwrap();
        spawn_local(run_device(listener));
        port
    }

    fn add_client(clients: &ClientManager, port: u16) -> ClientHandle {
        let handle = clients.add_client();
        clients.set_fix_ips(handle, vec![LOCALHOST]);
        clients.set_port(handle, port);
        handle
    }

    async fn run(test: impl Future<Output = ()>) {
        LocalSet::new()
            .run_until(timeout(Duration::from_secs(20), test))
            .await
            .expect("timed out");
    }

    async fn enter(connection: &LanMouseConnection, handle: ClientHandle) {
        let event = ProtoEvent::Enter(lan_mouse_proto::Position::Left);
        while connection.send(event, handle).await.is_err() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn acknowledged_client(connection: &mut LanMouseConnection) -> ClientHandle {
        loop {
            if let (handle, ProtoEvent::Ack(_)) = connection.recv().await {
                return handle;
            }
        }
    }

    #[tokio::test]
    async fn clients_with_the_same_address_get_their_own_replies() {
        run(async {
            let cert = generate_self_signed_certificate().unwrap();
            let port = start_device(&cert).await;
            let clients = ClientManager::default();
            let left = add_client(&clients, port);
            let right = add_client(&clients, port);
            let mut connection = LanMouseConnection::new(cert, clients, SharedClipboard::default());

            // `left` again once `right` is connected as well
            for handle in [left, right, left] {
                enter(&connection, handle).await;
                assert_eq!(acknowledged_client(&mut connection).await, handle);
            }
        })
        .await;
    }

    #[tokio::test]
    async fn new_client_does_not_use_the_connection_of_a_removed_one() {
        run(async {
            let cert = generate_self_signed_certificate().unwrap();
            let old_port = start_device(&cert).await;
            let new_port = start_device(&cert).await;
            let clients = ClientManager::default();
            let removed = add_client(&clients, old_port);
            let connection =
                LanMouseConnection::new(cert, clients.clone(), SharedClipboard::default());
            enter(&connection, removed).await;

            clients.remove_client(removed);
            let new = add_client(&clients, new_port);
            // the removed client's connection is still being pinged
            tokio::time::sleep(Duration::from_millis(1200)).await;
            enter(&connection, new).await;

            let addr = clients.active_addr(new).unwrap();
            assert_eq!(addr.port(), new_port);
            // the connection of the removed client is closed
            let conns = connection.conns.lock().await;
            assert_eq!(conns.keys().collect::<Vec<_>>(), [&(new, addr)]);
        })
        .await;
    }
}
