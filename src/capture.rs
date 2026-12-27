use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use futures::StreamExt;
use input_capture::{
    CaptureError, CaptureEvent, CaptureHandle, DisplayGeometry, EdgePoint, EdgeRange, InputCapture,
    InputCaptureError, Position, WindowIdentifier,
};
use input_event::{Event, KeyboardEvent, scancode};
use lan_mouse_proto::ProtoEvent;
use local_channel::mpsc::{Receiver, Sender, channel};
use tokio::task::{JoinHandle, spawn_local};
use tokio_util::sync::CancellationToken;

use crate::connect::LanMouseConnection;

pub(crate) struct Capture {
    cancellation_token: CancellationToken,
    request_tx: Sender<CaptureRequest>,
    task: JoinHandle<()>,
    event_rx: Receiver<ICaptureEvent>,
}

pub(crate) enum ICaptureEvent {
    /// a client was entered, see [`CaptureEvent::Begin`] for the fraction
    CaptureBegin(CaptureHandle, Option<f64>),
    /// capture disabled
    CaptureDisabled,
    /// capture disabled
    CaptureEnabled,
    /// A (new) client was entered.
    /// In contrast to [`ICaptureEvent::CaptureBegin`] this
    /// event is only triggered when the capture was
    /// explicitly released in the meantime by
    /// either the remote client leaving its device region,
    /// a new device entering the screen or the release bind.
    ClientEntered(u64),
    /// The previously active client was left, i.e. capture
    /// was released for the given handle. Mirrors
    /// [`ICaptureEvent::ClientEntered`] for the leave side
    /// and fires on every release path (release-bind chord,
    /// remote `Leave`, explicit `Release` request, send
    /// failure, or destroy of the active capture).
    ClientLeft(u64),
    /// the displays of this device are known or changed
    Displays(Vec<DisplayGeometry>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CaptureType {
    /// a normal input capture
    Default,
    /// A capture only interested in [`CaptureEvent::Begin`] events.
    /// The capture is released immediately, if there is no
    /// Default capture at the same position.
    EnterOnly,
}

/// the device that is currently controlling this one
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Controller {
    /// side where it entered
    pos: Position,
    /// its capture, if it is also configured as a client
    client: Option<CaptureHandle>,
}

#[derive(Clone, Debug)]
enum CaptureRequest {
    /// capture must release the mouse and place it at the given point
    Release(Option<EdgePoint>),
    /// add a capture client
    Create(CaptureHandle, Position, EdgeRange, CaptureType),
    /// move a capture client, see [`Capture::update`]
    Update(CaptureHandle, Position, EdgeRange),
    /// destory a capture client
    Destroy(CaptureHandle),
    /// this device is now being controlled by another one or not anymore
    SetController(Option<Controller>),
    /// reenable input capture
    Reenable,
    /// set release bind
    SetReleaseBind(Vec<scancode::Linux>),
    /// connect to a client without entering it
    Connect(CaptureHandle),
}

impl Capture {
    pub(crate) fn new(
        backend: Option<input_capture::Backend>,
        conn: LanMouseConnection,
        release_bind: Vec<scancode::Linux>,
        window_identifier: Arc<Mutex<Option<WindowIdentifier>>>,
        notify_startup: Option<CancellationToken>,
    ) -> Self {
        let (request_tx, request_rx) = channel();
        let (event_tx, event_rx) = channel();
        let cancellation_token = CancellationToken::new();
        let capture_task = CaptureTask {
            active_client: None,
            backend,
            cancellation_token: cancellation_token.clone(),
            captures: Default::default(),
            conn,
            controller: None,
            deferred: Default::default(),
            enter_fraction: None,
            event_tx,
            request_rx,
            release_bind: Rc::new(RefCell::new(release_bind)),
            state: Default::default(),
            window_identifier,
            notify_startup,
        };
        let task = spawn_local(capture_task.run());
        Self {
            cancellation_token,
            request_tx,
            task,
            event_rx,
        }
    }

    pub(crate) fn reenable(&self) {
        self.request_tx
            .send(CaptureRequest::Reenable)
            .expect("channel closed");
    }

    pub(crate) async fn terminate(&mut self) {
        self.cancellation_token.cancel();
        log::debug!("terminating capture");
        if let Err(e) = (&mut self.task).await {
            log::warn!("{e}");
        }
    }

    pub(crate) fn create(
        &self,
        handle: CaptureHandle,
        pos: lan_mouse_ipc::Position,
        range: EdgeRange,
        capture_type: CaptureType,
    ) {
        let pos = to_capture_pos(pos);
        self.request_tx
            .send(CaptureRequest::Create(handle, pos, range, capture_type))
            .expect("channel closed");
    }

    /// Move a capture client, if it exists. While it is entered, it only moves
    /// to another side once it is left, as that would release the cursor.
    pub(crate) fn update(
        &self,
        handle: CaptureHandle,
        pos: lan_mouse_ipc::Position,
        range: EdgeRange,
    ) {
        self.request_tx
            .send(CaptureRequest::Update(handle, to_capture_pos(pos), range))
            .expect("channel closed");
    }

    /// Must be called when a device starts or stops controlling this one, with
    /// the side where it entered and its handle, if it is configured as a client.
    pub(crate) fn set_controller(
        &self,
        controller: Option<(lan_mouse_ipc::Position, Option<CaptureHandle>)>,
    ) {
        let controller = controller.map(|(pos, client)| Controller {
            pos: to_capture_pos(pos),
            client,
        });
        self.request_tx
            .send(CaptureRequest::SetController(controller))
            .expect("channel closed");
    }

    pub(crate) fn destroy(&self, handle: CaptureHandle) {
        self.request_tx
            .send(CaptureRequest::Destroy(handle))
            .expect("channel closed");
    }

    /// connect to a client without entering it, e.g. to tell it that it was moved
    pub(crate) fn connect(&self, handle: CaptureHandle) {
        self.request_tx
            .send(CaptureRequest::Connect(handle))
            .expect("channel closed");
    }

    pub(crate) fn release(&self, target: Option<EdgePoint>) {
        self.request_tx
            .send(CaptureRequest::Release(target))
            .expect("channel closed");
    }

    pub(crate) async fn event(&mut self) -> ICaptureEvent {
        self.event_rx.recv().await.expect("channel closed")
    }

    pub(crate) fn set_release_bind(&mut self, bind: Vec<scancode::Linux>) {
        let _ = self.request_tx.send(CaptureRequest::SetReleaseBind(bind));
    }
}

/// debounce a statement `$st`, i.e. the statement is executed only if the
/// time since the previous execution is at least `$dur`.
/// `$prev` is used to keep track of this timestamp
macro_rules! debounce {
    ($prev:ident, $dur:expr, $st:stmt) => {
        let exec = match $prev.get() {
            None => true,
            Some(instant) if instant.elapsed() > $dur => true,
            _ => false,
        };
        if exec {
            $prev.replace(Some(Instant::now()));
            $st
        }
    };
}

struct CaptureTask {
    active_client: Option<CaptureHandle>,
    backend: Option<input_capture::Backend>,
    cancellation_token: CancellationToken,
    captures: Vec<(CaptureHandle, Position, EdgeRange, CaptureType)>,
    conn: LanMouseConnection,
    /// the device that is currently controlling this one
    controller: Option<Controller>,
    /// Where to move the active client once it is left.
    deferred: Option<(CaptureHandle, Position, EdgeRange)>,
    /// where the active client was entered
    enter_fraction: Option<f64>,
    event_tx: Sender<ICaptureEvent>,
    release_bind: Rc<RefCell<Vec<scancode::Linux>>>,
    request_rx: Receiver<CaptureRequest>,
    state: State,
    window_identifier: Arc<Mutex<Option<WindowIdentifier>>>,
    notify_startup: Option<CancellationToken>,
}

impl CaptureTask {
    fn add_capture(
        &mut self,
        handle: CaptureHandle,
        pos: Position,
        range: EdgeRange,
        capture_type: CaptureType,
    ) {
        self.captures.push((handle, pos, range, capture_type));
    }

    /// returns whether there is such a capture
    fn move_capture(&mut self, handle: CaptureHandle, pos: Position, range: EdgeRange) -> bool {
        let capture = self.captures.iter_mut().find(|(h, ..)| *h == handle);
        if let Some((_, p, r, _)) = capture {
            (*p, *r) = (pos, range);
            true
        } else {
            false
        }
    }

    /// Moves the client that was entered when it should have been moved.
    fn take_deferred(&mut self) -> Option<(CaptureHandle, Position, EdgeRange)> {
        self.deferred
            .take_if(|(handle, ..)| self.active_client != Some(*handle))
    }

    fn remove_capture(&mut self, handle: CaptureHandle) {
        self.deferred.take_if(|(h, ..)| *h == handle);
        self.captures.retain(|&(h, ..)| handle != h);
    }

    fn is_default_capture_at(&self, pos: Position, fraction: Option<f64>) -> bool {
        // same default as in [`InputCapture`]
        let fraction = fraction.unwrap_or(0.5);
        self.captures.iter().any(|&(_, p, range, t)| {
            p == pos && range.contains(fraction) && t == CaptureType::Default
        })
    }

    fn get_pos(&self, handle: CaptureHandle) -> Position {
        self.captures
            .iter()
            .find(|(h, ..)| *h == handle)
            .expect("no such capture")
            .1
    }

    fn get_range(&self, handle: CaptureHandle) -> EdgeRange {
        self.captures
            .iter()
            .find(|(h, ..)| *h == handle)
            .expect("no such capture")
            .2
    }

    fn get_type(&self, handle: CaptureHandle) -> CaptureType {
        self.captures
            .iter()
            .find(|(h, ..)| *h == handle)
            .expect("no such capture")
            .3
    }

    async fn run(mut self) {
        if let Some(startup) = self.notify_startup.clone() {
            tokio::select! {
                _ = startup.cancelled() => {}
                _ = self.cancellation_token.cancelled() => return,
            }
        }
        loop {
            if let Err(e) = self.do_capture().await {
                log::warn!("input capture exited: {e}");
            }
            loop {
                tokio::select! {
                    r = self.request_rx.recv() => match r.expect("channel closed") {
                        CaptureRequest::Reenable => break,
                        CaptureRequest::Create(h, p, r, t) => self.add_capture(h, p, r, t),
                        CaptureRequest::SetController(pos) => self.controller = pos,
                        CaptureRequest::Update(h, p, r) => {
                            self.move_capture(h, p, r);
                        }
                        CaptureRequest::Destroy(h) => self.remove_capture(h),
                        CaptureRequest::Connect(h) => self.conn.connect(h).await,
                        CaptureRequest::Release(_) => { /* nothing to do */ }
                        CaptureRequest::SetReleaseBind(bind) => {
                            self.release_bind.borrow_mut().clone_from(&bind);
                        }
                    },
                    _ = self.cancellation_token.cancelled() => return,
                }
            }
        }
    }

    async fn do_capture(&mut self) -> Result<(), InputCaptureError> {
        /* allow cancelling capture request */
        let mut capture = tokio::select! {
            r = InputCapture::new(self.backend, self.window_identifier.clone()) => r?,
            _ = self.cancellation_token.cancelled() => return Ok(()),
        };

        let _capture_guard = DropGuard::new(
            self.event_tx.clone(),
            ICaptureEvent::CaptureEnabled,
            ICaptureEvent::CaptureDisabled,
        );

        /* nothing is entered yet */
        if let Some((handle, pos, range)) = self.deferred.take() {
            self.move_capture(handle, pos, range);
        }

        /* create barriers for active clients */
        let r = self.create_captures(&mut capture).await;
        if let Err(e) = r {
            capture.terminate().await?;
            return Err(e.into());
        }

        let r = self.do_capture_session(&mut capture).await;

        // FIXME replace with async drop when stabilized
        capture.terminate().await?;

        r
    }

    async fn create_captures(&mut self, capture: &mut InputCapture) -> Result<(), CaptureError> {
        let captures = self.captures.clone();
        for (handle, pos, range, _type) in captures {
            tokio::select! {
                r = capture.create(handle, pos, range) => r?,
                _ = self.cancellation_token.cancelled() => return Ok(()),
            }
        }
        Ok(())
    }

    async fn do_capture_session(
        &mut self,
        capture: &mut InputCapture,
    ) -> Result<(), InputCaptureError> {
        let mut displays = capture.displays();
        // report the current ones as well
        displays.mark_changed();
        loop {
            if let Some((handle, pos, range)) = self.take_deferred() {
                self.move_capture(handle, pos, range);
                capture.update(handle, pos, range).await?;
            }
            tokio::select! {
                Ok(()) = displays.changed() => {
                    let displays = displays.borrow_and_update().clone();
                    // empty if not known yet
                    if !displays.is_empty() {
                        self.event_tx.send(ICaptureEvent::Displays(displays)).expect("channel closed");
                    }
                }
                event = capture.next() => match event {
                    Some(event) => self.handle_capture_event(capture, event?).await?,
                    None => return Ok(()),
                },
                (handle, event) = self.conn.recv() => {
                    if let Some(active) = self.active_client {
                        if handle != active {
                            // we only care about events coming from the client we are currently connected to
                            // only `Ack` and `Leave` are relevant
                            continue
                        }
                    }

                    match event {
                        // connection acknowlegded => set state to Sending
                        ProtoEvent::Ack(_) => {
                            log::info!("client {handle} acknowledged the connection!");
                            if self.active_client == Some(handle)
                                && self.state == State::WaitingForAck
                            {
                                self.conn.enter_clipboard(handle).await;
                            }
                            self.state = State::Sending;
                        }
                        // the client was left at a known place. The `Leave`
                        // following this has no effect, except for old
                        // peers that only send that.
                        ProtoEvent::LeaveAt { fraction } => {
                            if self.active_client == Some(handle) {
                                log::info!("releasing capture: left remote client device region");
                                let pos = self.get_pos(handle);
                                let fraction = self.get_range(handle).to_side(fraction);
                                self.release_capture(capture, Some(EdgePoint { pos, fraction })).await?;
                            }
                        }
                        // client disconnected
                        ProtoEvent::Leave(_) => {
                            log::info!("releasing capture: left remote client device region");
                            self.release_capture(capture, None).await?;
                        },
                        _ => {}
                    }
                },
                e = self.request_rx.recv() => match e.expect("channel closed") {
                    CaptureRequest::Reenable => { /* already active */ },
                    CaptureRequest::Release(target) => self.release_capture(capture, target).await?,
                    CaptureRequest::SetController(pos) => self.controller = pos,
                    CaptureRequest::Create(h, p, r, t) => {
                        self.add_capture(h, p, r, t);
                        capture.create(h, p, r).await?;
                    }
                    CaptureRequest::Update(h, p, r) => {
                        self.deferred.take_if(|(handle, ..)| *handle == h);
                        if self.active_client == Some(h) && self.get_pos(h) != p {
                            self.deferred = Some((h, p, r));
                        } else if self.move_capture(h, p, r) {
                            capture.update(h, p, r).await?;
                        }
                    }
                    CaptureRequest::Connect(h) => self.conn.connect(h).await,
                    CaptureRequest::Destroy(h) => {
                        // If the capture we're tearing down is the
                        // currently-active one, treat this as a
                        // release for hook purposes. The release_capture
                        // path also clears active_client and flushes
                        // pressed-key state to the peer; without this,
                        // `cli deactivate` (or a hostname change
                        // re-creating the client) would skip leave_hook.
                        if self.active_client == Some(h) {
                            self.release_capture(capture, None).await?;
                        }
                        self.remove_capture(h);
                        capture.destroy(h).await?;
                    }
                    CaptureRequest::SetReleaseBind(bind) => {
                        self.release_bind.borrow_mut().clone_from(&bind);
                    }
                },
                _ = self.cancellation_token.cancelled() => break,
            }
        }
        Ok(())
    }

    async fn handle_capture_event(
        &mut self,
        capture: &mut InputCapture,
        event: (CaptureHandle, CaptureEvent),
    ) -> Result<(), CaptureError> {
        let (handle, event) = event;
        log::trace!("({handle}): {event:?}");

        if capture.keys_pressed(&self.release_bind.borrow()) {
            log::info!("releasing capture: release-bind pressed");
            return self.release_capture(capture, None).await;
        }

        if let CaptureEvent::Begin { fraction } = event {
            self.event_tx
                .send(ICaptureEvent::CaptureBegin(handle, fraction))
                .expect("channel closed");
        }

        // enter only capture (for incoming connections)
        if self.get_type(handle) == CaptureType::EnterOnly {
            // if there is no active outgoing connection at the current capture,
            // we release the capture
            if let CaptureEvent::Begin { fraction } = event {
                if !self.is_default_capture_at(self.get_pos(handle), fraction) {
                    log::info!("releasing capture: no active client at this position");
                    capture.release(None).await?;
                }
            }
            // we dont care about events from incoming handles except for releasing the capture
            return Ok(());
        }

        // activated a new client
        if let CaptureEvent::Begin { fraction } = event {
            let pos = self.get_pos(handle);
            self.enter_fraction = match self.controller.take_if(|c| c.pos == pos) {
                // The cursor returns to the device controlling this one, even if
                // another client is configured at this part of the side.
                Some(controller) if controller.client != Some(handle) => {
                    log::info!("releasing capture: returning to the controlling device");
                    return capture.release(None).await;
                }
                // It is told the place by `LeaveAt`. It may have configured a
                // different range for this device, so entering it must not move
                // the cursor again.
                Some(_) => None,
                None => fraction.map(|f| self.get_range(handle).to_relative(f)),
            };
            if Some(handle) != self.active_client {
                self.state = State::WaitingForAck;
                self.active_client.replace(handle);
                self.event_tx
                    .send(ICaptureEvent::ClientEntered(handle))
                    .expect("channel closed");
            }
        }

        let opposite_pos = to_proto_pos(self.get_pos(handle).opposite());

        let event = match event {
            CaptureEvent::Begin { .. } => ProtoEvent::Enter(opposite_pos),
            CaptureEvent::Input(e) => match self.state {
                // connection not acknowledged, repeat `Enter` event
                State::WaitingForAck => ProtoEvent::Enter(opposite_pos),
                State::Sending => ProtoEvent::Input(e),
            },
        };

        // sent first, so the peer knows the place when handling `Enter`
        let enter_at = match (event, self.enter_fraction) {
            (ProtoEvent::Enter(pos), Some(fraction)) => Some(ProtoEvent::EnterAt { pos, fraction }),
            _ => None,
        };
        let mut result = Ok(());
        for event in enter_at.into_iter().chain([event]) {
            if result.is_ok() {
                result = self.conn.send(event, handle).await;
            }
        }

        if let Err(e) = result {
            const DUR: Duration = Duration::from_millis(500);
            debounce!(PREV_LOG, DUR, log::warn!("releasing capture: {e}"));
            // Funnel through release_capture so the leave_hook
            // fires and active_client is cleared (without this the
            // active_client field would stay stale until the next
            // Begin from a different handle). The send just failed, so
            // skip the key-up/Leave messages: they fail the same way and
            // each logs a warning on every edge crossing.
            self.release_capture_with(capture, None, false).await?;
        }
        Ok(())
    }

    async fn release_capture(
        &mut self,
        capture: &mut InputCapture,
        target: Option<EdgePoint>,
    ) -> Result<(), CaptureError> {
        self.release_capture_with(capture, target, true).await
    }

    async fn release_capture_with(
        &mut self,
        capture: &mut InputCapture,
        target: Option<EdgePoint>,
        notify_peer: bool,
    ) -> Result<(), CaptureError> {
        // If we have an active client, notify them we're leaving
        if let Some(handle) = self.active_client.take() {
            // Surface the leave to the service layer so it can fire
            // the per-client leave_hook. Sent before the network
            // teardown below so we never race against the peer
            // disappearing.
            self.event_tx
                .send(ICaptureEvent::ClientLeft(handle))
                .expect("channel closed");
            if !notify_peer {
                capture.take_pressed_keys();
                return capture.release(target).await;
            }
            // Synthesize key-up events for every key still held in the
            // capture's pressed_keys set BEFORE sending Leave. Without
            // this, pressing the release-bind chord (typically all four
            // modifiers) leaves the peer with phantom held modifiers:
            // the down events were forwarded while capture was active,
            // but the matching up events arrive after the local tap
            // flips to passthrough and never reach the peer. The peer
            // then runs every subsequent keystroke through those held
            // mods until its watchdog times out (1+ s) or our Leave
            // arrives — and Leave can be lost over UDP/DTLS.
            for key in capture.take_pressed_keys() {
                let key_up = ProtoEvent::Input(Event::Keyboard(KeyboardEvent::Key {
                    time: 0,
                    key: key as u32,
                    state: 0,
                }));
                if let Err(e) = self.conn.send(key_up, handle).await {
                    log::warn!("failed to send key-up to client {handle}: {e}");
                }
            }
            // Reset the modifier mask too. The peer's input-emulation
            // layer keeps a separate XKB-style modifier state that's
            // updated by KeyboardEvent::Modifiers, distinct from the
            // pressed_keys set drained above. Without this, an
            // already-locked CapsLock would survive the release.
            let mods_zero = ProtoEvent::Input(Event::Keyboard(KeyboardEvent::Modifiers {
                depressed: 0,
                latched: 0,
                locked: 0,
                group: 0,
            }));
            if let Err(e) = self.conn.send(mods_zero, handle).await {
                log::warn!("failed to reset modifiers on client {handle}: {e}");
            }

            log::info!("sending Leave event to client {handle}");
            if let Err(e) = self.conn.send(ProtoEvent::Leave(0), handle).await {
                log::warn!("failed to send Leave to client {handle}: {e}");
            }
            // otherwise it was not entered
            if self.state == State::Sending {
                self.conn.leave_clipboard(handle).await;
            }
        }
        capture.release(target).await
    }
}

thread_local! {
    static PREV_LOG: Cell<Option<Instant>> = const { Cell::new(None) };
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    WaitingForAck,
    Sending,
}

fn to_capture_pos(pos: lan_mouse_ipc::Position) -> input_capture::Position {
    match pos {
        lan_mouse_ipc::Position::Left => input_capture::Position::Left,
        lan_mouse_ipc::Position::Right => input_capture::Position::Right,
        lan_mouse_ipc::Position::Top => input_capture::Position::Top,
        lan_mouse_ipc::Position::Bottom => input_capture::Position::Bottom,
    }
}

fn to_proto_pos(pos: input_capture::Position) -> lan_mouse_proto::Position {
    match pos {
        input_capture::Position::Left => lan_mouse_proto::Position::Left,
        input_capture::Position::Right => lan_mouse_proto::Position::Right,
        input_capture::Position::Top => lan_mouse_proto::Position::Top,
        input_capture::Position::Bottom => lan_mouse_proto::Position::Bottom,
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
