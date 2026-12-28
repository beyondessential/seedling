//! The mesh process's end of the device that containers' traffic goes over: a
//! TCP stack of its own, and UDP.
//!
//! The kernel completes the handshake of a TCP connection before a program that
//! listens for one hears of it. Here a client's connection is completed only
//! once whoever asked for it accepts.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    io,
    net::{Ipv6Addr, SocketAddrV6},
    os::fd::OwnedFd,
    sync::{Arc, Mutex, RwLock, atomic::AtomicU32},
    time::Duration,
};

use bytes::Bytes;
use grove::{node::Local, service::Protocol};
use rand::RngExt;
use seedling_core::{runtime::retry::Backoff, system::mesh_link::LINK_ENDPOINT};
use seedling_linux::mesh_link::MTU;
use tokio::{
    io::{Interest, unix::AsyncFd},
    sync::{Notify, mpsc, oneshot, watch},
};
use tracing::{debug, error, info};

use self::{
    packet::{Ends, Fragments, Packet},
    tcp::{Answered, Connections, Tcp},
};
pub use self::{
    tcp::{Asked, LinkStream},
    udp::Flow,
};

mod packet;
mod tcp;
mod udp;

/// How long to wait before trying again to attach to the device, at first and
/// at most. The daemon makes it, and may not have started yet.
const AGAIN: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(30));

/// How long to wait for connections to be reset before stopping all the same.
const TO_FINISH: Duration = Duration::from_secs(1);

/// How many packets to take in before seeing to anything else.
const AT_ONCE: usize = 64;

/// How many clients may be waiting to be taken up.
const ARRIVED: usize = 256;

/// The ports that connections are made from, as the kernel has them.
const PORTS: std::ops::Range<u16> = 32_768..61_000;

/// How many ports to draw for a connection before giving up on finding one that
/// is free.
const DRAWS: usize = 16;

/// A container's client that has sent something to a link.
pub enum Arrived {
    Tcp(Asked),
    Udp(Flow),
}

/// Where the links of this host lead: the mesh address and port of each.
pub type Links = HashSet<(SocketAddrV6, Protocol)>;

/// The device, attached to for as long as this process runs.
#[derive(Clone)]
pub struct Link(Arc<Shared>);

/// The device, while there is one.
type Attached = Arc<AsyncFd<OwnedFd>>;

struct Shared {
    links: RwLock<Links>,
    /// Goes off when there is something for the device's thread to do.
    woken: Notify,
    orders: Mutex<Vec<Order>>,
    /// Every UDP connection there is over the device.
    flows: Mutex<HashMap<Ends, mpsc::Sender<Bytes>>>,
    arrived: mpsc::Sender<Arrived>,
    device: RwLock<Option<Attached>>,
    /// Tells apart the packets that are sent in fragments.
    next_id: AtomicU32,
    /// Why nothing passes over the device, while nothing does.
    problem: watch::Sender<Option<String>>,
    /// Ports to draw before any at random.
    #[cfg(test)]
    next_ports: Mutex<std::collections::VecDeque<u16>>,
}

/// Something for the device's thread to do.
enum Order {
    Answer(Ends, Answered),
    Connect(Arc<Tcp>),
    /// There may be something to send.
    Settle(Ends),
    /// Reset everything, and then say so.
    Finish(oneshot::Sender<()>),
}

impl Shared {
    fn order(&self, order: Order) {
        self.orders.lock().unwrap().push(order);
        self.woken.notify_one();
    }

    fn leads(&self, to: SocketAddrV6, protocol: Protocol) -> bool {
        self.links.read().unwrap().contains(&(to, protocol))
    }
}

impl Link {
    /// Attach to the device that `open` gives, and again whenever it goes away.
    /// Each packet read from it, and written to it, is to be one packet.
    pub fn start(
        open: impl FnMut() -> io::Result<OwnedFd> + Send + 'static,
    ) -> io::Result<(Self, mpsc::Receiver<Arrived>)> {
        let (sender, arrived) = mpsc::channel(ARRIVED);
        let shared = Arc::new(Shared {
            links: RwLock::default(),
            woken: Notify::new(),
            orders: Mutex::default(),
            flows: Mutex::default(),
            arrived: sender,
            device: RwLock::default(),
            next_id: AtomicU32::new(rand::rng().random()),
            problem: watch::Sender::new(Some("it has not been attached to yet".into())),
            #[cfg(test)]
            next_ports: Mutex::default(),
        });
        // A thread of its own, so that a great deal of traffic doesn't hold up
        // what nodes say to each other.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let own = shared.clone();
        std::thread::Builder::new()
            .name("mesh-link".into())
            .spawn(move || runtime.block_on(run(own, open)))?;
        Ok((Self(shared), arrived))
    }

    /// Go by these links from now on. Connections to any other stay open.
    pub fn lead_to(&self, links: Links) {
        *self.0.links.write().unwrap() = links;
    }

    /// Why nothing passes over the device, while nothing does.
    pub fn problem(&self) -> watch::Receiver<Option<String>> {
        self.0.problem.subscribe()
    }

