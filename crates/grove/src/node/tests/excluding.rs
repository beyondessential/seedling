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
const TAILNET: u32 = 7;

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
        changing.book.hold_announcements(said, None).unwrap();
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

    /// Have the way of its one connection stand as told for another address.
    fn way_told_for(&self, address: SocketAddr, way: Way) {
        let number = self.only_connection();
        let changing = &mut *self.node.inner.changing.lock().unwrap();
        changing.ways.insert(number, (Some(address.into()), way));
    }

    /// Take in a report of where the other end of its one connection sees it.
    fn is_seen_at(&self, ip: IpAddr) {
        let number = self.only_connection();
        self.node
            .inner
            .see(|seen| seen.insert(number, ip) != Some(ip));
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
    assert_eq!(one.peer().excluded_at, None);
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
    assert!(one.peer().left_out);
    assert_eq!(one.peer().route, Route::None);

    one.gives(2, &[Place::Address(tailnet(2))]);
    settle().await;
    assert_eq!(one.runs_to(), [tailnet(2)]);
    // spec: MPRC#excluded-connection
    assert_eq!(one.peer().excluded_at, None);
    assert!(!one.peer().left_out);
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
    settle().await;
    // spec: MPRC#excluded-connection
    assert_eq!(one.peer().excluded_at, None);
}

