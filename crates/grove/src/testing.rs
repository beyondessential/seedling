//! A network in memory, for tests to watch and interfere with.

use std::{
    collections::{HashMap, VecDeque},
    fmt,
    io::{self, IoSliceMut},
    net::SocketAddr,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
    time::Duration,
};

use noq::{
    AsyncUdpSocket, UdpSender,
    udp::{RecvMeta, Transmit},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Datagram {
    pub(crate) from: SocketAddr,
    pub(crate) to: SocketAddr,
    pub(crate) bytes: Vec<u8>,
}

/// What becomes of a datagram.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Fate {
    Deliver,
    Drop,
    Delay(Duration),
}

type Rule = Box<dyn FnMut(&Datagram) -> Fate + Send>;

#[derive(Debug, Default)]
struct Inbox {
    datagrams: VecDeque<Datagram>,
    reader: Option<Waker>,
}

struct State {
    /// Those of the sockets last opened at each address.
    inboxes: HashMap<SocketAddr, Arc<Mutex<Inbox>>>,
    recorded: Vec<Datagram>,
    rule: Rule,
}

#[derive(Clone)]
pub(crate) struct Network(Arc<Mutex<State>>);

impl Network {
    pub(crate) fn new() -> Self {
        Self(Arc::new(Mutex::new(State {
            inboxes: HashMap::new(),
            recorded: Vec::new(),
            rule: Box::new(|_| Fate::Deliver),
        })))
    }

    pub(crate) fn socket(&self, address: SocketAddr) -> Box<dyn AsyncUdpSocket> {
        let inbox = Arc::new(Mutex::new(Inbox::default()));
        self.0
            .lock()
            .unwrap()
            .inboxes
            .insert(address, inbox.clone());
        Box::new(Socket {
            network: self.clone(),
            address,
            inbox,
        })
    }

    pub(crate) fn rule(&self, rule: impl FnMut(&Datagram) -> Fate + Send + 'static) {
        self.0.lock().unwrap().rule = Box::new(rule);
    }

    /// Everything sent since the start or the last [`Self::forget`], whether or
    /// not it was delivered.
    pub(crate) fn recorded(&self) -> Vec<Datagram> {
        self.0.lock().unwrap().recorded.clone()
    }

    pub(crate) fn forget(&self) {
        self.0.lock().unwrap().recorded.clear();
    }

    /// Everything recorded that `address` sent.
    pub(crate) fn sent_by(&self, address: SocketAddr) -> Vec<Datagram> {
        let mut sent = self.recorded();
        sent.retain(|datagram| datagram.from == address);
        sent
    }

    pub(crate) fn send(&self, datagram: Datagram) {
        let fate = {
            let mut state = self.0.lock().unwrap();
            let fate = (state.rule)(&datagram);
            state.recorded.push(datagram.clone());
            fate
        };
        match fate {
            Fate::Drop => {}
            Fate::Deliver => self.deliver(datagram),
            Fate::Delay(delay) => {
                let network = self.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    network.deliver(datagram);
                });
            }
        }
    }

    fn deliver(&self, datagram: Datagram) {
        if let Some(inbox) = self.0.lock().unwrap().inboxes.get(&datagram.to) {
            let mut inbox = inbox.lock().unwrap();
            inbox.datagrams.push_back(datagram);
            if let Some(reader) = inbox.reader.take() {
                reader.wake();
            }
        }
    }
}

impl fmt::Debug for Network {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Network")
    }
}

#[derive(Clone, Debug)]
struct Socket {
    network: Network,
    address: SocketAddr,
    inbox: Arc<Mutex<Inbox>>,
}

impl AsyncUdpSocket for Socket {
    fn create_sender(&self) -> Pin<Box<dyn UdpSender>> {
        Box::pin(self.clone())
    }

    fn poll_recv(
        &mut self,
        cx: &mut Context<'_>,
        buffers: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let mut inbox = self.inbox.lock().unwrap();
        let mut received = 0;
        for (buffer, meta) in buffers.iter_mut().zip(meta) {
            let Some(datagram) = inbox.datagrams.pop_front() else {
                break;
            };
            let len = datagram.bytes.len();
            buffer[..len].copy_from_slice(&datagram.bytes);
            *meta = RecvMeta::default();
            meta.addr = datagram.from;
            meta.len = len;
            meta.stride = len;
            received += 1;
        }
        if received == 0 {
            inbox.reader = Some(cx.waker().clone());
            return Poll::Pending;
        }
        Poll::Ready(Ok(received))
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.address)
    }

    fn may_fragment(&self) -> bool {
        false
    }
}

impl UdpSender for Socket {
    fn poll_send(
        self: Pin<&mut Self>,
        transmit: &Transmit<'_>,
        _: &mut Context<'_>,
    ) -> Poll<io::Result<()>> {
        self.network.send(Datagram {
            from: self.address,
            to: transmit.destination,
            bytes: transmit.contents.to_vec(),
        });
        Poll::Ready(Ok(()))
    }
}
