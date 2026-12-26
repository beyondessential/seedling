use std::{
    collections::BTreeSet, future::Future, net::SocketAddr, pin::Pin, sync::Arc, time::Duration,
};

use noq::Connecting;
use snafu::Snafu;
use tokio::{task::JoinSet, time::timeout};
use tracing::debug;

use super::{
    Event, Inner, Node,
    connection::{APPROVALS_LIMIT, Connection, Failure, Opened, Reception, Terms},
    lookup::look_up,
};
use crate::{
    address::Place, id::NodeId, secret::StealthSecret, state::StateError, transport::Closing,
};

/// How long the current stealth secret has to itself before a former one is
/// tried beside it, and each of those before the next. It is long enough for a
/// lost first packet to have been sent again.
const HEAD_START: Duration = Duration::from_secs(2);

/// How long the other end has to show that it takes the connection, which it may
/// do only once approvals of this node have reached it.
const WELCOME_LIMIT: Duration = APPROVALS_LIMIT.saturating_add(Duration::from_secs(5));

/// How often to connect again when either end has just recovered its counter.
pub(super) const ATTEMPTS: u32 = 3;
pub(super) const RECOVERING: Duration = Duration::from_millis(250);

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
    State { source: StateError },
    #[snafu(display("the counters of the two nodes could not be settled"))]
    Counter,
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
        let places: Vec<_> = addresses.iter().copied().map(Place::Address).collect();
        self.inner.connect(node, &places).await
    }
}

impl Inner {
    pub(super) async fn connect(
        self: &Arc<Self>,
        node: Option<NodeId>,
        places: &[Place],
    ) -> Result<Connection, ConnectError> {
        let secrets: Vec<_> = {
            let changing = self.changing.lock().unwrap();
            let held = changing.book.secrets().iter();
            held.map(|held| held.secret.clone()).collect()
        };
        self.dial(&secrets, node, places).await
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
            match self.connect(Some(node), &[Place::Address(address)]).await {
                Ok(connection) => self.tell(Event::Connected(connection)).await,
                Err(error) => debug!(%node, "could not connect again: {error}"),
            }
        })
    }

    pub(super) async fn dial(
        self: &Arc<Self>,
        secrets: &[StealthSecret],
        node: Option<NodeId>,
        places: &[Place],
    ) -> Result<Connection, ConnectError> {
        if secrets.is_empty() {
            return NoSecretSnafu.fail();
        }
        if places.is_empty() {
            return NoAddressSnafu.fail();
        }
        for attempt in 0..ATTEMPTS {
            tokio::time::sleep(RECOVERING * attempt).await;
            let inner = self.clone();
            let open = move |address, secret| inner.clone().open(address, secret, node);
            let connection = match self.race(secrets, node, places, open).await {
                Ok(opened) => opened.take(),
                Err(Failure::CounterBehind { .. }) => continue,
                Err(failure) => return Err(failure.into()),
            };
            match timeout(WELCOME_LIMIT, connection.reception()).await {
                Ok(Reception::Welcome) => return Ok(connection),
                Ok(Reception::CounterRefused) => connection.close_as(Closing::Refused),
                Ok(Reception::Waiting) => return RefusedByPeerSnafu.fail(),
                Err(_) => {
                    connection.close_as(Closing::Refused);
                    return NoAnswerSnafu.fail();
                }
            }
        }
        CounterSnafu.fail()
    }

    /// Open one connection with a node of this mesh.
    async fn open(
        self: Arc<Self>,
        address: SocketAddr,
        secret: StealthSecret,
        node: Option<NodeId>,
    ) -> Result<Opened, Failure> {
        // spec: MWIR#connection-opening
        // spec: MIDN#several-identities
        let local = self.changing.lock().unwrap().primary().node_id();
        let mesh = self.mesh;
        let terms = self.terms(local, mesh, secret.id(), Some(mesh), node);
        let connecting = self.call(address, secret, node, &terms)?;
        self.establish(connecting, terms).await
    }

    /// Send the first packet of a connection.
    pub(super) fn call(
        &self,
        address: SocketAddr,
        secret: StealthSecret,
        node: Option<NodeId>,
        terms: &Terms,
    ) -> Result<Connecting, Failure> {
        self.transport
            .connect(address, secret, node, terms.handshake.client())
            .map_err(|error| {
                debug!(%address, "could not begin to connect: {error}");
                Failure::NoAnswer
            })
    }

    /// Try every place under every secret, and take the first that works.
    /// Whatever else was opened is dropped.
    pub(super) async fn race<T, F>(
        &self,
        secrets: &[StealthSecret],
        node: Option<NodeId>,
        places: &[Place],
        try_one: impl Fn(SocketAddr, StealthSecret) -> F,
    ) -> Result<T, Failure>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, Failure>> + Send + 'static,
    {
        enum Step<T> {
            Found(Vec<SocketAddr>),
            Tried(SocketAddr, Result<T, Failure>),
        }

        let mut steps = JoinSet::new();
        let mut tried = BTreeSet::new();
        let mut try_at = |steps: &mut JoinSet<Step<T>>, address: SocketAddr| {
            if !tried.insert(address) {
                return;
            }
            for (nth, secret) in (0..).zip(secrets) {
                let attempt = try_one(address, secret.clone());
                steps.spawn(async move {
                    tokio::time::sleep(HEAD_START * nth).await;
                    Step::Tried(address, attempt.await)
                });
            }
        };
        for place in places {
            match place {
                Place::Address(address) => try_at(&mut steps, *address),
                Place::Name(name) => {
                    let (resolver, name) = (self.resolver.clone(), name.clone());
                    steps.spawn(async move { Step::Found(look_up(&*resolver, &name).await) });
                }
            }
        }

        let mut failed = Failure::NoAnswer;
        let mut answered = BTreeSet::new();
        while let Some(step) = steps.join_next().await {
            match step {
                Ok(Step::Found(addresses)) => {
                    for address in addresses {
                        try_at(&mut steps, address);
                    }
                }
                Ok(Step::Tried(_, Ok(opened))) => return Ok(opened),
                Ok(Step::Tried(_, Err(Failure::NoAnswer))) => {}
                Ok(Step::Tried(_, Err(failure))) if failure.is_final(node) => return Err(failure),
                Ok(Step::Tried(address, Err(failure))) => {
                    answered.insert(address);
                    failed = failure;
                }
                Err(error) => debug!("an attempt to connect did not finish: {error}"),
            }
        }
        self.note_silence(&tried - &answered);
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
            Self::State { .. } => true,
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
