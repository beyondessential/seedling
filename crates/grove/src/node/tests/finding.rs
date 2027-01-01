//! How the hosts of a mesh find each other and stay within reach.

use std::time::SystemTime;

use super::*;
use crate::{
    address::MESH_PORT,
    beacon::{self, Beacon, QUIC_BIT},
    node::connection::End,
    state::{Contact, ReachedAddress},
    testing::Datagram,
    transport::Closing,
};

pub(super) const HOUR: Duration = Duration::from_secs(60 * 60);
const LAN: u32 = 2;

/// Where a node was once reached.
pub(super) fn reached(seed: u8, address: SocketAddr, local: bool) -> Change {
    Change::Contact {
        node: id(seed),
        contact: Contact {
            addresses: vec![ReachedAddress { address, local }],
            last_connected: None,
            idle: false,
        },
    }
}

/// When a node was last heard from, by how long the one holding it had run.
pub(super) fn heard(seed: u8, at: Duration) -> Change {
    let clock = Some(SystemTime::now());
    Change::Heard {
        node: id(seed),
        heard: Heard { at, clock },
    }
}

impl Mesh {
    /// A host that goes looking for the others.
    pub(super) fn finder(&self, seed: u8) -> Setup {
        Setup {
            finds_hosts: true,
            ..self.setup(seed)
        }
    }

    /// A finder on the one local network there is here.
    fn on_lan(&self, seed: u8) -> Setup {
        self.on_lan_at(seed, seed)
    }

    fn on_lan_at(&self, host: u8, seed: u8) -> Setup {
        self.network.put_on(address(host), LAN);
        let networks = vec![LocalAddress {
            interface: LAN,
            ip: address(host).ip(),
            prefix: 24,
        }];
        Setup {
            networks,
            host,
            ..self.finder(seed)
        }
    }

    /// A node on the local network that answers beacons and looks for nobody.
    fn answers_at(&self, host: u8, seed: u8) -> Running {
        self.start(Setup {
            finds_hosts: false,
            ..self.on_lan_at(host, seed)
        })
    }

    fn beacons(&self) -> Vec<Datagram> {
        let mut sent = self.network.recorded();
        sent.retain(|datagram| datagram.bytes[0] & QUIC_BIT == 0);
        sent
    }
}

impl Running {
    /// Have the first node find its local network to be another than it was.
    fn is_on_a_wider_network(&self, mesh: &Mesh) {
        let mut networks = mesh.on_lan(1).networks;
        networks[0].prefix = 16;
        self.node.network_changed(networks);
    }

    fn reaches(&self, other: u8) -> usize {
        let connections = self.node.connections().into_iter();
        connections
            .filter(|connection| connection.peer() == id(other))
            .count()
    }

    /// Wait for a connection with another node, and say how long that took.
    async fn until_reached(&self, other: u8) -> Duration {
        let begun = Instant::now();
        while self.reaches(other) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        begun.elapsed()
    }
}

pub(super) async fn minutes(minutes: u64) {
    tokio::time::sleep(Duration::from_secs(60 * minutes)).await;
}

// spec: MCON#open-connections
#[tokio::test(start_paused = true)]
async fn hosts_come_to_have_one_connection_each_and_devices_are_left_alone() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_MEMBER, DEVICE_SIGNER]);
    let known: Vec<_> = (1..=4)
        .map(|seed| reached(seed, address(seed), false))
        .collect();
    let start = |seed| mesh.start(mesh.finder(seed).knowing(known.clone()));
    let (one, two, three) = (start(1), start(2), start(3));
    let device = mesh.start(mesh.setup(4));
    minutes(2).await;
    for (node, others) in [(&one, [2, 3]), (&two, [1, 3]), (&three, [1, 2])] {
        for other in others {
            assert_eq!(node.reaches(other), 1);
        }
        assert_eq!(node.reaches(4), 0);
    }
    drop(device);

    // One that stops is connected to again once it's back, by either end.
    let state = two.state.clone();
    drop(two);
    settle().await;
    assert_eq!(one.reaches(2), 0);
    let two = mesh.start(Setup {
        state,
        ..mesh.finder(2)
    });
    settle().await;
    assert!(one.reaches(2) > 0 && two.reaches(3) > 0);
}

