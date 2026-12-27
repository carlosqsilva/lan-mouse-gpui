//! DTLS connections over UDP.
//!
//! [`dimpl`] only implements the protocol. Here, a task for each connection
//! passes packets between it and the socket.

use std::{
    collections::{HashMap, hash_map::Entry},
    io,
    net::{Ipv4Addr, SocketAddr},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use dimpl::{Config, Dtls, DtlsCertificate, Output, SecurityError};
use thiserror::Error;
use tokio::{
    net::UdpSocket,
    sync::mpsc,
    task::{JoinSet, spawn_local},
};

/// Larger than any packet of a handshake or an event.
const MAX_PACKET_SIZE: usize = 2048;
/// Packets of one connection that wait to be processed, more are dropped.
const MAX_QUEUED_PACKETS: usize = 256;
/// Limits what packets with made-up sender addresses can occupy.
const MAX_CONNECTIONS: usize = 256;
/// The connecting side gives up earlier.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// The connecting side sends a ping every 500 ms. If it disappears without
/// closing the connection, that is only noticed by not receiving anything.
const IDLE_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });

#[derive(Debug, Error)]
pub enum DtlsError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Dtls(#[from] dimpl::Error),
    /// The other side aborted the handshake, e.g. because it does not allow
    /// our certificate.
    #[error("the connection was refused")]
    Refused,
    /// The certificate of the other side is not allowed.
    #[error("the certificate is not authorized")]
    Unauthorized { certificate: Vec<u8> },
    #[error("the connection is closed")]
    Closed,
}

/// Sending half of a connection. All clones belong to the same connection.
#[derive(Clone)]
pub(crate) struct DtlsConn {
    commands: mpsc::UnboundedSender<Command>,
    peer_certificate: Rc<[u8]>,
}

/// Receiving half of a connection.
pub(crate) struct DtlsReceiver(mpsc::UnboundedReceiver<Vec<u8>>);

enum Command {
    Send(Vec<u8>),
    Close,
}

impl DtlsConn {
    pub(crate) fn send(&self, data: &[u8]) -> Result<(), DtlsError> {
        self.commands
            .send(Command::Send(data.to_vec()))
            .map_err(|_| DtlsError::Closed)
    }

    /// Tells the other side and waits until the connection is closed.
    pub(crate) async fn close(&self) {
        let _ = self.commands.send(Command::Close);
        self.commands.closed().await;
    }

    /// DER encoded certificate, the other side has proven to own its key
    pub(crate) fn peer_certificate(&self) -> &[u8] {
        &self.peer_certificate
    }
}

impl DtlsReceiver {
    /// returns `None` once the connection is closed
    pub(crate) async fn recv(&mut self) -> Option<Vec<u8>> {
        self.0.recv().await
    }
}

/// Decides whether to accept a (DER encoded) certificate
pub(crate) type Authorize = Rc<dyn Fn(&[u8]) -> bool>;

fn new_dtls(certificate: DtlsCertificate) -> Result<Dtls, dimpl::Error> {
    let config = Config::builder()
        .require_client_certificate(true)
        // for WebRTC, older versions refuse clients that offer it
        .srtp_profiles(&[])
        .handshake_timeout(HANDSHAKE_TIMEOUT)
        .build()?;
    // Lan Mouse 0.11 and older only support DTLS 1.2
    Ok(Dtls::new_12(Arc::new(config), certificate, Instant::now()))
}

/// Connects to `addr`. Nothing is sent to devices that are not authorized.
pub(crate) async fn connect(
    addr: SocketAddr,
    certificate: DtlsCertificate,
    authorize: Authorize,
) -> Result<(DtlsConn, DtlsReceiver), DtlsError> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    socket.connect(addr).await?;
    let mut dtls = new_dtls(certificate)?;
    dtls.set_active(true);
    Driver::new(dtls, Transport::Connected(socket), authorize)
        .handshake()
        .await
}

pub(crate) struct DtlsListener {
    accepted: mpsc::UnboundedReceiver<Accepted>,
}

pub(crate) type Accepted = (SocketAddr, Result<(DtlsConn, DtlsReceiver), DtlsError>);

impl DtlsListener {
    /// Connections stay open when the listener is dropped.
    pub(crate) async fn bind(
        addr: SocketAddr,
        certificate: DtlsCertificate,
        authorize: Authorize,
    ) -> io::Result<Self> {
        let socket = Rc::new(UdpSocket::bind(addr).await?);
        let (accepted_tx, accepted) = mpsc::unbounded_channel();
        spawn_local(listen(socket, certificate, authorize, accepted_tx));
        Ok(Self { accepted })
    }

