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

use super::door::Door;

/// A socket through which `noq` reaches only those it has a connection with.
pub(super) struct HiddenSocket {
    socket: Box<dyn AsyncUdpSocket>,
    door: Arc<Door>,
    gave_responder: AtomicBool,
}

impl HiddenSocket {
    pub(super) fn new(socket: Box<dyn AsyncUdpSocket>, door: Arc<Door>) -> Self {
        Self {
            socket,
            door,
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
        for (buffer, meta) in buffers.iter().zip(meta.iter()).take(received) {
            for datagram in buffer[..meta.len].chunks(meta.stride.max(1)) {
                self.door.inspect(datagram);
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
