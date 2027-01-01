use std::sync::atomic::{AtomicBool, AtomicUsize};

use noq::VarInt;
use rustls::crypto::aws_lc_rs::kx_group;

use super::*;
use crate::{
    address::Place,
    cbor,
    handshake::Handshake,
    id::StatementId,
    key::Algorithm,
    state::{Change, Heard, MemoryState, SaveError, Since, Wanted},
    statement::{Membership, Reason, encode_passed, sign_body},
    testing::{Fate, Network, admission, admits, id, identity},
    trust::Choices,
};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

mod excluding;
mod finding;
mod joining;
mod later;
mod limits;
mod lists;
mod processes;
mod relaying;
mod saving;
mod searching;
mod services;
mod sharing;
mod streams;
mod versions;
mod viewing;

const HOST_SIGNER: NodeType = NodeType::HOST_SIGNER;
const HOST_MEMBER: NodeType = NodeType::HOST_MEMBER;
const DEVICE_SIGNER: NodeType = NodeType::DEVICE_SIGNER;
const DEVICE_MEMBER: NodeType = NodeType::DEVICE_MEMBER;

fn address(host: u8) -> SocketAddr {
    SocketAddr::from(([10, 0, 0, host], 6374))
}

fn first_secret() -> StealthSecret {
    StealthSecret::from_bytes([3; 32])
}

/// The state of a node that the one made from seed 1 has admitted along with
/// these others, and that has admitted it in turn.
fn admitted(seeds: &[u8], nodes: &[(u8, NodeType)]) -> Saved {
    admitted_by(1, first_secret(), seeds, nodes)
}

fn admitted_by(first: u8, secret: StealthSecret, seeds: &[u8], nodes: &[(u8, NodeType)]) -> Saved {
    let mut saved = Saved::default();
    let mut changes = vec![
        Change::Identities(seeds.iter().copied().map(id).collect()),
        Change::Secret(HeldSecret {
            number: 0,
            secret,
            signed: None,
        }),
    ];
    let own = seeds.iter().map(|seed| (*seed, first, HOST_SIGNER));
    let by_first = nodes.iter().map(|(of, node_type)| (first, *of, *node_type));
    for (by, of, node_type) in own.chain(by_first) {
        if by != of {
            changes.push(Change::Statement(admission(by, of, node_type)));
        }
    }
    changes.extend(nodes.iter().map(|(seed, _)| Change::Heard {
        node: id(*seed),
        heard: Heard {
            at: Duration::ZERO,
            clock: None,
        },
    }));
    for change in changes {
        saved.apply(&change);
    }
    saved
}

/// How to start a node in a test.
struct Setup {
    seeds: Vec<u8>,
    host: u8,
    /// Its own addresses besides the one it is at.
    also: Vec<SocketAddr>,
    /// The host of each process of the node, where it has several.
    hosts: Vec<u8>,
    accepted: Accepted,
    state: Arc<MemoryState>,
    networks: Vec<LocalAddress>,
    finds_hosts: bool,
    relaying: RelaySettings,
    limits: Limits,
    names: Vec<NamedPort>,
    resolver: Arc<dyn Resolver>,
    excluded: Excluded,
    routes: Arc<dyn Routes>,
}

impl Setup {
    /// Have the state hold what this does, for a node that is to know it.
    fn knowing(self, changes: impl IntoIterator<Item = Change>) -> Self {
        let mut saved: Saved = self.state.snapshot();
        for change in changes {
            saved.apply(&change);
        }
        let state = Arc::new(MemoryState::new(saved));
        Self { state, ..self }
    }
}

/// State that can be made to fail.
#[derive(Default)]
struct Failing {
    state: MemoryState,
    saving: AtomicBool,
    reading: AtomicBool,
    /// Statements that are to be found gone.
    dropped: Mutex<Vec<StatementId>>,
    /// How many saves have said something of how a node was last reached.
    contacts: AtomicUsize,
}

impl Failing {
    fn new(saved: Saved) -> Self {
        Self {
            state: MemoryState::new(saved),
            ..Self::default()
        }
    }

    fn fails_to_save(&self, fails: bool) {
        self.saving.store(fails, Ordering::Relaxed);
    }

    fn fails_to_read(&self, fails: bool) {
        self.reading.store(fails, Ordering::Relaxed);
    }
}

impl State for Failing {
    fn load(&self, take: &mut dyn FnMut(Change)) -> Result<Revision, StateError> {
        self.state.load(take)
    }

    fn since(&self, revision: Revision, take: &mut dyn FnMut(Change)) -> Result<Since, StateError> {
        if self.reading.load(Ordering::Relaxed) {
            return Err(StateError::load("the disk is gone"));
        }
        self.state.since(revision, take)
    }

    fn signed(&self, wanted: &[Wanted]) -> Result<Vec<Option<Signed>>, StateError> {
        if self.reading.load(Ordering::Relaxed) {
            return Err(StateError::load("the disk is gone"));
        }
        let dropped = self.dropped.lock().unwrap();
        let read = self.state.signed(wanted)?.into_iter();
        let is_kept = |signed: &Signed| !dropped.contains(&signed.id());
        Ok(read.map(|read| read.filter(is_kept)).collect())
    }

    fn save(&self, changes: &[Change], after: Option<Revision>) -> Result<Revision, SaveError> {
        if self.saving.load(Ordering::Relaxed) {
            return Err(StateError::save("no space left").into());
        }
        let is_contact = |change: &Change| matches!(change, Change::Contact { .. });
        if changes.iter().any(is_contact) {
            self.contacts.fetch_add(1, Ordering::Relaxed);
        }
        self.state.save(changes, after)
    }
}

/// A stand-in for DNS, which finds only what it is given.
#[derive(Default)]
struct Names {
    pointed: Mutex<HashMap<String, Vec<SocketAddr>>>,
}

