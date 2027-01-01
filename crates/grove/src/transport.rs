//! QUIC that answers nobody who doesn't hold a stealth secret.
//!
//! One `noq` endpoint serves every node on a port, under every secret that each
//! accepts. The socket under it works out which secret a packet that opens a
//! connection is under, and everything `noq` would send to someone who has shown
//! none goes nowhere.

use std::{
    io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use noq::{
    AsyncUdpSocket, ConnectError, ConnectionError, EndpointConfig, IdleTimeout, MtuDiscoveryConfig,
    NoneTokenStore, TokioRuntime, TransportConfig, UdpSender, VarInt, WeakConnectionHandle,
    crypto::rustls::{QuicClientConfig, QuicServerConfig},
    udp::Transmit,
};
use tokio::sync::{Mutex, mpsc, watch};

use crate::{
    id::NodeId,
    node::Allowance,
    secret::{OPENING_ID, StealthSecret},
};

pub use self::connection_id::{ConnectionIds, SharedAddress, Stray, Whose};
use self::{
    congestion::Pacing,
    connection_id::{ISSUED, UnansweredConnectionIds, Unshared},
    door::{Door, Knock, Place, Seat},
    relayed::Paths,
    session::{Answering, Opening},
    socket::{Calling, HiddenSocket, Sharing},
};
pub(crate) use self::{
    door::NoPlace,
    relayed::{HOP_ROOM, Hop, RelayedPaths, is_carried, is_relayed},
    socket::Arrived,
};

mod congestion;
mod connection_id;
mod door;
mod initial;
mod relayed;
mod session;
mod socket;

#[cfg(test)]
pub(crate) use self::connection_id::testing::Marked;

#[cfg(test)]
mod tests;

const QUIC_VERSION: u32 = 1;

#[cfg(fuzzing)]
pub(crate) fn read_connection_id(datagram: &[u8]) {
    for len in ISSUED {
        if let Some(connection_id::Named::Issued(id)) = connection_id::named(datagram, len) {
            assert_eq!(id.len(), len);
        }
    }
}

#[cfg(fuzzing)]
pub(crate) fn inspect_first_packet(datagram: &[u8]) {
    let secret = StealthSecret::from_bytes([3; 32]);
    let mark = secret.secret_mark();
    let door = Door::default();
    let place = Place {
        knocks: mpsc::channel(1).0,
        beacons: mpsc::channel(1).0,
        openings: Arc::default(),
    };
    let seat = door.seat(vec![], place).expect("the first there");
    door.accept(seat, vec![], vec![secret]);
    door.inspect(datagram, None);
    // No fuzzer would come upon a mark, and nothing past it is reached without.
    if let Some((random, rest)) = datagram.split_first_chunk() {
        let mut marked = vec![0xc0 | random[0] & 0x0f];
        marked.extend(QUIC_VERSION.to_be_bytes());
        marked.push(crate::secret::OPENING_ID as u8);
        marked.extend(mark.connection_id(*random, [0; 8]));
        marked.extend(rest);
        marked.resize(marked.len().max(1200), 0);
        door.inspect(&marked, None);
    }
}

/// Connections that have authenticated their first packet and not been taken up,
/// which happens as they arrive: for each node, and for them all.
const MAX_WAITING: usize = 1024;
const MAX_ALL_WAITING: usize = 16 << 10;

/// How much `noq` holds of what follows the first packet of each of those, and
/// of all of them. An opener sends two packets before it has an answer, and the
/// second again until it does.
const MAX_FOLLOWING: u64 = 16 << 10;
const MAX_ALL_FOLLOWING: u64 = 4 << 20;

/// More often than the half a minute that the shortest-lived address
/// translations are given in practice, so that a quiet connection stays
/// reachable from both ends.
const KEEP_ALIVE: Duration = Duration::from_secs(10);
const IDLE: Duration = Duration::from_secs(30);

/// How much of what goes in datagrams waits to be sent. What waits longer than
/// this holds only makes a path through relays look slower than it is, so the
/// oldest is dropped.
const DATAGRAMS_WAITING: usize = 128 << 10;

/// Packets handed over by other processes and not read yet.
const MAX_HANDED: usize = 1024;

/// Beacons received and not looked at yet.
const MAX_BEACONS: usize = 64;

fn transport_config(reports: bool, allowance: Allowance) -> Arc<TransportConfig> {
    // A relayed packet takes nearly all that the smallest link can carry, so
    // coming within a few bytes of the most is not enough.
    let mut discovery = MtuDiscoveryConfig::default();
    discovery.minimum_change(1);

    let mut config = TransportConfig::default();
    config
        // The mesh is for sites whose links are poor, and this does far better
        // than the default on one that loses packets. It has to be on the hops
        // and on what they carry alike.
        .congestion_controller_factory(Arc::new(Pacing::default()))
        .mtu_discovery_config(Some(discovery))
        .datagram_send_buffer_size(DATAGRAMS_WAITING)
        .keep_alive_interval(Some(KEEP_ALIVE))
        // spec: MSVC#traffic
        .max_concurrent_bidi_streams(allowance.streams)
        .max_concurrent_uni_streams(allowance.streams)
        .stream_receive_window(allowance.stream_waiting)
        .receive_window(allowance.waiting)
        .max_idle_timeout(Some(
            IdleTimeout::try_from(IDLE).expect("within what QUIC can carry"),
        ))
        // spec: MWIR#address-reports
        .send_observed_address_reports(reports)
        .receive_observed_address_reports(reports);
    Arc::new(config)
}

/// A socket and the `noq` endpoint on it, which every node on a port shares.
pub(crate) struct Endpoint {
    quic: noq::Endpoint,
    door: Arc<Door>,
    paths: Arc<Paths>,
    calling: Arc<Calling>,
    is_ipv6: bool,
    sender: Mutex<Pin<Box<dyn UdpSender>>>,
    handed: mpsc::Sender<Stray>,
    left: Arc<AtomicBool>,
}

impl Endpoint {
    pub(crate) fn new(
        socket: Box<dyn AsyncUdpSocket>,
        shared: Option<SharedAddress>,
    ) -> io::Result<Self> {
        let (connection_ids, strays) = match shared {
            Some(shared) => (shared.connection_ids, Some(shared.strays)),
            None => (Arc::new(Unshared) as Arc<dyn ConnectionIds>, None),
        };
        if !ISSUED.contains(&connection_ids.bytes()) {
            let why = "connection IDs are to be from 8 to 19 bytes long";
            return Err(io::Error::new(io::ErrorKind::InvalidInput, why));
        }
        let is_ipv6 = socket.local_addr()?.is_ipv6();
        let sender = Mutex::new(socket.create_sender());
        let door = Arc::new(Door::default());
        let paths = Arc::new(Paths::new(is_ipv6));
        let calling = Arc::new(Calling::default());
        let (hand, handed) = mpsc::channel(MAX_HANDED);
        let left = Arc::new(AtomicBool::new(false));

        let mut config = EndpointConfig::default();
        config
            // spec: MWIR#packets
            .supported_versions(vec![QUIC_VERSION])
            .grease_quic_bit(false)
            // spec: MWIR#unsent-packets
            .cid_generator(Arc::new({
                let connection_ids = connection_ids.clone();
                move || Box::new(UnansweredConnectionIds(connection_ids.clone()))
            }));

        // An endpoint that has no server configuration resets what it doesn't
        // recognise, so this is set even where no node accepts any secret.
        let mut server = noq::ServerConfig::with_crypto(door.clone());
        server
            .max_incoming(MAX_ALL_WAITING)
            .incoming_buffer_size(MAX_FOLLOWING)
            .incoming_buffer_size_total(MAX_ALL_FOLLOWING);

        let quic = noq::Endpoint::new_with_abstract_socket(
            config,
            Some(server),
            Box::new(HiddenSocket::new(
                socket,
                door.clone(),
                paths.clone(),
                calling.clone(),
                Sharing {
                    connection_ids,
                    strays,
                    handed,
                    left: left.clone(),
                },
            )),
            Arc::new(TokioRuntime),
        )?;
        tokio::spawn(hand_over(quic.clone(), door.clone(), paths.clone()));
        Ok(Self {
            quic,
            door,
            paths,
            calling,
            is_ipv6,
            sender,
            handed: hand,
            left,
        })
    }

    pub(crate) fn local_addr(&self) -> io::Result<SocketAddr> {
        self.quic.local_addr()
    }

    #[cfg(test)]
    pub(crate) fn open_connections(&self) -> usize {
        self.quic.open_connections()
    }

    /// Check on every connection after a change to this machine's network.
    // spec: MPRC#network-changes
    pub(crate) fn network_changed(&self) {
        self.quic.handle_network_change(None);
    }

    /// Take in a packet that another process handed over. It is lost where they
    /// come faster than they are read, as it would be at a socket.
    pub(crate) fn take_in(&self, stray: Stray) {
        let _ = self.handed.try_send(stray);
    }

    /// Leave what comes to the socket from here on.
    pub(crate) fn stop_reading(&self) {
        self.left.store(true, Ordering::Relaxed);
    }

    /// Close every node's connections, and take no other node.
    pub(crate) fn close(&self) {
        self.door.close(Closing::Again);
        self.quic.close(Closing::Again.code(), b"");
    }

    /// Wait until the other end of every connection has heard that it is closed.
    pub(crate) async fn wait_idle(&self) {
        self.quic.wait_idle().await;
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.close();
    }
}

/// Hand each connection that someone opens to the node it is for, until the
/// endpoint closes.
async fn hand_over(quic: noq::Endpoint, door: Arc<Door>, paths: Arc<Paths>) {
    while let Some(incoming) = quic.accept().await {
        let from = incoming.remote_address();
        let over = is_relayed(from).then(|| paths.seat_of(from));
        match over {
            // The path has closed.
            Some(None) => incoming.ignore(),
            over => door.hand_over(incoming, over.flatten()),
        }
    }
}

/// The connections of one node, closed together when the node does.
#[derive(Default)]
struct Openings {
    closed: watch::Sender<Option<Closing>>,
    open: std::sync::Mutex<Open>,
}

#[derive(Default)]
struct Open {
    connections: Vec<WeakConnectionHandle>,
    /// How many there may be before looking for those that are gone.
    enough: usize,
}

impl Openings {
    /// Close every connection there is, and any that opens from here on.
    fn close(&self, closing: Closing) {
        let open = {
            let mut open = self.open.lock().unwrap();
            self.closed.send_if_modified(|closed| {
                let is_first = closed.is_none();
                closed.get_or_insert(closing);
                is_first
            });
            std::mem::take(&mut open.connections)
        };
        for connection in open.iter().filter_map(WeakConnectionHandle::upgrade) {
            connection.close(closing.code(), b"");
        }
    }

    fn is_closed(&self) -> bool {
        self.closed.borrow().is_some()
    }

    fn opened(&self, connection: noq::Connection) -> Result<noq::Connection, ConnectionError> {
        let mut open = self.open.lock().unwrap();
        if let Some(closing) = *self.closed.borrow() {
            connection.close(closing.code(), b"");
            return Err(ConnectionError::LocallyClosed);
        }
        if open.connections.len() >= open.enough {
            open.connections.retain(WeakConnectionHandle::is_alive);
            open.enough = 64.max(open.connections.len() * 2);
        }
        open.connections.push(connection.weak_handle());
        Ok(connection)
    }
}

/// A connection being opened or accepted, which comes to nothing once its node
/// closes.
pub(crate) struct Connecting {
    quic: noq::Connecting,
    openings: Arc<Openings>,
}

impl Connecting {
    pub(crate) fn remote_address(&self) -> SocketAddr {
        self.quic.remote_address()
    }
}

impl IntoFuture for Connecting {
    type Output = Result<noq::Connection, ConnectionError>;
    type IntoFuture = Pin<Box<dyn Future<Output = Self::Output> + Send>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let mut closed = self.openings.closed.subscribe();
            let quic = tokio::select! {
                biased;
                _ = closed.wait_for(Option::is_some) => return Err(ConnectionError::LocallyClosed),
                quic = self.quic => quic?,
            };
            self.openings.opened(quic)
        })
    }
}

