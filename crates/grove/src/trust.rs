//! Whom a node trusts, worked out from the statements it holds.
//!
//! Nothing here reads a clock, a socket or a disk, so that a review of a change
//! and the change itself come from the same functions.

pub(crate) use self::{
    list::{Assessment, Standpoint, TrustList},
    review::{Plan, Position},
};
pub use self::{
    list::{Decision, EntryState},
    review::{Choices, EntryOutcome, LetIn, Review, ReviewError, Subject},
};

mod list;
mod review;

/// The two independent halves of a node type.
// spec: MESH#node-type
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeType {
    /// Whether it is a server, and not something a person uses.
    pub host: bool,
    /// Whether it can admit other nodes.
    pub signer: bool,
}

impl NodeType {
    pub const HOST_SIGNER: Self = Self {
        host: true,
        signer: true,
    };
    pub const HOST_MEMBER: Self = Self {
        host: true,
        signer: false,
    };
    pub const DEVICE_SIGNER: Self = Self {
        host: false,
        signer: true,
    };
    pub const DEVICE_MEMBER: Self = Self {
        host: false,
        signer: false,
    };

    // spec: MESH#node-types
    pub fn may_admit(self, other: Self) -> bool {
        self.signer && (self.host || other == Self::DEVICE_MEMBER)
    }

    // spec: MESH#node-types
    pub fn may_distrust(self, other: Self) -> bool {
        self.signer && (self.host || !other.host)
    }

    /// The type of a node whose approvals give both of these.
    // spec: MESH#node-types
    fn and(self, other: Self) -> Self {
        Self {
            host: self.host || other.host,
            signer: self.signer || other.signer,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    Trusted(NodeType),
    /// A distrust entry against it is applied.
    Distrusted,
    Departed,
    /// Nothing held shows that it belongs to the mesh.
    Unknown,
}

impl Standing {
    pub fn trusted(self) -> Option<NodeType> {
        match self {
            Self::Trusted(node_type) => Some(node_type),
            Self::Distrusted | Self::Departed | Self::Unknown => None,
        }
    }
}
