use dimpl::DtlsCertificate;
use futures::{Stream, StreamExt};
use lan_mouse_proto::{ClipboardPart, MAX_EVENT_SIZE, ProtoEvent, ProtocolError};
use local_channel::mpsc::{Receiver, Sender, channel};
use std::{
    collections::HashMap,
    io,
    net::{Ipv4Addr, SocketAddr},
    rc::Rc,
    sync::{Arc, RwLock},
};
use thiserror::Error;
use tokio::{
    sync::Mutex as AsyncMutex,
    task::{JoinHandle, spawn_local},
};

use crate::{
    clipboard::{ClipboardPeer, SharedClipboard},
    crypto,
    dtls::{Authorize, DtlsConn, DtlsError, DtlsListener, DtlsReceiver},
};

#[derive(Error, Debug)]
pub enum ListenerCreationError {
    #[error(transparent)]
    Bind(#[from] io::Error),
}

pub(crate) enum ListenEvent {
    Msg {
        event: ProtoEvent,
        addr: SocketAddr,
    },
    Accept {
        addr: SocketAddr,
        fingerprint: String,
    },
    Rejected {
        fingerprint: String,
    },
    Disconnected {
        addr: SocketAddr,
    },
}

pub(crate) struct LanMouseListener {
    listen_rx: Receiver<ListenEvent>,
    listen_tx: Sender<ListenEvent>,
    listen_task: JoinHandle<()>,
    conns: Rc<AsyncMutex<Vec<(SocketAddr, DtlsConn)>>>,
    authorized_keys: Arc<RwLock<HashMap<String, String>>>,
    request_port_change: Sender<u16>,
    port_changed: Receiver<Result<u16, ListenerCreationError>>,
}

impl LanMouseListener {
    pub(crate) async fn new(
        port: u16,
        cert: DtlsCertificate,
        authorized_keys: Arc<RwLock<HashMap<String, String>>>,
        clipboard: SharedClipboard,
    ) -> Result<Self, ListenerCreationError> {
        let (listen_tx, listen_rx) = channel();
        let (request_port_change, mut request_port_change_rx) = channel();
        let (port_changed_tx, port_changed) = channel();

        let authorize: Authorize = {
            let authorized_keys = authorized_keys.clone();
            Rc::new(move |cert| {
                let fingerprint = crypto::generate_fingerprint(cert);
                let authorized_keys = authorized_keys.read().expect("lock");
                authorized_keys.contains_key(&fingerprint)
            })
        };
        let listen = move |port| {
            let addr = SocketAddr::from((Ipv4Addr::UNSPECIFIED, port));
            DtlsListener::bind(addr, cert.clone(), authorize.clone())
        };
        let mut listener = listen(port).await?;

        let conns: Rc<AsyncMutex<Vec<(SocketAddr, DtlsConn)>>> =
            Rc::new(AsyncMutex::new(Vec::new()));

        let conns_clone = conns.clone();
        let listen_task: JoinHandle<()> = {
            let listen_tx = listen_tx.clone();
            spawn_local(async move {
                loop {
                    tokio::select! {
                        (addr, result) = listener.accept() => match result {
                            Ok((conn, receiver)) => {
                                log::info!("dtls client connected, ip: {addr}");
                                let fingerprint = peer_fingerprint(&conn);
                                let clipboard = ClipboardPeer::new(conn.clone(), addr, clipboard.clone());
                                conns_clone.lock().await.push((addr, conn));
                                listen_tx.send(ListenEvent::Accept { addr, fingerprint }).expect("channel closed");
                                spawn_local(read_loop(conns_clone.clone(), addr, receiver, clipboard, listen_tx.clone()));
                            },
                            Err(DtlsError::Unauthorized { certificate }) => {
                                let fingerprint = crypto::generate_fingerprint(&certificate);
                                listen_tx.send(ListenEvent::Rejected { fingerprint }).expect("channel closed");
                            }
                            Err(e) => log::warn!("accept: {addr}: {e}"),
                        },
                        port = request_port_change_rx.recv() => {
                            let port = port.expect("channel closed");
                            match listen(port).await {
                                Ok(new_listener) => {
                                    listener = new_listener;
                                    port_changed_tx.send(Ok(port)).expect("channel closed");
                                }
                                Err(e) => {
                                    log::warn!("unable to change port: {e}");
                                    port_changed_tx.send(Err(e.into())).expect("channel closed");
                                }
                            };
                        },
                    };
                }
            })
        };

        Ok(Self {
            conns,
            authorized_keys,
            listen_rx,
            listen_tx,
            listen_task,
            port_changed,
            request_port_change,
        })
    }

