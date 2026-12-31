//! What a node keeps off, and what it does all the same.

use super::{
    finding::{HOUR, heard, minutes, reached},
    *,
};
use crate::{
    address::MESH_PORT,
    state::{Contact, ReachedAddress, State, StateError},
};

const LAN: u32 = 2;
pub(super) const TAILNET: u32 = 7;

/// A further address of a host, by an interface that others leave out.
pub(super) fn tailnet(host: u8) -> SocketAddr {
    SocketAddr::from(([100, 64, 0, host], MESH_PORT))
}

pub(super) fn without_tailnet() -> Excluded {
    Excluded {
        interfaces: BTreeSet::from([TAILNET]),
        addresses: BTreeSet::from([tailnet(1).ip()]),
    }
}

/// A machine that sends to every address on its tailnet by that, and to
/// anywhere else by its local network, but for what it is told.
#[derive(Default)]
pub(super) struct Table(Mutex<HashMap<IpAddr, Result<Option<u32>, String>>>);

impl Table {
    fn lead(&self, to: SocketAddr, by: Result<Option<u32>, String>) {
        self.0.lock().unwrap().insert(to.ip(), by);
    }
}

impl Routes for Table {
    fn sends_by(&self, ip: IpAddr) -> Routing {
        let told = self.0.lock().unwrap().get(&ip).cloned();
        let by = told.unwrap_or(match ip {
            IpAddr::V4(ip) if ip.octets()[0] == 100 => Ok(Some(TAILNET)),
            _ => Ok(Some(LAN)),
        });
        Box::pin(async move { by })
    }
}

impl Mesh {
    /// Two hosts that are each at an address of their tailnet too.
    fn on_tailnet() -> Self {
        let mesh = Self::new(&[HOST_SIGNER, HOST_SIGNER]);
        for host in [1, 2] {
            mesh.network.also_at(address(host), tailnet(host));
        }
        mesh
    }

    pub(super) fn sent_to(&self, to: SocketAddr) -> usize {
        let sent = self.network.recorded().into_iter();
        sent.filter(|datagram| datagram.to == to).count()
    }
}

impl Setup {
    /// Knowing which way each address leads.
    fn routed(self) -> Self {
        Self {
            routes: Arc::new(Table::default()),
            ..self
        }
    }

    fn keeping_off(self) -> Self {
        Self {
            excluded: without_tailnet(),
            ..self.routed()
        }
    }
}

impl Running {
    pub(super) fn gives(&self, other: u8, places: &[Place]) {
        let given = BTreeMap::from([(id(other), places.to_vec())]);
        self.node.try_also(given);
    }

    fn peer(&self) -> Peer {
        let [peer] = &self.node.peers()[..] else {
            panic!("expected one other node");
        };
        peer.clone()
    }

    /// The addresses of another node that are noted as left out.
    pub(super) fn leaves_out(&self, other: u8) -> BTreeSet<SocketAddr> {
        let changing = self.node.inner.changing.lock().unwrap();
        let left_out = changing.left_out.get(&id(other));
        let left_out = left_out.into_iter().flat_map(BTreeMap::keys);
        left_out.copied().collect()
    }

    /// Take in that another node says it is at this address alone.
    pub(super) fn hears_where(&self, other: u8, address: SocketAddr, sequence: u64) {
        self.hears_of(other, &[address], &[], sequence);
    }

    /// Take in that another node says it is at these addresses, and has
    /// learned of itself at these others.
    pub(super) fn hears_of(
        &self,
        other: u8,
        addresses: &[SocketAddr],
        learned: &[SocketAddr],
        sequence: u64,
    ) {
        let changing = &mut *self.node.inner.changing.lock().unwrap();
        let said = Content::Announcement(Announcement {
            number: AnnouncementNumber {
                counter: 1,
                sequence,
            },
            addresses: addresses.to_vec(),
            learned: learned.to_vec(),
            names: vec![],
            description: None,
            latest_secret: changing.book.current_secret().unwrap().latest(),
        });
        let said = vec![Signed::by(&identity(other), said)];
        let held = changing.save(|changing| changing.book.hold_announcements(said.clone(), None));
        held.unwrap();
    }

