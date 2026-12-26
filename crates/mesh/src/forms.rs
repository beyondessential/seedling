//! How the things of a mesh are written for the runtime and for people.

use std::time::SystemTime;

use grove::{
    address::{MESH_PORT, MeshName, ParsePlaceError, Place},
    id::NodeId,
    node::{HeldEntry, Node},
    state::Happening,
    trust::{EntryState, NodeType},
};
use jiff::Timestamp;
use seedling_core::runtime::mesh::control::{Entry, Happened};
use seedling_protocol::{error::OiError, mesh};

use crate::invalid;

const _: () = assert!(MESH_PORT == mesh::MESH_PORT);

pub fn timestamp(time: SystemTime) -> Timestamp {
    Timestamp::try_from(time).unwrap_or(Timestamp::MAX)
}

// spec: MSHM#shared-forms
pub fn node_type(of: NodeType) -> mesh::NodeType {
    match (of.host, of.signer) {
        (true, true) => mesh::NodeType::HostSigner,
        (true, false) => mesh::NodeType::HostMember,
        (false, true) => mesh::NodeType::DeviceSigner,
        (false, false) => mesh::NodeType::DeviceMember,
    }
}

/// A node type that a ticket can admit.
// spec: MSHM#issuing-an-invite
// spec: MSHM#joining
pub fn host_type(of: mesh::NodeType) -> Result<NodeType, OiError> {
    match of {
        mesh::NodeType::HostSigner => Ok(NodeType::HOST_SIGNER),
        mesh::NodeType::HostMember => Ok(NodeType::HOST_MEMBER),
        mesh::NodeType::DeviceSigner | mesh::NodeType::DeviceMember => Err(invalid(
            "a ticket admits a host, as host_signer or host_member",
        )),
    }
}

// spec: MSHM#statements
pub fn entry_state(state: EntryState) -> mesh::StatementState {
    match state {
        EntryState::Pending => mesh::StatementState::Pending,
        EntryState::Applied => mesh::StatementState::Applied,
        EntryState::Dismissed => mesh::StatementState::Dismissed,
        EntryState::AgainstSelf => mesh::StatementState::AgainstSelf,
        EntryState::Disregarded => mesh::StatementState::Disregarded,
    }
}

// spec: MSHM#shared-forms
pub fn summary(of: &Node, node: NodeId) -> mesh::NodeSummary {
    let about = of.about(node);
    mesh::NodeSummary {
        node_id: node.to_string(),
        mesh_name: MeshName::of(node).to_string(),
        description: about.description.map(|text| text.to_string()),
        node_type: about.node_type.map(node_type),
        dormant: about.dormant,
    }
}

// spec: MSHM#statements
pub fn statement(of: &Node, held: &HeldEntry) -> mesh::Statement {
    mesh::Statement {
        statement_id: held.entry.to_string(),
        node: summary(of, held.node),
        signer: summary(of, held.signer),
        state: entry_state(held.state),
        applied_by: held
            .applied_by
            .iter()
            .map(|node| summary(of, *node))
            .collect(),
    }
}

/// How somebody named a node.
// spec: MSHM#shared-forms
pub enum Named {
    Id(NodeId),
    Name(MeshName),
}

pub fn named(text: &str) -> Result<Named, OiError> {
    let text = text.trim();
    text.parse()
        .map(Named::Id)
        .or_else(|_| text.parse().map(Named::Name))
        .map_err(|_| invalid(format!("{text:?} is neither a node ID nor a mesh name")))
}

/// Where to reach a node, as somebody gave it.
// spec: MSHM#shared-forms
pub fn place(text: &str) -> Result<Place, OiError> {
    text.trim()
        .parse()
        .map_err(|error: ParsePlaceError| invalid(error.to_string()))
}

pub fn places(texts: &[String]) -> Result<Vec<Place>, OiError> {
    texts.iter().map(|text| place(text)).collect()
}

/// A place without the port where that is the mesh's own.
pub fn placed(place: &Place) -> String {
    match place {
        Place::Address(address) if address.port() == MESH_PORT => address.ip().to_string(),
        Place::Name(named) if named.port == MESH_PORT => named.name.to_string(),
        other => other.to_string(),
    }
}

// spec: EVT#mesh-events
pub fn happened(what: &Happening) -> Happened {
    let entry = |node: &NodeId, entry: &grove::id::StatementId, signer: &NodeId| Entry {
        node_id: node.to_string(),
        statement_id: entry.to_string(),
        signer: signer.to_string(),
    };
    match what {
        Happening::InviteIssued {
            invite,
            node_type: of,
            expires_at,
        } => Happened::InviteIssued {
            invite_id: invite.to_string(),
            node_type: node_type(*of),
            expires_at: timestamp(*expires_at),
        },
        Happening::InviteCancelled { invite } => Happened::InviteCancelled {
            invite_id: invite.to_string(),
        },
        Happening::NodeAdmitted {
            node,
            node_type: of,
            invite,
        } => Happened::NodeAdmitted {
            node_id: node.to_string(),
            node_type: node_type(*of),
            invite_id: invite.map(|invite| invite.to_string()),
        },
        Happening::Joined {
            mesh,
            previous,
            node,
            node_type: of,
        } => Happened::Joined {
            mesh_id: mesh.to_string(),
            previous_mesh_id: previous.to_string(),
            node_id: node.to_string(),
            node_type: node_type(*of),
        },
        Happening::Left {
            mesh,
            previous,
            node,
        } => Happened::Left {
            mesh_id: mesh.to_string(),
            previous_mesh_id: previous.map(|mesh| mesh.to_string()),
            node_id: node.to_string(),
        },
        Happening::NodeApproved {
            node,
            node_type: of,
        } => Happened::NodeApproved {
            node_id: node.to_string(),
            node_type: node_type(*of),
        },
        Happening::NodeDistrusted {
            node,
            entry: id,
            signer,
        } => Happened::NodeDistrusted(entry(node, id, signer)),
        Happening::EntryUndone {
            node,
            entry: id,
            signer,
        } => Happened::EntryUndone(entry(node, id, signer)),
        Happening::EntryPending {
            node,
            entry: id,
            signer,
        } => Happened::EntryPending(entry(node, id, signer)),
        Happening::EntryDismissed {
            node,
            entry: id,
            signer,
        } => Happened::EntryDismissed(entry(node, id, signer)),
        Happening::SecretRotated => Happened::SecretRotated,
        Happening::FormerSecretsEnded { count } => Happened::FormerSecretsEnded { count: *count },
        Happening::PrimaryChanged { node } => Happened::PrimaryChanged {
            node_id: node.to_string(),
        },
        Happening::IdentityGivenUp { node } => Happened::IdentityGivenUp {
            node_id: node.to_string(),
        },
    }
}