// spec: MCON#finding-peers
#[tokio::test(start_paused = true)]
async fn an_address_is_tried_where_nobody_can_say_which_way_it_leads() {
    let mesh = Mesh::on_tailnet();
    let routes = Arc::new(Table::default());
    routes.lead(tailnet(2), Err("no answer".into()));
    let one = mesh.start(Setup {
        routes: routes.clone(),
        ..mesh.setup(1).keeping_off()
    });
    let _two = mesh.node(2);
    one.node.connect(Some(id(2)), &[tailnet(2)]).await.unwrap();
    settle().await;
    assert_eq!(one.peer().excluded_at, None);

    // It is asked again, and nothing else has to happen first.
    routes.lead(tailnet(2), Ok(Some(TAILNET)));
    minutes(1).await;
    assert_eq!(one.peer().excluded_at, Some(tailnet(2)));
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

// spec: MPRC#excluded-connection
// spec: MPRC#excluded-interfaces
#[tokio::test(start_paused = true)]
async fn a_connection_comes_to_be_excluded_until_its_address_is_given() {
    let (_mesh, one, _two) = connected_over_tailnet().await;
    let excluded = || one.peer().excluded_at;
    assert_eq!(excluded(), Some(tailnet(2)));
    let all = one.node.excluded_connections();
    assert_eq!(all, BTreeMap::from([(id(2), tailnet(2))]));

    // The port isn't what the operator chose.
    let given = SocketAddr::new(tailnet(2).ip(), 7000);
    one.gives(2, &[Place::Address(given)]);
    settle().await;
    assert_eq!(excluded(), None);

    one.gives(2, &[]);
    settle().await;
    assert_eq!(excluded(), Some(tailnet(2)));

    minutes(30).await;
    assert_eq!(one.runs_to(), [tailnet(2)]);
}

// spec: MPRC#excluded-connection
#[tokio::test(start_paused = true)]
async fn a_connection_is_not_excluded_once_a_name_that_leads_to_it_is_given() {
    let mesh = Mesh::on_tailnet();
    let names = Arc::new(Names::default());
    let one = mesh.start(Setup {
        resolver: names.clone(),
        ..mesh.finder(1).routed()
    });
    let two = mesh.node(2);
    two.says_nothing_of_where_it_is();
    one.node.connect(Some(id(2)), &[tailnet(2)]).await.unwrap();
    // While the name can't be looked up, it could be where this came from.
    one.gives(2, &[Place::Name(name("two.example.org"))]);
    one.node.exclude(without_tailnet()).unwrap();
    minutes(4).await;
    assert_eq!(one.peer().excluded_at, None);
    minutes(3).await;
    assert_eq!(one.peer().excluded_at, Some(tailnet(2)));

    // The search for a path to the other host is what looks it up again.
    names.point("two.example.org", [tailnet(2)]);
    minutes(5).await;
    assert_eq!(one.peer().excluded_at, None);
    // It has led there, wherever it leads later.
    names.point("two.example.org", [address(2)]);
    let elsewhere = Place::Address(address(9));
    one.gives(2, &[Place::Name(name("two.example.org")), elsewhere]);
    minutes(1).await;
    assert_eq!(one.peer().excluded_at, None);
}

// spec: MPRC#excluded-interfaces
#[tokio::test(start_paused = true)]
async fn an_excluded_connection_gives_way_to_one_by_another_interface() {
    let (_mesh, one, two) = connected_over_tailnet().await;
    let before = one.node.connections().remove(0);
    minutes(10).await;
    assert!(!before.is_closed());

    two.node
        .announce(Announces {
            addresses: vec![address(2)],
            ..Announces::default()
        })
        .unwrap();
    minutes(7).await;
    assert_eq!(one.runs_to(), [address(2)]);
    assert!(before.is_closed());
    assert_eq!(one.peer().excluded_at, None);
}

// spec: MCON#learned-addresses
// spec: MWIR#address-reports
#[tokio::test(start_paused = true)]
async fn nothing_is_learned_over_an_excluded_interface() {
    let mesh = Mesh::on_tailnet();
    let outside: SocketAddr = "203.0.113.7:40000".parse().unwrap();
    mesh.network.translate(address(1), outside, false);
    let one = mesh.start(mesh.setup(1).keeping_off());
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

    one.node.exclude(Excluded::default()).unwrap();
    settle().await;
    assert_eq!(learned(), [SocketAddr::new(outside.ip(), MESH_PORT)]);
}

// spec: MCON#blocked-port
#[tokio::test(start_paused = true)]
async fn an_excluded_connection_does_not_hide_a_blocked_port() {
    let (mesh, one, two) = connected_over_tailnet().await;
    mesh.network.rule(|datagram| match datagram.to {
        to if to == address(2) => Fate::Drop,
        _ => Fate::Deliver,
    });
    two.node
        .announce(Announces {
            addresses: vec![address(2), tailnet(2)],
            ..Announces::default()
        })
        .unwrap();
    minutes(30).await;
    assert_eq!(one.runs_to(), [tailnet(2)]);
    let unanswered = one.node.unanswered();
    // An address that isn't tried isn't silent.
    let [silent] = &unanswered[..] else {
        panic!("{unanswered:?}");
    };
    assert_eq!((silent.node, silent.address), (id(2), address(2)));
    assert!(silent.lasting < HOUR);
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

// spec: MPRC#excluded-connection
#[tokio::test(start_paused = true)]
async fn a_name_whose_answers_rotate_leads_only_so_far_back() {
    let mesh = Mesh::on_tailnet();
    let names = Arc::new(Names::default());
    let one = mesh.start(Setup {
        resolver: names.clone(),
        ..mesh.setup(1).routed()
    });
    let rotating = name("many.example.org");
    one.gives(2, &[Place::Name(rotating.clone())]);
    for nth in 0..40 {
        let at = SocketAddr::from(([10, 1, 0, nth], MESH_PORT));
        names.point("many.example.org", [at]);
        one.node.inner.look_up_given(&rotating).await;
    }
    let led = || {
        let changing = one.node.inner.changing.lock().unwrap();
        match &changing.looked_up[&rotating] {
            LookedUp::LedTo(led) => led.clone(),
            LookedUp::Failing(_) => panic!("it has led somewhere"),
        }
    };
    assert!(led().len() <= 32, "{} addresses", led().len());
    assert!(led().contains(&IpAddr::from([10, 1, 0, 39])));

    // One answer can be longer than that by itself.
    let many: Vec<_> = (0..40)
        .map(|nth| SocketAddr::from(([10, 2, 0, nth], MESH_PORT)))
        .collect();
    names.point("many.example.org", many);
    one.node.inner.look_up_given(&rotating).await;
    assert_eq!(led().len(), 32);
    let is_latest = |ip: &IpAddr| matches!(ip, IpAddr::V4(ip) if ip.octets()[1] == 2);
    assert!(led().iter().all(is_latest));
}

// spec: MPRC#excluded-connection
#[tokio::test(start_paused = true)]
async fn whatever_a_given_name_is_tried_at_counts_as_given() {
    let mesh = Mesh::on_tailnet();
    let names = Arc::new(Names::default());
    let one = mesh.start(Setup {
        resolver: names.clone(),
        ..mesh.setup(1).routed()
    });
    let many: Vec<_> = (0..40)
        .map(|nth| SocketAddr::from(([10, 2, 0, nth], MESH_PORT)))
        .collect();
    names.point("many.example.org", many);
    let name = name("many.example.org");
    one.gives(2, &[Place::Name(name.clone())]);

    let found = one.node.inner.look_up_given(&name).await;
    assert_eq!(found.len(), 32);
    let changing = one.node.inner.changing.lock().unwrap();
    assert!(found.iter().all(|at| changing.is_given(id(2), *at)));
}

/// Finds the same for every name, but only after a while.
struct Slow(Vec<SocketAddr>);

impl Resolver for Slow {
    fn look_up(&self, _name: &NamedPort) -> Looking {
        let found = self.0.clone();
        Box::pin(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            found
        })
    }
}

// spec: MPRC#excluded-connection
#[tokio::test(start_paused = true)]
async fn an_answer_that_comes_after_its_name_is_withdrawn_is_not_remembered() {
    for answer in [vec![tailnet(2)], vec![]] {
        let mesh = Mesh::on_tailnet();
        let one = mesh.start(Setup {
            resolver: Arc::new(Slow(answer.clone())),
            ..mesh.setup(1).routed()
        });
        let name = name("two.example.org");
        let given = [Place::Name(name.clone())];
        one.gives(2, &given);
        let withdraw = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            one.gives(2, &[]);
        };
        let (found, ()) = tokio::join!(one.node.inner.look_up_given(&name), withdraw);
        assert_eq!(found, answer);

        one.gives(2, &given);
        let changing = one.node.inner.changing.lock().unwrap();
        assert!(!changing.looked_up.contains_key(&name));
        assert!(!changing.is_given(id(2), tailnet(2)));
    }
}

