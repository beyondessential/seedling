//! TCP connections over the device.

use std::{
    pin::Pin,
    task::{Context, Poll},
    time::Duration as StdDuration,
};

use smoltcp::{
    iface::{Config, Interface, PollResult, SocketHandle, SocketSet},
    phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken},
    socket::tcp::{RecvError, Socket, SocketBuffer, State},
    time::{Duration, Instant},
    wire::{HardwareAddress, IpEndpoint, IpListenEndpoint},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use super::*;

/// How much waits in each direction of a connection.
const BUFFER: usize = 64 * 1024;

/// How often to see that whoever is on the other side is still there, and how
/// long to wait for word of it. A container that is killed can go without one.
const KEEP_ALIVE: Duration = Duration::from_secs(30);
const GONE_AFTER: Duration = Duration::from_secs(120);

/// How many connections there may be, those that wait for an answer included.
const MAX_CONNECTIONS: usize = 65_536;

/// How far a connection has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    Opening,
    /// Another connection has its ends, so it was never begun.
    Taken,
    Open,
    /// Both ends have finished.
    Finished,
    /// It was reset, or lost.
    Lost,
}

/// A connection, with the socket that it is a matter of to `smoltcp`.
pub(super) struct Tcp {
    shared: Arc<Shared>,
    ends: Ends,
    held: Mutex<Held>,
    stage: watch::Sender<Stage>,
}

struct Held {
    /// This one socket alone.
    sockets: SocketSet<'static>,
    socket: SocketHandle,
}

impl Held {
    fn socket(&mut self) -> &mut Socket<'static> {
        self.sockets.get_mut(self.socket)
    }
}

impl Tcp {
    pub(super) fn new(shared: Arc<Shared>, ends: Ends) -> Arc<Self> {
        let buffer = || SocketBuffer::new(vec![0; BUFFER]);
        let mut socket = Socket::new(buffer(), buffer());
        socket.set_nagle_enabled(false);
        socket.set_keep_alive(Some(KEEP_ALIVE));
        socket.set_timeout(Some(GONE_AFTER));
        let mut sockets = SocketSet::new(Vec::with_capacity(1));
        let socket = sockets.add(socket);
        Arc::new(Self {
            shared,
            ends,
            held: Mutex::new(Held { sockets, socket }),
            stage: watch::Sender::new(Stage::Opening),
        })
    }

    /// Say how far it has come, given the state of its socket before and after
    /// something was done with it.
    fn note(&self, before: State, after: State) {
        let stage = match after {
            State::Listen | State::SynSent | State::SynReceived => return,
            State::Closed => match before {
                State::Closed => return,
                State::LastAck | State::TimeWait | State::Closing => Stage::Finished,
                _ => Stage::Lost,
            },
            _ => Stage::Open,
        };
        self.stage.send_if_modified(|held| {
            let is_new = *held != stage;
            *held = stage;
            is_new
        });
    }

    fn is_over(&self) -> bool {
        let state = self.held.lock().unwrap().socket().state();
        matches!(state, State::Closed | State::TimeWait)
    }

    pub(super) fn lose(&self) {
        self.held.lock().unwrap().socket().abort();
        self.stage.send_replace(Stage::Lost);
    }
}

pub(super) enum Answered {
    Accepted(Arc<Tcp>),
    Refused,
}

/// A client that asks for a connection, and is kept waiting until this is
/// answered. Dropping it refuses.
pub struct Asked {
    shared: Arc<Shared>,
    ends: Ends,
    withdrawn: oneshot::Receiver<()>,
    is_answered: bool,
}

impl Asked {
    pub fn from(&self) -> SocketAddrV6 {
        self.ends.there
    }

    /// Where the client asked to connect to.
    pub fn to(&self) -> SocketAddrV6 {
        self.ends.here
    }

    /// Wait for the client to give up, where it says so.
    pub async fn withdrawn(&mut self) {
        let _ = (&mut self.withdrawn).await;
    }

    /// Complete the connection.
    // spec: MSVC#traffic
    pub fn accept(mut self) -> LinkStream {
        self.is_answered = true;
        let tcp = Tcp::new(self.shared.clone(), self.ends);
        let answer = Answered::Accepted(tcp.clone());
        self.shared.order(Order::Answer(self.ends, answer));
        LinkStream(tcp)
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        if !self.is_answered {
            self.shared
                .order(Order::Answer(self.ends, Answered::Refused));
        }
    }
}

