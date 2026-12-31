//! What a node knows of its mesh, for the program around it to show.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
    time::SystemTime,
};

use super::Node;
use crate::{
    address::{Description, MeshName, Place, canonical},
    id::NodeId,
    state::LearnedAddress,
    statement::{Environment, Reason},
    trust::{Choices, NodeType},
};

/// What is known of any node there has been reason to trust, and of any other
/// that has said something of itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct About {
    pub description: Option<Description>,
    /// Nothing where no admission of it is held.
    pub node_type: Option<NodeType>,
    pub dormant: bool,
}

/// How a node can be reached now.
// spec: MSHM#listing-nodes
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    Direct,
    /// Through these relays, in order from this node.
    Relayed(Vec<NodeId>),
    /// The last connection was closed for being out of use, and the node has
    /// not been out of reach since.
    Idle,
    None,
}

/// A node that this one trusts, other than itself.
// spec: MSHM#listing-nodes
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    pub node: NodeId,
    pub node_type: NodeType,
    pub route: Route,
    pub last_connected: Option<SystemTime>,
    pub last_heard: Option<SystemTime>,
    /// The node whose admission of it this one goes by.
    pub admitted_by: NodeId,
    /// Whether a signer that this node has revoked admitted it.
    // spec: MTRU#revoking-a-signer
    pub admitted_by_revoked: bool,
    /// The addresses at which this node doesn't try it, each with the index of
    /// the excluded interface that it leads over. A device has none, and nor does
    /// a host with a direct connection.
    // spec: MCON#finding-peers
    pub left_out: BTreeMap<SocketAddr, u32>,
}

/// How the removal of a node stands with this one.
// spec: MSHM#listing-removals
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RemovalState {
    Pending,
    Dismissed,
    Removed,
    /// It is of one of this node's own identities.
    Own,
}

/// A node that has been removed, here or by another host.
// spec: MSHM#listing-removals
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldRemoval {
    pub node: NodeId,
    pub state: RemovalState,
    /// The first that this node heard of coming first.
    pub signers: Vec<NodeId>,
    pub reason: Option<Reason>,
    /// What an operator who confirms it starts from.
    pub choices: Choices,
}

impl Node {
    pub fn about(&self, node: NodeId) -> About {
        let changing = self.inner.changing.lock().unwrap();
        let book = &changing.book;
        let said = match changing.identity(node) {
            Some(_) => changing.announces.description.clone(),
            None => book
                .announced(node)
                .and_then(|said| said.description.clone()),
        };
        About {
            description: said,
            node_type: book.view().known_type(node),
            dormant: book.standing(node).trusted().is_some() && book.is_dormant(node),
        }
    }

    /// Every node known of that goes by this name, of which there is one unless
    /// somebody went to great lengths.
    pub fn named(&self, name: MeshName) -> Vec<NodeId> {
        let changing = self.inner.changing.lock().unwrap();
        let view = changing.book.view();
        let mut named: BTreeSet<_> = view
            .known()
            .chain(view.all_removed().keys().copied())
            .collect();
        named.extend(changing.book.identities());
        named.into_iter().filter(|node| name.is_of(*node)).collect()
    }

    /// Every node this one trusts but its own identities, in order of their
    /// IDs.
    pub fn peers(&self) -> Vec<Peer> {
        let changing = self.inner.changing.lock().unwrap();
        let book = &changing.book;
        let connected = |node| changing.first_with(node, |_| true);
        book.others()
            .map(|(node, node_type)| {
                let contact = book.contact(node);
                let route = if let Some(connection) = connected(node) {
                    match connection.is_direct() {
                        true => Route::Direct,
                        false => Route::Relayed(connection.relays().to_vec()),
                    }
                } else if contact.is_some_and(|last| last.idle) {
                    Route::Idle
                } else {
                    Route::None
                };
                let direct = route == Route::Direct;
                let view = book.view();
                let is_revoked = |signer: &NodeId| {
                    let mut removals = view.removed(*signer).iter();
                    removals.any(|removed| {
                        removed.signer == book.primary()
                            && removed.removal.reason == Some(Reason::Revoked)
                    })
                };
                Peer {
                    node,
                    node_type,
                    route,
                    last_connected: contact.and_then(|last| last.last_connected),
                    last_heard: book.heard(node).and_then(|heard| heard.clock),
                    admitted_by: view
                        .admitted_by(node)
                        .expect("a node is trusted by an admission"),
                    admitted_by_revoked: book.statements().admitters(node).any(is_revoked),
                    left_out: match changing.left_out.get(&node) {
                        Some(left_out) if node_type.host && !direct => {
                            // One given since is tried from then on, but at
                            // no other port than it was given with.
                            let given = changing.given.get(&node).into_iter().flatten();
                            let given: BTreeSet<_> = given.collect();
                            let mut left_out = left_out.clone();
                            left_out
                                .retain(|at, _| !given.contains(&Place::Address(canonical(*at))));
                            left_out
                        }
                        _ => BTreeMap::new(),
                    },
                }
            })
            .collect()
    }

    /// Every node that has been removed and hasn't left, those awaiting a
    /// decision first.
    // spec: MSHM#listing-removals
    pub fn removals(&self) -> Vec<HeldRemoval> {
        let changing = self.inner.changing.lock().unwrap();
        let book = &changing.book;
        let view = book.view();
        let mut held: Vec<_> = view
            .unconfirmed()
            .iter()
            .chain(view.all_removed())
            .filter(|(node, _)| !view.has_departed(**node))
            .filter_map(|(node, _)| {
                let mut removals = book.statements().removals_of(view, book.primary(), *node);
                removals.sort_by_key(|removed| book.held_at(removed));
                let first = removals.first()?;
                let state = if book.is_own(*node) {
                    RemovalState::Own
                } else if !view.unconfirmed().contains_key(node) {
                    RemovalState::Removed
                } else if book.is_dismissed(*node) {
                    RemovalState::Dismissed
                } else {
                    RemovalState::Pending
                };
                let undecided = matches!(state, RemovalState::Pending | RemovalState::Dismissed);
                let choices = undecided
                    .then(|| book.position().starting_choices(*node, first.statement))
                    .flatten();
                Some(HeldRemoval {
                    node: *node,
                    state,
                    signers: distinct(removals.iter().map(|removed| removed.signer)),
                    reason: first.removal.reason,
                    choices: choices.unwrap_or_default(),
                })
            })
            .collect();
        held.sort_by_key(|removal| (removal.state, removal.node));
        held
    }

    /// The environment that each Canopy node this one trusts says it is of.
    // spec: MJN#canopy-nodes
    pub fn environments(&self) -> BTreeMap<NodeId, Environment> {
        let changing = self.inner.changing.lock().unwrap();
        changing.book.view().environments().clone()
    }

    /// Every address that others see this node at.
    pub fn learned(&self) -> Vec<LearnedAddress> {
        let changing = self.inner.changing.lock().unwrap();
        let excluded = self.inner.excluded.borrow();
        let mut learned = changing.book.learned().to_vec();
        learned.retain(|held| !excluded.holds(held.address));
        learned
    }
}

/// Each of these once, in the same order.
fn distinct(nodes: impl Iterator<Item = NodeId>) -> Vec<NodeId> {
    let mut seen = BTreeSet::new();
    nodes.filter(|node| seen.insert(*node)).collect()
}
