use std::{
    fmt,
    net::SocketAddr,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use noq::{ConnectionError, PathId, TransportErrorCode};
use rustls::AlertDescription;
use snafu::Snafu;
use tokio::{
    sync::watch,
    time::{Instant, timeout},
};
use tracing::{debug, error, warn};

use super::{
    Allowance, Changing, Event, Inner,
    held::{Asks, Buckets, Ends, Named, Summary},
    refusing::UnknownKinds,
    relaying::{Onwards, PathEnd},
    services::{LargePackets, Packets},
    streams,
};
use crate::{
    address::{MESH_PORT, canonical},
    book::{ConnectionNumber, Proposal, ToPass},
    certificate::Shown,
    handshake::{Handshake, Refused},
    id::NodeId,
    key::strongest,
    secret::SecretId,
    state::{ReachedAddress, StateError},
    statement::{Content, Signed, Statement, Unverified},
    transport::{Arrival, Closing, Connecting, allow, is_relayed},
    trust::{NodeType, Standing},
};

// spec: MWIR#connection-opening
const HANDSHAKE_LIMIT: Duration = Duration::from_secs(30);

// spec: MWIR#counter-refusals
const REFUSAL_LIMIT: Duration = Duration::from_secs(30);

/// How long the refused end gets to read a refusal that has reached it, before
/// the closing of the connection takes that away.
const READING_LIMIT: Duration = Duration::from_secs(1);

/// How long to wait for admissions of a node that isn't trusted.
// spec: MWIR#untrusted-nodes
pub(super) const ADMISSIONS_LIMIT: Duration = Duration::from_secs(30);

/// How a connection stands with the other end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reception {
    Waiting,
    /// It has opened its statement stream, so it has not refused.
    Welcome,
    /// It refused this node's counter.
    CounterRefused,
}

/// What the other end has said so far of what it holds.
// spec: MWIR#held-statements
#[derive(Clone, Default)]
pub(super) struct Compared {
    /// Whether it asked for this node's own admissions alone.
    pub(super) asked_alone: bool,
    pub(super) summary: Option<Arc<Summary>>,
    pub(super) listed: Option<Arc<Buckets>>,
    pub(super) named: Option<Arc<Named>>,
}

/// How a connection came to an end.
// spec: MWIR#closing-connections
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// This node closed it.
    Here,
    /// The other end refused this one.
    Refused,
    /// The other end had no use for it, and is still within reach.
    OutOfUse,
    /// The other end asked for it to be opened again.
    Again,
    /// The two run versions that don't work together.
    // spec: MWIR#versions-that-do-not-work-together
    Incompatible,
    /// It was lost, or closed for a reason not known here.
    Lost,
}

struct Shared {
    quic: noq::Connection,
    number: ConnectionNumber,
    local: NodeId,
    peer: NodeId,
    /// The type of the other end, once it is trusted.
    peer_type: watch::Sender<Option<NodeType>>,
    /// The mesh key statement it presented.
    presented: Signed,
    /// The counter that this end presented.
    counter: u64,
    /// Goes off when the other end has presented a higher counter on another
    /// connection.
    outdone: watch::Sender<()>,
    secret: SecretId,
    /// What the other end may have once it is trusted.
    allowance: Allowance,
    /// Where the other end was when the connection opened.
    first_address: SocketAddr,
    /// The path through relays that it goes over, where it does.
    path: Option<Arc<PathEnd>>,
    opened: Instant,
    /// Whether this end closed it for being out of use.
    out_of_use: AtomicBool,
    reception: watch::Sender<Reception>,
    compared: watch::Sender<Compared>,
    /// How many statements have been sent on it.
    #[cfg(test)]
    passed_on: AtomicUsize,
    unknown_kinds: UnknownKinds,
    /// How many connections to services it carries, and paths through relays.
    carries: AtomicUsize,
    onwards: Onwards,
    packets: Packets,
    large_packets: LargePackets,
}

/// An open connection with a node that is trusted.
#[derive(Clone)]
pub struct Connection(Arc<Shared>);

impl Connection {
    /// The node at the other end.
    pub fn peer(&self) -> NodeId {
        self.0.peer
    }

    pub fn peer_type(&self) -> NodeType {
        let peer_type = *self.0.peer_type.borrow();
        peer_type.expect("nothing asks this of a connection before its other end is trusted")
    }

