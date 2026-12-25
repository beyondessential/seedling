//! A node of a mesh: its keys, its connections and what it passes on.

use std::{
    collections::{BTreeSet, HashMap},
    io,
    net::{IpAddr, SocketAddr, UdpSocket},
    sync::{Arc, Mutex},
    time::Duration,
};

use noq::{AsyncUdpSocket, Runtime, TokioRuntime};
use rand::RngExt;
use rustls::sign::CertifiedKey;
use snafu::{OptionExt, ResultExt, Snafu};
use tokio::{
    sync::{mpsc, watch},
    task::AbortHandle,
};
use tracing::{debug, error, warn};

use crate::{
    book::{Book, BookError, ConnectionNumber, HeldSecret},
    certificate,
    handshake::Credential,
    id::{MeshId, NodeId},
    key::{Accepted, IdentityKey, MeshKey},
    secret::{SecretId, StealthSecret},
    state::{State, StateError},
    statement::{
        Announcement, AnnouncementNumber, Content, MeshKeyStatement, SecretStatement, Signed,
        Statement,
    },
    transport::Transport,
    trust::{CannotTell, NodeType, Standing, Trust},
};

#[cfg(fuzzing)]
pub(crate) use self::streams::{Signers, decode_retired};
pub use self::{connection::Connection, dial::ConnectError};

mod connection;
mod dial;
mod streams;

#[cfg(test)]
mod tests;

/// How many things a node waits to tell the program around it.
const EVENTS: usize = 64;

/// What a node is made from.
pub struct Config {
    /// The mesh it is in. A node that has not joined one names a mesh of its
    /// own.
    pub mesh: MeshId,
    /// Its identities, the primary one first.
    pub identities: Vec<IdentityKey>,
    /// Where it can be reached.
    pub addresses: Vec<SocketAddr>,
    pub state: Arc<dyn State>,
    pub trust: Arc<dyn Trust>,
}

#[derive(Debug, Snafu)]
pub enum NodeError {
    #[snafu(display("a node needs an identity"))]
    NoIdentity,
    #[snafu(display("{source}"), context(false))]
    Book { source: BookError },
    #[snafu(display("{source}"), context(false))]
    State { source: StateError },
    #[snafu(display("the socket could not be used: {source}"))]
    Socket { source: io::Error },
    #[snafu(display("{source}"), context(false))]
    Trust { source: CannotTell },
    #[snafu(display("only a host signer rotates the stealth secret"))]
    NotHostSigner,
    #[snafu(display("the mesh has no stealth secret yet"))]
    NoSecret,
    #[snafu(display("the stealth secret has reached the highest number there is"))]
    SecretNumberSpent,
}

/// Something the program around a node may have to act on.
#[derive(Debug)]
pub enum Event {
    /// Another node connected to this one.
    Connected(Connection),
    /// Another machine has the same identity as this one. It comes again each
    /// time the other machine shows itself.
    // spec: MIDN#shared-identities
    IdentityShared(NodeId),
}

/// The things a node has to tell, in the order they happen. A node waits for
/// them to be taken.
pub struct Events(mpsc::Receiver<Event>);

impl Events {
    /// The next event, or nothing once the node is closed.
    pub async fn next(&mut self) -> Option<Event> {
        self.0.recv().await
    }
}

/// A stealth secret accepted besides those of the mesh.
struct Besides {
    secret: StealthSecret,
    /// The mesh it is of, where this node was once in that mesh.
    left: Option<MeshId>,
}

/// Everything about a node that changes as it runs.
struct Changing {
    book: Book,
    credentials: HashMap<(NodeId, MeshId), Vec<Credential>>,
    /// How often each identity has been overtaken since the node started.
    overtaken: HashMap<NodeId, u32>,
    besides: Vec<Besides>,
    addresses: Vec<SocketAddr>,
    connections: HashMap<ConnectionNumber, Connection>,
}

struct Inner {
    mesh: MeshId,
    accepted: Accepted,
    identities: Vec<IdentityKey>,
    trust: Arc<dyn Trust>,
    transport: Transport,
    changing: Mutex<Changing>,
    /// The revision of the book, for those that pass on what is in it.
    revision: watch::Sender<u64>,
    events: mpsc::Sender<Event>,
}

