//! Finding nodes of the mesh on the local networks this one is on.

use std::{
    collections::BTreeSet,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6},
    sync::Arc,
    time::Duration,
};

use rand::RngExt;
use tokio::time::Instant;
use tracing::debug;

use super::{Changing, Event, Inner};
use crate::{
    address::Place,
    beacon::{Beacon, Value},
    secret::StealthSecret,
    transport::Arrived,
};

/// How long to wait after one beacon before the next, at first and at most.
// spec: MWIR#beacon-sending
const FIRST_WAIT: Duration = Duration::from_secs(5);
const LAST_WAIT: Duration = Duration::from_secs(60 * 60);

/// How long a beacon can be answered for.
// spec: MWIR#beacon-answers
const ANSWERED_WITHIN: Duration = Duration::from_secs(10);

/// The address of every node on an IPv6 link.
const ALL_NODES: Ipv6Addr = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 1);

/// The beacons lately sent, and where this node is connecting to because of an
/// answer.
#[derive(Default)]
pub(super) struct Called {
    sent: Vec<(Value, Instant)>,
    following: BTreeSet<SocketAddr>,
}

impl Called {
    /// Whether `value` is of a beacon that this node has just sent.
    fn sent(&mut self, value: Value) -> bool {
        self.sent.retain(|(_, at)| at.elapsed() < ANSWERED_WITHIN);
        self.sent.iter().any(|(sent, _)| *sent == value)
    }
}

/// `wait`, or up to half less.
pub(super) fn shortened(wait: Duration) -> Duration {
    wait.mul_f64(rand::rng().random_range(0.5..=1.0))
}

impl Changing {
    /// Whether a host that this node expects to reach is out of reach, and could
    /// be on a local network.
    // spec: MCON#beacons
    fn misses_a_neighbour(&self) -> bool {
        let connected = self.connected();
        let mut hosts = self
            .book
            .others()
            .filter(|(_, node_type)| node_type.host)
            .map(|(node, _)| node)
            .peekable();
        let any = hosts.peek().is_some();
        let mut reaches_none = any;
        let mut misses_one = false;
        for node in hosts {
            if connected.contains(&node) {
                reaches_none = false;
                continue;
            }
            let contact = self.book.contact(node);
            misses_one |= !self.book.is_dormant(node)
                && contact.is_some_and(|contact| {
                    let last = contact.addresses.first();
                    !contact.idle && last.is_some_and(|last| last.local)
                });
        }
        reaches_none || misses_one
    }
}

impl Inner {
    /// Send beacons when there's a reason to, and at no other time.
    // spec: MCON#beacons
    // spec: MWIR#beacon-sending
    pub(super) async fn call_out(self: Arc<Self>) {
        let mut stirred = self.stirred.subscribe();
        let mut networks = self.networks.subscribe();
        loop {
            // Once as the node starts, and again as its network changes.
            networks.borrow_and_update();
            self.send_beacons().await;
            let mut wait = FIRST_WAIT;
            loop {
                stirred.borrow_and_update();
                let missing = self.changing.lock().unwrap().misses_a_neighbour();
                if !missing {
                    wait = FIRST_WAIT;
                    tokio::select! {
                        changed = networks.changed() => match changed {
                            Ok(()) => break,
                            Err(_) => return,
                        },
                        changed = stirred.changed() => match changed {
                            Ok(()) => continue,
                            Err(_) => return,
                        },
                    }
                }
                tokio::select! {
                    changed = networks.changed() => match changed {
                        Ok(()) => break,
                        Err(_) => return,
                    },
                    () = tokio::time::sleep(shortened(wait)) => {}
                }
                // It may have come back meanwhile.
                if self.changing.lock().unwrap().misses_a_neighbour() {
                    self.send_beacons().await;
                    wait = LAST_WAIT.min(wait * 2);
                }
            }
        }
    }

