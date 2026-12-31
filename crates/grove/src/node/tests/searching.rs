//! Searching a mesh for services.

use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::time::Instant;

use super::{
    finding::{heard, minutes, reached},
    services::{called, sync, time},
    *,
};
use crate::{
    service::{Access, Exposed, Protocol, Wanted},
    state::{Contact, Saved, State, StateError},
    testing::Link,
};

const LIMIT: Duration = Duration::from_secs(10);

/// What came of a node, and how long after the search began.
#[derive(Debug, PartialEq, Eq)]
struct Came {
    of: NodeId,
    /// Nothing where it could not be asked.
    names: Option<Vec<String>>,
    after: Duration,
}

impl Came {
    fn is(&self, seed: u8, names: Option<&[&str]>) -> bool {
        let names = names.map(|names| names.iter().map(|name| (*name).to_owned()).collect());
        self.of == id(seed) && self.names == names
    }
}

async fn next(search: &mut Search, began: Instant) -> Option<Came> {
    let (of, offered) = match search.next().await? {
        Searched::Offers(node, offered) => (node, Some(offered)),
        Searched::NotAsked(node) => (node, None),
    };
    let names = offered.map(|offered| offered.iter().map(|one| one.name.to_string()).collect());
    let after = began.elapsed();
    Some(Came { of, names, after })
}

async fn all(node: &Running, wanted: Wanted, devices: bool) -> Vec<Came> {
    let began = Instant::now();
    let mut search = node.node.search(wanted, devices);
    let mut came = Vec::new();
    while let Some(one) = next(&mut search, began).await {
        came.push(one);
    }
    assert!(search.next().await.is_none());
    came
}

fn everywhere(seeds: std::ops::RangeInclusive<u8>) -> Vec<Change> {
    seeds
        .map(|seed| reached(seed, address(seed), false))
        .collect()
}

impl Mesh {
    /// A host that knows where all the others are.
    fn searcher(&self) -> Running {
        let known = everywhere(2..=self.nodes.len() as u8);
        self.start(self.finder(1).knowing(known))
    }
}

// spec: MSVC#searches
#[tokio::test(start_paused = true)]
async fn a_search_finds_what_every_host_offers() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_MEMBER, DEVICE_SIGNER]);
    let one = mesh.searcher();
    let (two, three, four) = (mesh.node(2), mesh.node(3), mesh.node(4));
    let hidden = Exposed {
        name: called("hidden"),
        port: 9,
        access: Access::Nodes([id(7)].into()),
        ..sync()
    };
    two.node.offer(vec![sync(), time(), hidden]);
    three.node.offer(vec![time()]);
    four.node.offer(vec![sync()]);
    minutes(2).await;

    let mut found = all(&one, Wanted::default(), false).await;
    found.sort_by_key(|came| came.of != id(2));
    assert_eq!(found.len(), 2);
    assert!(found[0].is(2, Some(&["tamanu-sync", "time"])), "{found:?}");
    assert!(found[1].is(3, Some(&["time"])), "{found:?}");
    assert!(!one.node.search(Wanted::default(), false).includes_devices());

    let tagged = Wanted {
        tags: vec![called("central")],
        ..Wanted::default()
    };
    let over_udp = Wanted {
        name: Some(called("tamanu-sync")),
        protocol: Some(Protocol::Udp),
        ..Wanted::default()
    };
    for (wanted, of_two) in [(tagged, &["tamanu-sync"][..]), (over_udp, &[])] {
        let mut found = all(&one, wanted, false).await;
        found.sort_by_key(|came| came.of != id(2));
        assert!(found[0].is(2, Some(of_two)), "{found:?}");
        assert!(found[1].is(3, Some(&[])), "{found:?}");
    }
}