    /// Which of this node's identities the connection is with.
    pub fn local(&self) -> NodeId {
        self.0.local
    }

    /// The stealth secret the connection was opened under.
    // spec: MWIR#first-packets
    pub fn opened_under(&self) -> SecretId {
        self.0.secret
    }

    /// Where the other end is, which can change while the connection is open.
    /// Nothing where the connection goes through relays.
    pub fn remote_address(&self) -> Option<SocketAddr> {
        let path = self.0.quic.path(PathId::ZERO);
        let address = path.and_then(|path| path.remote_address().ok());
        self.is_direct()
            .then(|| address.map_or(self.0.first_address, canonical))
    }

    /// The relays it goes through, in order from this node, and none where it is
    /// direct.
    pub fn relays(&self) -> &[NodeId] {
        self.0.path.as_deref().map_or(&[], PathEnd::relays)
    }

    pub(super) fn is_direct(&self) -> bool {
        self.0.path.is_none()
    }

    pub fn is_closed(&self) -> bool {
        self.0.quic.close_reason().is_some()
    }

    /// Wait until it has ended, and say how it did.
    // spec: MWIR#closing-connections
    pub async fn closed(&self) -> End {
        End::of(&self.0.quic.closed().await)
    }

    /// Close it for being out of use. The other end goes on taking this node to
    /// be within reach.
    // spec: MCON#open-connections
    pub fn close(&self) {
        self.close_as(Closing::OutOfUse);
    }

    pub(super) fn close_as(&self, closing: Closing) {
        if closing == Closing::OutOfUse {
            self.0.out_of_use.store(true, Ordering::Relaxed);
        }
        self.0.quic.close(closing.code(), b"");
    }

    /// Whether either end closed it for having no use for it.
    // spec: MCON#open-connections
    fn was_out_of_use(&self) -> bool {
        self.0.out_of_use.load(Ordering::Relaxed)
            || self
                .0
                .quic
                .close_reason()
                .is_some_and(|reason| End::of(&reason) == End::OutOfUse)
    }

    pub(super) fn was_closed_here(&self) -> bool {
        matches!(
            self.0.quic.close_reason(),
            Some(ConnectionError::LocallyClosed)
        )
    }

    pub(super) fn quic(&self) -> &noq::Connection {
        &self.0.quic
    }

    pub(super) fn downgrade(&self) -> WeakConnection {
        WeakConnection(Arc::downgrade(&self.0))
    }

    pub(super) fn unknown_kinds(&self) -> &UnknownKinds {
        &self.0.unknown_kinds
    }

    pub(super) fn number(&self) -> ConnectionNumber {
        self.0.number
    }

    pub(super) fn opened(&self) -> Instant {
        self.0.opened
    }

    // spec: MCON#open-connections
    pub(super) fn carries(&self) -> &AtomicUsize {
        &self.0.carries
    }

    pub(super) fn onwards(&self) -> &Onwards {
        &self.0.onwards
    }

    pub(super) fn packets(&self) -> &Packets {
        &self.0.packets
    }

    pub(super) fn large_packets(&self) -> &LargePackets {
        &self.0.large_packets
    }

    pub(super) fn is_opener(&self) -> bool {
        self.0.quic.side().is_client()
    }

    /// The node that opened it.
    pub(super) fn opener(&self) -> NodeId {
        match self.is_opener() {
            true => self.0.local,
            false => self.0.peer,
        }
    }

    pub(super) fn ends(&self) -> Ends {
        [self.0.local, self.0.peer]
    }

    pub(super) fn is_trusted(&self) -> bool {
        self.0.peer_type.borrow().is_some()
    }

    pub(super) fn trust(&self, peer_type: NodeType) {
        self.0.peer_type.send_if_modified(|now| {
            if now.is_none() {
                allow(&self.0.quic, self.0.allowance);
            }
            let changed = *now != Some(peer_type);
            *now = Some(peer_type);
            changed
        });
    }

    /// Wait until the other end is trusted, and say whether that came about
    /// before the connection ended.
    pub(super) async fn trusted(&self) -> bool {
        let mut peer_type = self.0.peer_type.subscribe();
        tokio::select! {
            biased;
            trusted = peer_type.wait_for(Option::is_some) => trusted.is_ok(),
            _ = self.closed() => false,
        }
    }

