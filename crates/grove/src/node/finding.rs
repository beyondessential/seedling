//! Keeping a connection open with every other host of the mesh.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    net::{IpAddr, SocketAddr},
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use futures_util::StreamExt;
use rand::RngExt;
use tokio::{task::JoinSet, time::Instant};
use tracing::{debug, error};

use super::{
    Changing, ConnectError, Event, Inner, Node,
    beacons::shortened,
    connection::End,
    dial::{Lead, alone_for},
    lookup::LeadsBy,
};
use crate::{
    address::{Excluded, LocalAddress, MESH_PORT, Place, can_be_announced, canonical},
    book::ConnectionNumber,
    id::NodeId,
    node::Connection,
    transport::is_relayed,
};

/// How long to wait after failing to reach a node, at first and at most.
const FIRST_WAIT: Duration = Duration::from_secs(1);
const LAST_WAIT: Duration = Duration::from_secs(5 * 60);

/// How long to leave a node alone that has just refused this one.
const AFTER_REFUSAL: Duration = Duration::from_secs(60);

/// How often to try a node that nobody has heard from for long. Two servers cut
/// off from each other are each dormant to the other.
// spec: MTRU#dormant-node
const DORMANT_WAIT: Duration = Duration::from_secs(60 * 60);

/// How long to go without reaching any host before trying the address of each
/// host there has ever been for whoever is there now.
const ANYBODY_AFTER: Duration = Duration::from_secs(30);

/// The most to wait before connecting again to a node that asked for it.
// spec: MWIR#closing-connections
const AGAIN_WITHIN: Duration = Duration::from_secs(5);

/// How long two connections with one node are both left open, so that whatever
/// was on its way over either has arrived.
const BOTH_FOR: Duration = Duration::from_secs(30);

/// How long to gather the nodes that could not be reached, so that those of
/// attempts that fail together are noted at once.
const GATHERED_FOR: Duration = Duration::from_millis(100);

/// How long a silence is remembered for once nothing more is tried there.
const SILENCE_KEPT: Duration = Duration::from_secs(2 * 60 * 60);

/// An address where nothing answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unanswered {
    pub node: NodeId,
    pub address: SocketAddr,
    /// How long this node has been trying it for.
    pub lasting: Duration,
}

/// Every address where nothing answered, since when, and when last tried.
#[derive(Default)]
pub(super) struct Silences(HashMap<SocketAddr, (Instant, Instant)>);

impl Silences {
    fn note(&mut self, address: SocketAddr) {
        let now = Instant::now();
        self.0.retain(|_, (_, last)| last.elapsed() < SILENCE_KEPT);
        self.0.entry(address).or_insert((now, now)).1 = now;
    }

    pub(super) fn break_at(&mut self, address: SocketAddr) {
        self.0.remove(&address);
    }
}

/// When to try again, and how long that was put off for.
struct Seek {
    at: Instant,
    wait: Duration,
    trying: bool,
}

impl Seek {
    fn after(delay: Duration) -> Self {
        Self {
            at: Instant::now() + delay,
            wait: FIRST_WAIT,
            trying: false,
        }
    }

    fn is_due(&self) -> bool {
        !self.trying && self.at <= Instant::now()
    }

    /// Begin again as though it had only now gone out of reach.
    fn hurry(&mut self) {
        self.wait = FIRST_WAIT;
        self.at = Instant::now();
    }

    fn put_off(&mut self, most: Duration) {
        self.trying = false;
        self.at = Instant::now() + shortened(self.wait);
        self.wait = most.min(self.wait * 2);
    }
}

/// How long to leave a node alone that closes each connection for the version
/// that this one runs.
// spec: MWIR#closing-connections
pub(super) struct PutOff {
    wait: Duration,
    until: Instant,
}

/// What a node is looking for.
#[derive(Default)]
struct Search {
    hosts: BTreeMap<NodeId, Seek>,
    /// For the hosts that there is no connection with, through relays.
    relayed: BTreeMap<NodeId, Seek>,
    /// For whoever is now where some host has been.
    anybody: Option<Seek>,
}

enum Target {
    Host(NodeId),
    ThroughRelays(NodeId),
    Anybody,
}

/// Begin every search again, as though each node had only now gone out of
/// reach.
fn hurry_all(search: &mut Search) {
    let seeks = search.hosts.values_mut().chain(&mut search.anybody);
    seeks.for_each(Seek::hurry);
}

