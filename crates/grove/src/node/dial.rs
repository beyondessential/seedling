use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    future::Future,
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    time::Duration,
};

use rand::RngExt;
use snafu::Snafu;
use tokio::{task::JoinSet, time::timeout};
use tracing::debug;

use super::{
    Event, Inner,
    connection::{ADMISSIONS_LIMIT, Connection, End, Failure, Opened, Reception, Shaken},
    lookup::LeadsBy,
};
use crate::{
    address::{NamedPort, Place},
    id::NodeId,
    secret::StealthSecret,
    state::StateError,
    transport::{Closing, is_relayed},
};

/// How long the current stealth secret has to itself before a former one is
/// tried beside it, and each of those before the next. It is long enough for a
/// lost first packet to have been sent again.
const HEAD_START: Duration = Duration::from_secs(2);

/// How long the other end has to show that it takes the connection, which it may
/// do only once admissions of this node have reached it.
const WELCOME_LIMIT: Duration = ADMISSIONS_LIMIT.saturating_add(Duration::from_secs(5));

/// How often to connect again when either end has just recovered its counter.
pub(super) const ATTEMPTS: u32 = 3;
pub(super) const RECOVERING: Duration = Duration::from_millis(250);

/// Somewhere to try.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Lead {
    pub(super) place: Place,
    /// Whether an operator gave it for a peer, and so means it to be tried
    /// whichever way it leads.
    // spec: MCON#finding-peers
    pub(super) given: bool,
}

impl Lead {
    /// One that no operator gave for a peer.
    pub(super) fn found(place: Place) -> Self {
        Self {
            place,
            given: false,
        }
    }
}

/// What came of trying several places.
pub(super) struct Raced<T> {
    pub(super) outcome: Result<T, Failure>,
    /// Whether it went on until nothing was left to try, and not only until one
    /// of them settled it.
    pub(super) is_through: bool,
    /// Every address that was dialled.
    pub(super) tried: BTreeSet<SocketAddr>,
    /// What was not tried, for leading by this excluded interface.
    pub(super) left_out: BTreeMap<SocketAddr, u32>,
    /// Those of the places that were tried, as they were given. A name was
    /// where one of the addresses it led to was, or where it led to none.
    // spec: MSHM#joining
    pub(super) places: Vec<Place>,
    /// Whether the last that was met of the node to reach was a version that
    /// doesn't work with this one's. Nothing where nothing was met of it.
    // spec: MWIR#versions-that-do-not-work-together
    pub(super) is_incompatible: Option<bool>,
}

/// How long to try to reach a node directly before trying through relays as
/// well, and how much longer that can be. Two hosts that lose each other at the
/// same moment would otherwise often both open a path.
const DIRECT_ALONE: Duration = Duration::from_secs(1);
const DIRECT_LONGER: Duration = Duration::from_secs(1);

/// Why a node could not be reached.
#[derive(Debug, Snafu)]
pub(super) enum ConnectError {
    #[snafu(display("this node has no stealth secret to connect under"))]
    NoSecret,
    #[snafu(display("there is no address to try"))]
    NoAddress,
    #[snafu(display("nothing answered at any address"))]
    NoAnswer,
    #[snafu(display("no path through relays is known to {node}"))]
    NoPath { node: NodeId },
    #[snafu(display("the node that answered was refused: {reason}"))]
    Refused { reason: String },
    #[snafu(display("the node that answered refused this one"))]
    RefusedByPeer,
    #[snafu(display("the two nodes run versions that do not work together"))]
    Incompatible,
    #[snafu(display("{node} is not trusted"))]
    NotTrusted { node: NodeId },
    #[snafu(display("{source}"), context(false))]
    State { source: StateError },
    #[snafu(display("the counters of the two nodes could not be settled"))]
    Counter,
}

/// How long to try to reach a node directly before trying through relays.
pub(super) fn alone_for() -> Duration {
    DIRECT_ALONE + DIRECT_LONGER.mul_f64(rand::rng().random_range(0.0..=1.0))
}

impl Inner {
    /// Connect to a node at any of `leads`, all tried at once, under the
    /// current stealth secret and then under each former one. With no `node`
    /// given, whichever node answers is taken if it is trusted.
    // spec: MCON#rotation
    // spec: MCON#finding-peers
    pub(super) async fn connect(
        self: &Arc<Self>,
        node: Option<NodeId>,
        leads: &[Lead],
    ) -> Result<Connection, ConnectError> {
        let secrets: Vec<_> = {
            let changing = self.changing.lock().unwrap();
            let held = changing.book.secrets().iter();
            held.map(|held| held.secret.clone()).collect()
        };
        self.dial(&secrets, node, leads).await
    }