enum Connection {
    /// A client that waits for an answer, with the last packet it asked in.
    Asking {
        packet: Vec<u8>,
        _withdrawn: oneshot::Sender<()>,
    },
    There(Arc<Tcp>),
}

/// Every connection over the device.
pub(super) struct Connections {
    shared: Arc<Shared>,
    interface: Interface,
    began: tokio::time::Instant,
    held: HashMap<Ends, Connection>,
    /// When there is next something to do for each, the soonest first.
    due: BTreeSet<(Instant, Ends)>,
    due_at: HashMap<Ends, Instant>,
    /// Those that something has happened to.
    touched: HashSet<Ends>,
    /// Nothing while there is none.
    device: Option<Attached>,
}

impl Connections {
    pub(super) fn new(shared: Arc<Shared>) -> Self {
        let mut config = Config::new(HardwareAddress::Ip);
        config.random_seed = rand::rng().random();
        let mut interface = Interface::new(config, &mut Wire::default(), Instant::ZERO);
        // It answers for every node there is a link to.
        interface.set_any_ip(true);
        Self {
            shared,
            interface,
            began: tokio::time::Instant::now(),
            held: HashMap::new(),
            due: BTreeSet::new(),
            due_at: HashMap::new(),
            touched: HashSet::new(),
            device: None,
        }
    }

    pub(super) fn use_device(&mut self, device: Attached) {
        self.device = Some(device);
    }

    fn now(&self) -> Instant {
        Instant::from_micros(self.began.elapsed().as_micros() as i64)
    }

    pub(super) fn due(&self) -> Option<tokio::time::Instant> {
        let (at, _) = self.due.first()?;
        Some(self.began + StdDuration::from_micros(at.total_micros().max(0) as u64))
    }

    /// Take in a packet.
    pub(super) fn take(&mut self, ends: Ends, opens: bool, resets: bool, packet: &[u8]) {
        match self.held.get_mut(&ends) {
            Some(Connection::Asking { packet: held, .. }) => {
                if resets {
                    self.held.remove(&ends);
                } else if opens {
                    packet.clone_into(held);
                }
            }
            Some(Connection::There(tcp)) if !opens || !tcp.is_over() => {
                let tcp = tcp.clone();
                self.pass(&tcp, packet);
            }
            // A client may use its port again.
            Some(Connection::There(_)) | None if opens => self.open(ends, packet),
            Some(Connection::There(_)) | None => self.reset(packet),
        }
    }

    fn open(&mut self, ends: Ends, packet: &[u8]) {
        if ends.here == LINK_ENDPOINT {
            // spec: INFRA#mesh-link-endpoint
            let tcp = Tcp::new(self.shared.clone(), ends);
            self.accept(tcp, packet);
        } else if !self.shared.leads(ends.here, Protocol::Tcp) {
            self.reset(packet);
        } else if self.held.len() < MAX_CONNECTIONS
            && let Ok(place) = self.shared.arrived.try_reserve()
        {
            let (sender, withdrawn) = oneshot::channel();
            let asking = Connection::Asking {
                packet: packet.to_vec(),
                _withdrawn: sender,
            };
            self.held.insert(ends, asking);
            place.send(Arrived::Tcp(Asked {
                shared: self.shared.clone(),
                ends,
                withdrawn,
                is_answered: false,
            }));
        }
        // Otherwise the client will ask again.
    }

    fn accept(&mut self, tcp: Arc<Tcp>, packet: &[u8]) {
        let here = tcp.ends.here;
        let at = IpListenEndpoint {
            addr: Some((*here.ip()).into()),
            port: here.port(),
        };
        let listens = tcp.held.lock().unwrap().socket().listen(at);
        if let Err(error) = listens {
            debug!("could not answer a client: {error}");
            tcp.lose();
            return;
        }
        self.held.insert(tcp.ends, Connection::There(tcp.clone()));
        self.pass(&tcp, packet);
    }

    fn pass(&mut self, tcp: &Arc<Tcp>, packet: &[u8]) {
        let now = self.now();
        let mut wire = Wire {
            packet: Some(packet),
            device: self.device.as_ref(),
        };
        let held = &mut *tcp.held.lock().unwrap();
        let before = held.socket().state();
        self.interface
            .poll_ingress_single(now, &mut wire, &mut held.sockets);
        tcp.note(before, held.socket().state());
        self.touched.insert(tcp.ends);
    }