    /// The counter that the other end presented.
    // spec: MIDN#counters
    pub(super) fn peer_counter(&self) -> u64 {
        match self.0.presented.statement.regardless_of_limits() {
            Content::MeshKey(said) => said.counter,
            _ => 0,
        }
    }

    pub(super) fn outdone(&self) -> watch::Receiver<()> {
        self.0.outdone.subscribe()
    }

    /// Have whatever waits on an older connection with the same peer look again,
    /// now that this one can be used.
    // spec: MWIR#connections-over-several-paths
    pub(super) fn outdo(&self, changing: &Changing) {
        let others = changing.connections.values();
        for other in others.filter(|other| other.peer() == self.peer()) {
            if other.peer_counter() < self.peer_counter() {
                other.0.outdone.send_replace(());
            }
        }
    }

    /// What the counters that the two ends presented add up to, which is the
    /// same at either end.
    // spec: MWIR#connections-over-several-paths
    pub(super) fn counters(&self) -> u128 {
        u128::from(self.0.counter) + u128::from(self.peer_counter())
    }

    /// Take the counter that the other end presented as the highest seen from
    /// it, and say whether it is no lower than that.
    // spec: MIDN#counters
    pub(super) fn accept_counter(&self, changing: &mut Changing) -> Result<bool, StateError> {
        let peer = self.0.peer;
        let shown = self.peer_counter();
        changing.save_with(|changing| {
            let highest = changing.book.highest_seen(peer);
            let highest = highest.map(|(highest, _)| highest);
            let proposal = match highest == Some(shown) {
                true => Proposal::default(),
                false => changing.book.note_seen(self.0.presented.clone()),
            };
            Ok(match highest.is_some_and(|highest| shown < highest) {
                true => (Proposal::default(), false),
                false => (proposal, true),
            })
        })
    }

    pub(super) fn received(&self, reception: Reception) {
        self.0.reception.send_if_modified(|now| {
            let first = *now == Reception::Waiting;
            if first {
                *now = reception;
            }
            first
        });
    }

    /// How the other end took the connection, once it shows.
    pub(super) async fn reception(&self) -> Reception {
        let mut reception = self.0.reception.subscribe();
        tokio::select! {
            shown = reception.wait_for(|now| *now != Reception::Waiting) => {
                shown.map_or(Reception::Waiting, |shown| *shown)
            }
            _ = self.closed() => *self.0.reception.borrow(),
        }
    }

    #[cfg(test)]
    pub(super) fn passed_on(&self) -> usize {
        self.0.passed_on.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(super) fn note_passed_on(&self) {
        self.0.passed_on.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn compared(&self) -> watch::Receiver<Compared> {
        self.0.compared.subscribe()
    }

    /// Take in more of what the other end says it holds.
    pub(super) fn compare(&self, take_in: impl FnOnce(&mut Compared)) {
        self.0.compared.send_modify(take_in);
    }
}

/// Whether a handshake was broken off with an alert that says that the two ends
/// have too little in common.
// spec: MWIR#versions-that-do-not-work-together
fn is_of_versions(code: TransportErrorCode) -> bool {
    [
        AlertDescription::NoApplicationProtocol,
        AlertDescription::HandshakeFailure,
        AlertDescription::ProtocolVersion,
    ]
    .into_iter()
    .any(|alert| code == TransportErrorCode::crypto(alert.into()))
}

/// A connection, for what is not to keep hold of it.
pub(super) struct WeakConnection(Weak<Shared>);

impl WeakConnection {
    pub(super) fn upgrade(&self) -> Option<Connection> {
        self.0.upgrade().map(Connection)
    }
}

impl End {
    pub(super) fn of(error: &ConnectionError) -> Self {
        let code = match error {
            ConnectionError::LocallyClosed => return Self::Here,
            ConnectionError::ApplicationClosed(closed) => closed.error_code,
            // spec: MWIR#versions-that-do-not-work-together
            ConnectionError::ConnectionClosed(closed) if is_of_versions(closed.error_code) => {
                return Self::Incompatible;
            }
            ConnectionError::TransportError(broken) if is_of_versions(broken.code) => {
                return Self::Incompatible;
            }
            _ => return Self::Lost,
        };
        match Closing::ALL
            .into_iter()
            .find(|closing| closing.code() == code)
        {
            Some(Closing::Refused) => Self::Refused,
            Some(Closing::OutOfUse) => Self::OutOfUse,
            Some(Closing::Again) => Self::Again,
            Some(Closing::Incompatible) => Self::Incompatible,
            None => Self::Lost,
        }
    }
}

impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.remote_address() {
            Some(address) => write!(f, "Connection({} at {address})", self.peer()),
            None => write!(f, "Connection({} through {:?})", self.peer(), self.relays()),
        }
    }
}

