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

pub use crate::transport::{ConnectionIds, SharedAddress, Stray, Whose};

/// How a port is set up.
#[derive(Clone, Debug)]
pub struct PortConfig {
    /// How many bytes may wait to be relayed, over every node on the port. Once
    /// there are that many, a node loses packets only where it has more than its
    /// share of them.
    pub relayed_waiting: usize,
    /// Where other processes have the same address as this one.
    pub shared: Option<SharedAddress>,
}

impl Default for PortConfig {
    fn default() -> Self {
        Self {
            relayed_waiting: 64 << 20,
            shared: None,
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

    /// Open a port that is set up otherwise. It is an error for a maker of
    /// connection IDs to make them of a length that they can't have.
    pub fn open_with(socket: Box<dyn AsyncUdpSocket>, config: PortConfig) -> io::Result<Self> {
        Ok(Self {
            endpoint: Arc::new(Endpoint::new(socket, config.shared)?),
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

    /// Take in a packet that another process at this address was sent, as though
    /// it had come here. It is dropped where it is for yet another, so that none
    /// goes round and round, and lost where they come faster than they are read.
    pub fn take_in(&self, stray: Stray) {
        self.endpoint.take_in(stray);
    }

    /// Read nothing more from the socket, for another process to have it, and
    /// live on what is [handed over](Self::take_in). This process can still
    /// send, so its connections go on for as long as they are of use.
    pub fn stop_reading(&self) {
        self.endpoint.stop_reading();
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