/// Stops a node once nothing holds it any longer.
struct Running {
    inner: Arc<Inner>,
    tasks: Vec<AbortHandle>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.inner.transport.close();
        for task in &self.tasks {
            task.abort();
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
    /// Start a node on a UDP socket that is bound already, within a Tokio
    /// runtime.
    pub fn start_on(socket: UdpSocket, config: Config) -> Result<(Self, Events), NodeError> {
        let socket = TokioRuntime.wrap_udp_socket(socket).context(SocketSnafu)?;
        Self::start(socket, config)
    }

    /// Start a node on any socket that `noq` can use, within a Tokio runtime.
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
        if config.identities.is_empty() {
            return NoIdentitySnafu.fail();
        }
        let book = Book::open(config.state)?;
        let (events, receiver) = mpsc::channel(EVENTS);
        let inner = Arc::new(Inner {
            mesh: config.mesh,
            accepted,
            identities: config.identities,
            trust: config.trust,
            transport: Transport::new(socket).context(SocketSnafu)?,
            revision: watch::Sender::new(book.revision()),
            changing: Mutex::new(Changing {
                book,
                credentials: HashMap::new(),
                overtaken: HashMap::new(),
                besides: Vec::new(),
                addresses: announceable(config.addresses),
                connections: HashMap::new(),
            }),
            events,
        });
        // spec: MIDN#mesh-keys
        inner.renew_mesh_keys()?;
        inner.changed();
        let tasks = vec![
            tokio::spawn(inner.clone().answer_everyone()).abort_handle(),
            tokio::spawn(inner.clone().renew_from_time_to_time()).abort_handle(),
        ];
        let running = Arc::new(Running {
            inner: inner.clone(),
            tasks,
        });
        Ok((Self { inner, running }, Events(receiver)))
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.inner.transport.local_addr()
    }

    pub fn mesh(&self) -> MeshId {
        self.inner.mesh
    }

    /// Every identity of the node, the primary one first.
    pub fn identities(&self) -> impl Iterator<Item = NodeId> {
        self.inner.identities.iter().map(IdentityKey::node_id)
    }

    /// Hold a stealth secret of the mesh that came by some other way than a
    /// statement: the one it began with, or one from an invite.
    pub fn hold_secret(&self, number: u64, secret: StealthSecret) -> Result<(), NodeError> {
        let changed = self
            .inner
            .changing
            .lock()
            .unwrap()
            .book
            .hold_secret(number, secret, None, None)?;
        if changed {
            self.inner.secrets_changed();
        }
        Ok(())
    }

    /// Accept a stealth secret that isn't one of the mesh's, until
    /// [`Self::stop_accepting`] or the end of the run. Where it is of a mesh
    /// that this node has left, naming that mesh has connections under it use
    /// certificates that name it too.
    // spec: MCON#stealth-secrets
    pub fn accept_besides(
        &self,
        secret: StealthSecret,
        left: Option<MeshId>,
    ) -> Result<(), NodeError> {
        self.inner
            .changing
            .lock()
            .unwrap()
            .besides
            .push(Besides { secret, left });
        if left.is_some() {
            self.inner.renew_mesh_keys()?;
        }
        self.inner.changed();
        Ok(())
    }

    /// Stop accepting a secret that [`Self::accept_besides`] had accepted.
    pub fn stop_accepting(&self, id: SecretId) {
        self.inner
            .changing
            .lock()
            .unwrap()
            .besides
            .retain(|besides| besides.secret.id() != id);
        self.inner.changed();
    }

