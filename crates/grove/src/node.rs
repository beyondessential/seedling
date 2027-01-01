//! A node of a mesh: its keys, its connections and what it passes on.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io,
    net::{IpAddr, SocketAddr, UdpSocket},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use noq::{AsyncUdpSocket, Runtime, TokioRuntime};
use rand::RngExt;
use rustls::sign::CertifiedKey;
use snafu::{OptionExt, ResultExt, Snafu, ensure};
use tokio::{
    sync::{Notify, Semaphore, mpsc, watch},
    time::Instant,
};
use tracing::{debug, error};

use crate::{
    address::{Description, Excluded, LocalAddress, NamedPort, Place, announceable},
    book::{Book, ConnectionNumber, CounterSpent, Judging, Proposal, mesh_after, mesh_of_one},
    certificate,
    handshake::Credential,
    id::NodeId,
    key::{Accepted, Algorithm, IdentityKey, MeshKey},
    port::Port,
    secret::{SecretId, StealthSecret},
    state::{Asker, HeldSecret, Revision, Saved, State, StateError},
    statement::{
        Announcement, AnnouncementNumber, Content, MeshKeyStatement, SecretEnding, SecretStatement,
        Signed, Statement,
    },
    transport::{Closing, NoPlace, Transport},
    trust::{NodeType, Standing},
};

use self::{
    admission::Joining, beacons::Called, dial::ConnectError, finding::PutOff, finding::Silences,
    lookup::ROUTES_ASKED, relaying::Relaying, services::Services,
};
#[cfg(fuzzing)]
pub(crate) use self::{
    admission::{AdmissionAnswer, AdmissionRequest, Head},
    held::{Summary, decode_buckets, decode_named},
    streams::{Signers, decode_retired},
};
pub use self::{
    admission::{Host, JoinError, Outcome, Redeemed, Refusal, Sought},
    connection::{Connection, End},
    finding::Unanswered,
    invites::{InviteError, Offer},
    limits::{Limits, LimitsError},
    lookup::{AnyRoute, Looking, Resolver, Routes, Routing, SystemResolver},
    relaying::{PathUse, RelaySettings, RelayedPair},
    searching::{Search, Searched},
    services::{
        Connected, Local, NotConnected, Open, Request, TcpTraffic, TurnedAway, UdpSender,
        UdpTraffic, Volume,
    },
    trusting::{ChangeError, Left},
    view::{About, Bearing, HeldRemoval, Peer, RemovalState, Route},
};
pub(crate) use self::{limits::Allowance, relaying::Backlog};

mod admission;
mod beacons;
mod connection;
mod datagrams;
mod dial;
mod excluding;
mod finding;
mod held;
mod invites;
mod limits;
mod lookup;
mod refusing;
mod relaying;
mod routes;
mod saving;
mod searching;
mod services;
mod streams;
mod trusting;
mod view;

#[cfg(test)]
mod tests;

/// How many things a node waits to tell the program around it.
const EVENTS: usize = 64;

/// How often a node looks at what changes with time alone.
const TICK: Duration = Duration::from_secs(60 * 60);

// spec: MCON#finding-peers
const ANNOUNCE_AFTER: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// What a node is made from.
pub struct Config {
    /// The keys of its identities, in any order. Those that its state names
    /// have to be among them, and any other is left alone.
    pub identities: Vec<IdentityKey>,
    pub announces: Announces,
    /// What it has saved, in which a mesh has to have been [begun](begin).
    pub state: Arc<dyn State>,
    pub resolver: Arc<dyn Resolver>,
    /// The local networks to look for other nodes on.
    pub networks: Vec<LocalAddress>,
    /// The interfaces to leave alone, but for what an operator asks for.
    // spec: MPRC#excluded-interfaces
    pub excluded: Excluded,
    /// Which way this machine sends. It has to be the machine's real routes
    /// where anything is excluded, or be it only later.
    pub routes: Arc<dyn Routes>,
    /// Whether to go looking for the hosts of the mesh and keep a connection
    /// with each, as a host does.
    // spec: MCON#open-connections
    pub finds_hosts: bool,
    /// How it relays for others, until it's [told otherwise](Node::set_relaying).
    pub relaying: RelaySettings,
    pub limits: Limits,
}

/// What a node says of itself to the others.
///
/// It is the node's and not the process's. Where
/// [several](crate::state::State#several-processes) run one node, each has to
/// give every address and name that any of them is reached at, or they would go
/// on replacing each other's announcements.
// spec: MWIR#announcements
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Announces {
    /// Where it can be reached, less any address that means nothing to another
    /// node.
    pub addresses: Vec<SocketAddr>,
    pub names: Vec<NamedPort>,
    pub description: Option<Description>,
}

