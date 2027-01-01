//! How the things of a mesh are written for the runtime and for people.

use std::{collections::BTreeSet, time::SystemTime};

use grove::{
    address::{MESH_PORT, MeshName, ParsePlaceError, Place},
    id::NodeId,
    node::{HeldRemoval, Node, RemovalState},
    service::{Offered, Protocol, Refusal},
    state::Happening,
    statement::Reason,
    trust::{self, NodeType},
};
use jiff::Timestamp;
use seedling_protocol::{
    error::OiError,
    events::mesh::MeshChange,
    mesh::{self, services},
};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::listing::{self, Listed, shares};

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
pub fn host_type(of: mesh::NodeType) -> Result<NodeType, OiError> {
    match of {
        mesh::NodeType::HostSigner => Ok(NodeType::HOST_SIGNER),
        mesh::NodeType::HostMember => Ok(NodeType::HOST_MEMBER),
        mesh::NodeType::DeviceSigner | mesh::NodeType::DeviceMember => Err(OiError::invalid(
            "a ticket admits a host, as host_signer or host_member",
        )),
    }
}

// spec: MSHM#reviewing-a-removal
pub fn reason(of: Reason) -> mesh::Reason {
    match of {
        Reason::Retired => mesh::Reason::Retired,
        Reason::Revoked => mesh::Reason::Revoked,
    }
}