/// The place of a node that runs elsewhere, and is to run here should whoever
/// opens a connection have no answer.
pub(crate) struct Watching {
    endpoint: Arc<Endpoint>,
    seat: Seat,
    wanted: watch::Receiver<()>,
}

impl Watching {
    pub(crate) fn new(
        endpoint: Arc<Endpoint>,
        identities: Vec<NodeId>,
        secrets: Vec<StealthSecret>,
        patience: Duration,
    ) -> Result<Self, NoPlace> {
        let (seat, wanted) = endpoint.door.stand_by(identities, secrets, patience)?;
        Ok(Self {
            endpoint,
            seat,
            wanted,
        })
    }

    pub(crate) fn accept(&self, identities: Vec<NodeId>, secrets: Vec<StealthSecret>) {
        self.endpoint.door.accept(self.seat, identities, secrets);
    }

    /// Wait until somebody has had no answer for long enough, or say that it has
    /// lost its place.
    pub(crate) async fn wanted(&mut self) -> bool {
        // A notice not yet seen is still given out once its sender is gone.
        self.wanted.changed().await.is_ok() && self.wanted.has_changed().is_ok()
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        self.endpoint.door.leave(self.seat);
    }
}

/// What one node has of the endpoint it is on.
pub(crate) struct Transport {
    endpoint: Arc<Endpoint>,
    seat: Seat,
    config: Arc<TransportConfig>,
    /// For connections through relays, where there is nothing to report.
    relayed_config: Arc<TransportConfig>,
    relayed: RelayedPaths,
    knocks: Mutex<mpsc::Receiver<Knock>>,
    beacons: Mutex<mpsc::Receiver<Arrived>>,
    openings: Arc<Openings>,
}