impl Names {
    fn point(&self, name: &str, at: impl Into<Vec<SocketAddr>>) {
        self.pointed.lock().unwrap().insert(name.into(), at.into());
    }
}

impl Resolver for Names {
    fn look_up(&self, name: &NamedPort) -> Looking {
        let names = self.pointed.lock().unwrap();
        let found = names.get(name.name.as_str()).cloned().unwrap_or_default();
        Box::pin(async move { found })
    }
}

fn name(text: &str) -> NamedPort {
    match text.parse() {
        Ok(Place::Name(name)) => name,
        other => panic!("{text} is no name: {other:?}"),
    }
}

impl Node {
    async fn connect(
        &self,
        node: Option<NodeId>,
        addresses: &[SocketAddr],
    ) -> Result<Connection, ConnectError> {
        let places = addresses.iter().copied().map(Place::Address);
        let leads: Vec<_> = places.map(dial::Lead::found).collect();
        self.inner.connect(node, &leads).await
    }
}

struct Running {
    node: Node,
    events: Events,
    state: Arc<MemoryState>,
    host: u8,
}

impl Running {
    fn at(&self) -> [SocketAddr; 1] {
        [address(self.host)]
    }

    fn id(&self) -> NodeId {
        self.node.identities()[0]
    }

    async fn reach(&self, other: &Self) -> Result<Connection, ConnectError> {
        self.node.connect(Some(other.id()), &other.at()).await
    }

    async fn connected(&mut self) -> Connection {
        match self.events.recv().await {
            Some(Event::Connected(connection)) => connection,
            other => panic!("expected a connection, not {other:?}"),
        }
    }

    fn told(&mut self) -> Vec<Event> {
        std::iter::from_fn(|| self.events.try_recv().ok()).collect()
    }

    /// Remove another node, with an operator asking for it.
    fn remove(&self, seed: u8) {
        let known = self.node.standing(id(seed)).trusted().unwrap();
        let choices = Choices {
            reason: known.signer.then_some(Reason::Revoked),
            ..Choices::default()
        };
        self.node
            .remove(id(seed), &choices, &Asker::NOBODY, |_| true)
            .unwrap();
    }

    /// Have its state be one that can be made to fail, with all that was in it.
    fn made_to_fail(&self) -> Arc<Failing> {
        let failing = Arc::new(Failing::new(self.state.snapshot()));
        let mut changing = self.node.inner.changing.lock().unwrap();
        changing.saved_at = failing.load(&mut |_| {}).unwrap();
        changing.state = failing.clone();
        failing
    }

    /// Have it hold a statement as though a peer had passed it on.
    fn takes_in(&self, signed: Signed) {
        let mut changing = self.node.inner.changing.lock().unwrap();
        let judged = changing.judge(|_| {
            Ok::<_, StateError>(Judging {
                changes: vec![Change::Statement(signed.clone())],
                ..Judging::default()
            })
        });
        judged.unwrap();
    }

    fn holds(&self) -> usize {
        self.node.accepted_secrets().len()
    }

    fn counter(&self) -> u64 {
        let node = self.id();
        let changing = self.node.inner.changing.lock().unwrap();
        changing.book.counter(node)
    }
}

/// Nodes with a network between them, who have all been told of each other.
struct Mesh {
    network: Network,
    /// The one that has admitted the others comes first.
    nodes: Vec<(u8, NodeType)>,
    secret: StealthSecret,
}

impl Mesh {
    /// A network, and the node types of the nodes made from seeds 1, 2 and on.
    fn new(node_types: &[NodeType]) -> Self {
        Self {
            network: Network::new(),
            nodes: (1..).zip(node_types.iter().copied()).collect(),
            secret: first_secret(),
        }
    }

    fn setup(&self, seed: u8) -> Setup {
        self.setup_with(seed, &self.nodes)
    }

    /// A node that has been told only of these.
    fn setup_with(&self, seed: u8, nodes: &[(u8, NodeType)]) -> Setup {
        let first = self.nodes.first().map_or(1, |(seed, _)| *seed);
        let saved = admitted_by(first, self.secret.clone(), &[seed], nodes);
        Setup {
            seeds: vec![seed],
            host: seed,
            also: vec![],
            hosts: vec![],
            accepted: Accepted::default(),
            state: Arc::new(MemoryState::new(saved)),
            networks: vec![],
            finds_hosts: false,
            relaying: RelaySettings::default(),
            limits: Limits::default(),
            names: vec![],
            resolver: Arc::new(SystemResolver),
            excluded: Excluded::default(),
            routes: Arc::new(AnyRoute),
        }
    }

    /// A node that has admitted the first of these, and that nobody has admitted.
    fn stranger(&self, seed: u8) -> Running {
        self.start(self.setup_with(seed, &[]))
    }

    fn start(&self, setup: Setup) -> Running {
        let socket = self.network.socket(address(setup.host));
        let started = self.start_with(setup, |config, accepted| {
            Node::start_accepting(socket, config, accepted)
        });
        started.unwrap()
    }

    fn start_with(
        &self,
        setup: Setup,
        start: impl FnOnce(Config, Accepted) -> Result<(Node, Events), NodeError>,
    ) -> Result<Running, NodeError> {
        let (node, events) = start(
            Config {
                identities: setup.seeds.into_iter().map(identity).collect(),
                announces: Announces {
                    addresses: match setup.hosts.is_empty() {
                        true => [vec![address(setup.host)], setup.also].concat(),
                        false => setup.hosts.into_iter().map(address).collect(),
                    },
                    names: setup.names,
                    ..Announces::default()
                },
                state: setup.state.clone(),
                resolver: setup.resolver,
                networks: setup.networks,
                excluded: setup.excluded,
                routes: setup.routes,
                finds_hosts: setup.finds_hosts,
                relaying: setup.relaying,
                limits: setup.limits,
            },
            setup.accepted,
        )?;
        Ok(Running {
            node,
            events,
            state: setup.state,
            host: setup.host,
        })
    }

