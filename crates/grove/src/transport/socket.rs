use std::{
    fmt,
    io::{self, IoSliceMut},
    net::SocketAddr,
    num::NonZeroUsize,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, ready},
};

use noq::{
    AsyncUdpSocket, UdpSender,
    udp::{RecvMeta, Transmit},
};
use tokio::sync::mpsc;

use super::{
    door::Door,
    relayed::{RelayedPaths, is_relayed},
};
use crate::{
    address::canonical,
    beacon::{Beacon, QUIC_BIT},
};

/// A datagram that may be a beacon.
pub(crate) struct Arrived {
    pub(crate) sealed: [u8; Beacon::LEN],
    pub(crate) from: SocketAddr,
    /// The network interface it came in on, where the system says.
    pub(crate) interface: Option<u32>,
}

/// A socket through which `noq` reaches only those it has a connection with.
pub(super) struct HiddenSocket {
    socket: Box<dyn AsyncUdpSocket>,
    door: Arc<Door>,
    beacons: mpsc::Sender<Arrived>,
    relayed: RelayedPaths,
    /// Whether what came through relays is next to be read.
    relayed_first: bool,
    gave_responder: AtomicBool,
}

impl HiddenSocket {
    pub(super) fn new(
        socket: Box<dyn AsyncUdpSocket>,
        door: Arc<Door>,
        beacons: mpsc::Sender<Arrived>,
        relayed: RelayedPaths,
    ) -> Self {
        Self {
            socket,
            door,
            beacons,
            relayed,
            relayed_first: false,
            gave_responder: AtomicBool::new(false),
        }
    }
}

impl HiddenSocket {
    fn poll_socket(
        &mut self,
        cx: &mut Context<'_>,
        buffers: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let received = ready!(self.socket.poll_recv(cx, buffers, meta))?;
        for (buffer, meta) in buffers.iter().zip(meta.iter_mut()).take(received) {
            // Nothing outside has the address of a path.
            if is_relayed(meta.addr) {
                meta.len = 0;
                continue;
            }
            let mut is_quic = false;
            for datagram in buffer[..meta.len].chunks(meta.stride.max(1)) {
                if datagram[0] & QUIC_BIT != 0 {
                    is_quic = true;
                    self.door.inspect(datagram);
                } else if let Ok(sealed) = datagram.try_into() {
                    // Where they come faster than they're looked at, the sender
                    // sends another.
                    let _ = self.beacons.try_send(Arrived {
                        sealed,
                        from: canonical(meta.addr),
                        interface: meta.interface_index,
                    });
                }
            }
            if !is_quic {
                meta.len = 0;
            }
        }
        Poll::Ready(Ok(received))
    }

    // spec: MWIR#relayed-packets
    fn poll_relayed(
        &mut self,
        cx: &mut Context<'_>,
        buffers: &mut [IoSliceMut<'_>],
        metas: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let mut received = 0;
        while received < buffers.len().min(metas.len()) {
            let Poll::Ready((from, packet)) = self.relayed.poll_next(cx) else {
                break;
            };
            let Some(buffer) = buffers[received].get_mut(..packet.len()) else {
                continue;
            };
            buffer.copy_from_slice(&packet);
            self.door.inspect(&packet);
            let mut meta = RecvMeta::default();
            meta.addr = from;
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
    /// stateless resets and refusals.
    ///
    /// That order doesn't hold after `Endpoint::rebind`, which this crate must
    /// therefore not call.
    // spec: MWIR#packets
    // spec: MWIR#unsent-packets
    // spec: MCON#hiding
    fn create_sender(&self) -> Pin<Box<dyn UdpSender>> {
        if self.gave_responder.swap(true, Ordering::Relaxed) {
            Box::pin(Sender {
                socket: self.socket.create_sender(),
                relayed: self.relayed.clone(),
            })
        } else {
            Box::pin(Nowhere)
        }
    }

    /// What came through relays and what came to the socket take turns to go
    /// first, so that neither can keep the other waiting.
    fn poll_recv(
        &mut self,
        cx: &mut Context<'_>,
        buffers: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        self.relayed_first = !self.relayed_first;
        let first = match self.relayed_first {
            true => self.poll_relayed(cx, buffers, meta),
            false => self.poll_socket(cx, buffers, meta),
        };
        if first.is_ready() {
            return first;
        }
        match self.relayed_first {
            true => self.poll_socket(cx, buffers, meta),
            false => self.poll_relayed(cx, buffers, meta),
        }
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

/// Sends to the socket, or to the first relay of a path.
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

#[derive(Debug)]
struct Nowhere;

impl UdpSender for Nowhere {
    fn poll_send(
        self: Pin<&mut Self>,
        _: &Transmit<'_>,
        _: &mut Context<'_>,
    ) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}
