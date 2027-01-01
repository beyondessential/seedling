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

use super::{Changing, Event, Inner, dial::Lead};
use crate::{
    address::Place,
    beacon::{Beacon, Value},
    id::NodeId,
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
    /// The hosts that this node expects to reach and can't, which could be on a
    /// local network.
    // spec: MCON#beacons
    fn missed_neighbours(&self, connected: &BTreeSet<NodeId>) -> Vec<NodeId> {
        let (reached, mut missed): (Vec<_>, Vec<_>) = self
            .book
            .other_hosts()
            .partition(|node| connected.contains(node));
        if !reached.is_empty() {
            missed.retain(|node| {
                let contact = self.book.contact(*node).filter(|contact| !contact.idle);
                let last = contact.and_then(|contact| contact.addresses.first());
                last.is_some_and(|last| last.local) && !self.book.is_dormant(*node)
            });
        }
        missed
    }

    /// Whether beacons are to be sent for any host, and whether one of those has
    /// gone missing since this was last asked. One that closes each connection
    /// for its version does not count as having gone. `sought` is every host that
    /// beacons have been sent for since it was last reached, or last needed no
    /// reaching.
    pub(super) fn seeks_neighbours(&self, sought: &mut BTreeSet<NodeId>) -> (bool, bool) {
        let connected = self.directly_connected();
        // One that closes each connection has nobody missed anew by going.
        let reaches_any = self
            .book
            .other_hosts()
            .any(|node| connected.contains(&node) && !self.put_off.contains_key(&node));
        sought.retain(|node| {
            let is_idle = self.book.contact(*node).is_some_and(|last| last.idle);
            let is_at_rest = is_idle || self.book.is_dormant(*node);
            !connected.contains(node) && !(reaches_any && is_at_rest)
        });
        let missed = self.missed_neighbours(&connected);
        let mut is_anew = false;
        for node in &missed {
            is_anew |= sought.insert(*node) && !self.put_off.contains_key(node);
        }
        (!missed.is_empty(), is_anew)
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
            let mut sought = BTreeSet::new();
            let mut next = None;
            loop {
                stirred.borrow_and_update();
                let (is_missing, is_anew) =
                    self.changing.lock().unwrap().seeks_neighbours(&mut sought);
                if is_anew {
                    wait = FIRST_WAIT;
                }
                next = match next {
                    _ if !is_missing => None,
                    Some(at) if at <= Instant::now() => {
                        self.send_beacons().await;
                        wait = LAST_WAIT.min(wait * 2);
                        Some(Instant::now() + shortened(wait))
                    }
                    Some(at) if !is_anew => Some(at),
                    at => {
                        let soon = Instant::now() + shortened(wait);
                        Some(at.map_or(soon, |at| at.min(soon)))
                    }
                };
                tokio::select! {
                    changed = networks.changed() => match changed {
                        Ok(()) => break,
                        Err(_) => return,
                    },
                    changed = stirred.changed() => if changed.is_err() {
                        return;
                    },
                    () = tokio::time::sleep_until(next.unwrap_or_else(Instant::now)),
                        if next.is_some() => {}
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
                    self.spawn(self.clone().follow_answer(arrived.from, secret));
                }
            }
        }
    }

    // spec: MWIR#beacon-answers
    async fn follow_answer(self: Arc<Self>, address: SocketAddr, secret: StealthSecret) {
        let leads = [Lead::found(Place::Address(address))];
        match self.dial(&[secret], None, &leads).await {
            Ok(connection) => self.tell(Event::Connected(connection)).await,
            Err(error) => debug!(%address, "could not reach whoever answered a beacon: {error}"),
        }
        self.called.lock().unwrap().following.remove(&address);
    }

    fn is_connected_to(&self, address: SocketAddr) -> bool {
        let changing = self.changing.lock().unwrap();
        let mut connections = changing.connections.values();
        connections.any(|connection| {
            !connection.is_closed() && connection.remote_address() == Some(address)
        })
    }

    /// Whether an address is on one of this node's local networks.
    pub(super) fn is_local(&self, address: SocketAddr) -> bool {
        let networks = self.networks.borrow();
        networks.iter().any(|own| own.is_beside(address))
    }
}
