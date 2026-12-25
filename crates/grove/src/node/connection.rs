use std::{fmt, net::SocketAddr, sync::Arc, time::Duration};

use noq::{Connecting, ConnectionError, PathId};
use snafu::Snafu;
use tokio::{sync::watch, time::timeout};
use tracing::{debug, warn};

use super::{Event, Inner, streams};
use crate::{
    book::ConnectionNumber,
    handshake::{Handshake, Outcome, Refused},
    id::{MeshId, NodeId},
    key::strongest,
    secret::SecretId,
    state::StateError,
    statement::{Signed, Statement},
    transport::{Arrival, REFUSED},
    trust::{CannotTell, NodeType, Standing},
};

// spec: MWIR#connection-opening
pub(super) const HANDSHAKE_LIMIT: Duration = Duration::from_secs(30);

// spec: MWIR#counter-refusals
const REFUSAL_LIMIT: Duration = Duration::from_secs(30);

/// How long the refused end gets to read a refusal that has reached it, before
/// the closing of the connection takes that away.
const READING_LIMIT: Duration = Duration::from_secs(1);

/// How a connection stands with the other end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reception {
    Waiting,
    /// It has opened its statement stream, so it has not refused.
    Welcome,
    /// It refused this node's counter.
    CounterRefused,
}

struct Shared {
    quic: noq::Connection,
    local: NodeId,
    peer: NodeId,
    peer_type: NodeType,
    secret: SecretId,
    /// Where the other end was when the connection opened.
    first_address: SocketAddr,
    reception: watch::Sender<Reception>,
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
        self.0.peer_type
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
    pub fn remote_address(&self) -> SocketAddr {
        self.0
            .quic
            .path(PathId::ZERO)
            .and_then(|path| path.remote_address().ok())
            .unwrap_or(self.0.first_address)
    }

    pub fn is_closed(&self) -> bool {
        self.0.quic.close_reason().is_some()
    }

    pub async fn closed(&self) {
        self.0.quic.closed().await;
    }

    pub fn close(&self) {
        // spec: MWIR#connection-checks
        self.0.quic.close(REFUSED, b"");
    }

    pub(super) fn quic(&self) -> &noq::Connection {
        &self.0.quic
    }

    pub(super) fn number(&self) -> ConnectionNumber {
        self.0.quic.stable_id()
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
}

impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Connection({} at {})",
            self.peer(),
            self.remote_address()
        )
    }
}

/// Why a connection came to nothing.
#[derive(Debug, Snafu)]
pub(super) enum Failure {
    #[snafu(display("nothing answered"))]
    NoAnswer,
    #[snafu(display("the connection was lost: {source}"))]
    Lost { source: ConnectionError },
    #[snafu(display("the other end's certificate was refused: {source}"))]
    Certificate { source: Refused },
    #[snafu(display("the mesh keys are not of the strongest algorithm both ends accept"))]
    WeakAlgorithm,
    #[snafu(display("{peer} is not trusted"))]
    NotTrusted { peer: NodeId },
    #[snafu(display("{source}"), context(false))]
    CannotTell { source: CannotTell },
    #[snafu(display("{peer} is this node itself"))]
    Itself { peer: NodeId },
    #[snafu(display("{peer} presented an old mesh key statement, and has been told"))]
    CounterBehind { peer: NodeId },
    #[snafu(display("{source}"), context(false))]
    State { source: StateError },
}

/// What a connection being opened is under, and who it is with.
pub(super) struct Terms {
    pub(super) handshake: Arc<Handshake>,
    pub(super) local: NodeId,
    pub(super) secret: SecretId,
}

/// Why a node that finished the handshake is refused all the same.
enum Refusal {
    /// It is told of a counter it has signed before.
    Counter(Box<Statement>),
    Silent(Failure),
}

impl<F: Into<Failure>> From<F> for Refusal {
    fn from(failure: F) -> Self {
        Self::Silent(failure.into())
    }
}

impl Inner {
    /// What to show and ask of the other end of a connection.
    pub(super) fn terms(
        &self,
        local: NodeId,
        presenting: MeshId,
        secret: SecretId,
        required: Option<MeshId>,
        node: Option<NodeId>,
    ) -> Terms {
        let changing = self.changing.lock().unwrap();
        let credentials = changing
            .credentials
            .get(&(local, presenting))
            .cloned()
            .unwrap_or_default();
        Terms {
            handshake: Handshake::new(self.accepted.clone(), credentials, required, node),
            local,
            secret,
        }
    }

    /// Take a connection from its first packets to where it can be used.
    pub(super) async fn establish(
        self: &Arc<Self>,
        connecting: Connecting,
        terms: Terms,
    ) -> Result<Connection, Failure> {
        let first_address = connecting.remote_address();
        // spec: MWIR#connection-opening
        let quic = match timeout(HANDSHAKE_LIMIT, connecting).await {
            Err(_) | Ok(Err(ConnectionError::TimedOut)) => return Err(Failure::NoAnswer),
            Ok(Err(source)) => {
                return Err(match terms.handshake.refused() {
                    Some(source) => Failure::Certificate { source },
                    None => Failure::Lost { source },
                });
            }
            Ok(Ok(quic)) => quic,
        };
        let Some(outcome) = terms.handshake.outcome() else {
            quic.close(REFUSED, b"");
            return Err(Failure::NoAnswer);
        };

        let peer = outcome.shown.identity.node_id();
        match self.check(outcome) {
            Ok(peer_type) => Ok(Connection(Arc::new(Shared {
                quic,
                local: terms.local,
                peer,
                peer_type,
                secret: terms.secret,
                first_address,
                reception: watch::Sender::new(Reception::Waiting),
            }))),
            Err(Refusal::Silent(failure)) => {
                quic.close(REFUSED, b"");
                Err(failure)
            }
            Err(Refusal::Counter(highest)) => {
                self.refuse_counter(&quic, terms.local, &highest).await;
                Err(Failure::CounterBehind { peer })
            }
        }
    }