    /// Try another node everywhere that it could be.
    async fn tries_all(&self, other: u8) -> Result<Connection, ConnectError> {
        let inner = &self.node.inner;
        let all = inner.changing.lock().unwrap().places_of(id(other));
        inner.connect(Some(id(other)), &all).await
    }

    fn says_nothing_of_where_it_is(&self) {
        self.node.announce(Announces::default()).unwrap();
    }

    /// The one connection this node has.
    fn only_connection(&self) -> ConnectionNumber {
        let changing = self.node.inner.changing.lock().unwrap();
        let open: Vec<_> = changing.live().collect();
        let [connection] = &open[..] else {
            panic!("expected one connection, not {}", open.len());
        };
        connection.number()
    }

    fn runs_to(&self) -> Vec<SocketAddr> {
        let connections = self.node.connections().into_iter();
        connections.filter_map(|one| one.remote_address()).collect()
    }
}

/// Two hosts connected over the tailnet since before the first leaves it out,
/// the second having said nothing of where else it is.
async fn connected_over_tailnet() -> (Mesh, Running, Running) {
    let mesh = Mesh::on_tailnet();
    let known = [reached(2, tailnet(2), false)];
    let one = mesh.start(mesh.finder(1).knowing(known).routed());
    let two = mesh.start(mesh.finder(2));
    two.says_nothing_of_where_it_is();
    settle().await;
    assert_eq!(one.runs_to(), [tailnet(2)]);
    one.node.exclude(without_tailnet()).unwrap();
    settle().await;
    (mesh, one, two)
}

// spec: MCON#finding-peers
// spec: MPRC#excluded-interfaces
#[tokio::test(start_paused = true)]
async fn an_address_by_an_excluded_interface_is_tried_only_once_it_is_given() {
    let mesh = Mesh::on_tailnet();
    let known = [reached(2, tailnet(2), false)];
    let one = mesh.start(mesh.finder(1).knowing(known).keeping_off());
    let _two = mesh.start(mesh.setup(2));
    minutes(10).await;
    assert_eq!(mesh.sent_to(tailnet(2)), 0);
    // spec: MSHM#listing-nodes
    assert_eq!(one.peer().left_out, [(tailnet(2), TAILNET)].into());
    assert_eq!(one.peer().route, Route::None);

    one.gives(2, &[Place::Address(tailnet(2))]);
    settle().await;
    assert_eq!(one.runs_to(), [tailnet(2)]);
    assert_eq!(one.peer().left_out, BTreeMap::new());
}

// spec: MSHM#listing-nodes
#[tokio::test(start_paused = true)]
async fn an_address_is_left_out_until_it_is_given_with_its_port() {
    let mesh = Mesh::on_tailnet();
    let forwarded = SocketAddr::new(tailnet(2).ip(), 7000);
    let known = [reached(2, forwarded, false)];
    let one = mesh.start(mesh.finder(1).knowing(known).keeping_off());
    minutes(10).await;
    assert_eq!(one.peer().left_out, [(forwarded, TAILNET)].into());

    one.gives(2, &[Place::Address(tailnet(2))]);
    minutes(10).await;
    assert_eq!(mesh.sent_to(forwarded), 0);
    assert_eq!(one.peer().left_out, [(forwarded, TAILNET)].into());

    one.gives(2, &[Place::Address(forwarded)]);
    assert_eq!(one.peer().left_out, BTreeMap::new());
    minutes(10).await;
    assert!(mesh.sent_to(forwarded) > 0);
    assert_eq!(one.peer().left_out, BTreeMap::new());
}