impl Node {
    /// Take in a change to the addresses of this machine and the local networks
    /// it's on. Every connection that still works is kept. The same networks as
    /// before are no change.
    ///
    /// Where the node shares a [port](crate::port::Port) with others, the port
    /// has to be [told as well](crate::port::Port::network_changed), once for
    /// all of them.
    // spec: MPRC#network-changes
    pub fn network_changed(&self, networks: Vec<LocalAddress>) {
        let is_changed = self.inner.networks.send_if_modified(|now| {
            let is_changed = *now != networks;
            *now = networks;
            is_changed
        });
        if !is_changed {
            return;
        }
        let is_near_any = !self.inner.networks.borrow().is_empty();
        self.inner.transport.hear_beacons(is_near_any);
        if let Some(port) = &self.running.port {
            port.network_changed();
        }
    }

    /// Try these places as well for each node, in place of any given before.
    // spec: MCON#finding-peers
    pub fn try_also(&self, places: BTreeMap<NodeId, Vec<Place>>) {
        {
            let changing = &mut *self.inner.changing.lock().unwrap();
            if changing.given == places {
                return;
            }
            let changed = places
                .iter()
                .filter(|(node, now)| changing.given.get(node) != Some(now));
            changing.given_anew.extend(changed.map(|(node, _)| *node));
            changing.given = places;
        }
        self.inner.stir();
    }

    /// The addresses that a host announces as its own, isn't known by any name
    /// for, and has not answered at since this node began to try them. A host
    /// that is connected directly, or dormant, has none.
    // spec: MCON#blocked-port
    pub fn unanswered(&self) -> Vec<Unanswered> {
        let changing = self.inner.changing.lock().unwrap();
        let connected = changing.directly_connected();
        let silences = self.inner.silences.lock().unwrap();
        let book = &changing.book;
        book.other_hosts()
            .filter(|node| !connected.contains(node) && !book.is_dormant(*node))
            .filter_map(|node| Some((node, book.announced(node)?)))
            .flat_map(|(node, said)| said.addresses.iter().map(move |address| (node, *address)))
            .filter_map(|(node, address)| {
                let (since, last) = silences.0.get(&address)?;
                Some(Unanswered {
                    node,
                    address,
                    lasting: *last - *since,
                })
            })
            .collect()
    }
}

/// Where a connection comes among those between the same two nodes, the first
/// being the one that both ends begin everything on.
// spec: MWIR#connections-over-several-paths
fn place_in_order(connection: &Connection) -> impl Ord + use<> {
    (
        // Ahead of everything else, since a peer that was killed is still
        // connected directly as far as this end can tell.
        std::cmp::Reverse(connection.counters()),
        !connection.is_direct(),
        connection.opener(),
        std::cmp::Reverse(connection.opened()),
    )
}

/// Whether both ends are sure to put `first` ahead of `other`. Of two that one
/// end opened at nearly the same moment, only that end knows which came last.
///
/// Counters that differ don't make it sure. Where one of several processes of a
/// node has raised the counter, each knows only its own connections, and the one
/// this node would do without is the only one that another process has.
fn is_sure(first: &Connection, other: &Connection) -> bool {
    first.is_opener() || first.is_direct() != other.is_direct() || first.opener() != other.opener()
}

impl Changing {
    /// Every connection now open with a node that is trusted.
    pub(super) fn live(&self) -> impl Iterator<Item = &Connection> {
        let connections = self.connections.values();
        connections.filter(|connection| connection.is_trusted() && !connection.is_closed())
    }

    /// Every node that this one has a connection open with.
    pub(super) fn connected(&self) -> BTreeSet<NodeId> {
        self.live().map(Connection::peer).collect()
    }

    /// Every node that this one has a connection open with that goes through no
    /// relay.
    pub(super) fn directly_connected(&self) -> BTreeSet<NodeId> {
        let live = self.live().filter(|connection| connection.is_direct());
        live.map(Connection::peer).collect()
    }

    /// The connection with a node to begin everything on, of those that `may` be
    /// used: one of this node's primary identity where there is one, and then
    /// the first by the order that both ends go by.
    pub(super) fn first_with(
        &self,
        node: NodeId,
        may: impl Fn(&Connection) -> bool,
    ) -> Option<&Connection> {
        self.live()
            .filter(|connection| connection.peer() == node && may(connection))
            .min_by_key(|connection| self.place(connection))
    }

    /// Where a connection comes among all of those with the same peer. The order
    /// that both ends go by says nothing of two that are with different
    /// identities of this node, whose counters have nothing to do with one
    /// another.
    fn place(&self, connection: &Connection) -> impl Ord + use<> {
        let is_other = connection.local() != self.primary().node_id();
        (is_other, place_in_order(connection))
    }

