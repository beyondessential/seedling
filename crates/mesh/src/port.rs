//! The UDP socket that the mesh uses, which stays the same through every node
//! this host has been, and isn't there at all while nobody is to be answered.

use std::{
    fmt,
    io::{self, IoSliceMut},
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket},
    num::NonZeroUsize,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    task::{Context, Poll, Waker},
    time::Duration,
};

use noq::{
    AsyncUdpSocket, Runtime, TokioRuntime, UdpSender,
    udp::{RecvMeta, Transmit},
};
use socket2::{Domain, Protocol, Socket, Type};
use tracing::{info, warn};

/// How long to leave it when the socket gives an error in place of a datagram.
const PAUSE: Duration = Duration::from_secs(1);

/// The mesh port of this host, open or not.
#[derive(Clone)]
pub struct Port(Arc<Shared>);

struct Shared {
    number: u16,
    inner: Mutex<Inner>,
}

struct Inner {
    socket: Option<Box<dyn AsyncUdpSocket>>,
    /// Goes up each time the port is opened or closed.
    opened: u64,
    /// Which node reads from the socket now. One that's still closing would
    /// otherwise take datagrams from the one that follows it.
    reader: u64,
    waker: Option<Waker>,
    /// The senders of everything that has been given the port. Each keeps the
    /// socket open for as long as it has a hold of it.
    senders: Vec<Weak<Mutex<Holding>>>,
}

type Holding = Option<Pin<Box<dyn UdpSender>>>;

impl Port {
    /// A port that isn't open yet. Zero is for a port of the system's choice.
    pub fn new(number: u16) -> Self {
        Self(Arc::new(Shared {
            number,
            inner: Mutex::new(Inner {
                socket: None,
                opened: 0,
                reader: 0,
                waker: None,
                senders: Vec::new(),
            }),
        }))
    }

    /// Begin to listen, if the port isn't open already.
    // spec: MJN#meshes-of-one
    pub fn open(&self) -> io::Result<()> {
        let mut inner = self.0.lock();
        if inner.socket.is_some() {
            return Ok(());
        }
        let socket = TokioRuntime.wrap_udp_socket(bind(self.0.number)?)?;
        info!(address = ?socket.local_addr(), "listening for the mesh");
        inner.socket = Some(socket);
        inner.changed();
        Ok(())
    }

    /// Stop listening.
    pub fn close(&self) {
        let mut inner = self.0.lock();
        if inner.socket.take().is_some() {
            for sender in inner.senders.iter().filter_map(Weak::upgrade) {
                *lock(&sender) = None;
            }
            info!("no longer listening for the mesh");
            inner.changed();
        }
    }

    pub fn number(&self) -> u16 {
        self.0.number
    }

    pub fn is_open(&self) -> bool {
        self.0.lock().socket.is_some()
    }

    /// The port for a node to use, which no earlier one reads from after this.
    pub fn socket(&self) -> Box<dyn AsyncUdpSocket> {
        let mut inner = self.0.lock();
        inner.reader += 1;
        Box::new(Reader {
            shared: self.0.clone(),
            number: inner.reader,
        })
    }
}

impl Inner {
    fn changed(&mut self) {
        self.opened += 1;
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }
}

/// Wherever both are held, the port is locked before any of its senders.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        lock(&self.inner)
    }

    fn unopened(&self) -> SocketAddr {
        (Ipv6Addr::UNSPECIFIED, self.number).into()
    }
}

/// Bind the port for IPv4 and IPv6 at once, or for IPv4 on a machine that has
/// no IPv6.
// spec: MCON#port-reservation
fn bind(number: u16) -> io::Result<UdpSocket> {
    let bound = |domain, address: SocketAddr| {
        let socket = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
        if domain == Domain::IPV6 {
            socket.set_only_v6(false)?;
        }
        // spec: MCON#beacons
        socket.set_broadcast(true)?;
        socket.set_nonblocking(true)?;
        socket.bind(&address.into())?;
        io::Result::Ok(UdpSocket::from(socket))
    };
    let both = bound(Domain::IPV6, (Ipv6Addr::UNSPECIFIED, number).into());
    both.or_else(|error| match error.kind() {
        io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied => Err(error),
        _ => bound(Domain::IPV4, (Ipv4Addr::UNSPECIFIED, number).into()).map_err(|_| error),
    })
}

struct Reader {
    shared: Arc<Shared>,
    number: u64,
}

impl fmt::Debug for Reader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reader")
            .field("number", &self.number)
            .finish_non_exhaustive()
    }
}

impl AsyncUdpSocket for Reader {
    fn create_sender(&self) -> Pin<Box<dyn UdpSender>> {
        let sender = Arc::default();
        let senders = &mut self.shared.lock().senders;
        senders.retain(|sender| sender.strong_count() > 0);
        senders.push(Arc::downgrade(&sender));
        Box::pin(Sender {
            shared: self.shared.clone(),
            opened: 0,
            sender,
        })
    }

