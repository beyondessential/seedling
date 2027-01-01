//! Reaching nodes through others, and carrying traffic for them.

use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicU64, Ordering},
};

use bytes::Bytes;
use noq::{SendStream, VarInt};
use rand::{RngExt, SeedableRng, rngs::StdRng};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader},
    task::JoinSet,
    time::Instant,
};

use super::{
    finding::HOUR,
    services::{App, joined, joined_for_udp, sync, time},
    streams::Far,
    *,
};
use crate::{
    node::streams::{self, Reader},
    relaying::{
        PathUse,
        wire::{MAX_REQUEST, MAX_ROUTES, Outcome, PathAnswer, PathRequest, Refusal},
    },
    service::Datagram,
    testing::Link,
    transport::is_relayed,
};

/// Hosts from seed 1 on, with no way between those that `apart` names.
fn hosts(count: u8, apart: &[(u8, u8)]) -> Mesh {
    let mesh = Mesh::new(&vec![HOST_SIGNER; count.into()]);
    for (one, other) in apart {
        mesh.network.cut(address(*one), address(*other));
    }
    mesh
}

/// Where each host was reached before, for them all to look for each other.
fn everywhere(mesh: &Mesh) -> Vec<Change> {
    let seeds = mesh.nodes.iter().map(|(seed, _)| *seed);
    seeds
        .map(|seed| finding::reached(seed, address(seed), false))
        .collect()
}

/// Hosts from seed 1 on, each with a way to only the ones before and after it.
fn chain(count: u8) -> Mesh {
    let apart = |one| (one + 2..=count).map(move |other| (one, other));
    hosts(count, &(1..=count).flat_map(apart).collect::<Vec<_>>())
}

const SLOW: Link = Link {
    is_up: true,
    rate: None,
    delay: Duration::from_millis(50),
    loss: 0.0,
    largest: 1_472,
};

impl Mesh {
    fn link(&self, one: u8, other: u8, link: Link) {
        self.network.link(address(one), address(other), link);
    }

    /// A host that looks for every other.
    fn host(&self, seed: u8) -> Running {
        self.start(self.finder(seed).knowing(everywhere(self)))
    }

    fn all_hosts(&self) -> Vec<Running> {
        self.nodes
            .iter()
            .map(|(seed, _)| self.host(*seed))
            .collect()
    }
}

impl Running {
    fn route_to(&self, seed: u8) -> Route {
        let peers = self.node.peers();
        let peer = peers.into_iter().find(|peer| peer.node == id(seed));
        peer.expect("it is trusted").route
    }

    /// Remove another host that is no longer needed, and nobody with it.
    fn retires(&self, seed: u8) {
        let choices = Choices {
            reason: Some(Reason::Retired),
            ..Choices::default()
        };
        self.node
            .remove(id(seed), &choices, &Asker::NOBODY, |_| true)
            .unwrap();
    }

    async fn until(&self, what: &str, is_so: impl Fn(&Self) -> bool) {
        self.until_for(Duration::from_secs(120), what, is_so).await;
    }