    /// Everywhere a node could be.
    // spec: MCON#finding-peers
    pub(super) fn places_of(&self, node: NodeId) -> Vec<Lead> {
        let reached = self.book.contact(node).into_iter();
        let reached = reached.flat_map(|contact| &contact.addresses);
        let said = self.book.announced(node).into_iter();
        let announced = said.clone().flat_map(|said| &said.addresses);
        let learned = said.clone().flat_map(|said| &said.learned);
        let names = said.flat_map(|said| &said.names).cloned();
        // A node is still reached where it was last reached, which can be an
        // address it could not announce, such as a link-local one a beacon
        // found it at.
        let reached = reached
            .map(|reached| reached.address)
            .filter(|address| !is_relayed(*address));
        // spec: MWIR#announcements
        let said = announced.chain(learned).copied();
        let said = said.filter(|address| can_be_announced(canonical(*address).ip()));
        let found = reached
            .chain(said)
            .map(Place::Address)
            .chain(names.map(Place::Name))
            .map(Lead::found);
        let given = self.given.get(&node).into_iter().flatten().cloned();
        let given = given.map(|place| Lead { place, given: true });
        // One that was also given is tried as such.
        let mut seen = BTreeSet::new();
        given
            .chain(found)
            .filter(|lead| seen.insert(lead.place.clone()))
            .collect()
    }

    /// The connections that others with the same nodes make needless, and when
    /// to look again.
    // spec: MWIR#connections-over-several-paths
    // spec: MCON#open-connections
    fn needless(&self) -> (Vec<Connection>, Option<Instant>) {
        let mut open: BTreeMap<_, Vec<&Connection>> = BTreeMap::new();
        for connection in self.live() {
            open.entry(connection.ends()).or_default().push(connection);
        }
        let mut needless = Vec::new();
        let mut again = None;
        for mut open in open.into_values().filter(|open| open.len() > 1) {
            open.sort_by_key(|connection| place_in_order(connection));
            let newest = open.iter().map(|connection| connection.opened()).max();
            let settled = newest.expect("there are several") + BOTH_FOR;
            if settled <= Instant::now() {
                let first = open[0];
                // One that carries an app's connection or a path is in use, and
                // is looked at again once it carries none.
                let unused = open[1..].iter().filter(|other| {
                    other.carries().load(Ordering::Relaxed) == 0 && is_sure(first, other)
                });
                needless.extend(unused.copied().cloned());
            } else {
                again = Some(again.map_or(settled, |again: Instant| again.min(settled)));
            }
        }
        (needless, again)
    }

    /// The connection to do without where one more with the same peer makes too
    /// many, which is never the one that was just opened.
    fn least_wanted(&self, opened: &Connection, most: usize) -> Option<Connection> {
        let others: Vec<_> = self
            .connections
            .values()
            .filter(|other| other.peer() == opened.peer() && !other.is_closed())
            .filter(|other| other.number() != opened.number())
            .collect();
        let past = others.len() >= most;
        let order = |other: &&&Connection| {
            let unused = other.carries().load(Ordering::Relaxed) == 0;
            (unused, self.place(other))
        };
        let last = past.then(|| others.iter().max_by_key(order))?;
        last.copied().cloned()
    }

    /// Begin the search again for each node with an address that was left out
    /// for an interface that is excluded no longer. Containers that come and go
    /// change what is excluded all the time, so every other search goes on as it
    /// was.
    // spec: MPRC#excluded-interfaces
    fn hurry_left_out(&self, search: &mut Search, excluded: &Excluded) {
        let is_freed = |by: &u32| !excluded.interfaces.contains(by);
        let freed = self.left_out.iter();
        for (node, _) in freed.filter(|(_, left_out)| left_out.values().any(is_freed)) {
            let seeks = search.hosts.get_mut(node).into_iter();
            seeks.chain(&mut search.anybody).for_each(Seek::hurry);
        }
    }

    /// Have the wait before connecting again to a node grow with each connection
    /// in a row that it closes for the version that this one runs, as it does
    /// where the node can't be reached. One that lasts for longer than any wait,
    /// or that ends in another way and was the last, has it begin again.
    // spec: MWIR#closing-connections
    pub(super) fn put_off_after(&mut self, connection: &Connection, end: End, is_last: bool) {
        let (node, is_of_versions) = (connection.peer(), end == End::Incompatible);
        if connection.opened().elapsed() > LAST_WAIT || (is_last && !is_of_versions) {
            self.put_off.remove(&node);
        }
        if is_of_versions && connection.is_trusted() {
            let before = self.put_off.get(&node);
            let wait = before.map_or(FIRST_WAIT, |before| LAST_WAIT.min(before.wait * 2));
            let until = Instant::now() + shortened(wait);
            self.put_off.insert(node, PutOff { wait, until });
        }
    }