/// Begin a mesh of one with a host in it, in state that has none yet. It is an
/// error for another process to have begun one there meanwhile.
// spec: MJN#meshes-of-one
pub fn begin(state: &dyn State, node: NodeId) -> Result<(), StateError> {
    let revision = state.load(&mut |_| {})?;
    state.save(&mesh_of_one(node), Some(revision))?;
    Ok(())
}

/// Begin a mesh of one in place of a node whose state or keys can't be read,
/// saying that somebody asked for it.
// spec: MPRC#unreadable-state
pub fn begin_again(state: &dyn State, node: NodeId, asked_by: &Asker) -> Result<(), StateError> {
    state.save(&mesh_after(None, node, asked_by), None)?;
    Ok(())
}

#[derive(Debug, Snafu)]
pub enum NodeError {
    #[snafu(display("the key of the identity {node} is missing"))]
    MissingKey { node: NodeId },
    #[snafu(display("{source}"), context(false))]
    CounterSpent { source: CounterSpent },
    #[snafu(display("{source}"), context(false))]
    State { source: StateError },
    #[snafu(display("{source}"), context(false))]
    Limits { source: LimitsError },
    #[snafu(display("the socket could not be used: {source}"))]
    Socket { source: io::Error },
    #[snafu(display("another node on the port has the identity {node}"))]
    IdentityTaken { node: NodeId },
    #[snafu(display("the port is closed"))]
    PortClosed,
    #[snafu(display("only a host signer rotates or ends a stealth secret"))]
    NotHostSigner,
    #[snafu(display("the mesh has no stealth secret yet"))]
    NoSecret,
    #[snafu(display("the stealth secret has reached the highest number there is"))]
    SecretNumberSpent,
}

impl From<NoPlace> for NodeError {
    fn from(error: NoPlace) -> Self {
        match error {
            NoPlace::Taken(node) => Self::IdentityTaken { node },
            NoPlace::Closed => Self::PortClosed,
        }
    }
}

/// Something the program around a node may have to act on.
#[derive(Debug)]
pub enum Event {
    /// A connection has opened, other than one the program asked for.
    Connected(Connection),
    /// Another machine has the same identity as this one. It comes again each
    /// time the other machine shows itself.
    // spec: MIDN#shared-identities
    IdentityShared(NodeId),
    /// A peer wants a connection to a service it may use.
    // spec: MWIR#connection-requests
    Requested(Request),
    /// A peer asked for a service it may not use, or that there isn't, and has
    /// been refused.
    // spec: MSVC#connection-log
    TurnedAway(TurnedAway),
}

/// The things a node has to tell, in the order they happen. A node waits for
/// them to be taken, and there are no more once it is closed.
pub type Events = mpsc::Receiver<Event>;

/// The mesh keys that this process has made for an identity.
struct Credentials {
    identity: Arc<IdentityKey>,
    keys: Vec<(Algorithm, MeshKey)>,
    /// What each was last signed under.
    counter: u64,
    shown: Vec<Credential>,
}

impl Credentials {
    /// Sign for the same keys under another counter, which has to be saved.
    // spec: MIDN#counters
    // spec: MWIR#node-certificates
    fn sign(&mut self, counter: u64, accepted: &Accepted) {
        let identity = &self.identity;
        let shown = self.keys.iter().map(|(algorithm, key)| {
            let statement = Statement::sign(
                identity,
                Content::MeshKey(MeshKeyStatement {
                    counter,
                    key: key.public.clone(),
                    mesh_algorithms: accepted.mesh.clone(),
                    identity_algorithms: accepted.identity.clone(),
                }),
            );
            let certificate = certificate::make(key, identity.public(), &statement);
            Credential {
                algorithm: *algorithm,
                counter,
                certified: Arc::new(CertifiedKey::new(vec![certificate], key.signing.clone())),
            }
        });
        self.shown = shown.collect();
        self.counter = counter;
    }
}