/// Why a connection came to nothing.
#[derive(Debug, Snafu)]
pub(super) enum Failure {
    #[snafu(display("nothing answered"))]
    NoAnswer,
    #[snafu(display("this node has as many connections as it may"))]
    NoRoom,
    #[snafu(display("the connection was lost: {source}"))]
    Lost { source: ConnectionError },
    #[snafu(display("the other end's certificate was refused: {source}"))]
    Certificate { source: Refused },
    #[snafu(display("the two nodes run versions that do not work together"))]
    Incompatible,
    #[snafu(display("{peer} is not trusted"))]
    NotTrusted { peer: NodeId },
    #[snafu(display("{peer} is this node itself"))]
    Itself { peer: NodeId },
    #[snafu(display("{peer} presented an old mesh key statement, and has been told"))]
    CounterBehind { peer: NodeId },
    #[snafu(display("{source}"), context(false))]
    State { source: StateError },
}

impl Failure {
    /// How to close the connection that it came of.
    // spec: MWIR#connection-checks
    pub(super) fn closing(&self) -> Closing {
        match self {
            Self::Incompatible => Closing::Incompatible,
            _ => Closing::Refused,
        }
    }
}

/// A connection just opened, closed again unless it is [taken](Self::take).
///
/// Several can be opened at once to reach one node, and only one is wanted.
pub(super) struct Opened(Option<Connection>);

impl Opened {
    pub(super) fn take(mut self) -> Connection {
        self.0.take().expect("held until it is taken")
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        if let Some(connection) = &self.0 {
            connection.close_as(Closing::OutOfUse);
        }
    }
}

/// A connection whose handshake has finished, and that has passed every check
/// but those of trust and of the counter.
pub(super) struct Shaken {
    pub(super) quic: noq::Connection,
    pub(super) shown: Shown,
    pub(super) local: NodeId,
    counter: u64,
    secret: SecretId,
    pub(super) address: SocketAddr,
    pub(super) is_local: bool,
    path: Option<Arc<PathEnd>>,
}

impl Inner {
    /// What to show and ask of the other end of a connection.
    pub(super) fn handshake(&self, local: NodeId, node: Option<NodeId>) -> Arc<Handshake> {
        let credentials = self.shown(&mut self.changing.lock().unwrap(), local);
        Handshake::new(self.accepted.clone(), credentials, node)
    }

    /// Take a connection that another node opens, as `local`. Where this node
    /// has as many as it may, there is no answer, and whoever it is tries again.
    pub(super) async fn accept(&self, arrival: Arrival, local: NodeId) -> Result<Shaken, Failure> {
        let Ok(_under_way) = self.handshakes.try_acquire() else {
            arrival.ignore();
            return Err(Failure::NoRoom);
        };
        if self.changing.lock().unwrap().connections.len() >= self.limits.connections {
            arrival.ignore();
            return Err(Failure::NoRoom);
        }
        let (handshake, id) = (self.handshake(local, None), arrival.secret().id());
        let connecting = arrival
            .accept(handshake.server())
            .map_err(|source| Failure::Lost { source })?;
        self.shake_hands(connecting, &handshake, local, id).await
    }