    /// Connect to a peer that has just refused this node's counter.
    ///
    /// Boxed because it is started from within a connection.
    // spec: MIDN#counters
    pub(super) fn reconnect(
        self: Arc<Self>,
        node: NodeId,
        address: Option<SocketAddr>,
    ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(async move {
            let connected = match address {
                Some(address) => {
                    let leads = {
                        let changing = self.changing.lock().unwrap();
                        changing.leads_to(node, [Place::Address(address)])
                    };
                    self.connect(Some(node), &leads).await
                }
                None => self.connect_through_relays(node).await,
            };
            match connected {
                Ok(connection) => self.tell(Event::Connected(connection)).await,
                Err(error) => debug!(%node, "could not connect again: {error}"),
            }
        })
    }

    /// Connect to a node over the best path through relays that works.
    // spec: MWIR#paths-through-relays
    pub(super) async fn connect_through_relays(
        self: &Arc<Self>,
        node: NodeId,
    ) -> Result<Connection, ConnectError> {
        let mut failed = ConnectError::NoPath { node };
        // Which paths there are to try is settled when the dial begins, so that
        // this ends however long the tries take and whatever a neighbour says
        // of its routes meanwhile; the search asks again for those that were
        // passed over.
        // spec: MWIR#paths-through-relays
        let mut paths = self.relaying.paths_to_try(node).into_iter();
        while let Some((path, open)) = self.open_one_of(node, &mut paths).await {
            let lead = Lead::found(Place::Address(open.address()));
            match self.connect(Some(node), &[lead]).await {
                Ok(connection) => {
                    open.hold_for(&connection);
                    return Ok(connection);
                }
                Err(error) => {
                    debug!(%node, relays = ?path.relays, "a path led to nothing: {error}");
                    self.pass_over(node, &path);
                    failed = error;
                }
            }
        }
        Err(failed)
    }

    /// Connect to a node directly, or through relays where that takes a while.
    // spec: MRLY#relaying
    pub(super) async fn connect_any_way(
        self: &Arc<Self>,
        node: NodeId,
    ) -> Result<Connection, ConnectError> {
        let places = self.changing.lock().unwrap().places_of(node);
        let direct = self.connect(Some(node), &places);
        let relayed = async {
            if !places.is_empty() {
                tokio::time::sleep(alone_for()).await;
            }
            self.connect_through_relays(node).await
        };
        tokio::pin!(direct, relayed);
        tokio::select! {
            connected = &mut direct => match connected {
                Ok(connection) => Ok(connection),
                Err(error) => relayed.await.map_err(|_| error),
            },
            connected = &mut relayed => match connected {
                Ok(connection) => Ok(connection),
                Err(_) => direct.await,
            },
        }
    }

