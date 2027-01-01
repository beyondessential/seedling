//! Whom a node trusts, worked out from the statements it holds.
//!
//! Nothing here reads a clock, a socket or a disk, so that a review of a change
//! and the change itself come from the same functions.

#[cfg(test)]
pub(crate) use self::list::WORKED_OUT;
pub use self::review::{Choices, Dropped, LetIn, Review, ReviewError};
pub(crate) use self::{
    list::{Removed, Statements, UNSIGNED, View},
    review::Position,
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
    /// counts for that host alone. Any that may remove some other may remove one
    /// of a type not known here.
    // spec: MESH#node-types
    // spec: MTRU#removing-a-node
    pub fn may_remove(self, other: impl Into<GivenType>) -> bool {
        self.host
            || (self.signer
                && match other.into() {
                    GivenType::Known(other) => other == Self::DEVICE_MEMBER,
                    GivenType::Unknown(_) => true,
                })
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

    /// The step in which a node of this type comes to be trusted.
    // spec: MTRU#trusted-nodes
    fn step(self) -> u8 {
        match (self.host, self.signer) {
            (true, _) => 1,
            (false, true) => 2,
            (false, false) => 3,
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

/// The type that a statement gives a node, which can be one not known here.
// spec: MWIR#membership-statements
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum GivenType {
    Known(NodeType),
    Unknown(u64),
}

impl GivenType {
    pub(crate) fn from_number(number: u64) -> Self {
        NodeType::from_number(number).map_or(Self::Unknown(number), Self::Known)
    }

    pub(crate) fn number(self) -> u64 {
        match self {
            Self::Known(node_type) => node_type.number(),
            Self::Unknown(number) => number,
        }
    }

    pub fn known(self) -> Option<NodeType> {
        match self {
            Self::Known(node_type) => Some(node_type),
            Self::Unknown(_) => None,
        }
    }

    /// Whether it is that of a host, as far as can be told.
    pub(crate) fn is_host(self) -> bool {
        self.known().is_some_and(|known| known.host)
    }

    /// Whether it may admit a node of another type, unless it is known not to.
    // spec: MTRU#taking-over
    pub(crate) fn may_admit(self, other: impl Into<Self>) -> bool {
        match (self, other.into()) {
            (Self::Known(own), Self::Known(other)) => own.may_admit(other),
            (Self::Known(own), Self::Unknown(_)) => own.signer,
            (Self::Unknown(_), _) => true,
        }
    }

    /// Whether its removal of a node of another type counts for other nodes,
    /// unless it is known not to.
    // spec: MTRU#taking-over
    pub(crate) fn removal_counts_for_others(self, other: Self) -> bool {
        match self {
            Self::Known(own) => own.signer && own.may_remove(other),
            Self::Unknown(_) => true,
        }
    }
}

impl From<NodeType> for GivenType {
    fn from(node_type: NodeType) -> Self {
        Self::Known(node_type)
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