// spec: MCON#open-connections
#[tokio::test(start_paused = true)]
async fn a_host_that_is_away_for_hours_is_found_when_it_comes_back() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let known = || [1, 2].map(|seed| reached(seed, address(seed), false));
    let one = mesh.start(mesh.finder(1).knowing(known()));
    tokio::time::sleep(HOUR * 5).await;
    // The other end only answers.
    let _two = mesh.start(mesh.setup(2));
    minutes(6).await;
    assert_eq!(one.reaches(2), 1);
}

/// How many seconds one node takes to connect to another again, each of the
/// times that the other closes the connection for the version that the one runs.
pub(super) async fn waits_to_be_told_of_versions(
    one: &Running,
    other: &Running,
    times: usize,
) -> Vec<u64> {
    let seed = other.host;
    let connects = async || {
        let begun = Instant::now();
        while one.reaches(seed) == 0 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        begun.elapsed().as_secs()
    };
    connects().await;
    let mut waits = Vec::new();
    for _ in 0..times {
        tokio::time::sleep(Duration::from_secs(30)).await;
        for connection in other.node.connections() {
            if connection.peer() == one.id() {
                connection.close_as(Closing::Incompatible);
            }
        }
        while one.reaches(seed) > 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        waits.push(connects().await);
    }
    waits
}

/// Each wait is twice the one before and up to half shorter, until it is 5
/// minutes.
pub(super) fn assert_grows(waits: &[u64]) {
    for (nth, wait) in waits.iter().enumerate() {
        let longest = 300.min(1 << nth);
        // Opening the connection takes a moment too.
        assert!((longest / 2..=longest + 1).contains(wait), "{waits:?}");
    }
}

// spec: MWIR#closing-connections
#[tokio::test(start_paused = true)]
async fn a_host_told_that_its_version_does_not_work_waits_longer_each_time() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let one = mesh.start(mesh.finder(1).knowing([reached(2, address(2), false)]));
    let two = mesh.node(2);
    assert_grows(&waits_to_be_told_of_versions(&one, &two, 11).await);

    // A connection that lasts has it begin again.
    minutes(6).await;
    assert_grows(&waits_to_be_told_of_versions(&one, &two, 3).await);
    // So does one that ends in any other way.
    settle().await;
    two.node.connections()[0].close_as(Closing::Again);
    minutes(1).await;
    assert_grows(&waits_to_be_told_of_versions(&one, &two, 3).await);
}

// spec: MWIR#closing-connections
// spec: MWIR#beacon-sending
#[tokio::test(start_paused = true)]
async fn beacons_lead_no_sooner_to_a_host_of_another_version() {
    // Another that is never there is no reason to begin again either.
    for hosts in [2, 3] {
        let mesh = Mesh::new(&[HOST_SIGNER; 3][..hosts]);
        let (one, two) = (mesh.start(mesh.on_lan(1)), mesh.answers_at(2, 2));
        // A beacon goes out at no set time after a connection closes, but longer
        // and longer after the last one.
        let waits = waits_to_be_told_of_versions(&one, &two, 12).await;
        assert!(waits.iter().sum::<u64>() > 120, "{hosts}: {waits:?}");
    }
}

