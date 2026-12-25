//! Shares the text in the clipboard with the other side of a connection.
//!
//! The controlling device decides whether and when, see [`ClipboardPeer::enter`]
//! and [`ClipboardPeer::leave`]. The controlled one only responds.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    net::SocketAddr,
    rc::Rc,
};

use input_clipboard::{Clipboard, ClipboardCreationError, ClipboardError};
use lan_mouse_proto::{
    CLIPBOARD_RETRY_DELAY, ClipboardAction, ClipboardPart, ClipboardReceiver, ClipboardSender,
    MAX_CLIPBOARD_SIZE, MAX_EVENT_SIZE, ProtoEvent,
};
use thiserror::Error;
use tokio::{
    sync::{Mutex, mpsc},
    task::spawn_local,
    time::Instant,
};

use crate::dtls::DtlsConn;

// everything that is read can be sent
const _: () = assert!(input_clipboard::MAX_TEXT_SIZE == MAX_CLIPBOARD_SIZE);

/// The other side may not answer because it runs an older version.
const MAX_REQUEST_ATTEMPTS: u32 = 5;

#[derive(Debug, Error)]
enum AccessError {
    #[error(transparent)]
    Create(#[from] ClipboardCreationError),
    #[error(transparent)]
    Access(#[from] ClipboardError),
}

/// The clipboard of this device. It is opened when it is used for the first
/// time, i.e. never if no device shares it.
#[derive(Clone, Default)]
pub(crate) struct SharedClipboard(Rc<Mutex<Cached>>);

impl SharedClipboard {
    /// Hash of the text in the clipboard, `None` if there is nothing to share.
    async fn hash(&self) -> Result<Option<u64>, AccessError> {
        self.0.lock().await.hash().await
    }

    /// Returns the text, unless there is none or its hash is the given one.
    async fn read_unless(&self, known: Option<u64>) -> Result<Option<String>, AccessError> {
        let mut cached = self.0.lock().await;
        match cached.cached_hash().await? {
            Some(hash) if hash.is_none() || hash == known => Ok(None),
            _ => Ok(cached.read().await?.filter(|t| Some(hash(t)) != known)),
        }
    }

    async fn write(&self, text: String) -> Result<(), AccessError> {
        let mut cached = self.0.lock().await;
        // keeps e.g. the formatting, which is not sent
        if matches!(cached.hash().await, Ok(Some(current)) if current == hash(&text)) {
            return Ok(());
        }
        cached.write(text).await
    }
}

/// Avoids reading the contents again if they did not change: macOS may ask for
/// permission, and the app that owns them has to provide them each time.
#[derive(Default)]
struct Cached {
    clipboard: Option<Clipboard>,
    /// [`Clipboard::change`] and the hash of the text at that time
    last: Option<(u64, Option<u64>)>,
    #[cfg(test)]
    reads: usize,
}

impl Cached {
    async fn open(&mut self) -> Result<&mut Clipboard, ClipboardCreationError> {
        match &mut self.clipboard {
            Some(clipboard) => Ok(clipboard),
            clipboard => Ok(clipboard.insert(Clipboard::new(None).await?)),
        }
    }

    /// `None` if the contents have to be read
    async fn cached_hash(&mut self) -> Result<Option<Option<u64>>, AccessError> {
        let change = self.open().await?.change();
        let last = self.last.filter(|&(last, _)| change == Some(last));
        Ok(last.map(|(_, hash)| hash))
    }

    async fn hash(&mut self) -> Result<Option<u64>, AccessError> {
        match self.cached_hash().await? {
            Some(hash) => Ok(hash),
            None => Ok(self.read().await?.as_deref().map(hash)),
        }
    }

    async fn read(&mut self) -> Result<Option<String>, AccessError> {
        #[cfg(test)]
        {
            self.reads += 1;
        }
        self.last = None;
        let clipboard = self.open().await?;
        // before reading, so that a change in between is noticed the next time
        let change = clipboard.change();
        let text = match clipboard.read().await {
            Ok(text) => text.filter(|t| !t.is_empty()),
            Err(e @ ClipboardError::TooLarge) => {
                log::info!("the clipboard is not shared: {e}");
                None
            }
            Err(e) => return Err(e.into()),
        };
        self.last = change.map(|change| (change, text.as_deref().map(hash)));
        Ok(text)
    }

    async fn write(&mut self, text: String) -> Result<(), AccessError> {
        self.last = None;
        let hash = hash(&text);
        let clipboard = self.open().await?;
        clipboard.write(text).await?;
        self.last = clipboard.change().map(|change| (change, Some(hash)));
        Ok(())
    }
}

enum Command {
    Enter,
    Leave,
    Event(ProtoEvent),
    Part(ClipboardPart),
}

/// Shares the clipboard over one connection, until all clones are dropped.
#[derive(Clone)]
pub(crate) struct ClipboardPeer(mpsc::UnboundedSender<Command>);

impl ClipboardPeer {
    pub(crate) fn new(conn: DtlsConn, addr: SocketAddr, clipboard: SharedClipboard) -> Self {
        let (commands_tx, commands) = mpsc::unbounded_channel();
        let task = PeerTask {
            conn,
            addr,
            clipboard,
            sender: Default::default(),
            receiver: Default::default(),
            known: None,
            last_request: 0,
            unanswered: None,
            answered_request: None,
        };
        spawn_local(task.run(commands));
        Self(commands_tx)
    }

    /// The other device was entered: sends the clipboard, if it changed.
    pub(crate) fn enter(&self) {
        self.send(Command::Enter);
    }

    /// The other device was left: asks for what was copied there since entering it.
    pub(crate) fn leave(&self) {
        self.send(Command::Leave);
    }

    /// Must be called for events about the clipboard. Others are ignored.
    pub(crate) fn handle_event(&self, event: ProtoEvent) {
        self.send(Command::Event(event));
    }

    pub(crate) fn handle_part(&self, part: ClipboardPart) {
        self.send(Command::Part(part));
    }

    fn send(&self, command: Command) {
        // only fails while terminating
        let _ = self.0.send(command);
    }
}

struct Request {
    action: ClipboardAction,
    attempts: u32,
}

struct PeerTask {
    conn: DtlsConn,
    addr: SocketAddr,
    clipboard: SharedClipboard,
    sender: ClipboardSender,
    receiver: ClipboardReceiver,
    /// Hash of the last text that does not have to be sent, as both devices had
    /// it or it was there before this device was entered.
    known: Option<u64>,
    /// id of the last request sent
    last_request: u32,
    unanswered: Option<Request>,
    /// id of the last request received
    answered_request: Option<u32>,
}

impl PeerTask {
    async fn run(mut self, mut commands: mpsc::UnboundedReceiver<Command>) {
        let mut retry_at = Instant::now();
        loop {
            let was_waiting = self.is_waiting();
            tokio::select! {
                command = commands.recv() => match command {
                    Some(command) => self.handle(command).await,
                    None => return,
                },
                _ = tokio::time::sleep_until(retry_at), if was_waiting => {
                    self.send_request();
                    self.send_parts();
                    retry_at = Instant::now() + CLIPBOARD_RETRY_DELAY;
                }
            }
            if !was_waiting {
                retry_at = Instant::now() + CLIPBOARD_RETRY_DELAY;
            }
        }
    }

    /// whether something has to be repeated until there is a response
    fn is_waiting(&self) -> bool {
        self.sender.is_sending() || self.unanswered.is_some()
    }

    async fn handle(&mut self, command: Command) {
        match command {
            Command::Enter => {
                // before the text, which replaces what was there
                self.request(ClipboardAction::Remember);
                self.share().await;
            }
            Command::Leave => self.request(ClipboardAction::Send),
            Command::Event(ProtoEvent::ClipboardRequest { id, action }) => {
                self.send(ProtoEvent::ClipboardRequestAck { id });
                // repeated, as the response was lost
                if self.answered_request.replace(id) == Some(id) {
                    return;
                }
                match action {
                    ClipboardAction::Remember => {
                        self.known = self.clipboard.hash().await.unwrap_or_else(|e| {
                            log::warn!("could not read the clipboard: {e}");
                            None
                        })
                    }
                    ClipboardAction::Send => self.share().await,
                }
            }
            Command::Event(ProtoEvent::ClipboardRequestAck { id }) => {
                if id == self.last_request {
                    self.unanswered = None;
                }
            }
            Command::Event(event) => self.sender.handle_ack(event),
            Command::Part(part) => self.receive(part).await,
        }
    }

    /// sends the text in the clipboard, unless it is already known
    async fn share(&mut self) {
        let text = match self.clipboard.read_unless(self.known).await {
            Ok(Some(text)) => text,
            Ok(None) => return,
            Err(e) => return log::warn!("the clipboard is not shared with {}: {e}", self.addr),
        };
        let hash = hash(&text);
        log::debug!("sending {} bytes of text to {}", text.len(), self.addr);
        match self.sender.set_text(text) {
            Ok(()) => {
                self.known = Some(hash);
                self.send_parts();
            }
            Err(e) => log::warn!("the clipboard is not shared with {}: {e}", self.addr),
        }
    }

    async fn receive(&mut self, part: ClipboardPart) {
        let (ack, text) = self.receiver.insert(part);
        if let Some(ack) = ack {
            self.send(ack);
        }
        let text = match text {
            Some(Ok(text)) => text,
            Some(Err(e)) => return log::warn!("ignoring clipboard of {}: {e}", self.addr),
            None => return,
        };
        log::debug!("received {} bytes of text from {}", text.len(), self.addr);
        let hash = hash(&text);
        match self.clipboard.write(text).await {
            Ok(()) => self.known = Some(hash),
            Err(e) => log::warn!("could not copy the text from {}: {e}", self.addr),
        }
    }

    fn request(&mut self, action: ClipboardAction) {
        self.last_request = self.last_request.wrapping_add(1);
        self.unanswered = Some(Request {
            action,
            attempts: 0,
        });
        self.send_request();
    }

    /// sends the last request (again) if there was no response
    fn send_request(&mut self) {
        let Some(request) = &mut self.unanswered else {
            return;
        };
        if request.attempts >= MAX_REQUEST_ATTEMPTS {
            log::debug!("{} did not respond, it may be too old", self.addr);
            self.unanswered = None;
            return;
        }
        request.attempts += 1;
        let event = ProtoEvent::ClipboardRequest {
            id: self.last_request,
            action: request.action,
        };
        self.send(event);
    }

    /// sends the parts of the text without a response (again)
    fn send_parts(&mut self) {
        if !self.sender.is_sending() {
            return;
        }
        for message in self.sender.next_messages() {
            // a broken connection is noticed by the ping
            let _ = self.conn.send(&message);
        }
        if !self.sender.is_sending() {
            log::debug!("{} did not receive the clipboard", self.addr);
            // try again the next time
            self.known = None;
        }
    }

    fn send(&self, event: ProtoEvent) {
        log::trace!("{event} >->->->->- {}", self.addr);
        let (buf, len): ([u8; MAX_EVENT_SIZE], usize) = event.into();
        // a broken connection is noticed by the ping
        let _ = self.conn.send(&buf[..len]);
    }
}

/// to not keep the text itself
fn hash(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        dtls::{self, DtlsListener, DtlsReceiver},
        listen::decode_event,
    };
    use dimpl::certificate::generate_self_signed_certificate;
    use input_clipboard::BackendKind;
    use std::{cell::Cell, future::Future, time::Duration};

    async fn clipboard(text: &str) -> SharedClipboard {
        let mut clipboard = Clipboard::new(Some(BackendKind::Dummy)).await.unwrap();
        clipboard.write(text.into()).await.unwrap();
        SharedClipboard(Rc::new(Mutex::new(Cached {
            clipboard: Some(clipboard),
            ..Default::default()
        })))
    }

    async fn text(clipboard: &SharedClipboard) -> String {
        let mut cached = clipboard.0.lock().await;
        let clipboard = cached.open().await.unwrap();
        clipboard.read().await.unwrap().unwrap_or_default()
    }

    /// waits until everything was sent, including what is repeated
    async fn settle() {
        tokio::time::sleep(CLIPBOARD_RETRY_DELAY + Duration::from_millis(100)).await;
    }

    /// Passes on what is received, except for the messages to be lost.
    fn receive(peer: ClipboardPeer, mut receiver: DtlsReceiver, lose: Rc<Cell<usize>>) {
        spawn_local(async move {
            while let Some(message) = receiver.recv().await {
                if lose.get() > 0 {
                    lose.set(lose.get() - 1);
                    continue;
                }
                match ClipboardPart::decode(&message) {
                    Some(part) => peer.handle_part(part.unwrap()),
                    None => peer.handle_event(decode_event(&message).unwrap()),
                }
            }
        });
    }

    struct Setup {
        local: SharedClipboard,
        remote: SharedClipboard,
        peer: ClipboardPeer,
        /// how many of the next messages to the remote device are lost
        lose: Rc<Cell<usize>>,
        _remote_peer: ClipboardPeer,
    }

    async fn setup(local: &str, remote: &str) -> Setup {
        let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        drop(socket);
        let certificate = || generate_self_signed_certificate().unwrap();
        let mut listener = DtlsListener::bind(addr, certificate(), Rc::new(|_| true))
            .await
            .unwrap();
        let (client, (client_addr, server)) = tokio::join!(
            dtls::connect(addr, certificate(), Rc::new(|_| true)),
            listener.accept()
        );
        let (client, client_rx) = client.ok().unwrap();
        let (server, server_rx) = server.ok().unwrap();
        let (local, remote) = (clipboard(local).await, clipboard(remote).await);
        let peer = ClipboardPeer::new(client, addr, local.clone());
        let remote_peer = ClipboardPeer::new(server, client_addr, remote.clone());
        let lose = Rc::new(Cell::new(0));
        receive(peer.clone(), client_rx, Default::default());
        receive(remote_peer.clone(), server_rx, lose.clone());
        Setup {
            local,
            remote,
            peer,
            lose,
            _remote_peer: remote_peer,
        }
    }

    fn run(test: impl Future<Output = ()>) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        tokio::task::LocalSet::new().block_on(&runtime, test);
    }