    /// Give the mesh a new stealth secret, which spreads to every node.
    // spec: MCON#rotation
    pub fn rotate_secret(&self) -> Result<SecretId, NodeError> {
        let identity = self.inner.primary();
        match self.inner.trust.standing(identity.node_id())? {
            Standing::Trusted(NodeType {
                host: true,
                signer: true,
            }) => {}
            _ => return NotHostSignerSnafu.fail(),
        }

        let secret = StealthSecret::generate();
        let id = secret.id();
        {
            let mut changing = self.inner.changing.lock().unwrap();
            let current = changing.book.current_secret().context(NoSecretSnafu)?;
            let number = current
                .number
                .checked_add(1)
                .context(SecretNumberSpentSnafu)?;
            let statement = Statement::sign(
                identity,
                self.inner.mesh,
                Content::Secret(SecretStatement {
                    number,
                    secret: secret.clone(),
                }),
            );
            let signed = Signed {
                key: identity.public().clone(),
                statement,
            };
            changing
                .book
                .hold_secret(number, secret, Some(signed), None)?;
        }
        self.inner.secrets_changed();
        Ok(id)
    }

    /// The trusted nodes that are not known to hold the current stealth secret.
    // spec: MCON#rotation
    pub fn nodes_behind(&self) -> Result<Vec<NodeId>, NodeError> {
        let others = self.inner.trusted_others()?;
        let changing = self.inner.changing.lock().unwrap();
        Ok(others
            .into_iter()
            .filter(|node| !changing.book.is_up_to_date(*node))
            .collect())
    }

    /// The stealth secrets of the mesh that the node accepts, the current one
    /// first.
    pub fn accepted_secrets(&self) -> Vec<SecretId> {
        let changing = self.inner.changing.lock().unwrap();
        let secrets = changing.book.secrets();
        secrets.iter().map(|held| held.secret.id()).collect()
    }

    /// Say where the node can be reached, in place of anywhere said before.
    /// Addresses that mean nothing to another node are left out.
    // spec: MCON#finding-peers
    pub fn set_addresses(&self, addresses: Vec<SocketAddr>) -> Result<(), NodeError> {
        let addresses = announceable(addresses);
        {
            let mut changing = self.inner.changing.lock().unwrap();
            if changing.addresses == addresses {
                return Ok(());
            }
            let before = std::mem::replace(&mut changing.addresses, addresses);
            if let Err(error) = self.inner.announce(&mut changing) {
                changing.addresses = before;
                return Err(error);
            }
        }
        self.inner.changed();
        Ok(())
    }

    /// Where a node last said it can be reached.
    pub fn announced_addresses(&self, node: NodeId) -> Vec<SocketAddr> {
        let changing = self.inner.changing.lock().unwrap();
        let announced = changing.book.announced(node);
        match announced.and_then(|signed| signed.statement.understood()) {
            Some(Content::Announcement(said)) => said.addresses.clone(),
            _ => Vec::new(),
        }
    }

    /// Look again at who is trusted: close the connections with nodes that no
    /// longer are, and retire the secrets that only they were waited for over.
    ///
    /// Where it could not be told whether some node is trusted, its connections
    /// are left as they are and this returns the error, to be called again.
    // spec: MTRU#distrust-entries
    pub fn trust_changed(&self) -> Result<(), CannotTell> {
        let connections: Vec<_> = {
            let changing = self.inner.changing.lock().unwrap();
            changing.connections.values().cloned().collect()
        };
        let mut told = Ok(());
        for connection in connections {
            match self.inner.trust.standing(connection.peer()) {
                Ok(Standing::Trusted(_)) => {}
                Ok(Standing::NotTrusted) => connection.close(),
                Err(CannotTell) => told = Err(CannotTell),
            }
        }
        self.inner.retire_outdated();
        told
    }

    /// Every connection now open.
    pub fn connections(&self) -> Vec<Connection> {
        let changing = self.inner.changing.lock().unwrap();
        changing.connections.values().cloned().collect()
    }

    /// Close every connection, and wait for the other ends to hear of it.
    pub async fn close(&self) {
        self.running.inner.transport.close();
        self.inner.transport.wait_idle().await;
    }
}

impl Inner {
    fn primary(&self) -> &IdentityKey {
        &self.identities[0]
    }

    fn identity(&self, node: NodeId) -> Option<&IdentityKey> {
        self.identities
            .iter()
            .find(|identity| identity.node_id() == node)
    }

    fn trusted_others(&self) -> Result<Vec<NodeId>, CannotTell> {
        let mut trusted = self.trust.trusted()?;
        trusted.retain(|node| self.identity(*node).is_none());
        Ok(trusted)
    }