// spec: MWIR#beacon-sending
#[tokio::test(start_paused = true)]
async fn beacons_lead_as_soon_as_ever_to_a_host_lost_beside_one_of_another_version() {
    let mesh = Mesh::new(&[HOST_SIGNER; 3]);
    let (one, two) = (mesh.start(mesh.on_lan(1)), mesh.answers_at(2, 2));
    let mut three = mesh.answers_at(3, 3);
    let mut host = 77;
    // Only a beacon leads to where it is now.
    let mut moves = async || {
        assert_eq!(one.reaches(3), 1);
        three = mesh.answers_at(host, 3);
        host += 1;
        while one.reaches(3) > 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let took = one.until_reached(3).await;
        assert!(took < Duration::from_secs(6), "{took:?}");
    };
    waits_to_be_told_of_versions(&one, &two, 12).await;
    moves().await;

    // The second is then gone for hours.
    waits_to_be_told_of_versions(&one, &two, 2).await;
    two.node.connections()[0].close_as(Closing::Incompatible);
    settle().await;
    drop(two);
    tokio::time::sleep(HOUR * 5).await;
    moves().await;
    let put_off = &one.node.inner.changing.lock().unwrap().put_off;
    assert!(put_off.is_empty(), "nothing is kept of it");
}

// spec: MWIR#beacon-sending
#[tokio::test(start_paused = true)]
async fn a_neighbour_that_was_not_to_be_reached_for_a_while_is_missed_anew() {
    let mesh = Mesh::new(&[HOST_SIGNER; 3]);
    let ran = HOUR * 24 * 40;
    let known = [
        Change::Ran(ran),
        reached(3, address(3), true),
        heard(2, ran),
        heard(3, ran),
    ];
    let one = mesh.start(mesh.setup(1).knowing(known));
    let two = mesh.node(2);
    let of_two = two.reach(&one).await.unwrap();
    settle().await;
    let of_two_here = one.node.connections().remove(0);

    let mut sought = BTreeSet::new();
    let mut seeks = || {
        let changing = one.node.inner.changing.lock().unwrap();
        changing.seeks_neighbours(&mut sought)
    };
    let now_idle = |is_idle| {
        let mut changing = one.node.inner.changing.lock().unwrap();
        let proposal = changing.book.note_apart(id(3), is_idle);
        changing.book.take_up(proposal);
    };
    let now_dormant = |is_dormant| {
        let mut changing = one.node.inner.changing.lock().unwrap();
        let at = if is_dormant { Duration::ZERO } else { ran };
        changing.book.catch_up(&[heard(3, at)]);
        changing.book.look_for_dormant();
        assert_eq!(changing.book.is_dormant(id(3)), is_dormant);
    };
    assert_eq!(seeks(), (true, true));
    assert_eq!(seeks(), (true, false));
    for rests in [&now_idle as &dyn Fn(bool), &now_dormant] {
        rests(true);
        assert_eq!(seeks(), (false, false));
        rests(false);
        assert_eq!(seeks(), (true, true));
    }

    // One of another version that comes and goes is no reason to miss it anew.
    now_idle(true);
    assert_eq!(seeks(), (false, false));
    {
        let mut changing = one.node.inner.changing.lock().unwrap();
        changing.put_off_after(&of_two_here, End::Incompatible, true);
    }
    of_two.close_as(Closing::Incompatible);
    settle().await;
    assert_eq!(seeks(), (true, true), "nobody is reached any more");
    for _ in 0..2 {
        let of_two = two.reach(&one).await.unwrap();
        settle().await;
        assert_eq!(seeks(), (false, false));
        of_two.close_as(Closing::Incompatible);
        settle().await;
        assert_eq!(seeks(), (true, false));
    }
}

