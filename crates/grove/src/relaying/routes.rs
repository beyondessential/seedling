//! Which paths there are to each node, going by what every neighbour says, and
//! what to tell the neighbours in turn.

use std::collections::{BTreeMap, BTreeSet};

use super::{
    Cost, default_cost, names_twice,
    wire::{Change, MAX_ROUTES, Route},
};
use crate::{book::ConnectionNumber, id::NodeId, trust::NodeType};

/// How little a cost can change by without anyone being told: this much, or
/// this fraction of what it was.
// spec: MWIR#routes
const SMALL_CHANGE: Cost = 100;
const SMALL_PART: Cost = 10;

/// What a node knows of its surroundings without being told by a neighbour.
#[derive(Clone, Debug, Default)]
pub(crate) struct Around {
    /// The identities of the node itself.
    pub(crate) own: BTreeSet<NodeId>,
    /// Every other node it trusts.
    pub(crate) trusted: BTreeMap<NodeId, NodeType>,
    /// What each hop costs, to those it reaches with no relay.
    pub(crate) hops: BTreeMap<NodeId, Cost>,
}

/// A way to a node, through these relays in order.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Path {
    pub(crate) cost: Cost,
    /// None where the node is reached directly.
    pub(crate) relays: Vec<NodeId>,
    /// Differs once the neighbour that told of the path has told of it again.
    pub(crate) version: u64,
}

/// Every path to every node, those of the lowest cost first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Paths(BTreeMap<NodeId, (NodeType, Vec<Path>)>);

impl Paths {
    pub(crate) fn to(&self, node: NodeId) -> &[Path] {
        self.0.get(&node).map_or(&[], |(_, paths)| paths)
    }

    /// The one route to each other node to tell this one of.
    // spec: MWIR#routes
    pub(crate) fn to_tell(&self, node: NodeId, node_type: NodeType) -> BTreeMap<NodeId, Route> {
        self.0
            .iter()
            .filter(|(to, (to_type, _))| **to != node && (node_type.host || to_type.host))
            .filter_map(|(to, (_, paths))| {
                let path = paths.iter().find(|path| !path.relays.contains(&node))?;
                let route = Route {
                    node: *to,
                    relays: path.relays.clone(),
                    cost: path.cost,
                };
                Some((*to, route))
            })
            .collect()
    }
}

/// What a neighbour has been told on one stream.
#[derive(Default)]
pub(crate) struct Told {
    relay_cost: Option<Cost>,
    routes: BTreeMap<NodeId, Route>,
}

impl Told {
    /// What to say for the neighbour to know this instead, less any change too
    /// small to matter.
    // spec: MWIR#routes
    pub(crate) fn change_to(&self, cost: Option<Cost>, routes: &BTreeMap<NodeId, Route>) -> Change {
        let is_new = |route: &&Route| {
            self.routes.get(&route.node).is_none_or(|told| {
                let by = told.cost.abs_diff(route.cost);
                told.relays != route.relays
                    || (by > SMALL_CHANGE && by.saturating_mul(SMALL_PART) > told.cost)
            })
        };
        let gone = self.routes.keys().filter(|node| !routes.contains_key(node));
        Change {
            relay_cost: cost.filter(|_| self.relay_cost != cost),
            routes: routes.values().filter(is_new).cloned().collect(),
            gone: gone.copied().collect(),
        }
    }

    pub(crate) fn note(&mut self, change: &Change) {
        self.relay_cost = change.relay_cost.or(self.relay_cost);
        let routes = change.routes.iter().cloned();
        self.routes.extend(routes.map(|route| (route.node, route)));
        for node in &change.gone {
            self.routes.remove(node);
        }
    }
}

/// What came on one stream of routes.
#[derive(Clone, Debug)]
struct Said {
    stream: u64,
    connection: ConnectionNumber,
    relay_cost: Cost,
    routes: BTreeMap<NodeId, Held>,
    size: usize,
}

#[derive(Clone, Debug)]
struct Held {
    route: Route,
    version: u64,
    size: usize,
}

/// More routes than a node may send.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TooMany;

/// What every neighbour has said of its routes.
#[derive(Clone, Debug, Default)]
pub(crate) struct Table {
    /// The stream begun last comes last, and is the one that counts. The others
    /// are of connections that are still open, and may outlast it.
    said: BTreeMap<NodeId, Vec<Said>>,
    so_far: u64,
}

impl Table {
    fn next(&mut self) -> u64 {
        self.so_far += 1;
        self.so_far
    }

    /// Begin to take in a stream of routes from a node.
    // spec: MWIR#routes
    pub(crate) fn begin(
        &mut self,
        from: NodeId,
        connection: ConnectionNumber,
        relay_cost: Cost,
        is_open: impl Fn(ConnectionNumber) -> bool,
    ) -> u64 {
        let stream = self.next();
        let said = self.said.entry(from).or_default();
        said.retain(|said| said.connection != connection && is_open(said.connection));
        said.push(Said {
            stream,
            connection,
            relay_cost,
            routes: BTreeMap::new(),
            size: 0,
        });
        stream
    }

