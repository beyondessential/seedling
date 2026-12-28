//! What the tests of several modules make use of, and a network in memory for
//! them to watch and interfere with.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    fmt,
    io::{self, IoSliceMut},
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
    time::Duration,
};

use noq::{
    AsyncUdpSocket, UdpSender,
    udp::{RecvMeta, Transmit},
};

use crate::{
    id::NodeId,
    key::IdentityKey,
    statement::{Admission, Content, Membership, Signed},
    trust::NodeType,
};

pub(crate) fn identity(seed: u8) -> IdentityKey {
    IdentityKey::from_seed(&[seed; 32])
}

pub(crate) fn id(seed: u8) -> NodeId {
    identity(seed).node_id()
}

pub(crate) fn admits(node: NodeId, node_type: NodeType) -> Membership {
    Membership {
        admits: vec![Admission::new(node, node_type)],
        ..Membership::default()
    }
}

pub(crate) fn admission(by: u8, of: u8, node_type: NodeType) -> Signed {
    let said = admits(id(of), node_type);
    Signed::by(&identity(by), Content::Membership(said))
}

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

/// A datagram that has reached a machine.
#[derive(Debug)]
struct Received {
    datagram: Datagram,
    interface: Option<u32>,
    /// Which of the machine's further addresses it came to.
    at: Option<IpAddr>,
}

type Rule = Box<dyn FnMut(&Datagram) -> Fate + Send>;

#[derive(Debug, Default)]
struct Inbox {
    datagrams: VecDeque<Received>,
    reader: Option<Waker>,
}

struct State {
    /// Those of the sockets last opened at each address.
    inboxes: HashMap<SocketAddr, Arc<Mutex<Inbox>>>,
    recorded: Vec<Datagram>,
    rule: Rule,
    /// The local network that each address is on, apart from those on none.
    networks: HashMap<SocketAddr, u32>,
    translations: Vec<Translation>,
    /// The first address of the machine that each further one belongs to.
    aliases: HashMap<SocketAddr, SocketAddr>,
}

/// What a site's router does with one address behind it.
struct Translation {
    inside: SocketAddr,
    outside: SocketAddr,
    /// Whom it has sent to, and will take an answer from.
    called: HashSet<SocketAddr>,
    /// Whether it lets in whoever calls.
    forwards: bool,
}

#[derive(Clone)]
pub(crate) struct Network(Arc<Mutex<State>>);

impl Network {
    pub(crate) fn new() -> Self {
        Self(Arc::new(Mutex::new(State {
            inboxes: HashMap::new(),
            recorded: Vec::new(),
            rule: Box::new(|_| Fate::Deliver),
            networks: HashMap::new(),
            translations: Vec::new(),
            aliases: HashMap::new(),
        })))
    }

    /// Put an address on a local network, whose interface has the same index on
    /// each machine.
    pub(crate) fn put_on(&self, address: SocketAddr, network: u32) {
        self.0.lock().unwrap().networks.insert(address, network);
    }

    /// Have everyone off its own local network see `inside` as `outside`, in
    /// place of any address before.
    pub(crate) fn translate(&self, inside: SocketAddr, outside: SocketAddr, forwards: bool) {
        let translations = &mut self.0.lock().unwrap().translations;
        translations.retain(|other| other.inside != inside);
        translations.push(Translation {
            inside,
            outside,
            called: HashSet::new(),
            forwards,
        });
    }

    /// Have the machine at `address` answer at `also` too, from there.
    pub(crate) fn also_at(&self, address: SocketAddr, also: SocketAddr) {
        self.0.lock().unwrap().aliases.insert(also, address);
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
        let state = &mut *self.0.lock().unwrap();
        for (to, datagram) in state.route(datagram) {
            let interface = state.networks.get(&to).copied();
            let at = (state.aliases.contains_key(&datagram.to)).then(|| datagram.to.ip());
            if let Some(inbox) = state.inboxes.get(&to) {
                let mut inbox = inbox.lock().unwrap();
                inbox.datagrams.push_back(Received {
                    datagram,
                    interface,
                    at,
                });
                if let Some(reader) = inbox.reader.take() {
                    reader.wake();
                }
            }
        }
    }
}

impl State {
    /// The sockets a datagram reaches, and how each sees it.
    fn route(&mut self, mut datagram: Datagram) -> Vec<(SocketAddr, Datagram)> {
        let network = self.networks.get(&datagram.from).copied();
        if is_for_all(datagram.to.ip()) {
            let beside = self.networks.iter();
            return beside
                .filter(|(_, other)| Some(**other) == network)
                .map(|(to, _)| (*to, datagram.clone()))
                .collect();
        }
        if network.is_some() && self.networks.get(&datagram.to).copied() == network {
            return vec![(datagram.to, datagram)];
        }
        let sent = (self.translations.iter_mut()).find(|other| other.inside == datagram.from);
        if let Some(translation) = sent {
            translation.called.insert(datagram.to);
            datagram.from = translation.outside;
        }
        if self
            .translations
            .iter()
            .any(|other| other.inside == datagram.to)
        {
            // Nobody outside can send to an address inside.
            return Vec::new();
        }
        let to = datagram.to;
        let to = match self.translations.iter().find(|other| other.outside == to) {
            Some(other) if other.forwards || other.called.contains(&datagram.from) => other.inside,
            Some(_) => return Vec::new(),
            None => self.aliases.get(&to).copied().unwrap_or(to),
        };
        vec![(to, datagram)]
    }
}

fn is_for_all(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_broadcast(),
        IpAddr::V6(ip) => ip.is_multicast(),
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
            let Some(next) = inbox.datagrams.pop_front() else {
                break;
            };
            let Received {
                datagram,
                interface,
                at,
            } = next;
            let len = datagram.bytes.len();
            buffer[..len].copy_from_slice(&datagram.bytes);
            *meta = RecvMeta::default();
            meta.addr = datagram.from;
            meta.interface_index = interface;
            meta.dst_ip = at;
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
            from: SocketAddr::new(
                transmit.src_ip.unwrap_or(self.address.ip()),
                self.address.port(),
            ),
            to: transmit.destination,
            bytes: transmit.contents.to_vec(),
        });
        Poll::Ready(Ok(()))
    }
}