    fn poll_recv(
        &mut self,
        cx: &mut Context<'_>,
        buffers: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let mut inner = self.shared.lock();
        if inner.reader != self.number {
            return Poll::Pending;
        }
        let Some(socket) = &mut inner.socket else {
            inner.waker = Some(cx.waker().clone());
            return Poll::Pending;
        };
        match socket.poll_recv(cx, buffers, meta) {
            // An error would end the node for good, and what is wrong with the
            // network now may not be for long.
            Poll::Ready(Err(error)) => {
                warn!("could not receive from the mesh port: {error}");
                let waker = cx.waker().clone();
                tokio::spawn(async move {
                    tokio::time::sleep(PAUSE).await;
                    waker.wake();
                });
                Poll::Pending
            }
            polled => {
                // Closing the port has to wake whoever waits on it.
                inner.waker = Some(cx.waker().clone());
                polled
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        match &self.shared.lock().socket {
            Some(socket) => socket.local_addr(),
            None => Ok(self.shared.unopened()),
        }
    }

    fn max_receive_segments(&self) -> NonZeroUsize {
        // Asked once, for the size of buffers, when the port may not be open.
        const MOST: NonZeroUsize = NonZeroUsize::new(64).unwrap();
        MOST
    }

    fn may_fragment(&self) -> bool {
        match &self.shared.lock().socket {
            Some(socket) => socket.may_fragment(),
            None => false,
        }
    }
}

/// Sends through whatever socket there is at the time.
struct Sender {
    shared: Arc<Shared>,
    opened: u64,
    sender: Arc<Mutex<Holding>>,
}

impl fmt::Debug for Sender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sender")
            .field("opened", &self.opened)
            .finish_non_exhaustive()
    }
}

impl Sender {
    fn refresh(&mut self) {
        let inner = self.shared.lock();
        if self.opened != inner.opened {
            self.opened = inner.opened;
            *lock(&self.sender) = inner.socket.as_ref().map(|socket| socket.create_sender());
        }
    }
}

impl UdpSender for Sender {
    fn poll_send(
        mut self: Pin<&mut Self>,
        transmit: &Transmit<'_>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<()>> {
        self.refresh();
        match &mut *lock(&self.sender) {
            Some(sender) => sender.as_mut().poll_send(transmit, cx),
            // What would have been sent is lost, as anything on a network can be.
            None => Poll::Ready(Ok(())),
        }
    }

    fn max_transmit_segments(&self) -> NonZeroUsize {
        match &*lock(&self.sender) {
            Some(sender) => sender.max_transmit_segments(),
            None => NonZeroUsize::MIN,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::poll_fn;

    use super::*;

    async fn receive(reader: &mut Box<dyn AsyncUdpSocket>) -> Vec<u8> {
        let mut buffer = [0; 2048];
        let mut meta = [RecvMeta::default()];
        poll_fn(|cx| reader.poll_recv(cx, &mut [IoSliceMut::new(&mut buffer)], &mut meta))
            .await
            .unwrap();
        buffer[..meta[0].len].to_vec()
    }

    // spec: MJN#meshes-of-one
    #[tokio::test]
    async fn a_port_can_be_opened_while_a_node_waits_on_it() {
        let port = Port::new(0);
        let mut reader = port.socket();
        assert!(!port.is_open());
        let waiting = tokio::spawn(async move { (receive(&mut reader).await, reader) });
        tokio::time::sleep(Duration::from_millis(50)).await;
        port.open().unwrap();
        let at = port.0.lock().socket.as_ref().unwrap().local_addr().unwrap();
        let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
        sender.send_to(b"hello", ("127.0.0.1", at.port())).unwrap();
        let (got, mut former) = waiting.await.unwrap();
        assert_eq!(got, b"hello");

        // The node before gets nothing once another has the port.
        let mut next = port.socket();
        sender.send_to(b"again", ("127.0.0.1", at.port())).unwrap();
        let ignored = tokio::time::timeout(Duration::from_millis(100), receive(&mut former));
        assert!(ignored.await.is_err());
        assert_eq!(receive(&mut next).await, b"again");

        // Whoever has sent from it doesn't keep it open.
        let mut sending = next.create_sender();
        let transmit = Transmit {
            destination: sender.local_addr().unwrap(),
            ecn: None,
            contents: b"reply",
            segment_size: None,
            src_ip: None,
        };
        poll_fn(|cx| sending.as_mut().poll_send(&transmit, cx))
            .await
            .unwrap();
        port.close();
        assert!(!port.is_open());
        assert!(UdpSocket::bind(("127.0.0.1", at.port())).is_ok());
        poll_fn(|cx| sending.as_mut().poll_send(&transmit, cx))
            .await
            .unwrap();
    }
}
