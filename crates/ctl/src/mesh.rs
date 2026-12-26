//! The mesh the host is in, and which nodes it trusts.

use std::io;

use clap::{ArgGroup, Args, Subcommand};
use seedling_protocol::{
    client::OiClient,
    mesh::{
        AddIdentityParams, AddressesParams, CancelInviteParams, Choices, DescribeParams,
        DismissParams, EndFormerResult, IdentityRef, Invite, IssueInviteParams, IssuedInvite,
        JoinOutcome, JoinParams, JoinResult, LeaveResult, NamesParams, Node, NodeType, Reason,
        Removal, RemovalParams, RemoveParams, Review, StatusResult, TicketText,
    },
};
use serde::Serialize;
use serde_json::{Value, json};

use super::{input::given_or_stdin, logs::one_line, refuse, request};

mod show;

#[derive(Subcommand)]
pub(super) enum MeshCommand {
    /// Show this server's own place in its mesh
    Status,
    /// List the servers and devices this server trusts, and how each is reached
    Nodes,
    /// Set the description other nodes show for this server
    #[command(group(ArgGroup::new("text").required(true).args(["description", "clear"])))]
    Describe {
        description: Option<String>,
        /// Have none
        #[arg(long)]
        clear: bool,
    },
    /// Set the further addresses to try a node at, replacing any given before
    Addresses {
        /// The node, by its mesh name or node ID
        node: String,
        /// IP addresses or DNS names, each with or without a port; none to
        /// clear them
        addresses: Vec<String>,
    },
    /// Set the DNS names this server announces itself at, replacing any given
    /// before
    Names {
        /// None to announce no names
        names: Vec<String>,
    },
    /// Create a ticket that another server joins with, written alone to
    /// standard output
    Invite {
        /// For a server that cannot let others in; without it, the ticket is
        /// for a Seedling server, which can
        #[arg(long)]
        member: bool,
        /// A further address or DNS name to reach this server at, ahead of
        /// those it announces
        #[arg(long = "address", value_name = "ADDRESS")]
        addresses: Vec<String>,
        /// How many days the ticket lasts, from 1 to 30
        #[arg(long, default_value_t = IssueInviteParams::default().days)]
        days: u32,
    },
    /// The invites that are neither used nor expired
    Invites {
        #[command(subcommand)]
        command: InvitesCommand,
    },
    /// Join another server with a ticket from it
    Join {
        /// The ticket; read from standard input when absent
        ticket: Option<String>,
        /// A server that would come with the other one, which you agree to trust
        #[arg(long = "confirm", value_name = "NODE")]
        confirmed: Vec<String>,
    },
    /// Cut off a server or a device, or agree to another server's removal of
    /// one
    Remove(RemoveArgs),
    /// List the nodes that have been removed, those awaiting you first
    Removals {
        #[command(subcommand)]
        command: Option<RemovalsCommand>,
    },
    /// Leave the mesh, and begin one of this server's own
    Leave {
        /// Leave; without it, nothing is sent
        #[arg(long)]
        yes: bool,
    },
    /// Give the mesh a new stealth secret
    RotateSecret,
    /// Drop the old stealth secret, which stops working
    EndFormerSecrets {
        /// End them; without it, nothing is changed
        #[arg(long)]
        yes: bool,
    },
    /// The identities this server has in the mesh
    Identities {
        #[command(subcommand)]
        command: IdentitiesCommand,
    },
    /// Discard keys and state that cannot be read, and begin again as a new
    /// node
    Discard {
        /// Discard them; without it, nothing is sent
        #[arg(long)]
        yes: bool,
    },
    /// Replace the running mesh process with the installed version
    ReplaceProcess {
        /// Replace it; without it, nothing is sent
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Args)]
pub(super) struct RemoveArgs {
    /// The node, by its mesh name or node ID
    node: String,
    /// Replaced or returned: the nodes it let in stay
    #[arg(long, conflicts_with = "revoked")]
    retired: bool,
    /// Lost or stolen: choose which of the nodes it let in stay
    #[arg(long)]
    revoked: bool,
    /// A node it let in, to keep
    #[arg(long, value_name = "NODE")]
    keep: Vec<String>,
    /// Keep every node it let in
    #[arg(long, conflicts_with = "keep")]
    keep_all: bool,
    /// A device it removed, to bring back
    #[arg(long, value_name = "NODE")]
    undo: Vec<String>,
    /// Bring back every device it removed
    #[arg(long, conflicts_with = "undo")]
    undo_all: bool,
    /// The review you agreed to, as shown without --yes
    #[arg(long, value_name = "REVIEW")]
    review: Option<String>,
    /// Remove the node; without it, nothing is changed
    #[arg(long, requires = "review")]
    yes: bool,
}