impl Transport {
    /// A place on an endpoint for a node with these identities, which none there
    /// may have.
    ///
    /// `reports` is whether to tell others the addresses they are seen at, and
    /// to be told. `allowance` is what the other end of a connection may have
    /// until it is [allowed more](allow), and `most_waiting` how many that
    /// others open may wait to be taken up.
    pub(crate) fn new(
        endpoint: Arc<Endpoint>,
        identities: Vec<NodeId>,
        reports: bool,
        allowance: Allowance,
        most_waiting: usize,
    ) -> Result<Self, NoPlace> {
        let (knocked, knocks) = mpsc::channel(most_waiting.clamp(1, MAX_WAITING));
        let (arrived, beacons) = mpsc::channel(MAX_BEACONS);
        let openings = Arc::new(Openings::default());
        let place = Place {
            knocks: knocked,
            beacons: arrived,
            openings: openings.clone(),
        };
        let seat = endpoint.door.seat(identities, place)?;
        Ok(Self {
            config: transport_config(reports, allowance),
            relayed_config: transport_config(false, allowance),
            relayed: RelayedPaths {
                paths: endpoint.paths.clone(),
                seat,
            },
            endpoint,
            seat,
            knocks: Mutex::new(knocks),
            beacons: Mutex::new(beacons),
            openings,
        })
    }