// spec: MCON#finding-peers
#[tokio::test(start_paused = true)]
async fn a_name_that_leads_by_an_excluded_interface_goes_by_who_gave_it() {
    let mesh = Mesh::on_tailnet();
    let names = Arc::new(Names::default());
    names.point("two.example.org", [tailnet(2)]);
    let one = mesh.start(Setup {
        resolver: names,
        ..mesh.setup(1).keeping_off()
    });
    let _two = mesh.node(2);
    let place = Place::Name(name("two.example.org"));

    let announced = [dial::Lead::found(place.clone())];
    let tried = one.node.inner.connect(Some(id(2)), &announced).await;
    assert!(matches!(tried, Err(ConnectError::NoAnswer)), "{tried:?}");
    assert_eq!(mesh.sent_to(tailnet(2)), 0);

    one.gives(2, std::slice::from_ref(&place));
    let given = [dial::Lead { place, given: true }];
    let connected = one.node.inner.connect(Some(id(2)), &given).await.unwrap();
    assert_eq!(connected.remote_address(), Some(tailnet(2)));
}

// spec: MCON#finding-peers
#[tokio::test(start_paused = true)]
async fn an_address_is_tried_where_nobody_can_say_which_way_it_leads() {
    let mesh = Mesh::on_tailnet();
    let routes = Arc::new(Table::default());
    routes.lead(tailnet(2), Err("no answer".into()));
    let one = mesh.start(Setup {
        routes,
        ..mesh.setup(1).keeping_off()
    });
    let _two = mesh.node(2);
    one.node.connect(Some(id(2)), &[tailnet(2)]).await.unwrap();
}

/// Takes a while to say which way each address leads, and counts how many it
/// is asked about at once.
#[derive(Default)]
struct Counting {
    asked: Arc<AtomicUsize>,
    most: Arc<AtomicUsize>,
}

impl Routes for Counting {
    fn sends_by(&self, _ip: IpAddr) -> Routing {
        let (asked, most) = (self.asked.clone(), self.most.clone());
        Box::pin(async move {
            let now = asked.fetch_add(1, Ordering::Relaxed) + 1;
            most.fetch_max(now, Ordering::Relaxed);
            tokio::time::sleep(Duration::from_secs(1)).await;
            asked.fetch_sub(1, Ordering::Relaxed);
            Ok(Some(TAILNET))
        })
    }
}

// spec: MCON#finding-peers
#[tokio::test(start_paused = true)]
async fn only_so_many_routes_are_asked_after_at_once() {
    let mesh = Mesh::on_tailnet();
    let routes = Arc::new(Counting::default());
    let one = mesh.start(Setup {
        routes: routes.clone(),
        ..mesh.setup(1).keeping_off()
    });
    let many: Vec<_> = (0..100)
        .map(|nth| SocketAddr::from(([10, 1, 0, nth], MESH_PORT)))
        .collect();
    one.node.connect(Some(id(2)), &many).await.unwrap_err();
    assert_eq!(one.leaves_out(2), many.into_iter().collect());
    assert_eq!(routes.most.load(Ordering::Relaxed), 32);
}

// spec: MCON#finding-peers
#[tokio::test(start_paused = true)]
async fn a_lan_address_reached_by_an_excluded_interface_is_left_out() {
    let mesh = Mesh::on_tailnet();
    let routes = Arc::new(Table::default());
    routes.lead(address(2), Ok(Some(TAILNET)));
    let one = mesh.start(Setup {
        routes,
        ..mesh.setup(1).keeping_off()
    });
    let _two = mesh.node(2);
    let tried = one.node.connect(Some(id(2)), &[address(2)]).await;
    assert!(matches!(tried, Err(ConnectError::NoAnswer)), "{tried:?}");
    assert_eq!(mesh.sent_to(address(2)), 0);
}