    #[test]
    fn text_is_shared_in_both_directions() {
        run(async {
            let s = setup("local", "remote").await;
            s.peer.enter();
            settle().await;
            assert_eq!(text(&s.remote).await, "local");
            s.remote.write("copied there".into()).await.unwrap();
            s.peer.leave();
            settle().await;
            assert_eq!(text(&s.local).await, "copied there");
        });
    }

    #[test]
    fn only_changes_are_sent() {
        run(async {
            let s = setup("local", "remote").await;
            s.peer.enter();
            settle().await;
            s.peer.leave();
            settle().await;
            // copied on the other device while it is not controlled
            s.remote.write("other user".into()).await.unwrap();
            s.peer.enter();
            settle().await;
            assert_eq!(text(&s.remote).await, "other user");
            s.peer.leave();
            settle().await;
            assert_eq!(text(&s.local).await, "local");
        });
    }

    /// e.g. an image or a password
    #[test]
    fn contents_that_are_not_shared_are_not_replaced_by_old_ones() {
        run(async {
            let s = setup("", "old").await;
            s.peer.enter();
            settle().await;
            assert_eq!(text(&s.remote).await, "old");
            s.peer.leave();
            settle().await;
            assert_eq!(text(&s.local).await, "");
        });
    }

    #[test]
    fn unchanged_contents_are_not_read_again() {
        run(async {
            let s = setup("local", "remote").await;
            for _ in 0..3 {
                s.peer.enter();
                settle().await;
                s.peer.leave();
                settle().await;
            }
            // what was received does not have to be read
            assert_eq!(s.remote.0.lock().await.reads, 1);
            assert_eq!(s.local.0.lock().await.reads, 1);

            // anything copied is noticed, also if it can't be shared
            for (text, reads) in [("new", 2), ("", 3)] {
                let mut cached = s.local.0.lock().await;
                let clipboard = cached.open().await.unwrap();
                clipboard.write(text.into()).await.unwrap();
                drop(cached);
                for _ in 0..2 {
                    s.peer.enter();
                    settle().await;
                }
                assert_eq!(s.local.0.lock().await.reads, reads);
            }
            assert_eq!(text(&s.remote).await, "new");
        });
    }

    #[test]
    fn lost_messages_are_repeated() {
        run(async {
            let large = "a".repeat(MAX_CLIPBOARD_SIZE);
            let s = setup(&large, "remote").await;
            // the request and some of the parts
            s.lose.set(10);
            s.peer.enter();
            settle().await;
            assert!(text(&s.remote).await == large);
            s.remote.write("copied there".into()).await.unwrap();
            s.lose.set(1);
            s.peer.leave();
            settle().await;
            assert_eq!(text(&s.local).await, "copied there");
        });
    }

    #[test]
    fn texts_that_were_not_received_are_sent_again() {
        run(async {
            let s = setup("local", "remote").await;
            s.lose.set(usize::MAX);
            s.peer.enter();
            tokio::time::sleep(CLIPBOARD_RETRY_DELAY * 7).await;
            s.lose.set(0);
            assert_eq!(text(&s.remote).await, "remote");
            s.peer.enter();
            settle().await;
            assert_eq!(text(&s.remote).await, "local");
        });
    }
}