    fn node(&self, seed: u8) -> Running {
        self.start(self.setup(seed))
    }

    /// The node made from `seed`, with the state that `saved` holds.
    fn restored(&self, seed: u8, saved: Saved) -> Running {
        let mut setup = self.setup(seed);
        setup.state = Arc::new(MemoryState::new(saved));
        self.start(setup)
    }
}

async fn settle() {
    tokio::time::sleep(Duration::from_secs(5)).await;
}

// spec: MWIR#connection-opening
// spec: MWIR#connection-checks
#[tokio::test(start_paused = true)]
async fn two_nodes_that_trust_each_other_connect() {
    let mesh = Mesh::new(&[HOST_SIGNER, DEVICE_MEMBER]);
    let mut one = mesh.node(1);
    let two = mesh.node(2);

    let connection = two.reach(&one).await.unwrap();
    assert_eq!(connection.peer(), one.id());
    assert_eq!(connection.peer_type(), HOST_SIGNER);
    assert_eq!(connection.remote_address(), Some(address(1)));
    assert_eq!(connection.opened_under(), first_secret().id());

    let other_end = one.connected().await;
    assert_eq!(other_end.peer(), two.id());
    assert_eq!(other_end.peer_type(), DEVICE_MEMBER);
    assert_eq!(other_end.local(), one.id());

    // spec: MCON#transport-security
    let shown = connection.quic().handshake_data().unwrap();
    let shown = shown
        .downcast::<noq::crypto::rustls::HandshakeData>()
        .unwrap();
    assert_eq!(shown.protocol.as_deref(), Some(&b"bes.grove/1"[..]));
    assert_eq!(shown.server_name, None);
    assert_eq!(
        shown.negotiated_key_exchange_group,
        Some(rustls::NamedGroup::X25519MLKEM768)
    );

    tokio::time::sleep(Duration::from_secs(600)).await;
    assert!(!connection.is_closed(), "a quiet connection stays open");
    connection.close();
    assert_eq!(other_end.closed().await, End::OutOfUse);
    settle().await;
    assert_eq!(one.node.connections().len(), 0);
}

// spec: MWIR#connection-checks
// spec: MIDN#mesh-keys
#[tokio::test(start_paused = true)]
async fn holding_the_secret_is_not_being_trusted() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let mut one = mesh.node(1);
    let stranger = mesh.stranger(9);

    let refused = stranger.reach(&one).await.unwrap_err();
    assert!(matches!(refused, ConnectError::RefusedByPeer), "{refused}");
    let refused = one.reach(&stranger).await.unwrap_err();
    assert!(
        matches!(refused, ConnectError::NotTrusted { node } if node == stranger.id()),
        "{refused}"
    );
    settle().await;
    assert!(one.told().is_empty());
    assert!(!one.state.snapshot().seen.contains_key(&stranger.id()));
}

// spec: MTRU#trusted-nodes
#[tokio::test(start_paused = true)]
async fn a_connection_ends_when_its_node_is_no_longer_trusted() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let (one, two, three) = (mesh.node(1), mesh.node(2), mesh.node(3));
    let removed = two.reach(&one).await.unwrap();
    let kept = three.reach(&one).await.unwrap();

    one.remove(2);
    assert_eq!(removed.closed().await, End::Refused);
    settle().await;
    assert!(!kept.is_closed());
}

// spec: MWIR#handshake-checks
#[tokio::test(start_paused = true)]
async fn only_the_node_that_was_meant_is_taken() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let (one, two, mut three) = (mesh.node(1), mesh.node(2), mesh.node(3));
    let refused = one
        .node
        .connect(Some(two.id()), &three.at())
        .await
        .unwrap_err();
    assert!(matches!(refused, ConnectError::Refused { .. }), "{refused}");

    // One of several addresses can lead to another node.
    let addresses = [address(3), address(77), address(2)];
    let connection = one.node.connect(Some(two.id()), &addresses).await.unwrap();
    assert_eq!(connection.peer(), two.id());

    let connection = one.node.connect(None, &three.at()).await.unwrap();
    assert_eq!(connection.peer(), three.id());
    assert_eq!(three.connected().await.peer(), one.id());
}

// spec: MIDN#several-identities
// spec: MWIR#first-packets
#[tokio::test(start_paused = true)]
async fn a_host_answers_as_each_of_its_identities_and_calls_as_its_primary() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let mut several = {
        let mut setup = mesh.setup(1);
        setup.seeds = vec![2, 1];
        setup.state = Arc::new(MemoryState::new(admitted(&[1, 2], &mesh.nodes)));
        mesh.start(setup)
    };
    let mut other = mesh.node(3);

    for wanted in [id(1), id(2)] {
        let connection = other
            .node
            .connect(Some(wanted), &several.at())
            .await
            .unwrap();
        assert_eq!(connection.peer(), wanted);
        assert_eq!(several.connected().await.local(), wanted);
    }
    let connection = other.node.connect(None, &several.at()).await.unwrap();
    assert_eq!(connection.peer(), id(1));

    several.reach(&other).await.unwrap();
    assert_eq!(other.connected().await.peer(), id(1));
}

/// Mesh keys of a second algorithm beside the one there is.
fn both_algorithms() -> Accepted {
    Accepted {
        mesh: vec![Algorithm::EcdsaP256, Algorithm::EcdsaP384],
        ..Accepted::default()
    }
}

fn only_weaker() -> Accepted {
    Accepted {
        mesh: vec![Algorithm::EcdsaP256],
        ..Accepted::default()
    }
}