// spec: MPRC#excluded-interfaces
// spec: MWIR#announcements
#[tokio::test(start_paused = true)]
async fn an_address_is_announced_for_as_long_as_nothing_leaves_it_out() {
    let mesh = Mesh::on_tailnet();
    let one = mesh.start(mesh.setup(1).routed());
    let two = mesh.node(2);
    let both = [address(1), tailnet(1)];
    one.node
        .announce(Announces {
            addresses: both.to_vec(),
            ..Announces::default()
        })
        .unwrap();
    one.reach(&two).await.unwrap();
    settle().await;
    let heard = || two.node.announced(id(1)).unwrap().addresses;
    assert_eq!(heard(), both);

    one.node.exclude(without_tailnet()).unwrap();
    settle().await;
    assert_eq!(heard(), [address(1)]);
    assert_eq!(one.node.connections().len(), 1);

    one.node.exclude(Excluded::default()).unwrap();
    settle().await;
    assert_eq!(heard(), both);
}

// spec: MPRC#excluded-interfaces
#[tokio::test(start_paused = true)]
async fn an_open_connection_over_an_excluded_interface_is_one_like_any_other() {
    let (mesh, one, two) = connected_over_tailnet().await;
    let before = one.only_connection();
    two.node
        .announce(Announces {
            addresses: vec![address(2)],
            ..Announces::default()
        })
        .unwrap();
    minutes(30).await;
    assert_eq!(one.only_connection(), before);
    assert_eq!(one.runs_to(), [tailnet(2)]);
    assert_eq!(mesh.sent_to(address(2)), 0, "it has no need of another");
    assert_eq!(one.peer().route, Route::Direct);
    assert_eq!(one.peer().left_out, BTreeMap::new());
}

// spec: MPRC#excluded-interfaces
#[tokio::test(start_paused = true)]
async fn a_connection_that_the_other_host_opens_by_an_excluded_interface_is_used() {
    let mesh = Mesh::on_tailnet();
    let outside = SocketAddr::new(tailnet(2).ip(), 40000);
    mesh.network.translate(address(2), outside, false);
    let one = mesh.start(mesh.finder(1).keeping_off());
    let two = mesh.node(2);
    two.reach(&one).await.unwrap();
    settle().await;
    let before = one.only_connection();
    minutes(30).await;
    assert_eq!(one.only_connection(), before);
    assert_eq!(one.runs_to(), [outside]);
    assert_eq!(mesh.sent_to(address(2)), 0, "it has no need of another");
    assert_eq!(one.peer().left_out, BTreeMap::new());
}

// spec: MCON#finding-peers
// spec: MIDN#counters
#[tokio::test(start_paused = true)]
async fn a_node_given_only_by_name_is_connected_to_again_wherever_that_leads() {
    let mesh = Mesh::on_tailnet();
    let names = Arc::new(Names::default());
    names.point("two.example.org", [tailnet(2)]);
    let one = mesh.start(Setup {
        resolver: names,
        ..mesh.setup(1).keeping_off()
    });
    let _two = mesh.node(2);
    let again = || {
        let inner = one.node.inner.clone();
        inner.reconnect(id(2), Some(tailnet(2)))
    };
    again().await;
    assert_eq!(mesh.sent_to(tailnet(2)), 0);

    one.gives(2, &[Place::Name(name("two.example.org"))]);
    again().await;
    assert_eq!(one.runs_to(), [tailnet(2)]);
}

