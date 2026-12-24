use crate::client::Arrangement;
use crate::config::local_commit;
use crate::layout::Place;
use crate::listen::{LanMouseListener, ListenEvent, ListenerCreationError};
use futures::StreamExt;
use input_emulation::{EmulationHandle, InputEmulation, InputEmulationError, WindowIdentifier};
use input_event::{
    Event,
    geometry::{self, Display, EdgePoint, EdgeRange},
};
use lan_mouse_proto::{
    Layout, LayoutParts, LayoutPlace, MAX_DISPLAYS, PlacementResult, Position, ProtoEvent,
};
use local_channel::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::{
    cell::Cell,
    collections::HashMap,
    net::SocketAddr,
    rc::Rc,
    time::{Duration, Instant},
};
use tokio::{
    select,
    task::{JoinHandle, spawn_local},
};
use tokio_util::sync::CancellationToken;

/// emulation handling events received from a listener
pub(crate) struct Emulation {
    task: JoinHandle<()>,
    request_tx: Sender<EmulationRequest>,
    event_rx: Receiver<EmulationEvent>,
}

pub(crate) enum EmulationEvent {
    Connected {
        addr: SocketAddr,
        fingerprint: String,
    },
    ConnectionAttempt {
        fingerprint: String,
    },
    /// new connection
    Entered {
        /// address of the connection
        addr: SocketAddr,
        /// position of the connection
        pos: lan_mouse_ipc::Position,
        /// certificate fingerprint of the connection
        fingerprint: String,
    },
    /// the device stopped controlling this one
    Left {
        addr: SocketAddr,
    },
    /// connection closed
    Disconnected {
        addr: SocketAddr,
    },
    /// the port of the listener has changed
    PortChanged(Result<u16, ListenerCreationError>),
    /// emulation was disabled
    EmulationDisabled,
    /// emulation was enabled
    EmulationEnabled,
    /// capture should be released, with the cursor placed at the given point
    ReleaseNotify(Option<EdgePoint>),
    /// peer sent us a Hello with its build commit hash. Used to
    /// populate `client_manager.peer_commit` from the listen side
    /// too — without this, peer-version visibility silently fails
    /// whenever the outgoing connection in the *other* direction is
    /// broken (one-way setups, asymmetric NAT, peer's TCP listener
    /// down). The connect-side path stays as the primary source;
    /// this is the defensive fallback.
    PeerHello {
        addr: SocketAddr,
        commit: [u8; 8],
    },
    /// This device was moved in the arrangement of a peer that is allowed to
    /// control it. Must be answered with [`Emulation::reply_placement`].
    Placement {
        addr: SocketAddr,
        pos: lan_mouse_ipc::Position,
        range: EdgeRange,
        time: u64,
    },
    /// The devices were arranged on a peer that is allowed to control this one.
    /// Must be answered with [`Emulation::reply_arrangement`].
    Arrangement {
        addr: SocketAddr,
        arrangement: Arrangement,
    },
}

enum EmulationRequest {
    Reenable,
    /// the capture zone of this connection was entered at the given fraction
    Release(SocketAddr, Option<f64>),
    Reply(SocketAddr, ProtoEvent),
    ChangePort(u16),
    DisconnectUnauthorized,
    Terminate,
}

impl Emulation {
    pub(crate) fn new(
        backend: Option<input_emulation::Backend>,
        listener: LanMouseListener,
        window_id: Arc<Mutex<Option<WindowIdentifier>>>,
        notify_startup: Option<CancellationToken>,
    ) -> Self {
        let (displays_tx, displays_rx) = channel();
        let emulation_proxy = EmulationProxy::new(backend, window_id, notify_startup, displays_tx);
        let (request_tx, request_rx) = channel();
        let (event_tx, event_rx) = channel();
        let emulation_task = ListenTask {
            listener,
            emulation_proxy,
            displays_rx,
            request_rx,
            event_tx,
        };
        let task = spawn_local(emulation_task.run());
        Self {
            task,
            request_tx,
            event_rx,
        }
    }

    pub(crate) fn send_leave_event(&self, addr: SocketAddr, fraction: Option<f64>) {
        self.request_tx
            .send(EmulationRequest::Release(addr, fraction))
            .expect("channel closed");
    }

    pub(crate) fn reply_placement(&self, addr: SocketAddr, time: u64, result: PlacementResult) {
        self.reply(addr, ProtoEvent::PlacementAck { time, result });
    }