    /// Waits for the next handshake to complete or fail.
    pub(crate) async fn accept(&mut self) -> Accepted {
        self.accepted.recv().await.expect("listen task ended")
    }
}

/// Passes the packets of a socket on to the connections that use it.
async fn listen(
    socket: Rc<UdpSocket>,
    certificate: DtlsCertificate,
    authorize: Authorize,
    accepted: mpsc::UnboundedSender<Accepted>,
) {
    let mut connections: HashMap<SocketAddr, mpsc::Sender<Vec<u8>>> = HashMap::new();
    // resolves to the address of a connection once it is closed
    let mut closed = JoinSet::new();
    let mut buf = [0u8; MAX_PACKET_SIZE];
    loop {
        // the listener was dropped and nobody uses the socket anymore
        if accepted.is_closed() && connections.is_empty() {
            return;
        }
        let (len, addr) = tokio::select! {
            packet = socket.recv_from(&mut buf) => match packet {
                Ok(packet) => packet,
                Err(e) => {
                    log::warn!("could not receive: {e}");
                    // don't use all of the CPU if it keeps failing
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
            Some(addr) = closed.join_next() => {
                let addr = addr.expect("join error");
                // unless replaced by a new connection
                if connections.get(&addr).is_some_and(|c| c.is_closed()) {
                    connections.remove(&addr);
                }
                continue;
            }
            _ = accepted.closed(), if !accepted.is_closed() => continue,
        };
        let packet = &buf[..len];
        let count = connections.len();
        let entry = connections.entry(addr);
        if let Entry::Occupied(connection) = &entry {
            match connection.get().try_send(packet.to_vec()) {
                Ok(()) => continue,
                Err(mpsc::error::TrySendError::Full(_)) => {
                    log::debug!("{addr}: too many packets, dropping one");
                    continue;
                }
                // may be the start of a new connection
                Err(mpsc::error::TrySendError::Closed(_)) => {}
            }
        }
        if accepted.is_closed() || !is_client_hello(packet) {
            continue;
        }
        if count >= MAX_CONNECTIONS {
            log::warn!("{addr}: too many connections");
            continue;
        }
        let dtls = match new_dtls(certificate.clone()) {
            Ok(dtls) => dtls,
            Err(e) => {
                log::warn!("{addr}: {e}");
                continue;
            }
        };
        let (packets_tx, packets) = mpsc::channel(MAX_QUEUED_PACKETS);
        packets_tx.try_send(packet.to_vec()).expect("queue is new");
        entry.insert_entry(packets_tx.clone());
        let transport = Transport::Shared {
            socket: socket.clone(),
            addr,
            packets,
        };
        let handshake = Driver::new(dtls, transport, authorize.clone()).handshake();
        let accepted = accepted.clone();
        closed.spawn_local(async move {
            let _ = accepted.send((addr, handshake.await));
            packets_tx.closed().await;
            addr
        });
    }
}

const HANDSHAKE_RECORD: u8 = 22;
const RECORD_HEADER_LEN: usize = 13;
const CLIENT_HELLO: u8 = 1;

/// the first packet of a connection
fn is_client_hello(packet: &[u8]) -> bool {
    packet.first() == Some(&HANDSHAKE_RECORD)
        && packet.get(RECORD_HEADER_LEN) == Some(&CLIENT_HELLO)
}

/// `dimpl` only sends an alert when closing an established connection, but
/// without one the other side would not know that it was refused.
const BAD_CERTIFICATE_ALERT: [u8; RECORD_HEADER_LEN + 2] = [
    21, // alert
    0xfe, 0xfd, // DTLS 1.2
    0, 0, // epoch: not encrypted yet
    0, 0, 1, 0, 0, 0, // sequence number, higher than those of the handshake
    0, 2,  // length
    2,  // fatal
    42, // bad certificate
];

enum Transport {
    /// socket of an outgoing connection
    Connected(UdpSocket),
    /// socket of a listener
    Shared {
        socket: Rc<UdpSocket>,
        addr: SocketAddr,
        packets: mpsc::Receiver<Vec<u8>>,
    },
}

impl Transport {
    async fn send(&self, packet: &[u8]) -> io::Result<()> {
        match self {
            Transport::Connected(socket) => {
                socket.send(packet).await?;
            }
            Transport::Shared { socket, addr, .. } => {
                // The other side reconnects if it does not get any responses.
                if let Err(e) = socket.send_to(packet, addr).await {
                    log::debug!("could not send to {addr}: {e}");
                }
            }
        }
        Ok(())
    }

    /// cancel safe
    async fn recv(&mut self) -> io::Result<Vec<u8>> {
        match self {
            Transport::Connected(socket) => {
                let mut buf = [0u8; MAX_PACKET_SIZE];
                let len = socket.recv(&mut buf).await?;
                Ok(buf[..len].to_vec())
            }
            Transport::Shared { packets, .. } => packets
                .recv()
                .await
                .ok_or_else(|| io::ErrorKind::NotConnected.into()),
        }
    }
}

/// Runs a single connection.
struct Driver {
    dtls: Dtls,
    transport: Transport,
    authorize: Authorize,
    /// for the output of `dtls`
    buf: Vec<u8>,
    /// when `dtls` wants to be called again
    timeout: Instant,
    peer_certificate: Option<Vec<u8>>,
    last_packet: Instant,
    connected: bool,
    received: Vec<Vec<u8>>,
    /// closed by the other side
    closed: bool,
}

impl Driver {
    fn new(dtls: Dtls, transport: Transport, authorize: Authorize) -> Self {
        Self {
            dtls,
            transport,
            authorize,
            buf: vec![0; MAX_PACKET_SIZE],
            timeout: Instant::now(),
            peer_certificate: None,
            last_packet: Instant::now(),
            connected: false,
            received: Vec::new(),
            closed: false,
        }
    }

    /// Connects and continues to run the connection in the background.
    async fn handshake(mut self) -> Result<(DtlsConn, DtlsReceiver), DtlsError> {
        self.dtls.handle_timeout(Instant::now())?;
        self.flush().await?;
        while !self.connected {
            tokio::select! {
                packet = self.transport.recv() => self.handle_packet(&packet?)?,
                _ = tokio::time::sleep_until(self.timeout.into()) => {
                    self.dtls.handle_timeout(Instant::now())?;
                }
            }
            self.flush().await?;
            if self.closed {
                return Err(DtlsError::Refused);
            }
        }
        // `dimpl` requires one, but never treat a missing one as authorized
        let peer_certificate = self
            .peer_certificate
            .take()
            .ok_or(DtlsError::Closed)?
            .into();
        let (commands, commands_rx) = mpsc::unbounded_channel();
        let (data_tx, data) = mpsc::unbounded_channel();
        spawn_local(self.run(commands_rx, data_tx));
        let conn = DtlsConn {
            commands,
            peer_certificate,
        };
        Ok((conn, DtlsReceiver(data)))
    }

    async fn run(
        mut self,
        mut commands: mpsc::UnboundedReceiver<Command>,
        data: mpsc::UnboundedSender<Vec<u8>>,
    ) {
        if let Err(e) = self.process(&mut commands, &data).await {
            log::debug!("connection failed: {e}");
        }
    }

    async fn process(
        &mut self,
        commands: &mut mpsc::UnboundedReceiver<Command>,
        data: &mpsc::UnboundedSender<Vec<u8>>,
    ) -> Result<(), DtlsError> {
        loop {
            for message in self.received.drain(..) {
                // still send if nobody is interested in what is received
                let _ = data.send(message);
            }
            if self.closed {
                return Ok(());
            }
            let incoming = matches!(self.transport, Transport::Shared { .. });
            let idle_timeout = self.last_packet + IDLE_TIMEOUT;
            tokio::select! {
                command = commands.recv() => match command {
                    Some(Command::Send(message)) => {
                        self.dtls.send_application_data(&message)?;
                    }
                    Some(Command::Close) | None => {
                        self.dtls.close()?;
                        return self.flush().await;
                    }
                },
                _ = tokio::time::sleep_until(idle_timeout.into()), if incoming => {
                    log::info!("connection timed out");
                    self.dtls.close()?;
                    return self.flush().await;
                }
                packet = self.transport.recv() => self.handle_packet(&packet?)?,
                _ = tokio::time::sleep_until(self.timeout.into()) => {
                    self.dtls.handle_timeout(Instant::now())?;
                }
            }
            self.flush().await?;
        }
    }

    fn handle_packet(&mut self, packet: &[u8]) -> Result<(), DtlsError> {
        self.last_packet = Instant::now();
        self.dtls.handle_timeout(self.last_packet)?;
        self.dtls.handle_packet(packet).map_err(|e| match e {
            dimpl::Error::SecurityError(SecurityError::FatalAlert { .. }) => DtlsError::Refused,
            e => e.into(),
        })
    }

    /// Handles all pending output of `dtls`.
    async fn flush(&mut self) -> Result<(), DtlsError> {
        loop {
            match self.dtls.poll_output(&mut self.buf) {
                Output::Packet(packet) => self.transport.send(packet).await?,
                Output::BufferTooSmall { needed } => self.buf.resize(needed, 0),
                Output::Timeout(timeout) => {
                    self.timeout = timeout;
                    return Ok(());
                }
                // Always before the packets that complete the handshake, so
                // these are never sent to a device that is not authorized.
                Output::PeerCert(certificate) => {
                    if !(self.authorize)(certificate) {
                        let certificate = certificate.to_vec();
                        self.transport.send(&BAD_CERTIFICATE_ALERT).await?;
                        return Err(DtlsError::Unauthorized { certificate });
                    }
                    self.peer_certificate = Some(certificate.to_vec());
                }
                Output::Connected => self.connected = true,
                Output::ApplicationData(message) => self.received.push(message.to_vec()),
                Output::CloseNotify => self.closed = true,
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listen::decode_event;
    use dimpl::certificate::generate_self_signed_certificate;
    use lan_mouse_proto::{
        CLIPBOARD_RETRY_DELAY, ClipboardKind, ClipboardPart, ClipboardReceiver, ClipboardSender,
        MAX_EVENT_SIZE,
    };
    use std::future::Future;
    use tokio::time::timeout;

    const TIMEOUT: Duration = Duration::from_secs(5);

    fn certificate() -> DtlsCertificate {
        generate_self_signed_certificate().unwrap()
    }

    async fn listener(authorize: Authorize) -> (DtlsListener, SocketAddr, DtlsCertificate) {
        // the listener does not tell its port, so look for a free one
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        drop(socket);
        let cert = certificate();
        let listener = DtlsListener::bind(addr, cert.clone(), authorize);
        (listener.await.unwrap(), addr, cert)
    }

    async fn connected(
        listener: &mut DtlsListener,
        addr: SocketAddr,
        cert: DtlsCertificate,
    ) -> [(DtlsConn, DtlsReceiver); 2] {
        let both =
            async { tokio::join!(connect(addr, cert, Rc::new(|_| true)), listener.accept()) };
        let (client, (_, server)) = timeout(TIMEOUT, both).await.unwrap();
        [client.ok().unwrap(), server.ok().unwrap()]
    }

    async fn recv(receiver: &mut DtlsReceiver) -> Option<Vec<u8>> {
        timeout(TIMEOUT, receiver.recv()).await.unwrap()
    }

    fn run(test: impl Future<Output = ()>) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        tokio::task::LocalSet::new().block_on(&runtime, test);
    }

    #[test]
    fn connections_are_independent() {
        run(async {
            let (mut listener, addr, server_cert) = listener(Rc::new(|_| true)).await;
            let certs = [certificate(), certificate()];
            let [(a, mut a_rx), (sa, mut sa_rx)] =
                connected(&mut listener, addr, certs[0].clone()).await;
            let [(b, mut b_rx), (sb, mut sb_rx)] =
                connected(&mut listener, addr, certs[1].clone()).await;
            assert_eq!(a.peer_certificate(), server_cert.certificate);
            assert_eq!(sa.peer_certificate(), certs[0].certificate);
            assert_eq!(sb.peer_certificate(), certs[1].certificate);

            a.send(b"from a").unwrap();
            b.send(b"from b").unwrap();
            assert_eq!(recv(&mut sa_rx).await.unwrap(), b"from a");
            assert_eq!(recv(&mut sb_rx).await.unwrap(), b"from b");

            // either side can close, the other connection is not affected
            timeout(TIMEOUT, a.close()).await.unwrap();
            assert_eq!(recv(&mut sa_rx).await, None);
            assert_eq!(recv(&mut a_rx).await, None);
            assert!(a.send(b"closed").is_err());
            sb.send(b"to b").unwrap();
            assert_eq!(recv(&mut b_rx).await.unwrap(), b"to b");
            // open connections survive a change of the port
            drop(listener);
            sb.send(b"still open").unwrap();
            assert_eq!(recv(&mut b_rx).await.unwrap(), b"still open");
            timeout(TIMEOUT, sb.close()).await.unwrap();
            assert_eq!(recv(&mut b_rx).await, None);
        });
    }

    #[test]
    fn unauthorized_certificates_are_refused() {
        run(async {
            let allowed = certificate();
            let expected = allowed.certificate.clone();
            let (mut listener, addr, _) = listener(Rc::new(move |c| c == expected)).await;
            let other = certificate();
            let both = async {
                tokio::join!(
                    connect(addr, other.clone(), Rc::new(|_| true)),
                    listener.accept()
                )
            };
            let (client, (_, server)) = timeout(TIMEOUT, both).await.unwrap();
            assert!(matches!(client, Err(DtlsError::Refused)));
            assert!(matches!(
                server,
                Err(DtlsError::Unauthorized { certificate }) if certificate == other.certificate
            ));
            // the listener continues to work
            connected(&mut listener, addr, allowed).await;
        });
    }

    /// Sends contents and other messages at the same time. Returns how long the
    /// slowest of those took to arrive.
    async fn send_clipboard(
        from: &mut (DtlsConn, DtlsReceiver),
        to: &mut (DtlsConn, DtlsReceiver),
        size: usize,
    ) -> Duration {
        let (mut sender, mut receiver) = (ClipboardSender::default(), ClipboardReceiver::default());
        let data = vec![1; size];
        let mut received = None;
        let mut slowest = Duration::ZERO;
        let start = Instant::now();
        let mut messages = sender.start(ClipboardKind::Png, data.clone()).unwrap();
        let mut timeouts = tokio::time::interval(CLIPBOARD_RETRY_DELAY);
        let mut others = tokio::time::interval(Duration::from_millis(5));
        while sender.is_sending() {
            for message in messages.drain(..) {
                from.0.send(&message).unwrap();
            }
            tokio::select! {
                message = to.1.recv() => {
                    let message = message.unwrap();
                    match ClipboardPart::decode(&message) {
                        Some(part) => {
                            let (ack, contents) = receiver.insert(part.unwrap());
                            received = received.or(contents);
                            let (buf, len): ([u8; MAX_EVENT_SIZE], usize) = ack.unwrap().into();
                            to.0.send(&buf[..len]).unwrap();
                        }
                        None => {
                            let sent = u64::from_be_bytes(message[1..].try_into().unwrap());
                            let sent = Duration::from_micros(sent);
                            slowest = slowest.max(start.elapsed().saturating_sub(sent));
                        }
                    }
                }
                message = from.1.recv() => {
                    messages = sender.handle_ack(decode_event(&message.unwrap()).unwrap());
                }
                _ = timeouts.tick() => messages = sender.handle_timeout(),
                _ = others.tick() => {
                    let sent = (start.elapsed().as_micros() as u64).to_be_bytes();
                    from.0.send(&[&[u8::MAX][..], &sent].concat()).unwrap();
                }
            }
        }
        assert!(received == Some((ClipboardKind::Png, data)));
        println!(
            "{size} bytes in {:?}, others at most {slowest:?}",
            start.elapsed()
        );
        slowest
    }

    #[test]
    fn clipboards_do_not_delay_other_messages() {
        run(async {
            let (mut listener, addr, _) = listener(Rc::new(|_| true)).await;
            for client_sends in [true, false] {
                // not reused, as it may still contain messages
                let [mut from, mut to] = connected(&mut listener, addr, certificate()).await;
                if !client_sends {
                    std::mem::swap(&mut from, &mut to);
                }
                let transfer = send_clipboard(&mut from, &mut to, 1024 * 1024);
                let slowest = timeout(TIMEOUT, transfer).await.unwrap();
                // much less than the entire transfer, but computers that run tests can be slow
                assert!(slowest < Duration::from_millis(200), "{slowest:?}");
            }
        });
    }

    #[test]
    fn silent_connections_are_closed() {
        run(async {
            let (mut listener, addr, _) = listener(Rc::new(|_| true)).await;
            let [(client, _client_rx), (_server, mut server_rx)] =
                connected(&mut listener, addr, certificate()).await;
            for _ in 0..4 {
                tokio::time::sleep(IDLE_TIMEOUT / 2).await;
                client.send(b"ping").unwrap();
                assert_eq!(recv(&mut server_rx).await.unwrap(), b"ping");
            }
            assert_eq!(recv(&mut server_rx).await, None);
        });
    }
}
