//! QUIC that answers nobody who doesn't hold a stealth secret.
//!
//! One `noq` endpoint serves every secret a node accepts. The socket under it
//! works out which secret a packet that opens a connection is under, and
//! everything `noq` would send to someone who has shown none goes nowhere.

use std::{
    io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::Arc,
    time::Duration,
};

use noq::{
    AsyncUdpSocket, ConnectError, Connecting, ConnectionError, EndpointConfig, IdleTimeout,
    MtuDiscoveryConfig, NoneTokenStore, TokioRuntime, TransportConfig, UdpSender, VarInt,
    crypto::rustls::{QuicClientConfig, QuicServerConfig},
    udp::Transmit,
};
use tokio::sync::{Mutex, mpsc};

use crate::{
    id::NodeId,
    secret::{OPENING_ID, StealthSecret},
};

use self::{
    congestion::Pacing,
    connection_id::UnansweredConnectionIds,
    door::Door,
    session::{Answering, Opening},
    socket::HiddenSocket,
};
pub(crate) use self::{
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
mod tests;

const QUIC_VERSION: u32 = 1;

#[cfg(fuzzing)]
pub(crate) fn inspect_first_packet(datagram: &[u8]) {
    let secret = StealthSecret::from_bytes([3; 32]);
    let mark = secret.secret_mark();
    let door = Door::default();
    door.accept(vec![secret]);
    door.inspect(datagram);
    // No fuzzer would come upon a mark, and nothing past it is reached without.
    if let Some((random, rest)) = datagram.split_first_chunk() {
        let mut marked = vec![0xc0 | random[0] & 0x0f];
        marked.extend(QUIC_VERSION.to_be_bytes());
        marked.push(crate::secret::OPENING_ID as u8);
        marked.extend(mark.connection_id(*random, [0; 8]));
        marked.extend(rest);
        marked.resize(marked.len().max(1200), 0);
        door.inspect(&marked);
    }
}

/// Connections that have authenticated their first packet and not been taken up
/// yet. A node takes them up as they arrive.
const MAX_WAITING: usize = 1024;

/// More often than the half a minute that the shortest-lived address
/// translations are given in practice, so that a quiet connection stays
/// reachable from both ends.
const KEEP_ALIVE: Duration = Duration::from_secs(10);
const IDLE: Duration = Duration::from_secs(30);

/// How many streams a peer may have open at once in each direction. Each
/// connection to a service takes one, and a DNS query is a connection for two
/// minutes. So does each path through this node.
const MAX_STREAMS: VarInt = VarInt::from_u32(4096);

/// How much may wait to be read, on one stream and on all of a connection's. It
/// is what a peer can have a node hold for targets that have stalled, and has to
/// leave room for the connection's other streams to go on.
const MAX_STREAM_WAITING: VarInt = VarInt::from_u32(1 << 20);
const MAX_WAITING_BYTES: VarInt = VarInt::from_u32(256 << 20);

/// How much of what goes in datagrams waits to be sent. What waits longer than
/// this holds only makes a path through relays look slower than it is, so the
/// oldest is dropped.
const DATAGRAMS_WAITING: usize = 128 << 10;

/// Beacons received and not looked at yet.
const MAX_BEACONS: usize = 64;

fn transport_config(reports: bool) -> Arc<TransportConfig> {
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
        .max_concurrent_bidi_streams(MAX_STREAMS)
        .max_concurrent_uni_streams(MAX_STREAMS)
        .stream_receive_window(MAX_STREAM_WAITING)
        .receive_window(MAX_WAITING_BYTES)
        .max_idle_timeout(Some(
            IdleTimeout::try_from(IDLE).expect("within what QUIC can carry"),
        ))
        // spec: MWIR#address-reports
        .send_observed_address_reports(reports)
        .receive_observed_address_reports(reports);
    Arc::new(config)
}

pub(crate) struct Transport {
    endpoint: noq::Endpoint,
    door: Arc<Door>,
    config: Arc<TransportConfig>,
    /// For connections through relays, where there is nothing to report.
    relayed_config: Arc<TransportConfig>,
    relayed: RelayedPaths,
    is_ipv6: bool,
    beacons: Mutex<mpsc::Receiver<Arrived>>,
    sender: Mutex<Pin<Box<dyn UdpSender>>>,
}

impl Transport {
    /// `reports` is whether to tell others the addresses they are seen at, and
    /// to be told.
    pub(crate) fn new(socket: Box<dyn AsyncUdpSocket>, reports: bool) -> io::Result<Self> {
        let is_ipv6 = socket.local_addr()?.is_ipv6();
        let sender = Mutex::new(socket.create_sender());
        let (arrived, beacons) = mpsc::channel(MAX_BEACONS);
        let door = Arc::new(Door::default());
        let relayed = RelayedPaths::new(is_ipv6);

        let mut endpoint = EndpointConfig::default();
        endpoint
            // spec: MWIR#packets
            .supported_versions(vec![QUIC_VERSION])
            .grease_quic_bit(false)
            // spec: MWIR#unsent-packets
            .cid_generator(Arc::new(|| Box::new(UnansweredConnectionIds)));

        // An endpoint that has no server configuration resets what it doesn't
        // recognise, so this is set even on a node that accepts no secret.
        let mut server = noq::ServerConfig::with_crypto(door.clone());
        server.max_incoming(MAX_WAITING);

        let endpoint = noq::Endpoint::new_with_abstract_socket(
            endpoint,
            Some(server),
            Box::new(HiddenSocket::new(
                socket,
                door.clone(),
                arrived,
                relayed.clone(),
            )),
            Arc::new(TokioRuntime),
        )?;
        Ok(Self {
            endpoint,
            door,
            config: transport_config(reports),
            relayed_config: transport_config(false),
            relayed,
            is_ipv6,
            beacons: Mutex::new(beacons),
            sender,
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

    /// Answer packets under these secrets from here on, and no others.
    // spec: MCON#stealth-secrets
    pub(crate) fn accept_secrets(&self, secrets: Vec<StealthSecret>) {
        self.door.accept(secrets);
    }

    /// The next connection someone opens, or nothing once closed.
    pub(crate) async fn next(&self) -> Option<Arrival> {
        loop {
            let incoming = self.endpoint.accept().await?;
            match self.door.take(&incoming.orig_dst_cid()) {
                Some(secret) => {
                    return Some(Arrival {
                        config: self.config_for(incoming.remote_address()),
                        incoming,
                        secret,
                    });
                }
                None => incoming.ignore(),
            }
        }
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
        // rustls wants a name and doesn't send it.
        self.endpoint.connect_with(config, address, "mesh")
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
            SocketAddr::V4(to) if self.is_ipv6 => {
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
        let mut sender = self.sender.lock().await;
        std::future::poll_fn(|cx| sender.as_mut().poll_send(&transmit, cx)).await
    }

    /// Check on every connection after a change to this machine's network.
    // spec: MPRC#network-changes
    pub(crate) fn network_changed(&self) {
        self.endpoint.handle_network_change(None);
    }

    pub(crate) fn close(&self, closing: Closing) {
        self.endpoint.close(closing.code(), b"");
    }

    pub(crate) async fn wait_idle(&self) {
        self.endpoint.wait_idle().await;
    }
}

/// Why a connection is closed.
// spec: MWIR#closing-connections
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Closing {
    Refused = 1,
    OutOfUse = 2,
    /// The other end is to connect again if it has a use for a connection.
    Again = 3,
}

impl Closing {
    pub(crate) const ALL: [Self; 3] = [Self::Refused, Self::OutOfUse, Self::Again];

    pub(crate) const fn code(self) -> VarInt {
        VarInt::from_u32(self as u32)
    }
}

/// A connection someone is opening under a secret the node accepts.
pub(crate) struct Arrival {
    incoming: noq::Incoming,
    secret: StealthSecret,
    config: Arc<TransportConfig>,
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
        self.incoming.accept_with(Arc::new(config))
    }
}