    pub(crate) fn local_addr(&self) -> io::Result<SocketAddr> {
        self.endpoint.local_addr()
    }

    /// The paths through relays that end here.
    pub(crate) fn relayed(&self) -> &RelayedPaths {
        &self.relayed
    }

    // spec: MWIR#address-reports
    fn config_for(&self, address: SocketAddr) -> Arc<TransportConfig> {
        match is_relayed(address) {
            true => self.relayed_config.clone(),
            false => self.config.clone(),
        }
    }

    /// Answer packets under these secrets from here on, and no others, as a node
    /// with these identities.
    // spec: MCON#stealth-secrets
    pub(crate) fn accept_secrets(&self, identities: Vec<NodeId>, secrets: Vec<StealthSecret>) {
        self.endpoint.door.accept(self.seat, identities, secrets);
    }

    /// Whether to take in what may be a beacon, which a node that is on no local
    /// network has no use for.
    pub(crate) fn hear_beacons(&self, hears: bool) {
        self.endpoint.door.hear_beacons(self.seat, hears);
    }

    /// The next connection someone opens, or nothing once closed.
    pub(crate) async fn next(&self) -> Option<Arrival> {
        let (incoming, secret) = self.knocks.lock().await.recv().await?;
        Some(Arrival {
            config: self.config_for(incoming.remote_address()),
            incoming,
            secret,
            seat: self.seat,
            calling: self.endpoint.calling.clone(),
            openings: self.openings.clone(),
        })
    }

    pub(crate) fn connect(
        &self,
        address: SocketAddr,
        secret: StealthSecret,
        node: Option<NodeId>,
        tls: rustls::ClientConfig,
    ) -> Result<Connecting, ConnectError> {
        let tls = QuicClientConfig::try_from(tls).expect("TLS 1.3 with AES-128-GCM");
        let mut config = noq::ClientConfig::new(Arc::new(Opening::new(tls, secret.clone())));
        config
            .version(QUIC_VERSION)
            .transport_config(self.config_for(address))
            .token_store(Arc::new(NoneTokenStore))
            // spec: MWIR#first-packets
            .initial_dst_cid_provider(Arc::new(move || secret.connection_id_for(node)));
        if self.openings.is_closed() {
            return Err(ConnectError::EndpointStopping);
        }
        // rustls wants a name and doesn't send it.
        let connect = || self.endpoint.quic.connect_with(config, address, "mesh");
        Ok(Connecting {
            quic: self.endpoint.calling.for_node(self.seat, connect)?,
            openings: self.openings.clone(),
        })
    }

