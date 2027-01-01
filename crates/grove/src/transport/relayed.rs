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

use super::door::Seat;
use crate::{
    address::{MESH_PORT, MESH_PREFIX},
    beacon::QUIC_BIT,
    service::Datagram,
};

/// How many packets wait to be read, over all the paths of one node together.
/// What is past that is lost, as it would be at a socket.
const MAX_WAITING: usize = 1024;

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
    /// Whether the hop has room for a packet as long as this, which goes by
    /// what its connection has found to get through.
    pub(crate) fn fits(&self, len: usize) -> bool {
        let ahead = Datagram::Relayed(self.number, &[]).encode().len();
        let fits = self.quic.max_datagram_size();
        fits.is_some_and(|size| ahead + len <= size)
    }

    /// Send a packet on, and say whether it fitted and has gone.
    // spec: MWIR#relayed-packets
    pub(crate) fn send(&self, packet: &[u8]) -> bool {
        let datagram = Datagram::Relayed(self.number, packet).encode();
        self.fits(packet.len()) && self.quic.send_datagram(datagram.into()).is_ok()
    }
}

#[derive(Debug, Default)]
struct State {
    given: u64,
    hops: HashMap<SocketAddr, (Seat, Hop)>,
    arrived: HashMap<Seat, VecDeque<(SocketAddr, Bytes)>>,
    /// The nodes with something waiting, the one whose turn it is first.
    turns: VecDeque<Seat>,
    reader: Option<Waker>,
}

impl State {
    fn forget_arrived(&mut self, seat: Seat) {
        self.arrived.remove(&seat);
        self.turns.retain(|other| *other != seat);
    }
}

/// The paths through relays that end at a port, each of which belongs to one of
/// the nodes there.
#[derive(Debug)]
pub(super) struct Paths {
    is_ipv6: bool,
    state: Mutex<State>,
}

/// The paths through relays that end at one node.
#[derive(Clone, Debug)]
pub(crate) struct RelayedPaths {
    pub(super) paths: Arc<Paths>,
    pub(super) seat: Seat,
}

impl RelayedPaths {
    /// Give a path an address, which no other has while this process runs.
    pub(crate) fn open(&self, hop: Hop) -> SocketAddr {
        let mut state = self.paths.state.lock().unwrap();
        state.given += 1;
        let address = self.paths.address(state.given);
        state.hops.insert(address, (self.seat, hop));
        address
    }

    pub(crate) fn close(&self, address: SocketAddr) {
        let mut state = self.paths.state.lock().unwrap();
        state.hops.remove(&address);
        let Some(arrived) = state.arrived.get_mut(&self.seat) else {
            return;
        };
        arrived.retain(|(from, _)| *from != address);
        if arrived.is_empty() {
            state.forget_arrived(self.seat);
        }
    }

    /// Close every path of this node.
    pub(super) fn close_all(&self) {
        let mut state = self.paths.state.lock().unwrap();
        state.hops.retain(|_, (seat, _)| *seat != self.seat);
        state.forget_arrived(self.seat);
    }

    /// Where to send what is for the end of a path, if it is one of this node's.
    pub(super) fn hop(&self, address: SocketAddr) -> Option<Hop> {
        let state = self.paths.state.lock().unwrap();
        let (seat, hop) = state.hops.get(&address)?;
        (*seat == self.seat).then(|| hop.clone())
    }

    /// Take in a packet that came to the end of a path.
    // spec: MWIR#relayed-packets
    pub(crate) fn arrived(&self, address: SocketAddr, packet: Bytes) {
        if !is_carried(&packet) {
            return;
        }
        let state = &mut *self.paths.state.lock().unwrap();
        let whose = state.hops.get(&address).map(|(seat, _)| *seat);
        if whose != Some(self.seat) {
            return;
        }
        let arrived = state.arrived.entry(self.seat).or_default();
        if arrived.len() >= MAX_WAITING {
            return;
        }
        if arrived.is_empty() {
            state.turns.push_back(self.seat);
        }
        arrived.push_back((address, packet));
        if let Some(reader) = state.reader.take() {
            reader.wake();
        }
    }
}

/// A packet that came to the end of a path, and the node whose path it is.
pub(super) struct Relayed {
    pub(super) seat: Seat,
    pub(super) from: SocketAddr,
    pub(super) packet: Bytes,
}

impl Paths {
    pub(super) fn new(is_ipv6: bool) -> Self {
        Self {
            is_ipv6,
            state: Mutex::default(),
        }
    }

    /// The node whose path has this address.
    pub(super) fn seat_of(&self, address: SocketAddr) -> Option<Seat> {
        let state = self.state.lock().unwrap();
        state.hops.get(&address).map(|(seat, _)| *seat)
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

    /// The next packet to be read, of each node with any in turn.
    pub(super) fn poll_next(&self, cx: &mut Context<'_>) -> Poll<Relayed> {
        let state = &mut *self.state.lock().unwrap();
        while let Some(seat) = state.turns.pop_front() {
            let Some(waiting) = state.arrived.get_mut(&seat) else {
                continue;
            };
            let next = waiting.pop_front();
            if waiting.is_empty() {
                state.arrived.remove(&seat);
            } else {
                state.turns.push_back(seat);
            }
            if let Some((from, packet)) = next {
                return Poll::Ready(Relayed { seat, from, packet });
            }
        }
        state.reader = Some(cx.waker().clone());
        Poll::Pending
    }
}

/// Whether a packet can be for a connection, and isn't a beacon.
// spec: MWIR#relayed-packets
pub(super) fn is_carried(packet: &[u8]) -> bool {
    packet.first().is_some_and(|first| first & QUIC_BIT != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_of_paths_are_told_apart_from_any_that_a_node_has() {
        for is_ipv6 in [true, false] {
            let paths = Paths::new(is_ipv6);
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