// spec: MCON#learned-addresses
// spec: MWIR#address-reports
#[tokio::test(start_paused = true)]
async fn nothing_is_learned_over_an_excluded_interface() {
    let outside = |last| SocketAddr::from(([203, 0, 113, last], 40000));
    let by_excluded = Ok(Some(TAILNET));
    let not_told = Err("no answer".to_owned());
    for by in [by_excluded, not_told] {
        let mesh = Mesh::on_tailnet();
        mesh.network.translate(address(1), outside(7), false);
        let routes = Arc::new(Table::default());
        routes.lead(tailnet(2), by.clone());
        let one = mesh.start(Setup {
            routes: routes.clone(),
            ..mesh.setup(1).keeping_off()
        });
        let _two = mesh.node(2);
        one.gives(2, &[Place::Address(tailnet(2))]);
        let given = dial::Lead {
            place: Place::Address(tailnet(2)),
            given: true,
        };
        one.node.inner.connect(Some(id(2)), &[given]).await.unwrap();
        settle().await;
        let learned = || one.node.announced(id(1)).unwrap().learned;
        assert_eq!(learned(), []);

        // The route is asked after again when the peer next says so.
        routes.lead(tailnet(2), Ok(Some(LAN)));
        mesh.network.translate(address(1), outside(8), false);
        minutes(1).await;
        let clear = SocketAddr::new(outside(8).ip(), MESH_PORT);
        assert_eq!(learned(), [clear]);

        // What it said before is of where this node was seen until then.
        routes.lead(tailnet(2), by);
        mesh.network.translate(address(1), outside(9), false);
        minutes(1).await;
        assert_eq!(learned(), [clear]);
        assert!(one.node.inner.changing.lock().unwrap().seen_at.is_empty());
    }
}

// spec: MCON#blocked-port
#[tokio::test(start_paused = true)]
async fn a_host_connected_over_an_excluded_interface_has_no_blocked_port() {
    let mesh = Mesh::on_tailnet();
    mesh.network.rule(|datagram| match datagram.to {
        to if to == address(2) => Fate::Drop,
        _ => Fate::Deliver,
    });
    let known = [reached(2, address(2), false)];
    let one = mesh.start(mesh.finder(1).knowing(known).keeping_off());
    let _two = mesh.start(mesh.setup(2));
    one.hears_where(2, address(2), 1);
    minutes(10).await;
    let silent: Vec<_> = one.node.unanswered();
    assert_eq!(
        silent.iter().map(|at| at.address).collect::<Vec<_>>(),
        [address(2)]
    );

    one.gives(2, &[Place::Address(tailnet(2))]);
    minutes(1).await;
    assert_eq!(one.runs_to(), [tailnet(2)]);
    assert_eq!(one.node.unanswered(), []);
}

// spec: MPRC#excluded-interfaces
#[tokio::test(start_paused = true)]
async fn a_host_is_tried_again_as_soon_as_it_is_no_longer_left_out() {
    let mesh = Mesh::on_tailnet();
    // It is dormant, so that it would otherwise be tried only in an hour.
    let known = [
        reached(2, tailnet(2), false),
        heard(2, Duration::ZERO),
        Change::Ran(DAY * 40),
    ];
    let one = mesh.start(mesh.finder(1).knowing(known).keeping_off());
    let _two = mesh.start(mesh.setup(2));
    minutes(10).await;
    assert_eq!(one.node.connections().len(), 0);

    one.node.exclude(Excluded::default()).unwrap();
    settle().await;
    assert!(
        one.runs_to().contains(&tailnet(2)),
        "it waits out its back-off"
    );
}

// spec: MPRC#excluded-interfaces
#[tokio::test(start_paused = true)]
async fn a_host_that_nothing_was_left_out_of_waits_out_its_back_off() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let known = [2, 3].map(|seed| reached(seed, address(seed), false));
    let one = mesh.start(mesh.finder(1).knowing(known).routed());
    let _two = mesh.start(mesh.setup(2));
    tokio::time::sleep(HOUR).await;
    assert_eq!(one.runs_to(), [address(2)]);

    // Up to just after the end of a try, which another then follows only in
    // some minutes.
    let second = Duration::from_secs(1);
    minutes(1).await;
    let before = mesh.sent_to(address(3));
    while mesh.sent_to(address(3)) == before {
        tokio::time::sleep(second).await;
    }
    tokio::time::sleep(second * 40).await;
    let before = mesh.sent_to(address(3));
    one.node.exclude(without_tailnet()).unwrap();
    minutes(1).await;
    assert_eq!(mesh.sent_to(address(3)), before);
    minutes(6).await;
    assert!(mesh.sent_to(address(3)) > before);
}

