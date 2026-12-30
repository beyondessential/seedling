use std::collections::VecDeque;

use rand::{RngExt, SeedableRng, rngs::StdRng, seq::IndexedRandom};

use super::*;

const HOST: NodeType = NodeType::HOST_SIGNER;
const DEVICE: NodeType = NodeType::DEVICE_MEMBER;
const HOST_COST: Cost = 1_000;
const DEVICE_COST: Cost = 100_000;

fn node(n: u8) -> NodeId {
    NodeId::from_bytes([n; 32])
}

fn nodes(numbers: &[u8]) -> Vec<NodeId> {
    numbers.iter().copied().map(node).collect()
}

fn route(to: u8, relays: &[u8], cost: Cost) -> Route {
    Route {
        node: node(to),
        relays: nodes(relays),
        cost,
    }
}

/// Node 0, with these others around it.
fn around(trusted: &[(u8, NodeType)], hops: &[(u8, Cost)]) -> Around {
    Around {
        own: [node(0)].into(),
        trusted: trusted.iter().map(|(n, of)| (node(*n), *of)).collect(),
        hops: hops.iter().map(|(n, cost)| (node(*n), *cost)).collect(),
    }
}

/// What these neighbours say, each over a connection of its own number.
fn told_by(said: &[(u8, Cost, &[Route])]) -> Table {
    let mut table = Table::default();
    for (from, relay_cost, routes) in said {
        say(&mut table, *from, u64::from(*from), *relay_cost, routes);
    }
    table
}

fn say(table: &mut Table, from: u8, connection: u64, relay_cost: Cost, routes: &[Route]) -> u64 {
    let stream = table.begin(node(from), connection, relay_cost, |_| true);
    let change = Change {
        routes: routes.to_vec(),
        ..Change::default()
    };
    table.take(node(from), stream, change).unwrap();
    stream
}

fn ways(paths: &Paths, to: u8) -> Vec<(Vec<NodeId>, Cost)> {
    let paths = paths.to(node(to)).iter();
    paths.map(|path| (path.relays.clone(), path.cost)).collect()
}

// spec: MRLY#path-choice
#[test]
fn hosts_come_before_canopy_and_canopy_before_a_device() {
    let everyone = [(1, HOST), (2, HOST), (3, DEVICE), (4, HOST), (9, HOST)];
    let around = around(&everyone, &[(1, 0), (3, 0), (4, 0)]);
    let canopy = 10_000;
    let table = told_by(&[
        (1, HOST_COST, &[route(9, &[2], HOST_COST)]),
        (3, DEVICE_COST, &[route(9, &[], 0)]),
        (4, canopy, &[route(9, &[], 0)]),
    ]);
    assert_eq!(
        ways(&table.paths(&around), 9),
        [
            (nodes(&[1, 2]), 2 * HOST_COST),
            (nodes(&[4]), canopy),
            (nodes(&[3]), DEVICE_COST),
        ]
    );
}

// spec: MRLY#path-choice
// spec: MWIR#routes
#[test]
fn nobody_counts_for_less_than_the_default() {
    let everyone = [(1, HOST), (2, DEVICE), (9, HOST)];
    let around = around(&everyone, &[(1, 50)]);
    let table = told_by(&[(1, 3, &[route(9, &[2], 7)])]);
    assert_eq!(
        ways(&table.paths(&around), 9),
        [(nodes(&[1, 2]), 50 + HOST_COST + DEVICE_COST)]
    );
}

// spec: MWIR#routes
#[test]
fn a_route_that_names_anyone_twice_or_this_node_is_disregarded() {
    let everyone = [(1, HOST), (2, HOST), (9, HOST)];
    let around = around(&everyone, &[(1, 0)]);
    for (bad, why) in [
        (route(9, &[2, 2], 0), "a relay twice"),
        (route(9, &[1], 0), "the neighbour again"),
        (route(9, &[2, 9], 0), "the node it leads to"),
        (route(9, &[0], 0), "this node on the way"),
        (route(0, &[], 0), "this node at the end"),
        (route(1, &[], 0), "the neighbour at the end"),
        (route(9, &[7], 0), "a relay that isn't trusted"),
        (route(7, &[], 0), "an end that isn't trusted"),
    ] {
        let paths = told_by(&[(1, HOST_COST, &[bad])]).paths(&around);
        let relayed = paths.0.values().flat_map(|(_, paths)| paths);
        assert_eq!(relayed.filter(|p| !p.relays.is_empty()).count(), 0, "{why}");
    }
}