    /// Take in a change to what a stream has said.
    // spec: MWIR#routes
    pub(crate) fn take(
        &mut self,
        from: NodeId,
        stream: u64,
        change: Change,
    ) -> Result<(), TooMany> {
        let fresh = self.next();
        let Some(said) = self.stream_of(from, stream) else {
            return Ok(());
        };
        said.relay_cost = change.relay_cost.unwrap_or(said.relay_cost);
        for node in &change.gone {
            if let Some(held) = said.routes.remove(node) {
                said.size -= held.size;
            }
        }
        // A route that is as it was keeps its version, so that a path passed
        // over for it is not asked for again before its time. A stream the
        // neighbour has opened in place of an earlier one says its routes over
        // again, and that earlier stream is held here while its connection is.
        // spec: MWIR#paths-through-relays
        let held_before = |route: &Route| {
            let said = self.said.get(&from).into_iter().flatten();
            let held = said.filter_map(|said| said.routes.get(&route.node));
            let mut same = held.filter(|held| held.route == *route);
            Some((route.node, same.next()?.version))
        };
        let versions: BTreeMap<_, _> = change.routes.iter().filter_map(held_before).collect();
        let said = self.stream_of(from, stream).expect("it was just there");
        for route in change.routes {
            let size = route.encoded_len();
            said.size += size;
            let held = Held {
                version: versions.get(&route.node).copied().unwrap_or(fresh),
                size,
                route,
            };
            if let Some(before) = said.routes.insert(held.route.node, held) {
                said.size -= before.size;
            }
        }
        match said.size > MAX_ROUTES {
            true => Err(TooMany),
            false => Ok(()),
        }
    }

    /// One stream of routes from a node, where it is still held.
    fn stream_of(&mut self, from: NodeId, stream: u64) -> Option<&mut Said> {
        let said = self.said.get_mut(&from).into_iter().flatten();
        said.into_iter().find(|said| said.stream == stream)
    }

    /// The streams of routes a node has going here.
    #[cfg(test)]
    pub(crate) fn streams_from(&self, from: NodeId) -> Vec<u64> {
        let said = self.said.get(&from).into_iter().flatten();
        said.map(|said| said.stream).collect()
    }

    /// Forget what came on one stream.
    pub(crate) fn forget(&mut self, from: NodeId, stream: u64) {
        self.retain(from, |said| said.stream != stream);
    }

    /// Go on from the end of a connection. What came on it is kept where it was
    /// the last with that node, and only `was_idle`.
    // spec: MWIR#routes
    pub(crate) fn parted(
        &mut self,
        from: NodeId,
        connection: ConnectionNumber,
        is_last: bool,
        was_idle: bool,
    ) {
        match (is_last, was_idle) {
            (true, true) => {}
            (true, false) => self.unreached(from),
            (false, _) => self.retain(from, |said| said.connection != connection),
        }
    }

    /// Forget everything a node has said, for it being out of reach.
    // spec: MWIR#routes
    pub(crate) fn unreached(&mut self, from: NodeId) {
        self.said.remove(&from);
    }

    fn retain(&mut self, from: NodeId, keep: impl Fn(&Said) -> bool) {
        if let Some(said) = self.said.get_mut(&from) {
            said.retain(keep);
            if said.is_empty() {
                self.said.remove(&from);
            }
        }
    }

    /// Every path there is, as things stand.
    pub(crate) fn paths(&self, around: &Around) -> Paths {
        let mut paths: BTreeMap<_, _> = around
            .trusted
            .iter()
            .map(|(node, node_type)| (*node, (*node_type, Vec::new())))
            .collect();
        for (neighbour, hop) in &around.hops {
            let Some(neighbour_type) = around.trusted.get(neighbour) else {
                continue;
            };
            if let Some((_, paths)) = paths.get_mut(neighbour) {
                paths.push(Path {
                    cost: *hop,
                    relays: Vec::new(),
                    version: 0,
                });
            }
            let Some(said) = self.said.get(neighbour).and_then(|said| said.last()) else {
                continue;
            };
            // spec: MRLY#path-choice
            let to_there = said
                .relay_cost
                .max(default_cost(*neighbour_type))
                .saturating_add(*hop);
            for held in said.routes.values() {
                let Some(cost) = around.cost_of(*neighbour, &held.route) else {
                    continue;
                };
                // One to a node that isn't trusted is held for when it is.
                if let Some((_, paths)) = paths.get_mut(&held.route.node) {
                    let relays = std::iter::once(neighbour).chain(&held.route.relays);
                    paths.push(Path {
                        cost: to_there.saturating_add(cost),
                        relays: relays.copied().collect(),
                        version: held.version,
                    });
                }
            }
        }
        paths.retain(|_, (_, paths)| {
            paths.sort_by(|one, other| {
                let key = |path: &Path| (path.cost, path.relays.len());
                key(one)
                    .cmp(&key(other))
                    .then_with(|| one.relays.cmp(&other.relays))
            });
            !paths.is_empty()
        });
        Paths(paths)
    }
}

impl Around {
    /// What a neighbour's route costs from there on, or nothing for one that is
    /// not to be used.
    // spec: MWIR#routes
    fn cost_of(&self, neighbour: NodeId, route: &Route) -> Option<Cost> {
        let named = || {
            let relays = route.relays.iter();
            relays.chain([&neighbour, &route.node])
        };
        if named().any(|node| self.own.contains(node)) || names_twice(named()) {
            return None;
        }
        let least = route.relays.iter().try_fold(0, |least: Cost, relay| {
            let node_type = self.trusted.get(relay)?;
            Some(least.saturating_add(default_cost(*node_type)))
        })?;
        Some(route.cost.max(least))
    }
}

#[cfg(test)]
mod tests;