/// Everything about a node that changes as it runs.
struct Changing {
    /// Where the book is saved.
    state: Arc<dyn State>,
    /// Which revision of that the book is as of.
    saved_at: Revision,
    /// Goes off when what another process saved has been taken up, however it
    /// was come upon.
    others_saved: Arc<Notify>,
    /// Whether something so taken up has yet to be gone on from.
    taken_up: bool,
    book: Book,
    /// The primary one first.
    identities: Vec<Arc<IdentityKey>>,
    credentials: HashMap<NodeId, Credentials>,
    /// How often each identity has been overtaken since the node started.
    overtaken: HashMap<NodeId, u32>,
    announces: Announces,
    announced_at: Instant,
    connections: HashMap<ConnectionNumber, Connection>,
    joining: Option<Joining>,
    /// How the last connection with each node ended, until it's acted on.
    ended: HashMap<NodeId, End>,
    /// The nodes that have closed the last connections with them for the version
    /// that this one runs.
    put_off: BTreeMap<NodeId, PutOff>,
    /// Where to try each node, as an operator gave it.
    given: BTreeMap<NodeId, Vec<Place>>,
    /// The nodes whose last connection went through relays, and was closed for
    /// being out of use.
    reached_by_relays: BTreeSet<NodeId>,
    /// The address the other end of each connection sees this node at.
    seen_at: HashMap<ConnectionNumber, IpAddr>,
    /// The addresses of each host that were left out when it was last tried,
    /// and the interface that each was left out for.
    left_out: BTreeMap<NodeId, BTreeMap<SocketAddr, u32>>,
    /// The nodes that an operator has given other addresses for, until they are
    /// tried there.
    given_anew: BTreeSet<NodeId>,
    /// The nodes that run a version which doesn't work together with this one's,
    /// by the last that came of trying each.
    // spec: MWIR#versions-that-do-not-work-together
    incompatible: BTreeSet<NodeId>,
}

struct Inner {
    accepted: Accepted,
    limits: Limits,
    /// Has room for as many handshakes as may be under way at once with nodes
    /// that open a connection.
    handshakes: Semaphore,
    transport: Transport,
    resolver: Arc<dyn Resolver>,
    changing: Mutex<Changing>,
    /// Held while going on from what another process saved, so that whoever
    /// finds that under way waits for it. Taken before what is changing.
    going_on: Mutex<()>,
    called: Mutex<Called>,
    silences: Mutex<Silences>,
    /// The nodes that could not be reached, and have yet to be noted. Its lock
    /// is never held while another is taken.
    unreached: Mutex<BTreeSet<NodeId>>,
    connections_so_far: AtomicU64,
    routes: Arc<dyn Routes>,
    /// Has room for as many as may ask after a route at once.
    asking_routes: Semaphore,
    networks: watch::Sender<Vec<LocalAddress>>,
    /// The interfaces that the node leaves alone, as it was last told them.
    // spec: MPRC#excluded-interfaces
    excluded: watch::Sender<Excluded>,
    /// Taken only after what is changing, where both are.
    services: Mutex<Services>,
    /// Its lock is taken after either of those.
    relaying: Relaying,
    finds_hosts: bool,
    /// Goes off when who is within reach, or who is to be, may have changed.
    stirred: watch::Sender<()>,
    /// The revision of the book, for those that pass on what is in it.
    revision: watch::Sender<u64>,
    events: mpsc::Sender<Event>,
}

/// Stops a node once nothing holds it any longer.
struct Running {
    inner: Arc<Inner>,
    /// The port, where the node has one to itself.
    port: Option<Port>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.inner.transport.close(Closing::Again);
        if let Some(port) = &self.port {
            port.shut();
        }
    }
}

/// A running node, which stops when the last copy of this is dropped.
#[derive(Clone)]
pub struct Node {
    inner: Arc<Inner>,
    running: Arc<Running>,
}

impl Node {
    /// Start a node with a [port](Port) to itself, on a UDP socket that is bound
    /// already, within a Tokio runtime.
    pub fn start_on(socket: UdpSocket, config: Config) -> Result<(Self, Events), NodeError> {
        let socket = TokioRuntime.wrap_udp_socket(socket).context(SocketSnafu)?;
        Self::start(socket, config)
    }

    /// Start a node with a [port](Port) to itself, on any socket that `noq` can
    /// use, within a Tokio runtime.
    pub fn start(
        socket: Box<dyn AsyncUdpSocket>,
        config: Config,
    ) -> Result<(Self, Events), NodeError> {
        Self::start_accepting(socket, config, Accepted::default())
    }

    fn start_accepting(
        socket: Box<dyn AsyncUdpSocket>,
        config: Config,
        accepted: Accepted,
    ) -> Result<(Self, Events), NodeError> {
        let port = Port::open(socket).context(SocketSnafu)?;
        Self::join(&port.clone(), Some(port), config, accepted)
    }

