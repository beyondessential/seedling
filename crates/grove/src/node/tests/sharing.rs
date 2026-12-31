//! Several nodes on one port.

use std::ops::Range;

use super::{
    relaying::{both_ways, floods},
    services::{joined, sync},
    *,
};
use crate::{
    port::{Port, PortConfig, SharedAddress, Stray},
    testing::{Datagram, Link},
    transport::Marked,
};

/// Where the shared port is.
const SHARED: u8 = 100;

impl Mesh {
    /// Another mesh over the same network, under a secret of its own.
    fn beside(&self, seeds: Range<u8>) -> Self {
        Self {
            network: self.network.clone(),
            nodes: seeds.map(|seed| (seed, HOST_SIGNER)).collect(),
            secret: StealthSecret::generate(),
        }
    }

    fn port(&self) -> Port {
        Port::open(self.network.socket(address(SHARED))).unwrap()
    }

    fn add(&self, port: &Port, seed: u8) -> Result<Running, NodeError> {
        let mut setup = self.setup(seed);
        setup.host = SHARED;
        self.start_with(setup, |config, _| port.add(config))
    }
}

// spec: MWIR#first-packets
// spec: MCON#stealth-secrets
#[tokio::test(start_paused = true)]
async fn nodes_in_different_meshes_are_each_reached_on_one_port() {
    let mesh = Mesh::new(&[HOST_SIGNER; 2]);
    let other_mesh = mesh.beside(11..13);
    let port = mesh.port();
    let mut one = mesh.add(&port, 1).unwrap();
    let mut eleven = other_mesh.add(&port, 11).unwrap();
    let (two, twelve) = (mesh.node(2), other_mesh.node(12));

    let to_one = two.reach(&one).await.unwrap();
    let to_eleven = twelve.reach(&eleven).await.unwrap();
    assert_eq!(one.connected().await.peer(), two.id());
    assert_eq!(eleven.connected().await.peer(), twelve.id());

    // Whoever asks for the other gets the node of its own mesh, or nothing.
    assert!(two.reach(&eleven).await.is_err());
    settle().await;
    let peers = |node: &Running| -> Vec<_> {
        let connections = node.node.connections().into_iter();
        connections.map(|connection| connection.peer()).collect()
    };
    assert_eq!(peers(&eleven), [twelve.id()]);
    assert!(eleven.told().is_empty());
    assert!(!to_one.is_closed() && !to_eleven.is_closed());

    // The port goes on for as long as any node does.
    drop(port);
    one.node.close().await;
    assert_eq!(to_one.closed().await, End::Again);
    settle().await;
    assert!(!to_eleven.is_closed());
    twelve.reach(&eleven).await.unwrap();
}

// spec: MWIR#first-packets
#[tokio::test(start_paused = true)]
async fn nodes_under_one_secret_are_told_apart_by_whom_the_opener_wants() {
    let mesh = Mesh::new(&[HOST_SIGNER; 3]);
    let port = mesh.port();
    let one = mesh.add(&port, 1).unwrap();
    let two = mesh.add(&port, 2).unwrap();
    let three = mesh.node(3);
    for wanted in [&one, &two, &one] {
        let connection = three.reach(wanted).await.unwrap();
        assert_eq!(connection.peer(), wanted.id());
    }
}

#[tokio::test(start_paused = true)]
async fn no_two_nodes_on_a_port_have_the_same_identity() {
    let mesh = Mesh::new(&[HOST_SIGNER; 2]);
    let port = mesh.port();
    let one = mesh.add(&port, 1).unwrap();
    let refused = mesh.add(&port, 1).err();
    assert!(matches!(refused, Some(NodeError::IdentityTaken { node }) if node == id(1)));
    one.node.close().await;
    let again = mesh.add(&port, 1).unwrap();
    mesh.node(2).reach(&again).await.unwrap();

    port.close().await;
    let refused = mesh.add(&port, 2).err();
    assert!(matches!(refused, Some(NodeError::PortClosed)));
}