/// The algorithm of the mesh key that a peer last presented.
fn presented_by(node: &Running, peer: NodeId) -> Algorithm {
    let changing = node.node.inner.changing.lock().unwrap();
    let (_, seen) = changing.book.highest_seen(peer).unwrap();
    match seen.regardless_of_limits() {
        Content::MeshKey(said) => said.key.algorithm(),
        _ => unreachable!(),
    }
}

// spec: MIDN#algorithm-changes
// spec: MWIR#connection-opening
#[tokio::test(start_paused = true)]
async fn two_nodes_use_the_strongest_algorithm_both_accept() {
    for (accepted, expected) in [
        (both_algorithms(), Some(Algorithm::EcdsaP384)),
        (Accepted::default(), Some(Algorithm::EcdsaP384)),
        (only_weaker(), Some(Algorithm::EcdsaP256)),
    ] {
        let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
        let one = {
            let mut setup = mesh.setup(1);
            setup.accepted = both_algorithms();
            mesh.start(setup)
        };
        let two = {
            let mut setup = mesh.setup(2);
            setup.accepted = accepted.clone();
            mesh.start(setup)
        };
        two.reach(&one).await.unwrap();
        one.reach(&two).await.unwrap();
        assert_eq!(Some(presented_by(&one, two.id())), expected);
        assert_eq!(Some(presented_by(&two, one.id())), expected);

        let newest = mesh.node(3);
        let shared = accepted.mesh.contains(&Algorithm::EcdsaP384);
        assert_eq!(newest.reach(&two).await.is_ok(), shared);
        assert_eq!(two.reach(&newest).await.is_ok(), shared);
    }
}

// spec: MWIR#connection-checks
// spec: MIDN#algorithm-changes
#[tokio::test(start_paused = true)]
async fn a_weaker_mesh_key_than_both_accept_is_refused() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let start = |seed| {
        let mut setup = mesh.setup(seed);
        setup.accepted = both_algorithms();
        mesh.start(setup)
    };
    let (mut honest, weak) = (start(1), start(2));
    // Its statements go on accepting the stronger one.
    for credentials in weak
        .node
        .inner
        .changing
        .lock()
        .unwrap()
        .credentials
        .values_mut()
    {
        credentials
            .shown
            .retain(|held| held.algorithm == Algorithm::EcdsaP256);
    }
    // spec: MWIR#closing-connections
    // Either end closes it for the version.
    for (from, to) in [(&weak, &honest), (&honest, &weak)] {
        let refused = from.reach(to).await.unwrap_err();
        assert!(matches!(refused, ConnectError::Incompatible), "{refused}");
        let peers = from.node.peers();
        assert!(peers.iter().all(|peer| peer.incompatible));
    }
    settle().await;
    assert!(honest.told().is_empty());
}

/// Open a connection to `node` with TLS of the caller's own making.
async fn open_with(
    from: &Running,
    to: &Running,
    tls: impl FnOnce(&Arc<Handshake>) -> rustls::ClientConfig,
) -> Result<noq::Connection, noq::ConnectionError> {
    let inner = &from.node.inner;
    let tls = tls(&inner.handshake(from.id(), None));
    let connection = inner
        .transport
        .connect(address(to.host), first_secret(), None, tls)
        .unwrap()
        .await?;
    // The acceptor finishes after the opener, and can still break it off.
    let stream = connection.accept_uni().await?;
    drop(stream);
    Ok(connection)
}

// spec: MWIR#connection-opening
// spec: MCON#transport-security
#[tokio::test(start_paused = true)]
async fn a_handshake_that_lacks_something_is_broken_off() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (mut one, two) = (mesh.node(1), mesh.node(2));
    open_with(&two, &one, Handshake::client).await.unwrap();
    one.connected().await;

    let classical = open_with(&two, &one, |handshake| {
        handshake.client_with(Arc::new(rustls::crypto::CryptoProvider {
            kx_groups: vec![kx_group::X25519],
            ..rustls::crypto::aws_lc_rs::default_provider()
        }))
    });
    assert!(
        classical.await.is_err(),
        "without the post-quantum exchange"
    );

    for protocols in [vec![], vec![b"bes.grove/2".to_vec()]] {
        let other = open_with(&two, &one, |handshake| {
            let mut tls = handshake.client();
            tls.alpn_protocols = protocols;
            tls
        });
        assert!(other.await.is_err(), "without the protocol's name");
    }

    let nameless = open_with(&two, &one, |handshake| {
        let mut tls = handshake.client();
        tls.client_auth_cert_resolver = Arc::new(Nameless);
        tls
    });
    assert!(nameless.await.is_err(), "without a certificate");

    let borrowed = open_with(&two, &one, |handshake| {
        // A certificate is there for anyone to copy who has connected to its
        // node, and the key isn't.
        let mut tls = handshake.client();
        let id = one.id();
        let changing = one.node.inner.changing.lock().unwrap();
        let theirs = changing.credentials[&id].shown[0].certified.clone();
        let own = changing.credentials.values().next().unwrap().shown[0].algorithm;
        drop(changing);
        tls.client_auth_cert_resolver = Arc::new(Borrowed(Arc::new(CertifiedKey::new(
            theirs.cert.clone(),
            MeshKey::generate(own).signing,
        ))));
        tls
    });
    assert!(borrowed.await.is_err(), "without holding the mesh key");
    settle().await;
    assert!(one.told().is_empty());
}

#[derive(Debug)]
struct Nameless;

impl rustls::client::ResolvesClientCert for Nameless {
    fn resolve(&self, _: &[&[u8]], _: &[rustls::SignatureScheme]) -> Option<Arc<CertifiedKey>> {
        None
    }

    fn has_certs(&self) -> bool {
        false
    }
}

#[derive(Debug)]
struct Borrowed(Arc<CertifiedKey>);