    pub(super) async fn dial(
        self: &Arc<Self>,
        secrets: &[StealthSecret],
        node: Option<NodeId>,
        leads: &[Lead],
    ) -> Result<Connection, ConnectError> {
        if secrets.is_empty() {
            return NoSecretSnafu.fail();
        }
        if leads.is_empty() {
            return NoAddressSnafu.fail();
        }
        for attempt in 0..ATTEMPTS {
            tokio::time::sleep(RECOVERING * attempt).await;
            let inner = self.clone();
            let open = move |address, secret| inner.clone().open(address, secret, node);
            // A node that says it is somewhere else in the meantime is tried
            // there by the next race.
            let is_everywhere = node.is_some_and(|node| {
                let places = self.changing.lock().unwrap().places_of(node);
                let mut places = places.iter();
                places.all(|at| leads.iter().any(|lead| lead.place == at.place))
            });
            let raced = self.race(secrets, node, leads, open).await;
            // A race over paths through relays tries none of a node's own
            // addresses.
            // spec: MSHM#listing-nodes
            let is_through_relays = leads
                .iter()
                .all(|lead| matches!(lead.place, Place::Address(address) if is_relayed(address)));
            if let Some(node) = node.filter(|_| !is_through_relays) {
                self.note_left_out(node, is_everywhere, &raced);
            }
            // The last that was met of the node is the connection, where there is one.
            // spec: MWIR#versions-that-do-not-work-together
            if raced.outcome.is_err()
                && let Some((node, is_incompatible)) = node.zip(raced.is_incompatible)
            {
                self.note_versions(node, !is_incompatible);
            }
            let connection = match raced.outcome {
                Ok(opened) => opened.take(),
                Err(Failure::CounterBehind { .. }) => continue,
                Err(failure) => return Err(failure.into()),
            };
            match timeout(WELCOME_LIMIT, connection.reception()).await {
                Ok(Reception::Welcome) => return Ok(connection),
                Ok(Reception::CounterRefused) => connection.close_as(Closing::Refused),
                Ok(Reception::Waiting) => match connection.closed().await {
                    End::Incompatible => {
                        self.note_versions(connection.peer(), false);
                        return IncompatibleSnafu.fail();
                    }
                    _ => return RefusedByPeerSnafu.fail(),
                },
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
        let shaken = self.call(address, secret, local, node).await?;
        self.establish(shaken).await
    }

    /// Open a connection as `local`, with `node` where only that one will do.
    pub(super) async fn call(
        &self,
        address: SocketAddr,
        secret: StealthSecret,
        local: NodeId,
        node: Option<NodeId>,
    ) -> Result<Shaken, Failure> {
        let (handshake, id) = (self.handshake(local, node), secret.id());
        let connecting = self
            .transport
            .connect(address, secret, node, handshake.client())
            .map_err(|error| {
                debug!(%address, "could not begin to connect: {error}");
                Failure::NoAnswer
            })?;
        self.shake_hands(connecting, &handshake, local, id).await
    }

    /// Try every place under every secret, and take the first that works.
    /// Whatever else was opened is dropped.
    pub(super) async fn race<T, F>(
        self: &Arc<Self>,
        secrets: &[StealthSecret],
        node: Option<NodeId>,
        leads: &[Lead],
        try_one: impl Fn(SocketAddr, StealthSecret) -> F,
    ) -> Raced<T>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, Failure>> + Send + 'static,
    {
        enum Step<T> {
            Found(NamedPort, Vec<SocketAddr>, bool),
            Led(SocketAddr, LeadsBy),
            Tried(SocketAddr, Result<T, Failure>),
        }

        let mut steps = JoinSet::new();
        let mut found = Vec::new();
        for Lead { place, given } in leads.iter().cloned() {
            match place {
                Place::Address(address) => found.push((address, given)),
                Place::Name(name) => {
                    let inner = self.clone();
                    steps.spawn(async move {
                        let found = inner.look_up(&name).await;
                        Step::Found(name, found, given)
                    });
                }
            }
        }

        let (mut asked, mut tried) = (BTreeSet::new(), BTreeSet::new());
        let (mut answered, mut left_out) = (BTreeSet::new(), BTreeMap::new());
        let mut led_to = HashMap::new();
        let mut open = Vec::new();
        let mut failed = Failure::NoAnswer;
        let mut is_incompatible = None;
        let (outcome, is_through) = loop {
            for (address, given) in found.drain(..) {
                // A path through relays leads only to the relay it begins at.
                if given || is_relayed(address) {
                    open.push(address);
                } else if asked.insert(address) {
                    // spec: MCON#finding-peers
                    let inner = self.clone();
                    steps.spawn(async move { Step::Led(address, inner.leads_by(address).await) });
                }
            }
            for address in open.drain(..) {
                if !tried.insert(address) {
                    continue;
                }
                for (nth, secret) in (0..).zip(secrets) {
                    let attempt = try_one(address, secret.clone());
                    steps.spawn(async move {
                        tokio::time::sleep(HEAD_START * nth).await;
                        Step::Tried(address, attempt.await)
                    });
                }
            }
            let Some(step) = steps.join_next().await else {
                let silent = tried.difference(&answered).copied();
                self.note_silence(silent.filter(|address| !is_relayed(*address)));
                break (Err(failed), true);
            };
            if let Ok(Step::Tried(_, Err(failure))) = &step {
                is_incompatible = failure.is_of_versions().or(is_incompatible);
            }
            match step {
                Ok(Step::Found(name, addresses, given)) => {
                    found.extend(addresses.iter().map(|address| (*address, given)));
                    led_to.insert(name, addresses);
                }
                Ok(Step::Led(address, LeadsBy::Excluded(by))) => {
                    left_out.insert(address, by);
                }
                // One that can't be told is tried, since a node that left
                // everything out would be cut off.
                Ok(Step::Led(address, LeadsBy::Clear | LeadsBy::Untold)) => open.push(address),
                Ok(Step::Tried(_, Ok(opened))) => break (Ok(opened), false),
                Ok(Step::Tried(_, Err(Failure::NoAnswer))) => {}
                Ok(Step::Tried(_, Err(failure))) if failure.is_final(node) => {
                    break (Err(failure), false);
                }
                Ok(Step::Tried(address, Err(failure))) => {
                    answered.insert(address);
                    failed = failure;
                }
                Err(error) => debug!("an attempt to connect did not finish: {error}"),
            }
        };
        // It may also have been given.
        left_out.retain(|address, _| !tried.contains(address));
        // spec: MCON#blocked-port
        let mut silences = self.silences.lock().unwrap();
        for address in left_out.keys() {
            silences.break_at(*address);
        }
        let places = leads.iter().map(|lead| &lead.place);
        let places = places.filter(|place| match place {
            Place::Address(address) => tried.contains(address),
            Place::Name(name) => led_to.get(name).is_some_and(|led| {
                led.is_empty() || led.iter().any(|address| tried.contains(address))
            }),
        });
        Raced {
            outcome,
            is_through,
            places: places.cloned().collect(),
            tried,
            left_out,
            is_incompatible,
        }
    }

    /// Remember which addresses of a node were left out, for as long as it is
    /// out of reach. A race for everywhere that the node could be says so of
    /// each of its addresses. Any other says so of those it was for, since
    /// another race may be looking at the rest at this moment.
    // spec: MSHM#listing-nodes
    fn note_left_out<T>(&self, node: NodeId, is_everywhere: bool, raced: &Raced<T>) {
        let is_changed = {
            let noted = &mut self.changing.lock().unwrap().left_out;
            let before = noted.get(&node).cloned().unwrap_or_default();
            let now = match raced {
                Raced { outcome: Ok(_), .. } => BTreeMap::new(),
                // It was cut short before it could say.
                Raced {
                    is_through: false, ..
                } => return,
                Raced { left_out, .. } if is_everywhere => left_out.clone(),
                Raced {
                    tried, left_out, ..
                } => {
                    let mut now = before.clone();
                    now.retain(|address, _| !tried.contains(address));
                    now.extend(left_out);
                    now
                }
            };
            let is_changed = before != now;
            match now.is_empty() {
                true => noted.remove(&node),
                false => noted.insert(node, now),
            };
            is_changed
        };
        if is_changed {
            self.stir();
        }
    }
}

impl Failure {
    /// Whether it comes of two versions that don't work together, or nothing
    /// where it says nothing of the node that was to be reached.
    // spec: MWIR#versions-that-do-not-work-together
    fn is_of_versions(&self) -> Option<bool> {
        match self {
            Self::Incompatible => Some(true),
            Self::Lost { .. } | Self::CounterBehind { .. } | Self::NotTrusted { .. } => Some(false),
            Self::NoAnswer
            | Self::NoRoom
            | Self::Certificate { .. }
            | Self::Itself { .. }
            | Self::State { .. } => None,
        }
    }

    /// Whether it says as much of every other way to reach the node.
    fn is_final(&self, node: Option<NodeId>) -> bool {
        match self {
            Self::CounterBehind { peer } | Self::NotTrusted { peer } | Self::Itself { peer } => {
                Some(*peer) == node
            }
            Self::State { .. } => true,
            Self::NoAnswer
            | Self::NoRoom
            | Self::Lost { .. }
            | Self::Certificate { .. }
            | Self::Incompatible => false,
        }
    }
}

impl From<Failure> for ConnectError {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::NoAnswer | Failure::NoRoom => Self::NoAnswer,
            Failure::Lost { .. } => Self::RefusedByPeer,
            Failure::NotTrusted { peer } => Self::NotTrusted { node: peer },
            Failure::State { source } => source.into(),
            Failure::CounterBehind { .. } => Self::Counter,
            Failure::Incompatible => Self::Incompatible,
            Failure::Certificate { .. } | Failure::Itself { .. } => Self::Refused {
                reason: failure.to_string(),
            },
        }
    }
}