    /// How much longer a node is put off for, if it is.
    fn put_off_for(&self, node: NodeId) -> Option<Duration> {
        let until = self.put_off.get(&node)?.until;
        let left = until.saturating_duration_since(Instant::now());
        (!left.is_zero()).then_some(left)
    }

    /// How long to wait before connecting to a node, going by how the last
    /// connection with it ended.
    fn delay_for(&mut self, node: NodeId) -> Duration {
        match self.ended.remove(&node) {
            Some(End::Again) => rand::rng().random_range(Duration::ZERO..=AGAIN_WITHIN),
            Some(End::Refused) => shortened(AFTER_REFUSAL),
            // Two hosts that start or lose each other at the same moment would
            // otherwise often connect twice.
            _ => {
                let soon = rand::rng().random_range(Duration::ZERO..=FIRST_WAIT);
                self.put_off_for(node).unwrap_or(soon)
            }
        }
    }
}

impl Inner {
    /// Keep any one peer from having too many of this node's connections.
    pub(super) fn close_past_limit(&self, opened: &Connection) {
        let most = self.limits.connections_each;
        let last = self.changing.lock().unwrap().least_wanted(opened, most);
        if let Some(last) = last {
            debug!(peer = %last.peer(), "closed one of too many connections");
            last.close();
        }
    }

    /// Have whatever depends on who is within reach look again.
    pub(super) fn stir(&self) {
        self.stirred.send_replace(());
    }

    /// Keep a connection open with every trusted host that isn't dormant, and
    /// try the others from time to time.
    // spec: MCON#open-connections
    pub(super) async fn find_hosts(self: Arc<Self>) {
        let mut stirred = self.stirred.subscribe();
        let mut networks = self.networks.subscribe();
        let mut excluded = self.excluded.subscribe();
        let mut known = self.relaying.known.subscribe();
        let mut search = Search::default();
        let mut tries = JoinSet::new();
        loop {
            stirred.borrow_and_update();
            known.borrow_and_update();
            let next = self.look(&mut search, &mut tries);
            tokio::select! {
                () = tokio::time::sleep_until(next) => {}
                changed = stirred.changed() => if changed.is_err() {
                    return;
                },
                changed = known.changed() => if changed.is_err() {
                    return;
                },
                // Whatever is being tried goes on, and is tried again straight
                // after.
                changed = networks.changed() => match changed {
                    Ok(()) => hurry_all(&mut search),
                    Err(_) => return,
                },
                // spec: MPRC#excluded-interfaces
                changed = excluded.changed() => match changed {
                    Ok(()) => {
                        let now = self.excluded.borrow().clone();
                        let changing = self.changing.lock().unwrap();
                        changing.hurry_left_out(&mut search, &now);
                    }
                    Err(_) => return,
                },
                Some(tried) = tries.join_next() => match tried {
                    Ok((target, reached)) => self.tried(&mut search, target, reached),
                    Err(error) => debug!("an attempt to find a host did not finish: {error}"),
                },
            }
        }
    }