impl rustls::client::ResolvesClientCert for Borrowed {
    fn resolve(&self, _: &[&[u8]], _: &[rustls::SignatureScheme]) -> Option<Arc<CertifiedKey>> {
        Some(self.0.clone())
    }

    fn has_certs(&self) -> bool {
        true
    }
}

// spec: MWIR#connection-opening
#[tokio::test(start_paused = true)]
async fn a_handshake_is_given_up_after_thirty_seconds() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    // Nothing past the first packets reaches the acceptor, so it goes on
    // sending what it answered with.
    let mut passed = 0;
    mesh.network.rule(move |datagram| {
        if datagram.to == address(1) {
            passed += 1;
            if passed > 2 {
                return Fate::Drop;
            }
        }
        Fate::Deliver
    });
    let began = tokio::time::Instant::now();
    assert!(two.reach(&one).await.is_err());
    assert!(began.elapsed() <= Duration::from_secs(31));
    tokio::time::sleep(Duration::from_secs(5)).await;
    mesh.network.forget();
    tokio::time::sleep(Duration::from_secs(300)).await;
    assert_eq!(mesh.network.sent_by(address(1)), []);
}

// spec: MIDN#counters
// spec: MWIR#counter-refusals
#[tokio::test(start_paused = true)]
async fn a_node_restored_from_a_snapshot_recovers_whoever_connects() {
    for restored_calls in [true, false] {
        let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
        let mut one = mesh.node(1);
        let mut three = mesh.node(3);
        let two = mesh.node(2);
        let snapshot = two.state.snapshot();
        two.node.close().await;
        // The two peers last hear from it at different counters, both further on
        // than it gets by being started once from the snapshot.
        let mut later = snapshot.clone();
        let mut counter = two.counter();
        for peer in [&one, &three] {
            let passed = counter + 65_536;
            while counter <= passed {
                let two = mesh.restored(2, later);
                two.reach(peer).await.unwrap();
                two.node.close().await;
                counter = two.counter();
                later = two.state.snapshot();
            }
        }
        settle().await;
        one.told();
        three.told();

        let mut two = mesh.restored(2, snapshot);
        let before = two.counter();
        for peer in [&mut one, &mut three] {
            if restored_calls {
                two.reach(peer).await.unwrap();
            } else {
                // The refused node calls back whether or not this succeeds.
                let _ = peer.reach(&two).await;
            }
            settle().await;
            assert!(!peer.node.connections().is_empty());
        }
        let after = two.counter();
        assert!(after > before + (1 << 32));
        assert!(after < before + (2 << 32), "overtaken once and no more");
        let shared = |event: &Event| matches!(event, Event::IdentityShared(_));
        assert!(!two.told().iter().any(shared));
        assert_eq!(two.state.snapshot().counters[&id(2)], after);
    }
}

// spec: MWIR#connection-checks
#[tokio::test(start_paused = true)]
async fn two_nodes_restored_together_recover() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    // Each remembers the other from after its snapshot.
    let ahead = |seed: u8| {
        Signed::by(
            &identity(seed),
            Content::MeshKey(MeshKeyStatement {
                counter: 1 << 24,
                key: MeshKey::generate(Algorithm::EcdsaP384).public,
                mesh_algorithms: vec![Algorithm::EcdsaP384],
                identity_algorithms: vec![Algorithm::MlDsa65],
            }),
        )
    };
    let mut first = mesh.setup(1).state.snapshot();
    first.seen.insert(id(2), ahead(2));
    let mut second = mesh.setup(2).state.snapshot();
    second.seen.insert(id(1), ahead(1));

    let (one, two) = (mesh.restored(1, first), mesh.restored(2, second));
    let _ = one.reach(&two).await;
    settle().await;
    assert!(one.counter() > 1 << 32);
    assert!(two.counter() > 1 << 32);
    assert!(!one.node.connections().is_empty());
}

// spec: MIDN#shared-identities
#[tokio::test(start_paused = true)]
async fn a_cloned_node_finds_that_its_identity_is_shared() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let peer = mesh.node(1);
    let original = mesh.node(2);
    let snapshot = original.state.snapshot();
    let clone = {
        let mut setup = mesh.setup(2);
        setup.host = 3;
        setup.state = Arc::new(MemoryState::new(snapshot));
        mesh.start(setup)
    };
    let mut machines = [original, clone];
    let mut shared = [false, false];
    for _ in 0..4 {
        for (machine, shared) in machines.iter_mut().zip(&mut shared) {
            machine.reach(&peer).await.unwrap();
            settle().await;
            *shared |= machine
                .told()
                .iter()
                .any(|event| matches!(event, Event::IdentityShared(node) if *node == id(2)));
        }
    }
    assert_eq!(shared, [true, true]);
}

// spec: MIDN#counters
#[tokio::test(start_paused = true)]
async fn a_claim_about_a_counter_that_is_not_signed_by_the_node_is_disregarded() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let one = mesh.node(1);
    let before = one.counter();
    let claim = |seed: u8, content| Statement::sign(&identity(seed), content);
    let mesh_key = |counter| {
        Content::MeshKey(MeshKeyStatement {
            counter,
            key: MeshKey::generate(Algorithm::EcdsaP384).public,
            mesh_algorithms: vec![],
            identity_algorithms: vec![],
        })
    };
    let secret = Content::Secret(SecretStatement {
        number: u64::MAX,
        secret: first_secret(),
    });
    for claim in [claim(2, mesh_key(1 << 50)), claim(1, secret)] {
        assert!(!one.node.inner.hear_refusal(id(1), claim.encoded()).await);
    }
    let old = claim(1, mesh_key(before));
    assert!(one.node.inner.hear_refusal(id(1), old.encoded()).await);
    assert_eq!(one.counter(), before);
}

