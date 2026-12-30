//! Paths through relays, as `noq` sees them.
//!
//! Each has an address of its own, which means nothing outside this process.
//! The socket sends what is for such an address as packets on a stream's hop
//! with the first relay, and `noq` never knows the difference.

use std::{
    collections::{HashMap, VecDeque},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
};

use bytes::Bytes;

use crate::{
    address::{MESH_PORT, MESH_PREFIX},
    beacon::QUIC_BIT,
    service::Datagram,
};

/// How many packets wait to be read, over all paths together. What is past that
/// is lost, as it would be at a socket.
const MAX_WAITING: usize = 4096;

/// What a hop has to have room for, to carry a packet of 1,200 bytes with its
/// kind and the number of its path ahead of it.
// spec: MWIR#paths-through-relays
pub(crate) const HOP_ROOM: usize = 1_200 + 9;

/// Whether an address is of a path through relays.
///
/// Those over IPv6 are in the range of the mesh's own addresses, and those over
/// IPv4 in one that no machine can have. No node announces either.
pub(crate) fn is_relayed(address: SocketAddr) -> bool {
    match address.ip().to_canonical() {
        IpAddr::V4(ip) => ip.octets()[0] >= 240 && !ip.is_broadcast(),
        IpAddr::V6(ip) => ip.octets().starts_with(&MESH_PREFIX),
    }
}

/// One hop of a path: a connection with the node at the other end of it, and
/// the number the path has there.
#[derive(Clone, Debug)]
pub(crate) struct Hop {
    pub(crate) quic: noq::Connection,
    pub(crate) number: u64,
}

impl Hop {
    /// Send a packet on, and say whether it fitted and has gone.
    // spec: MWIR#relayed-packets
    pub(crate) fn send(&self, packet: &[u8]) -> bool {
        let datagram = Datagram::Relayed(self.number, packet).encode();
        let fits = self.quic.max_datagram_size();
        fits.is_some_and(|size| datagram.len() <= size)
            && self.quic.send_datagram(datagram.into()).is_ok()
    }
}

#[derive(Debug, Default)]
struct State {
    given: u64,
    hops: HashMap<SocketAddr, Hop>,
    arrived: VecDeque<(SocketAddr, Bytes)>,
    reader: Option<Waker>,
}

/// The paths through relays that end at this node.
#[derive(Clone, Debug)]
pub(crate) struct RelayedPaths {
    is_ipv6: bool,
    state: Arc<Mutex<State>>,
}

impl RelayedPaths {
    pub(super) fn new(is_ipv6: bool) -> Self {
        Self {
            is_ipv6,
            state: Arc::default(),
        }
    }

    /// Give a path an address, which no other has while this process runs.
    pub(crate) fn open(&self, hop: Hop) -> SocketAddr {
        let mut state = self.state.lock().unwrap();
        state.given += 1;
        let address = self.address(state.given);
        state.hops.insert(address, hop);
        address
    }

    fn address(&self, nth: u64) -> SocketAddr {
        if self.is_ipv6 {
            let mut bytes = [0; 16];
            bytes[..8].copy_from_slice(&MESH_PREFIX);
            bytes[8..].copy_from_slice(&nth.to_be_bytes());
            return (Ipv6Addr::from(bytes), MESH_PORT).into();
        }
        // `noq` takes no IPv6 address over an IPv4 socket. The port counts too,
        // and is never zero.
        const PORTS: u64 = u16::MAX as u64;
        let [.., b, c, d] = (nth / PORTS).to_be_bytes();
        let port = (nth % PORTS) as u16 + 1;
        (Ipv4Addr::new(240, b, c, d), port).into()
    }

    pub(crate) fn close(&self, address: SocketAddr) {
        let mut state = self.state.lock().unwrap();
        state.hops.remove(&address);
        state.arrived.retain(|(from, _)| *from != address);
    }

    pub(super) fn hop(&self, address: SocketAddr) -> Option<Hop> {
        self.state.lock().unwrap().hops.get(&address).cloned()
    }

    /// Take in a packet that came to the end of a path.
    // spec: MWIR#relayed-packets
    pub(crate) fn arrived(&self, address: SocketAddr, packet: Bytes) {
        if !is_carried(&packet) {
            return;
        }
        let mut state = self.state.lock().unwrap();
        if state.arrived.len() < MAX_WAITING && state.hops.contains_key(&address) {
            state.arrived.push_back((address, packet));
            if let Some(reader) = state.reader.take() {
                reader.wake();
            }
        }
    }

    pub(super) fn poll_next(&self, cx: &mut Context<'_>) -> Poll<(SocketAddr, Bytes)> {
        let mut state = self.state.lock().unwrap();
        match state.arrived.pop_front() {
            Some(arrived) => Poll::Ready(arrived),
            None => {
                state.reader = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

/// Whether a packet is one that a relay carries.
// spec: MWIR#relayed-packets
pub(crate) fn is_carried(packet: &[u8]) -> bool {
    packet.first().is_some_and(|first| first & QUIC_BIT != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_of_paths_are_told_apart_from_any_that_a_node_has() {
        for is_ipv6 in [true, false] {
            let paths = RelayedPaths::new(is_ipv6);
            let given: Vec<_> = [1, 2, 65_534, 65_535, 65_536, 1 << 30]
                .into_iter()
                .map(|nth| paths.address(nth))
                .collect();
            for (at, address) in given.iter().enumerate() {
                assert!(is_relayed(*address) && address.port() != 0, "{address}");
                assert_eq!(address.is_ipv6(), is_ipv6);
                assert!(!given[..at].contains(address), "{address} twice");
            }
        }
        for other in ["10.0.0.1:1", "[fd00::1]:1", "[::ffff:10.0.0.1]:1"] {
            assert!(!is_relayed(other.parse().unwrap()), "{other}");
        }
    }
}