// spec: MPRC#excluded-interfaces
#[tokio::test(start_paused = true)]
async fn an_interface_that_comes_and_goes_hurries_nobody_left_out_for_another() {
    let mesh = Mesh::on_tailnet();
    // It is dormant, so that it is tried about once in an hour, and so is
    // anybody else who is where it was.
    let known = [address(2), tailnet(2)].map(|address| ReachedAddress {
        address,
        local: false,
    });
    let known = Change::Contact {
        node: id(2),
        contact: Contact {
            addresses: known.to_vec(),
            last_connected: None,
            idle: false,
        },
    };
    let known = [known, heard(2, Duration::ZERO), Change::Ran(DAY * 40)];
    let one = mesh.start(mesh.finder(1).knowing(known).keeping_off());
    minutes(4 * 60).await;
    assert_eq!(one.leaves_out(2), BTreeSet::from([tailnet(2)]));

    let mut with_another = without_tailnet();
    with_another.interfaces.insert(TAILNET + 1);
    let mut busy = 0;
    for nth in 0..4 * 60 {
        let before = mesh.sent_to(address(2));
        one.node
            .exclude(match nth % 2 {
                0 => with_another.clone(),
                _ => without_tailnet(),
            })
            .unwrap();
        minutes(1).await;
        busy += usize::from(mesh.sent_to(address(2)) > before);
    }
    assert!((1..60).contains(&busy), "it was tried in {busy} minutes");
}

/// A state that can be made to refuse to save anything.
struct Failing {
    saved: Mutex<Saved>,
    fails: AtomicBool,
}

impl Failing {
    fn new(saved: Saved) -> Self {
        Self {
            saved: Mutex::new(saved),
            fails: AtomicBool::new(false),
        }
    }

    fn fails(&self, fails: bool) {
        self.fails.store(fails, Ordering::Relaxed);
    }
}

impl State for Failing {
    fn load(&self) -> Result<Saved, StateError> {
        Ok(self.saved.lock().unwrap().clone())
    }

    fn save(&self, changes: &[Change]) -> Result<(), StateError> {
        if self.fails.load(Ordering::Relaxed) {
            return Err(StateError::save("no space left"));
        }
        let mut saved = self.saved.lock().unwrap();
        for change in changes {
            saved.apply(change);
        }
        Ok(())
    }
}

// spec: MPRC#excluded-interfaces
// spec: MWIR#announcements
#[tokio::test(start_paused = true)]
async fn an_interface_is_left_out_again_when_that_could_not_be_announced() {
    let mesh = Mesh::on_tailnet();
    let state = Arc::new(Failing::new(admitted(&[1], &mesh.nodes)));
    let both = vec![address(1), tailnet(1)];
    let (node, _events) = Node::start_accepting(
        mesh.network.socket(address(1)),
        Config {
            identities: vec![identity(1)],
            announces: Announces {
                addresses: both.clone(),
                ..Announces::default()
            },
            state: state.clone(),
            resolver: Arc::new(SystemResolver),
            networks: vec![],
            excluded: Excluded::default(),
            routes: Arc::new(Table::default()),
            finds_hosts: false,
            relaying: RelaySettings::default(),
        },
        Accepted::default(),
    )
    .unwrap();
    node.announce(Announces {
        addresses: both.clone(),
        ..Announces::default()
    })
    .unwrap();
    let _two = mesh.node(2);
    let announced = || node.announced(id(1)).unwrap();
    assert_eq!(announced().addresses, both);

    state.fails(true);
    node.exclude(without_tailnet()).unwrap_err();
    assert_eq!(announced().addresses, both);
    // It is left out all the same.
    node.connect(Some(id(2)), &[tailnet(2)]).await.unwrap_err();
    assert_eq!(mesh.sent_to(tailnet(2)), 0);

    state.fails(false);
    node.exclude(without_tailnet()).unwrap();
    assert_eq!(announced().addresses, [address(1)]);

    // Once that is announced, there is nothing more to save.
    state.fails(true);
    let number = announced().number;
    node.exclude(without_tailnet()).unwrap();
    assert_eq!(announced().number, number);
}