    /// The checks that every connection passes before anything else is done
    /// with it.
    // spec: MWIR#connection-checks
    fn check(&self, outcome: Outcome) -> Result<NodeType, Refusal> {
        let shown = outcome.shown;
        let peer = shown.identity.node_id();
        let strongest = strongest(&self.accepted.mesh, &shown.mesh_key.mesh_algorithms);
        if strongest != Some(outcome.presented) || strongest != Some(shown.mesh_key.key.algorithm())
        {
            return Err(Failure::WeakAlgorithm.into());
        }

        if self.identity(peer).is_some() {
            return Err(Failure::Itself { peer }.into());
        }
        let peer_type = match self.trust.standing(peer).map_err(Failure::from)? {
            Standing::Trusted(peer_type) => peer_type,
            Standing::NotTrusted => return Err(Failure::NotTrusted { peer }.into()),
        };

        // spec: MIDN#counters
        let counter = shown.mesh_key.counter;
        let book = &mut self.changing.lock().unwrap().book;
        let highest = book.highest_seen(peer);
        if let Some((highest, signed)) = highest
            && counter < highest
        {
            return Err(Refusal::Counter(Box::new(signed.statement.clone())));
        }
        if highest.is_none_or(|(highest, _)| counter > highest) {
            book.note_seen(Signed {
                key: shown.identity,
                statement: shown.statement,
            })
            .map_err(Failure::from)?;
        }
        Ok(peer_type)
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
            if let Some(statement) = streams::receive_refusal(quic).await {
                self.hear_refusal(local, &statement).await;
            }
            std::future::pending::<()>().await;
        };
        tokio::select! {
            () = send => {}
            () = receive => {}
        }
        quic.close(REFUSED, b"");
    }

    /// Act on a refusal of this node's counter, and say whether it was one.
    // spec: MIDN#counters
    pub(super) async fn hear_refusal(&self, local: NodeId, statement: &[u8]) -> bool {
        let handed = self
            .identity(local)
            .and_then(|identity| Statement::verify(statement, identity.public()).ok());
        let Some(crate::statement::Content::MeshKey(said)) =
            handed.as_ref().and_then(Statement::understood)
        else {
            return false;
        };
        if let Err(error) = self.overtaken(local, said.counter).await {
            warn!("could not recover from being overtaken: {error}");
            return false;
        }
        true
    }

    /// Set going what every connection carries, for as long as it is open.
    pub(super) fn carry(self: &Arc<Self>, connection: &Connection) {
        let number = connection.number();
        self.changing
            .lock()
            .unwrap()
            .connections
            .insert(number, connection.clone());
        // Trust can have gone between the check and the connection being where
        // `trust_changed` finds it.
        if let Ok(Standing::NotTrusted) = self.trust.standing(connection.peer()) {
            connection.close();
        }

        let inner = self.clone();
        let connection = connection.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = connection.closed() => {}
                ((), ()) = async {
                    tokio::join!(
                        inner.send_statements(&connection),
                        inner.receive_streams(&connection),
                    )
                } => {}
            }
            inner.changing.lock().unwrap().connections.remove(&number);
        });
    }

    /// Answer everyone who opens a connection under an accepted secret.
    pub(super) async fn answer_everyone(self: Arc<Self>) {
        while let Some(arrival) = self.transport.next().await {
            let inner = self.clone();
            tokio::spawn(async move {
                let from = arrival.remote_address();
                match inner.answer(arrival).await {
                    Ok(connection) => inner.tell(Event::Connected(connection)).await,
                    Err(failure) => debug!(%from, "a connection came to nothing: {failure}"),
                }
            });
        }
    }

    async fn answer(self: &Arc<Self>, arrival: Arrival) -> Result<Connection, Failure> {
        // spec: MWIR#first-packets
        // spec: MIDN#several-identities
        let local = self
            .identities
            .iter()
            .map(|identity| identity.node_id())
            .find(|node| arrival.is_for(*node))
            .unwrap_or_else(|| self.primary().node_id());
        let secret = arrival.secret().id();
        let (presenting, required) = {
            let changing = self.changing.lock().unwrap();
            let besides = changing
                .besides
                .iter()
                .find(|besides| besides.secret == *arrival.secret());
            match besides {
                // spec: MWIR#node-certificates
                Some(besides) => (besides.left.unwrap_or(self.mesh), besides.left),
                None => (self.mesh, Some(self.mesh)),
            }
        };
        let terms = self.terms(local, presenting, secret, required, None);
        let connecting = arrival
            .accept(terms.handshake.server())
            .map_err(|source| Failure::Lost { source })?;
        let connection = self.establish(connecting, terms).await?;
        self.carry(&connection);
        Ok(connection)
    }
}