    pub(crate) fn reply_arrangement(&self, addr: SocketAddr, time: u64, result: PlacementResult) {
        self.reply(addr, ProtoEvent::LayoutAck { time, result });
    }

    fn reply(&self, addr: SocketAddr, event: ProtoEvent) {
        self.request_tx
            .send(EmulationRequest::Reply(addr, event))
            .expect("channel closed");
    }

    pub(crate) fn reenable(&self) {
        self.request_tx
            .send(EmulationRequest::Reenable)
            .expect("channel closed");
    }

    /// must be called after removing an authorized key
    pub(crate) fn disconnect_unauthorized(&self) {
        self.request_tx
            .send(EmulationRequest::DisconnectUnauthorized)
            .expect("channel closed");
    }

    pub(crate) fn request_port_change(&self, port: u16) {
        self.request_tx
            .send(EmulationRequest::ChangePort(port))
            .expect("channel closed")
    }

    pub(crate) async fn event(&mut self) -> EmulationEvent {
        self.event_rx.recv().await.expect("channel closed")
    }

    /// wait for termination
    pub(crate) async fn terminate(&mut self) {
        log::debug!("terminating emulation");
        self.request_tx
            .send(EmulationRequest::Terminate)
            .expect("channel closed");
        if let Err(e) = (&mut self.task).await {
            log::warn!("{e}");
        }
    }
}

struct ListenTask {
    listener: LanMouseListener,
    emulation_proxy: EmulationProxy,
    /// replies to [`EmulationProxy::request_displays`]
    displays_rx: Receiver<(SocketAddr, Vec<Display>)>,
    request_rx: Receiver<EmulationRequest>,
    event_tx: Sender<EmulationEvent>,
}