// spec: MSHM#listing-nodes
#[tokio::test(start_paused = true)]
async fn trying_one_address_says_nothing_of_the_others_left_out() {
    let mesh = Mesh::on_tailnet();
    let routes = Arc::new(Table::default());
    let known = [reached(2, tailnet(2), false)];
    let one = mesh.start(Setup {
        routes: routes.clone(),
        ..mesh.setup(1).knowing(known).keeping_off()
    });
    let _two = mesh.node(2);
    let other = SocketAddr::from(([100, 64, 1, 2], MESH_PORT));

    one.node
        .connect(Some(id(2)), &[tailnet(2), other])
        .await
        .unwrap_err();
    assert_eq!(one.leaves_out(2), BTreeSet::from([tailnet(2), other]));

    one.node.connect(Some(id(2)), &[other]).await.unwrap_err();
    assert_eq!(one.leaves_out(2), BTreeSet::from([tailnet(2), other]));

    // One that is tried is left out no longer.
    routes.lead(other, Ok(Some(LAN)));
    one.node.connect(Some(id(2)), &[other]).await.unwrap_err();
    assert_eq!(one.leaves_out(2), BTreeSet::from([tailnet(2)]));
}

// spec: MSHM#listing-nodes
#[tokio::test(start_paused = true)]
async fn an_address_that_a_node_is_no_longer_known_at_is_not_left_out() {
    let mesh = Mesh::on_tailnet();
    let known = [reached(2, tailnet(2), false)];
    let one = mesh.start(mesh.setup(1).knowing(known).keeping_off());
    let gone = SocketAddr::from(([100, 64, 1, 2], MESH_PORT));

    let both = [tailnet(2), gone];
    one.node.connect(Some(id(2)), &both).await.unwrap_err();
    assert_eq!(one.leaves_out(2), BTreeSet::from(both));

    one.tries_all(2).await.unwrap_err();
    assert_eq!(one.leaves_out(2), BTreeSet::from([tailnet(2)]));
}

// spec: MSHM#listing-nodes
#[tokio::test(start_paused = true)]
async fn what_was_left_out_of_a_node_goes_by_how_the_last_try_ended() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    // Somebody else is now where it was.
    let known = [reached(2, address(3), false)];
    let one = mesh.start(mesh.setup(1).knowing(known).keeping_off());
    one.hears_where(2, tailnet(2), 1);
    let _two = mesh.node(2);
    let _three = mesh.node(3);
    let gone = SocketAddr::from(([100, 64, 1, 2], MESH_PORT));

    // It went through everywhere, and found another there.
    one.node.connect(Some(id(2)), &[gone]).await.unwrap_err();
    let refused = one.tries_all(2).await.unwrap_err();
    assert!(matches!(refused, ConnectError::Refused { .. }), "{refused}");
    assert_eq!(one.leaves_out(2), BTreeSet::from([tailnet(2)]));

    one.node.connect(Some(id(2)), &[address(2)]).await.unwrap();
    assert_eq!(one.leaves_out(2), BTreeSet::new());

    // One that was cut short says nothing of what it had yet to do.
    let _stranger = mesh.stranger(9);
    let both = [address(9), tailnet(9)];
    let refused = one.node.connect(Some(id(9)), &both).await.unwrap_err();
    assert!(
        matches!(refused, ConnectError::NotTrusted { .. }),
        "{refused}"
    );
    assert_eq!(one.leaves_out(9), BTreeSet::new());
}