    pub(crate) fn request_port_change(&mut self, port: u16) {
        self.request_port_change.send(port).expect("channel closed");
    }

    pub(crate) async fn port_changed(&mut self) -> Result<u16, ListenerCreationError> {
        self.port_changed.recv().await.expect("channel closed")
    }

    /// Certificates are only checked when connecting, so connections of devices
    /// that are no longer authorized have to be closed explicitly.
    pub(crate) async fn disconnect_unauthorized(&self) {
        let conns = self.conns.lock().await.clone();
        for (addr, conn) in conns {
            let fingerprint = peer_fingerprint(&conn);
            let authorized = self
                .authorized_keys
                .read()
                .expect("lock")
                .contains_key(&fingerprint);
            if !authorized {
                log::info!("{addr} is no longer authorized, closing connection");
                conn.close().await;
            }
        }
    }

    pub(crate) async fn terminate(&mut self) {
        self.listen_task.abort();
        let conns = self.conns.lock().await;
        for (_, conn) in conns.iter() {
            conn.close().await;
        }
        self.listen_tx.close();
    }

    pub(crate) async fn reply(&self, addr: SocketAddr, event: ProtoEvent) {
        log::trace!("reply {event} >=>=>=>=>=> {addr}");
        let (buf, len): ([u8; MAX_EVENT_SIZE], usize) = event.into();
        let conns = self.conns.lock().await;
        for (a, conn) in conns.iter() {
            if *a == addr {
                let _ = conn.send(&buf[..len]);
            }
        }
    }

    pub(crate) async fn get_certificate_fingerprint(&self, addr: SocketAddr) -> Option<String> {
        let conns = self.conns.lock().await;
        let (_, conn) = conns.iter().find(|(a, _)| *a == addr)?;
        Some(peer_fingerprint(conn))
    }
}

fn peer_fingerprint(conn: &DtlsConn) -> String {
    crypto::generate_fingerprint(conn.peer_certificate())
}

/// Messages of newer versions may be longer.
pub(crate) fn decode_event(message: &[u8]) -> Result<ProtoEvent, ProtocolError> {
    let mut buf = [0u8; MAX_EVENT_SIZE];
    let len = message.len().min(MAX_EVENT_SIZE);
    buf[..len].copy_from_slice(&message[..len]);
    buf.try_into()
}

impl Stream for LanMouseListener {
    type Item = ListenEvent;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.listen_rx.poll_next_unpin(cx)
    }
}

async fn read_loop(
    conns: Rc<AsyncMutex<Vec<(SocketAddr, DtlsConn)>>>,
    addr: SocketAddr,
    mut receiver: DtlsReceiver,
    clipboard: ClipboardPeer,
    dtls_tx: Sender<ListenEvent>,
) {
    while let Some(message) = receiver.recv().await {
        if let Some(part) = ClipboardPart::decode(&message) {
            match part {
                Ok(part) => clipboard.handle_part(part),
                Err(e) => log::debug!("ignoring clipboard of {addr}: {e}"),
            }
            continue;
        }
        match decode_event(&message) {
            Ok(
                event @ (ProtoEvent::ClipboardAck { .. }
                | ProtoEvent::ClipboardRequest { .. }
                | ProtoEvent::ClipboardRequestAck { .. }),
            ) => clipboard.handle_event(event),
            Ok(event) => dtls_tx
                .send(ListenEvent::Msg { event, addr })
                .expect("channel closed"),
            Err(e) => {
                // Skip the malformed/unknown datagram and keep
                // listening. Each DTLS recv returns one full
                // datagram, so a parse error here can't desync a
                // stream; the next call gets a fresh, framed
                // message. This makes the protocol forward-
                // compatible: a peer running a newer Lan Mouse
                // version can introduce additional event types
                // and old peers will simply ignore them rather
                // than dropping the connection.
                log::debug!("ignoring undecodable event from {addr}: {e}");
            }
        }
    }
    log::info!("dtls client disconnected {addr:?}");
    // the channel is already closed when terminating
    let _ = dtls_tx.send(ListenEvent::Disconnected { addr });
    let mut conns = conns.lock().await;
    let index = conns
        .iter()
        .position(|(a, _)| *a == addr)
        .expect("connection not found");
    conns.remove(index);
}