// spec: MCON#finding-peers
// spec: MWIR#closing-connections
#[tokio::test(start_paused = true)]
async fn whoever_is_where_another_was_is_found_no_later_for_a_host_of_another_version() {
    // 3 was replaced by 4, where it was or where 2 has been since.
    for host in [3, 2] {
        let mesh = Mesh::new(&[HOST_SIGNER; 3]);
        let known = [
            reached(2, address(2), false),
            reached(3, address(host), false),
        ];
        let one = mesh.start(mesh.finder(1).knowing(known));
        let two = mesh.node(2);
        if host == 3 {
            assert_grows(&waits_to_be_told_of_versions(&one, &two, 10).await);
        }
        one.until_reached(2).await;
        // Whatever was being tried is done with.
        minutes(1).await;
        let of_two = one.node.connections().remove(0);
        for _ in 0..10 {
            let mut changing = one.node.inner.changing.lock().unwrap();
            changing.put_off_after(&of_two, End::Incompatible, true);
        }
        two.node.connections()[0].close_as(Closing::Incompatible);
        settle().await;
        assert_eq!(one.reaches(2), 0);
        if host == 2 {
            drop(two);
        }
        let mut with_new = mesh.nodes.clone();
        with_new.push((4, HOST_SIGNER));
        let _four = mesh.start(Setup {
            host,
            ..mesh.setup_with(4, &with_new)
        });
        let took = one.until_reached(4).await;
        assert!(took < Duration::from_secs(40), "{host}: {took:?}");
    }
}

// spec: MCON#finding-peers
#[tokio::test(start_paused = true)]
async fn a_server_whose_address_changes_is_found_by_its_name() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let names = Arc::new(Names::default());
    let one = mesh.start(Setup {
        resolver: names.clone(),
        ..mesh.finder(1).knowing([reached(2, address(2), false)])
    });
    // The others look for it, and it for nobody.
    let central = |host, state| Setup {
        host,
        state,
        names: vec![name("central.example.org")],
        ..mesh.setup(2)
    };
    let two = mesh.start(central(2, mesh.setup(2).state));
    minutes(1).await;
    assert_eq!(one.reaches(2), 1);

    // A name that finds nothing keeps nobody from the address.
    let state = two.state.clone();
    drop(two);
    minutes(10).await;
    let two = mesh.start(central(2, state));
    minutes(6).await;
    assert_eq!(one.reaches(2), 1);

    let state = two.state.clone();
    drop(two);
    let _two = mesh.start(central(77, state));
    minutes(10).await;
    assert_eq!(one.reaches(2), 0);
    names.point("central.example.org", [address(77)]);
    minutes(6).await;
    assert_eq!(one.reaches(2), 1);
}

// spec: MTRU#dormant-node
#[tokio::test(start_paused = true)]
async fn a_dormant_host_is_still_tried_every_hour() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let changes = [
        reached(2, address(2), false),
        heard(2, Duration::ZERO),
        Change::Ran(DAY * 40),
    ];
    let one = mesh.start(mesh.finder(1).knowing(changes));
    minutes(2).await;
    mesh.network.forget();
    tokio::time::sleep(HOUR * 3).await;
    let sent = mesh.network.sent_by(address(1)).len();
    // Trying it as often as any other would send more than 400.
    assert!((3..250).contains(&sent), "{sent} datagrams");
    let _two = mesh.start(mesh.setup(2));
    tokio::time::sleep(HOUR + DAY / 48).await;
    assert_eq!(one.reaches(2), 1);
}

// spec: MCON#finding-peers
#[tokio::test(start_paused = true)]
async fn a_server_that_replaced_another_is_found_where_that_one_was() {
    // 3 was replaced by 4 while 2 was away, and 1, which admitted 4, is off.
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let mut with_new = mesh.nodes.clone();
    with_new.push((4, HOST_SIGNER));
    let new = Setup {
        host: 3,
        ..mesh.setup_with(4, &with_new)
    };
    let _new = mesh.start(new);
    let two = mesh.start(mesh.finder(2).knowing([reached(3, address(3), false)]));
    minutes(3).await;
    assert_eq!(two.reaches(4), 1);
}

// spec: MCON#finding-peers
// spec: MWIR#untrusted-nodes
#[tokio::test(start_paused = true)]
async fn a_removed_server_found_where_it_always_was_is_still_removed() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let old = mesh.node(3);
    let two = mesh.start(mesh.finder(2).knowing([reached(3, address(3), false)]));
    two.remove(3);
    minutes(3).await;
    assert_eq!(two.reaches(3), 0);
    assert_eq!(two.node.standing(id(3)), Standing::Removed);
    // It was tried, and heard that it has been removed.
    let [removal] = &old.node.removals()[..] else {
        panic!("expected one removal");
    };
    assert_eq!((removal.node, removal.state), (id(3), RemovalState::Own));
}