impl ListenTask {
    async fn run(mut self) {
        let mut interval = tokio::time::interval(Duration::from_secs(5));
        let mut last_response = HashMap::new();
        let mut rejected_connections = HashMap::new();
        let mut layouts: HashMap<SocketAddr, LayoutParts> = HashMap::new();
        loop {
            select! {
                e = self.listener.next() => {match e {
                    Some(ListenEvent::Msg { event, addr }) => {
                        log::trace!("{event} <-<-<-<-<- {addr}");
                        last_response.insert(addr, Instant::now());
                        match event {
                            ProtoEvent::Enter(pos) => {
                                if let Some(fingerprint) = self.listener.get_certificate_fingerprint(addr).await {
                                    log::info!("releasing capture: {addr} entered this device");
                                    self.event_tx.send(EmulationEvent::ReleaseNotify(None)).expect("channel closed");
                                    self.listener.reply(addr, ProtoEvent::Ack(0)).await;
                                    self.event_tx.send(EmulationEvent::Entered{addr, pos: to_ipc_pos(pos), fingerprint}).expect("channel closed");
                                    // repeated here in case a packet was lost or the displays changed
                                    self.emulation_proxy.request_displays(addr);
                                }
                            }
                            // followed by `Enter`
                            ProtoEvent::EnterAt { pos, fraction } => {
                                let point = EdgePoint { pos: to_edge_pos(pos), fraction };
                                // If this device is still capturing, the cursor is placed
                                // by releasing it. That could happen after placing it here,
                                // so both have to use the same point.
                                self.event_tx.send(EmulationEvent::ReleaseNotify(Some(point))).expect("channel closed");
                                self.emulation_proxy.enter(point);
                            }
                            ProtoEvent::Leave(_) => {
                                self.emulation_proxy.remove(addr);
                                self.event_tx.send(EmulationEvent::Left { addr }).expect("channel closed");
                                self.listener.reply(addr, ProtoEvent::Ack(0)).await;
                            }
                            ProtoEvent::Input(event) => self.emulation_proxy.consume(event, addr),
                            ProtoEvent::Ping => self.listener.reply(addr, ProtoEvent::Pong(self.emulation_proxy.emulation_active.get())).await,
                            // Peer's version handshake reply (or proactive Hello
                            // from an older main build). We already sent our own
                            // Hello on Accept, so record the peer's commit without
                            // echoing again.
                            ProtoEvent::Hello { commit } => {
                                self.emulation_proxy.request_displays(addr);
                                self.event_tx.send(EmulationEvent::PeerHello { addr, commit }).expect("channel closed");
                            }
                            ProtoEvent::Placement { pos, range, time } => {
                                self.event_tx.send(EmulationEvent::Placement { addr, pos: to_ipc_pos(pos), range, time }).expect("channel closed");
                            }
                            ProtoEvent::Layout { .. } => match layouts.entry(addr).or_default().insert(event) {
                                Some(Ok(layout)) => {
                                    let arrangement = to_arrangement(layout);
                                    self.event_tx.send(EmulationEvent::Arrangement { addr, arrangement }).expect("channel closed");
                                }
                                Some(Err(e)) => log::warn!("ignoring arrangement of {addr}: {e}"),
                                None => {}
                            }
                            _ => {}
                        }
                    }
                    Some(ListenEvent::Accept { addr, fingerprint }) => {
                        // Initiate the version handshake from the listen side: v0.11.0
                        // connect-side receive_loop silently skips unknown EventType::Hello,
                        // whereas v0.11.0 listeners would drop the connection (#559).
                        self.listener.reply(addr, ProtoEvent::Hello { commit: local_commit() }).await;
                        self.event_tx.send(EmulationEvent::Connected { addr, fingerprint }).expect("channel closed");
                    }
                    Some(ListenEvent::Rejected { fingerprint }) => {
                        if rejected_connections.insert(fingerprint.clone(), Instant::now())
                            .is_none_or(|i| i.elapsed() >= Duration::from_secs(2)) {
                                self.event_tx.send(EmulationEvent::ConnectionAttempt { fingerprint }).expect("channel closed");
                            }
                    }
                    Some(ListenEvent::Disconnected { addr }) => {
                        layouts.remove(&addr);
                        // don't wait for the timeout below to release pressed keys
                        if last_response.remove(&addr).is_some() {
                            self.emulation_proxy.remove(addr);
                            self.event_tx.send(EmulationEvent::Disconnected { addr }).expect("channel closed");
                        }
                    }
                    None => break
                }}
                event = self.emulation_proxy.event() => {
                    self.event_tx.send(event).expect("channel closed");
                }
                displays = self.displays_rx.recv() => {
                    let (addr, displays) = displays.expect("channel closed");
                    self.send_displays(addr, &displays).await;
                }
                request = self.request_rx.recv() => match request.expect("channel closed") {
                    // reenable emulation
                    EmulationRequest::Reenable => self.emulation_proxy.reenable(),
                    // notify the other end that we hit a barrier (should release capture)
                    EmulationRequest::Release(addr, fraction) => {
                        if let Some(fraction) = fraction {
                            self.listener.reply(addr, ProtoEvent::LeaveAt { fraction }).await;
                        }
                        self.listener.reply(addr, ProtoEvent::Leave(0)).await;
                    }
                    EmulationRequest::Reply(addr, event) => self.listener.reply(addr, event).await,
                    EmulationRequest::ChangePort(port) => {
                        self.listener.request_port_change(port);
                        let result = self.listener.port_changed().await;
                        self.event_tx.send(EmulationEvent::PortChanged(result)).expect("channel closed");
                    }
                    EmulationRequest::DisconnectUnauthorized => self.listener.disconnect_unauthorized().await,
                    EmulationRequest::Terminate => break,
                },
                _ = interval.tick() => {
                    last_response.retain(|&addr,instant| {
                        if instant.elapsed() > Duration::from_secs(1) {
                            log::warn!("releasing keys: {addr} not responding!");
                            self.emulation_proxy.remove(addr);
                            self.event_tx.send(EmulationEvent::Disconnected { addr }).expect("channel closed");
                            false
                        } else {
                            true
                        }
                    });
                }
            }
        }
        self.listener.terminate().await;
        self.emulation_proxy.terminate().await;
    }

    async fn send_displays(&self, addr: SocketAddr, displays: &[Display]) {
        let displays = &displays[..displays.len().min(MAX_DISPLAYS as usize)];
        for (index, &display) in displays.iter().enumerate() {
            let event = ProtoEvent::Display {
                index: index as u8,
                count: displays.len() as u8,
                display,
            };
            self.listener.reply(addr, event).await;
        }
    }
}

/// proxy handling the actual input emulation,
/// discarding events when it is disabled
pub(crate) struct EmulationProxy {
    emulation_active: Rc<Cell<bool>>,
    exit_requested: Rc<Cell<bool>>,
    request_tx: Sender<ProxyRequest>,
    event_rx: Receiver<EmulationEvent>,
    task: JoinHandle<()>,
}

