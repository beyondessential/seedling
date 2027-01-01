use std::{
    fmt,
    io::{self, IoSliceMut},
    net::{IpAddr, SocketAddr},
    num::NonZeroUsize,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, ready},
};

use bytes::Bytes;
use noq::{
    AsyncUdpSocket, UdpSender,
    udp::{EcnCodepoint, RecvMeta, Transmit},
};
use tokio::sync::mpsc;

use super::{
    QUIC_VERSION,
    connection_id::{ConnectionIds, Named, Stray, Whose, named},
    door::{Door, Seat},
    relayed::{Paths, Relayed, RelayedPaths, is_carried, is_relayed},
};
use crate::{
    address::canonical,
    beacon::{Beacon, QUIC_BIT},
};

/// How the port's address is shared with other processes.
pub(super) struct Sharing {
    pub(super) connection_ids: Arc<dyn ConnectionIds>,
    pub(super) strays: Option<mpsc::Sender<Stray>>,
    /// What other processes hand over.
    pub(super) handed: mpsc::Receiver<Stray>,
    /// Whether what comes to the socket is left there for another process.
    pub(super) left: Arc<AtomicBool>,
}

/// A datagram that may be a beacon.
#[derive(Clone)]
pub(crate) struct Arrived {
    pub(crate) sealed: Bytes,
    pub(crate) from: SocketAddr,
    /// The network interface it came in on, where the system says.
    pub(crate) interface: Option<u32>,
}

/// A socket through which `noq` reaches only those it has a connection with, or
/// is turning away one of.
pub(super) struct HiddenSocket {
    socket: Box<dyn AsyncUdpSocket>,
    door: Arc<Door>,
    paths: Arc<Paths>,
    calling: Arc<Calling>,
    sharing: Sharing,
    /// Which of the places that packets come from is read first.
    turn: usize,
    gave_responder: AtomicBool,
}

impl HiddenSocket {
    pub(super) fn new(
        socket: Box<dyn AsyncUdpSocket>,
        door: Arc<Door>,
        paths: Arc<Paths>,
        calling: Arc<Calling>,
        sharing: Sharing,
    ) -> Self {
        Self {
            socket,
            door,
            paths,
            calling,
            sharing,
            turn: 0,
            gave_responder: AtomicBool::new(false),
        }
    }
}

/// Where a packet came from, other than the socket.
struct Source {
    from: SocketAddr,
    to: Option<IpAddr>,
    congestion: Option<EcnCodepoint>,
    /// The node whose path it came over.
    over: Option<Seat>,
}

/// Keep only the datagrams that are wanted, of the several that one read can
/// hold.
fn keep(buffer: &mut [u8], meta: &mut RecvMeta, mut is_wanted: impl FnMut(&[u8]) -> bool) {
    let (mut kept, mut next) = (0, 0);
    while next < meta.len {
        let end = meta.len.min(next + meta.stride.max(1));
        if is_wanted(&buffer[next..end]) {
            buffer.copy_within(next..end, kept);
            kept += end - next;
        }
        next = end;
    }
    meta.len = kept;
}

impl HiddenSocket {
    /// Whether `noq` is to have a packet. One that is for another process is
    /// handed to `pass_on`.
    fn takes(&self, packet: &[u8], over: Option<Seat>, pass_on: impl FnOnce()) -> bool {
        let connection_ids = &self.sharing.connection_ids;
        match named(packet, connection_ids.bytes()) {
            Some(Named::Opening) => self.door.inspect(packet, over),
            Some(Named::Issued(id)) => match connection_ids.whose(id) {
                Whose::Ours => true,
                Whose::Another => {
                    pass_on();
                    false
                }
                Whose::Nobodys => false,
            },
            None => false,
        }
    }