// spec: MCON#beacons
// spec: MWIR#beacon-answers
#[tokio::test(start_paused = true)]
async fn hosts_with_no_address_for_each_other_meet_on_a_local_network() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.start(mesh.on_lan(1)), mesh.start(mesh.on_lan(2)));
    minutes(1).await;
    assert_eq!((one.reaches(2), two.reaches(1)), (1, 1));
    let contact = one.state.snapshot().contacts[&id(2)].clone();
    assert_eq!(
        contact.addresses,
        [ReachedAddress {
            address: address(2),
            local: true,
        }]
    );

    // Nothing more is sent once they have.
    minutes(1).await;
    mesh.network.forget();
    tokio::time::sleep(HOUR).await;
    assert_eq!(mesh.beacons(), []);

    // They are again as soon as one is out of reach, less and less often.
    drop(two);
    tokio::time::sleep(HOUR).await;
    let sent = mesh.beacons().len();
    assert!((8..=14).contains(&sent), "{sent} beacons in an hour");
}

// spec: MCON#beacons
#[tokio::test(start_paused = true)]
async fn a_beacon_is_no_sign_of_anything_to_whoever_has_no_secret() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let _one = mesh.start(mesh.on_lan(1));
    settle().await;
    let beacons = mesh.beacons();
    assert!(!beacons.is_empty());
    for beacon in beacons {
        assert_eq!(beacon.bytes.len(), Beacon::LEN);
        let sealed = &beacon.bytes;
        assert!(Beacon::open(&first_secret(), sealed).is_some());
        assert!(Beacon::open(&StealthSecret::generate(), sealed).is_none());
    }
}

// spec: MCON#beacons
#[tokio::test(start_paused = true)]
async fn a_node_on_its_own_neither_sends_beacons_nor_answers_them() {
    let mesh = Mesh::new(&[HOST_SIGNER]);
    let one = mesh.start(mesh.on_lan(1));
    minutes(10).await;
    assert_eq!(mesh.beacons(), []);
    mesh.network.put_on(address(9), LAN);
    let sealed = Beacon::call().0.seal(&first_secret()).to_vec();
    mesh.network.send(Datagram {
        from: address(9),
        to: address(1),
        bytes: sealed,
    });
    settle().await;
    assert_eq!(mesh.network.sent_by(address(1)), []);
    drop(one);
}

// spec: MWIR#beacon-answers
#[tokio::test(start_paused = true)]
async fn a_beacon_from_elsewhere_or_a_stray_answer_gets_nothing() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let one = mesh.start(mesh.on_lan(1));
    settle().await;
    let send = |from, beacon: Beacon| {
        mesh.network.forget();
        mesh.network.send(Datagram {
            from,
            to: address(1),
            bytes: beacon.seal(&first_secret()).to_vec(),
        });
    };
    let call = Beacon::call().0;
    let answered = || {
        let sent = mesh.network.sent_by(address(1));
        sent.iter()
            .any(|sent| sent.to.ip().to_string() != "255.255.255.255")
    };

    mesh.network.put_on(address(9), LAN);
    send(address(9), call);
    settle().await;
    assert!(answered());

    // One that a later version has added to gets no longer an answer.
    mesh.network.forget();
    mesh.network.send(Datagram {
        from: address(9),
        to: address(1),
        bytes: beacon::testing::longer(&first_secret(), 500),
    });
    settle().await;
    let answers = mesh.network.sent_by(address(1));
    let answers = answers.iter().filter(|sent| sent.to == address(9));
    let lengths: Vec<_> = answers.map(|sent| sent.bytes.len()).collect();
    assert_eq!(lengths, [Beacon::LEN]);

    let far = "10.9.9.9:6374".parse().unwrap();
    send(far, call);
    settle().await;
    assert!(!answered(), "it came from outside the local network");

    let Beacon::Call(value) = call else {
        unreachable!()
    };
    send(address(9), Beacon::Answer(value));
    settle().await;
    assert!(!answered(), "it answers a beacon that was never sent");

    // An answer to a beacon of this node's own, but too late.
    mesh.network.forget();
    one.is_on_a_wider_network(&mesh);
    settle().await;
    let own = mesh.beacons().remove(0).bytes;
    let Some(Beacon::Call(value)) = Beacon::open(&first_secret(), &own) else {
        panic!("not a beacon");
    };
    settle().await;
    settle().await;
    settle().await;
    send(address(9), Beacon::Answer(value));
    settle().await;
    assert!(!answered(), "it came more than 10 seconds later");
}

