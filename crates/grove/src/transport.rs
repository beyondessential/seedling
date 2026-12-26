//! QUIC that answers nobody who doesn't hold a stealth secret.
//!
//! One `noq` endpoint serves every secret a node accepts. The socket under it
//! works out which secret a packet that opens a connection is under, and
//! everything `noq` would send to someone who has shown none goes nowhere.

use std::{io, net::SocketAddr, sync::Arc, time::Duration};

use noq::{
    AsyncUdpSocket, ConnectError, Connecting, ConnectionError, EndpointConfig, IdleTimeout,
    NoneTokenStore, TokioRuntime, TransportConfig, VarInt,
    crypto::rustls::{QuicClientConfig, QuicServerConfig},
};

use crate::{id::NodeId, secret::StealthSecret};

use self::{
    connection_id::UnansweredConnectionIds,
    door::Door,
    session::{Answering, Opening},
    socket::HiddenSocket,
};

mod connection_id;
mod door;
mod initial;
mod session;
mod socket;

#[cfg(test)]
mod tests;

const QUIC_VERSION: u32 = 1;

#[cfg(fuzzing)]
pub(crate) fn inspect_first_packet(datagram: &[u8]) {
    let door = Door::default();
    door.accept(vec![StealthSecret::from_bytes([3; 32])]);
    door.inspect(datagram);
}

/// Connections that have authenticated their first packet and not been taken up
/// yet. A node takes them up as they arrive.
const MAX_WAITING: usize = 1024;

/// More often than the half a minute that the shortest-lived address
/// translations are given in practice, so that a quiet connection stays
/// reachable from both ends.
const KEEP_ALIVE: Duration = Duration::from_secs(10);
const IDLE: Duration = Duration::from_secs(30);

fn transport_config() -> Arc<TransportConfig> {
    let mut config = TransportConfig::default();
    config
        .keep_alive_interval(Some(KEEP_ALIVE))
        .max_idle_timeout(Some(
            IdleTimeout::try_from(IDLE).expect("within what QUIC can carry"),
        ));
    Arc::new(config)
}

pub(crate) struct Transport {
    endpoint: noq::Endpoint,
    door: Arc<Door>,
    config: Arc<TransportConfig>,
}

impl Transport {
    pub(crate) fn new(socket: Box<dyn AsyncUdpSocket>) -> io::Result<Self> {
        let door = Arc::new(Door::default());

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
            Box::new(HiddenSocket::new(socket, door.clone())),
            Arc::new(TokioRuntime),
        )?;
        Ok(Self {
            endpoint,
            door,
            config: transport_config(),
        })
    }

    pub(crate) fn local_addr(&self) -> io::Result<SocketAddr> {
        self.endpoint.local_addr()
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
                        incoming,
                        secret,
                        config: self.config.clone(),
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
            .transport_config(self.config.clone())
            .token_store(Arc::new(NoneTokenStore));
        if let Some(node) = node {
            // spec: MWIR#first-packets
            config.initial_dst_cid_provider(Arc::new(move || secret.connection_id_for(node)));
        }
        // rustls wants a name and doesn't send it.
        self.endpoint.connect_with(config, address, "mesh")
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
    Refused,
    OutOfUse,
    /// The other end is to connect again if it has a use for a connection.
    Again,
}

impl Closing {
    pub(crate) const ALL: [Self; 3] = [Self::Refused, Self::OutOfUse, Self::Again];

    pub(crate) const fn code(self) -> VarInt {
        VarInt::from_u32(match self {
            Self::Refused => 1,
            Self::OutOfUse => 2,
            Self::Again => 3,
        })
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
        self.secret
            .connection_id_is_for(&self.incoming.orig_dst_cid(), node)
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