enum ProxyRequest {
    Input(Event, SocketAddr),
    /// place the cursor
    Enter(EdgePoint),
    /// report the displays for the given connection
    Displays(SocketAddr),
    Remove(SocketAddr),
    Terminate,
    Reenable,
}

impl EmulationProxy {
    fn new(
        backend: Option<input_emulation::Backend>,
        window_id: Arc<Mutex<Option<WindowIdentifier>>>,
        notify_startup: Option<CancellationToken>,
        displays_tx: Sender<(SocketAddr, Vec<Display>)>,
    ) -> Self {
        let (request_tx, request_rx) = channel();
        let (event_tx, event_rx) = channel();
        let emulation_active = Rc::new(Cell::new(false));
        let exit_requested = Rc::new(Cell::new(false));
        let emulation_task = EmulationTask {
            backend,
            exit_requested: exit_requested.clone(),
            request_rx,
            event_tx,
            displays_tx,
            handles: Default::default(),
            next_id: 0,
            window_id,
            notify_startup,
        };
        let task = spawn_local(emulation_task.run());
        Self {
            emulation_active,
            exit_requested,
            request_tx,
            task,
            event_rx,
        }
    }

    async fn event(&mut self) -> EmulationEvent {
        let event = self.event_rx.recv().await.expect("channel closed");
        if let EmulationEvent::EmulationEnabled = event {
            self.emulation_active.replace(true);
        }
        if let EmulationEvent::EmulationDisabled = event {
            self.emulation_active.replace(false);
        }
        event
    }

    fn consume(&self, event: Event, addr: SocketAddr) {
        // ignore events if emulation is currently disabled
        if self.emulation_active.get() {
            self.request_tx
                .send(ProxyRequest::Input(event, addr))
                .expect("channel closed");
        }
    }

    fn enter(&self, point: EdgePoint) {
        if self.emulation_active.get() {
            self.request_tx
                .send(ProxyRequest::Enter(point))
                .expect("channel closed");
        }
    }

    fn request_displays(&self, addr: SocketAddr) {
        if self.emulation_active.get() {
            self.request_tx
                .send(ProxyRequest::Displays(addr))
                .expect("channel closed");
        }
    }

    fn remove(&self, addr: SocketAddr) {
        self.request_tx
            .send(ProxyRequest::Remove(addr))
            .expect("channel closed");
    }

    fn reenable(&self) {
        self.request_tx
            .send(ProxyRequest::Reenable)
            .expect("channel closed");
    }

    async fn terminate(&mut self) {
        self.exit_requested.replace(true);
        self.request_tx
            .send(ProxyRequest::Terminate)
            .expect("channel closed");
        let _ = (&mut self.task).await;
    }
}

struct EmulationTask {
    backend: Option<input_emulation::Backend>,
    exit_requested: Rc<Cell<bool>>,
    request_rx: Receiver<ProxyRequest>,
    event_tx: Sender<EmulationEvent>,
    displays_tx: Sender<(SocketAddr, Vec<Display>)>,
    handles: HashMap<SocketAddr, EmulationHandle>,
    next_id: EmulationHandle,
    window_id: Arc<Mutex<Option<input_emulation::WindowIdentifier>>>,
    notify_startup: Option<CancellationToken>,
}

impl EmulationTask {
    async fn run(mut self) {
        if let Some(startup) = self.notify_startup.clone() {
            tokio::select! {
                _ = startup.cancelled() => {}
                // emulation is not active yet -> other requests are ignored
                _ = wait_for_termination(&mut self.request_rx) => return,
            }
        }
        loop {
            if let Err(e) = self.do_emulation().await {
                log::warn!("input emulation exited: {e}");
            }
            if self.exit_requested.get() {
                break;
            }
            // wait for reenable request
            loop {
                match self.request_rx.recv().await.expect("channel closed") {
                    ProxyRequest::Reenable => break,
                    ProxyRequest::Terminate => return,
                    ProxyRequest::Input(..) => { /* emulation inactive => ignore */ }
                    ProxyRequest::Enter(..) => { /* emulation inactive => ignore */ }
                    ProxyRequest::Displays(..) => { /* emulation inactive => ignore */ }
                    ProxyRequest::Remove(..) => { /* emulation inactive => ignore */ }
                }
            }
        }
    }