    /// Bring the rest of the node in line with a change to the book.
    fn changed(&self) {
        let changing = self.changing.lock().unwrap();
        self.transport.accept_secrets(
            changing
                .book
                .secrets()
                .iter()
                .map(|held| held.secret.clone())
                .chain(
                    changing
                        .besides
                        .iter()
                        .map(|besides| besides.secret.clone()),
                )
                .collect(),
        );
        self.revision.send_replace(changing.book.revision());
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
        self.retire_outdated();
    }

    /// Retire the former stealth secrets that every node has a later one than,
    /// if this node is one to decide it.
    // spec: MCON#rotation
    fn retire_outdated(&self) {
        let nodes = match (self.is_signer(), self.trusted_others()) {
            (Ok(true), Ok(nodes)) => nodes,
            (Ok(false), _) => return,
            (Err(error), _) | (_, Err(error)) => {
                warn!("kept every former stealth secret: {error}");
                return;
            }
        };
        let outdated = self.changing.lock().unwrap().book.outdated(&nodes);
        self.retire(&outdated);
    }

    fn retire(&self, secrets: &[SecretId]) {
        let mut any = false;
        for id in secrets {
            match self.changing.lock().unwrap().book.retire(*id) {
                Ok(retired) => any |= retired,
                Err(error) => error!("kept a former stealth secret: {error}"),
            }
        }
        if any {
            self.changed();
        }
    }

    /// Whether the node may decide that a secret is out of use.
    fn is_signer(&self) -> Result<bool, CannotTell> {
        let standing = self.trust.standing(self.primary().node_id())?;
        Ok(matches!(
            standing,
            Standing::Trusted(NodeType { signer: true, .. })
        ))
    }

    /// Give every identity new mesh keys.
    fn renew_mesh_keys(&self) -> Result<(), NodeError> {
        let mut changing = self.changing.lock().unwrap();
        for identity in &self.identities {
            self.renew(&mut changing, identity, None)?;
        }
        self.announce(&mut changing)
    }

