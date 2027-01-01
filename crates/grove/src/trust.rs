//! Whom a node trusts, worked out from the statements it holds.
//!
//! Nothing here reads a clock, a socket or a disk, so that a review of a change
//! and the change itself come from the same functions.

#[cfg(test)]
pub(crate) use self::list::WORKED_OUT;
pub use self::review::{Choices, Dropped, LetIn, Review, ReviewError};
pub(crate) use self::{
    list::{Removed, Statements, UNSIGNED, View, Vouched},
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

    /// Whether it may admit another, or isn't known not to where that is of a type
    /// not known here.
    // spec: MESH#node-types
    pub fn may_admit(self, other: impl Into<GivenType>) -> bool {
        let other = other.into().known();
        self.signer && (self.host || other.is_none_or(|other| other == Self::DEVICE_MEMBER))
    }

    /// The same of removing another than itself, so that any signer may remove one of a
    /// type not known here. What a host member removes counts for that host alone.
    // spec: MESH#node-types
    // spec: MTRU#removing-a-node
    pub fn may_remove(self, other: impl Into<GivenType>) -> bool {
        self.host || self.may_admit(other)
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

    /// The type of a node that some admissions give as this, and others as that. One
    /// not known here stays as it is.
    // spec: MWIR#membership-statements
    fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::Known(one), Self::Known(other)) => one.and(other).into(),
            _ => self,
        }
    }

    /// Whether it is that of a host, as far as can be told.
    pub(crate) fn is_host(self) -> bool {
        self.known().is_some_and(|known| known.host)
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
