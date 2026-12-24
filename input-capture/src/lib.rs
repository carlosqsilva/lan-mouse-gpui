use std::{
    collections::{HashMap, HashSet, VecDeque},
    fmt::Display,
    sync::{Arc, Mutex},
    task::{Poll, ready},
};

use async_trait::async_trait;
use futures::StreamExt;
use futures_core::Stream;
use tokio::sync::watch;

use input_event::{Event, KeyboardEvent, scancode};

pub use error::{CaptureCreationError, CaptureError, InputCaptureError};
pub use input_event::geometry::{Display as DisplayGeometry, EdgePoint, EdgeRange, Position};

pub mod error;

#[cfg(libei)]
mod libei;

#[cfg(target_os = "macos")]
mod macos;

/// fallback input capture (does not produce events)
mod dummy;

pub type CaptureHandle = u64;

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum CaptureEvent {
    /// capture on this capture handle is now active
    Begin {
        /// where the cursor crossed the edge, see [`EdgePoint::fraction`].
        /// `None` if the display geometry is unknown
        fraction: Option<f64>,
    },
    /// input event coming from capture handle
    Input(Event),
}

impl Display for CaptureEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CaptureEvent::Begin { .. } => write!(f, "begin capture"),
            CaptureEvent::Input(e) => write!(f, "{e}"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Backend {
    #[cfg(libei)]
    InputCapturePortal,
    #[cfg(target_os = "macos")]
    MacOs,
    Dummy,
}

impl Display for Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            #[cfg(libei)]
            Backend::InputCapturePortal => write!(f, "input-capture-portal"),
            #[cfg(target_os = "macos")]
            Backend::MacOs => write!(f, "MacOS"),
            Backend::Dummy => write!(f, "dummy"),
        }
    }
}

/// The parts of each side where the cursor can leave.
///
/// The portal on KDE only supports barriers along an entire edge, so backends
/// check this when the edge is crossed. It is shared with them because it may
/// change without recreating the barriers.
#[derive(Clone, Debug, Default)]
struct Exits(Arc<Mutex<HashMap<CaptureHandle, (Position, EdgeRange)>>>);

impl Exits {
    fn insert(&self, id: CaptureHandle, pos: Position, range: EdgeRange) {
        self.0.lock().unwrap().insert(id, (pos, range));
    }

    fn remove(&self, id: CaptureHandle) {
        self.0.lock().unwrap().remove(&id);
    }

    /// All captures at the given point.
    /// The middle of the side is used if the point is unknown.
    fn at(&self, pos: Position, fraction: Option<f64>) -> Vec<CaptureHandle> {
        let fraction = fraction.unwrap_or(0.5);
        let exits = self.0.lock().unwrap();
        let mut ids: Vec<_> = exits
            .iter()
            .filter(|(_, (p, range))| *p == pos && range.contains(fraction))
            .map(|(&id, _)| id)
            .collect();
        ids.sort_unstable();
        ids
    }

    /// whether the cursor can leave at the given point
    #[cfg_attr(not(any(libei, target_os = "macos")), allow(dead_code))]
    fn is_exit(&self, pos: Position, fraction: Option<f64>) -> bool {
        !self.at(pos, fraction).is_empty()
    }
}

/// Lets backends report the geometry of the displays, whenever they learn it.
#[derive(Clone, Debug, Default)]
struct Displays(watch::Sender<Vec<DisplayGeometry>>);

impl Displays {
    fn set(&self, displays: &[DisplayGeometry]) {
        self.0.send_if_modified(|current| {
            let changed = current != displays;
            if changed {
                log::debug!("displays: {displays:?}");
                *current = displays.to_vec();
            }
            changed
        });
    }
}

pub struct InputCapture {
    /// capture backend
    capture: Box<dyn Capture>,
    /// keys pressed by active capture
    pressed_keys: HashSet<scancode::Linux>,
    /// map from position to ids
    position_map: HashMap<Position, Vec<CaptureHandle>>,
    /// map from id to position
    id_map: HashMap<CaptureHandle, Position>,
    /// parts of the sides that are captured
    exits: Exits,
    /// geometry of the displays, as reported by the backend
    displays: Displays,
    /// captures at the point where the cursor left, these receive the input
    active: Vec<CaptureHandle>,
    /// pending events
    pending: VecDeque<(CaptureHandle, CaptureEvent)>,
}

/// identifies the window that portal dialogs are attached to
#[cfg(libei)]
pub use ashpd::WindowIdentifierType as WindowIdentifier;