    /// The next datagram that may be a beacon, or nothing once closed.
    pub(crate) async fn next_beacon(&self) -> Option<Arrived> {
        self.beacons.lock().await.recv().await
    }

    /// Send a beacon, from one address of this machine if that's given.
    pub(crate) async fn send_beacon(
        &self,
        to: SocketAddr,
        from: Option<IpAddr>,
        sealed: &[u8],
    ) -> io::Result<()> {
        let destination = match to {
            SocketAddr::V4(to) if self.endpoint.is_ipv6 => {
                SocketAddr::new(to.ip().to_ipv6_mapped().into(), to.port())
            }
            to => to,
        };
        let transmit = Transmit {
            destination,
            ecn: None,
            contents: sealed,
            segment_size: None,
            src_ip: from,
        };
        let mut sender = self.endpoint.sender.lock().await;
        std::future::poll_fn(|cx| sender.as_mut().poll_send(&transmit, cx)).await
    }

    /// Close every connection of this node, and open and answer no other. The
    /// endpoint goes on to tell the other ends, so there is nothing to wait for.
    pub(crate) fn close(&self, closing: Closing) {
        self.endpoint.door.leave(self.seat);
        self.openings.close(closing);
    }

    /// Wait until this is closed.
    pub(crate) fn closed(&self) -> impl Future<Output = ()> + Send + use<> {
        let mut closed = self.openings.closed.subscribe();
        async move {
            let _ = closed.wait_for(Option::is_some).await;
        }
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        self.close(Closing::Again);
        self.relayed.close_all();
    }
}

/// Let the other end of an open connection have more.
pub(crate) fn allow(connection: &noq::Connection, allowance: Allowance) {
    connection.set_receive_window(allowance.waiting);
    connection.set_max_concurrent_uni_streams(allowance.streams);
    connection.set_max_concurrent_bi_streams(allowance.streams);
}

/// Why a connection is closed.
// spec: MWIR#closing-connections
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Closing {
    Refused = 1,
    OutOfUse = 2,
    /// The other end is to connect again if it has a use for a connection.
    Again = 3,
    /// The two ends run versions that don't work together.
    // spec: MWIR#versions-that-do-not-work-together
    Incompatible = 4,
}

impl Closing {
    pub(crate) const ALL: [Self; 4] = [
        Self::Refused,
        Self::OutOfUse,
        Self::Again,
        Self::Incompatible,
    ];

    pub(crate) const fn code(self) -> VarInt {
        VarInt::from_u32(self as u32)
    }
}

/// A connection someone is opening under a secret the node accepts.
pub(crate) struct Arrival {
    incoming: noq::Incoming,
    secret: StealthSecret,
    config: Arc<TransportConfig>,
    seat: Seat,
    calling: Arc<Calling>,
    openings: Arc<Openings>,
}

impl Arrival {
    pub(crate) fn secret(&self) -> &StealthSecret {
        &self.secret
    }

    pub(crate) fn remote_address(&self) -> SocketAddr {
        self.incoming.remote_address()
    }

    /// Leave it without any answer.
    pub(crate) fn ignore(self) {
        self.incoming.ignore();
    }

    /// Whether the opener chose `node` as the one to reach.
    // spec: MWIR#first-packets
    pub(crate) fn is_for(&self, node: NodeId) -> bool {
        let id = self.incoming.orig_dst_cid();
        let id = <&[u8; OPENING_ID]>::try_from(&*id);
        id.is_ok_and(|id| self.secret.connection_id_is_for(id, node))
    }

    pub(crate) fn accept(self, tls: rustls::ServerConfig) -> Result<Connecting, ConnectionError> {
        let tls = QuicServerConfig::try_from(tls).expect("TLS 1.3 with AES-128-GCM");
        let mut config = noq::ServerConfig::with_crypto(Arc::new(Answering::new(tls, self.secret)));
        let mut tokens = noq::ValidationTokenConfig::default();
        // An address token would be carried by a later connection outside
        // its encryption.
        tokens.sent(0);
        config
            .transport_config(self.config)
            .validation_token_config(tokens);
        let accept = || self.incoming.accept_with(Arc::new(config));
        Ok(Connecting {
            quic: self.calling.for_node(self.seat, accept)?,
            openings: self.openings,
        })
    }
}
