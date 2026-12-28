//! How what the node refuses is put to an operator.

use std::net::SocketAddr;

use grove::{
    node::{ChangeError, InviteError, JoinError, Node, NodeError, Refusal},
    ticket::Ticket,
    trust::ReviewError,
};
use seedling_protocol::error::{ErrorCode, OiError};

use crate::{connections::LogError, forms::summary, store::StoreError};

fn refused(message: impl Into<String>) -> OiError {
    OiError::new(ErrorCode::MeshRefused, message)
}

pub(super) fn busy() -> OiError {
    refused("this server is leaving its mesh, or an operator is changing something else about it")
}

pub(super) fn unreadable_ticket(error: grove::ticket::ParseTicketError) -> OiError {
    OiError::invalid(format!("the ticket cannot be read: {error}"))
}

pub(super) fn cannot_listen(error: std::io::Error) -> OiError {
    OiError::internal(format!(
        "this server cannot listen on the mesh port: {error}"
    ))
}

pub(super) fn of_store(error: StoreError) -> OiError {
    OiError::internal(format!("the state of the mesh could not be saved: {error}"))
}

// spec: MSHM#listing-connections
pub(super) fn of_log(error: LogError) -> OiError {
    OiError::internal(format!("the connection log cannot be used: {error}"))
}

pub(super) fn of_node(error: NodeError) -> OiError {
    match error {
        NodeError::NotHostSigner => refused(
            "this server is a host member, and only a host signer changes the stealth secret",
        ),
        other => OiError::internal(other),
    }
}

pub(super) fn of_invite(error: InviteError) -> OiError {
    match error {
        InviteError::NotAllowed => {
            refused("this server is a host member, which cannot let others in")
        }
        InviteError::Lasts => OiError::invalid(error.to_string()),
        // spec: MSHM#issuing-an-invite
        InviteError::NowhereToGo => OiError::invalid(
            "this server has no address or name that the mesh uses, so give one for the ticket, \
             or have this server announce a DNS name",
        ),
        InviteError::State { source } => OiError::internal(source),
    }
}

pub(super) fn of_review(on: &Node, error: ReviewError) -> OiError {
    let called = |node| summary(on, node).called();
    match error {
        ReviewError::UnknownNode { node } => {
            OiError::not_found(format!("this server knows of no node {}", called(node)))
        }
        ReviewError::Itself { node } => {
            OiError::invalid(format!("{} is this server itself", called(node)))
        }
        ReviewError::Gone { node } => OiError::invalid(format!(
            "{} has been removed already, or has left",
            called(node)
        )),
        ReviewError::NotAllowed { node } => {
            refused(format!("this server may not remove {}", called(node)))
        }
        ReviewError::NoReason { node } => OiError::invalid(format!(
            "{} can let others in, so say whether it was replaced or returned (retired), or lost \
             or stolen (revoked)",
            called(node)
        )),
        ReviewError::NeedlessReason { node } => OiError::invalid(format!(
            "{} cannot let others in, so it is removed as neither retired nor revoked",
            called(node)
        )),
        ReviewError::NoSuchChoice { node } => OiError::invalid(format!(
            "this removal leaves nothing to choose about {}",
            called(node)
        )),
    }
}

pub(super) fn of_change(on: &Node, error: ChangeError) -> OiError {
    let called = |node| summary(on, node).called();
    match error {
        ChangeError::Review { source } => of_review(on, source),
        ChangeError::Outdated => OiError::invalid(
            "what this comes to has changed since it was reviewed, so review it again",
        ),
        ChangeError::NotHostSigner => {
            refused("this server is a host member, which cannot let in an identity, even its own")
        }
        ChangeError::NotPending { node } => OiError::invalid(format!(
            "no other server's removal of {} awaits a decision here",
            called(node)
        )),
        ChangeError::NotSpare { node } => OiError::invalid(format!(
            "{} is not an identity that this server can do without",
            called(node)
        )),
        ChangeError::State { source } => OiError::internal(source),
    }
}

/// Say why a ticket came to nothing, and which of the two hosts it was that
/// refused.
// spec: MSHM#joining
pub(super) fn of_join(error: JoinError, ticket: &Ticket) -> OiError {
    match error {
        JoinError::Own => OiError::invalid("this server issued that ticket itself"),
        JoinError::NoAnswer { left_out } => unreachable(ticket, "nothing answered at", &left_out),
        JoinError::CutOff => {
            unreachable(ticket, "the exchange was cut off with the server at", &[])
        }
        JoinError::RefusedByPeer { refusal } => {
            refused(format!("the other server refused: {}", why(refusal, "it")))
        }
        JoinError::RefusedHere {
            refusal: Refusal::Busy,
        } => busy(),
        JoinError::RefusedHere { refusal } => refused(format!(
            "this server refused: {}",
            why(refusal, "this server")
        )),
        JoinError::Unacceptable { reason } => refused(format!(
            "this server refused the one that answered: {reason}"
        )),
        JoinError::State { source } => OiError::internal(source),
        JoinError::Node { source } => of_node(source),
        other => OiError::internal(other),
    }
}

// spec: MSHM#joining
fn unreachable(ticket: &Ticket, what: &str, left_out: &[SocketAddr]) -> OiError {
    let addresses = ticket.addresses.iter();
    let addresses = addresses.filter(|address| !left_out.contains(address));
    let names = ticket.names.iter().map(ToString::to_string);
    let tried: Vec<_> = addresses.map(ToString::to_string).chain(names).collect();
    let mut said = Vec::new();
    if !tried.is_empty() {
        said.push(format!("{what} {}.", tried.join(", ")));
    }
    if !left_out.is_empty() {
        let left_out: Vec<_> = left_out.iter().map(ToString::to_string).collect();
        said.push(format!(
            "This server did not try {}, which it reaches by a network interface that the mesh \
             does not use. The two servers need another route to join.",
            left_out.join(", ")
        ));
    }
    said.push(format!(
        "Any firewall on the way has to allow UDP port {}. \
         A ticket that has expired, or that was used or cancelled, gets no answer either.",
        grove::address::MESH_PORT
    ));
    OiError::new(ErrorCode::MeshUnreachable, said.join(" "))
}

fn why(refusal: Refusal, whoever: &str) -> String {
    match refusal {
        Refusal::Ticket => {
            "the ticket has been used, or no longer lets in a server of this type".into()
        }
        Refusal::OtherEnvironment => {
            "the two are in meshes of different Canopy environments".into()
        }
        Refusal::Removed => format!(
            "the other has left the mesh, or was removed by {whoever} or by one that {whoever} \
             trusts"
        ),
        Refusal::AddressTaken => "another node has the same mesh address".into(),
        Refusal::Busy => format!("{whoever} is joining another, or is leaving its mesh"),
        Refusal::HostMember => {
            "it trusts other nodes already, and is a host member, which cannot let others in".into()
        }
        Refusal::ForHostMember => {
            "the ticket is for a host member, and this server trusts other nodes already".into()
        }
        Refusal::NotInMesh => {
            "only a server of the same mesh can let in another identity, and the two do not \
             trust each other"
                .into()
        }
        Refusal::Unexplained => "it gave no reason that this version knows".into(),
    }
}