    /// Give an identity new mesh keys, one for each algorithm in each mesh whose
    /// connections it answers, all under one counter.
    // spec: MIDN#counters
    // spec: MWIR#node-certificates
    fn renew(
        &self,
        changing: &mut Changing,
        identity: &IdentityKey,
        overtaken_by: Option<u64>,
    ) -> Result<(), NodeError> {
        let counter = changing
            .book
            .raise_counter(identity.node_id(), overtaken_by)?;
        let left = changing.besides.iter().filter_map(|besides| besides.left);
        let meshes: BTreeSet<_> = left.chain([self.mesh]).collect();
        for mesh in meshes {
            let credentials = self
                .accepted
                .mesh
                .iter()
                .map(|algorithm| {
                    let key = MeshKey::generate(*algorithm);
                    let statement = Statement::sign(
                        identity,
                        mesh,
                        Content::MeshKey(MeshKeyStatement {
                            counter,
                            key: key.public.clone(),
                            mesh_algorithms: self.accepted.mesh.clone(),
                            identity_algorithms: self.accepted.identity.clone(),
                        }),
                    );
                    let certificate = certificate::make(&key, identity.public(), &statement);
                    Credential {
                        algorithm: *algorithm,
                        certified: Arc::new(CertifiedKey::new(vec![certificate], key.signing)),
                    }
                })
                .collect();
            changing
                .credentials
                .insert((identity.node_id(), mesh), credentials);
        }
        Ok(())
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
        let Some(identity) = self.identity(node) else {
            return Ok(());
        };
        let times = {
            let mut changing = self.changing.lock().unwrap();
            if counter <= changing.book.counter(node) {
                // Already overtaken by another peer's, and past it since.
                return Ok(());
            }
            self.renew(&mut changing, identity, Some(counter))?;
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
        if self.events.send(event).await.is_err() {
            debug!("nobody is listening to what the node has to tell");
        }
    }

    /// Sign what each identity has to say of itself: where it is, and how far it
    /// has kept up with rotations.
    // spec: MCON#rotation
    // spec: MCON#finding-peers
    // spec: MWIR#announcements
    fn announce(&self, changing: &mut Changing) -> Result<(), NodeError> {
        let Some(latest_secret) = changing.book.current_secret().map(HeldSecret::latest) else {
            return Ok(());
        };
        for identity in &self.identities {
            let node = identity.node_id();
            let counter = changing.book.counter(node);
            let last = changing.book.announced(node);
            let sequence = match last.and_then(|signed| signed.statement.understood()) {
                Some(Content::Announcement(said)) if said.number.counter == counter => {
                    said.number.sequence + 1
                }
                _ => 0,
            };
            let statement = Statement::sign(
                identity,
                self.mesh,
                Content::Announcement(Announcement {
                    number: AnnouncementNumber { counter, sequence },
                    addresses: changing.addresses.clone(),
                    latest_secret,
                }),
            );
            let signed = Signed {
                key: identity.public().clone(),
                statement,
            };
            changing.book.hold_announcement(signed, None)?;
        }
        Ok(())
    }

    /// Take in a statement that a peer passed on.
    // spec: MWIR#signed-statements
    fn hear(&self, signed: Signed, from: ConnectionNumber) {
        let statement = &signed.statement;
        if statement.mesh() != self.mesh {
            return;
        }
        let signer = match self.trust.standing(statement.signer()) {
            Ok(Standing::Trusted(signer)) => signer,
            Ok(Standing::NotTrusted) => return,
            Err(error) => {
                warn!(
                    signer = %statement.signer(),
                    "disregarded a statement: {error}"
                );
                return;
            }
        };
        match statement.unlimited().clone() {
            // It travels in certificates.
            Content::MeshKey(_) => {}
            // spec: MCON#rotation
            Content::Secret(said) => {
                if !(signer.host && signer.signer) {
                    return;
                }
                let understood = statement.understood().is_some();
                let held = {
                    let book = &mut self.changing.lock().unwrap().book;
                    if understood {
                        book.hold_secret(said.number, said.secret, Some(signed), Some(from))
                    } else {
                        book.hold_limited_secret(signed, Some(from))
                    }
                };
                match held {
                    Ok(true) if understood => self.secrets_changed(),
                    Ok(true) => self.changed(),
                    Ok(false) => {}
                    Err(error) => error!("could not take in a stealth secret: {error}"),
                }
            }
            Content::Announcement(_) => {
                // This node knows better where it is than any other does.
                if self.identity(statement.signer()).is_some() {
                    return;
                }
                let held = {
                    let book = &mut self.changing.lock().unwrap().book;
                    book.hold_announcement(signed, Some(from))
                };
                match held {
                    Ok(true) => {
                        self.changed();
                        self.retire_outdated();
                    }
                    Ok(false) => {}
                    Err(error) => error!("could not take in an announcement: {error}"),
                }
            }
        }
    }

    /// Stop accepting the former secrets that a signer says are out of use.
    // spec: MWIR#retired-secrets
    fn hear_retired(&self, from: NodeId, listed: &[SecretId]) {
        let signer = matches!(
            self.trust.standing(from),
            Ok(Standing::Trusted(NodeType { signer: true, .. }))
        );
        // A signer decides for itself.
        if signer && matches!(self.is_signer(), Ok(false)) {
            self.retire(listed);
        }
    }
}

/// The addresses that mean the same to another node as to this one.
// spec: MWIR#announcements
fn announceable(addresses: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let mut kept = Vec::new();
    for address in addresses {
        let address = SocketAddr::new(address.ip().to_canonical(), address.port());
        let local = match address.ip() {
            IpAddr::V4(ip) => ip.is_loopback() || ip.is_link_local() || ip.is_unspecified(),
            IpAddr::V6(ip) => {
                // spec: MADR#mesh-addresses
                let mesh =
                    matches!(ip.segments(), [0xfd6d, 0x6573, third, ..] if third >> 8 == 0x68);
                ip.is_loopback() || ip.is_unicast_link_local() || ip.is_unspecified() || mesh
            }
        };
        if !local && !kept.contains(&address) {
            kept.push(address);
        }
    }
    kept
}
