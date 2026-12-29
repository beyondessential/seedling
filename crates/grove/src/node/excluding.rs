//! Leaving alone the interfaces that a node does not use by itself, and telling
//! which connections run over one all the same.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use futures_util::future::join_all;
use tokio::time::Instant;

use super::{Changing, Connection, Inner, Node, NodeError, dial::Lead, lookup::LeadsBy};
use crate::{
    address::{Excluded, NamedPort, Place},
    id::NodeId,
};

/// How long to wait before asking again about what couldn't be told.
const ASK_AGAIN: Duration = Duration::from_secs(30);

/// How long a name that an operator gave has to be looked up, before a
/// connection is taken not to have been found from it.
// spec: MPRC#excluded-interfaces
const TO_LOOK_UP: Duration = Duration::from_secs(5 * 60);

/// How many addresses a name is remembered to have led to. A connection may
/// have come from an answer that DNS has since moved on from, so a name leads
/// to more than its answer of the moment, but not without end.
const LED_TO_MOST: usize = 32;

/// As much of an address as settles which way it leads, which its port doesn't.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Destination {
    ip: IpAddr,
    /// The interface that a link-local address is on.
    scope: u32,
}

impl From<SocketAddr> for Destination {
    fn from(address: SocketAddr) -> Self {
        let scope = match address {
            SocketAddr::V6(address) => address.scope_id(),
            SocketAddr::V4(_) => 0,
        };
        let ip = address.ip().to_canonical();
        Self { ip, scope }
    }
}

/// What came of looking up a name that an operator gave.
pub(super) enum LookedUp {
    /// It has led nowhere since it was first looked up, which was then.
    Failing(Instant),
    /// Every address that it has led to.
    LedTo(BTreeSet<IpAddr>),
}

/// Which way a connection leads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Way {
    Clear,
    /// By an excluded interface.
    Excluded {
        /// Whether no operator gave the address it runs to.
        unasked: bool,
    },
}

/// What was found of which way a connection leads.
#[derive(Clone, Copy)]
enum Found {
    Told(Way),
    /// To go by until it is asked again, before long.
    ForNow(Way),
    /// Nothing, so that whatever was known before still stands until it is
    /// asked again, before long.
    Untold,
}

impl Found {
    fn way(self) -> Option<Way> {
        match self {
            Self::Told(way) | Self::ForNow(way) => Some(way),
            Self::Untold => None,
        }
    }

    fn is_settled(self) -> bool {
        matches!(self, Self::Told(_))
    }
}

impl Node {
    /// Leave these interfaces alone in place of any before, other than for what
    /// an operator asks for. Every open connection is kept.
    ///
    /// They are left alone even where this fails, which is for not being able
    /// to announce it. Calling this again with the same ones announces what is
    /// still to be, and does nothing where that is as it should be.
    // spec: MPRC#excluded-interfaces
    pub fn exclude(&self, excluded: Excluded) -> Result<(), NodeError> {
        let inner = &self.inner;
        let is_new = inner.excluded.send_if_modified(|now| {
            let is_new = *now != excluded;
            now.clone_from(&excluded);
            is_new
        });
        if is_new {
            inner.rerouted.send_replace(());
        }
        {
            let mut changing = inner.changing.lock().unwrap();
            if changing.announces_all_but(&excluded) {
                return Ok(());
            }
            inner.announce(&mut changing)?;
        }
        inner.changed();
        Ok(())
    }

    /// Each peer that this node has an excluded connection with, and where that
    /// runs to.
    // spec: MPRC#excluded-interfaces
    pub fn excluded_connections(&self) -> BTreeMap<NodeId, SocketAddr> {
        self.inner.changing.lock().unwrap().excluded_connections()
    }
}

impl Changing {
    /// Where this node is by its own account, less what is held by an interface
    /// that it leaves alone.
    // spec: MWIR#announcements
    pub(super) fn announceable_own(&self, excluded: &Excluded) -> Vec<SocketAddr> {
        let own = self.announces.addresses.iter().copied();
        own.filter(|address| !excluded.holds(*address)).collect()
    }

    /// Where others see this node, other than at an address of its own.
    // spec: MWIR#announcements
    pub(super) fn announceable_learned(&self, excluded: &Excluded) -> Vec<SocketAddr> {
        let learned = self.book.learned().iter().map(|held| held.address);
        learned
            .filter(|address| !self.announces.addresses.contains(address))
            .filter(|address| !excluded.holds(*address))
            .collect()
    }

