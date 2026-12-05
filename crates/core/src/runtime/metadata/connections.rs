//! The connections the metadata endpoint holds open: how many from each pod
//! network, and how long one may sit idle.

use std::{
    collections::HashMap,
    future::Future as _,
    io,
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use axum::serve::Listener;
use ipnet::Ipv6Net;
use parking_lot::Mutex;
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
    time::{Instant, Sleep},
};

use super::Peer;

/// How many connections the endpoint holds open from one pod network. A pod
/// asks for a session and then a token at a time, so none asking as it
/// should comes near it.
const PER_NETWORK: usize = 64;

/// How long a connection may go with nothing sent either way: longer than
/// the endpoint takes to answer any request, the wait on Canopy included.
const IDLE: Duration = Duration::from_secs(30);

/// The endpoint's listener, which holds at most a bounded number of
/// connections open from each pod network, closing any beyond them at once,
/// and closes a connection left idle.
// spec: META#callers
pub struct Bounded {
    listener: TcpListener,
    open: Arc<Mutex<HashMap<Ipv6Net, usize>>>,
    per_network: usize,
    idle: Duration,
}

impl Bounded {
    pub fn new(listener: TcpListener) -> Self {
        Self::with_limits(listener, PER_NETWORK, IDLE)
    }

    fn with_limits(listener: TcpListener, per_network: usize, idle: Duration) -> Self {
        Self {
            listener,
            open: Arc::default(),
            per_network,
            idle,
        }
    }

    /// A place for a connection from `network`, unless as many as the bound
    /// allows are open from it.
    fn take_place(&self, network: Ipv6Net) -> Option<Place> {
        let mut open = self.open.lock();
        let count = open.entry(network).or_default();
        if *count >= self.per_network {
            return None;
        }
        *count += 1;
        Some(Place {
            open: Arc::clone(&self.open),
            network,
        })
    }
}

impl Listener for Bounded {
    type Io = Connection;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Connection, SocketAddr) {
        loop {
            let (stream, addr) = Listener::accept(&mut self.listener).await;
            let network = Peer::of(addr).network;
            // spec: META#callers
            match self.take_place(network) {
                Some(place) => return (Connection::new(stream, place, self.idle), addr),
                None => tracing::debug!(
                    %network,
                    "closing a metadata endpoint connection beyond the bound for its pod network"
                ),
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }
}

/// A connection's place in the count of those open from its pod network,
/// given up when the connection closes.
struct Place {
    open: Arc<Mutex<HashMap<Ipv6Net, usize>>>,
    network: Ipv6Net,
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut open = self.open.lock();
        if let Some(count) = open.get_mut(&self.network) {
            *count -= 1;
            if *count == 0 {
                open.remove(&self.network);
            }
        }
    }
}

/// An accepted connection, which fails once nothing has been sent over it
/// either way for its idle time.
pub struct Connection {
    stream: TcpStream,
    _place: Place,
    idle: Duration,
    deadline: Pin<Box<Sleep>>,
}

impl Connection {
    fn new(stream: TcpStream, place: Place, idle: Duration) -> Self {
        Self {
            stream,
            _place: place,
            idle,
            deadline: Box::pin(tokio::time::sleep(idle)),
        }
    }

    fn sent(&mut self) {
        self.deadline.as_mut().reset(Instant::now() + self.idle);
    }

    /// The answer to an operation that is still waiting: a failure once the
    /// connection has been idle too long.
    // spec: META#callers
    fn waiting<T>(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<T>> {
        match self.deadline.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the connection sat idle too long",
            ))),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl AsyncRead for Connection {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        match Pin::new(&mut this.stream).poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                if buf.filled().len() > before {
                    this.sent();
                }
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Pending => this.waiting(cx),
        }
    }
}

impl AsyncWrite for Connection {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        match Pin::new(&mut this.stream).poll_write(cx, buf) {
            Poll::Ready(Ok(written)) => {
                if written > 0 {
                    this.sent();
                }
                Poll::Ready(Ok(written))
            }
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Pending => this.waiting(cx),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        match Pin::new(&mut this.stream).poll_write_vectored(cx, bufs) {
            Poll::Ready(Ok(written)) => {
                if written > 0 {
                    this.sent();
                }
                Poll::Ready(Ok(written))
            }
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Pending => this.waiting(cx),
        }
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv6Addr;

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::*;

    async fn bounded(per_network: usize, idle: Duration) -> (Bounded, SocketAddr) {
        let listener = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        (Bounded::with_limits(listener, per_network, idle), addr)
    }

    /// Whether the peer of `client` has closed the connection.
    async fn closed(client: &mut TcpStream) -> bool {
        let mut byte = [0];
        matches!(
            tokio::time::timeout(Duration::from_secs(5), client.read(&mut byte)).await,
            Ok(Ok(0) | Err(_))
        )
    }

    // spec: META#callers
    #[tokio::test]
    async fn a_connection_beyond_the_bound_for_its_network_is_closed() {
        let (mut listener, addr) = bounded(2, Duration::from_secs(60)).await;
        let _first = TcpStream::connect(addr).await.unwrap();
        let _second = TcpStream::connect(addr).await.unwrap();
        let mut third = TcpStream::connect(addr).await.unwrap();
        let held = [listener.accept().await, listener.accept().await];

        let accepting = tokio::spawn(async move {
            let next = listener.accept().await;
            (listener, next)
        });
        assert!(
            closed(&mut third).await,
            "the third is closed once accepted"
        );

        drop(held);
        let _fourth = TcpStream::connect(addr).await.unwrap();
        let (_listener, _accepted) = tokio::time::timeout(Duration::from_secs(5), accepting)
            .await
            .expect("a connection closing makes room for another")
            .unwrap();
    }

    // spec: META#callers
    #[tokio::test]
    async fn a_connection_left_idle_fails_and_one_in_use_does_not() {
        let idle = Duration::from_millis(300);
        let (mut listener, addr) = bounded(4, idle).await;

        let _quiet = TcpStream::connect(addr).await.unwrap();
        let (mut quiet, _) = listener.accept().await;
        let mut byte = [0];
        let failed = tokio::time::timeout(Duration::from_secs(5), quiet.read(&mut byte))
            .await
            .expect("an idle connection fails");
        assert_eq!(failed.unwrap_err().kind(), io::ErrorKind::TimedOut);

        let mut busy_client = TcpStream::connect(addr).await.unwrap();
        let (mut busy, _) = listener.accept().await;
        for _ in 0..4 {
            tokio::time::sleep(idle / 2).await;
            busy_client.write_all(b"x").await.unwrap();
            busy.read_exact(&mut byte).await.unwrap();
        }
    }
}