// spec: MIDN#mesh-keys
#[tokio::test(start_paused = true)]
async fn mesh_keys_are_replaced_without_anyone_asking() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let connection = one.reach(&two).await.unwrap();
    let counters = [one.counter(), two.counter()];

    connection.close();
    tokio::time::sleep(6 * DAY).await;
    assert_eq!(counters, [one.counter(), two.counter()]);
    tokio::time::sleep(40 * DAY).await;
    assert!(one.counter() > counters[0]);
    assert!(two.counter() > counters[1]);
    one.reach(&two).await.unwrap();
    two.reach(&one).await.unwrap();
}

// spec: MIDN#mesh-keys
#[tokio::test(start_paused = true)]
async fn mesh_keys_are_replaced_at_each_start() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    one.reach(&two).await.unwrap();
    let saved = one.state.snapshot();
    let key = |node: &Running| {
        let id = node.id();
        let changing = node.node.inner.changing.lock().unwrap();
        changing.credentials[&id].shown[0].certified.cert.clone()
    };
    let before = key(&one);
    let again = mesh.restored(1, saved);
    assert_ne!(key(&again), before);
    assert!(again.counter() > one.counter());
    again.reach(&two).await.unwrap();
}

// spec: MCON#rotation
#[tokio::test(start_paused = true)]
async fn a_rotation_reaches_every_node_and_the_former_secret_is_retired() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_MEMBER, DEVICE_MEMBER, HOST_SIGNER]);
    let (one, two, three) = (mesh.node(1), mesh.node(2), mesh.node(3));
    // 1 and 3 meet only by way of 2.
    let first = one.reach(&two).await.unwrap();
    let second = three.reach(&two).await.unwrap();
    settle().await;
    assert_eq!(one.node.nodes_behind(), [id(4)]);

    let new = one.node.rotate_secret(&Asker::NOBODY).unwrap();
    settle().await;
    for node in [&one, &two, &three] {
        assert_eq!(node.node.accepted_secrets(), [new, first_secret().id()]);
        assert_eq!(node.node.nodes_behind(), [id(4)]);
    }
    assert!(!first.is_closed() && !second.is_closed());

    // The last is still under the former secret, and is reached under it.
    let four = mesh.node(4);
    assert_eq!(four.holds(), 1);
    let last = one.reach(&four).await.unwrap();
    assert_eq!(last.opened_under(), first_secret().id());
    settle().await;
    assert!(one.node.nodes_behind().is_empty());

    // The members have a signer to tell them, and 3 is not connected to one.
    for node in [&one, &two, &four] {
        assert_eq!(node.node.accepted_secrets(), [new]);
    }
    assert_eq!(three.holds(), 2);
    three.reach(&one).await.unwrap();
    settle().await;
    assert_eq!(three.node.accepted_secrets(), [new]);

    // spec: MWIR#first-packets
    for connection in [&first, &second, &last] {
        assert!(!connection.is_closed());
    }
    let again = two.reach(&three).await.unwrap();
    assert_eq!(again.opened_under(), new);
}

// spec: MCON#rotation
// spec: MIDN#mesh-keys
#[tokio::test(start_paused = true)]
async fn a_node_that_was_away_returns_by_itself() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_MEMBER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    two.reach(&one).await.unwrap();
    let saved = two.state.snapshot();
    two.node.close().await;

    let new = one.node.rotate_secret(&Asker::NOBODY).unwrap();
    tokio::time::sleep(20 * DAY).await;
    one.node.inner.renew_mesh_keys().unwrap();
    assert_eq!(one.node.accepted_secrets(), [new, first_secret().id()]);

    let two = mesh.restored(2, saved);
    assert_eq!(two.node.accepted_secrets(), [first_secret().id()]);
    let connection = two.reach(&one).await.unwrap();
    assert_eq!(connection.opened_under(), first_secret().id());
    settle().await;
    assert_eq!(two.node.accepted_secrets(), [new]);
    assert_eq!(one.node.accepted_secrets(), [new]);
}

// spec: MCON#rotation
#[tokio::test(start_paused = true)]
async fn a_former_secret_is_kept_while_a_node_may_need_it() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_MEMBER, DEVICE_MEMBER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    one.reach(&two).await.unwrap();
    one.node.rotate_secret(&Asker::NOBODY).unwrap();
    tokio::time::sleep(DAY).await;
    assert_eq!(one.holds(), 2);
    assert_eq!(one.node.nodes_behind(), [id(3)]);

    // A lost phone is given up on by removing it.
    one.remove(3);
    settle().await;
    assert_eq!(one.holds(), 1);
    assert_eq!(two.holds(), 1);
}

// spec: MCON#rotation
#[tokio::test(start_paused = true)]
async fn only_a_host_signer_rotates() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_MEMBER, DEVICE_SIGNER]);
    let nodes = [mesh.node(1), mesh.node(2), mesh.node(3)];
    nodes[1].reach(&nodes[0]).await.unwrap();
    nodes[2].reach(&nodes[0]).await.unwrap();
    for node in &nodes[1..] {
        let refused = node.node.rotate_secret(&Asker::NOBODY).unwrap_err();
        assert!(matches!(refused, NodeError::NotHostSigner));
        // One that signs a statement regardless is not heeded.
        let content = Content::Secret(SecretStatement {
            number: 1,
            secret: StealthSecret::generate(),
        });
        let signer = &node.node.inner.changing.lock().unwrap().primary().clone();
        let signed = Signed::by(signer, content);
        let inner = &node.node.inner;
        let mut changing = inner.changing.lock().unwrap();
        let held =
            changing.save(|changing| changing.book.hold_limited_secret(signed.clone(), None));
        held.unwrap();
        drop(changing);
        inner.changed();
    }
    settle().await;
    assert_eq!(nodes[0].node.accepted_secrets(), [first_secret().id()]);
}