// spec: MWIR#routes
#[test]
fn a_route_waits_for_everyone_on_it_to_be_trusted() {
    let table = told_by(&[(1, HOST_COST, &[route(9, &[2], HOST_COST)])]);
    let hops = [(1, 0)];
    let before = around(&[(1, HOST), (2, HOST)], &hops);
    assert_eq!(table.paths(&before).to(node(9)), []);
    let after = around(&[(1, HOST), (2, HOST), (9, HOST)], &hops);
    assert_eq!(table.paths(&after).to(node(9)).len(), 1);
    // A relay that is removed takes the routes through it along.
    let removed = around(&[(1, HOST), (9, HOST)], &hops);
    assert_eq!(table.paths(&removed).to(node(9)), []);
}

// spec: MWIR#routes
#[test]
fn a_neighbour_is_told_the_best_route_that_is_not_through_it() {
    let everyone = [(1, HOST), (2, HOST), (3, DEVICE), (9, HOST)];
    let around = around(&everyone, &[(1, 0), (2, 500), (3, 0)]);
    let table = told_by(&[
        (1, HOST_COST, &[route(9, &[], 0)]),
        (2, HOST_COST, &[route(9, &[], 0)]),
    ]);
    let paths = table.paths(&around);
    let told = |to: u8, node_type| paths.to_tell(node(to), node_type);
    assert_eq!(told(2, HOST)[&node(9)], route(9, &[1], HOST_COST));
    assert_eq!(told(1, HOST)[&node(9)], route(9, &[2], HOST_COST + 500));
    assert_eq!(told(1, HOST)[&node(3)], route(3, &[], 0));
    assert!(!told(1, HOST).contains_key(&node(1)));
    // Where every way is through the neighbour, there is nothing to say.
    let only = told_by(&[(1, HOST_COST, &[route(9, &[], 0)])]);
    let paths = only.paths(&around);
    assert!(!paths.to_tell(node(1), HOST).contains_key(&node(9)));
    // A device hears of no other.
    let to_device = paths.to_tell(node(7), DEVICE);
    assert!(!to_device.contains_key(&node(3)) && to_device.contains_key(&node(9)));
}

// spec: MWIR#routes
#[test]
fn only_a_change_that_matters_is_told() {
    let now = |cost| BTreeMap::from([(node(9), route(9, &[1], cost))]);
    let mut told = Told::default();
    let first = told.change_to(Some(HOST_COST), &now(5_000));
    assert_eq!((first.relay_cost, first.routes.len()), (Some(HOST_COST), 1));
    told.note(&first);
    for cost in [5_000, 5_500, 4_500] {
        assert!(
            told.change_to(Some(HOST_COST), &now(cost)).is_empty(),
            "{cost}"
        );
    }
    for cost in [5_501, 4_499] {
        assert_eq!(told.change_to(Some(HOST_COST), &now(cost)).routes.len(), 1);
    }
    let elsewhere = BTreeMap::from([(node(9), route(9, &[2], 5_000))]);
    assert_eq!(told.change_to(Some(HOST_COST), &elsewhere).routes.len(), 1);
    let gone = told.change_to(Some(HOST_COST), &BTreeMap::new());
    assert_eq!(gone.gone, [node(9)]);

    // By more than a tenth is not enough where that is next to nothing.
    told.note(&told.change_to(Some(HOST_COST), &now(10)));
    assert!(told.change_to(Some(HOST_COST), &now(110)).is_empty());
    assert!(!told.change_to(Some(HOST_COST), &now(111)).is_empty());
}

// spec: MWIR#routes
#[test]
fn routes_go_with_the_connection_unless_it_was_idle() {
    let around = around(&[(1, HOST), (8, HOST), (9, HOST)], &[(1, 0)]);
    let known = |table: &Table, to| !table.paths(&around).to(node(to)).is_empty();
    let started = told_by(&[(1, HOST_COST, &[route(9, &[], 0)])]);

    let mut lost = started.clone();
    lost.parted(node(1), 1, true, false);
    assert!(!known(&lost, 9));

    let mut idle = started.clone();
    idle.parted(node(1), 1, true, true);
    assert!(known(&idle, 9));
    let mut unreached = idle.clone();
    unreached.unreached(node(1));
    assert!(!known(&unreached, 9));
    // Another stream takes the place of what was kept.
    idle.begin(node(1), 2, HOST_COST, |open| open == 2);
    assert!(!known(&idle, 9));

    // The newest stream counts, and those of other open connections stay for
    // when it ends.
    let mut both = started;
    say(&mut both, 1, 2, HOST_COST, &[route(8, &[], 0)]);
    assert!(known(&both, 8) && !known(&both, 9));
    both.parted(node(1), 2, false, true);
    assert!(known(&both, 9) && !known(&both, 8));
}

