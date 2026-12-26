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

use super::door::Door;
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
    gave_responder: AtomicBool,
}

impl HiddenSocket {
    pub(super) fn new(
        socket: Box<dyn AsyncUdpSocket>,
        door: Arc<Door>,
        beacons: mpsc::Sender<Arrived>,
    ) -> Self {
        Self {
            socket,
            door,
            beacons,
            gave_responder: AtomicBool::new(false),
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
            self.socket.create_sender()
        } else {
            Box::pin(Nowhere)
        }
    }

    fn poll_recv(
        &mut self,
        cx: &mut Context<'_>,
        buffers: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let received = ready!(self.socket.poll_recv(cx, buffers, meta))?;
        for (buffer, meta) in buffers.iter().zip(meta.iter_mut()).take(received) {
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