    /// Start what is due, and say when more could be.
    fn look(
        self: &Arc<Self>,
        search: &mut Search,
        tries: &mut JoinSet<(Target, Result<Connection, ConnectError>)>,
    ) -> Instant {
        let mut changing = self.changing.lock().unwrap();
        let (needless, mut next) = changing.needless();
        for connection in needless {
            connection.close();
        }

        let connected = changing.directly_connected();
        let hosts: BTreeSet<_> = changing.book.other_hosts().collect();
        let reaches_none = !hosts.iter().any(|node| connected.contains(node));
        // One that has not been met for so long begins again.
        let now = Instant::now();
        changing
            .put_off
            .retain(|node, put_off| hosts.contains(node) && put_off.until + LAST_WAIT > now);
        let sought: BTreeSet<_> = hosts
            .into_iter()
            .filter(|node| !connected.contains(node))
            .filter(|node| !changing.book.contact(*node).is_some_and(|last| last.idle))
            .collect();
        search
            .hosts
            .retain(|node, seek| seek.trying || sought.contains(node));
        for node in &sought {
            if !search.hosts.contains_key(node) {
                let delay = changing.delay_for(*node);
                search.hosts.insert(*node, Seek::after(delay));
            }
            let seek = search.hosts.get_mut(node).expect("just put there");
            if seek.wait > LAST_WAIT && !changing.book.is_dormant(*node) {
                *seek = Seek {
                    trying: seek.trying,
                    ..Seek::after(FIRST_WAIT)
                };
            }
            if seek.is_due() {
                seek.trying = true;
                let (inner, node) = (self.clone(), *node);
                let places = changing.places_of(node);
                tries.spawn(async move {
                    let reached = inner.connect(Some(node), &places).await;
                    (Target::Host(node), reached)
                });
            }
        }

        // Below the loop above, so that a node sought only now is hurried too.
        // spec: MCON#finding-peers
        for node in std::mem::take(&mut changing.given_anew) {
            if let Some(seek) = search.hosts.get_mut(&node) {
                seek.hurry();
            }
        }

        // spec: MRLY#relaying
        let connected = changing.connected();
        let through_relays = |node: &NodeId| sought.contains(node) && !connected.contains(node);
        search
            .relayed
            .retain(|node, seek| seek.trying || through_relays(node));
        // Those that were due and found no path, which wait for what is known
        // to change, or for the time that `next` then holds.
        let mut pathless = BTreeSet::new();
        for node in sought.iter().filter(|node| through_relays(node)) {
            let seek = search.relayed.entry(*node);
            let seek = seek.or_insert_with(|| {
                let put_off = changing.put_off_for(*node).unwrap_or_default();
                Seek::after(alone_for().max(put_off))
            });
            if !seek.is_due() {
                continue;
            }
            match self.relaying.next_path(*node) {
                Ok(_) => {
                    seek.trying = true;
                    let (inner, node) = (self.clone(), *node);
                    tries.spawn(async move {
                        let reached = inner.connect_through_relays(node).await;
                        (Target::ThroughRelays(node), reached)
                    });
                }
                // Any that is told of meanwhile has this look again.
                Err(again) => {
                    pathless.insert(*node);
                    next = [next, again].into_iter().flatten().min();
                }
            }
        }

        // spec: MCON#finding-peers
        if sought.is_empty() || !reaches_none {
            search.anybody.take_if(|seek| !seek.trying);
        } else {
            let anybody = search.anybody.get_or_insert_with(|| Seek {
                wait: ANYBODY_AFTER,
                ..Seek::after(shortened(ANYBODY_AFTER))
            });
            if anybody.is_due() {
                anybody.trying = true;
                let known = changing.book.known_hosts();
                // spec: MWIR#closing-connections
                let known = known.filter(|node| changing.put_off_for(*node).is_none());
                let mut places = BTreeMap::new();
                for Lead { place, given } in known.flat_map(|node| changing.places_of(node)) {
                    *places.entry(place).or_default() |= given;
                }
                let places: Vec<_> = places
                    .into_iter()
                    .map(|(place, given)| Lead { place, given })
                    .collect();
                let inner = self.clone();
                tries.spawn(async move { (Target::Anybody, inner.connect(None, &places).await) });
            }
        }

        // The clock is not asked again, so that one which has come due since it
        // was passed over has this look again at once.
        let relayed = search.relayed.iter();
        let relayed = relayed.filter(|(node, _)| !pathless.contains(node));
        let relayed = relayed.map(|(_, seek)| seek);
        let seeks = search.hosts.values().chain(&search.anybody).chain(relayed);
        for seek in seeks.filter(|seek| !seek.trying) {
            next = Some(next.map_or(seek.at, |next| next.min(seek.at)));
        }
        next.unwrap_or_else(|| Instant::now() + DORMANT_WAIT)
    }

    fn tried(
        self: &Arc<Self>,
        search: &mut Search,
        target: Target,
        reached: Result<Connection, ConnectError>,
    ) {
        let (seek, most) = match target {
            Target::Host(node) => {
                let seek = search.hosts.get_mut(&node);
                match self.changing.lock().unwrap().book.is_dormant(node) {
                    true => (seek, DORMANT_WAIT),
                    false => (seek, LAST_WAIT),
                }
            }
            // One that was refused is passed over for a while.
            Target::ThroughRelays(node) => (search.relayed.get_mut(&node), FIRST_WAIT),
            Target::Anybody => (search.anybody.as_mut(), DORMANT_WAIT),
        };
        if let Some(seek) = seek {
            if matches!(target, Target::Host(_)) && most == DORMANT_WAIT {
                seek.wait = most;
            }
            seek.put_off(most);
        }
        match reached {
            Ok(connection) => {
                let inner = self.clone();
                self.spawn(async move { inner.tell(Event::Connected(connection)).await });
            }
            Err(error) => debug!("could not reach a host: {error}"),
        }
    }