    /// Start a node on a port, which may be the node's own.
    pub(crate) fn join(
        port: &Port,
        own: Option<Port>,
        config: Config,
        accepted: Accepted,
    ) -> Result<(Self, Events), NodeError> {
        let limits = config.limits;
        limits.check()?;
        let mut saved = Saved::default();
        let saved_at = config.state.load(&mut |change| saved.apply(&change))?;
        let book = Book::open(saved)?;
        let mut keys: Vec<_> = config.identities.into_iter().map(Arc::new).collect();
        let identities = book
            .identities()
            .iter()
            .map(|node| {
                let held = keys.iter().position(|key| key.node_id() == *node);
                Ok(keys.swap_remove(held.context(MissingKeySnafu { node: *node })?))
            })
            .collect::<Result<_, NodeError>>()?;
        let own_type = book.standing(book.identities()[0]).trusted();
        let is_host = own_type.is_some_and(|own| own.host);
        let (events, receiver) = mpsc::channel(EVENTS);
        let transport = Transport::new(
            port.endpoint.clone(),
            book.identities().to_vec(),
            is_host,
            limits.for_strangers(),
            limits.handshakes,
        )?;
        transport.hear_beacons(!config.networks.is_empty());
        let inner = Arc::new(Inner {
            accepted,
            transport,
            limits,
            handshakes: Semaphore::new(limits.handshakes.min(Semaphore::MAX_PERMITS)),
            connections_so_far: AtomicU64::new(0),
            revision: watch::Sender::new(book.revision()),
            changing: Mutex::new(Changing {
                state: config.state,
                saved_at,
                others_saved: Arc::default(),
                taken_up: false,
                book,
                identities,
                credentials: HashMap::new(),
                overtaken: HashMap::new(),
                announces: config.announces.kept(),
                announced_at: Instant::now(),
                connections: HashMap::new(),
                joining: None,
                ended: HashMap::new(),
                put_off: BTreeMap::new(),
                given: BTreeMap::new(),
                reached_by_relays: BTreeSet::new(),
                seen_at: HashMap::new(),
                left_out: BTreeMap::new(),
                given_anew: BTreeSet::new(),
                incompatible: BTreeSet::new(),
            }),
            going_on: Mutex::default(),
            called: Mutex::default(),
            silences: Mutex::default(),
            unreached: Default::default(),
            services: Mutex::default(),
            relaying: Relaying::new(config.relaying, port.backlog.clone()),
            finds_hosts: config.finds_hosts,
            networks: watch::Sender::new(config.networks),
            excluded: watch::Sender::new(config.excluded),
            routes: config.routes,
            asking_routes: Semaphore::new(ROUTES_ASKED),
            stirred: watch::Sender::new(()),
            resolver: config.resolver,
            events,
        });
        // spec: MIDN#mesh-keys
        inner.renew_mesh_keys()?;
        inner.judged();
        inner.spawn(inner.clone().answer_everyone());
        inner.spawn(inner.clone().renew_from_time_to_time());
        inner.spawn(inner.clone().tick());
        inner.spawn(inner.clone().follow_others());
        inner.spawn(inner.clone().hear_beacons());
        inner.spawn(inner.clone().know_paths());
        inner.spawn(inner.clone().relay());
        if config.finds_hosts {
            inner.spawn(inner.clone().find_hosts());
            inner.spawn(inner.clone().call_out());
        }
        let running = Arc::new(Running {
            inner: inner.clone(),
            port: own,
        });
        Ok((Self { inner, running }, receiver))
    }

    /// Every identity of the node, the primary one first.
    pub fn identities(&self) -> Vec<NodeId> {
        let changing = self.inner.changing.lock().unwrap();
        changing.book.identities().to_vec()
    }

    /// Give the mesh a new stealth secret, which spreads to every node.
    // spec: MCON#rotation
    pub fn rotate_secret(&self, asked_by: &Asker) -> Result<SecretId, NodeError> {
        let secret = StealthSecret::generate();
        let id = secret.id();
        {
            let mut changing = self.inner.changing.lock().unwrap();
            changing.save_with(|changing| {
                ensure!(changing.is_host_signer(), NotHostSignerSnafu);
                let current = changing.book.current_secret().context(NoSecretSnafu)?;
                let number = current
                    .number
                    .checked_add(1)
                    .context(SecretNumberSpentSnafu)?;
                let signed = changing.sign(Content::Secret(SecretStatement {
                    number,
                    secret: secret.clone(),
                }));
                let held = HeldSecret {
                    number,
                    secret: secret.clone(),
                    signed: Some(signed),
                };
                let held = changing.book.hold_secret(held, None, Some(asked_by));
                Ok::<_, NodeError>((held, ()))
            })?;
        }
        self.inner.secrets_changed();
        Ok(id)
    }

    /// End every former stealth secret, whoever still needs one, and say how
    /// many that was.
    // spec: MCON#rotation
    pub fn end_former_secrets(&self, asked_by: &Asker) -> Result<usize, NodeError> {
        let count = {
            let mut changing = self.inner.changing.lock().unwrap();
            changing.save_with(|changing| {
                ensure!(changing.is_host_signer(), NotHostSignerSnafu);
                let former = changing.book.former();
                let secrets: Vec<_> = former.map(|held| held.secret.id()).collect();
                let count = secrets.len();
                // Those it has ended already have only to be retired.
                // spec: MWIR#signed-statements
                let ended = changing.book.ended();
                if secrets.iter().all(|secret| ended.contains(secret)) {
                    return Ok((Proposal::default(), count));
                }
                let signed = changing.sign(Content::SecretEnding(SecretEnding { secrets }));
                let happened = Some((count, asked_by));
                let ending = changing.book.hold_ending(signed, None, happened);
                Ok::<_, NodeError>((ending, count))
            })?
        };
        if count == 0 {
            return Ok(0);
        }
        self.inner.changed();
        self.inner.retire_ended();
        Ok(count)
    }