    /// Whether this node's last announcement gives the addresses it is to give
    /// while it leaves these interfaces alone. One yet to be made does.
    // spec: MPRC#excluded-interfaces
    fn announces_all_but(&self, excluded: &Excluded) -> bool {
        let Some(said) = self.book.announced(self.primary().node_id()) else {
            return true;
        };
        // Being seen at the same addresses in another order is no change.
        let learned: BTreeSet<_> = said.learned.iter().copied().collect();
        let to_be: BTreeSet<_> = self.announceable_learned(excluded).into_iter().collect();
        said.addresses == self.announceable_own(excluded) && learned == to_be
    }

    /// Which way a connection leads, where that was told of the address it
    /// runs to now. A connection that has moved since is yet to be told of,
    /// but not one whose port alone has changed.
    // spec: MPRC#excluded-interfaces
    pub(super) fn way_now(&self, connection: &Connection) -> Option<Way> {
        let (told_for, way) = self.ways.get(&connection.number())?;
        let now = connection.remote_address().map(Destination::from);
        (*told_for == now).then_some(*way)
    }

    /// Whether it has been told which way each connection with a host leads now.
    fn is_all_told(&self) -> bool {
        let mut hosts = self.live().filter(|one| one.peer_type().host);
        hosts.all(|connection| self.way_now(connection).is_some())
    }

    /// Whether a connection that this node opened runs over an interface that
    /// it does not use by itself, without an operator having asked for it, or
    /// goes through relays from a hop that does.
    pub(super) fn is_excluded(&self, connection: &Connection) -> bool {
        // Only the end that opened a connection knows whether it was asked for.
        // spec: MPRC#excluded-interfaces
        if !connection.is_opener() {
            return false;
        }
        // A path through relays leaves this node by its hop to the first one.
        // spec: MRLY#path-choice
        if let Some(first) = connection.relays().first() {
            return self
                .hop_with(*first)
                .is_some_and(|hop| self.is_excluded(hop));
        }
        self.way_now(connection) == Some(Way::Excluded { unasked: true })
    }

    pub(super) fn excluded_connections(&self) -> BTreeMap<NodeId, SocketAddr> {
        // One through relays sends nothing straight to the peer, so it has no
        // address to name and is the relay's excluded connection, not this one.
        // spec: MPRC#excluded-connection
        self.live()
            .filter(|connection| self.is_excluded(connection))
            .filter_map(|connection| Some((connection.peer(), connection.remote_address()?)))
            .collect()
    }

    /// Every node that this one has a direct connection open with that isn't
    /// excluded.
    // spec: MPRC#excluded-interfaces
    pub(super) fn connected_as_wanted(&self) -> BTreeSet<NodeId> {
        self.live()
            .filter(|connection| connection.is_direct() && !self.is_excluded(connection))
            .map(Connection::peer)
            .collect()
    }

    /// Whether an operator gave an address for a node, or a name that has led
    /// to it. The port makes no difference, since the route is the same.
    // spec: MPRC#excluded-connection
    pub(super) fn is_given(&self, node: NodeId, address: SocketAddr) -> bool {
        let ip = address.ip().to_canonical();
        let mut given = self.given.get(&node).into_iter().flatten();
        given.any(|place| match place {
            Place::Address(given) => given.ip().to_canonical() == ip,
            Place::Name(name) => {
                matches!(self.looked_up.get(name), Some(LookedUp::LedTo(led)) if led.contains(&ip))
            }
        })
    }

    /// A place to try a node at, wherever that was found, as one that was given
    /// for that node where it was.
    // spec: MCON#finding-peers
    pub(super) fn lead_to(&self, node: NodeId, place: Place) -> Lead {
        let given = match &place {
            Place::Address(address) => self.is_given(node, *address),
            Place::Name(_) => {
                let given = self.given.get(&node);
                given.is_some_and(|given| given.contains(&place))
            }
        };
        Lead { place, given }
    }

    /// Whether an operator still gives a name for any node.
    fn is_name_given(&self, name: &NamedPort) -> bool {
        let mut given = self.given.values().flatten();
        given.any(|place| matches!(place, Place::Name(given) if given == name))
    }

    fn names_given(&self, node: NodeId) -> Vec<NamedPort> {
        let given = self.given.get(&node).into_iter().flatten();
        let names = given.filter_map(|place| match place {
            Place::Name(name) => Some(name.clone()),
            Place::Address(_) => None,
        });
        names.collect()
    }
}

