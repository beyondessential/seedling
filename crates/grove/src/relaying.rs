//! Paths through other nodes: what they cost, which there are, and what nodes
//! say to each other about them.
//!
//! Nothing here reads a clock or a socket.

use crate::{id::NodeId, trust::NodeType};

pub(crate) mod quality;
pub(crate) mod routes;
pub(crate) mod wire;

/// What paths are compared by, in thousandths.
// spec: MWIR#relaying
pub(crate) type Cost = u64;

/// What a node of this type costs as a relay, at the least.
// spec: MRLY#path-choice
pub(crate) fn default_cost(node_type: NodeType) -> Cost {
    match node_type.host {
        true => 1_000,
        false => 100_000,
    }
}

/// Whether two nodes are using a path, or holding it for when they need it.
// spec: MRLY#relay-activity
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PathUse {
    InUse,
    Backup,
}

/// Whether any node is named twice.
pub(crate) fn names_twice<'a>(nodes: impl IntoIterator<Item = &'a NodeId>) -> bool {
    let mut seen = std::collections::BTreeSet::new();
    !nodes.into_iter().all(|node| seen.insert(node))
}