    pub(super) async fn shake_hands(
        &self,
        connecting: Connecting,
        handshake: &Handshake,
        local: NodeId,
        secret: SecretId,
    ) -> Result<Shaken, Failure> {
        let address = canonical(connecting.remote_address());
        let path = match is_relayed(address) {
            // It may have closed already.
            true => Some(self.relaying.end_at(address).ok_or(Failure::NoAnswer)?),
            false => None,
        };
        // spec: MWIR#connection-opening
        let quic = match timeout(HANDSHAKE_LIMIT, connecting).await {
            Err(_) | Ok(Err(ConnectionError::TimedOut)) => return Err(Failure::NoAnswer),
            Ok(Err(source)) => {
                let refused = handshake.refused();
                if End::of(&source) == End::Incompatible {
                    if let Some(refused) = refused {
                        debug!(%address, "broke a handshake off: {refused}");
                    }
                    return Err(Failure::Incompatible);
                }
                return Err(match refused {
                    Some(source) => Failure::Certificate { source },
                    None => Failure::Lost { source },
                });
            }
            Ok(Ok(quic)) => quic,
        };
        let refuse = |failure: Failure| {
            quic.close(failure.closing().code(), b"");
            Err(failure)
        };
        let Some(outcome) = handshake.outcome() else {
            return refuse(Failure::NoAnswer);
        };

        // spec: MWIR#connection-checks
        let shown = outcome.shown;
        let strongest = strongest(&self.accepted.mesh, &shown.mesh_key.mesh_algorithms);
        if strongest != Some(outcome.presented) || strongest != Some(shown.mesh_key.key.algorithm())
        {
            return refuse(Failure::Incompatible);
        }
        let peer = shown.identity.node_id();
        if self.changing.lock().unwrap().identity(peer).is_some() {
            return refuse(Failure::Itself { peer });
        }
        Ok(Shaken {
            quic,
            shown,
            local,
            counter: outcome.counter,
            secret,
            address,
            is_local: self.is_local(address),
            path,
        })
    }

    /// Take a connection from the end of its handshake to where it can be used.
    pub(super) async fn establish(self: &Arc<Self>, shaken: Shaken) -> Result<Opened, Failure> {
        let peer = shaken.shown.identity.node_id();
        let standing = self.standing(peer);
        if matches!(standing, Standing::Trusted(_)) {
            self.check_counter(&shaken).await?;
        }

        let connection = Connection(Arc::new(Shared {
            quic: shaken.quic,
            number: self.next_connection(),
            local: shaken.local,
            peer,
            peer_type: watch::Sender::new(None),
            presented: Signed {
                key: shaken.shown.identity.into(),
                statement: shaken.shown.statement,
            },
            counter: shaken.counter,
            outdone: watch::Sender::new(()),
            secret: shaken.secret,
            allowance: self.limits.for_peers(),
            first_address: shaken.address,
            path: shaken.path,
            opened: Instant::now(),
            out_of_use: AtomicBool::new(false),
            reception: watch::Sender::new(Reception::Waiting),
            compared: watch::Sender::default(),
            #[cfg(test)]
            passed_on: AtomicUsize::new(0),
            unknown_kinds: UnknownKinds::default(),
            carries: AtomicUsize::new(0),
            onwards: Onwards::default(),
            packets: Packets::default(),
            large_packets: LargePackets::default(),
        }));
        let refuse = || {
            connection.close_as(Closing::Refused);
            Err(Failure::NotTrusted { peer })
        };
        match standing {
            Standing::Trusted(_) => {}
            // spec: MWIR#untrusted-nodes
            Standing::Removed => {
                let removals = {
                    let book = &self.changing.lock().unwrap().book;
                    let removals = book.view().removed(peer).iter();
                    removals
                        .filter_map(|removed| book.statement(removed.statement))
                        .collect::<Vec<_>>()
                };
                let removals = match self.read(&removals) {
                    Ok(removals) => removals,
                    Err(error) => {
                        connection.close_as(Closing::Refused);
                        return Err(error.into());
                    }
                };
                if streams::hand_over(&connection, &removals).await {
                    let _ = timeout(READING_LIMIT, connection.closed()).await;
                }
                return refuse();
            }
            Standing::Departed => return refuse(),
            Standing::Unknown => {
                let changing = self.changing.lock().unwrap();
                let strangers = changing.connections.values();
                if strangers.filter(|other| !other.is_trusted()).count() >= self.limits.strangers {
                    return refuse();
                }
            }
        }

        let opened = Opened(Some(connection.clone()));
        self.carry(&connection);
        self.close_past_limit(&connection);
        match timeout(ADMISSIONS_LIMIT, connection.trusted()).await {
            Ok(true) => {
                self.met(&connection);
                Ok(opened)
            }
            Ok(false) if connection.closed().await == End::Incompatible => {
                Err(Failure::Incompatible)
            }
            Ok(false) | Err(_) => refuse(),
        }
    }

