//! A UDP port that nodes are reached at, which several can share.

use std::{
    io,
    net::{SocketAddr, UdpSocket},
    sync::Arc,
};

use noq::{AsyncUdpSocket, Runtime, TokioRuntime};

use crate::{
    key::Accepted,
    node::{Backlog, Config, Events, Node, NodeError},
    transport::Endpoint,
};

/// How a port is set up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortConfig {
    /// How many bytes may wait to be relayed, over every node on the port. Once
    /// there are that many, a node loses packets only where it has more than its
    /// share of them.
    pub relayed_waiting: usize,
}

impl Default for PortConfig {
    fn default() -> Self {
        Self {
            relayed_waiting: 64 << 20,
        }
    }
}

/// An open port, which any number of nodes can share, each in a mesh of its own.
///
/// The [stealth secret](crate::secret) and the node that whoever opens a
/// connection has in mind say which of them it is for. Nothing that one node is
/// sent reaches another, and the nodes know nothing of each other.
///
/// It closes once this and every node on it have been dropped.
#[derive(Clone)]
pub struct Port {
    pub(crate) endpoint: Arc<Endpoint>,
    pub(crate) backlog: Arc<Backlog>,
}

impl Port {
    /// Open a port on a UDP socket that is bound already, within a Tokio
    /// runtime.
    pub fn open_on(socket: UdpSocket) -> io::Result<Self> {
        Self::open(TokioRuntime.wrap_udp_socket(socket)?)
    }

    /// Open a port on any socket that `noq` can use, within a Tokio runtime.
    pub fn open(socket: Box<dyn AsyncUdpSocket>) -> io::Result<Self> {
        Self::open_with(socket, PortConfig::default())
    }

    pub fn open_with(socket: Box<dyn AsyncUdpSocket>, config: PortConfig) -> io::Result<Self> {
        Ok(Self {
            endpoint: Arc::new(Endpoint::new(socket)?),
            backlog: Arc::new(Backlog::new(config.relayed_waiting)),
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.endpoint.local_addr()
    }

    /// Start a node here, while any others go on as they were. None of them may
    /// have any of its identities, now or later.
    ///
    /// The node is taken off the port when it is [closed](Node::close), or when
    /// the last copy of it is dropped.
    pub fn add(&self, config: Config) -> Result<(Node, Events), NodeError> {
        Node::join(self, None, config, Accepted::default())
    }

    /// Take in a change to the addresses of this machine or to its networks, for
    /// every node here together. Every connection that still works is kept.
    ///
    /// Each node that looks for others on its local networks is to be
    /// [told of those](Node::network_changed) as well.
    // spec: MPRC#network-changes
    pub fn network_changed(&self) {
        self.endpoint.network_changed();
    }

    /// Close every node here, and wait for the other ends of their connections
    /// to hear of it. No other node can be added.
    pub async fn close(&self) {
        self.shut();
        self.endpoint.wait_idle().await;
    }

    pub(crate) fn shut(&self) {
        self.endpoint.close();
    }
}