fn outside() -> SocketAddr {
    "203.0.113.7:40000".parse().unwrap()
}

// spec: MCON#learned-addresses
// spec: MWIR#address-reports
#[tokio::test(start_paused = true)]
async fn a_host_behind_address_translation_learns_and_announces_its_address() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, DEVICE_MEMBER]);
    mesh.network.put_on(address(2), LAN);
    mesh.network.translate(address(2), outside(), false);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let connection = two.reach(&one).await.unwrap();
    settle().await;
    let learned = |node: &Running| node.node.announced(id(2)).unwrap().learned;
    let expected = [SocketAddr::new(outside().ip(), MESH_PORT)];
    assert_eq!(learned(&two), expected);
    assert_eq!(learned(&one), expected);
    // The address it calls from is no way back to it.
    let contacts = one.state.snapshot().contacts;
    assert_eq!(contacts[&id(2)].addresses, []);
    // The other end is seen where it says it is, so it learns nothing.
    assert_eq!(one.node.announced(id(1)).unwrap().learned, []);

    // It goes on being announced for a day after it was last seen.
    connection.close();
    tokio::time::sleep(HOUR * 22).await;
    assert_eq!(learned(&two), expected);
    tokio::time::sleep(HOUR * 3).await;
    assert_eq!(learned(&two), []);
}

// spec: MWIR#address-reports
#[tokio::test(start_paused = true)]
async fn nothing_is_learned_from_a_device_nor_by_one() {
    let mesh = Mesh::new(&[HOST_SIGNER, DEVICE_SIGNER]);
    for behind in [1, 2] {
        mesh.network.put_on(address(behind), u32::from(behind));
        let outside = SocketAddr::new([203, 0, 113, behind].into(), 40000);
        mesh.network.translate(address(behind), outside, true);
    }
    let (host, device) = (mesh.node(1), mesh.node(2));
    let to = SocketAddr::new([203, 0, 113, 1].into(), 40000);
    device.node.connect(Some(id(1)), &[to]).await.unwrap();
    settle().await;
    assert_eq!(host.node.announced(id(1)).unwrap().learned, []);
    assert_eq!(device.node.announced(id(2)).unwrap().learned, []);
}

// spec: MCON#blocked-port
#[tokio::test(start_paused = true)]
async fn a_host_says_which_announced_addresses_have_not_answered() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let one = mesh.start(mesh.finder(1).knowing([reached(2, address(2), false)]));
    let _two = mesh.start(mesh.setup(2));
    minutes(1).await;
    assert_eq!(one.reaches(2), 1);
    assert_eq!(one.node.unanswered(), []);

    // A firewall comes between them.
    mesh.network.rule(|_| Fate::Drop);
    minutes(25).await;
    let unanswered = one.node.unanswered();
    let [silent] = &unanswered[..] else {
        panic!("{unanswered:?}");
    };
    assert_eq!((silent.node, silent.address), (id(2), address(2)));
    assert!(silent.lasting > Duration::from_secs(15 * 60));

    mesh.network.rule(|_| Fate::Deliver);
    minutes(6).await;
    assert_eq!(one.reaches(2), 1);
    assert_eq!(one.node.unanswered(), []);
    // What happened before doesn't count towards the next time.
    mesh.network.rule(|_| Fate::Drop);
    minutes(10).await;
    let lasting = one.node.unanswered()[0].lasting;
    assert!(lasting < Duration::from_secs(10 * 60));
}

