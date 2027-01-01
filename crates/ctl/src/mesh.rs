//! The mesh the host is in, and which nodes it trusts.

use std::io;

use clap::{ArgGroup, Args, Subcommand};
use seedling_protocol::{
    client::OiClient,
    mesh::{
        AddIdentityParams, AddressesParams, CancelInviteParams, Choices, DescribeParams,
        DismissParams, EndFormerResult, IdentityRef, Invite, IssueInviteParams, IssuedInvite,
        JoinOutcome, JoinParams, JoinResult, LeaveResult, NamesParams, NodeSummary, NodeType,
        NodesResult, Reason, RelayedPair, RelayingParams, RemovalParams, RemovalsResult,
        RemoveParams, Review, StatusResult, TicketText,
    },
};
use serde::Serialize;
use serde_json::{Value, json};

use super::{
    input::given_or_stdin,
    output::{UNDETERMINED, one_line},
    refuse, request,
};

mod connections;
mod services;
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
    /// Show how this server relays traffic between other nodes, and for whom
    Relaying {
        #[command(subcommand)]
        command: Option<RelayingCommand>,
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
    /// The services that nodes of the mesh offer each other
    Services {
        #[command(subcommand)]
        command: services::ServicesCommand,
    },
    /// The log of connections to and from services over the mesh
    Connections {
        #[command(subcommand)]
        command: connections::ConnectionsCommand,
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
    /// Keep every node it let in that the review lists
    #[arg(long, conflicts_with = "keep")]
    keep_all: bool,
    /// A node it removed, to bring back
    #[arg(long, value_name = "NODE")]
    undo: Vec<String>,
    /// Bring back every node it removed that the review lists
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
pub(super) enum RelayingCommand {
    /// Relay for nodes that cannot reach each other directly
    On,
    /// Stop relaying, which cuts off nodes with no other way to each other
    Off {
        /// Stop; without it, nothing is changed
        #[arg(long)]
        yes: bool,
    },
    /// Set the most to relay, for every pair of nodes together
    #[command(group(ArgGroup::new("most").required(true).args(["limit", "clear"])))]
    Limit {
        #[arg(value_name = "Mbit/s", value_parser = megabits)]
        limit: Option<u64>,
        /// Have no limit
        #[arg(long)]
        clear: bool,
    },
}

/// Read a rate in Mbit/s, as bits per second.
fn megabits(text: &str) -> Result<u64, String> {
    let bits = text.parse::<f64>().map_err(|e| e.to_string())? * 1e6;
    match bits.round() {
        bits if (1.0..1e18).contains(&bits) => Ok(bits as u64),
        _ => Err("give a rate above 0".into()),
    }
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

// spec: CLI#mesh
fn needs_yes(yes: bool, consequence: &str) {
    super::needs_yes(yes, consequence, "do it");
}

/// Make a request whose answer says only that it was done.
async fn send(client: &OiClient, method: &str, params: impl Serialize) -> Result<(), String> {
    request::<Value>(client, method, params).await.map(drop)
}

async fn status(client: &OiClient) -> Result<StatusResult, String> {
    request(client, "/mesh/status", json!({})).await
}

fn shown(result: io::Result<()>) -> Result<(), String> {
    result.map_err(|e| format!("writing the answer: {e}"))
}

// spec: CLI#mesh
pub(super) async fn dispatch(client: &OiClient, command: MeshCommand) -> Result<(), String> {
    let out = &mut io::stdout();
    match command {
        MeshCommand::Status => shown(show::status(&status(client).await?, out)),
        MeshCommand::Nodes => {
            let nodes: NodesResult = request(client, "/mesh/nodes/list", json!({})).await?;
            shown(show::nodes(&nodes, out))
        }
        MeshCommand::Describe { description, .. } => {
            send(client, "/mesh/describe", DescribeParams { description }).await
        }
        MeshCommand::Addresses { node, addresses } => {
            send(
                client,
                "/mesh/nodes/addresses",
                AddressesParams { node, addresses },
            )
            .await
        }
        MeshCommand::Names { names } => send(client, "/mesh/names", NamesParams { names }).await,
        MeshCommand::Relaying { command } => relaying(client, command).await,
        MeshCommand::Invite {
            member,
            addresses,
            days,
        } => {
            let invite = IssueInviteParams {
                node_type: match member {
                    true => NodeType::HostMember,
                    false => NodeType::HostSigner,
                },
                addresses,
                days,
            };
            let issued: IssuedInvite = request(client, "/mesh/invites/issue", invite).await?;
            shown(show::ticket(&issued, out, &mut io::stderr()))
        }
        MeshCommand::Invites { command } => invites(client, command).await,
        MeshCommand::Join { ticket, confirmed } => {
            let ticket = TicketText(given_or_stdin(ticket, "ticket").await?);
            let join = JoinParams {
                ticket,
                confirmed: confirmed.clone(),
            };
            let joined: JoinResult = request(client, "/mesh/join", join).await?;
            shown(show::joined(&joined, out))?;
            match joined.outcome {
                JoinOutcome::Joined | JoinOutcome::Renewed => Ok(()),
                JoinOutcome::Unconfirmed => refuse(&show::how_to_confirm(&joined, &confirmed)),
            }
        }
        MeshCommand::Remove(args) => remove(client, args).await,
        MeshCommand::Removals { command: None } => {
            let removals: RemovalsResult =
                request(client, "/mesh/removals/list", json!({})).await?;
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
            send(client, "/mesh/removals/dismiss", DismissParams { node }).await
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
        MeshCommand::RotateSecret => send(client, "/mesh/secret/rotate", json!({})).await,
        MeshCommand::EndFormerSecrets { yes } => {
            shown(show::behind(&status(client).await?, out))?;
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
        MeshCommand::Services { command } => services::dispatch(client, command).await,
        MeshCommand::Connections { command } => connections::dispatch(client, command).await,
        MeshCommand::Discard { yes } => {
            needs_yes(
                yes,
                "This server will discard the mesh keys and state it cannot read, and begin a \
                 mesh of its own as a new node. It needs a new invite to come back to the others.",
            );
            send(client, "/mesh/discard", json!({})).await
        }
        MeshCommand::ReplaceProcess { yes } => {
            needs_yes(
                yes,
                "Every mesh connection of this server will close and be made again, along with \
                 whatever is carried over them.",
            );
            let now: Value = request(client, "/mesh/process/replace", json!({})).await?;
            let version = now["version"].as_str().unwrap_or(UNDETERMINED);
            println!("The mesh process is running version {}", one_line(version));
            Ok(())
        }
    }
}

// spec: CLI#mesh
async fn relaying(client: &OiClient, command: Option<RelayingCommand>) -> Result<(), String> {
    let out = &mut io::stdout();
    let pairs = async || -> Result<Vec<RelayedPair>, String> {
        request(client, "/mesh/relaying/list", json!({})).await
    };
    let set = async |params: RelayingParams| send(client, "/mesh/relaying/set", params).await;
    match command {
        None => {
            let status = status(client).await?;
            let Some(relaying) = status.relaying else {
                let problem = status.problem.as_deref().unwrap_or(UNDETERMINED);
                return Err(one_line(problem));
            };
            shown(show::relaying(&relaying, &pairs().await?, out))
        }
        Some(RelayingCommand::On) => {
            set(RelayingParams {
                enabled: Some(true),
                limit: None,
            })
            .await
        }
        Some(RelayingCommand::Off { yes }) => {
            shown(show::cut_off(&pairs().await?, out))?;
            needs_yes(yes, "This server would no longer relay for other nodes.");
            set(RelayingParams {
                enabled: Some(false),
                limit: None,
            })
            .await
        }
        Some(RelayingCommand::Limit { limit, .. }) => {
            set(RelayingParams {
                enabled: None,
                limit: Some(limit),
            })
            .await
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
            let cancelled = CancelInviteParams { invite_id: id };
            send(client, "/mesh/invites/cancel", cancelled).await
        }
    }
}

async fn identities(client: &OiClient, command: IdentitiesCommand) -> Result<(), String> {
    match command {
        IdentitiesCommand::Add { ticket } => {
            let added = AddIdentityParams {
                ticket: ticket.map(TicketText),
            };
            let added: IdentityRef = request(client, "/mesh/identities/add", added).await?;
            println!("{}", one_line(&added.node_id));
            Ok(())
        }
        IdentitiesCommand::MakePrimary { node } => {
            let identity = IdentityRef { node_id: node };
            send(client, "/mesh/identities/make-primary", identity).await
        }
        IdentitiesCommand::GiveUp { node, yes } => {
            needs_yes(
                yes,
                "The identity's key will be discarded, and nothing can use the identity again.",
            );
            let identity = IdentityRef { node_id: node };
            let left: LeaveResult = request(client, "/mesh/identities/give-up", identity).await?;
            shown(show::told(
                &left,
                "the identity is given up",
                &mut io::stdout(),
            ))
        }
    }
}

/// Whether the server lists the node as one that it cannot read, whose type can
/// be known all the same.
// spec: MSHM#listing-nodes
async fn is_unread(client: &OiClient, node: &NodeSummary) -> Result<bool, String> {
    let listed: NodesResult = request(client, "/mesh/nodes/list", json!({})).await?;
    let mut listed = listed.nodes.iter();
    Ok(listed.any(|listed| listed.unread && listed.node.node_id == node.node_id))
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
        request(client, "/mesh/removals/review", removal).await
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
    let by = status(client).await?.node_type;
    let is_unread = is_unread(client, &now.node).await?;
    shown(show::review(
        &now,
        by,
        &removal.choices,
        is_unread,
        &mut io::stdout(),
    ))?;
    let Some(review) = review.filter(|_| yes) else {
        refuse(&format!(
            "Nothing has changed. Run again with --yes --review {} to do it.",
            one_line(&now.review)
        ));
    };
    send(
        client,
        "/mesh/removals/add",
        RemoveParams { removal, review },
    )
    .await
}

#[cfg(test)]
mod tests;