/// no portal backend available -> there is never a window to attach to
#[cfg(not(libei))]
#[derive(Clone, Debug)]
pub enum WindowIdentifier {}

impl InputCapture {
    /// create a new client with the given id, at a part of the given side
    pub async fn create(
        &mut self,
        id: CaptureHandle,
        pos: Position,
        range: EdgeRange,
    ) -> Result<(), CaptureError> {
        assert!(!self.id_map.contains_key(&id));
        self.exits.insert(id, pos, range);

        self.id_map.insert(id, pos);

        if let Some(v) = self.position_map.get_mut(&pos) {
            v.push(id);
            Ok(())
        } else {
            self.position_map.insert(pos, vec![id]);
            self.capture.create(pos).await
        }
    }

    /// Move the client with the given id. The barriers of the backend stay as
    /// they are, if it remains at the same side, even while it is entered.
    pub async fn update(
        &mut self,
        id: CaptureHandle,
        pos: Position,
        range: EdgeRange,
    ) -> Result<(), CaptureError> {
        if self.id_map.get(&id) == Some(&pos) {
            self.exits.insert(id, pos, range);
            return Ok(());
        }
        self.destroy(id).await?;
        self.create(id, pos, range).await
    }

    /// destroy the client with the given id, if it exists
    pub async fn destroy(&mut self, id: CaptureHandle) -> Result<(), CaptureError> {
        let pos = self
            .id_map
            .remove(&id)
            .expect("no position for this handle");

        self.exits.remove(id);
        self.active.retain(|&i| i != id);

        log::debug!("destroying capture {id} @ {pos}");
        let remaining = self.position_map.get_mut(&pos).expect("id vector");
        remaining.retain(|&i| i != id);

        log::debug!("remaining ids @ {pos}: {remaining:?}");
        if remaining.is_empty() {
            log::debug!("destroying capture @ {pos} - no remaining ids");
            self.position_map.remove(&pos);
            self.capture.destroy(pos).await?;
        }
        Ok(())
    }

    /// Release mouse. The cursor appears at `target` if it is given and the
    /// display geometry is known, otherwise where the capture began.
    pub async fn release(&mut self, target: Option<EdgePoint>) -> Result<(), CaptureError> {
        self.pressed_keys.clear();
        self.capture.release(target).await
    }

    /// Drain and return every key the capture has forwarded as
    /// down-but-not-up. The caller is expected to synthesize key-up
    /// events to the remote peer for each — otherwise the peer
    /// retains phantom-held keys after capture is released. The
    /// canonical case is the release-bind chord
    /// (Ctrl+Shift+Alt+Meta): the down events were sent while
    /// capture was active, but the matching up events arrive after
    /// the local tap has flipped to passthrough and never reach
    /// the peer.
    pub fn take_pressed_keys(&mut self) -> HashSet<scancode::Linux> {
        std::mem::take(&mut self.pressed_keys)
    }

    /// destroy the input capture
    pub async fn terminate(&mut self) -> Result<(), CaptureError> {
        self.capture.terminate().await
    }

    /// creates a new [`InputCapture`]
    pub async fn new(
        backend: Option<Backend>,
        window_identifier: Arc<Mutex<Option<WindowIdentifier>>>,
    ) -> Result<Self, CaptureCreationError> {
        let exits = Exits::default();
        let displays = Displays::default();
        let capture = create(backend, window_identifier, &exits, &displays).await?;
        Ok(Self::with_capture(capture, exits, displays))
    }

    fn with_capture(capture: Box<dyn Capture>, exits: Exits, displays: Displays) -> Self {
        Self {
            capture,
            exits,
            displays,
            active: Default::default(),
            id_map: Default::default(),
            pending: Default::default(),
            position_map: Default::default(),
            pressed_keys: HashSet::new(),
        }
    }

    /// The displays that make up the sides, empty until they are known.
    pub fn displays(&self) -> watch::Receiver<Vec<DisplayGeometry>> {
        self.displays.0.subscribe()
    }

    /// check whether the given keys are pressed
    pub fn keys_pressed(&self, keys: &[scancode::Linux]) -> bool {
        keys.iter().all(|k| self.pressed_keys.contains(k))
    }

    fn update_pressed_keys(&mut self, key: u32, state: u8) {
        if let Ok(scancode) = scancode::Linux::try_from(key) {
            log::debug!("key: {key}, state: {state}, scancode: {scancode:?}");
            match state {
                1 => self.pressed_keys.insert(scancode),
                _ => self.pressed_keys.remove(&scancode),
            };
        }
    }
}

