use futures::{
    Stream, StreamExt, future,
    stream::{self, BoxStream, SelectAll},
};
#[cfg(unix)]
use std::path::PathBuf;
use std::{
    io::ErrorKind,
    pin::Pin,
    task::{Context, Poll},
};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, WriteHalf};
use tokio_stream::wrappers::LinesStream;

#[cfg(unix)]
use tokio::net::UnixListener;
#[cfg(unix)]
use tokio::net::UnixStream;

use crate::{FrontendEvent, FrontendRequest, IpcError, IpcListenerCreationError};

type ConnectionId = u64;

pub struct AsyncFrontendListener {
    #[cfg(unix)]
    listener: UnixListener,
    #[cfg(unix)]
    socket_path: PathBuf,
    /// lines received per connection, `None` once it is closed or failed
    line_streams: SelectAll<BoxStream<'static, (ConnectionId, Option<String>)>>,
    #[cfg(unix)]
    tx_streams: Vec<(ConnectionId, WriteHalf<UnixStream>)>,
    next_id: ConnectionId,
}

impl AsyncFrontendListener {
    pub async fn new() -> Result<Self, IpcListenerCreationError> {
        #[cfg(unix)]
        let (socket_path, listener) = {
            let socket_path = crate::default_socket_path()?;

            log::debug!("remove socket: {socket_path:?}");
            if socket_path.exists() {
                // try to connect to see if some other instance
                // of lan-mouse is already running
                match UnixStream::connect(&socket_path).await {
                    // connected -> lan-mouse is already running
                    Ok(_) => return Err(IpcListenerCreationError::AlreadyRunning),
                    // lan-mouse is not running but a socket was left behind
                    Err(e) => {
                        log::debug!("{socket_path:?}: {e} - removing left behind socket");
                        let _ = std::fs::remove_file(&socket_path);
                    }
                }
            }
            let listener = match UnixListener::bind(&socket_path) {
                Ok(ls) => ls,
                // some other lan-mouse instance has bound the socket in the meantime
                Err(e) if e.kind() == ErrorKind::AddrInUse => {
                    return Err(IpcListenerCreationError::AlreadyRunning);
                }
                Err(e) => return Err(IpcListenerCreationError::Bind(e)),
            };
            (socket_path, listener)
        };

        let adapter = Self {
            listener,
            #[cfg(unix)]
            socket_path,
            line_streams: SelectAll::new(),
            tx_streams: vec![],
            next_id: 0,
        };

        Ok(adapter)
    }

    pub async fn broadcast(&mut self, notify: FrontendEvent) {
        // encode event
        let mut json = serde_json::to_string(&notify).unwrap();
        json.push('\n');

        let mut keep = vec![];
        // TODO do simultaneously
        for (_, tx) in self.tx_streams.iter_mut() {
            // write len + payload
            if tx.write(json.as_bytes()).await.is_err() {
                keep.push(false);
                continue;
            }
            keep.push(true);
        }

        // could not find a better solution because async
        let mut keep = keep.into_iter();
        self.tx_streams.retain(|_| keep.next().unwrap());
    }
}

#[cfg(unix)]
impl Drop for AsyncFrontendListener {
    fn drop(&mut self) {
        log::debug!("remove socket: {:?}", self.socket_path);
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

impl Stream for AsyncFrontendListener {
    type Item = Result<FrontendRequest, IpcError>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        // Has to be polled until it is pending (or empty), otherwise we are not
        // woken up for further requests.
        while let Poll::Ready(Some((id, line))) = self.line_streams.poll_next_unpin(cx) {
            match line {
                Some(l) => {
                    let request = serde_json::from_str(l.as_str()).map_err(|e| e.into());
                    return Poll::Ready(Some(request));
                }
                // drops the connection, which tells the frontend that we read everything
                None => self.tx_streams.retain(|(tx_id, _)| *tx_id != id),
            }
        }
        let mut sync = false;
        while let Poll::Ready(Ok((stream, _))) = self.listener.poll_accept(cx) {
            let (rx, tx) = tokio::io::split(stream);
            let buf_reader = BufReader::new(rx);
            let lines = buf_reader.lines();
            let id = self.next_id;
            self.next_id += 1;
            // A connection that failed keeps returning errors: stop at the first.
            let lines = LinesStream::new(lines)
                .map(Result::ok)
                .take_while(|line| future::ready(line.is_some()))
                .chain(stream::once(future::ready(None)))
                .map(move |line| (id, line));
            self.line_streams.push(lines.boxed());
            self.tx_streams.push((id, tx));
            sync = true;
        }
        if sync {
            Poll::Ready(Some(Ok(FrontendRequest::Sync)))
        } else {
            Poll::Pending
        }
    }
}