    fn poll_socket(
        &mut self,
        cx: &mut Context<'_>,
        buffers: &mut [IoSliceMut<'_>],
        metas: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        if self.sharing.left.load(Ordering::Relaxed) {
            return Poll::Pending;
        }
        let received = ready!(self.socket.poll_recv(cx, buffers, metas))?;
        for (buffer, meta) in buffers.iter_mut().zip(metas).take(received) {
            let (from, to, congestion) = (meta.addr, meta.dst_ip, meta.ecn);
            // Nothing outside has the address of a path.
            if is_relayed(from) {
                meta.len = 0;
                continue;
            }
            let interface = meta.interface_index;
            keep(buffer, meta, |datagram| {
                if datagram[0] & QUIC_BIT == 0 {
                    // spec: MWIR#beacon-answers
                    if Beacon::LENGTHS.contains(&datagram.len()) {
                        self.door.beacon(&Arrived {
                            sealed: Bytes::copy_from_slice(datagram),
                            from: canonical(from),
                            interface,
                        });
                    }
                    return false;
                }
                self.takes(datagram, None, || {
                    if let Some(strays) = &self.sharing.strays {
                        let _ = strays.try_send(Stray {
                            packet: Bytes::copy_from_slice(datagram),
                            from,
                            to,
                            congestion,
                        });
                    }
                })
            });
        }
        Poll::Ready(Ok(received))
    }

    /// Give `noq` what `next` has, as though it had come to the socket.
    fn fill(
        &mut self,
        buffers: &mut [IoSliceMut<'_>],
        metas: &mut [RecvMeta],
        mut next: impl FnMut(&mut Self) -> Poll<(Source, Bytes)>,
    ) -> Poll<io::Result<usize>> {
        let mut received = 0;
        while received < buffers.len().min(metas.len()) {
            let Poll::Ready((source, packet)) = next(self) else {
                break;
            };
            let Some(buffer) = buffers[received].get_mut(..packet.len()) else {
                continue;
            };
            // What is for another process has either been handed over once
            // already, or came over a path, which means nothing to any other.
            if !self.takes(&packet, source.over, || {}) {
                continue;
            }
            buffer.copy_from_slice(&packet);
            let mut meta = RecvMeta::default();
            meta.addr = source.from;
            meta.dst_ip = source.to;
            meta.ecn = source.congestion;
            meta.len = packet.len();
            meta.stride = packet.len();
            metas[received] = meta;
            received += 1;
        }
        match received {
            0 => Poll::Pending,
            _ => Poll::Ready(Ok(received)),
        }
    }

    // spec: MWIR#relayed-packets
    fn poll_relayed(
        &mut self,
        cx: &mut Context<'_>,
        buffers: &mut [IoSliceMut<'_>],
        metas: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        self.fill(buffers, metas, |socket| {
            let Relayed { seat, from, packet } = ready!(socket.paths.poll_next(cx));
            let source = Source {
                from,
                to: None,
                congestion: None,
                over: Some(seat),
            };
            Poll::Ready((source, packet))
        })
    }

    fn poll_handed(
        &mut self,
        cx: &mut Context<'_>,
        buffers: &mut [IoSliceMut<'_>],
        metas: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        self.fill(buffers, metas, |socket| {
            loop {
                let Some(stray) = ready!(socket.sharing.handed.poll_recv(cx)) else {
                    return Poll::Pending;
                };
                if is_relayed(stray.from) || !is_carried(&stray.packet) {
                    continue;
                }
                let source = Source {
                    from: stray.from,
                    to: stray.to,
                    congestion: stray.congestion,
                    over: None,
                };
                return Poll::Ready((source, stray.packet));
            }
        })
    }
}

impl fmt::Debug for HiddenSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("HiddenSocket").field(&self.socket).finish()
    }
}

impl AsyncUdpSocket for HiddenSocket {
    /// `noq` asks for the endpoint's own sender as it makes the endpoint, and
    /// for one more with each connection. The endpoint's carries only what it
    /// sends to those it has no connection with: version negotiation, retries,
    /// stateless resets, and what says why a first packet was turned away.
    ///
    /// That order doesn't hold after `Endpoint::rebind`, which this crate must
    /// therefore not call.
    // spec: MWIR#packets
    // spec: MWIR#unsent-packets
    // spec: MCON#hiding
    fn create_sender(&self) -> Pin<Box<dyn UdpSender>> {
        let sender = |seat| Sender {
            socket: self.socket.create_sender(),
            relayed: RelayedPaths {
                paths: self.paths.clone(),
                seat,
            },
        };
        if self.gave_responder.swap(true, Ordering::Relaxed) {
            Box::pin(sender(self.calling.seat().unwrap_or_default()))
        } else {
            Box::pin(Responder {
                sender: sender(Seat::default()),
                calling: self.calling.clone(),
            })
        }
    }

    /// The socket, the paths through relays and what other processes hand over
    /// take turns to go first, so that none can keep the others waiting.
    fn poll_recv(
        &mut self,
        cx: &mut Context<'_>,
        buffers: &mut [IoSliceMut<'_>],
        metas: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let sources = [Self::poll_socket, Self::poll_relayed, Self::poll_handed];
        self.turn = (self.turn + 1) % sources.len();
        for nth in 0..sources.len() {
            let read = sources[(self.turn + nth) % sources.len()](self, cx, buffers, metas);
            if read.is_ready() {
                return read;
            }
        }
        Poll::Pending
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    fn max_receive_segments(&self) -> NonZeroUsize {
        self.socket.max_receive_segments()
    }

    fn may_fragment(&self) -> bool {
        self.socket.may_fragment()
    }
}

/// Which node a connection is being opened or accepted for. `noq` asks for the
/// sender of a connection within that call, and doesn't say which it is.
#[derive(Debug, Default)]
pub(super) struct Calling {
    turn: Mutex<()>,
    seat: Mutex<Option<Seat>>,
}

impl Calling {
    pub(super) fn for_node<T>(&self, seat: Seat, call: impl FnOnce() -> T) -> T {
        let _turn = self.turn.lock().unwrap();
        *self.seat.lock().unwrap() = Some(seat);
        let called = call();
        *self.seat.lock().unwrap() = None;
        called
    }

    fn seat(&self) -> Option<Seat> {
        *self.seat.lock().unwrap()
    }
}

/// Sends to the socket, or to the first relay of a path that belongs to the node
/// whose connection it is for.
///
/// `noq` finds a connection by its ID alone, so someone in one mesh could send
/// it a packet of another's over a path of their own, and would otherwise be
/// answered there.
#[derive(Debug)]
struct Sender {
    socket: Pin<Box<dyn UdpSender>>,
    relayed: RelayedPaths,
}

impl UdpSender for Sender {
    fn poll_send(
        mut self: Pin<&mut Self>,
        transmit: &Transmit<'_>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<()>> {
        if !is_relayed(transmit.destination) {
            return self.socket.as_mut().poll_send(transmit, cx);
        }
        // What is for a path that has closed is lost, as it would be on a
        // network.
        if let Some(hop) = self.relayed.hop(transmit.destination) {
            let size = transmit.segment_size.unwrap_or(transmit.contents.len());
            for packet in transmit.contents.chunks(size.max(1)) {
                hop.send(packet);
            }
        }
        Poll::Ready(Ok(()))
    }

    fn max_transmit_segments(&self) -> NonZeroUsize {
        self.socket.max_transmit_segments()
    }
}

/// Sends only what ends a connection as a node takes it up, when its first
/// packet already shows that the two can't work together. That packet was under
/// a stealth secret of the node's, so whoever sent it may be answered.
#[derive(Debug)]
struct Responder {
    sender: Sender,
    calling: Arc<Calling>,
}

/// Whether this is an initial packet, by what of it is not protected.
fn is_initial(packet: &[u8]) -> bool {
    packet.first().is_some_and(|first| first & 0xf0 == 0xc0)
        && packet.get(1..5) == Some(&QUIC_VERSION.to_be_bytes())
}

// spec: MWIR#unsent-packets
impl UdpSender for Responder {
    fn poll_send(
        mut self: Pin<&mut Self>,
        transmit: &Transmit<'_>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<()>> {
        let Some(seat) = self.calling.seat() else {
            return Poll::Ready(Ok(()));
        };
        if !is_initial(transmit.contents) {
            return Poll::Ready(Ok(()));
        }
        self.sender.relayed.seat = seat;
        Pin::new(&mut self.sender).poll_send(transmit, cx)
    }
}

#[cfg(test)]
#[derive(Debug)]
struct Nowhere;

#[cfg(test)]
impl UdpSender for Nowhere {
    fn poll_send(
        self: Pin<&mut Self>,
        _: &Transmit<'_>,
        _: &mut Context<'_>,
    ) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use std::task::Waker;

    use super::{super::connection_id::testing::Marked, *};

    /// Has one read in it, of several datagrams.
    #[derive(Debug)]
    struct Once(Vec<u8>, usize);

    impl AsyncUdpSocket for Once {
        fn create_sender(&self) -> Pin<Box<dyn UdpSender>> {
            Box::pin(Nowhere)
        }

        fn poll_recv(
            &mut self,
            _: &mut Context<'_>,
            buffers: &mut [IoSliceMut<'_>],
            metas: &mut [RecvMeta],
        ) -> Poll<io::Result<usize>> {
            buffers[0][..self.0.len()].copy_from_slice(&self.0);
            metas[0].addr = ([10, 0, 0, 9], 9).into();
            metas[0].dst_ip = Some([10, 0, 0, 1].into());
            metas[0].ecn = Some(EcnCodepoint::Ce);
            metas[0].len = self.0.len();
            metas[0].stride = self.1;
            Poll::Ready(Ok(1))
        }

        fn local_addr(&self) -> io::Result<SocketAddr> {
            Ok(([10, 0, 0, 1], 1).into())
        }
    }

    fn packet(number: u8, id: &[u8], len: usize) -> Vec<u8> {
        let mut packet = [&[0x40][..], id].concat();
        packet.resize(len, number);
        packet
    }

    #[test]
    fn a_read_that_holds_packets_for_two_processes_is_taken_apart() {
        let id = |process| {
            let mut id = [0; 10];
            Marked(process).make(&mut id);
            id
        };
        let mut rubbish = id(0);
        rubbish[0] ^= 1;
        let whole = [
            packet(1, &id(1), 50),
            packet(2, &id(0), 50),
            vec![0; 50],
            packet(3, &rubbish, 50),
            packet(4, &id(1), 50),
            packet(5, &id(0), 30),
        ];
        let (strays, mut passed_on) = mpsc::channel(8);
        let mut socket = HiddenSocket::new(
            Box::new(Once(whole.concat(), 50)),
            Arc::default(),
            Arc::new(Paths::new(false)),
            Arc::default(),
            Sharing {
                connection_ids: Arc::new(Marked(0)),
                strays: Some(strays),
                handed: mpsc::channel(1).1,
                left: Arc::default(),
            },
        );
        let (mut buffer, mut meta) = ([0; 500], [RecvMeta::default()]);
        let read = socket.poll_recv(
            &mut Context::from_waker(Waker::noop()),
            &mut [IoSliceMut::new(&mut buffer)],
            &mut meta,
        );
        assert!(matches!(read, Poll::Ready(Ok(1))));
        assert_eq!(buffer[..meta[0].len], [&whole[1][..], &whole[5]].concat());

        for expected in [&whole[0], &whole[4]] {
            let stray = passed_on.try_recv().unwrap();
            assert_eq!(stray.packet, expected);
            assert_eq!(stray.connection_id(10), Some(&expected[1..11]));
            assert_eq!(stray.from, ([10, 0, 0, 9], 9).into());
            assert_eq!(stray.to, Some([10, 0, 0, 1].into()));
            assert_eq!(stray.congestion, Some(EcnCodepoint::Ce));
        }
        assert!(passed_on.try_recv().is_err());
    }
}
