//! Whom a node trusts, worked out from the statements it holds.
//!
//! Nothing here reads a clock, a socket or a disk, so that a review of a change
//! and the change itself come from the same functions.

pub use self::review::{Choices, Dropped, LetIn, Review, ReviewError};
pub(crate) use self::{
    list::{Removed, Statements, UNSIGNED, View},
    review::{Plan, Position},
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

    /// Whether it may remove another than itself. What a host member removes
    /// counts for that host alone.
    // spec: MESH#node-types
    pub fn may_remove(self, other: Self) -> bool {
        self.host || (self.signer && other == Self::DEVICE_MEMBER)
    }

    /// The type of a node that some admissions give as this, and others as
    /// that.
    // spec: MWIR#membership-statements
    fn and(self, other: Self) -> Self {
        Self {
            host: self.host || other.host,
            signer: self.signer || other.signer,
        }
    }

    const NUMBERED: [Self; 4] = [
        Self::HOST_SIGNER,
        Self::HOST_MEMBER,
        Self::DEVICE_SIGNER,
        Self::DEVICE_MEMBER,
    ];

    // spec: MWIR#membership-statements
    pub(crate) fn number(self) -> u64 {
        match (self.host, self.signer) {
            (true, true) => 1,
            (true, false) => 2,
            (false, true) => 3,
            (false, false) => 4,
        }
    }

    // spec: MWIR#membership-statements
    pub(crate) fn from_number(number: u64) -> Option<Self> {
        Self::NUMBERED
            .into_iter()
            .find(|node_type| node_type.number() == number)
    }
}

/// How one node stands with another.
// spec: MTRU#trusted-nodes
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    Trusted(NodeType),
    /// This node goes by a removal of it.
    Removed,
    Departed,
    /// Nothing held shows that it belongs to the mesh.
    Unknown,
}

impl Standing {
    pub fn trusted(self) -> Option<NodeType> {
        match self {
            Self::Trusted(node_type) => Some(node_type),
            Self::Removed | Self::Departed | Self::Unknown => None,
        }
    }
}