    /// Refuse the other end where it shows a lower counter than it has before.
    // spec: MWIR#connection-checks
    // spec: MIDN#counters
    pub(super) async fn check_counter(self: &Arc<Self>, shaken: &Shaken) -> Result<(), Failure> {
        let peer = shaken.shown.identity.node_id();
        let highest = {
            let book = &self.changing.lock().unwrap().book;
            book.highest_seen(peer)
                .filter(|(highest, _)| shaken.shown.mesh_key.counter < *highest)
                .map(|(_, seen)| ToPass::from(seen))
        };
        let Some(highest) = highest else {
            return Ok(());
        };
        let read = self.read(&[highest]).and_then(|read| {
            // It has made way for a higher one, which the peer's next attempt
            // is measured by.
            read.into_iter()
                .next()
                .ok_or_else(|| StateError::load("a mesh key statement has just been replaced"))
        });
        let highest = match read {
            Ok(highest) => highest.statement,
            Err(error) => {
                shaken.quic.close(Closing::Refused.code(), b"");
                return Err(error.into());
            }
        };
        self.refuse_counter(&shaken.quic, shaken.local, &highest)
            .await;
        Err(Failure::CounterBehind { peer })
    }

    // spec: MWIR#counter-refusals
    async fn refuse_counter(
        self: &Arc<Self>,
        quic: &noq::Connection,
        local: NodeId,
        highest: &Statement,
    ) {
        let send = async {
            match timeout(REFUSAL_LIMIT, streams::send_refusal(quic, highest)).await {
                Ok(Ok(())) => {
                    let _ = timeout(READING_LIMIT, quic.closed()).await;
                }
                Ok(Err(error)) => debug!("could not refuse a counter: {error}"),
                Err(_) => {}
            }
        };
        // spec: MWIR#connection-checks
        let receive = async {
            loop {
                let statement = streams::receive_refusal(quic).await;
                self.hear_refusal(local, &statement).await;
            }
        };
        tokio::select! {
            () = send => {}
            () = receive => {}
        }
        quic.close(Closing::Refused.code(), b"");
    }

    /// Act on a refusal of this node's counter, and say whether it was one.
    // spec: MIDN#counters
    pub(super) async fn hear_refusal(&self, local: NodeId, statement: &[u8]) -> bool {
        // spec: MWIR#counter-refusals
        let counter = {
            let changing = self.changing.lock().unwrap();
            let statement = Unverified::decode(statement).ok();
            let identity = changing.identity(local);
            statement.and_then(|statement| statement.counter(identity?.public()))
        };
        let Some(counter) = counter else {
            return false;
        };
        if let Err(error) = self.overtaken(local, counter).await {
            warn!("could not recover from being overtaken: {error}");
            return false;
        }
        true
    }

    /// Set going what every connection carries, for as long as it is open.
    fn carry(self: &Arc<Self>, connection: &Connection) {
        let number = connection.number();
        {
            let changing = &mut *self.changing.lock().unwrap();
            changing.connections.insert(number, connection.clone());
            self.follow(changing, connection);
        }

        let inner = self.clone();
        let connection = connection.clone();
        tokio::spawn(async move {
            tokio::join!(
                async {
                    tokio::select! {
                        _ = connection.closed() => {}
                        () = inner.send_statements(&connection) => {}
                    }
                },
                async {
                    tokio::select! {
                        _ = connection.closed() => {}
                        () = inner.learn_from(&connection) => {}
                    }
                },
                async {
                    tokio::select! {
                        _ = connection.closed() => {}
                        () = inner.tell_routes(&connection) => {}
                    }
                },
                async {
                    if let Some(path) = &connection.0.path {
                        tokio::select! {
                            _ = connection.closed() => {}
                            () = path.over() => connection.close_as(Closing::Again),
                        }
                    }
                },
                inner.receive_datagrams(&connection),
                // Whatever reached this node ahead of the end of the connection
                // is still taken in.
                inner.receive_streams(&connection),
            );
            let end = connection.closed().await;
            inner.parted(&connection, end);
        });
    }