impl Stream for InputCapture {
    type Item = Result<(CaptureHandle, CaptureEvent), CaptureError>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> Poll<Option<Self::Item>> {
        loop {
            if let Some(e) = self.pending.pop_front() {
                return Poll::Ready(Some(Ok(e)));
            }

            let (pos, event) = match ready!(self.capture.poll_next_unpin(cx)) {
                Some(Ok(e)) => e,
                Some(Err(e)) => return Poll::Ready(Some(Err(e))),
                // stream closed
                None => return Poll::Ready(None),
            };

            match event {
                CaptureEvent::Begin { fraction } => self.active = self.exits.at(pos, fraction),
                CaptureEvent::Input(Event::Keyboard(KeyboardEvent::Key { key, state, .. })) => {
                    self.update_pressed_keys(key, state)
                }
                CaptureEvent::Input(_) => {}
            }

            // without a recipient the event is dropped
            let Self {
                active, pending, ..
            } = &mut *self;
            pending.extend(active.iter().map(|&id| (id, event)));
        }
    }
}

#[async_trait]
trait Capture: Stream<Item = Result<(Position, CaptureEvent), CaptureError>> + Unpin {
    /// create a new client with the given id
    async fn create(&mut self, pos: Position) -> Result<(), CaptureError>;

    /// destroy the client with the given id, if it exists
    async fn destroy(&mut self, pos: Position) -> Result<(), CaptureError>;

    /// release mouse, see [`InputCapture::release`]
    async fn release(&mut self, target: Option<EdgePoint>) -> Result<(), CaptureError>;

    /// destroy the input capture
    async fn terminate(&mut self) -> Result<(), CaptureError>;
}

async fn create_backend(
    backend: Backend,
    _window_identifier: Arc<Mutex<Option<WindowIdentifier>>>,
    _exits: &Exits,
    displays: &Displays,
) -> Result<Box<dyn Capture>, CaptureCreationError> {
    match backend {
        #[cfg(libei)]
        Backend::InputCapturePortal => Ok(Box::new(
            libei::LibeiInputCapture::new(_window_identifier, _exits.clone(), displays.clone())
                .await?,
        )),
        #[cfg(target_os = "macos")]
        Backend::MacOs => Ok(Box::new(
            macos::MacOSInputCapture::new(_exits.clone(), displays.clone()).await?,
        )),
        Backend::Dummy => Ok(Box::new(dummy::DummyInputCapture::new(displays))),
    }
}