    async fn until_for(&self, limit: Duration, what: &str, is_so: impl Fn(&Self) -> bool) {
        let begun = Instant::now();
        while !is_so(self) {
            assert!(begun.elapsed() < limit, "{what}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

fn through(relays: &[u8]) -> Route {
    Route::Relayed(relays.iter().copied().map(id).collect())
}

// spec: MRLY#relaying
// spec: MSHM#listing-nodes
#[tokio::test(start_paused = true)]
async fn two_hosts_that_cannot_reach_each_other_connect_through_a_third() {
    let mesh = hosts(3, &[(1, 3)]);
    let begun = Instant::now();
    let nodes = mesh.all_hosts();
    nodes[0]
        .until("they connect", |one| one.route_to(3) == through(&[2]))
        .await;
    assert!(begun.elapsed() < Duration::from_secs(10));
    settle().await;
    assert_eq!(nodes[2].route_to(1), through(&[2]));
    assert_eq!(nodes[0].route_to(2), Route::Direct);
}

// spec: MRLY#relaying
// spec: MSHM#listing-nodes
#[tokio::test(start_paused = true)]
async fn a_transfer_goes_through_three_relays_in_both_directions_at_once() {
    let mesh = chain(5);
    let mut nodes = mesh.all_hosts();
    nodes[0]
        .until("they connect", |one| one.route_to(5) == through(&[2, 3, 4]))
        .await;
    settle().await;
    assert_eq!(nodes[4].route_to(1), through(&[4, 3, 2]));
    assert_eq!(nodes[2].route_to(1), through(&[2]));

    mesh.network.stop_recording();
    let mut five = nodes.pop().unwrap();
    five.node.offer(vec![sync()]);
    let (client, target, _) = joined(&nodes[0], &mut five).await;
    both_ways(client, target, 1_000_000).await;
}

/// Send as much each way at the same time, and check that all of it arrives.
pub(super) async fn both_ways(client: App, target: App, len: usize) {
    let mut random = StdRng::seed_from_u64(len as u64);
    let mut bytes = || (0..len).map(|_| random.random()).collect::<Vec<u8>>();
    let (one, other) = (bytes(), bytes());
    let end = |app: App, says: Vec<u8>, hears: Vec<u8>| async move {
        let (mut read, mut write) = tokio::io::split(app.stream);
        let saying = tokio::spawn(async move {
            write.write_all(&says).await.unwrap();
            write
        });
        let mut heard = vec![0; hears.len()];
        read.read_exact(&mut heard).await.unwrap();
        assert!(heard == hears);
        saying.await.unwrap()
    };
    tokio::join!(
        end(client, one.clone(), other.clone()),
        end(target, other, one)
    );
}

/// What a node says when asked for a path through these relays.
async fn asks_for(one: &Running, relays: &[u8], end: u8) -> Result<(), (Refusal, u8)> {
    let relays: Vec<_> = relays.iter().copied().map(id).collect();
    match one.node.inner.open_path(id(end), &relays).await {
        Ok(_) => Ok(()),
        Err(PathAnswer { outcome, from }) => match outcome {
            Outcome::Refused(why) => Err((why, (1..=9).find(|seed| id(*seed) == from).unwrap())),
            Outcome::Open => panic!("neither open nor refused"),
        },
    }
}

/// A chain of five hosts that are all connected to those beside them and look
/// for nobody, with a link from `narrow` to the next that carries this much.
async fn five_in_a_row(narrow: u8, largest: usize) -> (Mesh, Vec<Running>) {
    let mesh = chain(6);
    for one in 1..5 {
        let largest = if one == narrow { largest } else { 1_472 };
        mesh.link(one, one + 1, Link { largest, ..SLOW });
    }
    let nodes: Vec<_> = (1..=5).map(|seed| mesh.node(seed)).collect();
    for ends in nodes.windows(2) {
        ends[0].reach(&ends[1]).await.unwrap();
    }
    settle().await;
    (mesh, nodes)
}

// spec: MWIR#paths-through-relays
#[tokio::test(start_paused = true)]
async fn whoever_asked_is_told_who_refused_and_why() {
    let relays = [2, 3, 4];
    for (nth, at) in relays.into_iter().enumerate() {
        let (_mesh, nodes) = five_in_a_row(0, 0).await;
        let one = &nodes[0];
        assert_eq!(asks_for(one, &relays, 5).await, Ok(()));
        settle().await;
        assert!(nodes.iter().all(|node| node.node.relayed().is_empty()));

        let relay = &nodes[nth + 1];
        relay.node.set_relaying(RelaySettings {
            enabled: false,
            ..RelaySettings::default()
        });
        let refused = Err((Refusal::DoesNotRelay, at));
        assert_eq!(asks_for(one, &relays, 5).await, refused);
        relay.node.set_relaying(RelaySettings::default());
        assert_eq!(asks_for(one, &relays, 5).await, Ok(()));

        // Nobody has ever heard from the sixth, or knows where it is.
        let lost: Vec<_> = relays[..=nth].iter().copied().chain([6]).collect();
        let refused = Err((Refusal::NextUnreachable, at));
        assert_eq!(asks_for(one, &lost, 5).await, refused);

        relay.retires(at + 1);
        let refused = Err((Refusal::NotTrusted, at));
        assert_eq!(asks_for(one, &relays, 5).await, refused);
    }
}

// spec: MWIR#paths-through-relays
#[tokio::test(start_paused = true)]
async fn a_path_opens_only_where_each_hop_has_room_for_it() {
    for at in 1..=4 {
        let (_mesh, nodes) = five_in_a_row(at, 1_246).await;
        let refused = Err((Refusal::HopTooSmall, at));
        assert_eq!(asks_for(&nodes[0], &[2, 3, 4], 5).await, refused);
    }

    let (mesh, mut nodes) = five_in_a_row(2, 1_247).await;
    let mut five = nodes.pop().unwrap();
    let relays = [2, 3, 4].map(id);
    let one = &nodes[0].node;
    let open = one.inner.open_path(five.id(), &relays).await.ok().unwrap();
    let at = [open.address()];
    let connection = one.connect(Some(five.id()), &at).await.unwrap();
    open.hold_for(&connection);
    five.node.offer(vec![sync()]);
    mesh.network.stop_recording();
    let (client, target, _) = joined(&nodes[0], &mut five).await;
    both_ways(client, target, 200_000).await;
}

// spec: MWIR#paths-through-relays
#[tokio::test(start_paused = true)]
async fn only_the_node_that_asked_gives_up_on_an_answer() {
    let (mesh, nodes) = five_in_a_row(0, 0).await;
    let quiet = [address(4), address(3)];
    (mesh.network).rule(
        move |datagram| match [datagram.from, datagram.to] == quiet {
            true => Fate::Drop,
            false => Fate::Deliver,
        },
    );
    let begun = Instant::now();
    let refused = asks_for(&nodes[0], &[2, 3, 4], 5).await;
    assert_eq!(refused, Err((Refusal::NextUnreachable, 1)));
    let took = begun.elapsed().as_millis();
    assert!((9_990..10_100).contains(&took), "{took} ms");
}

// spec: MWIR#paths-through-relays
#[tokio::test(start_paused = true)]
async fn a_relay_goes_on_no_further_than_it_can_for_each_neighbour() {
    let (_mesh, nodes) = five_in_a_row(0, 0).await;
    let one = &nodes[0].node.inner;
    let mut open = Vec::new();
    for _ in 0..512 {
        open.push(one.open_path(id(3), &[id(2)]).await.ok().unwrap());
    }
    let refused = Err((Refusal::TooManyPaths, 2));
    assert_eq!(asks_for(&nodes[0], &[2], 3).await, refused);
    // Others are still served, and so is the first once it has closed one.
    assert_eq!(asks_for(&nodes[2], &[2], 1).await, Ok(()));
    open.pop();
    settle().await;
    assert_eq!(asks_for(&nodes[0], &[2], 3).await, Ok(()));
}

/// Send bytes as a request for a path, and take what comes back until the end
/// of it, or nothing where the stream is reset.
async fn requests(connection: &Connection, bytes: &[u8]) -> Option<Vec<u8>> {
    let (mut send, mut receive) = connection.quic().open_bi().await.unwrap();
    let _ = send.write_all(&[&[10], bytes].concat()).await;
    let _ = send.finish();
    receive.read_to_end(1_000).await.ok()
}

fn request(nodes: &[u8]) -> Vec<u8> {
    PathRequest {
        nodes: nodes.iter().copied().map(id).collect(),
        usage: PathUse::InUse,
    }
    .encode()
}

// spec: MWIR#paths-through-relays
#[tokio::test(start_paused = true)]
async fn a_request_that_makes_no_sense_opens_nothing() {
    let (_mesh, nodes) = five_in_a_row(0, 0).await;
    let connection = nodes[0].node.connections().remove(0);
    let not_trusted = PathAnswer {
        outcome: Outcome::Refused(Refusal::NotTrusted),
        from: id(2),
    };
    for path in [
        &[1, 2, 3, 2][..],
        &[1, 2, 3, 1],
        &[1, 2, 3, 3],
        &[1, 3, 4],
        &[2, 3, 4],
        &[2],
        &[],
        // Neither end is one that it trusts.
        &[9, 2, 3],
        &[1, 2, 3, 9],
        &[1, 2, 9],
    ] {
        let answer = requests(&connection, &request(path)).await;
        assert_eq!(answer, Some(not_trusted.encode()), "{path:?}");
    }

    let long = request(&[2; 2_000]);
    assert!(long.len() > MAX_REQUEST);
    let sensible = request(&[1, 2, 3]);
    for nonsense in [
        &b"\x01"[..],
        b"\x82\x80\x03",
        b"\x81\x80",
        b"\xff",
        &sensible[..sensible.len() - 2],
        &long,
    ] {
        assert_eq!(requests(&connection, nonsense).await, None);
    }
    settle().await;
    assert!(!connection.is_closed());
    assert_eq!(asks_for(&nodes[0], &[2], 3).await, Ok(()));
}

/// A stream of a path, ahead of anything being said on it.
async fn path_stream(connection: &noq::Connection) -> (SendStream, Reader) {
    let (mut send, receive) = connection.open_bi().await.unwrap();
    send.write_all(&[10]).await.unwrap();
    (send, BufReader::new(receive))
}

async fn hears(from: &mut Reader) -> Vec<u8> {
    let item = crate::cbor::read_item(from, MAX_REQUEST);
    let item = tokio::time::timeout(Duration::from_secs(20), item).await;
    item.expect("something").unwrap().expect("an item")
}

/// The map that asks for a path through these nodes, with this use and with
/// these fields after it.
fn asked_by_a_later_version(nodes: &[u8], usage: u64, more: &[(i64, u64)]) -> Vec<u8> {
    crate::cbor::encode(|out| {
        out.map(2 + more.len() as u64)?;
        out.u8(1)?.array(nodes.len() as u64)?;
        for node in nodes {
            out.bytes(id(*node).as_bytes())?;
        }
        out.u8(2)?.u64(usage)?;
        for (key, value) in more {
            out.i64(*key)?.u64(*value)?;
        }
        Ok(())
    })
}

/// Four hosts, the second of which relays for the others on each path that a
/// test opens, with either end of it played by the test. Each path goes to the
/// third, from the first or from the fourth.
struct Between {
    near: Connection,
    fourth: Connection,
    far: Far,
    two: Running,
    _others: (Mesh, [Running; 3]),
}

impl Between {
    async fn new() -> Self {
        let mesh = Mesh::new(&[HOST_SIGNER; 4]);
        let [one, two, three, four] = [1, 2, 3, 4].map(|seed| mesh.node(seed));
        let near = one.reach(&two).await.unwrap();
        let fourth = four.reach(&two).await.unwrap();
        let far = Far::connect(&three, &two).await;
        settle().await;
        Self {
            near,
            fourth,
            far,
            two,
            _others: (mesh, [one, three, four]),
        }
    }

    /// Open a path, and give what each end has of it.
    async fn open(&self) -> [(SendStream, Reader); 2] {
        self.open_from(1, &self.near).await
    }

    async fn open_from(&self, start: u8, near: &Connection) -> [(SendStream, Reader); 2] {
        let (mut asks, mut answered) = path_stream(near.quic()).await;
        let asked = asked_by_a_later_version(&[start, 2, 3], 99, &[(200, 7)]);
        asks.write_all(&asked).await.unwrap();
        let (mut answers, receive) = self.far.quic.accept_bi().await.unwrap();
        let (kind, mut asked_far) = streams::read_kind(receive).await.unwrap();
        assert_eq!(kind, Some(10));
        assert_eq!(hears(&mut asked_far).await, asked);

        let open = crate::cbor::encode(|out| {
            out.map(3)?.u8(1)?.u8(0)?.u8(2)?.bytes(id(3).as_bytes())?;
            out.u8(200)?.str("more")?;
            Ok(())
        });
        answers.write_all(&open).await.unwrap();
        assert_eq!(hears(&mut answered).await, open);
        [(asks, answered), (answers, asked_far)]
    }

    /// Hold the relay to a limit, and have more come for another pair than that
    /// lets through, for as long as what this gives is held.
    async fn is_busy(&self) -> JoinSet<()> {
        self.two.node.set_relaying(limited(Some(MEGABIT / 10)));
        let path = self.open_from(4, &self.fourth).await;
        let number = VarInt::from(path[0].0.id()).into_inner();
        let quic = self.fourth.quic().clone();
        let mut flood = JoinSet::new();
        flood.spawn(async move {
            let _path = path;
            loop {
                let packet = Datagram::Relayed(number, &[0x40; 1_100]).encode();
                quic.send_datagram(packet.into()).unwrap();
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        settle().await;
        flood
    }

    /// Whether the relay has a path open between the first and the third.
    fn is_open(&self) -> bool {
        let relayed = self.two.node.relayed();
        relayed.iter().any(|pair| pair.nodes.contains(&id(1)))
    }
}

/// A map that only a later version makes anything of, which takes several turns
/// at a relay that is at its limit.
fn long_map() -> Vec<u8> {
    crate::cbor::encode(|out| {
        out.map(1)?.u8(200)?.bytes(&[7; 5_000])?;
        Ok(())
    })
}

// spec: MWIR#paths-through-relays
// spec: MWIR#unknown-fields
#[tokio::test(start_paused = true)]
async fn what_a_relay_does_not_know_goes_through_it_in_both_directions() {
    let between = Between::new().await;
    let [(mut asks, mut answered), (mut answers, mut asked_far)] = between.open().await;
    let two = &between.two;
    let usage = || two.node.relayed()[0].usage;
    assert_eq!(usage(), PathUse::InUse, "one not known here");

    // {2: 2}, {2: 99, 200: 1}, {200: 1}, {-1: 0, 2: 2} and 5, by turns from
    // either end.
    for (said, then) in [
        ("a10202", PathUse::Backup),
        ("a202186318c801", PathUse::InUse),
        ("a118c801", PathUse::InUse),
        ("a202022000", PathUse::InUse),
        ("05", PathUse::InUse),
    ] {
        let said = hex::decode(said).unwrap();
        asks.write_all(&said).await.unwrap();
        assert_eq!(hears(&mut asked_far).await, said);
        assert_eq!(usage(), then);
        answers.write_all(&said).await.unwrap();
        assert_eq!(hears(&mut answered).await, said);
        assert_eq!(usage(), then, "only the start says how it is used");
    }
}

// spec: MWIR#paths-through-relays
// spec: MRLY#relaying
// spec: MRLY#relay-activity
#[tokio::test(start_paused = true)]
async fn what_is_said_on_an_open_path_is_held_to_the_limit_and_shown() {
    let between = Between::new().await;
    let mesh = &between._others.0;
    mesh.network.stop_recording();
    mesh.link(1, 2, SLOW);
    mesh.link(2, 3, SLOW);
    between.two.node.set_relaying(limited(Some(MEGABIT)));
    for from_start in [true, false] {
        let [start, end] = between.open().await;
        let ((mut says, _told), (_far_says, mut heard)) = match from_start {
            true => (start, end),
            false => (end, start),
        };
        let said = Arc::new(AtomicU64::new(0));
        let saying = tokio::spawn({
            let said = said.clone();
            async move {
                for nth in 0..u64::MAX {
                    let map = crate::cbor::encode(|out| {
                        out.map(2)?.u8(200)?.u64(nth)?;
                        out.u8(201)?.bytes(&[7; 60_000])?;
                        Ok(())
                    });
                    says.write_all(&map).await.unwrap();
                    said.fetch_add(map.len() as u64, Ordering::Relaxed);
                }
            }
        });
        let (mut begun, mut passed, mut nth) = (Instant::now(), 0, 0);
        let mut is_steady = false;
        while !is_steady || begun.elapsed() < Duration::from_secs(20) {
            // Each hop takes a while to find out how fast it is.
            if !is_steady && begun.elapsed() > Duration::from_secs(20) {
                between.two.node.take_relayed();
                (begun, passed, is_steady) = (Instant::now(), 0, true);
            }
            let map = hears(&mut heard).await;
            let mut read = minicbor::Decoder::new(&map);
            read.map().unwrap();
            read.u8().unwrap();
            assert_eq!(read.u64().unwrap(), nth, "{from_start}: none is dropped");
            nth += 1;
            passed += map.len() as u64;
        }
        // The link delivers it in its own time once the relay has let it go.
        let counted: u64 = between.two.node.take_relayed().values().sum();
        let rate = (counted as f64 * 8.0 / begun.elapsed().as_secs_f64()) as u64;
        assert!(rate.abs_diff(MEGABIT) < MEGABIT / 10, "{rate}");
        assert!(passed.abs_diff(counted) < counted / 4, "{passed}");
        let [pair] = between.two.node.relayed()[..] else {
            panic!("one pair is relayed")
        };
        assert!(pair.rate.abs_diff(MEGABIT) < MEGABIT / 10, "{pair:?}");
        // The sender is held back from saying more than can wait on the way.
        let all = said.load(Ordering::Relaxed);
        assert!(all < 2 * counted + 2_500_000, "{all}");
        saying.abort();
        settle().await;
    }
}

/// What else happens on a path as one end says its last and finishes.
#[derive(Clone, Copy, Debug)]
enum Then {
    Nothing,
    OtherSaysItsLastToo,
    OtherIsCutOff,
    /// As one that drops its stream does.
    ItHearsNoMore,
}

// spec: MWIR#paths-through-relays
#[tokio::test(start_paused = true)]
async fn what_is_said_last_on_a_path_gets_through_a_relay() {
    what_is_said_last_gets_through(&Between::new().await).await;
}

// spec: MWIR#paths-through-relays
// spec: MRLY#relaying
#[tokio::test(start_paused = true)]
async fn what_is_said_last_on_a_path_gets_through_a_relay_at_its_limit() {
    let between = Between::new().await;
    let _busy = between.is_busy().await;
    what_is_said_last_gets_through(&between).await;
}

async fn what_is_said_last_gets_through(between: &Between) {
    for from_start in [true, false] {
        for then in [
            Then::Nothing,
            Then::OtherSaysItsLastToo,
            Then::OtherIsCutOff,
            Then::ItHearsNoMore,
        ] {
            let what = format!("{from_start}, {then:?}");
            let [start, end] = between.open().await;
            let ((mut says, mut told), (mut far_says, mut heard)) = match from_start {
                true => (start, end),
                false => (end, start),
            };
            let last = long_map();
            says.write_all(&last).await.unwrap();
            says.finish().unwrap();
            match then {
                Then::Nothing => {}
                Then::OtherSaysItsLastToo => {
                    far_says.write_all(&last).await.unwrap();
                    far_says.finish().unwrap();
                }
                // As it might be for having nothing more to say itself.
                Then::OtherIsCutOff => {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                    far_says.reset(VarInt::from_u32(0)).unwrap();
                }
                Then::ItHearsNoMore => {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                    told.get_mut().stop(VarInt::from_u32(0)).unwrap();
                }
            }
            let hears_all = async {
                assert_eq!(hears(&mut heard).await, last, "{what}");
                let end = crate::cbor::read_item(&mut heard, MAX_REQUEST).await;
                assert!(matches!(end, Ok(None)), "{what}: {end:?}");
            };
            tokio::select! {
                biased;
                () = hears_all => {}
                // An end that is told so takes the path to be over.
                Ok(Some(_)) = far_says.stopped() => panic!("{what}: told to stop first"),
            }
            assert!(!between.is_open(), "{what}");
            if let Then::OtherSaysItsLastToo = then {
                assert_eq!(hears(&mut told).await, last, "{what}");
                let end = crate::cbor::read_item(&mut told, MAX_REQUEST).await;
                assert!(matches!(end, Ok(None)), "{what}: {end:?}");
            }

            // One that never ends its own side does not keep the path.
            let begun = Instant::now();
            let _ = told.get_mut().received_reset().await;
            assert!(begun.elapsed() < Duration::from_secs(4), "{what}");
        }
    }
}

// spec: MWIR#paths-through-relays
#[tokio::test(start_paused = true)]
async fn a_path_ends_at_once_where_its_relay_may_not_go_on() {
    let between = Between::new().await;
    for is_finished in [true, false] {
        let _busy = between.is_busy().await;
        let [(mut says, mut told), (_far_says, mut heard)] = between.open().await;
        says.write_all(&long_map()).await.unwrap();
        if is_finished {
            says.finish().unwrap();
            told.get_mut().stop(VarInt::from_u32(0)).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(between.is_open(), !is_finished);
        between.two.node.set_relaying(RelaySettings {
            enabled: false,
            ..limited(Some(MEGABIT / 10))
        });
        let begun = Instant::now();
        let reset = heard.get_mut().received_reset().await.unwrap();
        assert_eq!(reset, Some(VarInt::from_u32(0)));
        assert!(begun.elapsed() < Duration::from_millis(50));
    }
}

// spec: MWIR#paths-through-relays
#[tokio::test(start_paused = true)]
async fn the_answer_to_a_path_that_is_closed_at_once_still_arrives() {
    let (_mesh, nodes) = five_in_a_row(0, 0).await;
    let connection = nodes[0].node.connections().remove(0);
    let open = PathAnswer {
        outcome: Outcome::Open,
        from: id(2),
    };
    let answer = requests(&connection, &request(&[1, 2])).await;
    assert_eq!(answer, Some(open.encode()));
}

// spec: MWIR#streams
// spec: MWIR#paths-through-relays
#[tokio::test(start_paused = true)]
async fn nonsense_on_an_open_path_is_refused_as_such_both_ways() {
    let between = Between::new().await;
    for from_start in [true, false] {
        let [start, end] = between.open().await;
        let ((mut says, mut told), (far_says, mut heard)) = match from_start {
            true => (start, end),
            false => (end, start),
        };
        says.write_all(b"\x18\x01").await.unwrap();
        let (undecodable, other) = (VarInt::from_u32(2), VarInt::from_u32(0));
        assert_eq!(says.stopped().await.unwrap(), Some(undecodable));
        let reset = told.get_mut().received_reset().await.unwrap();
        assert_eq!(reset, Some(undecodable), "{from_start}");
        assert_eq!(far_says.stopped().await.unwrap(), Some(other));
        let reset = heard.get_mut().received_reset().await.unwrap();
        assert_eq!(reset, Some(other), "{from_start}");
    }
}

// spec: MWIR#paths-through-relays
// spec: MWIR#unknown-fields
#[tokio::test(start_paused = true)]
async fn a_path_opens_for_a_use_not_known_and_not_for_a_limit() {
    let (_mesh, nodes) = five_in_a_row(0, 0).await;
    let connection = nodes[0].node.connections().remove(0);
    let not_understood = |from| PathAnswer {
        outcome: Outcome::Refused(Refusal::NotUnderstood),
        from: id(from),
    };
    // The first relay reads it before it goes any further.
    for path in [&[1, 2][..], &[1, 2, 3]] {
        let asked = asked_by_a_later_version(path, 1, &[(-1, 0)]);
        let answer = requests(&connection, &asked).await;
        assert_eq!(answer, Some(not_understood(2).encode()), "{path:?}");
    }
    let (mut asks, mut answered) = path_stream(connection.quic()).await;
    let asked = asked_by_a_later_version(&[1, 2, 3, 4], 99, &[(200, 7)]);
    asks.write_all(&asked).await.unwrap();
    let open = PathAnswer {
        outcome: Outcome::Open,
        from: id(4),
    };
    assert_eq!(hears(&mut answered).await, open.encode());
    assert!(
        nodes[1..3]
            .iter()
            .all(|relay| relay.node.relayed().len() == 1)
    );
    // The end makes nothing of these, and the path stays open.
    for ignored in ["a118c801", "a202022000", "05"] {
        asks.write_all(&hex::decode(ignored).unwrap())
            .await
            .unwrap();
    }
    settle().await;
    assert!(
        nodes[1..3]
            .iter()
            .all(|relay| relay.node.relayed().len() == 1)
    );
}

// spec: MWIR#untrusted-nodes
// spec: MWIR#paths-through-relays
#[tokio::test(start_paused = true)]
async fn a_node_that_is_not_trusted_opens_no_path_through_a_relay() {
    let mesh = hosts(3, &[(1, 3)]);
    let (two, three) = (mesh.host(2), mesh.host(3));
    // It knows the others, but none of them has admitted it.
    let known = [(2, HOST_SIGNER), (3, HOST_SIGNER)];
    let stranger = mesh.start(mesh.setup_with(9, &known));
    let reaching = tokio::spawn({
        let (node, at, two) = (stranger.node.clone(), two.at(), two.id());
        async move { node.connect(Some(two), &at).await }
    });
    tokio::time::sleep(Duration::from_secs(1)).await;
    let connection = stranger
        .node
        .connections()
        .into_iter()
        .find(|c| c.peer() == id(2));
    let connection = connection.expect("it has a connection while it is judged");
    // Nothing is acted on, not even to refuse it, until the relay closes the
    // connection for want of an admission.
    assert_eq!(requests(&connection, &request(&[9, 2, 3])).await, None);
    assert!(connection.is_closed());
    assert!(reaching.await.unwrap().is_err());
    assert_eq!(two.node.relayed(), []);
    let connections = three.node.connections();
    assert!(
        connections
            .iter()
            .all(|c| c.peer() != id(9) && c.is_direct())
    );
}

/// An interface that is excluded, as the mesh link device is on a host.
const EXCLUDED: u32 = 9;

/// A host's routes, which send every relayed address by the excluded interface,
/// as the kernel sends the mesh prefix by the mesh link device, and these
/// addresses by it too.
#[derive(Default)]
struct ByExcluded(Mutex<BTreeSet<IpAddr>>);

impl Routes for ByExcluded {
    fn sends_by(&self, ip: IpAddr) -> Routing {
        let excluded = is_relayed(SocketAddr::new(ip, 0)) || self.0.lock().unwrap().contains(&ip);
        Box::pin(async move { Ok(Some(if excluded { EXCLUDED } else { 1 })) })
    }
}

// spec: MSHM#listing-nodes
#[tokio::test(start_paused = true)]
async fn reaching_a_node_through_relays_says_nothing_of_the_addresses_left_out() {
    let mesh = hosts(3, &[(1, 3)]);
    let routes = Arc::new(ByExcluded::default());
    routes.0.lock().unwrap().insert(address(3).ip());
    let one = mesh.start(Setup {
        routes,
        excluded: Excluded {
            interfaces: BTreeSet::from([EXCLUDED]),
            addresses: BTreeSet::new(),
        },
        ..mesh.setup(1)
    });
    let (two, three) = (mesh.node(2), mesh.node(3));
    one.reach(&two).await.unwrap();
    two.reach(&three).await.unwrap();
    settle().await;

    let direct = one.node.connect(Some(id(3)), &[address(3)]).await;
    direct.unwrap_err();
    assert_eq!(one.leaves_out(3), BTreeSet::from([address(3)]));
    let relayed = one.node.inner.connect_through_relays(id(3)).await;
    relayed.unwrap();
    assert_eq!(one.leaves_out(3), BTreeSet::from([address(3)]));
}

/// Three hosts, the first and last of which are connected through the second.
async fn relayed_by_one() -> (Mesh, Running, Running, Running) {
    let mesh = hosts(3, &[(1, 3)]);
    mesh.link(1, 2, SLOW);
    mesh.link(2, 3, SLOW);
    let mut nodes = mesh.all_hosts().into_iter();
    let mut next = || nodes.next().unwrap();
    let (one, two, three) = (next(), next(), next());
    let connects = |one: &Running| one.route_to(3) == through(&[2]);
    one.until("they connect", connects).await;
    settle().await;
    (mesh, one, two, three)
}

// spec: MWIR#closing-connections
#[tokio::test(start_paused = true)]
async fn a_host_of_another_version_is_left_for_longer_through_relays_too() {
    let mesh = hosts(3, &[(1, 3)]);
    let (two, three) = (mesh.node(2), mesh.node(3));
    three.reach(&two).await.unwrap();
    let one = mesh.host(1);
    one.reach(&two).await.unwrap();
    let waits = finding::waits_to_be_told_of_versions(&one, &three, 11).await;
    finding::assert_grows(&waits);
}

/// Whether a path through relays goes over this connection, as one of its hops.
fn carries_a_path(connection: &Connection) -> bool {
    connection.is_direct() && !connection.onwards().lock().unwrap().is_empty()
}

impl Running {
    /// Do this to each packet that this node relays.
    fn meddles(&self, with: impl FnMut(Bytes) -> Bytes + Send + 'static) {
        *self.node.inner.relaying.meddles.lock().unwrap() = Some(Box::new(with));
    }

    /// How many bytes it relays while time passes.
    async fn relays_in(&self, time: Duration) -> u64 {
        self.node.take_relayed();
        tokio::time::sleep(time).await;
        self.node.take_relayed().values().sum()
    }
}

// spec: MRLY#relaying
#[tokio::test(start_paused = true)]
async fn a_relay_sees_nothing_of_what_it_carries() {
    let mesh = hosts(3, &[(1, 3)]);
    let two = mesh.host(2);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sees = seen.clone();
    two.meddles(move |packet| {
        sees.lock().unwrap().push(packet.clone());
        packet
    });
    let (one, mut three) = (mesh.host(1), mesh.host(3));
    three.node.offer(vec![sync()]);
    one.until("they connect", |one| one.route_to(3) == through(&[2]))
        .await;
    let (mut client, mut target, _) = joined(&one, &mut three).await;
    client.says(b"the name of a patient", &mut target).await;
    settle().await;
    let seen = seen.lock().unwrap();
    assert!(seen.len() > 10);
    let secret = [3; 32];
    for hidden in [
        &b"the name of a patient"[..],
        b"tamanu-sync",
        b"grove",
        &secret,
        id(1).as_bytes(),
        id(3).as_bytes(),
    ] {
        let shows = |packet: &Bytes| packet.windows(hidden.len()).any(|part| part == hidden);
        assert!(!seen.iter().any(shows), "{hidden:?}");
    }
}

// spec: MESH#confidentiality
#[tokio::test(start_paused = true)]
async fn what_a_relay_alters_is_dropped_and_sent_again() {
    let (mesh, one, two, mut three) = relayed_by_one().await;
    mesh.network.stop_recording();
    three.node.offer(vec![sync()]);
    let altered = Arc::new(Mutex::new(0));
    let (alters, mut random) = (altered.clone(), StdRng::seed_from_u64(1));
    two.meddles(move |packet| {
        if !random.random_bool(0.02) {
            return packet;
        }
        *alters.lock().unwrap() += 1;
        let mut bytes = packet.to_vec();
        let at = random.random_range(1..bytes.len());
        bytes[at] ^= 1 << random.random_range(0..8);
        bytes.into()
    });
    let (client, target, _) = joined(&one, &mut three).await;
    both_ways(client, target, 500_000).await;
    assert!(*altered.lock().unwrap() > 5);
}

// spec: MWIR#relayed-packets
#[tokio::test(start_paused = true)]
async fn a_relay_passes_on_whatever_a_packet_begins_with_on_an_open_path_alone() {
    let (_mesh, one, two, three) = relayed_by_one().await;
    let hop = one.node.connections().into_iter().find(carries_a_path);
    let hop = hop.expect("the path is carried on a direct connection");
    let number = *hop.onwards().lock().unwrap().keys().next().unwrap();
    let said = Arc::new(Mutex::new(Vec::new()));
    let says = said.clone();
    two.meddles(move |packet| {
        says.lock().unwrap().push(packet.clone());
        packet
    });
    let sends = |number, packet: &[u8]| {
        let datagram = Datagram::Relayed(number, packet).encode();
        hop.quic().send_datagram(datagram.into()).unwrap();
    };
    sends(number + 400, &[0x40, 9, 9, 9]);
    sends(number, &[0x3f, 9, 9, 9]);
    sends(number, &[]);
    sends(number, &[0x40, 9, 9, 9]);
    settle().await;
    let passed = said.lock().unwrap().clone();
    let passed: Vec<_> = passed.iter().filter(|packet| packet.len() < 9).collect();
    assert_eq!(passed, [&[0x3f, 9, 9, 9][..], &[], &[0x40, 9, 9, 9]]);
    assert_eq!(three.route_to(1), through(&[2]));
}

// spec: MWIR#paths-through-relays
#[tokio::test(start_paused = true)]
async fn every_path_is_tried_once_however_long_each_takes_to_fail() {
    let mesh = hosts(6, &[(1, 6)]);
    let nodes: Vec<_> = (1..=6).map(|seed| mesh.node(seed)).collect();
    for relay in 1..=4 {
        nodes[0].reach(&nodes[relay]).await.unwrap();
        nodes[relay].reach(&nodes[5]).await.unwrap();
    }
    settle().await;
    let one = &nodes[0].node.inner;
    let ways = one.relaying.known.borrow().paths.to(id(6)).len();
    assert_eq!(ways, 4, "one way through each relay");

    // Every hop is closed while in use, and then cut, so that each path takes
    // the whole wait for an answer to fail: four of those outlast the first
    // pass-over.
    for connection in nodes[0].node.connections() {
        connection.close();
    }
    settle().await;
    for relay in 2..=5 {
        mesh.network.cut(address(1), address(relay));
    }
    assert_eq!(one.relaying.known.borrow().paths.to(id(6)).len(), 4);

    let begun = Instant::now();
    let limit = Duration::from_secs(300);
    let ended = tokio::time::timeout(limit, one.connect_through_relays(id(6))).await;
    let ended = ended.expect("it gave up rather than trying on for ever");
    assert!(ended.is_err(), "no path opened");
    let took = begun.elapsed();
    // Four waits of ten seconds, and no more.
    assert!(took < Duration::from_secs(50), "{took:?}");
}

// spec: MWIR#routes
#[tokio::test(start_paused = true)]
async fn a_relay_that_answers_nothing_is_noted_as_out_of_reach() {
    let mesh = hosts(3, &[(1, 3)]);
    let nodes: Vec<_> = (1..=3).map(|seed| mesh.node(seed)).collect();
    nodes[0].reach(&nodes[1]).await.unwrap();
    nodes[1].reach(&nodes[2]).await.unwrap();
    settle().await;
    let one = &nodes[0].node.inner;
    let ways = || one.relaying.known.borrow().paths.to(id(3)).to_vec();
    assert_eq!(ways().len(), 1);

    // The hop to the relay is closed as being out of use, so that its routes
    // are kept, and the relay then answers nothing at all.
    for connection in nodes[0].node.connections() {
        connection.close();
    }
    settle().await;
    mesh.network.cut(address(1), address(2));
    assert_eq!(ways().len(), 1, "the relay's routes are kept");

    // Asking for a path gives up on the relay long before a connect to it
    // does, and the connect runs on to say that it could not be reached.
    assert!(one.connect_through_relays(id(3)).await.is_err());
    nodes[0]
        .until("the relay was never noted as out of reach", |_| {
            ways().is_empty()
        })
        .await;
}

// spec: MWIR#paths-through-relays
#[tokio::test(start_paused = true)]
async fn routes_that_change_during_a_dial_do_not_extend_it() {
    // The second host relays, and can reach none of the others.
    let mesh = hosts(6, &[(1, 6)]);
    let (one, two) = (mesh.host(1), mesh.host(2));
    one.reach(&two).await.unwrap();
    settle().await;
    for other in 3..=6 {
        mesh.network.cut(address(2), address(other));
    }
    settle().await;

    // It goes on telling of another way to the sixth, each one new, for longer
    // than trying them all can take.
    let inner = one.node.inner.clone();
    let stream = inner
        .relaying
        .table(|table| table.begin(id(2), 99, 1_000, |_| true));
    let ways: Vec<Vec<u8>> = (3..=5)
        .flat_map(|first| {
            let rest = (3..=5).filter(move |other| *other != first);
            let pairs = rest.clone().map(move |other| vec![first, other]);
            std::iter::once(vec![first]).chain(pairs)
        })
        .collect();
    let telling = tokio::spawn({
        let inner = inner.clone();
        async move {
            for relays in ways {
                let change = crate::relaying::wire::Change {
                    relay_cost: None,
                    routes: vec![crate::relaying::wire::Route {
                        node: id(6),
                        relays: relays.into_iter().map(id).collect(),
                        cost: 0,
                    }],
                    gone: vec![],
                };
                inner
                    .relaying
                    .table(|table| table.take(id(2), stream, change))
                    .unwrap();
                inner.relaying.told.send_replace(());
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    });
    settle().await;
    assert_eq!(inner.relaying.known.borrow().paths.to(id(6)).len(), 1);

    // Only the one way it knew of when the dial began is tried, and that takes
    // the whole wait for an answer, since the second host answers for as long
    // as it tries to reach the next.
    let begun = Instant::now();
    let ended = tokio::time::timeout(HOUR, inner.connect_through_relays(id(6))).await;
    let ended = ended.expect("it gave up rather than trying on for ever");
    assert!(ended.is_err(), "no path opened");
    let took = begun.elapsed();
    assert!(took < Duration::from_secs(30), "{took:?}");
    telling.abort();
}

// spec: MWIR#paths-through-relays
#[tokio::test(start_paused = true)]
async fn a_path_that_was_refused_is_passed_over_for_a_while() {
    let mesh = hosts(4, &[(1, 4)]);
    // The way through 2 is the better, and too small.
    let narrow = Link {
        largest: 1_246,
        ..Link::default()
    };
    mesh.link(2, 4, narrow);
    mesh.link(1, 3, SLOW);
    mesh.link(3, 4, SLOW);
    let nodes: Vec<_> = (1..=4).map(|seed| mesh.node(seed)).collect();
    for (one, other) in [(0, 1), (0, 2), (1, 3), (2, 3)] {
        nodes[one].reach(&nodes[other]).await.unwrap();
    }
    settle().await;
    let one = &nodes[0].node.inner;
    let next = || one.relaying.next_path(id(4)).map(|path| path.relays);
    assert_eq!(next(), Ok(vec![id(2)]));

    let begun = Instant::now();
    let connection = one.connect_through_relays(id(4)).await.unwrap();
    assert_eq!(connection.relays(), [id(3)]);
    let took = begun.elapsed();
    assert!(took < Duration::from_secs(6), "{took:?}");
    assert_eq!(next(), Ok(vec![id(3)]));
    tokio::time::sleep(Duration::from_secs(25)).await;
    assert_eq!(next(), Ok(vec![id(3)]));
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(next(), Ok(vec![id(2)]));

    // It is asked again at once where a route that it depends on has changed.
    assert_eq!(asks_for(&nodes[0], &[2], 4).await.unwrap_err().1, 2);
    let mut paths = one.relaying.paths_to_try(id(4)).into_iter();
    let again = one.open_one_of(id(4), &mut paths).await.unwrap();
    assert_eq!(again.0.relays, [id(3)]);
    assert_eq!(next(), Ok(vec![id(3)]));
    let slower = Link {
        delay: Duration::from_millis(60),
        ..narrow
    };
    mesh.link(2, 4, slower);
    for _ in 0..25 {
        nodes[1].node.connections().iter().for_each(|connection| {
            let _ = connection.quic().path(noq::PathId::ZERO).unwrap().ping();
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    assert_eq!(next(), Ok(vec![id(2)]));
}

// spec: MRLY#relaying
// spec: MWIR#routes
#[tokio::test(start_paused = true)]
async fn a_peer_with_no_connection_open_is_woken_for_a_path() {
    let mesh = chain(4);
    let mut nodes: Vec<_> = (1..=4).map(|seed| mesh.node(seed)).collect();
    for ends in nodes.windows(2) {
        ends[0].reach(&ends[1]).await.unwrap();
    }
    settle().await;
    for connection in nodes[2].node.connections() {
        connection.close();
    }
    settle().await;
    assert!(nodes[2].node.connections().is_empty());

    let mut four = nodes.pop().unwrap();
    four.node.offer(vec![sync()]);
    let (mut client, mut target, _) = joined(&nodes[0], &mut four).await;
    client.says(b"awake", &mut target).await;
    let route = nodes[0].node.connections();
    let route = route.iter().find(|connection| !connection.is_direct());
    assert_eq!(route.unwrap().relays(), [id(2), id(3)]);
}

// spec: MWIR#hop-connections
#[tokio::test(start_paused = true)]
async fn a_path_leads_to_a_host_that_only_opens_connections_outwards() {
    let mesh = hosts(3, &[(1, 3)]);
    let outside = SocketAddr::from(([203, 0, 113, 3], 40_000));
    mesh.network.translate(address(3), outside, false);
    mesh.network.cut(address(1), outside);
    let nodes = mesh.all_hosts();
    nodes[0]
        .until("they connect", |one| one.route_to(3) == through(&[2]))
        .await;
}

// spec: MWIR#routes
#[tokio::test(start_paused = true)]
async fn a_route_waits_for_the_admission_of_its_node() {
    let mesh = hosts(4, &[(1, 4), (3, 4)]);
    let known = &mesh.nodes[..3];
    let (one, two) = (
        mesh.start(mesh.setup_with(1, known)),
        mesh.start(mesh.setup_with(2, known)),
    );
    one.reach(&two).await.unwrap();
    // The second hears of the fourth, and passes on that it can reach it first.
    let routes = vec![crate::relaying::wire::Route {
        node: id(4),
        relays: vec![],
        cost: 0,
    }];
    let connection = two.node.connections().remove(0);
    let mut stream = streams::open(connection.quic(), streams::kind::ROUTES)
        .await
        .unwrap();
    let change = crate::relaying::wire::Change {
        relay_cost: Some(1_000),
        routes,
        gone: vec![],
    };
    for map in change.encode() {
        stream.write_all(&map).await.unwrap();
    }
    settle().await;
    let to_four = || {
        one.node
            .inner
            .relaying
            .next_path(id(4))
            .map(|path| path.relays)
    };
    assert_eq!(to_four(), Err(None));
    two.takes_in(admission(1, 4, HOST_SIGNER));
    two.node.inner.judged();
    settle().await;
    assert_eq!(to_four(), Ok(vec![id(2)]));

    // It goes as soon as its node or the one before it does.
    one.retires(4);
    settle().await;
    assert_eq!(to_four(), Err(None));
    drop(stream);
}

/// Writes these bytes to a fresh stream of routes, as the second node.
async fn tells_routes(two: &Running, maps: &[&[u8]]) -> (SendStream, Connection) {
    let connection = two.node.connections().remove(0);
    let mut stream = streams::open(connection.quic(), streams::kind::ROUTES)
        .await
        .unwrap();
    for map in maps {
        stream.write_all(map).await.unwrap();
    }
    (stream, connection)
}

// spec: MWIR#routes
#[tokio::test(start_paused = true)]
async fn a_stream_of_routes_that_makes_no_sense_is_forgotten() {
    let good = crate::relaying::wire::Change {
        relay_cost: Some(1_000),
        routes: vec![crate::relaying::wire::Route {
            node: id(4),
            relays: vec![],
            cost: 0,
        }],
        gone: vec![],
    };
    // Undecodable, and a map that says it is larger than one may be.
    for bad in [&b"\x82\x80\x03"[..], &[0x5a, 0x00, 0x20, 0x00, 0x00]] {
        let mesh = hosts(4, &[]);
        let (one, two) = (mesh.host(1), mesh.host(2));
        one.reach(&two).await.unwrap();
        settle().await;
        let to_four = || {
            one.node
                .inner
                .relaying
                .next_path(id(4))
                .map(|path| path.relays)
        };
        let maps = good.encode();
        let first: Vec<&[u8]> = maps.iter().map(Vec::as_slice).collect();
        let (mut said, connection) = tells_routes(&two, &first).await;
        settle().await;
        assert_eq!(to_four(), Ok(vec![id(2)]));

        said.write_all(bad).await.unwrap();
        settle().await;
        assert_eq!(to_four(), Err(None), "{bad:?}");
        assert!(!connection.is_closed());

        // The connection goes on, and takes what is said next.
        let (again, _) = tells_routes(&two, &first).await;
        settle().await;
        assert_eq!(to_four(), Ok(vec![id(2)]));
        drop((said, again));
    }
}

// spec: MWIR#routes
#[tokio::test(start_paused = true)]
async fn changes_go_together_within_a_second_and_a_lost_link_at_once() {
    // The first host passes on what the third says it reaches, to the second.
    let mesh = hosts(5, &[]);
    let (one, two, three) = (mesh.host(1), mesh.host(2), mesh.host(3));
    one.reach(&two).await.unwrap();
    one.reach(&three).await.unwrap();
    settle().await;
    let to = |seed| two.node.inner.relaying.next_path(id(seed)).is_ok();
    let reaches = |seed| crate::relaying::wire::Change {
        relay_cost: Some(1_000),
        routes: vec![crate::relaying::wire::Route {
            node: id(seed),
            relays: vec![],
            cost: 0,
        }],
        gone: vec![],
    };
    let connection = three
        .node
        .connections()
        .into_iter()
        .find(|connection| connection.peer() == id(1));
    let mut stream = streams::open(
        connection.expect("they are connected").quic(),
        streams::kind::ROUTES,
    )
    .await
    .unwrap();
    let mut say = async |change: crate::relaying::wire::Change| {
        for map in change.encode() {
            stream.write_all(&map).await.unwrap();
        }
    };

    say(reaches(4)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    say(reaches(5)).await;
    tokio::time::sleep(Duration::from_millis(550)).await;
    assert!(!to(4) && !to(5), "nothing is told before the second is up");
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(to(4) && to(5), "both are told together");

    say(crate::relaying::wire::Change {
        relay_cost: None,
        routes: vec![],
        gone: vec![id(4)],
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!to(4), "a lost link is told at once");
    assert!(to(5));
    drop(stream);
}

// spec: MWIR#routes
#[tokio::test(start_paused = true)]
async fn a_refused_stream_of_routes_is_followed_by_a_new_one() {
    let mesh = hosts(5, &[]);
    let nodes: Vec<_> = (1..=5).map(|seed| mesh.node(seed)).collect();
    let (one, two) = (&nodes[0], &nodes[1]);
    one.reach(two).await.unwrap();
    settle().await;
    let to = |seed| two.node.inner.relaying.next_path(id(seed)).is_ok();

    // The second comes to hold more from the first than it may send, and so
    // refuses what is said next.
    more_than_may_be_held(two);
    one.reach(&nodes[2]).await.unwrap();
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    assert!(!to(3), "what was said is forgotten");

    // All of it is said again on a new one, with nothing else having changed.
    settle().await;
    assert!(to(3));
}

/// More routes from the first node than a node may hold, for the second to
/// refuse what comes next on the stream it holds them on.
fn more_than_may_be_held(two: &Running) {
    let bloated = crate::relaying::wire::Change {
        relay_cost: None,
        routes: vec![crate::relaying::wire::Route {
            node: id(9),
            relays: vec![id(8); MAX_ROUTES / 32],
            cost: 0,
        }],
        gone: vec![],
    };
    let relaying = &two.node.inner.relaying;
    let streams = relaying.table(|table| table.streams_from(id(1)));
    let over = streams
        .into_iter()
        .any(|stream| relaying.table(|table| table.take(id(1), stream, bloated.clone()).is_err()));
    assert!(over, "it now holds more than it may");
}

// spec: MWIR#routes
#[tokio::test(start_paused = true)]
async fn a_second_stream_of_routes_refused_in_a_row_waits_longer() {
    let mesh = hosts(5, &[]);
    let nodes: Vec<_> = (1..=5).map(|seed| mesh.node(seed)).collect();
    let (one, two) = (&nodes[0], &nodes[1]);
    one.reach(two).await.unwrap();
    one.reach(&nodes[2]).await.unwrap();
    settle().await;
    let to = |seed| two.node.inner.relaying.next_path(id(seed)).is_ok();
    assert!(to(3));

    // The first always has something new to tell, so that what is measured is
    // the wait after a refusal and not the wait for a change.
    let cost = std::cell::Cell::new(5_000);
    let stirs = || {
        cost.set(cost.get() + 1);
        one.node.set_relaying(RelaySettings {
            cost: Some(cost.get()),
            ..RelaySettings::default()
        });
    };
    let until = async |what: &str, is_so: &dyn Fn() -> bool| {
        let begun = Instant::now();
        while !is_so() {
            assert!(begun.elapsed() < Duration::from_secs(120), "{what}");
            stirs();
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        begun.elapsed()
    };

    // Each refusal has the second forget what the first told it, until the
    // first finds the stream refused and opens another.
    let mut waited = Vec::new();
    for other in &nodes[3..] {
        more_than_may_be_held(two);
        one.reach(other).await.unwrap();
        until("it was never refused", &|| !to(3)).await;
        waited.push(until("it was never told again", &|| to(3)).await);
    }
    let about = |seconds, waited: Duration| waited.as_secs_f64().round() as u64 == seconds;
    assert!(about(1, waited[0]) && about(2, waited[1]), "{waited:?}");

    // A refusal longer after its stream was opened than the back-off ever
    // waits is of no run of them, and waits from the start again.
    tokio::time::sleep(Duration::from_secs(61)).await;
    more_than_may_be_held(two);
    until("it was never refused", &|| !to(3)).await;
    let after = until("it was never told again", &|| to(3)).await;
    assert!(about(1, after), "{after:?}");
}

/// Send as fast as it goes for as long as the app is held, and count what
/// arrives.
pub(super) fn floods(client: App, target: App) -> (tokio::task::JoinHandle<()>, Arc<AtomicU64>) {
    let arrived = Arc::new(AtomicU64::new(0));
    let counted = arrived.clone();
    let (mut from, mut to) = (client.stream, target.stream);
    let sending = tokio::spawn(async move {
        let send = async { while from.write_all(&[7; 4096]).await.is_ok() {} };
        let receive = async {
            let mut buffer = [0; 4096];
            while let Ok(len @ 1..) = to.read(&mut buffer).await {
                counted.fetch_add(len as u64, Ordering::Relaxed);
            }
        };
        tokio::join!(send, receive);
    });
    (sending, arrived)
}

/// The rate at which each of these goes up over ten seconds, in Mbit/s.
async fn rates<const N: usize>(counts: [&AtomicU64; N]) -> [f64; N] {
    let before = counts.map(|count| count.load(Ordering::Relaxed));
    tokio::time::sleep(Duration::from_secs(10)).await;
    let mut before = before.into_iter();
    counts.map(|count| {
        let more = count.load(Ordering::Relaxed) - before.next().unwrap();
        more as f64 * 8.0 / 10e6
    })
}

const MEGABIT: u64 = 1_000_000;

fn limited(limit: Option<u64>) -> RelaySettings {
    RelaySettings {
        limit,
        ..RelaySettings::default()
    }
}

// spec: MRLY#relaying
#[tokio::test(start_paused = true)]
async fn a_limit_holds_back_what_is_relayed_and_nothing_else() {
    let (mesh, one, mut two, mut three) = relayed_by_one().await;
    mesh.network.stop_recording();
    let link = Link {
        rate: Some(20 * MEGABIT),
        delay: Duration::from_millis(5),
        ..Link::default()
    };
    mesh.link(1, 2, link);
    mesh.link(2, 3, link);
    for node in [&two, &three] {
        node.node.offer(vec![sync()]);
    }
    two.node.set_relaying(limited(Some(4 * MEGABIT)));
    let (client, target, _) = joined(&one, &mut three).await;
    let (_, relayed) = floods(client, target);
    tokio::time::sleep(Duration::from_secs(5)).await;
    let [rate] = rates([&relayed]).await;
    assert!((2.5..4.0).contains(&rate), "{rate} Mbit/s");
    let shown = two.node.relaying_rate();
    assert!(
        (3 * MEGABIT..=4 * MEGABIT).contains(&shown),
        "{shown} bit/s"
    );
    let [pair] = two.node.relayed()[..] else {
        panic!("one pair is relayed")
    };
    assert_eq!(pair.usage, PathUse::InUse);
    assert_eq!(BTreeSet::from(pair.nodes), [one.id(), three.id()].into());
    assert!(pair.rate.abs_diff(shown) < 1_000);

    // Its own traffic takes what the link has left.
    let (client, target, _) = joined(&one, &mut two).await;
    let (own, arrived) = floods(client, target);
    tokio::time::sleep(Duration::from_secs(5)).await;
    let [relaying, own_rate] = rates([&relayed, &arrived]).await;
    assert!(
        relaying < 4.0 && own_rate > 9.0,
        "{relaying} and {own_rate}"
    );
    own.abort();

    // A change takes effect on what is being carried.
    for (limit, expected) in [(Some(MEGABIT), 0.4..1.0), (None, 9.0..20.0)] {
        two.node.set_relaying(limited(limit));
        tokio::time::sleep(Duration::from_secs(10)).await;
        let [rate] = rates([&relayed]).await;
        assert!(expected.contains(&rate), "{rate} Mbit/s at {limit:?}");
    }
}

// spec: MRLY#relaying
#[tokio::test(start_paused = true)]
async fn a_limit_is_shared_evenly_between_pairs() {
    let mesh = hosts(5, &[(1, 3), (4, 5), (1, 4), (1, 5), (3, 4), (3, 5)]);
    for other in [1, 3, 4, 5] {
        mesh.link(
            2,
            other,
            Link {
                delay: Duration::from_millis(5),
                ..Link::default()
            },
        );
    }
    let [one, two, mut three, four, mut five] = mesh.all_hosts().try_into().ok().unwrap();
    let relayed = |node: &Running| node.route_to(5) == through(&[2]);
    four.until("they connect", relayed).await;
    one.until("they connect", |one| one.route_to(3) == through(&[2]))
        .await;
    settle().await;
    mesh.network.stop_recording();
    two.node.set_relaying(limited(Some(8 * MEGABIT)));
    three.node.offer(vec![sync()]);
    five.node.offer(vec![sync()]);

    let mut many = Vec::new();
    let sum = Arc::new(AtomicU64::new(0));
    for _ in 0..8 {
        let (client, target, _) = joined(&one, &mut three).await;
        many.push(floods(client, target));
    }
    let (client, target, _) = joined(&four, &mut five).await;
    let (single, alone) = floods(client, target);
    tokio::time::sleep(Duration::from_secs(10)).await;
    let total = |many: &Vec<(_, Arc<AtomicU64>)>| {
        let counts = many.iter().map(|(_, count)| count.load(Ordering::Relaxed));
        counts.sum::<u64>()
    };
    let before = total(&many);
    let [of_one] = rates([&alone]).await;
    sum.store(total(&many) - before, Ordering::Relaxed);
    let of_many = sum.load(Ordering::Relaxed) as f64 * 8.0 / 10e6;
    assert!(of_one > 2.4 && of_many > 2.4, "{of_one} and {of_many}");
    let ratio = of_one / of_many;
    assert!((0.7..1.4).contains(&ratio), "{of_one} and {of_many}");

    // What one leaves goes to the other.
    single.abort();
    tokio::time::sleep(Duration::from_secs(10)).await;
    let before = total(&many);
    tokio::time::sleep(Duration::from_secs(10)).await;
    let of_many = (total(&many) - before) as f64 * 8.0 / 10e6;
    assert!(of_many > 5.5, "{of_many}");
}

/// Opens a path from one node to another through relays and holds it open,
/// which `open_path` does only for one in use.
async fn holds(from: &Running, relays: &[u8], end: u8, usage: PathUse) -> (SendStream, Reader) {
    let first = id(relays[0]);
    let connection = from.node.connections();
    let connection = connection
        .into_iter()
        .find(|open| open.peer() == first && open.is_direct())
        .expect("a connection to the first relay");
    let within: Vec<_> = relays.iter().copied().map(id).collect();
    let request = PathRequest {
        nodes: [&[from.id()], &within[..], &[id(end)]].concat(),
        usage,
    };
    let (mut send, receive) = connection.quic().open_bi().await.unwrap();
    let asked = [&[10][..], &request.encode()].concat();
    send.write_all(&asked).await.unwrap();
    let mut receive = BufReader::new(receive);
    let answer = crate::cbor::read_item(&mut receive, MAX_REQUEST).await;
    let answer = PathAnswer::decode(&answer.unwrap().unwrap()).unwrap();
    assert_eq!(answer.outcome, Outcome::Open);
    (send, receive)
}

// spec: MRLY#relaying
#[tokio::test(start_paused = true)]
async fn a_pair_held_only_as_a_backup_takes_no_share_of_the_limit() {
    let mesh = hosts(5, &[]);
    let link = Link {
        rate: Some(20 * MEGABIT),
        delay: Duration::from_millis(5),
        ..Link::default()
    };
    for other in [1, 3, 4, 5] {
        mesh.link(2, other, link);
    }
    let mut nodes: Vec<_> = (1..=5).map(|seed| mesh.node(seed)).collect();
    for seed in [1, 3, 4, 5] {
        nodes[seed - 1].reach(&nodes[1]).await.unwrap();
    }
    settle().await;
    nodes[1].node.set_relaying(limited(Some(8 * MEGABIT)));
    nodes[2].node.offer(vec![sync()]);
    let spare = [nodes[3].id(), nodes[4].id()];

    // The fourth and fifth hold a path they send nothing on.
    let held = holds(&nodes[3], &[2], 5, PathUse::Backup).await;

    let (first, rest) = nodes.split_at_mut(2);
    let (one, two, three) = (&first[0], &first[1], &mut rest[0]);
    let path = one.node.inner.open_path(three.id(), &[id(2)]).await;
    let path = path.ok().unwrap();
    let at = [path.address()];
    let connection = one.node.connect(Some(three.id()), &at).await.unwrap();
    path.hold_for(&connection);
    mesh.network.stop_recording();
    let (client, target, _) = joined(one, three).await;
    let (_sending, arrived) = floods(client, target);
    tokio::time::sleep(Duration::from_secs(5)).await;

    let [rate] = rates([&arrived]).await;
    assert!((6.0..8.0).contains(&rate), "{rate} Mbit/s");
    let relayed = two.node.relayed();
    let backup = relayed.iter().find(|pair| pair.usage == PathUse::Backup);
    let backup = backup.expect("the pair that sends nothing");
    assert_eq!(BTreeSet::from(backup.nodes), spare.into());
    assert_eq!(backup.rate, 0);
    drop(held);
}

// spec: MWIR#routes
// spec: MWIR#paths-through-relays
#[tokio::test(start_paused = true)]
async fn turning_relaying_off_moves_a_pair_to_another_relay() {
    let mesh = hosts(4, &[(1, 4)]);
    let nodes = mesh.all_hosts();
    let one = &nodes[0];
    let is_relayed = |one: &Running| matches!(one.route_to(4), Route::Relayed(_));
    one.until("they connect", is_relayed).await;
    settle().await;
    let Route::Relayed(first) = one.route_to(4) else {
        panic!("not relayed")
    };
    let (used, other) = match first == [id(2)] {
        true => (&nodes[1], 3),
        false => (&nodes[2], 2),
    };
    assert_eq!(used.node.relayed().len(), 1);
    used.node.set_relaying(RelaySettings {
        enabled: false,
        ..RelaySettings::default()
    });
    one.until("they move", |one| one.route_to(4) == through(&[other]))
        .await;
    settle().await;
    assert_eq!(used.node.relayed(), []);
    assert_eq!(used.relays_in(Duration::from_secs(60)).await, 0);
    let to_four = || one.node.inner.relaying.known.borrow().clone();
    let relays = |known: &crate::node::relaying::Known| {
        known
            .paths
            .to(id(4))
            .iter()
            .map(|path| path.relays.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(relays(&to_four()), [vec![id(other)]]);

    used.node.set_relaying(RelaySettings::default());
    settle().await;
    assert_eq!(relays(&to_four()).len(), 2);
    assert_eq!(one.route_to(4), through(&[other]), "what works is kept");
}

// spec: MWIR#paths-through-relays
#[tokio::test(start_paused = true)]
async fn removing_an_end_closes_its_paths_and_no_others() {
    let mesh = hosts(4, &[(1, 3), (1, 4), (3, 4)]);
    let nodes = mesh.all_hosts();
    let two = &nodes[1];
    two.until("all are connected", |two| two.node.relayed().len() == 3)
        .await;
    settle().await;
    let kept = nodes[0].node.connections();
    let kept = kept.into_iter().find(|kept| kept.peer() == id(3)).unwrap();
    two.retires(4);
    tokio::time::sleep(Duration::from_millis(10)).await;
    let [pair] = two.node.relayed()[..] else {
        panic!("{:?}", two.node.relayed())
    };
    assert_eq!(BTreeSet::from(pair.nodes), [id(1), id(3)].into());
    settle().await;
    assert!(!kept.is_closed());
    assert_eq!(nodes[0].route_to(4), Route::None);
}

// spec: MRLY#changing-paths
// spec: MWIR#connections-over-several-paths
#[tokio::test(start_paused = true)]
async fn new_work_begins_on_a_direct_connection_and_old_work_ends_on_the_relays() {
    let (mesh, one, two, mut three) = relayed_by_one().await;
    three.node.offer(vec![sync()]);
    let (mut client, mut target, _) = joined(&one, &mut three).await;
    client.says(b"before", &mut target).await;
    let over = |relays: usize| {
        let connections = one.node.connections();
        let mut connections = connections.into_iter();
        connections.find(|open| {
            let is_used = open.carries().load(Ordering::Relaxed) > 0;
            open.peer() == id(3) && open.relays().len() == relays && is_used
        })
    };
    let relayed = over(1).unwrap();
    // Neither end looks as often as this, for having found nothing.
    tokio::time::sleep(HOUR).await;
    assert!(!relayed.is_closed());

    mesh.link(1, 3, Link::default());
    let begun = Instant::now();
    one.until_for(HOUR, "it is direct", |one| one.route_to(3) == Route::Direct)
        .await;
    assert!(begun.elapsed() < Duration::from_secs(6 * 60));
    let (mut newer, mut newer_target, _) = joined(&one, &mut three).await;
    newer.says(b"after", &mut newer_target).await;
    assert_eq!(over(0).unwrap().carries().load(Ordering::Relaxed), 1);
    tokio::time::sleep(HOUR).await;
    client.says(b"still here", &mut target).await;
    assert!(!relayed.is_closed());
    assert_eq!(two.node.relayed().len(), 1);

    drop((client, target));
    settle().await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(relayed.is_closed());
    assert_eq!(two.node.relayed(), []);
    newer.says(b"and this", &mut newer_target).await;
}

// spec: MCON#open-connections
#[tokio::test(start_paused = true)]
async fn a_relay_keeps_the_connections_a_path_is_carried_on() {
    let (_mesh, one, two, mut three) = relayed_by_one().await;
    three.node.offer(vec![sync()]);
    let (mut client, mut target, _) = joined(&one, &mut three).await;
    client.says(b"through you", &mut target).await;
    // Hosts that met at once may hold a second connection between them.
    let mut carrying = two.node.connections();
    carrying.retain(carries_a_path);
    assert_eq!(carrying.len(), 2);

    // Far longer than either neighbour leaves a connection that is out of use.
    tokio::time::sleep(HOUR).await;
    assert!(carrying.iter().all(|open| !open.is_closed()));
    assert_eq!(two.node.relayed().len(), 1);
    client.says(b"still here", &mut target).await;
}

// spec: MWIR#connections-over-several-paths
#[tokio::test(start_paused = true)]
async fn two_hosts_that_connect_at_once_settle_on_one_connection() {
    for direct in [[false, false], [false, true], [true, false], [true, true]] {
        let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
        mesh.link(1, 2, SLOW);
        mesh.link(2, 3, SLOW);
        mesh.link(1, 3, SLOW);
        let nodes: Vec<_> = (1..=3).map(|seed| mesh.node(seed)).collect();
        nodes[0].reach(&nodes[1]).await.unwrap();
        nodes[1].reach(&nodes[2]).await.unwrap();
        settle().await;
        let opens = |from: usize, to: usize| {
            let (one, other) = (nodes[from].node.clone(), nodes[to].id());
            let at = nodes[to].at();
            let is_direct = direct[from / 2];
            async move {
                match is_direct {
                    true => one.connect(Some(other), &at).await,
                    false => one.inner.connect_through_relays(other).await,
                }
                .unwrap()
            }
        };
        let opened = tokio::join!(opens(0, 2), opens(2, 0));
        tokio::time::sleep(Duration::from_secs(1)).await;
        let first = |from: usize, to: usize| {
            let changing = nodes[from].node.inner.changing.lock().unwrap();
            let first = changing.first_with(nodes[to].id(), |_| true).unwrap();
            (first.opener(), first.is_direct())
        };
        assert_eq!(first(0, 2), first(2, 0));
        assert_eq!(first(0, 2).1, direct.contains(&true));
        drop(opened);
    }
}

// spec: MWIR#connections-over-several-paths
#[tokio::test(start_paused = true)]
async fn both_ends_put_the_newest_counters_first_and_then_a_direct_path() {
    for renews in [0, 2] {
        for opens in [[0, 2], [2, 0]] {
            let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
            let nodes: Vec<_> = (1..=3).map(|seed| mesh.node(seed)).collect();
            nodes[0].reach(&nodes[1]).await.unwrap();
            nodes[1].reach(&nodes[2]).await.unwrap();
            let [opener, other] = opens.map(|at: usize| &nodes[at]);
            opener.reach(other).await.unwrap();
            settle().await;
            let first = || {
                [(0, 2), (2, 0)].map(|(from, to): (usize, usize)| {
                    let changing = nodes[from].node.inner.changing.lock().unwrap();
                    let first = changing.first_with(nodes[to].id(), |_| true).unwrap();
                    (first.opener(), first.is_direct(), first.counters())
                })
            };
            let [before, same] = first();
            assert_eq!(before, same);

            let renewed: &Running = &nodes[renews];
            renewed.node.inner.renew_mesh_keys().unwrap();
            let relayed = other.node.inner.connect_through_relays(opener.id());
            let _relayed = relayed.await.unwrap();
            settle().await;
            let [relayed, same] = first();
            assert_eq!(relayed, same);
            assert!(!relayed.1 && relayed.2 > before.2);

            opener.reach(other).await.unwrap();
            settle().await;
            let [direct, same] = first();
            assert_eq!(direct, same);
            assert_eq!(direct, (opener.id(), true, relayed.2));
        }
    }
}

// spec: MCON#open-connections
#[tokio::test(start_paused = true)]
async fn a_relayed_address_is_kept_out_of_everything_else() {
    let (_mesh, one, two, three) = relayed_by_one().await;
    // Long enough to have failed to reach each other directly many times.
    tokio::time::sleep(HOUR * 3).await;
    for node in [&one, &two, &three] {
        let saved = node.state.snapshot();
        let reached = saved
            .contacts
            .values()
            .flat_map(|contact| &contact.addresses);
        assert!(reached.clone().count() > 0);
        assert!(!reached.clone().any(|at| is_relayed(at.address)));
        let unanswered = node.node.unanswered();
        assert!(!unanswered.iter().any(|at| is_relayed(at.address)));
        let changing = node.node.inner.changing.lock().unwrap();
        for seed in 1..=3 {
            let said = changing.book.announced(id(seed)).into_iter();
            let at = said.flat_map(|said| said.addresses.iter().chain(&said.learned));
            assert!(!at.copied().any(is_relayed));
        }
    }
    assert!(one.node.unanswered().iter().any(|at| at.node == id(3)));
}

// spec: MWIR#relayed-packets
#[tokio::test(start_paused = true)]
async fn two_hosts_cut_off_from_a_third_do_not_relay_to_it_through_each_other() {
    let mesh = hosts(3, &[]);
    let nodes = mesh.all_hosts();
    settle().await;
    for (cut, left) in [(1, 2), (2, 1)] {
        mesh.network.cut(address(cut), address(3));
        if cut == 1 {
            let through_left = |one: &Running| one.route_to(3) == through(&[left]);
            nodes[0].until("it goes round", through_left).await;
        }
    }
    let is_gone = |node: &Running| node.route_to(3) == Route::None;
    nodes[0].until("it is lost", is_gone).await;
    nodes[1].until("it is lost", is_gone).await;
    settle().await;
    let relayed = nodes[0].relays_in(Duration::from_secs(300)).await;
    assert_eq!(relayed, 0);
    assert_eq!(nodes[1].relays_in(Duration::from_secs(300)).await, 0);
}

// spec: MSVC#traffic
#[tokio::test(start_paused = true)]
async fn datagrams_go_through_relays_at_a_steady_rate() {
    let (_mesh, one, _two, mut three) = relayed_by_one().await;
    three.node.offer(vec![time()]);
    let [near, mut far] = joined_for_udp(&one, &mut three).await;
    let sender = near.sender();
    let sending = tokio::spawn(async move {
        for n in 0..5_000u32 {
            sender.send(&[&n.to_be_bytes()[..], &[0; 996]].concat());
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    });
    let mut arrived = Vec::new();
    let quiet = Duration::from_secs(5);
    while let Ok(Some(packet)) = tokio::time::timeout(quiet, far.receive()).await {
        let nth = u32::from_be_bytes(packet[..4].try_into().unwrap());
        arrived.push(nth);
    }
    sending.await.unwrap();
    // None is lost once it has found out how fast it can go.
    let settled = arrived.iter().filter(|nth| **nth >= 1_000).count();
    assert_eq!(settled, 4_000, "of {}", arrived.len());
}

/// One of 162 transfers through four relays never moved, in the tests that
/// relaying was designed from.
#[tokio::test(start_paused = true)]
async fn no_transfer_through_four_relays_stalls() {
    for seed in 0..12u32 {
        let mesh = chain(6);
        for one in 1..6u8 {
            let varied = u64::from(seed.wrapping_mul(2_654_435_761).rotate_left(one.into()) % 9);
            let link = Link {
                rate: Some(20 * MEGABIT),
                delay: Duration::from_millis(6 + varied),
                ..Link::default()
            };
            mesh.link(one, one + 1, link);
        }
        let mut nodes = mesh.all_hosts();
        let mut six = nodes.pop().unwrap();
        mesh.network.stop_recording();
        nodes[0]
            .until("they connect", |one| {
                matches!(one.route_to(6), Route::Relayed(_))
            })
            .await;
        six.node.offer(vec![sync()]);
        let (client, target, _) = joined(&nodes[0], &mut six).await;
        let begun = Instant::now();
        both_ways(client, target, 500_000).await;
        let took = begun.elapsed();
        assert!(took < Duration::from_secs(5), "{took:?} with {seed}");
    }
}

// spec: MRLY#relaying
#[tokio::test(start_paused = true)]
async fn a_connection_that_has_been_quiet_is_as_fast_as_ever() {
    let (mesh, one, _two, mut three) = relayed_by_one().await;
    mesh.network.stop_recording();
    for (from, to) in [(1, 2), (2, 3)] {
        let link = Link {
            rate: Some(20 * MEGABIT),
            delay: Duration::from_millis(25),
            ..Link::default()
        };
        mesh.link(from, to, link);
    }
    three.node.offer(vec![sync()]);
    let (mut client, mut target, _) = joined(&one, &mut three).await;
    for _ in 0..200 {
        client.says(b"a small question", &mut target).await;
        target.says(&[1; 3000], &mut client).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    tokio::time::sleep(HOUR).await;
    let (_, arrived) = floods(client, target);
    tokio::time::sleep(Duration::from_secs(3)).await;
    let rate = arrived.load(Ordering::Relaxed) * 8 / 3;
    assert!(rate > 12 * MEGABIT, "{rate} bit/s");
}

/// Close the connection a node holds to another, after a moment.
fn loses(one: &Running, to: u8) {
    let hop = one.node.connections();
    let hop = hop.into_iter().find(|hop| hop.peer() == id(to));
    let hop = hop.expect("connected");
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        hop.close();
    });
}

// spec: MWIR#paths-through-relays
#[tokio::test(start_paused = true)]
async fn a_hop_lost_while_its_room_is_found_out_is_one_that_cannot_be_reached() {
    // The hop is never settled to be large enough, so it is still being
    // measured when it closes.
    let (_mesh, nodes) = five_in_a_row(2, 1_246).await;
    loses(&nodes[1], 3);
    let refused = Err((Refusal::NextUnreachable, 2));
    assert_eq!(asks_for(&nodes[0], &[2, 3, 4], 5).await, refused);

    let (_mesh, nodes) = five_in_a_row(1, 1_246).await;
    loses(&nodes[0], 2);
    let refused = Err((Refusal::NextUnreachable, 1));
    assert_eq!(asks_for(&nodes[0], &[2, 3, 4], 5).await, refused);
}