    /// Note that a node could not be reached when there was a use for it, so that
    /// it is no longer taken to be within reach. It is noted a moment later,
    /// along with any others.
    // spec: MWIR#routes
    pub(super) fn note_unreached(self: &Arc<Self>, node: NodeId) {
        let is_first = {
            let mut unreached = self.unreached.lock().unwrap();
            let is_first = unreached.is_empty();
            unreached.insert(node);
            is_first
        };
        if !is_first {
            return;
        }
        // A task of its own, so that one that is dropped takes nothing with it.
        let inner = self.clone();
        self.spawn(async move {
            tokio::time::sleep(GATHERED_FOR).await;
            inner.note_gathered();
        });
    }

    // spec: MWIR#routes
    fn note_gathered(&self) {
        let mut nodes = std::mem::take(&mut *self.unreached.lock().unwrap());
        let noted = {
            let changing = &mut *self.changing.lock().unwrap();
            let connected = changing.connected();
            nodes.retain(|node| !connected.contains(node));
            if nodes.is_empty() || changing.book.has_left() {
                return;
            }
            self.relaying.table(|table| {
                for node in &nodes {
                    table.unreached(*node);
                }
            });
            changing.save(|changing| changing.book.note_unreached(nodes.iter().copied()))
        };
        if let Err(error) = noted {
            error!("could not remember which nodes were out of reach: {error}");
        }
        self.stir();
    }

    /// Note that nothing answered at these addresses.
    // spec: MCON#blocked-port
    pub(super) fn note_silence(&self, addresses: impl IntoIterator<Item = SocketAddr>) {
        let mut silences = self.silences.lock().unwrap();
        for address in addresses {
            silences.note(address);
        }
    }

    /// Learn where the other end of a connection sees this node, for as long as
    /// the connection is open.
    // spec: MCON#learned-addresses
    // spec: MWIR#address-reports
    pub(super) async fn learn_from(&self, connection: &Connection) {
        // One through relays shows only the address the other end has for it.
        // spec: MWIR#address-reports
        let is_told = connection.is_direct() && connection.trusted().await;
        if !is_told || !connection.peer_type().host {
            return;
        }
        let mut observed = connection.quic().observed_external_addr();
        while let Some(address) = observed.next().await {
            let ip = canonical(address).ip();
            // spec: MCON#learned-addresses
            let is_clear = match connection.remote_address() {
                Some(peer) => self.leads_by(peer).await == LeadsBy::Clear,
                None => false,
            };
            // What it said before is of where this node was seen until now.
            self.see(|seen| match is_clear {
                true => seen.insert(connection.number(), ip) != Some(ip),
                false => seen.remove(&connection.number()).is_some(),
            });
        }
    }

    /// Take in a change to where others see this node now.
    // spec: MCON#learned-addresses
    pub(super) fn see(&self, change: impl FnOnce(&mut HashMap<ConnectionNumber, IpAddr>) -> bool) {
        let announced = {
            let mut changing = self.changing.lock().unwrap();
            if !change(&mut changing.seen_at) {
                return;
            }
            let excluded = self.excluded.borrow().clone();
            changing.learn(&excluded).and_then(|changed| match changed {
                true => self.announce(&mut changing).map(|()| true),
                false => Ok(false),
            })
        };
        match announced {
            Ok(true) => self.changed(),
            Ok(false) => {}
            Err(error) => error!("could not take in where this node is seen: {error}"),
        }
    }
}

impl Changing {
    fn learn(&mut self, excluded: &Excluded) -> Result<bool, super::NodeError> {
        let own: BTreeSet<_> = self
            .announces
            .addresses
            .iter()
            .map(|address| address.ip())
            .collect();
        // spec: MWIR#announcements
        let seen: BTreeSet<_> = self
            .seen_at
            .values()
            .filter(|ip| can_be_announced(**ip) && !own.contains(ip))
            .map(|ip| SocketAddr::new(*ip, MESH_PORT))
            .filter(|address| !excluded.holds(*address))
            .collect();
        let seen: Vec<_> = seen.into_iter().collect();
        self.save_with(|changing| Ok(changing.book.see_at(&seen)))
    }
}