// spec: MSVC#nodes-that-could-not-be-asked
#[tokio::test(start_paused = true)]
async fn no_host_holds_up_what_the_others_say() {
    let mesh = Mesh::new(&[HOST_SIGNER; 6]);
    let one = mesh.searcher();
    let _others = [2, 3, 4].map(|seed| mesh.node(seed));
    let babbling = mesh.node(6);
    let long = Exposed {
        name: called(&"a".repeat(63)),
        ..sync()
    };
    babbling.node.offer(vec![long; 20_000]);
    minutes(2).await;
    let slow = Link {
        delay: Duration::from_secs(1),
        ..Link::default()
    };
    mesh.network.link(address(1), address(3), slow);
    mesh.network.cut(address(1), address(4));

    let found = all(&one, Wanted::default(), false).await;
    let of = |seed| found.iter().find(|came| came.of == id(seed)).unwrap();
    assert!(of(5).is(5, None) && of(5).after.is_zero(), "it is away");
    assert!(of(2).is(2, Some(&[])) && of(2).after < Duration::from_millis(100));
    let took = of(3).after;
    assert!(of(3).is(3, Some(&[])) && took >= Duration::from_secs(2) && took < LIMIT);
    assert!(of(4).is(4, None) && of(4).after == LIMIT, "it is silent");
    assert!(of(6).is(6, None), "its answer is too long");
    assert_eq!(found.len(), 5);
    assert_eq!(found[4].of, id(4));
}

// spec: MSVC#nodes-that-could-not-be-asked
#[tokio::test(start_paused = true)]
async fn a_host_that_let_go_of_its_connection_is_asked() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let idle = [2, 3].map(|seed| {
        let Change::Contact { node, contact } = reached(seed, address(seed), false) else {
            unreachable!()
        };
        let contact = Contact {
            idle: true,
            ..contact
        };
        Change::Contact { node, contact }
    });
    let one = mesh.start(mesh.finder(1).knowing(idle));
    let two = mesh.node(2);
    two.node.offer(vec![sync()]);
    let found = all(&one, Wanted::default(), false).await;
    assert!(found[0].is(2, Some(&["tamanu-sync"])), "{found:?}");
    assert!(found[1].is(3, None) && found[1].after <= LIMIT, "{found:?}");
}

// spec: MSVC#searches
// spec: MSVC#nodes-that-could-not-be-asked
#[tokio::test(start_paused = true)]
async fn devices_are_asked_only_after_every_host_and_only_where_included() {
    let mesh = Mesh::new(&[
        HOST_SIGNER,
        HOST_SIGNER,
        HOST_MEMBER,
        DEVICE_SIGNER,
        DEVICE_MEMBER,
        DEVICE_MEMBER,
    ]);
    let known = everywhere(2..=6).into_iter().chain([
        Change::Ran(DAY * 40),
        heard(2, DAY * 40),
        heard(3, DAY * 40),
        heard(4, DAY * 40),
        heard(6, DAY * 40),
        heard(5, Duration::ZERO),
    ]);
    let one = mesh.start(mesh.finder(1).knowing(known));
    let _hosts = [2, 3].map(|seed| mesh.node(seed));
    let device = mesh.node(4);
    device.node.offer(vec![sync()]);
    let _dormant = mesh.node(5);
    minutes(2).await;
    mesh.network.cut(address(1), address(3));
    mesh.network.forget();
    let sent_to_devices = || [4, 5, 6].map(|seed| mesh.sent_to(address(seed)));

    assert_eq!(all(&one, Wanted::default(), false).await.len(), 2);
    assert_eq!(sent_to_devices(), [0; 3]);

    minutes(2).await;
    let mut search = one.node.search(Wanted::default(), true);
    assert!(search.includes_devices());
    let began = Instant::now();
    for _ in 0..2 {
        next(&mut search, began).await.unwrap();
        assert_eq!(sent_to_devices(), [0; 3]);
    }
    let hosts_took = began.elapsed();
    let dormant = next(&mut search, began).await.unwrap();
    assert!(dormant.is(5, None) && dormant.after == hosts_took);
    let device = next(&mut search, began).await.unwrap();
    assert!(device.is(4, Some(&["tamanu-sync"])), "{device:?}");
    let away = next(&mut search, began).await.unwrap();
    assert!(
        away.is(6, None) && away.after == hosts_took + LIMIT,
        "{away:?}"
    );
    assert!(next(&mut search, began).await.is_none());
    assert_eq!(mesh.sent_to(address(5)), 0, "a dormant device is not tried");
}

/// State that counts the writes that say something of a node's contact.
#[derive(Debug)]
struct Counting {
    state: MemoryState,
    contacts: AtomicUsize,
}

