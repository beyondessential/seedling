//! What the program around a node tells it of who is trusted.

use snafu::Snafu;

use crate::id::NodeId;

/// The two independent halves of a node type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodeType {
    /// Whether it is a server, and not something a person uses.
    pub host: bool,
    /// Whether it can admit other nodes.
    pub signer: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    Trusted(NodeType),
    NotTrusted,
}

/// Whether a node is trusted could not be worked out. It is refused, as if it
/// were not.
#[derive(Clone, Copy, Debug, Snafu, PartialEq, Eq)]
#[snafu(display("could not tell which nodes are trusted"))]
pub struct CannotTell;

/// Who a node trusts.
///
/// [`Node::trust_changed`](crate::node::Node::trust_changed) has to be called
/// after any change to the answers.
// spec: MTRU#trusted-nodes
pub trait Trust: Send + Sync + 'static {
    fn standing(&self, node: NodeId) -> Result<Standing, CannotTell>;

    /// Every node trusted, with this one's own identities among them or not.
    fn trusted(&self) -> Result<Vec<NodeId>, CannotTell>;
}
