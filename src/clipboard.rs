//! Shares text, images and files in the clipboard with the other side of a connection.
//!
//! The controlling device decides whether and when, see [`ClipboardPeer::enter`]
//! and [`ClipboardPeer::leave`]. The controlled one only responds.

mod files;

use std::{
    collections::VecDeque,
    hash::{DefaultHasher, Hash, Hasher},
    net::SocketAddr,
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use futures::future::LocalBoxFuture;
use input_clipboard::{Clipboard, ClipboardCreationError, ClipboardError, Content};
use lan_mouse_proto::{
    CLIPBOARD_RETRY_DELAY, ClipboardAction, ClipboardKind, ClipboardPart, ClipboardReceiver,
    ClipboardSender, MAX_CLIPBOARD_SIZE, MAX_EVENT_SIZE, ProtoEvent,
};
use thiserror::Error;
use tokio::{
    sync::{Mutex, mpsc},
    task::{JoinError, spawn_blocking, spawn_local},
    time::{Instant, timeout},
};

use crate::dtls::DtlsConn;
use files::FilesError;

// everything that is read can be sent
const _: () = assert!(input_clipboard::MAX_SIZE == MAX_CLIPBOARD_SIZE);

/// The other side may not answer because it runs an older version.
const MAX_REQUEST_ATTEMPTS: u32 = 5;

/// Files can be on another device, which may not respond.
const FILES_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Error)]
enum AccessError {
    #[error(transparent)]
    Create(#[from] ClipboardCreationError),
    #[error(transparent)]
    Access(#[from] ClipboardError),
    #[error(transparent)]
    Files(#[from] FilesError),
    #[error("the files did not respond within {FILES_TIMEOUT:?}")]
    FilesTimeout,
    #[error("the contents that were received are invalid")]
    Invalid,
    #[error("clipboard task failed: `{0}`")]
    Task(#[from] JoinError),
}

/// The clipboard of this device. It is opened when it is used for the first
/// time, i.e. never if no device shares it.
#[derive(Clone, Default)]
pub(crate) struct SharedClipboard(Rc<Mutex<Cached>>);

impl SharedClipboard {
    /// Hash of what is in the clipboard, `None` if there is nothing to share.
    async fn hash(&self) -> Result<Option<u64>, AccessError> {
        self.0.lock().await.hash().await
    }

    /// Returns the contents and their hash, unless there are none or it is the
    /// given one.
    async fn read_unless(&self, known: Option<u64>) -> Result<Option<(Content, u64)>, AccessError> {
        let mut cached = self.0.lock().await;
        match cached.cached_hash().await? {
            Some(hash) if hash.is_none() || hash == known => Ok(None),
            _ => Ok(cached
                .read()
                .await?
                .filter(|(_, hash)| Some(*hash) != known)),
        }
    }

    /// returns the hash of the contents
    async fn write(&self, content: Content) -> Result<u64, AccessError> {
        let hash = hash(&content).await?;
        let mut cached = self.0.lock().await;
        // keeps e.g. the formatting, which is not sent
        if !matches!(cached.hash().await, Ok(Some(current)) if current == hash) {
            cached.write(content, hash).await?;
        }
        Ok(hash)
    }

    /// where to store files that are received
    async fn files_dir(&self) -> Result<PathBuf, FilesError> {
        match &self.0.lock().await.files_dir {
            Some(dir) => Ok(dir.clone()),
            None => files::default_dir(),
        }
    }
}

/// Avoids reading the contents again if they did not change: macOS may ask for
/// permission, and the app that owns them has to provide them each time.
#[derive(Default)]
struct Cached {
    clipboard: Option<Clipboard>,
    /// [`Clipboard::change`] and the hash of the contents at that time
    last: Option<(u64, Option<u64>)>,
    /// for tests, otherwise [`files::default_dir`]
    files_dir: Option<PathBuf>,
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
            None => Ok(self.read().await?.map(|(_, hash)| hash)),
        }
    }

    /// returns the contents and their hash
    async fn read(&mut self) -> Result<Option<(Content, u64)>, AccessError> {
        #[cfg(test)]
        {
            self.reads += 1;
        }
        self.last = None;
        let clipboard = self.open().await?;
        // before reading, so that a change in between is noticed the next time
        let change = clipboard.change();
        let content = match clipboard.read().await {
            Ok(content) => content.filter(|c| c.size() > 0),
            Err(e @ ClipboardError::TooLarge) => {
                log::info!("the clipboard is not shared: {e}");
                None
            }
            Err(e) => return Err(e.into()),
        };
        let content = match content {
            Some(content) => match hash(&content).await {
                Ok(hash) => Some((content, hash)),
                Err(AccessError::Files(e)) => {
                    log::info!("the clipboard is not shared: {e}");
                    None
                }
                Err(e) => return Err(e),
            },
            None => None,
        };
        self.last = change.map(|change| (change, content.as_ref().map(|(_, hash)| *hash)));
        Ok(content)
    }

    async fn write(&mut self, content: Content, hash: u64) -> Result<(), AccessError> {
        self.last = None;
        let clipboard = self.open().await?;
        clipboard.write(content).await?;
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
            jobs: Default::default(),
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

/// Something that uses the clipboard of this device.
enum Job {
    /// see [`ClipboardAction::Remember`]
    Remember,
    /// see [`ClipboardAction::Send`]
    Share,
    /// what was received
    Write(ClipboardKind, Vec<u8>),
}

enum JobResult {
    /// these contents are on both devices, or don't have to be sent
    Known(Option<u64>),
    Send {
        kind: ClipboardKind,
        bytes: Vec<u8>,
        hash: u64,
    },
    Nothing,
}

impl Job {
    async fn run(self, clipboard: SharedClipboard, known: Option<u64>) -> JobResult {
        let result = match self {
            Job::Remember => clipboard.hash().await.map(JobResult::Known),
            Job::Share => share(clipboard, known).await,
            Job::Write(kind, bytes) => receive(clipboard, kind, bytes)
                .await
                .map(|hash| JobResult::Known(Some(hash))),
        };
        result.unwrap_or_else(|e| {
            log::warn!("could not share the clipboard: {e}");
            JobResult::Nothing
        })
    }
}

async fn share(clipboard: SharedClipboard, known: Option<u64>) -> Result<JobResult, AccessError> {
    let Some((content, hash)) = clipboard.read_unless(known).await? else {
        return Ok(JobResult::Nothing);
    };
    let (kind, bytes) = match content {
        Content::Text(text) => (ClipboardKind::Text, text.into_bytes()),
        Content::Png(png) => (ClipboardKind::Png, png),
        Content::Files(paths) => {
            let bytes = spawn_blocking(move || files::pack(&paths)).await??;
            (ClipboardKind::Files, bytes)
        }
    };
    Ok(JobResult::Send { kind, bytes, hash })
}

/// returns the hash of what is in the clipboard afterwards
async fn receive(
    clipboard: SharedClipboard,
    kind: ClipboardKind,
    bytes: Vec<u8>,
) -> Result<u64, AccessError> {
    let content = match kind {
        ClipboardKind::Text => Content::text(bytes),
        ClipboardKind::Png => Content::png(bytes),
        ClipboardKind::Files => {
            let dir = clipboard.files_dir().await?;
            let paths = spawn_blocking(move || files::unpack(&bytes, &dir)).await??;
            Some(Content::Files(paths))
        }
    };
    clipboard.write(content.ok_or(AccessError::Invalid)?).await
}

struct PeerTask {
    conn: DtlsConn,
    addr: SocketAddr,
    clipboard: SharedClipboard,
    sender: ClipboardSender,
    receiver: ClipboardReceiver,
    /// Hash of the last contents that don't have to be sent, as both devices had
    /// them or they were there before this device was entered.
    known: Option<u64>,
    /// Run one after the other. Accessing the clipboard can take some time, and
    /// messages still have to be answered in the meantime.
    jobs: VecDeque<Job>,
    /// id of the last request sent
    last_request: u32,
    unanswered: Option<Request>,
    /// id of the last request received
    answered_request: Option<u32>,
}

impl PeerTask {
    async fn run(mut self, mut commands: mpsc::UnboundedReceiver<Command>) {
        let mut retry_at = Instant::now();
        let mut running: Option<LocalBoxFuture<'static, JobResult>> = None;
        loop {
            if running.is_none() {
                running = self.jobs.pop_front().map(|job| {
                    let job = job.run(self.clipboard.clone(), self.known);
                    Box::pin(job) as LocalBoxFuture<_>
                });
            }
            let was_waiting = self.is_waiting();
            tokio::select! {
                command = commands.recv() => match command {
                    Some(command) => self.handle(command),
                    None => return,
                },
                result = async { running.as_mut().expect("job").await }, if running.is_some() => {
                    running = None;
                    self.finish_job(result);
                }
                _ = tokio::time::sleep_until(retry_at), if was_waiting => {
                    self.handle_timeout();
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

    fn handle(&mut self, command: Command) {
        match command {
            Command::Enter => {
                // before the contents, which replace what was there
                self.request(ClipboardAction::Remember);
                self.jobs.push_back(Job::Share);
            }
            Command::Leave => self.request(ClipboardAction::Send),
            Command::Event(ProtoEvent::ClipboardRequest { id, action }) => {
                self.send(ProtoEvent::ClipboardRequestAck { id });
                // otherwise repeated, as the response was lost
                if self.answered_request.replace(id) != Some(id) {
                    self.jobs.push_back(match action {
                        ClipboardAction::Remember => Job::Remember,
                        ClipboardAction::Send => Job::Share,
                    });
                }
            }
            Command::Event(ProtoEvent::ClipboardRequestAck { id }) => {
                if id == self.last_request {
                    self.unanswered = None;
                }
            }
            Command::Event(event) => {
                let messages = self.sender.handle_ack(event);
                self.send_parts(messages);
            }
            Command::Part(part) => self.receive(part),
        }
    }

    fn finish_job(&mut self, result: JobResult) {
        let (kind, bytes, hash) = match result {
            JobResult::Known(hash) => return self.known = hash,
            JobResult::Nothing => return,
            JobResult::Send { kind, bytes, hash } => (kind, bytes, hash),
        };
        log::debug!("sending {kind:?} ({} bytes) to {}", bytes.len(), self.addr);
        self.known = Some(hash);
        match self.sender.start(kind, bytes) {
            Ok(messages) => self.send_parts(messages),
            Err(e) => log::warn!("the clipboard is not shared with {}: {e}", self.addr),
        }
    }

    fn receive(&mut self, part: ClipboardPart) {
        let (ack, contents) = self.receiver.insert(part);
        if let Some(ack) = ack {
            self.send(ack);
        }
        if let Some((kind, bytes)) = contents {
            let size = bytes.len();
            log::debug!("received {kind:?} ({size} bytes) from {}", self.addr);
            self.jobs.push_back(Job::Write(kind, bytes));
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

    fn handle_timeout(&mut self) {
        self.send_request();
        if self.sender.is_sending() {
            let messages = self.sender.handle_timeout();
            self.send_parts(messages);
            if !self.sender.is_sending() {
                log::debug!("{} did not receive the clipboard", self.addr);
                // try again the next time
                self.known = None;
            }
        }
    }

    fn send_parts(&self, messages: Vec<Vec<u8>>) {
        for message in messages {
            // a broken connection is noticed by the ping
            let _ = self.conn.send(&message);
        }
    }

    fn send(&self, event: ProtoEvent) {
        log::trace!("{event} >->->->->- {}", self.addr);
        let (buf, len): ([u8; MAX_EVENT_SIZE], usize) = event.into();
        // a broken connection is noticed by the ping
        let _ = self.conn.send(&buf[..len]);
    }
}

/// To not keep the contents themselves. Fails if they are files that can't be shared.
async fn hash(content: &Content) -> Result<u64, AccessError> {
    let mut hasher = DefaultHasher::new();
    match content {
        Content::Text(text) => text.hash(&mut hasher),
        Content::Png(png) => png.hash(&mut hasher),
        Content::Files(paths) => {
            let paths = paths.clone();
            let fingerprint = spawn_blocking(move || files::fingerprint(&paths));
            let fingerprint = timeout(FILES_TIMEOUT, fingerprint).await;
            return Ok(fingerprint.map_err(|_| AccessError::FilesTimeout)???);
        }
    }
    Ok(hasher.finish())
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
    use std::{cell::Cell, fs, future::Future};

    async fn clipboard(text: &str) -> SharedClipboard {
        let mut clipboard = Clipboard::new(Some(BackendKind::Dummy)).await.unwrap();
        clipboard.write(Content::Text(text.into())).await.unwrap();
        SharedClipboard(Rc::new(Mutex::new(Cached {
            clipboard: Some(clipboard),
            ..Default::default()
        })))
    }

    async fn text(clipboard: &SharedClipboard) -> String {
        let mut cached = clipboard.0.lock().await;
        let clipboard = cached.open().await.unwrap();
        match clipboard.read().await.unwrap() {
            Some(Content::Text(text)) => text,
            content => panic!("no text: {content:?}"),
        }
    }

    /// waits until everything was sent, including what is repeated
    async fn settle() {
        tokio::time::sleep(CLIPBOARD_RETRY_DELAY + Duration::from_millis(100)).await;
    }

    async fn settle_after(duration: Duration) {
        tokio::time::sleep(duration).await;
    }

    /// Passes on what is received, except for the messages to be lost.
    fn receive(peer: ClipboardPeer, mut receiver: DtlsReceiver, lose: Rc<Cell<usize>>) {
        spawn_local(async move {
            while let Some(message) = receiver.recv().await {
                if matches!(decode_event(&message), Ok(ProtoEvent::Ping)) {
                    continue;
                }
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

    /// like the daemon, as silent connections are closed
    fn keep_alive(conn: DtlsConn) {
        spawn_local(async move {
            let (buf, len): ([u8; MAX_EVENT_SIZE], usize) = ProtoEvent::Ping.into();
            while conn.send(&buf[..len]).is_ok() {
                tokio::time::sleep(CLIPBOARD_RETRY_DELAY).await;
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
        keep_alive(client.clone());
        keep_alive(server.clone());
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
            s.remote
                .write(Content::Text("copied there".into()))
                .await
                .unwrap();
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
            s.remote
                .write(Content::Text("other user".into()))
                .await
                .unwrap();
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
                let content = Content::Text(text.into());
                clipboard.write(content).await.unwrap();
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
            let large = "a".repeat(1024 * 1024);
            let s = setup(&large, "remote").await;
            // the request and some of the parts
            s.lose.set(10);
            s.peer.enter();
            settle_after(Duration::from_secs(2)).await;
            assert!(text(&s.remote).await == large);
            s.remote
                .write(Content::Text("copied there".into()))
                .await
                .unwrap();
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

    #[test]
    fn images_are_shared() {
        run(async {
            let s = setup("local", "remote").await;
            let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
            png.resize(1024 * 1024, 1);
            let image = Content::png(png).unwrap();
            s.local.write(image.clone()).await.unwrap();
            s.peer.enter();
            settle_after(Duration::from_secs(2)).await;
            let received = s.remote.0.lock().await.read().await.unwrap();
            assert!(received.map(|(content, _)| content) == Some(image));
        });
    }

    /// e.g. while an app encodes a large image
    #[test]
    fn slow_clipboards_do_not_interrupt_the_transfer() {
        run(async {
            let s = setup("local", "remote").await;
            let blocked = s.remote.0.lock().await;
            s.peer.enter();
            // the sender would give up in the meantime without a response
            settle_after(CLIPBOARD_RETRY_DELAY * 7).await;
            drop(blocked);
            settle().await;
            assert_eq!(text(&s.remote).await, "local");
            // remembered before it was received, so there is nothing new
            s.peer.leave();
            settle().await;
            assert_eq!(s.local.0.lock().await.reads, 1);
            assert_eq!(text(&s.local).await, "local");

            let content = Content::Text("copied there".into());
            s.remote.write(content).await.unwrap();
            s.peer.leave();
            settle().await;
            assert_eq!(text(&s.local).await, "copied there");
        });
    }

    #[test]
    fn files_are_shared_in_both_directions() {
        run(async {
            let s = setup("local", "remote").await;
            let dir = tempfile::tempdir().unwrap();
            s.local.0.lock().await.files_dir = Some(dir.path().join("local"));
            s.remote.0.lock().await.files_dir = Some(dir.path().join("remote"));
            let paths = |clipboard: SharedClipboard| async move {
                match clipboard.0.lock().await.read().await.unwrap() {
                    Some((Content::Files(paths), _)) => paths,
                    content => panic!("no files: {content:?}"),
                }
            };
            let file = dir.path().join("a.jpg");
            fs::write(&file, vec![1; 100_000]).unwrap();
            s.local
                .write(Content::Files(vec![file.clone()]))
                .await
                .unwrap();
            s.peer.enter();
            settle_after(Duration::from_secs(1)).await;
            let received = paths(s.remote.clone()).await;
            assert!(received[0].starts_with(dir.path().join("remote")));
            assert_eq!(fs::read(&received[0]).unwrap(), vec![1; 100_000]);

            // not sent back
            s.peer.leave();
            settle().await;
            assert_eq!(paths(s.local.clone()).await, [file]);

            let other = dir.path().join("b");
            fs::write(&other, "b").unwrap();
            s.remote.write(Content::Files(vec![other])).await.unwrap();
            s.peer.leave();
            settle().await;
            let received = paths(s.local.clone()).await;
            assert!(received[0].starts_with(dir.path().join("local")));
            assert_eq!(fs::read(&received[0]).unwrap(), b"b");
        });
    }

    #[test]
    fn folders_are_ignored() {
        run(async {
            let s = setup("local", "remote").await;
            {
                let mut cached = s.local.0.lock().await;
                let clipboard = cached.open().await.unwrap();
                let folder = Content::Files(vec!["/".into()]);
                clipboard.write(folder).await.unwrap();
            }
            for _ in 0..2 {
                s.peer.enter();
                settle().await;
            }
            assert_eq!(text(&s.remote).await, "remote");
            assert_eq!(s.local.0.lock().await.reads, 1);
        });
    }
}