    async fn do_emulation(&mut self) -> Result<(), InputEmulationError> {
        log::info!("creating input emulation ...");
        let mut emulation = tokio::select! {
            r = InputEmulation::new(self.backend, self.window_id.clone()) => r?,
            // allow termination event while requesting input emulation
            _ = wait_for_termination(&mut self.request_rx) => return Ok(()),
        };

        // used to send enabled and disabled events
        let _emulation_guard = DropGuard::new(
            self.event_tx.clone(),
            EmulationEvent::EmulationEnabled,
            EmulationEvent::EmulationDisabled,
        );

        // create active handles
        if let Err(e) = self.create_clients(&mut emulation).await {
            emulation.terminate().await;
            return Err(e);
        }

        let res = self.do_emulation_session(&mut emulation).await;
        // FIXME replace with async drop when stabilized
        emulation.terminate().await;
        res
    }

    async fn create_clients(
        &mut self,
        emulation: &mut InputEmulation,
    ) -> Result<(), InputEmulationError> {
        for handle in self.handles.values() {
            tokio::select! {
                _ = emulation.create(*handle) => {},
                _ = wait_for_termination(&mut self.request_rx) => return Ok(()),
            }
        }
        Ok(())
    }

    async fn do_emulation_session(
        &mut self,
        emulation: &mut InputEmulation,
    ) -> Result<(), InputEmulationError> {
        loop {
            tokio::select! {
                e = self.request_rx.recv() => match e.expect("channel closed") {
                    ProxyRequest::Input(event, addr) => {
                        let handle = match self.handles.get(&addr) {
                            Some(&handle) => handle,
                            None => {
                                let handle = self.next_id;
                                self.next_id += 1;
                                emulation.create(handle).await;
                                self.handles.insert(addr, handle);
                                handle
                            }
                        };
                        emulation.consume(event, handle).await?;
                    },
                    ProxyRequest::Enter(point) => emulation.enter(point).await?,
                    ProxyRequest::Displays(addr) => {
                        // already closed when terminating
                        let _ = self.displays_tx.send((addr, emulation.displays()));
                    }
                    ProxyRequest::Remove(addr) => {
                        if let Some(handle) = self.handles.remove(&addr) {
                            emulation.destroy(handle).await;
                        }
                    }
                    ProxyRequest::Terminate => break Ok(()),
                    ProxyRequest::Reenable => continue,
                },
            }
        }
    }
}

fn to_arrangement(layout: Layout) -> Arrangement {
    let to_place = |LayoutPlace { pos, range, bounds }| Place {
        pos: to_ipc_pos(pos),
        range,
        bounds,
    };
    let others = layout.others.into_iter();
    Arrangement {
        time: layout.time,
        sender: to_place(layout.sender),
        others: others.map(|d| (d.id, to_place(d.place))).collect(),
    }
}

fn to_ipc_pos(pos: Position) -> lan_mouse_ipc::Position {
    match pos {
        Position::Left => lan_mouse_ipc::Position::Left,
        Position::Right => lan_mouse_ipc::Position::Right,
        Position::Top => lan_mouse_ipc::Position::Top,
        Position::Bottom => lan_mouse_ipc::Position::Bottom,
    }
}

fn to_edge_pos(pos: Position) -> geometry::Position {
    match pos {
        Position::Left => geometry::Position::Left,
        Position::Right => geometry::Position::Right,
        Position::Top => geometry::Position::Top,
        Position::Bottom => geometry::Position::Bottom,
    }
}

async fn wait_for_termination(rx: &mut Receiver<ProxyRequest>) {
    loop {
        match rx.recv().await.expect("channel closed") {
            ProxyRequest::Terminate => return,
            ProxyRequest::Input(_, _) => continue,
            ProxyRequest::Enter(_) => continue,
            ProxyRequest::Displays(_) => continue,
            ProxyRequest::Remove(_) => continue,
            ProxyRequest::Reenable => continue,
        }
    }
}

struct DropGuard<T> {
    tx: Sender<T>,
    on_drop: Option<T>,
}

impl<T> DropGuard<T> {
    fn new(tx: Sender<T>, on_new: T, on_drop: T) -> Self {
        tx.send(on_new).expect("channel closed");
        let on_drop = Some(on_drop);
        Self { tx, on_drop }
    }
}

impl<T> Drop for DropGuard<T> {
    fn drop(&mut self) {
        self.tx
            .send(self.on_drop.take().expect("item"))
            .expect("channel closed");
    }
}