// spec: MWIR#paths-through-relays
#[test]
fn a_route_told_again_as_it_was_keeps_its_version() {
    let everyone = [(1, HOST), (2, HOST), (3, HOST), (9, HOST)];
    let around = around(&everyone, &[(1, 0)]);
    let version = |table: &Table| {
        let paths = table.paths(&around);
        let ways = paths.to(node(9));
        assert_eq!(ways.len(), 1, "{ways:?}");
        ways[0].version
    };
    let tells = |table: &mut Table, stream, told| {
        let change = Change {
            routes: vec![told],
            ..Change::default()
        };
        table.take(node(1), stream, change).unwrap();
    };
    let mut table = Table::default();
    let stream = say(&mut table, 1, 1, HOST_COST, &[route(9, &[2], HOST_COST)]);
    let first = version(&table);

    // The same route again, on that stream and on one that takes its place
    // while the stream before it is still held.
    tells(&mut table, stream, route(9, &[2], HOST_COST));
    assert_eq!(version(&table), first, "on the same stream");
    let stream = say(&mut table, 1, 2, HOST_COST, &[route(9, &[2], HOST_COST)]);
    assert_eq!(version(&table), first, "on a new stream");

    // A cost or relays that differ are a change.
    tells(&mut table, stream, route(9, &[2], HOST_COST * 3));
    let dearer = version(&table);
    assert_ne!(dearer, first, "a cost that differs");
    tells(&mut table, stream, route(9, &[3], HOST_COST * 3));
    let elsewhere = version(&table);
    assert_ne!(elsewhere, dearer, "relays that differ");

    // So is a route told again after every stream that held it said it was
    // gone, and one on a stream that takes the place of the only one holding
    // it, which is let go of with the connection it was on.
    let gone = Change {
        gone: vec![node(9)],
        ..Change::default()
    };
    table.take(node(1), stream, gone).unwrap();
    tells(&mut table, stream, route(9, &[3], HOST_COST * 3));
    let again = version(&table);
    assert_ne!(again, elsewhere, "one that was gone");

    let stream = table.begin(node(1), 2, HOST_COST, |open| open == 2);
    tells(&mut table, stream, route(9, &[3], HOST_COST * 3));
    assert_ne!(
        version(&table),
        again,
        "one on a stream in place of the last"
    );
}

// spec: MWIR#routes
#[test]
fn a_node_can_send_only_so_many_routes() {
    let mut table = Table::default();
    let stream = table.begin(node(1), 1, HOST_COST, |_| true);
    let many = |from: u32| Change {
        routes: (from..from + 10_000)
            .map(|n| {
                let mut bytes = [1; 32];
                bytes[..4].copy_from_slice(&n.to_be_bytes());
                Route {
                    node: NodeId::from_bytes(bytes),
                    relays: nodes(&[2, 3]),
                    cost: 0,
                }
            })
            .collect(),
        ..Change::default()
    };
    // The same ones again take no more room.
    for _ in 0..30 {
        table.take(node(1), stream, many(0)).unwrap();
    }
    let taken = (0..100)
        .take_while(|n| table.take(node(1), stream, many(n * 10_000)).is_ok())
        .count();
    assert!((10..20).contains(&taken), "{taken}");
}

/// A mesh whose nodes send each other routes, one change at a time.
struct Mesh {
    types: Vec<NodeType>,
    links: BTreeMap<(u8, u8), Cost>,
    tables: Vec<Table>,
    streams: BTreeMap<(u8, u8), u64>,
    told: BTreeMap<(u8, u8), Told>,
    on_the_way: VecDeque<(u8, u8, Change)>,
}

impl Mesh {
    fn new(types: Vec<NodeType>) -> Self {
        Self {
            tables: vec![Table::default(); types.len()],
            types,
            links: BTreeMap::new(),
            streams: BTreeMap::new(),
            told: BTreeMap::new(),
            on_the_way: VecDeque::new(),
        }
    }

    fn everyone(&self) -> std::ops::Range<u8> {
        0..self.types.len() as u8
    }