// spec: MPRC#excluded-interfaces
// spec: MWIR#address-reports
#[tokio::test(start_paused = true)]
async fn a_way_told_for_another_address_does_not_stand() {
    let (_mesh, one, _two) = connected_over_tailnet().await;
    assert_eq!(one.peer().excluded_at, Some(tailnet(2)));

    // The connection runs to another address than the one it was told for.
    one.way_told_for(address(2), Way::Excluded { unasked: true });
    assert_eq!(one.peer().excluded_at, None);

    one.way_told_for(address(2), Way::Clear);
    let outside: SocketAddr = "203.0.113.7:40000".parse().unwrap();
    one.is_seen_at(outside.ip());
    assert_eq!(one.node.announced(id(1)).unwrap().learned, []);

    // Nothing else has to happen for it to be told again.
    tokio::time::sleep(Duration::from_secs(31)).await;
    assert_eq!(one.peer().excluded_at, Some(tailnet(2)));

    // Another port of the same address leads the same way.
    let other_port = SocketAddr::new(tailnet(2).ip(), 7000);
    one.way_told_for(other_port, Way::Excluded { unasked: true });
    assert_eq!(one.peer().excluded_at, Some(tailnet(2)));
}

// spec: MPRC#excluded-interfaces
#[tokio::test(start_paused = true)]
async fn a_connection_that_moves_is_told_of_again() {
    let mesh = Mesh::on_tailnet();
    let (inside, outside) = (address(2), SocketAddr::new(tailnet(2).ip(), 40000));
    mesh.network.translate(inside, outside, false);
    let one = mesh.start(mesh.setup(1).keeping_off());
    let two = mesh.node(2);
    let opened = two.reach(&one).await.unwrap();
    settle().await;
    assert_eq!(one.peer().excluded_at, Some(outside));

    let rebound = SocketAddr::new(outside.ip(), 40001);
    mesh.network.translate(inside, rebound, false);
    for _ in 0..60 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(one.peer().excluded_at, one.runs_to().pop());
    }
    assert_eq!(one.runs_to(), [rebound]);

    let elsewhere: SocketAddr = "203.0.113.7:40000".parse().unwrap();
    for (moved, excluded_at) in [(elsewhere, None), (outside, Some(outside))] {
        mesh.network.translate(inside, moved, false);
        minutes(1).await;
        assert_eq!(one.runs_to(), [moved]);
        assert_eq!(one.peer().excluded_at, excluded_at);
    }
    assert!(!opened.is_closed());
}

/// Two hosts connected over the tailnet, which the first leaves out, with a
/// name given for the second that cannot be looked up.
async fn connected_under_a_name_that_fails(names: &Arc<Names>) -> (Mesh, Running, Running) {
    let mesh = Mesh::on_tailnet();
    let one = mesh.start(Setup {
        resolver: names.clone(),
        ..mesh.setup(1).routed()
    });
    let two = mesh.node(2);
    one.node.connect(Some(id(2)), &[tailnet(2)]).await.unwrap();
    one.gives(2, &[Place::Name(name("two.example.org"))]);
    one.node.exclude(without_tailnet()).unwrap();
    minutes(6).await;
    assert_eq!(one.peer().excluded_at, Some(tailnet(2)));
    (mesh, one, two)
}

// spec: MPRC#excluded-connection
#[tokio::test(start_paused = true)]
async fn a_name_that_has_been_failing_gives_a_new_connection_no_grace() {
    let names = Arc::new(Names::default());
    let (_mesh, one, _two) = connected_under_a_name_that_fails(&names).await;
    one.node.connections().remove(0).close();
    settle().await;

    let given = dial::Lead {
        place: Place::Address(tailnet(2)),
        given: true,
    };
    one.node.inner.connect(Some(id(2)), &[given]).await.unwrap();
    settle().await;
    assert_eq!(one.peer().excluded_at, Some(tailnet(2)));
}

// spec: MPRC#excluded-connection
#[tokio::test(start_paused = true)]
async fn a_name_that_cannot_be_looked_up_is_not_asked_after_for_ever() {
    let names = Arc::new(Names::default());
    let (_mesh, one, _two) = connected_under_a_name_that_fails(&names).await;
    let asked = names.asked();

    minutes(30).await;
    assert_eq!(names.asked(), asked);
    assert_eq!(one.peer().excluded_at, Some(tailnet(2)));
}

// spec: MPRC#excluded-connection
#[tokio::test(start_paused = true)]
async fn a_name_that_at_last_leads_to_where_a_connection_runs_makes_it_asked_for() {
    let names = Arc::new(Names::default());
    let (_mesh, one, _two) = connected_under_a_name_that_fails(&names).await;

    names.point("two.example.org", [tailnet(2)]);
    let name = name("two.example.org");
    one.node.inner.look_up_given(&name).await;
    settle().await;
    assert_eq!(one.peer().excluded_at, None);
}