async fn create(
    backend: Option<Backend>,
    window_identifier: Arc<Mutex<Option<WindowIdentifier>>>,
    exits: &Exits,
    displays: &Displays,
) -> Result<Box<dyn Capture>, CaptureCreationError> {
    if let Some(backend) = backend {
        let b = create_backend(backend, window_identifier, exits, displays).await;
        if b.is_ok() {
            log::info!("using capture backend: {backend}");
        }
        return b;
    }

    for backend in [
        #[cfg(libei)]
        Backend::InputCapturePortal,
        #[cfg(target_os = "macos")]
        Backend::MacOs,
    ] {
        match create_backend(backend, window_identifier.clone(), exits, displays).await {
            Ok(b) => {
                log::info!("using capture backend: {backend}");
                return Ok(b);
            }
            Err(e) if e.cancelled_by_user() => return Err(e),
            Err(e) => log::warn!("{backend} input capture backend unavailable: {e}"),
        }
    }
    Err(CaptureCreationError::NoAvailableBackend)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;
    use input_event::PointerEvent;

    /// backend replaying the given events
    #[derive(Default)]
    struct Replay {
        events: VecDeque<(Position, CaptureEvent)>,
        /// sides that were created (`true`) or destroyed
        barriers: Arc<Mutex<Vec<(Position, bool)>>>,
    }

    impl Stream for Replay {
        type Item = Result<(Position, CaptureEvent), CaptureError>;

        fn poll_next(
            mut self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> Poll<Option<Self::Item>> {
            Poll::Ready(self.events.pop_front().map(Ok))
        }
    }

    #[async_trait]
    impl Capture for Replay {
        async fn create(&mut self, pos: Position) -> Result<(), CaptureError> {
            self.barriers.lock().unwrap().push((pos, true));
            Ok(())
        }
        async fn destroy(&mut self, pos: Position) -> Result<(), CaptureError> {
            self.barriers.lock().unwrap().push((pos, false));
            Ok(())
        }
        async fn release(&mut self, _: Option<EdgePoint>) -> Result<(), CaptureError> {
            Ok(())
        }
        async fn terminate(&mut self) -> Result<(), CaptureError> {
            Ok(())
        }
    }

    const MOTION: CaptureEvent = CaptureEvent::Input(Event::Pointer(PointerEvent::Motion {
        time: 0,
        dx: 1.,
        dy: 0.,
    }));

    /// ids receiving the events of crossing `pos` and moving once
    fn recipients(
        clients: &[(CaptureHandle, Position, (f64, f64))],
        pos: Position,
        fraction: Option<f64>,
    ) -> Vec<CaptureHandle> {
        let events = [(pos, CaptureEvent::Begin { fraction }), (pos, MOTION)];
        let mut capture = InputCapture::with_capture(
            Box::new(Replay {
                events: events.into(),
                ..Default::default()
            }),
            Exits::default(),
            Displays::default(),
        );
        for &(id, pos, range) in clients {
            capture
                .create(id, pos, range.try_into().unwrap())
                .now_or_never()
                .unwrap()
                .unwrap();
        }
        let mut ids = vec![];
        while let Some(event) = capture.next().now_or_never().expect("must not wait") {
            ids.push(event.unwrap().0);
        }
        ids
    }

    #[test]
    fn events_go_to_the_client_at_the_crossed_part() {
        use Position::*;
        let clients = [
            (1, Left, (0., 0.5)),
            (2, Left, (0.5, 1.)),
            (3, Top, (0., 1.)),
        ];
        assert_eq!(recipients(&clients, Left, Some(0.2)), [1, 1]);
        assert_eq!(recipients(&clients, Left, Some(0.5)), [2, 2]);
        assert_eq!(recipients(&clients, Top, Some(0.2)), [3, 3]);
    }

    #[test]
    fn events_at_an_empty_part_are_dropped() {
        let clients = [(1, Position::Left, (0., 0.5))];
        assert!(recipients(&clients, Position::Left, Some(0.9)).is_empty());
    }

    #[test]
    fn overlapping_clients_all_receive_events() {
        // an incoming connection in addition to a client
        let clients = [
            (1, Position::Left, (0., 0.5)),
            (9, Position::Left, (0., 1.)),
        ];
        assert_eq!(
            recipients(&clients, Position::Left, Some(0.2)),
            [1, 9, 1, 9]
        );
        assert_eq!(recipients(&clients, Position::Left, Some(0.7)), [9, 9]);
    }

    #[test]
    fn an_unknown_point_is_treated_as_the_middle() {
        let clients = [
            (1, Position::Left, (0., 0.5)),
            (2, Position::Left, (0.5, 1.)),
        ];
        assert_eq!(recipients(&clients, Position::Left, None), [2, 2]);
    }

    #[test]
    fn moving_along_a_side_keeps_the_barriers() {
        use Position::*;
        let range = |start, end| EdgeRange::new(start, end).unwrap();
        let backend = Replay::default();
        let barriers = backend.barriers.clone();
        let exits = Exits::default();
        let mut capture =
            InputCapture::with_capture(Box::new(backend), exits.clone(), Displays::default());
        async {
            capture.create(1, Left, range(0., 0.5)).await?;
            capture.update(1, Left, range(0.5, 1.)).await?;
            assert_eq!(exits.at(Left, Some(0.2)), []);
            assert_eq!(exits.at(Left, Some(0.8)), [1]);
            assert_eq!(*barriers.lock().unwrap(), [(Left, true)]);

            capture.update(1, Top, range(0., 0.5)).await?;
            assert_eq!(exits.at(Left, Some(0.8)), []);
            assert_eq!(exits.at(Top, Some(0.2)), [1]);
            let expected = [(Left, true), (Left, false), (Top, true)];
            assert_eq!(*barriers.lock().unwrap(), expected);
            Ok::<_, CaptureError>(())
        }
        .now_or_never()
        .unwrap()
        .unwrap();
    }

    #[test]
    fn removed_clients_are_no_exit() {
        let exits = Exits::default();
        exits.insert(1, Position::Left, EdgeRange::FULL);
        assert!(exits.is_exit(Position::Left, Some(0.3)));
        assert!(!exits.is_exit(Position::Right, Some(0.3)));
        exits.remove(1);
        assert!(!exits.is_exit(Position::Left, Some(0.3)));
    }
}
