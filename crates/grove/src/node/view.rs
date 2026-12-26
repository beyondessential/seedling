//! What a node knows of its mesh, for the program around it to show.

use std::time::SystemTime;

use super::Node;
use crate::{
    address::{Description, MeshName},
    id::{NodeId, StatementId},
    state::LearnedAddress,
    trust::{EntryState, NodeType, Standing},
};

/// What is known of any node there has been reason to trust, and of any other
/// that has said something of itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct About {
    pub description: Option<Description>,
    /// Nothing where no approval of it is held.
    pub node_type: Option<NodeType>,
    pub dormant: bool,
}

/// How a node can be reached now.
// spec: MSHM#listing-nodes
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Direct,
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
    pub admitted_by: Option<NodeId>,
    /// Whether the node that admitted it is distrusted, or one further up the
    /// line of admissions is.
    // spec: MTRU#nodes-let-in-by-a-distrusted-signer
    pub admitted_by_distrusted: bool,
}

/// A distrust entry that this node holds.
// spec: MSHM#statements
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldEntry {
    pub entry: StatementId,
    pub node: NodeId,
    pub signer: NodeId,
    pub state: EntryState,
    /// The host nodes known to have applied it, where it is against a host.
    pub applied_by: Vec<NodeId>,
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
            node_type: book.assessment().known_type(node),
            dormant: book.standing(node).trusted().is_some() && book.is_dormant(node),
        }
    }

    /// Every node known of that goes by this name, of which there is one unless
    /// somebody went to great lengths.
    pub fn named(&self, name: MeshName) -> Vec<NodeId> {
        let changing = self.inner.changing.lock().unwrap();
        let known = changing.book.assessment().known().keys();
        known.copied().filter(|node| name.is_of(*node)).collect()
    }

    /// Every node this one trusts but its own identities, in order of their
    /// IDs.
    pub fn peers(&self) -> Vec<Peer> {
        let changing = self.inner.changing.lock().unwrap();
        let book = &changing.book;
        let connected = changing.connected();
        book.others()
            .map(|(node, node_type)| {
                let contact = book.contact(node);
                let route = if connected.contains(&node) {
                    Route::Direct
                } else if contact.is_some_and(|last| last.idle) {
                    Route::Idle
                } else {
                    Route::None
                };
                let line = changing.line_above(node);
                Peer {
                    node,
                    node_type,
                    route,
                    last_connected: contact.and_then(|last| last.last_connected),
                    last_heard: book.heard(node).and_then(|heard| heard.clock),
                    admitted_by: line.first().copied(),
                    admitted_by_distrusted: line
                        .iter()
                        .any(|node| book.standing(*node) == Standing::Distrusted),
                }
            })
            .collect()
    }

    /// Every distrust entry held that its signer may make, those awaiting a
    /// decision first.
    pub fn entries(&self) -> Vec<HeldEntry> {
        let changing = self.inner.changing.lock().unwrap();
        let assessment = changing.book.assessment();
        let list = changing.book.list();
        let is_host = |node: NodeId| assessment.known_type(node).is_some_and(|of| of.host);
        let mut entries: Vec<_> = assessment
            .states()
            .iter()
            .filter_map(|(id, state)| {
                let entry = list.entry(*id)?;
                let applied_by = match is_host(entry.node) {
                    true => list
                        .confirmed_by(*id)
                        .filter(|node| is_host(*node))
                        .collect(),
                    false => Vec::new(),
                };
                Some(HeldEntry {
                    entry: *id,
                    node: entry.node,
                    signer: entry.signer,
                    state: *state,
                    applied_by,
                })
            })
            .collect();
        entries.sort_by_key(|held| (held.state != EntryState::Pending, held.entry));
        entries
    }

    /// Every address that others see this node at.
    pub fn learned(&self) -> Vec<LearnedAddress> {
        let changing = self.inner.changing.lock().unwrap();
        changing.book.learned().to_vec()
    }

    /// Whether the node is held in its mesh by an admission under way, or is
    /// in another by now.
    // spec: MJN#joining-two-hosts
    pub fn is_moving(&self) -> bool {
        let changing = self.inner.changing.lock().unwrap();
        changing.moving.is_some() || changing.book.has_left()
    }
}

impl super::Changing {
    /// Whoever admitted a node, then whoever admitted that one, and so on.
    fn line_above(&self, node: NodeId) -> Vec<NodeId> {
        let (list, known) = (self.book.list(), self.book.assessment());
        let mut line = Vec::new();
        let mut below = node;
        while let Some(above) = list.admitted_by(below, known) {
            if above == node || line.contains(&above) {
                break;
            }
            line.push(above);
            below = above;
        }
        line
    }
}