    /// The nodes that are not known to hold the current stealth secret, of those
    /// that are trusted and those that would be if this node could read every
    /// admission of them.
    // spec: MCON#rotation
    pub fn nodes_behind(&self) -> Vec<NodeId> {
        let changing = self.inner.changing.lock().unwrap();
        changing
            .book
            .others_and_unread()
            .filter(|node| !changing.book.is_up_to_date(*node))
            .collect()
    }

    /// The stealth secrets of the mesh that the node accepts, the current one
    /// first.
    pub fn accepted_secrets(&self) -> Vec<SecretId> {
        let changing = self.inner.changing.lock().unwrap();
        let secrets = changing.book.secrets();
        secrets.iter().map(|held| held.secret.id()).collect()
    }

    /// Announce this in place of anything before.
    // spec: MCON#finding-peers
    pub fn announce(&self, announces: Announces) -> Result<(), NodeError> {
        let announces = announces.kept();
        {
            let mut changing = self.inner.changing.lock().unwrap();
            if changing.announces == announces {
                return Ok(());
            }
            let before = std::mem::replace(&mut changing.announces, announces);
            if let Err(error) = self.inner.announce(&mut changing) {
                changing.announces = before;
                return Err(error);
            }
        }
        self.inner.changed();
        Ok(())
    }

    /// What a node last said of itself.
    pub fn announced(&self, node: NodeId) -> Option<Announcement> {
        let changing = self.inner.changing.lock().unwrap();
        changing.book.announced(node).cloned()
    }

    /// Goes off when anything a program could show of this node may have
    /// changed.
    pub fn changes(&self) -> watch::Receiver<()> {
        self.inner.stirred.subscribe()
    }

    /// Every connection now open with a node that is trusted.
    pub fn connections(&self) -> Vec<Connection> {
        let changing = self.inner.changing.lock().unwrap();
        changing.live().cloned().collect()
    }

    /// Close every connection and stop the node, which does nothing from then
    /// on. Another can take its place on its [port](Port) at once.
    ///
    /// Where the port is the node's own, this closes that as well, and waits for
    /// the other ends to hear of it.
    pub async fn close(&self) {
        self.inner.transport.close(Closing::Again);
        if let Some(port) = &self.running.port {
            port.close().await;
        }
    }
}

impl Announces {
    /// What other nodes would take of this.
    // spec: MWIR#announcements
    fn kept(mut self) -> Self {
        self.addresses = announceable(self.addresses);
        self
    }
}

impl Changing {
    fn primary(&self) -> &Arc<IdentityKey> {
        &self.identities[0]
    }

    fn identity(&self, node: NodeId) -> Option<&Arc<IdentityKey>> {
        self.identities
            .iter()
            .find(|identity| identity.node_id() == node)
    }

    /// What this node may do, which its primary identity decides.
    // spec: MIDN#several-identities
    fn own_type(&self) -> Option<NodeType> {
        self.book.standing(self.primary().node_id()).trusted()
    }

    fn is_host_signer(&self) -> bool {
        self.own_type() == Some(NodeType::HOST_SIGNER)
    }

    fn is_host(&self) -> bool {
        self.own_type().is_some_and(|own| own.host)
    }

    // spec: MWIR#signed-statements
    fn sign(&self, content: Content) -> Signed {
        Signed::by(self.primary(), content)
    }
}