#[derive(Subcommand)]
pub(super) enum InvitesCommand {
    List,
    /// Cancel an invite, so that its ticket lets nobody in
    Cancel {
        id: String,
        /// Cancel it; without it, nothing is sent
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum RemovalsCommand {
    /// Keep a server that another server has removed
    Dismiss {
        /// The node, by its mesh name or node ID
        node: String,
        /// Keep it; without it, nothing is sent
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum IdentitiesCommand {
    /// Add an identity
    Add {
        /// A ticket from a host signer of the mesh, which a host member needs
        ticket: Option<String>,
    },
    /// Let others in and remove them as another of this server's identities
    MakePrimary {
        /// The identity, by its mesh name or node ID
        node: String,
    },
    /// Give an identity up for good
    GiveUp {
        /// The identity, by its mesh name or node ID
        node: String,
        /// Give it up; without it, nothing is sent
        #[arg(long)]
        yes: bool,
    },
}

/// Go no further with what an operator hasn't confirmed, saying what it would
/// do.
// spec: CLI#mesh
fn needs_yes(yes: bool, consequence: &str) {
    if !yes {
        refuse(&format!("{consequence} Run again with --yes to do it."));
    }
}

fn params(of: impl Serialize) -> Result<Value, String> {
    serde_json::to_value(of).map_err(|e| e.to_string())
}

fn shown(result: io::Result<()>) -> Result<(), String> {
    result.map_err(|e| format!("writing the answer: {e}"))
}

// spec: CLI#mesh
pub(super) async fn dispatch(client: &OiClient, command: MeshCommand) -> Result<(), String> {
    let out = &mut io::stdout();
    match command {
        MeshCommand::Status => {
            let status: StatusResult = request(client, "/mesh/status", json!({})).await?;
            shown(show::status(&status, out))
        }
        MeshCommand::Nodes => {
            let nodes: Vec<Node> = request(client, "/mesh/nodes/list", json!({})).await?;
            shown(show::nodes(&nodes, out))
        }
        MeshCommand::Describe { description, .. } => {
            let description = params(DescribeParams { description })?;
            request::<Value>(client, "/mesh/describe", description).await?;
            Ok(())
        }
        MeshCommand::Addresses { node, addresses } => {
            let addresses = params(AddressesParams { node, addresses })?;
            request::<Value>(client, "/mesh/nodes/addresses", addresses).await?;
            Ok(())
        }
        MeshCommand::Names { names } => {
            let names = params(NamesParams { names })?;
            request::<Value>(client, "/mesh/names", names).await?;
            Ok(())
        }
        MeshCommand::Invite {
            member,
            addresses,
            days,
        } => {
            let invite = params(IssueInviteParams {
                node_type: match member {
                    true => NodeType::HostMember,
                    false => NodeType::HostSigner,
                },
                addresses,
                days,
            })?;
            let issued: IssuedInvite = request(client, "/mesh/invites/issue", invite).await?;
            shown(show::ticket(&issued, out, &mut io::stderr()))
        }
        MeshCommand::Invites { command } => invites(client, command).await,
        MeshCommand::Join { ticket, confirmed } => {
            let ticket = TicketText(given_or_stdin(ticket, "ticket").await?);
            let join = params(JoinParams { ticket, confirmed })?;
            let joined: JoinResult = request(client, "/mesh/join", join).await?;
            shown(show::joined(&joined, out))?;
            match joined.outcome {
                JoinOutcome::Joined | JoinOutcome::Renewed => Ok(()),
                JoinOutcome::Unconfirmed => refuse(&show::how_to_confirm(&joined)),
            }
        }
        MeshCommand::Remove(args) => remove(client, args).await,
        MeshCommand::Removals { command: None } => {
            let removals: Vec<Removal> = request(client, "/mesh/removals/list", json!({})).await?;
            shown(show::removals(&removals, out))
        }
        MeshCommand::Removals {
            command: Some(RemovalsCommand::Dismiss { node, yes }),
        } => {
            needs_yes(
                yes,
                &format!(
                    "This server will go on trusting {}, whoever removes it. `mesh remove` still \
                     removes it later.",
                    one_line(&node)
                ),
            );
            let dismissed = params(DismissParams { node })?;
            request::<Value>(client, "/mesh/removals/dismiss", dismissed).await?;
            Ok(())
        }
        MeshCommand::Leave { yes } => {
            needs_yes(
                yes,
                "This server will be cut off from the whole mesh, and begin one of its own. It \
                 needs a new invite to come back.",
            );
            let left: LeaveResult = request(client, "/mesh/leave", json!({})).await?;
            shown(show::told(&left, "this server has left", out))
        }
        MeshCommand::RotateSecret => {
            request::<Value>(client, "/mesh/secret/rotate", json!({})).await?;
            Ok(())
        }
        MeshCommand::EndFormerSecrets { yes } => {
            let status: StatusResult = request(client, "/mesh/status", json!({})).await?;
            shown(show::behind(&status, out))?;
            needs_yes(
                yes,
                "The old stealth secret will stop working on every server.",
            );
            let ended: EndFormerResult =
                request(client, "/mesh/secret/end-former", json!({})).await?;
            println!("Old stealth secrets dropped: {}", ended.ended);
            Ok(())
        }
        MeshCommand::Identities { command } => identities(client, command).await,
        MeshCommand::Discard { yes } => {
            needs_yes(
                yes,
                "This server will discard the mesh keys and state it cannot read, and begin a \
                 mesh of its own as a new node. It needs a new invite to come back to the others.",
            );
            request::<Value>(client, "/mesh/discard", json!({})).await?;
            Ok(())
        }
        MeshCommand::ReplaceProcess { yes } => {
            needs_yes(
                yes,
                "Every mesh connection of this server will close and be made again, along with \
                 whatever is carried over them.",
            );
            let now: Value = request(client, "/mesh/process/replace", json!({})).await?;
            let version = now["version"].as_str().unwrap_or("undetermined");
            println!("The mesh process is running version {}", one_line(version));
            Ok(())
        }
    }
}

async fn invites(client: &OiClient, command: InvitesCommand) -> Result<(), String> {
    match command {
        InvitesCommand::List => {
            let invites: Vec<Invite> = request(client, "/mesh/invites/list", json!({})).await?;
            shown(show::invites(&invites, &mut io::stdout()))
        }
        InvitesCommand::Cancel { id, yes } => {
            needs_yes(yes, "The invite's ticket will no longer let anyone in.");
            let cancelled = params(CancelInviteParams { invite_id: id })?;
            request::<Value>(client, "/mesh/invites/cancel", cancelled).await?;
            Ok(())
        }
    }
}

async fn identities(client: &OiClient, command: IdentitiesCommand) -> Result<(), String> {
    match command {
        IdentitiesCommand::Add { ticket } => {
            let added = params(AddIdentityParams {
                ticket: ticket.map(TicketText),
            })?;
            let added: IdentityRef = request(client, "/mesh/identities/add", added).await?;
            println!("{}", one_line(&added.node_id));
            Ok(())
        }
        IdentitiesCommand::MakePrimary { node } => {
            let identity = params(IdentityRef { node_id: node })?;
            request::<Value>(client, "/mesh/identities/make-primary", identity).await?;
            Ok(())
        }
        IdentitiesCommand::GiveUp { node, yes } => {
            needs_yes(
                yes,
                "The identity's key will be discarded, and nothing can use the identity again.",
            );
            let identity = params(IdentityRef { node_id: node })?;
            let left: LeaveResult = request(client, "/mesh/identities/give-up", identity).await?;
            shown(show::told(
                &left,
                "the identity is given up",
                &mut io::stdout(),
            ))
        }
    }
}

// spec: CLI#mesh
async fn remove(client: &OiClient, args: RemoveArgs) -> Result<(), String> {
    let RemoveArgs {
        node,
        retired,
        revoked,
        keep,
        keep_all,
        undo,
        undo_all,
        review,
        yes,
    } = args;
    let reason = match (retired, revoked) {
        (true, _) => Some(Reason::Retired),
        (_, true) => Some(Reason::Revoked),
        _ => None,
    };
    let mut removal = RemovalParams {
        node,
        choices: Choices { reason, keep, undo },
    };
    let ask = async |removal: &RemovalParams| -> Result<Review, String> {
        request(client, "/mesh/removals/review", params(removal)?).await
    };
    let mut now = ask(&removal).await?;
    if keep_all {
        let nodes = now.admitted.iter().map(|let_in| &let_in.node.node_id);
        removal.choices.keep = nodes.cloned().collect();
        now = ask(&removal).await?;
    }
    // Which removals there are to undo depends on which signers are kept.
    if undo_all {
        let nodes = now.removed.iter().map(|removed| &removed.node.node_id);
        removal.choices.undo = nodes.cloned().collect();
        now = ask(&removal).await?;
    }
    let status: StatusResult = request(client, "/mesh/status", json!({})).await?;
    let by = status.node_type;
    shown(show::review(&now, by, reason, &mut io::stdout()))?;
    let Some(review) = review.filter(|_| yes) else {
        refuse(&format!(
            "Nothing has changed. Run again with --yes --review {} to do it.",
            one_line(&now.review)
        ));
    };
    let made = params(RemoveParams { removal, review })?;
    request::<Value>(client, "/mesh/removals/add", made).await?;
    Ok(())
}

#[cfg(test)]
mod tests;