// spec: MPRC#network-changes
#[tokio::test(start_paused = true)]
async fn a_change_of_network_keeps_what_still_works() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let one = mesh.start(mesh.on_lan(1));
    let _two = mesh.start(mesh.on_lan(2));
    minutes(1).await;
    let [kept] = &one.node.connections()[..] else {
        panic!("expected one connection");
    };
    mesh.network.forget();
    one.is_on_a_wider_network(&mesh);
    minutes(2).await;
    assert!(!kept.is_closed());
    assert_eq!(one.reaches(2), 1);
    // spec: MCON#beacons
    let from_one = mesh.beacons();
    let from_one = from_one.iter().filter(|sent| sent.from == address(1));
    assert_eq!(from_one.count(), 1);
}

// spec: MCON#open-connections
// spec: MWIR#closing-connections
#[tokio::test(start_paused = true)]
async fn a_node_that_has_no_use_for_a_connection_is_left_alone() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let one = mesh.start(mesh.finder(1).knowing([reached(2, address(2), false)]));
    let mut two = mesh.start(mesh.setup(2));
    two.connected().await.close();
    minutes(30).await;
    assert_eq!(one.reaches(2), 0);
    assert!(one.state.snapshot().contacts[&id(2)].idle);
    two.reach(&one).await.unwrap();
    settle().await;
    assert!(!one.state.snapshot().contacts[&id(2)].idle);
}

// spec: MCON#finding-peers
#[tokio::test(start_paused = true)]
async fn an_address_given_for_a_host_not_sought_yet_is_tried_at_once() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let one = mesh.start(mesh.finder(1));
    let _two = mesh.node(2);
    {
        // It last refused this node, so it is otherwise left alone a while.
        let mut changing = one.node.inner.changing.lock().unwrap();
        changing.ended.insert(id(2), End::Refused);
    }
    one.gives(2, &[Place::Address(address(2))]);

    settle().await;
    assert_eq!(one.reaches(2), 1);
}

// spec: MWIR#announcements
#[tokio::test(start_paused = true)]
async fn an_address_of_a_path_that_was_found_is_nowhere_to_try() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let announced = SocketAddr::from(([240, 0, 0, 2], MESH_PORT));
    let reached_at = SocketAddr::from(([240, 0, 0, 0], 3));
    let known = [reached(2, reached_at, false)];
    let one = mesh.start(mesh.setup(1).knowing(known));
    one.hears_where(2, announced, 1);

    let changing = one.node.inner.changing.lock().unwrap();
    assert_eq!(changing.places_of(id(2)), []);
}

// spec: MWIR#announcements
#[tokio::test(start_paused = true)]
async fn an_address_a_peer_could_not_announce_is_nowhere_to_try() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let at = |ip: [u8; 4]| SocketAddr::from((ip, MESH_PORT));
    let unannounceable = [
        at([255, 255, 255, 255]),
        at([127, 0, 0, 1]),
        at([169, 254, 0, 2]),
        at([0, 0, 0, 0]),
    ];
    let said = at([203, 0, 113, 2]);
    // It was last reached at a link-local address, which a beacon found.
    let link_local = at([169, 254, 0, 3]);
    let known = [reached(2, link_local, true)];
    let one = mesh.start(mesh.setup(1).knowing(known));
    let announced = [&unannounceable[..], &[said]].concat();
    one.hears_of(2, &announced, &unannounceable, 1);

    let changing = one.node.inner.changing.lock().unwrap();
    let tried: Vec<_> = changing.places_of(id(2));
    let places: Vec<_> = tried.iter().map(|lead| lead.place.clone()).collect();
    assert_eq!(
        places,
        [Place::Address(link_local), Place::Address(said)],
        "only what the peer could have announced, and where it was reached"
    );
}