    /// Remember whether this node and another run versions that work together, as
    /// far as the last that was met of it shows.
    // spec: MWIR#versions-that-do-not-work-together
    pub(super) fn note_versions(&self, node: NodeId, work_together: bool) {
        let is_changed = {
            let incompatible = &mut self.changing.lock().unwrap().incompatible;
            match work_together {
                true => incompatible.remove(&node),
                false => incompatible.insert(node),
            }
        };
        if is_changed {
            self.stir();
        }
    }

    /// Go on from a connection having opened with a node that is trusted.
    fn met(&self, connection: &Connection) {
        let (peer, address) = (connection.peer(), connection.remote_address());
        let noted = {
            let changing = &mut *self.changing.lock().unwrap();
            changing.ended.remove(&peer);
            let announced = changing.book.announced(peer);
            // Where a node behind address translation calls from is no place to
            // reach it.
            let leads_back = |address: &SocketAddr| {
                connection.is_opener()
                    || address.port() == MESH_PORT
                    || announced.is_some_and(|said| said.addresses.contains(address))
            };
            let reached = address.filter(leads_back).map(|address| ReachedAddress {
                address,
                local: self.is_local(address),
            });
            changing.reached_by_relays.remove(&peer);
            match changing.book.has_left() {
                true => Ok(()),
                false => changing
                    .save(|changing| changing.book.note_met(peer, reached))
                    .map(drop),
            }
        };
        if let Err(error) = noted {
            error!("could not remember where a node was reached: {error}");
        }
        if let Some(address) = address {
            self.silences.lock().unwrap().break_at(address);
        }
        self.use_up(peer);
        self.judged();
        self.announce_if_old();
    }

    /// Go on from the end of a connection.
    fn parted(&self, connection: &Connection, end: End) {
        let peer = connection.peer();
        if end == End::Incompatible && connection.is_opener() {
            self.note_versions(peer, false);
        }
        {
            let changing = &mut *self.changing.lock().unwrap();
            changing.connections.remove(&connection.number());
            changing.seen_at.remove(&connection.number());
            let is_last = !changing.connected().contains(&peer);
            // spec: MCON#open-connections
            let idle = connection.was_out_of_use();
            let number = connection.number();
            self.relaying
                .table(|table| table.parted(peer, number, is_last, idle));
            changing.put_off_after(connection, end, is_last);
            if connection.is_trusted() && is_last {
                changing.ended.insert(peer, end);
                if idle && !connection.is_direct() {
                    changing.reached_by_relays.insert(peer);
                }
                if !changing.book.has_left()
                    && let Err(error) =
                        changing.save(|changing| changing.book.note_apart(peer, idle))
                {
                    error!("could not remember when a node was last connected: {error}");
                }
            }
        }
        self.stir();
    }

    /// Answer everyone who opens a connection under an accepted secret.
    pub(super) async fn answer_everyone(self: Arc<Self>) {
        while let Some(arrival) = self.transport.next().await {
            let inner = self.clone();
            self.spawn(async move {
                let from = arrival.remote_address();
                match inner.answer(arrival).await {
                    Ok(Some(connection)) => inner.tell(Event::Connected(connection)).await,
                    Ok(None) => {}
                    Err(failure) => debug!(%from, "a connection came to nothing: {failure}"),
                }
            });
        }
    }

    async fn answer(self: &Arc<Self>, arrival: Arrival) -> Result<Option<Connection>, Failure> {
        let (local, invite) = {
            let changing = self.changing.lock().unwrap();
            // spec: MWIR#first-packets
            // spec: MIDN#several-identities
            let local = changing
                .identities()
                .find(|node| arrival.is_for(*node))
                .unwrap_or_else(|| changing.primary().node_id());
            let mut invites = changing.book.invites();
            let invite = invites.find(|invite| invite.secret == *arrival.secret());
            (local, invite.cloned())
        };
        if let Some(invite) = invite {
            self.answer_ticket(arrival, local, invite).await?;
            return Ok(None);
        }
        let shaken = self.accept(arrival, local).await?;
        Ok(Some(self.establish(shaken).await?.take()))
    }

    /// What this node asks of the other end, for how much it is to keep.
    // spec: MTRU#passing-on-statements
    // spec: MWIR#held-statements
    pub(super) fn asks(&self, connection: &Connection) -> Asks {
        if !connection.is_trusted() {
            Asks::Admissions
        } else if self.changing.lock().unwrap().is_host() {
            Asks::Both
        } else {
            Asks::Main
        }
    }
}