// spec: MCON#rotation
#[tokio::test(start_paused = true)]
async fn two_rotations_on_either_side_of_a_partition_are_settled_alike() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    one.node.rotate_secret(&Asker::NOBODY).unwrap();
    two.node.rotate_secret(&Asker::NOBODY).unwrap();
    assert_ne!(one.node.accepted_secrets(), two.node.accepted_secrets());

    let connection = one.reach(&two).await.unwrap();
    assert_eq!(connection.opened_under(), first_secret().id());
    settle().await;
    let settled = one.node.accepted_secrets();
    assert_eq!(settled, two.node.accepted_secrets());
    assert_eq!(settled.len(), 1);
}

// spec: MCON#finding-peers
#[tokio::test(start_paused = true)]
async fn addresses_reach_nodes_that_are_not_connected() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let (one, two, three) = (mesh.node(1), mesh.node(2), mesh.node(3));
    one.reach(&two).await.unwrap();
    three.reach(&two).await.unwrap();
    settle().await;
    assert_eq!(
        three.node.announced(one.id()).unwrap().addresses,
        [address(1)]
    );

    let public: SocketAddr = "203.0.113.9:6374".parse().unwrap();
    one.node
        .announce(Announces {
            addresses: vec![public],
            ..Announces::default()
        })
        .unwrap();
    settle().await;
    assert_eq!(three.node.announced(one.id()).unwrap().addresses, [public]);

    // A node started again has a higher counter to announce with.
    let again = mesh.restored(1, one.state.snapshot());
    again.reach(&two).await.unwrap();
    settle().await;
    assert_eq!(
        three.node.announced(one.id()).unwrap().addresses,
        [address(1)]
    );
}

/// Open a statement stream beside the ones the node opens itself.
async fn send_stream(connection: &Connection, parts: &[Vec<u8>]) -> noq::SendStream {
    let mut stream = connection.quic().open_uni().await.unwrap();
    for part in parts {
        stream.write_all(part).await.unwrap();
    }
    stream
}

fn signed_secret(seed: u8, number: u64) -> Statement {
    Statement::sign(
        &identity(seed),
        Content::Secret(SecretStatement {
            number,
            secret: StealthSecret::generate(),
        }),
    )
}

// spec: MWIR#statement-streams
// spec: MWIR#signed-statements
#[tokio::test(start_paused = true)]
async fn one_bad_statement_does_not_stop_the_rest() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let connection = two.reach(&one).await.unwrap();

    let key = identity(2).public().clone();
    let good = signed_secret(2, 1);
    let mut altered = signed_secret(2, 2).encoded().to_vec();
    *altered.last_mut().unwrap() ^= 1;
    let unknown = sign_body(
        &identity(2),
        &cbor::encode(|out| {
            out.map(2)?.u8(1)?.u8(200)?;
            out.u8(3)?.bytes(id(2).as_bytes())?;
            Ok(())
        }),
    );
    let not_a_statement = cbor::encode(|out| out.array(2)?.null()?.u8(7).map(drop));

    let stream = send_stream(
        &connection,
        &[
            vec![2],
            encode_passed(Some(key.encoded()), &unknown),
            encode_passed(None, &altered),
            not_a_statement,
            encode_passed(None, good.encoded()),
        ],
    )
    .await;
    settle().await;
    let Some(Content::Secret(said)) = good.understood() else {
        unreachable!()
    };
    assert_eq!(one.node.accepted_secrets()[0], said.secret.id());
    assert_eq!(one.holds(), 2);
    let stopped = tokio::time::timeout(Duration::from_secs(5), stream.stopped()).await;
    assert!(stopped.is_err(), "still read");
}

// spec: MWIR#statement-streams
// spec: MWIR#streams
#[tokio::test(start_paused = true)]
async fn a_stream_that_cannot_be_read_is_refused_and_the_connection_goes_on() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let connection = two.reach(&one).await.unwrap();
    for (what, code, parts) in [
        ("an unknown kind", 1, vec![vec![0x18, 99], vec![0; 100]]),
        ("a kind of two directions", 0, vec![vec![9], vec![0xa0]]),
        ("a kind that isn't a number", 2, vec![vec![0x41, 1]]),
        ("a kind in a longer form", 2, vec![vec![0x18, 2]]),
        ("a kind longer than any", 2, vec![vec![0x6a]]),
        ("a kind that isn't CBOR", 2, vec![vec![0xff]]),
        ("an indefinite array", 2, vec![vec![2], vec![0x9f]]),
        ("routes that are no map", 2, vec![vec![11], vec![0x80]]),
        ("routes without a relay cost", 2, vec![vec![11], vec![0xa0]]),
        (
            "an array too long",
            2,
            vec![vec![2], vec![0x82, 0xf6, 0x5a, 0, 0x10, 0, 0]],
        ),
        (
            "a key whose length is in a longer form",
            2,
            vec![vec![2], vec![0x82, 0x58, 1, 0xff, 0xa0]],
        ),
    ] {
        let stream = send_stream(&connection, &parts).await;
        let stopped = tokio::time::timeout(Duration::from_secs(5), stream.stopped()).await;
        assert_eq!(
            stopped.expect(what).unwrap(),
            Some(VarInt::from_u32(code)),
            "{what}"
        );
    }
    for (what, code, begun) in [
        ("a kind of one direction", 0, &b"\x01"[..]),
        ("an unknown kind", 1, b"\x17"),
        ("a kind longer than any", 2, b"\x6a"),
        ("a request to connect that lacks a port", 2, b"\x06\xa0"),
        ("a query that is no map", 2, b"\x09\x80"),
        ("a request for a path that is no map", 2, b"\x0a\x80"),
        ("a request for a path that isn't CBOR", 2, b"\x0a\xff"),
    ] {
        let (mut send, mut receive) = connection.quic().open_bi().await.unwrap();
        send.write_all(begun).await.unwrap();
        let code = Some(VarInt::from_u32(code));
        let stopped = tokio::time::timeout(Duration::from_secs(5), send.stopped()).await;
        assert_eq!(stopped.expect(what).unwrap(), code, "{what}");
        assert_eq!(receive.received_reset().await.unwrap(), code, "{what}");
    }

    assert!(!connection.is_closed());
    let good = signed_secret(2, 1);
    let key = identity(2).public().clone();
    let passed = encode_passed(Some(key.encoded()), good.encoded());
    // What isn't a key and a statement is passed over, and so is what follows
    // the two.
    // spec: MWIR#statement-streams
    let parts = [
        vec![2],
        vec![0],
        vec![0x81, 0],
        vec![0xa0],
        [&[0x83], &passed[1..], &[0]].concat(),
    ];
    let _stream = send_stream(&connection, &parts).await;
    settle().await;
    assert_eq!(one.holds(), 2);
}