    /// Connect from a mesh address to a service of this host. This goes on for
    /// as long as there is no answer.
    // spec: MSVC#traffic
    pub async fn connect(&self, from: Ipv6Addr, to: SocketAddrV6) -> io::Result<LinkStream> {
        for _ in 0..DRAWS {
            let tcp = Tcp::new(self.0.clone(), self.ends(from, to));
            self.0.order(Order::Connect(tcp.clone()));
            match LinkStream::opened(tcp).await {
                Err(error) if error.kind() == io::ErrorKind::AddrInUse => {}
                done => return done,
            }
        }
        Err(io::ErrorKind::AddrInUse.into())
    }

    /// Send UDP packets from a mesh address to a service of this host, and get
    /// what it answers.
    pub fn talk(&self, from: Ipv6Addr, to: SocketAddrV6) -> Flow {
        let mut flows = self.0.flows.lock().unwrap();
        loop {
            let ends = self.ends(from, to);
            if !flows.contains_key(&ends) {
                return Flow::new(self.0.clone(), &mut flows, ends);
            }
        }
    }

    /// Reset every connection that is still open, as this process is stopping.
    // spec: MSVC#traffic
    pub async fn finish(&self) {
        let (sender, finished) = oneshot::channel();
        self.0.order(Order::Finish(sender));
        let _ = tokio::time::timeout(TO_FINISH, finished).await;
    }

    fn ends(&self, from: Ipv6Addr, to: SocketAddrV6) -> Ends {
        let port = rand::rng().random_range(PORTS);
        #[cfg(test)]
        let port = self
            .0
            .next_ports
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(port);
        Ends {
            there: to,
            here: SocketAddrV6::new(from, port, 0, 0),
        }
    }
}

async fn run(shared: Arc<Shared>, mut open: impl FnMut() -> io::Result<OwnedFd>) {
    let mut backoff = Backoff::new(AGAIN.0, AGAIN.1);
    let mut connections = Connections::new(shared.clone());
    loop {
        let attached = open().and_then(|device| {
            rustix::io::ioctl_fionbio(&device, true)?;
            // SAFETY: the `AsyncFd` owns the descriptor, which is open and stays
            // the one it is.
            Ok(unsafe { AsyncFd::register_with_interest(device, Interest::READABLE) }?)
        });
        let problem = match attached {
            Ok(device) => {
                info!("attached to the device for containers' traffic");
                backoff.reset();
                let device = Arc::new(device);
                *shared.device.write().unwrap() = Some(device.clone());
                shared.problem.send_replace(None);
                let problem = serve(&shared, &mut connections, &device).await;
                *shared.device.write().unwrap() = None;
                problem
            }
            Err(problem) => problem,
        };
        let known = shared.problem.send_replace(Some(problem.to_string()));
        if known != Some(problem.to_string()) {
            error!("containers' traffic cannot reach the mesh: {problem}");
        }
        // What was sent to clients and services before cannot be taken up.
        let again = tokio::time::sleep(backoff.failed());
        tokio::pin!(again);
        loop {
            connections.lose_all();
            for order in std::mem::take(&mut *shared.orders.lock().unwrap()) {
                if let Order::Connect(tcp) = order {
                    tcp.lose();
                }
            }
            tokio::select! {
                () = &mut again => break,
                () = shared.woken.notified() => {}
            }
        }
    }
}

/// Pass packets until the device is gone.
async fn serve(
    shared: &Arc<Shared>,
    connections: &mut Connections,
    device: &Attached,
) -> io::Error {
    connections.use_device(device.clone());
    let mut packet = vec![0; MTU];
    let mut fragments = Fragments::default();
    loop {
        let due = connections.due();
        tokio::select! {
            ready = device.readable() => {
                let mut ready = match ready {
                    Ok(ready) => ready,
                    Err(problem) => return problem,
                };
                for _ in 0..AT_ONCE {
                    let read = ready.try_io(|device| Ok(rustix::io::read(device, &mut packet)?));
                    match read {
                        Ok(Ok(0)) => return io::ErrorKind::UnexpectedEof.into(),
                        Ok(Ok(len)) => {
                            take(shared, connections, &mut fragments, &packet[..len]);
                        }
                        Ok(Err(error)) if error.kind() == io::ErrorKind::Interrupted => {}
                        Ok(Err(problem)) => return problem,
                        Err(_) => break,
                    }
                }
            }
            () = shared.woken.notified() => {}
            () = tokio::time::sleep_until(due.unwrap_or_else(tokio::time::Instant::now)),
                if due.is_some() => {}
        }
        for order in std::mem::take(&mut *shared.orders.lock().unwrap()) {
            connections.follow(order);
        }
        connections.settle();
    }
}

fn take(
    shared: &Arc<Shared>,
    connections: &mut Connections,
    fragments: &mut Fragments,
    packet: &[u8],
) {
    match Packet::parse(packet) {
        Some(Packet::Tcp {
            ends,
            opens,
            resets,
        }) => connections.take(ends, opens, resets, packet),
        Some(Packet::Udp(ends, payload)) => {
            udp::take(shared, ends, Bytes::copy_from_slice(payload));
        }
        Some(Packet::Fragment(part)) => {
            if let Some((ends, payload)) = fragments.put(part) {
                udp::take(shared, ends, payload);
            }
        }
        None => {}
    }
}

#[cfg(test)]
pub(crate) mod tests;