// spec: MWIR#closing-connections
#[tokio::test(start_paused = true)]
async fn nodes_come_and_go_while_a_transfer_runs_on_another() {
    let mesh = Mesh::new(&[HOST_SIGNER; 2]);
    let other_mesh = mesh.beside(11..13);
    let port = mesh.port();
    let mut one = mesh.add(&port, 1).unwrap();
    one.node.offer(vec![sync()]);
    let (two, twelve) = (mesh.node(2), other_mesh.node(12));
    let link = Link {
        rate: Some(20_000_000),
        delay: Duration::from_millis(10),
        ..Link::default()
    };
    mesh.network.link(address(SHARED), address(2), link);
    mesh.network.stop_recording();
    two.reach(&one).await.unwrap();
    let (client, target, _) = joined(&two, &mut one).await;
    let (sending, arrived) = floods(client, target);
    tokio::time::sleep(Duration::from_secs(2)).await;

    let slowest = tokio::spawn(async move {
        let (mut slowest, mut before) = (u64::MAX, arrived.load(Ordering::Relaxed));
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let now = arrived.load(Ordering::Relaxed);
            slowest = slowest.min(now - before);
            before = now;
            if before > 20_000_000 {
                sending.abort();
                return slowest;
            }
        }
    });
    while !slowest.is_finished() {
        let eleven = other_mesh.add(&port, 11).unwrap();
        let connection = twelve.reach(&eleven).await.unwrap();
        eleven.node.close().await;
        assert_eq!(connection.closed().await, End::Again);
    }
    let slowest = slowest.await.unwrap();
    // At full rate it is a little under 250 kB each time, and it falls to 109 kB
    // with nothing else on the port, when the delay of the link is measured.
    assert!(slowest > 90_000, "{slowest}");
}

// spec: MWIR#closing-connections
#[tokio::test(start_paused = true)]
async fn a_node_that_closes_during_a_handshake_leaves_nothing_open() {
    let mesh = Mesh::new(&[HOST_SIGNER; 3]);
    let slow = Link {
        delay: Duration::from_millis(20),
        ..Link::default()
    };
    for other in [2, 3] {
        mesh.network.link(address(SHARED), address(other), slow);
    }
    let port = mesh.port();
    let (two, three) = (mesh.node(2), mesh.node(3));
    for after in (0..200).step_by(10) {
        let one = mesh.add(&port, 1).unwrap();
        let there = [address(SHARED)];
        let (called, calling, ()) = tokio::join!(
            two.node.connect(Some(id(1)), &there),
            one.reach(&three),
            async {
                tokio::time::sleep(Duration::from_millis(after)).await;
                one.node.close().await;
            }
        );
        for connection in [called, calling].into_iter().flatten() {
            tokio::time::timeout(Duration::from_secs(60), connection.closed())
                .await
                .expect("it closes with the node");
        }
        settle().await;
        assert_eq!(port.endpoint.open_connections(), 0, "after {after} ms");
        assert!(one.node.connections().is_empty());
    }
}

/// Two processes at the shared address, and what each has been sent for the
/// other and is to hand over.
fn processes(
    network: &Network,
    sharer: impl FnMut(&Datagram) -> usize + Send + 'static,
) -> [(Port, mpsc::Receiver<Stray>); 2] {
    let mut sockets = network.sockets(address(SHARED), 2, sharer).into_iter();
    [0, 1].map(|process| {
        let (strays, passed_on) = mpsc::channel(1024);
        let config = PortConfig {
            shared: Some(SharedAddress {
                connection_ids: Arc::new(Marked(process)),
                strays,
            }),
            ..PortConfig::default()
        };
        let port = Port::open_with(sockets.next().unwrap(), config).unwrap();
        (port, passed_on)
    })
}

/// Hand over all that is passed on, and count it.
fn hands_over(mut passed_on: mpsc::Receiver<Stray>, to: &Port) -> Arc<AtomicUsize> {
    let count = Arc::new(AtomicUsize::new(0));
    let (counted, to) = (count.clone(), to.clone());
    tokio::spawn(async move {
        while let Some(stray) = passed_on.recv().await {
            counted.fetch_add(1, Ordering::Relaxed);
            to.take_in(stray);
        }
    });
    count
}

fn is_opening(datagram: &Datagram) -> bool {
    datagram.bytes[0] & 0xf0 == 0xc0 && datagram.bytes[5] == 20
}

const TRANSFER: usize = 200_000;