impl State for Counting {
    fn load(&self) -> Result<Saved, StateError> {
        self.state.load()
    }

    fn save(&self, changes: &[Change]) -> Result<(), StateError> {
        if changes
            .iter()
            .any(|change| matches!(change, Change::Contact { .. }))
        {
            self.contacts.fetch_add(1, Ordering::Relaxed);
        }
        self.state.save(changes)
    }
}

// spec: MWIR#routes
#[tokio::test(start_paused = true)]
async fn devices_that_are_not_reached_together_are_noted_in_one_write() {
    let mut types = vec![HOST_SIGNER];
    types.resize(9, DEVICE_MEMBER);
    let mesh = Mesh::new(&types);
    let idle: Vec<_> = (2..=9)
        .map(|seed| {
            let Change::Contact { node, contact } = reached(seed, address(seed), false) else {
                unreachable!()
            };
            let contact = Contact {
                idle: true,
                ..contact
            };
            Change::Contact { node, contact }
        })
        .collect();
    let setup = mesh.finder(1).knowing(idle);
    let state = Arc::new(Counting {
        state: MemoryState::new(setup.state.snapshot()),
        contacts: AtomicUsize::new(0),
    });
    let (node, _events) = Node::start_accepting(
        mesh.network.socket(address(1)),
        Config {
            identities: vec![identity(1)],
            announces: Announces {
                addresses: vec![address(1)],
                ..Announces::default()
            },
            state: state.clone(),
            resolver: setup.resolver,
            networks: setup.networks,
            excluded: setup.excluded,
            routes: setup.routes,
            finds_hosts: setup.finds_hosts,
            relaying: setup.relaying,
        },
        setup.accepted,
    )
    .unwrap();

    let mut search = node.search(Wanted::default(), true);
    while search.next().await.is_some() {}
    minutes(1).await;

    let saved = state.state.snapshot();
    for seed in 2..=9 {
        assert!(!saved.contacts[&id(seed)].idle, "{seed} is still idle");
    }
    assert_eq!(state.contacts.load(Ordering::Relaxed), 1);
}

// spec: MSVC#searches
#[tokio::test(start_paused = true)]
async fn a_search_that_is_ended_asks_nothing_more() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, DEVICE_MEMBER]);
    let one = mesh.searcher();
    let _others = [2, 3].map(|seed| mesh.node(seed));
    minutes(2).await;
    let mut search = one.node.search(Wanted::default(), true);
    assert!(matches!(search.next().await, Some(Searched::Offers(node, _)) if node == id(2)));
    drop(search);
    minutes(1).await;
    assert_eq!(mesh.sent_to(address(3)), 0);
}

// spec: MSVC#searches
#[tokio::test(start_paused = true)]
async fn a_device_asks_the_hosts_it_trusts_and_no_device() {
    let mesh = Mesh::new(&[HOST_SIGNER, DEVICE_MEMBER, HOST_SIGNER, DEVICE_SIGNER]);
    let known = everywhere(1..=4);
    let device = mesh.start(mesh.setup(2).knowing(known));
    let _others = [1, 3, 4].map(|seed| {
        let node = mesh.node(seed);
        node.node.offer(vec![sync()]);
        node
    });
    mesh.network.forget();
    let search = device.node.search(Wanted::default(), true);
    assert!(!search.includes_devices());
    let found = all(&device, Wanted::default(), true).await;
    let mut asked: Vec<_> = found.iter().map(|came| came.of).collect();
    asked.sort();
    let mut hosts = [id(1), id(3)];
    hosts.sort();
    assert_eq!(asked, hosts);
    assert!(found.iter().all(|came| came.names.is_some()), "{found:?}");
    assert_eq!(mesh.sent_to(address(4)), 0);
}

// spec: MSVC#searches
#[tokio::test(start_paused = true)]
async fn a_host_does_not_ask_its_other_identities() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let mut setup = mesh.finder(1);
    setup.seeds = vec![1, 2];
    setup.state = Arc::new(MemoryState::new(admitted(&[1, 2], &mesh.nodes)));
    let one = mesh.start(setup.knowing(everywhere(3..=3)));
    let _three = mesh.node(3);
    minutes(2).await;
    let found = all(&one, Wanted::default(), false).await;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].of, id(3));
}