pub fn read_reason(of: mesh::Reason) -> Reason {
    match of {
        mesh::Reason::Retired => Reason::Retired,
        mesh::Reason::Revoked => Reason::Revoked,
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

// spec: MSHM#services-a-peer-offers
// spec: MSHM#finding-services
pub fn offered(service: &Offered) -> services::OfferedService {
    services::OfferedService {
        name: service.name.to_string(),
        port: service.port,
        protocol: protocol_name(service.protocol),
        tags: service.tags.iter().map(ToString::to_string).collect(),
    }
}

/// How many of the nodes that removed another to name.
// spec: MSHM#listing-removals
const MAX_SIGNERS: usize = 8;

/// How many nodes confirming a removal starts from undoing or keeping.
pub fn choices_len(held: &HeldRemoval) -> usize {
    held.choices.undo.len() + held.choices.keep.len()
}

/// The nodes that confirming a removal starts from undoing and keeping, as far as
/// there is room for them in so many bytes.
// spec: MSHM#listing-removals
pub fn choices(of: &Node, held: &HeldRemoval, room: usize) -> [Listed<String>; 2] {
    let both = [&held.choices.undo, &held.choices.keep];
    let rooms = shares(room, both.map(|nodes| listing::size_of_ids(nodes.len())));
    std::array::from_fn(|which| {
        let mut nodes: Vec<_> = both[which].iter().copied().collect();
        listing::by_weight(of, &mut nodes, |node| *node);
        listing::ids_within(&nodes, rooms[which])
    })
}

/// A removal, with no more of its [`choices`] than how many there are.
// spec: MSHM#listing-removals
pub fn removal(of: &Node, held: &HeldRemoval) -> mesh::Removal {
    mesh::Removal {
        node: summary(of, held.node),
        state: match held.state {
            RemovalState::Pending => mesh::RemovalState::Pending,
            RemovalState::Dismissed => mesh::RemovalState::Dismissed,
            RemovalState::Removed => mesh::RemovalState::Removed,
            RemovalState::Own => mesh::RemovalState::Own,
        },
        signers: held
            .signers
            .iter()
            .take(MAX_SIGNERS)
            .map(|by| summary(of, *by))
            .collect(),
        signers_unlisted: held.signers.len().saturating_sub(MAX_SIGNERS),
        reason: held.reason.map(reason),
        choices_unlisted: choices_len(held),
        keep: Vec::new(),
        undo: Vec::new(),
    }
}

/// A value for what an operator was shown, and for what they had chosen.
// spec: MSHM#reviewing-a-removal
pub fn stands_for(choices: &trust::Choices, review: &trust::Review) -> String {
    let texts =
        |nodes: &BTreeSet<NodeId>| -> Vec<String> { nodes.iter().map(NodeId::to_string).collect() };
    let admitted = review.admitted.iter().map(|let_in| {
        json!([
            let_in.node.to_string(),
            let_in.admitted_by.to_string(),
            let_in.kept,
        ])
    });
    let removed = review.removed.iter().map(|dropped| {
        json!([
            dropped.node.to_string(),
            dropped.removed_by.to_string(),
            dropped.undone,
            dropped.trusted_after,
        ])
    });
    let unread = review.unread.iter().map(NodeId::to_string);
    let said = json!([
        review.node.to_string(),
        choices.reason.map(|given| reason(given).as_str()),
        texts(&choices.keep),
        texts(&choices.undo),
        admitted.collect::<Vec<_>>(),
        removed.collect::<Vec<_>>(),
        unread.collect::<Vec<_>>(),
    ]);
    let digest = Sha256::digest(said.to_string());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

// spec: MSHM#listing-invites
pub fn entry_of(node: &Node, invite: &grove::state::Invite) -> mesh::Invite {
    mesh::Invite {
        invite_id: invite.id.to_string(),
        node_type: node_type(invite.node_type),
        issued_at: timestamp(invite.issued_at),
        expires_at: timestamp(invite.expires_at),
        held_for: invite.held_for.map(|held_for| summary(node, held_for)),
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
        .map_err(|_| OiError::invalid(format!("{text:?} is neither a node ID nor a mesh name")))
}

/// Where to reach a node, as somebody gave it.
// spec: MSHM#shared-forms
pub fn place(text: &str) -> Result<Place, OiError> {
    text.trim()
        .parse()
        .map_err(|error: ParsePlaceError| OiError::invalid(error.to_string()))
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
pub fn happened(what: &Happening) -> MeshChange {
    match what {
        Happening::InviteIssued {
            invite,
            node_type: of,
            expires_at,
        } => MeshChange::InviteIssued {
            invite_id: invite.to_string(),
            node_type: node_type(*of),
            expires_at: timestamp(*expires_at),
        },
        Happening::InviteCancelled { invite } => MeshChange::InviteCancelled {
            invite_id: invite.to_string(),
        },
        Happening::NodeAdmitted {
            node,
            node_type: of,
            invite,
        } => MeshChange::NodeAdmitted {
            node_id: node.to_string(),
            node_type: node_type(*of),
            invite_id: invite.map(|invite| invite.to_string()),
        },
        Happening::Joined {
            node,
            node_type: of,
        } => MeshChange::Joined {
            node_id: node.to_string(),
            node_type: node_type(*of),
        },
        Happening::Left { node, previous } => MeshChange::Left {
            node_id: node.to_string(),
            previous_node_id: previous.map(|node| node.to_string()),
        },
        Happening::NodeRemoved {
            node,
            signer,
            reason: why,
        } => MeshChange::NodeRemoved {
            node_id: node.to_string(),
            signer: signer.to_string(),
            reason: why.map(reason),
        },
        Happening::RemovalUndone { node, signer } => MeshChange::RemovalUndone {
            node_id: node.to_string(),
            signer: signer.to_string(),
        },
        Happening::RemovalPending {
            node,
            signer,
            reason: why,
        } => MeshChange::RemovalPending {
            node_id: node.to_string(),
            signer: signer.to_string(),
            reason: why.map(reason),
        },
        Happening::RemovalDismissed { node } => MeshChange::RemovalDismissed {
            node_id: node.to_string(),
        },
        Happening::SecretRotated => MeshChange::SecretRotated,
        Happening::FormerSecretsEnded { count } => MeshChange::FormerSecretsEnded { count: *count },
        Happening::PrimaryChanged { node } => MeshChange::PrimaryIdentityChanged {
            node_id: node.to_string(),
        },
        Happening::IdentityGivenUp { node } => MeshChange::IdentityGivenUp {
            node_id: node.to_string(),
        },
    }
}

// spec: MSHM#exposed-service-objects
pub fn protocol(of: services::Protocol) -> Protocol {
    match of {
        services::Protocol::Tcp => Protocol::Tcp,
        services::Protocol::Udp => Protocol::Udp,
    }
}

// spec: MSHM#exposed-service-objects
pub fn protocol_name(of: Protocol) -> services::Protocol {
    match of {
        Protocol::Tcp => services::Protocol::Tcp,
        Protocol::Udp => services::Protocol::Udp,
    }
}

// spec: MSHM#listing-connections
pub fn refused_for(why: Refusal) -> services::RefusedFor {
    match why {
        Refusal::NotOffered => services::RefusedFor::NotOffered,
        Refusal::TargetRefused => services::RefusedFor::TargetRefused,
        Refusal::TargetUnreachable => services::RefusedFor::TargetUnreachable,
        Refusal::NodeUnreachable => services::RefusedFor::NodeUnreachable,
        Refusal::NotUnderstood => services::RefusedFor::NotUnderstood,
    }
}
