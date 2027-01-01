//! What the tests of several modules make use of, and a network in memory for
//! them to watch and interfere with.

use std::{
    cell::RefCell,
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
use rand::{RngExt, SeedableRng, rngs::StdRng};
use tokio::{sync::mpsc, time::Instant};

use crate::{
    cbor,
    id::NodeId,
    key::IdentityKey,
    secret::StealthSecret,
    statement::{Admission, Content, Membership, SecretEnding, Signed, Statement, sign_body},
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

thread_local! {
    static ADMISSIONS: RefCell<HashMap<(u8, u8, NodeType), Signed>> = RefCell::default();
}

/// The same statement each time, as all of the nodes in a test are to hold.
pub(crate) fn admission(by: u8, of: u8, node_type: NodeType) -> Signed {
    ADMISSIONS.with_borrow_mut(|signed| {
        let signed = signed.entry((by, of, node_type)).or_insert_with(|| {
            let said = admits(id(of), node_type);
            Signed::by(&identity(by), Content::Membership(said))
        });
        signed.clone()
    })
}

/// A statement with this body, whatever is in it.
pub(crate) fn signed_body(signer: &IdentityKey, body: &[u8]) -> Signed {
    let encoded = sign_body(signer, body);
    Signed {
        key: signer.public().clone().into(),
        statement: Statement::verify(&encoded, signer.public()).unwrap(),
    }
}

pub(crate) fn limited_secret(signer: &IdentityKey, number: u64) -> Signed {
    let body = cbor::encode(|out| {
        out.map(5)?;
        out.u8(1)?.u8(2)?;
        out.u8(3)?.bytes(signer.node_id().as_bytes())?;
        out.u8(4)?.u64(number)?;
        out.u8(5)?
            .bytes(StealthSecret::from_bytes([number as u8; 32]).as_bytes())?;
        out.i8(-1)?.bool(true)?;
        Ok(())
    });
    signed_body(signer, &body)
}

pub(crate) fn ending(signer: &IdentityKey, bytes: &[u8]) -> Signed {
    let secrets = bytes
        .iter()
        .map(|byte| StealthSecret::from_bytes([*byte; 32]).id())
        .collect();
    Signed::by(signer, Content::SecretEnding(SecretEnding { secrets }))
}

/// A statement of a kind not known here, with this many bytes in it.
pub(crate) fn unknown(signer: &IdentityKey, number: u32, len: usize) -> Signed {
    let body = cbor::encode(|out| {
        out.map(4)?.u8(1)?.u8(200)?;
        out.u8(3)?.bytes(signer.node_id().as_bytes())?;
        out.u8(4)?.u32(number)?;
        out.u8(5)?.bytes(&vec![0; len]).map(drop)
    });
    signed_body(signer, &body)
}

/// One that says how to hold it.
pub(crate) fn renewed(signer: &IdentityKey, about: u8, number: u64, said: u8) -> Signed {
    let body = cbor::encode(|out| {
        out.map(4)?.u8(1)?.u8(200)?;
        out.u8(2)?.map(2)?.u8(1)?.bytes(&[about])?;
        out.u8(2)?.array(2)?.u8(1)?.u64(number)?;
        out.u8(3)?.bytes(signer.node_id().as_bytes())?;
        out.u8(4)?.u8(said).map(drop)
    });
    signed_body(signer, &body)
}

/// An admission that has to do with something not known here.
pub(crate) fn admission_of_later_type(signer: &IdentityKey, of: u8) -> Signed {
    let body = cbor::encode(|out| {
        out.map(4)?.u8(1)?.u8(4)?;
        out.u8(3)?.bytes(signer.node_id().as_bytes())?;
        out.u8(4)?.array(1)?.map(2)?;
        out.u8(1)?.bytes(id(of).as_bytes())?.u8(2)?.u8(9)?;
        out.u8(5)?.array(0).map(drop)
    });
    signed_body(signer, &body)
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

/// What there is between two addresses, in each direction.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Link {
    pub(crate) is_up: bool,
    /// In bits per second, where it isn't as fast as can be.
    pub(crate) rate: Option<u64>,
    pub(crate) delay: Duration,
    /// The proportion of datagrams that are lost.
    pub(crate) loss: f64,
    /// The longest payload of a datagram that gets through.
    pub(crate) largest: usize,
}

impl Default for Link {
    fn default() -> Self {
        Self {
            is_up: true,
            rate: None,
            delay: Duration::ZERO,
            loss: 0.0,
            largest: 1_472,
        }
    }
}

/// How long a datagram waits for a link that is busy before it's lost.
const QUEUE: Duration = Duration::from_millis(100);

/// What an IP and a UDP header come to.
const HEADERS: usize = 28;

struct Linked {
    link: Link,
    chance: StdRng,
    busy_until: Instant,
    on_the_way: mpsc::UnboundedSender<(Instant, Datagram)>,
}

impl Linked {
    fn carry(&mut self, datagram: Datagram) {
        let now = Instant::now();
        let begins = self.busy_until.max(now);
        let len = datagram.bytes.len();
        if !self.link.is_up || len > self.link.largest || begins - now > QUEUE {
            return;
        }
        self.busy_until = begins;
        if let Some(rate) = self.link.rate {
            let bits = (len + HEADERS) as f64 * 8.0;
            self.busy_until += Duration::from_secs_f64(bits / rate as f64);
        }
        if self.link.loss == 0.0 || !self.chance.random_bool(self.link.loss) {
            let there = self.busy_until + self.link.delay;
            let _ = self.on_the_way.send((there, datagram));
        }
    }
}

type Rule = Box<dyn FnMut(&Datagram) -> Fate + Send>;

/// Says which of the sockets that share an address a datagram is for.
type Sharer = Box<dyn FnMut(&Datagram) -> usize + Send>;

#[derive(Debug, Default)]
struct Inbox {
    datagrams: VecDeque<Received>,
    reader: Option<Waker>,
}

type Inboxes = Vec<Arc<Mutex<Inbox>>>;

struct State {
    /// Those of the sockets last opened at each address.
    inboxes: HashMap<SocketAddr, Arc<Mutex<Inbox>>>,
    /// The sockets that share an address with others.
    shared: HashMap<SocketAddr, (Inboxes, Sharer)>,
    recorded: Vec<Datagram>,
    links: HashMap<(SocketAddr, SocketAddr), Linked>,
    /// Whether to keep what is sent, which a long transfer makes too much of.
    records: bool,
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
            shared: HashMap::new(),
            recorded: Vec::new(),
            links: HashMap::new(),
            records: true,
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

    /// This many sockets at one address, with `sharer` saying which each datagram
    /// is for.
    pub(crate) fn sockets(
        &self,
        address: SocketAddr,
        count: usize,
        sharer: impl FnMut(&Datagram) -> usize + Send + 'static,
    ) -> Vec<Box<dyn AsyncUdpSocket>> {
        let inboxes: Inboxes = (0..count).map(|_| Arc::default()).collect();
        let state = &mut *self.0.lock().unwrap();
        let shared = (inboxes.clone(), Box::new(sharer) as Sharer);
        state.shared.insert(address, shared);
        let sockets = inboxes.into_iter().map(|inbox| -> Box<dyn AsyncUdpSocket> {
            Box::new(Socket {
                network: self.clone(),
                address,
                inbox,
            })
        });
        sockets.collect()
    }

    pub(crate) fn rule(&self, rule: impl FnMut(&Datagram) -> Fate + Send + 'static) {
        self.0.lock().unwrap().rule = Box::new(rule);
    }

    /// Put a link between two addresses, in place of any there was.
    pub(crate) fn link(&self, one: SocketAddr, other: SocketAddr, link: Link) {
        for (nth, ends) in [(one, other), (other, one)].into_iter().enumerate() {
            let state = &mut *self.0.lock().unwrap();
            if let Some(linked) = state.links.get_mut(&ends) {
                linked.link = link;
                continue;
            }
            let (on_the_way, mut arriving) = mpsc::unbounded_channel::<(Instant, Datagram)>();
            let seed = u64::from(ends.0.port()) << 32 | state.links.len() as u64 | nth as u64;
            let linked = Linked {
                link,
                chance: StdRng::seed_from_u64(seed),
                busy_until: Instant::now(),
                on_the_way,
            };
            state.links.insert(ends, linked);
            let network = self.clone();
            tokio::spawn(async move {
                while let Some((at, datagram)) = arriving.recv().await {
                    tokio::time::sleep_until(at).await;
                    network.deliver(datagram);
                }
            });
        }
    }

    pub(crate) fn cut(&self, one: SocketAddr, other: SocketAddr) {
        let link = Link {
            is_up: false,
            ..Link::default()
        };
        self.link(one, other, link);
    }

    /// Keep nothing of what is sent from here on.
    pub(crate) fn stop_recording(&self) {
        self.0.lock().unwrap().records = false;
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
            if state.records {
                state.recorded.push(datagram.clone());
            }
            if matches!(fate, Fate::Deliver)
                && let Some(linked) = state.links.get_mut(&(datagram.from, datagram.to))
            {
                return linked.carry(datagram);
            }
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
            let inbox = match state.shared.get_mut(&to) {
                Some((inboxes, sharer)) => inboxes.get(sharer(&datagram)),
                None => state.inboxes.get(&to),
            };
            if let Some(inbox) = inbox {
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