    fn join(&mut self, a: u8, b: u8, cost: Cost) {
        for (from, to) in [(a, b), (b, a)] {
            self.links.insert((from, to), cost);
            let relay_cost = default_cost(self.types[usize::from(from)]);
            let table = &mut self.tables[usize::from(to)];
            let stream = table.begin(node(from), 0, relay_cost, |_| false);
            self.streams.insert((from, to), stream);
            self.told.insert((from, to), Told::default());
        }
    }

    fn part(&mut self, a: u8, b: u8) {
        self.on_the_way
            .retain(|(from, to, _)| (*from, *to) != (a, b) && (*from, *to) != (b, a));
        for (from, to) in [(a, b), (b, a)] {
            self.links.remove(&(from, to));
            self.told.remove(&(from, to));
            self.tables[usize::from(to)].parted(node(from), 0, true, false);
        }
    }

    fn paths(&self, of: u8) -> Paths {
        let others = self.everyone().filter(|n| *n != of);
        let hops = self.links.range((of, 0)..=(of, u8::MAX));
        let around = Around {
            own: [node(of)].into(),
            trusted: others
                .map(|n| (node(n), self.types[usize::from(n)]))
                .collect(),
            hops: hops.map(|((_, to), cost)| (node(*to), *cost)).collect(),
        };
        self.tables[usize::from(of)].paths(&around)
    }

    fn speak(&mut self, from: u8) {
        let paths = self.paths(from);
        for ((_, to), told) in self.told.range_mut((from, 0)..=(from, u8::MAX)) {
            let cost = default_cost(self.types[usize::from(from)]);
            let routes = paths.to_tell(node(*to), self.types[usize::from(*to)]);
            let change = told.change_to(Some(cost), &routes);
            if !change.is_empty() {
                told.note(&change);
                self.on_the_way.push_back((from, *to, change));
            }
        }
    }

    /// Let everyone speak until nobody has anything to say, and give how many
    /// changes that took.
    fn settle(&mut self) -> usize {
        self.everyone().for_each(|from| self.speak(from));
        let mut heard = 0;
        while let Some((from, to, change)) = self.on_the_way.pop_front() {
            heard += 1;
            assert!(heard < 200_000, "they never stop");
            let stream = self.streams[&(from, to)];
            let table = &mut self.tables[usize::from(to)];
            table.take(node(from), stream, change).unwrap();
            self.speak(to);
        }
        heard
    }

    /// Whoever some path leads from to this node, counting only paths that
    /// routes are told of: no device is told how to reach another.
    fn who_reaches(&self, to: u8) -> BTreeSet<u8> {
        let is_host = |n: u8| self.types[usize::from(n)].host;
        let mut reaching = BTreeSet::from([to]);
        let mut next = vec![to];
        while let Some(at) = next.pop() {
            for ((_, from), _) in self.links.range((at, 0)..=(at, u8::MAX)) {
                let is_told = at == to || is_host(*from) || is_host(to);
                if is_told && reaching.insert(*from) {
                    next.push(*from);
                }
            }
        }
        reaching
    }

    fn check(&self) {
        for to in self.everyone() {
            let reaching = self.who_reaches(to);
            for of in self.everyone().filter(|of| *of != to) {
                let paths = self.paths(of);
                let ways = paths.to(node(to));
                assert_eq!(!ways.is_empty(), reaching.contains(&of), "{of} to {to}");
                for way in ways {
                    let mut named = way.relays.clone();
                    named.extend([node(of), node(to)]);
                    assert!(!names_twice(&named), "{of} to {to}: {way:?}");
                }
            }
        }
    }
}

// spec: MWIR#routes
// spec: MRLY#relaying
#[test]
fn whoever_can_be_reached_is_found_and_the_talking_stops() {
    for seed in 0..60 {
        let rng = &mut StdRng::seed_from_u64(seed);
        let count = rng.random_range(2..=10);
        let types = (0..count).map(|_| match rng.random_bool(0.8) {
            true => HOST,
            false => DEVICE,
        });
        let mut mesh = Mesh::new(types.collect());
        let pairs: Vec<_> = (0..count)
            .flat_map(|a| (0..a).map(move |b| (a, b)))
            .collect();
        for _ in 0..12 {
            for _ in 0..rng.random_range(1..=4) {
                let (a, b) = *pairs.choose(rng).unwrap();
                match mesh.links.contains_key(&(a, b)) {
                    true => mesh.part(a, b),
                    false => mesh.join(a, b, rng.random_range(0..3_000)),
                }
            }
            mesh.settle();
            mesh.check();
            assert_eq!(mesh.settle(), 0);
        }
    }
}
