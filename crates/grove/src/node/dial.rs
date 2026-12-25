use std::{future::Future, net::SocketAddr, pin::Pin, sync::Arc, time::Duration};

use snafu::Snafu;
use tokio::{task::JoinSet, time::timeout};
use tracing::debug;

use super::{
    Event, Inner, Node,
    connection::{Connection, Failure, HANDSHAKE_LIMIT, Reception},
};
use crate::{
    id::{MeshId, NodeId},
    secret::StealthSecret,
    state::StateError,
    trust::CannotTell,
};

/// How long the current stealth secret has to itself before a former one is
/// tried beside it, and each of those before the next. It is long enough for a
/// lost first packet to have been sent again.
const HEAD_START: Duration = Duration::from_secs(2);

/// How often to connect again when either end has just recovered its counter.
const ATTEMPTS: u32 = 3;
const RECOVERING: Duration = Duration::from_millis(250);

/// Why a node could not be reached.
#[derive(Debug, Snafu)]
#[non_exhaustive]
pub enum ConnectError {
    #[snafu(display("this node has no stealth secret to connect under"))]
    NoSecret,
    #[snafu(display("there is no address to try"))]
    NoAddress,
    #[snafu(display("nothing answered at any address"))]
    NoAnswer,
    #[snafu(display("the node that answered was refused: {reason}"))]
    Refused { reason: String },
    #[snafu(display("the node that answered refused this one"))]
    RefusedByPeer,
    #[snafu(display("{node} is not trusted"))]
    NotTrusted { node: NodeId },
    #[snafu(display("{source}"), context(false))]
    CannotTell { source: CannotTell },
    #[snafu(display("{source}"), context(false))]
    State { source: StateError },
    #[snafu(display("the counters of the two nodes could not be settled"))]
    Counter,
}

struct Secret {
    secret: StealthSecret,
    /// The mesh the other end has to be in.
    required: Option<MeshId>,
}

impl Node {
    /// Connect to a node at any of `addresses`, all tried at once, under the
    /// current stealth secret and then under each former one. With no `node`
    /// given, whichever node answers is taken if it is trusted.
    // spec: MCON#rotation
    // spec: MCON#finding-peers
    pub async fn connect(
        &self,
        node: Option<NodeId>,
        addresses: &[SocketAddr],
    ) -> Result<Connection, ConnectError> {
        self.inner.connect(node, addresses).await
    }

    /// Connect under a stealth secret that isn't one of the mesh's, as one from
    /// an invite isn't.
    pub async fn connect_under(
        &self,
        secret: StealthSecret,
        node: Option<NodeId>,
        addresses: &[SocketAddr],
    ) -> Result<Connection, ConnectError> {
        let secret = Secret {
            secret,
            required: None,
        };
        self.inner.dial(&[secret], node, addresses).await
    }
}

impl Inner {
    async fn connect(
        self: &Arc<Self>,
        node: Option<NodeId>,
        addresses: &[SocketAddr],
    ) -> Result<Connection, ConnectError> {
        let secrets: Vec<_> = {
            let changing = self.changing.lock().unwrap();
            let held = changing.book.secrets().iter();
            held.map(|held| Secret {
                secret: held.secret.clone(),
                required: Some(self.mesh),
            })
            .collect()
        };
        self.dial(&secrets, node, addresses).await
    }

    /// Connect to a peer that has just refused this node's counter.
    ///
    /// Boxed because it is started from within a connection.
    // spec: MIDN#counters
    pub(super) fn reconnect(
        self: Arc<Self>,
        node: NodeId,
        address: SocketAddr,
    ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(async move {
            match self.connect(Some(node), &[address]).await {
                Ok(connection) => self.tell(Event::Connected(connection)).await,
                Err(error) => debug!(%node, "could not connect again: {error}"),
            }
        })
    }

    async fn dial(
        self: &Arc<Self>,
        secrets: &[Secret],
        node: Option<NodeId>,
        addresses: &[SocketAddr],
    ) -> Result<Connection, ConnectError> {
        if secrets.is_empty() {
            return NoSecretSnafu.fail();
        }
        if addresses.is_empty() {
            return NoAddressSnafu.fail();
        }
        for attempt in 0..ATTEMPTS {
            tokio::time::sleep(RECOVERING * attempt).await;
            let connection = match self.race(secrets, node, addresses).await {
                Ok(connection) => connection,
                Err(Failure::CounterBehind { .. }) => continue,
                Err(failure) => return Err(failure.into()),
            };
            self.carry(&connection);
            match timeout(HANDSHAKE_LIMIT, connection.reception()).await {
                Ok(Reception::Welcome) => return Ok(connection),
                Ok(Reception::CounterRefused) => connection.close(),
                Ok(Reception::Waiting) => return RefusedByPeerSnafu.fail(),
                Err(_) => {
                    connection.close();
                    return NoAnswerSnafu.fail();
                }
            }
        }
        CounterSnafu.fail()
    }

    /// Try every address under every secret, and take the first to connect.
    async fn race(
        self: &Arc<Self>,
        secrets: &[Secret],
        node: Option<NodeId>,
        addresses: &[SocketAddr],
    ) -> Result<Connection, Failure> {
        let mut attempts = JoinSet::new();
        for (nth, secret) in secrets.iter().enumerate() {
            for address in addresses {
                let inner = self.clone();
                let address = *address;
                let required = secret.required;
                let secret = secret.secret.clone();
                attempts.spawn(async move {
                    tokio::time::sleep(HEAD_START * nth as u32).await;
                    // spec: MWIR#connection-opening
                    // spec: MIDN#several-identities
                    let local = inner.primary().node_id();
                    let terms = inner.terms(local, inner.mesh, secret.id(), required, node);
                    let connecting = inner
                        .transport
                        .connect(address, secret, node, terms.handshake.client())
                        .map_err(|error| {
                            debug!(%address, "could not begin to connect: {error}");
                            Failure::NoAnswer
                        })?;
                    inner.establish(connecting, terms).await
                });
            }
        }

        let mut failed = Failure::NoAnswer;
        while let Some(attempt) = attempts.join_next().await {
            match attempt {
                Ok(Ok(connection)) => return Ok(connection),
                Ok(Err(failure)) if failure.is_final(node) => return Err(failure),
                Ok(Err(Failure::NoAnswer)) => {}
                Ok(Err(failure)) => failed = failure,
                Err(error) => debug!("an attempt to connect did not finish: {error}"),
            }
        }
        Err(failed)
    }
}

impl Failure {
    /// Whether it says as much of every other way to reach the node.
    fn is_final(&self, node: Option<NodeId>) -> bool {
        match self {
            Self::CounterBehind { peer } | Self::NotTrusted { peer } | Self::Itself { peer } => {
                Some(*peer) == node
            }
            Self::State { .. } | Self::CannotTell { .. } => true,
            Self::NoAnswer | Self::Lost { .. } | Self::Certificate { .. } | Self::WeakAlgorithm => {
                false
            }
        }
    }
}

impl From<Failure> for ConnectError {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::NoAnswer => Self::NoAnswer,
            Failure::Lost { .. } => Self::RefusedByPeer,
            Failure::NotTrusted { peer } => Self::NotTrusted { node: peer },
            Failure::CannotTell { source } => source.into(),
            Failure::State { source } => source.into(),
            Failure::CounterBehind { .. } => Self::Counter,
            Failure::Certificate { .. } | Failure::WeakAlgorithm | Failure::Itself { .. } => {
                Self::Refused {
                    reason: failure.to_string(),
                }
            }
        }
    }
}