    /// Answer a packet that is of no connection.
    fn reset(&mut self, packet: &[u8]) {
        let now = self.now();
        let mut wire = Wire {
            packet: Some(packet),
            device: self.device.as_ref(),
        };
        // With no socket for it to be of, what goes back is a reset.
        let mut none = SocketSet::new(Vec::new());
        self.interface
            .poll_ingress_single(now, &mut wire, &mut none);
    }

    pub(super) fn follow(&mut self, order: Order) {
        match order {
            Order::Settle(ends) => {
                self.touched.insert(ends);
            }
            Order::Answer(ends, answer) => match (self.held.remove(&ends), answer) {
                (Some(Connection::Asking { packet, .. }), Answered::Accepted(tcp)) => {
                    self.accept(tcp, &packet);
                }
                (Some(Connection::Asking { packet, .. }), Answered::Refused) => {
                    self.reset(&packet);
                }
                // The client gave up meanwhile.
                (other, answer) => {
                    if let Answered::Accepted(tcp) = answer {
                        tcp.lose();
                    }
                    if let Some(other) = other {
                        self.held.insert(ends, other);
                    }
                }
            },
            Order::Connect(tcp) => self.connect(tcp),
            Order::Finish(finished) => {
                for connection in self.held.values() {
                    if let Connection::There(tcp) = connection {
                        tcp.lose();
                    }
                }
                self.touched.extend(self.held.keys());
                self.settle();
                let _ = finished.send(());
            }
        }
    }

    fn connect(&mut self, tcp: Arc<Tcp>) {
        let Ends { there, here } = tcp.ends;
        let of = |end: SocketAddrV6| IpEndpoint::new((*end.ip()).into(), end.port());
        if self.held.contains_key(&tcp.ends) {
            tcp.stage.send_replace(Stage::Taken);
            return;
        }
        let connects = {
            let held = &mut *tcp.held.lock().unwrap();
            let context = self.interface.context();
            held.socket().connect(context, of(there), of(here)).is_ok()
        };
        if !connects {
            tcp.lose();
            return;
        }
        self.touched.insert(tcp.ends);
        self.held.insert(tcp.ends, Connection::There(tcp));
    }

    /// Send whatever there is to send.
    pub(super) fn settle(&mut self) {
        let now = self.now();
        while let Some((at, ends)) = self.due.first().copied()
            && at <= now
        {
            self.due.pop_first();
            self.due_at.remove(&ends);
            self.touched.insert(ends);
        }
        for ends in std::mem::take(&mut self.touched) {
            let Some(Connection::There(tcp)) = self.held.get(&ends) else {
                continue;
            };
            let tcp = tcp.clone();
            let held = &mut *tcp.held.lock().unwrap();
            let before = held.socket().state();
            // spec: INFRA#mesh-link-endpoint
            if ends.here == LINK_ENDPOINT && before == State::Established {
                held.socket().close();
            }
            let mut wire = Wire {
                packet: None,
                device: self.device.as_ref(),
            };
            while self
                .interface
                .poll_egress(now, &mut wire, &mut held.sockets)
                == PollResult::SocketStateChanged
            {}
            let after = held.socket().state();
            tcp.note(before, after);

            if let Some(at) = self.due_at.remove(&ends) {
                self.due.remove(&(at, ends));
            }
            match self.interface.poll_at(now, &held.sockets) {
                Some(at) => {
                    // What can't be done yet isn't to be tried over and over.
                    let at = at.max(now + Duration::from_millis(1));
                    self.due.insert((at, ends));
                    self.due_at.insert(ends, at);
                }
                None if after == State::Closed => {
                    self.held.remove(&ends);
                }
                None => {}
            }
        }
    }

    /// Go on without the device, which is gone.
    pub(super) fn lose_all(&mut self) {
        self.device = None;
        for connection in std::mem::take(&mut self.held).into_values() {
            if let Connection::There(tcp) = connection {
                tcp.lose();
            }
        }
        self.due.clear();
        self.due_at.clear();
        self.touched.clear();
    }
}

/// An open connection with something on the other side of the device. Dropping
/// it before both ends have finished resets it.
pub struct LinkStream(Arc<Tcp>);

impl LinkStream {
    pub(super) async fn opened(tcp: Arc<Tcp>) -> io::Result<Self> {
        let mut stage = tcp.stage.subscribe();
        let stream = Self(tcp);
        let reached = stage.wait_for(|stage| *stage != Stage::Opening).await;
        match reached.map(|stage| *stage) {
            Ok(Stage::Open) => Ok(stream),
            Ok(Stage::Taken) => Err(io::ErrorKind::AddrInUse.into()),
            _ => Err(io::ErrorKind::ConnectionRefused.into()),
        }
    }