impl Inner {
    /// Do something apart from whatever began it, for as long as the node runs.
    fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        let closed = self.transport.closed();
        tokio::spawn(async move {
            tokio::select! {
                biased;
                () = closed => {}
                () = task => {}
            }
        });
    }

    /// Bring the rest of the node in line with a change to the book.
    fn changed(&self) {
        let changing = self.changing.lock().unwrap();
        self.transport.accept_secrets(
            changing.identities().collect(),
            changing
                .book
                .secrets()
                .iter()
                .map(|held| held.secret.clone())
                // spec: MJN#invites
                .chain(changing.live_invites().map(|invite| invite.secret.clone()))
                .collect(),
        );
        self.revision.send_replace(changing.book.revision());
        self.stir();
    }

    /// Go on from holding another stealth secret of the mesh.
    fn secrets_changed(&self) {
        let announced = self.announce(&mut self.changing.lock().unwrap());
        if let Err(error) = announced {
            // The next announcement says it, at the latest when the node starts
            // again. Until then the node counts as one without the secret, which
            // only keeps a former one in use.
            error!("could not announce the stealth secret now held: {error}");
        }
        self.changed();
        self.retire_ended();
        self.retire_outdated();
    }

    /// Retire the former stealth secrets that every node has a later one than,
    /// if this node is one to decide it.
    // spec: MCON#rotation
    fn retire_outdated(&self) {
        let outdated = {
            let changing = self.changing.lock().unwrap();
            if !changing.own_type().is_some_and(|own| own.signer) {
                return;
            }
            changing.book.outdated()
        };
        self.retire(&outdated);
    }

    /// Retire the former stealth secrets that a host signer has ended.
    // spec: MCON#rotation
    fn retire_ended(&self) {
        let ended = self.changing.lock().unwrap().book.ended();
        self.retire(&ended);
    }

    fn retire(&self, secrets: &[SecretId]) {
        let retired = {
            let mut changing = self.changing.lock().unwrap();
            // Its secrets went with the mesh it was in.
            if changing.book.has_left() {
                return;
            }
            changing.save(|changing| changing.book.retire(secrets))
        };
        match retired {
            Ok(false) => {}
            Ok(true) => self.changed(),
            Err(error) => error!("kept a former stealth secret: {error}"),
        }
    }

    /// Give every identity new mesh keys.
    fn renew_mesh_keys(&self) -> Result<(), NodeError> {
        let mut changing = self.changing.lock().unwrap();
        let nodes: Vec<_> = changing
            .identities
            .iter()
            .map(|key| key.node_id())
            .collect();
        for node in nodes {
            // Catching up in an earlier turn may have dropped it.
            let Some(identity) = changing.identity(node).cloned() else {
                continue;
            };
            self.renew(&mut changing, &identity, None)?;
        }
        self.announce(&mut changing)
    }

    /// Give an identity new mesh keys, one for each algorithm, all under one
    /// counter, and say whether it has any. Where a peer has shown it a higher
    /// counter that another process has gone past since, the ones it has will
    /// do.
    // spec: MIDN#counters
    // spec: MWIR#node-certificates
    fn renew(
        &self,
        changing: &mut Changing,
        identity: &Arc<IdentityKey>,
        overtaken_by: Option<u64>,
    ) -> Result<bool, NodeError> {
        let node = identity.node_id();
        // One being redeemed a ticket for isn't the node's yet.
        let was_own = changing.identity(node).is_some();
        let raised = changing.save_with(|changing| {
            // A refused save catches up, and may find that another process has
            // given it up.
            let is_given_up = was_own && changing.identity(node).is_none();
            if is_given_up || overtaken_by.is_some_and(|by| by <= changing.book.counter(node)) {
                return Ok((Proposal::default(), None));
            }
            let (proposal, counter) = changing.book.raise_counter(node, overtaken_by)?;
            Ok::<_, NodeError>((proposal, Some(counter)))
        })?;
        let Some(counter) = raised else {
            return Ok(false);
        };
        let algorithms = self.accepted.mesh.iter().copied();
        let mut credentials = Credentials {
            identity: identity.clone(),
            keys: algorithms
                .map(|algorithm| (algorithm, MeshKey::generate(algorithm)))
                .collect(),
            counter,
            shown: Vec::new(),
        };
        credentials.sign(counter, &self.accepted);
        changing.credentials.insert(node, credentials);
        Ok(true)
    }

    /// What to show for an identity, signed under the counter that is saved. That
    /// is higher than before where another process of this node has raised it.
    // spec: MIDN#counters
    fn shown(&self, changing: &mut Changing, node: NodeId) -> Vec<Credential> {
        let counter = changing.book.counter(node);
        let Some(credentials) = changing.credentials.get_mut(&node) else {
            return Vec::new();
        };
        if counter > credentials.counter {
            credentials.sign(counter, &self.accepted);
        }
        credentials.shown.clone()
    }

    // spec: MIDN#mesh-keys
    async fn renew_from_time_to_time(self: Arc<Self>) {
        const DAY: u64 = 24 * 60 * 60;
        const FIRST_RETRY: Duration = Duration::from_secs(60);
        const LAST_RETRY: Duration = Duration::from_secs(60 * 60);

        loop {
            let after = rand::rng().random_range(7 * DAY..=45 * DAY);
            tokio::time::sleep(Duration::from_secs(after)).await;
            let mut retry = FIRST_RETRY;
            while let Err(error) = self.renew_mesh_keys() {
                error!("could not renew the mesh keys: {error}");
                tokio::time::sleep(retry).await;
                retry = LAST_RETRY.min(retry * 2);
            }
            self.changed();
        }
    }

    /// Act on a mesh key statement of this node's own that a peer has handed it
    /// for having a higher counter than the one it was shown.
    // spec: MIDN#counters
    async fn overtaken(&self, node: NodeId, counter: u64) -> Result<(), NodeError> {
        let times = {
            let mut changing = self.changing.lock().unwrap();
            if changing.identity(node).is_none() {
                return Ok(());
            }
            // Another process of this node may have raised it. Where that can't
            // be found out, the peer hands the statement over again later.
            changing.catch_up()?;
            // It may have given the identity up, too.
            let Some(identity) = changing.identity(node).cloned() else {
                return Ok(());
            };
            if !self.renew(&mut changing, &identity, Some(counter))? {
                return Ok(());
            }
            self.announce(&mut changing)?;
            let times = changing.overtaken.entry(node).or_default();
            *times += 1;
            *times
        };
        self.changed();
        // spec: MIDN#shared-identities
        if times > 1 {
            self.tell(Event::IdentityShared(node)).await;
        }
        Ok(())
    }

    async fn tell(&self, event: Event) {
        tokio::select! {
            told = self.events.send(event) => {
                if told.is_err() {
                    debug!("nobody is listening to what the node has to tell");
                }
            }
            // Nobody may be left to take it.
            () = self.transport.closed() => {}
        }
    }

    /// Do what time alone calls for, once an hour.
    async fn tick(self: Arc<Self>) {
        loop {
            tokio::time::sleep(TICK).await;
            // Whatever another process has done already isn't done again.
            let looked = self.changing.lock().unwrap().catch_up();
            match looked {
                Ok(false) => {}
                Ok(true) => self.caught_up(),
                Err(error) => {
                    error!("could not read what other processes of the node have saved: {error}");
                }
            }
            let looked = {
                let mut changing = self.changing.lock().unwrap();
                // spec: MTRU#nodes-not-heard-from
                changing.book.look_for_dormant();
                changing.save(|changing| changing.book.note_running())
            };
            if let Err(error) = looked {
                error!("could not save how long the node has been running: {error}");
            }
            self.drop_expired();
            // spec: MCON#learned-addresses
            self.see(|_| true);
            self.announce_if_old();
            // Whatever could not be saved before is tried again here.
            self.judged();
        }
    }

    // spec: MCON#finding-peers
    fn announce_if_old(&self) {
        let announced = {
            let mut changing = self.changing.lock().unwrap();
            let connected = changing.connections.values().any(Connection::is_trusted);
            if !connected || changing.announced_at.elapsed() < ANNOUNCE_AFTER {
                return;
            }
            self.announce(&mut changing)
        };
        match announced {
            Ok(()) => self.changed(),
            Err(error) => error!("could not announce that the node is still here: {error}"),
        }
    }

    /// Sign what each identity has to say of itself: where it is, and how far it
    /// has kept up with rotations.
    // spec: MCON#rotation
    // spec: MCON#finding-peers
    // spec: MWIR#announcements
    fn announce(&self, changing: &mut Changing) -> Result<(), NodeError> {
        changing.save(|changing| self.announcement(changing))?;
        changing.announced_at = Instant::now();
        Ok(())
    }

    fn announcement(&self, changing: &Changing) -> Proposal {
        let Some(latest_secret) = changing.book.current_secret().map(HeldSecret::latest) else {
            return Proposal::default();
        };
        let Announces {
            names, description, ..
        } = changing.announces.clone();
        let (addresses, learned) = {
            let excluded = self.excluded.borrow();
            (
                changing.announceable_own(&excluded),
                changing.announceable_learned(&excluded),
            )
        };
        let signed = changing
            .identities
            .iter()
            .map(|identity| {
                let node = identity.node_id();
                let counter = changing.book.counter(node);
                let last = changing.book.announced(node).map(|said| said.number);
                let sequence = match last {
                    Some(last) if last.counter == counter => last.sequence + 1,
                    _ => 0,
                };
                Signed::by(
                    identity,
                    Content::Announcement(Announcement {
                        number: AnnouncementNumber { counter, sequence },
                        addresses: addresses.clone(),
                        learned: learned.clone(),
                        names: names.clone(),
                        description: description.clone(),
                        latest_secret,
                    }),
                )
            })
            .collect();
        changing.book.hold_announcements(signed, None)
    }

    /// Take in statements that a peer passed on, in the order they came.
    // spec: MWIR#signed-statements
    fn hear(&self, heard: Vec<Signed>, connection: &Connection) {
        // spec: MCON#open-connections
        if connection.was_closed_here() {
            return;
        }
        let from = Some(connection.number());
        let (membership, others): (Vec<_>, Vec<_>) = heard.into_iter().partition(|signed| {
            let statement = &signed.statement;
            statement.is_membership()
                || matches!(statement.regardless_of_limits(), Content::Unknown(_))
        });
        self.hear_of_membership(membership, connection);
        // spec: MWIR#untrusted-nodes
        if !connection.is_trusted() {
            return;
        }

        let mut announcements = Vec::new();
        for signed in others {
            let signer = signed.statement.signer();
            match signed.statement.regardless_of_limits().clone() {
                // spec: MCON#rotation
                Content::Secret(said) => {
                    if self.standing(signer) == Standing::Trusted(NodeType::HOST_SIGNER) {
                        self.hear_secret(signed, said, from);
                    }
                }
                Content::SecretEnding(_) => {
                    if self.standing(signer) == Standing::Trusted(NodeType::HOST_SIGNER) {
                        self.hear_ending(signed, from);
                    }
                }
                Content::Announcement(_) | Content::UnreadAnnouncement(_) => {
                    announcements.push(signed);
                }
                // It travels in certificates.
                Content::MeshKey(_) | Content::UnreadMeshKey(_) => {}
                Content::Membership(_) | Content::Unknown(_) => {}
            }
        }
        if !announcements.is_empty() {
            self.hear_announcements(announcements, from);
        }
    }

    fn standing(&self, node: NodeId) -> Standing {
        self.changing.lock().unwrap().book.standing(node)
    }

    fn hear_of_membership(&self, mut heard: Vec<Signed>, connection: &Connection) {
        // spec: MWIR#untrusted-nodes
        if !connection.is_trusted() {
            heard.retain(|signed| signed.statement.is_membership());
        }
        let held = {
            let mut changing = self.changing.lock().unwrap();
            // spec: MWIR#kept-membership-statements
            // spec: MWIR#unknown-kinds
            if !heard.iter().any(|signed| !changing.book.holds(signed.id())) {
                return;
            }
            changing.judge(|changing| {
                Ok::<_, StateError>(Judging {
                    changes: changing.book.new_among(heard.clone()),
                    from: Some(connection.number()),
                    ..Judging::default()
                })
            })
        };
        match held {
            Ok(()) => self.judged(),
            Err(error) => error!("could not take in what a peer passed on: {error}"),
        }
    }

    fn hear_secret(&self, signed: Signed, said: SecretStatement, from: Option<ConnectionNumber>) {
        let understood = signed.statement.understood().is_some();
        let held = {
            let mut changing = self.changing.lock().unwrap();
            changing.save(|changing| {
                if !understood {
                    return changing.book.hold_limited_secret(signed.clone(), from);
                }
                let held = HeldSecret {
                    number: said.number,
                    secret: said.secret.clone(),
                    signed: Some(signed.clone()),
                };
                changing.book.hold_secret(held, from, None)
            })
        };
        match held {
            Ok(true) if understood => self.secrets_changed(),
            Ok(true) => self.changed(),
            Ok(false) => {}
            Err(error) => error!("could not take in a stealth secret: {error}"),
        }
    }

    // spec: MWIR#secret-endings
    fn hear_ending(&self, signed: Signed, from: Option<ConnectionNumber>) {
        let held = {
            let mut changing = self.changing.lock().unwrap();
            changing.save(|changing| changing.book.hold_ending(signed.clone(), from, None))
        };
        match held {
            Ok(true) => {
                self.changed();
                self.retire_ended();
            }
            Ok(false) => {}
            Err(error) => error!("could not take in the end of a stealth secret: {error}"),
        }
    }

    fn hear_announcements(&self, heard: Vec<Signed>, from: Option<ConnectionNumber>) {
        let held = {
            let mut changing = self.changing.lock().unwrap();
            changing.save(|changing| {
                let mut heard = heard.clone();
                heard.retain(|signed| {
                    let signer = signed.statement.signer();
                    // This node knows better where it is than any other does.
                    changing.identity(signer).is_none()
                        && changing.book.is_trusted_or_unread(signer)
                });
                changing.book.hold_announcements(heard, from)
            })
        };
        match held {
            Ok(true) => self.judged(),
            Ok(false) => {}
            Err(error) => error!("could not take in an announcement: {error}"),
        }
    }

    /// Stop accepting the former secrets that a signer says are out of use.
    // spec: MWIR#retired-secrets
    fn hear_retired(&self, from: NodeId, listed: &[SecretId]) {
        let heeded = {
            let changing = self.changing.lock().unwrap();
            let from = changing.book.standing(from).trusted();
            // A signer decides for itself.
            from.is_some_and(|from| from.signer)
                && changing.own_type().is_some_and(|own| !own.signer)
        };
        if heeded {
            self.retire(listed);
        }
    }

    fn next_connection(&self) -> ConnectionNumber {
        self.connections_so_far.fetch_add(1, Ordering::Relaxed)
    }
}