// spec: MWIR#first-packets
#[tokio::test(start_paused = true)]
async fn processes_at_one_address_pass_on_what_is_for_each_other() {
    let mesh = Mesh::new(&[HOST_SIGNER; 2]);
    let other_mesh = mesh.beside(11..13);
    let mut turn = 0;
    // Whoever is behind 10.0.0.2 opens connections with the first, and what
    // follows goes to either.
    let sharer = move |datagram: &Datagram| {
        turn += 1;
        match is_opening(datagram) {
            true => usize::from(datagram.from != address(2)),
            false => turn % 2,
        }
    };
    let [(first, for_second), (second, for_first)] = processes(&mesh.network, sharer);
    let counts = [
        hands_over(for_second, &second),
        hands_over(for_first, &first),
    ];
    let mut one = mesh.add(&first, 1).unwrap();
    let mut eleven = other_mesh.add(&second, 11).unwrap();
    let (mut two, twelve) = (mesh.node(2), other_mesh.node(12));

    two.reach(&one).await.unwrap();
    twelve.reach(&eleven).await.unwrap();
    for (client, server) in [(&two, &mut one), (&twelve, &mut eleven)] {
        server.node.offer(vec![sync()]);
        let (client, target, _) = joined(client, server).await;
        both_ways(client, target, TRANSFER).await;
    }
    for count in &counts {
        assert!(count.load(Ordering::Relaxed) > 100);
    }

    // One that a process opens is answered at the address as well.
    two.node.close().await;
    two = mesh.node(2);
    let outward = one.reach(&two).await.unwrap();
    settle().await;
    assert!(!outward.is_closed());
}

// spec: MWIR#packets
#[tokio::test(start_paused = true)]
async fn what_no_process_gave_out_is_passed_to_nobody() {
    let network = Network::new();
    let [(_first, mut for_second), (second, mut for_first)] = processes(&network, |_| 0);
    let send = |bytes: Vec<u8>| {
        network.send(Datagram {
            from: address(9),
            to: address(SHARED),
            bytes,
        });
    };
    for first in 0..=255 {
        let mut rubbish = vec![0; 100];
        rand::Rng::fill_bytes(&mut rand::rng(), &mut rubbish);
        rubbish[0] = first;
        // The sum in the mark is a byte, and this is one that it never is.
        rubbish[10] = rubbish[1..9]
            .iter()
            .fold(8, |sum, byte| sum.wrapping_add(*byte));
        send(rubbish);
    }
    settle().await;
    assert!(for_second.try_recv().is_err());

    // What is handed over goes no further, though it is for the other again.
    let mut id = [0; 10];
    crate::port::ConnectionIds::make(&Marked(0), &mut id);
    second.take_in(Stray {
        packet: [&[0x40][..], &id, &[0; 50]].concat().into(),
        from: address(9),
        to: None,
        congestion: None,
    });
    settle().await;
    assert!(for_first.try_recv().is_err());
}

// spec: MWIR#first-packets
#[tokio::test(start_paused = true)]
async fn a_port_that_has_stopped_reading_finishes_what_it_has_open() {
    let mesh = Mesh::new(&[HOST_SIGNER; 3]);
    let replaced = Arc::new(AtomicBool::new(false));
    let is_replaced = replaced.clone();
    let [(former, _), (latter, for_former)] = processes(&mesh.network, move |_| {
        usize::from(is_replaced.load(Ordering::Relaxed))
    });
    hands_over(for_former, &former);
    let mut one = mesh.add(&former, 1).unwrap();
    one.node.offer(vec![sync()]);
    let two = mesh.node(2);
    let connection = two.reach(&one).await.unwrap();
    let (client, target, _) = joined(&two, &mut one).await;

    former.stop_reading();
    replaced.store(true, Ordering::Relaxed);
    let mut next = mesh.add(&latter, 1).unwrap();
    both_ways(client, target, TRANSFER).await;
    assert!(!connection.is_closed());

    let three = mesh.node(3);
    three.reach(&next).await.unwrap();
    assert_eq!(next.connected().await.peer(), three.id());
}

#[tokio::test]
async fn connection_ids_of_a_length_that_tells_nothing_are_refused() {
    #[derive(Debug)]
    struct Long(usize);

    impl crate::port::ConnectionIds for Long {
        fn bytes(&self) -> usize {
            self.0
        }

        fn make(&self, _: &mut [u8]) {}

        fn whose(&self, _: &[u8]) -> crate::port::Whose {
            crate::port::Whose::Ours
        }
    }

    let network = Network::new();
    for (bytes, is_taken) in [(7, false), (8, true), (19, true), (20, false)] {
        let config = PortConfig {
            shared: Some(SharedAddress {
                connection_ids: Arc::new(Long(bytes)),
                strays: mpsc::channel(1).0,
            }),
            ..PortConfig::default()
        };
        let opened = Port::open_with(network.socket(address(SHARED)), config);
        assert_eq!(opened.is_ok(), is_taken, "{bytes}");
    }
}