    fn with<T>(&self, act: impl FnOnce(&mut Socket<'static>) -> T) -> T {
        let done = act(self.0.held.lock().unwrap().socket());
        self.0.shared.order(Order::Settle(self.0.ends));
        done
    }
}

impl AsyncRead for LinkStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        {
            let mut held = self.0.held.lock().unwrap();
            let socket = held.socket();
            let is_opening = matches!(
                socket.state(),
                State::Listen | State::SynSent | State::SynReceived
            );
            if is_opening || (socket.may_recv() && !socket.can_recv()) {
                socket.register_recv_waker(cx.waker());
                return Poll::Pending;
            }
            // One that is accepted opens only once its packet is taken up.
            if socket.state() == State::Closed && *self.0.stage.borrow() == Stage::Opening {
                socket.register_recv_waker(cx.waker());
                return Poll::Pending;
            }
        }
        let read = self.with(|socket| socket.recv_slice(buffer.initialize_unfilled()));
        Poll::Ready(match read {
            Ok(len) => {
                buffer.advance(len);
                Ok(())
            }
            Err(RecvError::Finished) => Ok(()),
            Err(RecvError::InvalidState) => Err(io::ErrorKind::ConnectionReset.into()),
        })
    }
}

impl AsyncWrite for LinkStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        {
            let mut held = self.0.held.lock().unwrap();
            let is_opening = *self.0.stage.borrow() == Stage::Opening;
            let socket = held.socket();
            if (socket.may_send() || is_opening) && !socket.can_send() {
                socket.register_send_waker(cx.waker());
                return Poll::Pending;
            }
        }
        let sent = self.with(|socket| socket.send_slice(bytes));
        Poll::Ready(sent.map_err(|_| io::ErrorKind::BrokenPipe.into()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if *self.0.stage.borrow() == Stage::Opening {
            let mut held = self.0.held.lock().unwrap();
            held.socket().register_send_waker(cx.waker());
            return Poll::Pending;
        }
        self.with(Socket::close);
        Poll::Ready(Ok(()))
    }
}

impl Local for LinkStream {
    fn reset(self) {
        self.with(Socket::abort);
    }

    fn was_reset(&self) -> impl Future<Output = ()> + Send + 'static {
        let mut stage = self.0.stage.subscribe();
        async move {
            if stage.wait_for(|stage| *stage == Stage::Lost).await.is_err() {
                std::future::pending().await
            }
        }
    }
}

impl Drop for LinkStream {
    fn drop(&mut self) {
        self.with(|socket| {
            let has_finished = matches!(
                socket.state(),
                State::Closed | State::Closing | State::LastAck | State::TimeWait
            );
            if !has_finished {
                socket.abort();
            }
        });
    }
}

/// One packet to be taken in, and the device for what is to be sent.
#[derive(Default)]
struct Wire<'a> {
    packet: Option<&'a [u8]>,
    device: Option<&'a Attached>,
}

struct Taken<'a>(&'a [u8]);

struct Sent<'a>(Option<&'a Attached>);

impl Device for Wire<'_> {
    type RxToken<'a>
        = Taken<'a>
    where
        Self: 'a;
    type TxToken<'a>
        = Sent<'a>
    where
        Self: 'a;

    fn receive(&mut self, _: Instant) -> Option<(Taken<'_>, Sent<'_>)> {
        let packet = self.packet.take()?;
        Some((Taken(packet), Sent(self.device)))
    }

    fn transmit(&mut self, _: Instant) -> Option<Sent<'_>> {
        Some(Sent(self.device))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut capabilities = DeviceCapabilities::default();
        capabilities.medium = Medium::Ip;
        capabilities.max_transmission_unit = MTU;
        capabilities
    }
}

impl RxToken for Taken<'_> {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, take: F) -> R {
        take(self.0)
    }
}

impl TxToken for Sent<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, fill: F) -> R {
        let mut packet = [0; MTU];
        let packet = &mut packet[..len];
        let filled = fill(packet);
        if let Some(device) = self.0
            && let Err(error) = rustix::io::write(device.get_ref(), packet)
        {
            // It is sent again, as one lost anywhere is.
            debug!("could not send a packet to a container: {error}");
        }
        filled
    }
}