    /// Send one beacon on each local network, under each secret of the mesh.
    async fn send_beacons(&self) {
        let secrets: Vec<_> = {
            let changing = self.changing.lock().unwrap();
            if changing.is_alone() {
                return;
            }
            let secrets = changing.book.secrets().iter();
            secrets.map(|held| held.secret.clone()).collect()
        };
        let Ok(port) = self.transport.local_addr().map(|own| own.port()) else {
            return;
        };
        let networks = self.networks.borrow().clone();
        // Which address of the interface a beacon comes from makes no difference
        // to IPv6, which has one of its own for each.
        let links: BTreeSet<_> = networks
            .iter()
            .filter(|own| own.ip.is_ipv6())
            .map(|own| own.interface)
            .collect();
        let over_v6 = links.into_iter().map(|interface| {
            let to = SocketAddrV6::new(ALL_NODES, port, 0, interface);
            (SocketAddr::from(to), None)
        });
        let over_v4 = networks
            .iter()
            .filter(|own| own.ip.is_ipv4())
            .map(|own| (SocketAddr::from((Ipv4Addr::BROADCAST, port)), Some(own.ip)));
        for (to, from) in over_v4.chain(over_v6) {
            for secret in &secrets {
                let (beacon, value) = Beacon::call();
                self.called
                    .lock()
                    .unwrap()
                    .sent
                    .push((value, Instant::now()));
                let sent = self
                    .transport
                    .send_beacon(to, from, &beacon.seal(secret))
                    .await;
                if let Err(error) = sent {
                    debug!(%to, ?from, "could not send a beacon: {error}");
                }
            }
        }
    }

    /// Answer the beacons of other nodes, and follow the answers to this one's.
    pub(super) async fn hear_beacons(self: Arc<Self>) {
        while let Some(arrived) = self.transport.next_beacon().await {
            self.hear_beacon(arrived).await;
        }
    }

    // spec: MWIR#beacon-answers
    async fn hear_beacon(self: &Arc<Self>, arrived: Arrived) {
        let is_near = {
            let networks = self.networks.borrow();
            let mut on_it = networks.iter().filter(|own| {
                let interface = arrived.interface;
                interface.is_none_or(|interface| interface == own.interface)
            });
            on_it.any(|own| own.is_beside(arrived.from))
        };
        if !is_near {
            return;
        }
        let opened = {
            let changing = self.changing.lock().unwrap();
            // spec: MCON#beacons
            if changing.is_alone() {
                return;
            }
            let mut secrets = changing.book.secrets().iter();
            secrets.find_map(|held| {
                let beacon = Beacon::open(&held.secret, &arrived.sealed)?;
                Some((held.secret.clone(), beacon))
            })
        };
        let Some((secret, beacon)) = opened else {
            return;
        };
        match beacon {
            Beacon::Call(value) => {
                if self.called.lock().unwrap().sent(value) {
                    return;
                }
                let answer = Beacon::Answer(value).seal(&secret);
                let sent = self.transport.send_beacon(arrived.from, None, &answer);
                if let Err(error) = sent.await {
                    debug!(to = %arrived.from, "could not answer a beacon: {error}");
                }
            }
            Beacon::Answer(value) => {
                if self.is_connected_to(arrived.from) {
                    return;
                }
                let called = &mut *self.called.lock().unwrap();
                if called.sent(value) && called.following.insert(arrived.from) {
                    tokio::spawn(self.clone().follow_answer(arrived.from, secret));
                }
            }
        }
    }

    // spec: MWIR#beacon-answers
    async fn follow_answer(self: Arc<Self>, address: SocketAddr, secret: StealthSecret) {
        let places = [Place::Address(address)];
        match self.dial(&[secret], None, &places).await {
            Ok(connection) => self.tell(Event::Connected(connection)).await,
            Err(error) => debug!(%address, "could not reach whoever answered a beacon: {error}"),
        }
        self.called.lock().unwrap().following.remove(&address);
    }

    fn is_connected_to(&self, address: SocketAddr) -> bool {
        let changing = self.changing.lock().unwrap();
        let mut connections = changing.connections.values();
        connections
            .any(|connection| !connection.is_closed() && connection.remote_address() == address)
    }

    /// Whether an address is on one of this node's local networks.
    pub(super) fn is_local(&self, address: SocketAddr) -> bool {
        let networks = self.networks.borrow();
        networks.iter().any(|own| own.is_beside(address))
    }
}