// spec: MSHM#listing-nodes
#[tokio::test(start_paused = true)]
async fn a_node_that_moves_all_the_time_adds_nothing_to_what_is_left_out() {
    let mesh = Mesh::on_tailnet();
    let known = [reached(2, address(2), false)];
    let one = mesh.start(mesh.setup(1).knowing(known).keeping_off());
    let mut said = BTreeSet::new();
    for nth in 1..=5 {
        let tries = one.tries_all(2);
        let next = SocketAddr::from(([100, 64, nth, 2], MESH_PORT));
        // It says so while it is being tried where it was before.
        let moves = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            one.hears_where(2, next, nth.into());
        };
        let (tried, ()) = tokio::join!(tries, moves);
        tried.unwrap_err();
        assert_eq!(one.leaves_out(2), said);
        said = BTreeSet::from([next]);
    }
}

/// More of a host's own addresses than can be announced.
fn many(count: u8) -> Vec<SocketAddr> {
    (0..count)
        .map(|nth| SocketAddr::from(([10, 1, 0, nth], MESH_PORT)))
        .collect()
}

// spec: MWIR#announcements
#[tokio::test(start_paused = true)]
async fn a_host_with_many_addresses_goes_on_announcing_the_same_ones() {
    let mesh = Mesh::on_tailnet();
    let one = mesh.start(mesh.setup(1).keeping_off());
    let announces = |node: &Node, addresses: &[SocketAddr]| {
        node.announce(Announces {
            addresses: addresses.to_vec(),
            ..Announces::default()
        })
        .unwrap();
        let said = node.announced(id(1)).unwrap().addresses;
        said.into_iter().collect::<BTreeSet<_>>()
    };
    // One that is left out is none of the 16.
    let own = [vec![tailnet(1)], many(20)].concat();
    let first: BTreeSet<_> = own[1..17].iter().copied().collect();
    assert_eq!(announces(&one.node, &own), first);

    let reversed: Vec<_> = own.iter().rev().copied().collect();
    assert_eq!(announces(&one.node, &reversed), first);

    let restarted = mesh.start(Setup {
        state: Arc::new(MemoryState::new(one.state.snapshot())),
        also: reversed.clone(),
        ..mesh.setup(1).keeping_off()
    });
    let said = restarted.node.announced(id(1)).unwrap().addresses;
    assert_eq!(said.into_iter().collect::<BTreeSet<_>>(), first);

    // Only the one that is gone is replaced.
    let gone = own[3];
    let left: Vec<_> = reversed.into_iter().filter(|at| *at != gone).collect();
    let now = announces(&restarted.node, &left);
    assert_eq!(now.len(), 16);
    assert_eq!(first.difference(&now).collect::<Vec<_>>(), [&gone]);
}

// spec: MCON#finding-peers
#[tokio::test(start_paused = true)]
async fn only_so_many_of_the_addresses_of_a_name_are_tried() {
    let mesh = Mesh::on_tailnet();
    let names = Arc::new(Names::default());
    let loopback = SocketAddr::from(([127, 0, 0, 1], MESH_PORT));
    // Neither what no node could be at nor what comes twice is counted.
    let led_to = [vec![loopback, tailnet(1), address(2)], many(12), many(12)].concat();
    names.point("many.example.org", led_to);
    let one = mesh.start(Setup {
        resolver: names,
        ..mesh.setup(1).keeping_off()
    });
    let mut tried = vec![address(2)];
    tried.extend(many(7));
    for given in [false, true] {
        mesh.network.forget();
        let place = Place::Name(name("many.example.org"));
        let lead = dial::Lead { place, given };
        let connected = one.node.inner.connect(Some(id(2)), &[lead]).await;
        connected.unwrap_err();
        let sent = mesh.network.sent_by(address(1)).into_iter();
        let sent: BTreeSet<_> = sent.map(|datagram| datagram.to).collect();
        assert_eq!(sent, tried.iter().copied().collect(), "given: {given}");
    }
}
