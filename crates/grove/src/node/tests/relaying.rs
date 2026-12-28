//! Reaching nodes through others, and carrying traffic for them.

use super::*;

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

impl Mesh {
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

    async fn until(&self, what: &str, is_so: impl Fn(&Self) -> bool) {
        let begun = Instant::now();
        while !is_so(self) {
            assert!(begun.elapsed() < Duration::from_secs(120), "{what}");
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