impl Inner {
    /// Look up a name that an operator gave, and remember where it led if it is
    /// still given by then. Of a longer answer than can be remembered, the rest
    /// is left aside.
    // spec: MPRC#excluded-connection
    pub(super) async fn look_up_given(&self, name: &NamedPort) -> Vec<SocketAddr> {
        let mut found = self.look_up(name).await;
        let ips = found.iter().map(|address| address.ip().to_canonical());
        let ips: BTreeSet<_> = ips.collect();
        // One that is not remembered would be tried without counting as given.
        let ips: BTreeSet<_> = ips.into_iter().take(LED_TO_MOST).collect();
        found.retain(|address| ips.contains(&address.ip().to_canonical()));
        let is_first = {
            let changing = &mut *self.changing.lock().unwrap();
            if !changing.is_name_given(name) {
                return found;
            }
            let before = changing.looked_up.entry(name.clone());
            let before = before.or_insert_with(|| LookedUp::Failing(Instant::now()));
            match before {
                _ if ips.is_empty() => false,
                LookedUp::Failing(_) => {
                    *before = LookedUp::LedTo(ips);
                    true
                }
                LookedUp::LedTo(led) => {
                    led.extend(ips.iter().copied());
                    if led.len() > LED_TO_MOST {
                        *led = ips;
                    }
                    false
                }
            }
        };
        if is_first {
            // A connection may turn out to have come about from this name.
            self.rerouted.send_replace(());
        }
        found
    }

    /// Tell which way each connection leads, each time that could be another
    /// than before.
    // spec: MPRC#excluded-interfaces
    pub(super) async fn follow_routes(self: Arc<Self>) {
        let mut rerouted = self.rerouted.subscribe();
        loop {
            rerouted.borrow_and_update();
            let unsettled = self.tell_ways().await;
            loop {
                tokio::select! {
                    changed = rerouted.changed() => match changed {
                        Ok(()) => break,
                        Err(_) => return,
                    },
                    // Nothing goes off when a connection moves to another
                    // address.
                    () = tokio::time::sleep(ASK_AGAIN) => {
                        if unsettled || !self.changing.lock().unwrap().is_all_told() {
                            break;
                        }
                    }
                }
            }
        }
    }

    /// Tell which way each connection with a host leads now, and say whether
    /// some of it is to be asked again before long.
    async fn tell_ways(&self) -> bool {
        let connections: Vec<_> = {
            let changing = self.changing.lock().unwrap();
            let live = changing.live();
            live.filter(|connection| connection.peer_type().host)
                .cloned()
                .collect()
        };
        let found = join_all(connections.iter().map(|one| self.way_of(one))).await;
        let unsettled = found.iter().any(|(_, found)| !found.is_settled());
        let mut is_changed = false;
        {
            let changing = &mut *self.changing.lock().unwrap();
            for (connection, (told_for, found)) in connections.iter().zip(found) {
                let number = connection.number();
                if let Some(way) = found.way()
                    && changing.connections.contains_key(&number)
                {
                    let told = (told_for, way);
                    is_changed |= changing.ways.insert(number, told) != Some(told);
                }
            }
        }
        if is_changed {
            // spec: MCON#learned-addresses
            self.see(|_| true);
            self.stir();
        }
        unsettled
    }

    /// Which way a connection leads, and what that was told for.
    async fn way_of(&self, connection: &Connection) -> (Option<Destination>, Found) {
        let peer = connection.peer();
        // One through relays is sent to the first relay, by that one's own
        // connection.
        // spec: MPRC#excluded-connection
        let Some(address) = connection.remote_address() else {
            return (None, Found::Told(Way::Clear));
        };
        let found = self.way_to(connection, peer, address).await;
        (Some(address.into()), found)
    }

    async fn way_to(&self, connection: &Connection, peer: NodeId, address: SocketAddr) -> Found {
        match self.leads_by(address).await {
            LeadsBy::Excluded(_) => {}
            LeadsBy::Clear => return Found::Told(Way::Clear),
            LeadsBy::Untold => return Found::Untold,
        }
        let names = {
            let changing = self.changing.lock().unwrap();
            if changing.is_given(peer, address) {
                return Found::Told(Way::Excluded { unasked: false });
            }
            changing.names_given(peer)
        };
        join_all(names.iter().map(|name| self.look_up_given(name))).await;

        let changing = self.changing.lock().unwrap();
        if changing.is_given(peer, address) {
            return Found::Told(Way::Excluded { unasked: false });
        }
        // A name has its own time to be looked up in, however long each
        // connection has been open, and whatever it led to before.
        // spec: MPRC#excluded-interfaces
        let mut looked_up = names.iter().filter_map(|name| changing.looked_up.get(name));
        if looked_up.any(|so_far| match so_far {
            LookedUp::Failing(since) => since.elapsed() < TO_LOOK_UP,
            LookedUp::LedTo(_) => false,
        }) {
            // It may be from one of these that the connection came about.
            let before = changing.ways.get(&connection.number());
            let unasked = before == Some(&(Some(address.into()), Way::Excluded { unasked: true }));
            return Found::ForNow(Way::Excluded { unasked });
        }
        Found::Told(Way::Excluded { unasked: true })
    }
}