// spec: MWIR#retired-secrets
#[tokio::test(start_paused = true)]
async fn a_list_of_retired_secrets_counts_only_from_a_signer_to_a_member() {
    let mesh = Mesh::new(&[
        HOST_SIGNER,
        HOST_MEMBER,
        HOST_MEMBER,
        HOST_SIGNER,
        DEVICE_MEMBER,
    ]);
    let list = |ids: &[SecretId]| {
        let list = cbor::encode(|out| {
            out.array(ids.len() as u64)?;
            for id in ids {
                out.bytes(id.as_bytes())?;
            }
            Ok(())
        });
        [vec![3], list]
    };
    // Node 5 never appears, so nothing is retired on its own account.
    for (from, to, heeded) in [(1, 2, true), (3, 2, false), (4, 1, false)] {
        let (from, to) = (mesh.node(from), mesh.node(to));
        let connection = from.reach(&to).await.unwrap();
        let mut current = StealthSecret::generate();
        for number in 1..=2 {
            current = StealthSecret::generate();
            let held = HeldSecret {
                number,
                secret: current.clone(),
                signed: None,
            };
            let mut changing = to.node.inner.changing.lock().unwrap();
            let held =
                changing.save(|changing| changing.book.hold_secret(held.clone(), None, None));
            held.unwrap();
        }
        assert_eq!(to.holds(), 3);
        let unknown = StealthSecret::generate().id();
        let ids = [current.id(), unknown, first_secret().id()];
        let _stream = send_stream(&connection, &list(&ids)).await;
        settle().await;
        assert_eq!(to.holds(), if heeded { 2 } else { 3 });
        assert_eq!(to.node.accepted_secrets()[0], current.id());
    }
}

// spec: MCON#hiding
// spec: MWIR#packets
#[tokio::test(start_paused = true)]
async fn nothing_outside_encryption_names_a_node() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    one.reach(&two).await.unwrap().close();
    two.reach(&one).await.unwrap();
    one.node.rotate_secret(&Asker::NOBODY).unwrap();
    settle().await;

    let names: Vec<Vec<u8>> = vec![
        id(1).as_bytes().to_vec(),
        id(2).as_bytes().to_vec(),
        first_secret().as_bytes().to_vec(),
        first_secret().id().as_bytes().to_vec(),
        b"bes.grove".to_vec(),
        b"mesh".repeat(2),
    ];
    let recorded = mesh.network.recorded();
    assert!(recorded.len() > 10);
    for datagram in &recorded {
        for name in &names {
            for part in name.windows(8) {
                assert!(!datagram.bytes.windows(8).any(|window| window == part));
            }
        }
        // spec: MWIR#packets
        assert_eq!(datagram.bytes[0] & 0x40, 0x40);
    }
}

/// The acceptor's first reply is a little over the three times what it has
/// received that QUIC lets it send before the opener's address is proven, which
/// costs one round trip. This keeps it from coming to cost another.
#[tokio::test(start_paused = true)]
async fn a_connection_opens_in_under_four_round_trips() {
    const ONE_WAY: Duration = Duration::from_millis(50);

    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    mesh.network.rule(|_| Fate::Delay(ONE_WAY));
    let began = tokio::time::Instant::now();
    two.reach(&one).await.unwrap();
    assert!(began.elapsed() < 8 * ONE_WAY, "{:?}", began.elapsed());
}

#[tokio::test(start_paused = true)]
async fn a_node_stops_when_it_is_dropped() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let one = mesh.node(1);
    let Running { node, .. } = mesh.node(2);
    let connection = node.connect(Some(id(1)), &one.at()).await.unwrap();
    drop(node);
    connection.closed().await;
    settle().await;
    assert!(one.node.connections().is_empty());
}

// spec: MWIR#connection-opening
// spec: MCON#rotation
#[tokio::test]
async fn two_nodes_connect_over_udp() {
    let start = |seed| {
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let nodes = [(1, HOST_SIGNER), (2, HOST_SIGNER)];
        Node::start_on(
            socket,
            Config {
                identities: vec![identity(seed)],
                announces: Announces::default(),
                state: Arc::new(MemoryState::new(admitted(&[seed], &nodes))),
                resolver: Arc::new(SystemResolver),
                networks: vec![],
                excluded: Excluded::default(),
                routes: Arc::new(AnyRoute),
                finds_hosts: false,
                relaying: RelaySettings::default(),
                limits: Limits::default(),
            },
        )
        .unwrap()
    };
    let ((one, _), (two, _)) = (start(1), start(2));
    let connection = two
        .connect(Some(id(1)), &[one.inner.transport.local_addr().unwrap()])
        .await
        .unwrap();
    assert_eq!(connection.peer(), id(1));

    let secret = one.rotate_secret(&Asker::NOBODY).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while [&one, &two].map(Node::accepted_secrets) != [[secret], [secret]] {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("both hold the new secret and neither the former one");
    assert!(!connection.is_closed());
    two.close().await;
}
