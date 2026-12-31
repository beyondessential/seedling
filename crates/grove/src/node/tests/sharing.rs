//! Several nodes on one port.

use std::ops::Range;

use super::{
    relaying::floods,
    services::{joined, sync},
    *,
};
use crate::{port::Port, testing::Link};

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
