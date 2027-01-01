//! How the mesh is written out for a person to read.

use std::{
    collections::BTreeSet,
    io::{self, Write},
};

use seedling_protocol::mesh::{
    AddressLeftOut, Choices, ExcludedNetwork, Invite, IssuedInvite, JoinOutcome, JoinResult,
    LeaveResult, MeshState, NodeSummary, NodeType, NodesResult, PathUse, Reason, RelaySettings,
    RelayedPair, Relaying, Removal, RemovalState, RemovalsResult, Review, Route, StatusResult,
};

use crate::{
    forward::format_bytes,
    output::{UNDETERMINED, one_line, time},
};

/// How a node is called: its description where it has one, and always the name
/// that commands take.
pub(super) fn name(node: &NodeSummary) -> String {
    one_line(&node.called())
}

/// What to say after a node that is dormant.
pub(super) fn dormant(node: &NodeSummary) -> &'static str {
    match node.dormant {
        true => ", not heard from in 30 days",
        false => "",
    }
}

/// These, and how many there are that the server did not name.
fn names(nodes: &[NodeSummary], unlisted: usize) -> String {
    let names: Vec<_> = nodes.iter().map(name).collect();
    match unlisted {
        0 => names.join(", "),
        more => format!("{} and {more} more", names.join(", ")),
    }
}

/// End a list with how many more there are, where the server had no room for
/// them.
// spec: MSHM#long-lists
// spec: CLI#mesh
pub(super) fn and_more(before: &str, unlisted: usize, out: &mut impl Write) -> io::Result<()> {
    match unlisted {
        0 => Ok(()),
        more => writeln!(out, "{before}and {more} more"),
    }
}

/// The same for nodes of a review, with what becomes of those that are not
/// among the nodes `chosen`, of which so many are `listed`.
// spec: CLI#mesh
fn and_more_of(
    unlisted: usize,
    chosen: &[String],
    listed: usize,
    unless_chosen: &str,
    out: &mut impl Write,
) -> io::Result<()> {
    let chosen: BTreeSet<_> = chosen.iter().collect();
    let chosen = chosen.len().saturating_sub(listed).min(unlisted);
    if unlisted > chosen {
        writeln!(out, "    {unless_chosen}: {} more", unlisted - chosen)?;
    }
    and_more("    ", chosen, out)
}

fn node_type(of: Option<NodeType>) -> String {
    of.map_or_else(
        || "unknown type".to_owned(),
        |of| of.as_str().replace('_', " "),
    )
}

// spec: MSHM#status
pub(super) fn status(status: &StatusResult, out: &mut impl Write) -> io::Result<()> {
    let state = match status.state {
        MeshState::Running => "running",
        MeshState::Unreadable => "unreadable",
        MeshState::Unusable => "unusable",
        MeshState::Unavailable => "unavailable",
    };
    writeln!(out, "State           {state}")?;
    if let Some(problem) = &status.problem {
        writeln!(out, "Problem         {}", one_line(problem))?;
    }
    let none = || "none".to_owned();
    let description = status.description.as_deref();
    writeln!(
        out,
        "Description     {}",
        description.map_or_else(none, one_line)
    )?;
    if let Some(alone) = status.alone {
        let alone = match alone {
            true => "alone, in a mesh of its own",
            false => "with other nodes",
        };
        writeln!(out, "Mesh            {alone}")?;
    }
    for identity in status.identities.iter().flatten() {
        writeln!(
            out,
            "Identity        {}  {}  {}{}\n                {}",
            one_line(&identity.mesh_name),
            node_type(identity.node_type),
            one_line(&identity.mesh_address),
            if identity.primary { "  primary" } else { "" },
            one_line(&identity.node_id),
        )?;
    }
    for address in status.addresses.iter().flatten() {
        let seen = match (address.learned, address.seen_at) {
            (true, Some(at)) => format!("  seen by other nodes, last at {}", time(at)),
            (true, None) => "  seen by other nodes".to_owned(),
            (false, _) => String::new(),
        };
        writeln!(out, "Address         {}{seen}", one_line(&address.address))?;
    }
    for name in status.names.iter().flatten() {
        writeln!(out, "DNS name        {}", one_line(name))?;
    }
    for node in status.canopy_nodes.iter().flatten() {
        writeln!(out, "Canopy          {}", name(node))?;
    }
    let margin = " ".repeat(16);
    and_more(&margin, status.canopy_nodes_unlisted.unwrap_or(0), out)?;
    if let Some(relaying) = &status.relaying {
        writeln!(out, "Relaying        {}", how_it_relays(relaying))?;
    }
    if let Some(at) = status.secret_changed_at {
        writeln!(out, "Stealth secret  changed at {}", time(at))?;
    }
    if status.former_secrets.is_some_and(|former| former > 0) {
        writeln!(
            out,
            "                the old one still works, until dropped"
        )?;
    }
    for node in status.secret_behind.iter().flatten() {
        writeln!(out, "                {} still has the old one", name(node))?;
    }
    and_more(&margin, status.secret_behind_unlisted.unwrap_or(0), out)
}

// spec: CLI#mesh
pub(super) fn nodes(listed: &NodesResult, out: &mut impl Write) -> io::Result<()> {
    let NodesResult { nodes, unlisted } = listed;
    if nodes.is_empty() && *unlisted == 0 {
        return writeln!(out, "This server is in a mesh of its own.");
    }
    for node in nodes {
        let last_connected = node.last_connected_at.map_or_else(
            || "never connected".to_owned(),
            |at| format!("last connected {}", time(at)),
        );
        let apart = "version does not work with this server's";
        let route = match node.route {
            _ if node.unread => {
                "let in by a newer version, so this server has to be upgraded first".to_owned()
            }
            Route::Direct => "connected".to_owned(),
            Route::Relayed => format!(
                "connected through {}",
                names(&node.relays, node.relays_unlisted)
            ),
            Route::Idle if node.incompatible => format!("idle, {apart}, {last_connected}"),
            Route::Idle => format!("idle, {last_connected}"),
            Route::None if node.incompatible => format!("{apart}, {last_connected}"),
            Route::None => format!("unreachable, {last_connected}"),
        };
        writeln!(
            out,
            "{}  {}  {route}",
            name(&node.node),
            node_type(node.node.node_type)
        )?;
        let heard = node.last_heard_at.map_or_else(|| "never".to_owned(), time);
        let dormant = dormant(&node.node);
        writeln!(out, "    last heard from {heard}{dormant}")?;
        let revoked = match node.admitted_by_revoked {
            true => ", since lost or stolen",
            false => "",
        };
        writeln!(out, "    let in by {}{revoked}", name(&node.admitted_by))?;
        writeln!(
            out,
            "    {}  {}",
            one_line(&node.mesh_address),
            one_line(&node.node.node_id)
        )?;
        for address in &node.addresses {
            writeln!(out, "    also tried at {}", one_line(address))?;
        }
        // spec: CLI#mesh
        // spec: MPRC#excluded-interfaces
        for (network, why) in [
            (ExcludedNetwork::Tailscale, "which lead over Tailscale"),
            (
                ExcludedNetwork::Containers,
                "which lead to this server's own containers",
            ),
        ] {
            let left_out = node.addresses_left_out.iter();
            let over: Vec<_> = left_out.filter(|at| at.network == network).collect();
            if !over.is_empty() {
                writeln!(out, "    not tried at these, {why}")?;
            }
            for AddressLeftOut { address, .. } in over {
                writeln!(out, "        {}", one_line(address))?;
            }
        }
        if !node.addresses_left_out.is_empty() {
            // Those given take the place of any before.
            let given = node.addresses.iter().map(|given| one_line(given));
            let given: String = given.map(|given| format!("{given} ")).collect();
            writeln!(
                out,
                "    To give it an address to be tried at, run: seedling-ctl mesh addresses {} \
                 {given}<address>",
                one_line(&node.node.node_id)
            )?;
        }
    }
    and_more("", *unlisted, out)
}

/// A rate given in bits per second.
fn rate(bits: u64) -> String {
    // Each unit starts where the one below would round to 1000.
    let (per, unit) = match bits {
        999_950_000.. => (1e9, "Gbit/s"),
        999_950.. => (1e6, "Mbit/s"),
        1_000.. => (1e3, "kbit/s"),
        _ => (1.0, "bit/s"),
    };
    let shown = format!("{:.1}", bits as f64 / per);
    format!("{} {unit}", shown.trim_end_matches(".0"))
}

// spec: MSHM#status
fn how_it_relays(relaying: &Relaying) -> String {
    let RelaySettings { enabled, limit } = relaying.settings;
    match (enabled, limit) {
        (true, Some(limit)) => format!("on, {} of {}", rate(relaying.rate), rate(limit)),
        (true, None) => format!("on, {}", rate(relaying.rate)),
        (false, Some(limit)) => format!("off, with a limit of {} while on", rate(limit)),
        (false, None) => "off".to_owned(),
    }
}

fn relayed(pairs: &[RelayedPair], out: &mut impl Write) -> io::Result<()> {
    for pair in pairs {
        let [one, other] = &pair.nodes;
        let usage = match pair.usage {
            PathUse::InUse => rate(pair.rate),
            PathUse::Backup => "backup".to_owned(),
        };
        writeln!(
            out,
            "    {} and {}  {usage}, {} in the last 24 hours",
            name(one),
            name(other),
            format_bytes(pair.carried)
        )?;
    }
    Ok(())
}

// spec: CLI#mesh
pub(super) fn relaying(
    relaying: &Relaying,
    pairs: &[RelayedPair],
    out: &mut impl Write,
) -> io::Result<()> {
    writeln!(out, "Relaying is {}.", how_it_relays(relaying))?;
    match pairs {
        [] => writeln!(out, "This server is relaying for no other nodes."),
        pairs => {
            writeln!(out, "This server is relaying between:")?;
            relayed(pairs, out)
        }
    }
}

/// Whom turning relaying off would leave without a path through this server.
// spec: CLI#mesh
pub(super) fn cut_off(pairs: &[RelayedPair], out: &mut impl Write) -> io::Result<()> {
    if pairs.is_empty() {
        return writeln!(out, "This server is relaying for no other nodes.");
    }
    writeln!(
        out,
        "This server is relaying between these, and any pair with no other path is cut off from \
         each other when it stops:"
    )?;
    relayed(pairs, out)
}

/// The ticket alone on `out`, and when it expires on `err`.
// spec: CLI#mesh
pub(super) fn ticket(
    issued: &IssuedInvite,
    out: &mut impl Write,
    err: &mut impl Write,
) -> io::Result<()> {
    writeln!(out, "{}", one_line(&issued.ticket.0))?;
    writeln!(
        err,
        "Lets in one server as a {}, until {}. Paste it into that server's Mesh page, or give it \
         to `seedling-ctl mesh join` there. Whoever has it can join.",
        node_type(Some(issued.invite.node_type)),
        time(issued.invite.expires_at)
    )
}

pub(super) fn invites(invites: &[Invite], out: &mut impl Write) -> io::Result<()> {
    if invites.is_empty() {
        return writeln!(out, "No invite is waiting to be used.");
    }
    for invite in invites {
        write!(
            out,
            "{}  {}  issued {}  expires {}",
            one_line(&invite.invite_id),
            node_type(Some(invite.node_type)),
            time(invite.issued_at),
            time(invite.expires_at)
        )?;
        match &invite.held_for {
            Some(node) => writeln!(out, "  being used by {}", name(node))?,
            None => writeln!(out)?,
        }
    }
    Ok(())
}

// spec: CLI#mesh
pub(super) fn joined(joined: &JoinResult, out: &mut impl Write) -> io::Result<()> {
    let node = name(&joined.node);
    match joined.outcome {
        JoinOutcome::Joined => writeln!(out, "This server and {node} have let each other in.")?,
        JoinOutcome::Renewed => writeln!(
            out,
            "This server and {node} already trusted each other. This server has the current \
             stealth secret."
        )?,
        JoinOutcome::Unconfirmed => writeln!(
            out,
            "{node} already trusts servers that this server does not. Joining it would have \
             this server, and those it is with, trust them too."
        )?,
    }
    let trusted = match joined.outcome {
        JoinOutcome::Unconfirmed => "would come to trust",
        JoinOutcome::Joined | JoinOutcome::Renewed => "now trusts",
    };
    if !joined.hosts.is_empty() {
        writeln!(out, "This server {trusted}:")?;
    }
    for host in &joined.hosts {
        writeln!(out, "    {}  {}", name(host), one_line(&host.node_id))?;
    }
    and_more("    ", joined.hosts_unlisted, out)?;
    if joined.devices > 0 {
        writeln!(out, "Devices in the other mesh: {}", joined.devices)?;
    }
    // spec: MSHM#joining
    if !joined.removed.is_empty() {
        writeln!(out, "This server has removed these, since {node} had:")?;
    }
    for host in &joined.removed {
        writeln!(out, "    {}  {}", name(host), one_line(&host.node_id))?;
    }
    and_more("    ", joined.removed_unlisted, out)
}

/// The command that agrees to every host in a result, and to those agreed to
/// before. The ticket is left out, since it lets whoever has it into the mesh.
// spec: CLI#mesh
// spec: MSHM#joining
pub(super) fn how_to_confirm(joined: &JoinResult, confirmed: &[String]) -> String {
    let listed = joined.hosts.iter().map(|host| &host.node_id);
    let before = confirmed.iter().filter(|before| {
        let mut listed = joined.hosts.iter();
        !listed.any(|host| [&host.node_id, &host.mesh_name].contains(before))
    });
    let unseen = joined.hosts_unlisted.saturating_sub(before.clone().count());
    let hosts: String = before
        .chain(listed)
        .map(|host| format!(" --confirm {}", one_line(host)))
        .collect();
    let so = match unseen {
        0 => "To join them, run:",
        _ => "To agree to these and be shown the rest, run:",
    };
    format!("Nothing has changed. {so}\n  seedling-ctl mesh join <ticket>{hosts}")
}

/// What a removal does to the node. One by a host member counts for that host
/// alone.
// spec: UI#mesh
fn consequence(of: &NodeSummary, by: Option<NodeType>) -> String {
    let node = name(of);
    match (by, of.node_type) {
        (Some(NodeType::HostMember), _) => {
            format!("This server cuts off {node}, and no other node does.")
        }
        (_, Some(NodeType::DeviceSigner | NodeType::DeviceMember)) => {
            format!("{node} is cut off from the whole mesh. It needs a new invite to come back.")
        }
        (_, Some(NodeType::HostSigner | NodeType::HostMember)) => format!(
            "This server cuts off {node} at once. Each other server does once its own operator \
             confirms. It needs a new invite to come back."
        ),
        (_, None) => format!(
            "This server cuts off {node} at once. Another server may wait for its own operator to \
             confirm. It needs a new invite to come back."
        ),
    }
}

/// Everything that a removal would do, of a node that the server may not be able
/// to read.
// spec: CLI#mesh
pub(super) fn review(
    review: &Review,
    by: Option<NodeType>,
    choices: &Choices,
    is_unread: bool,
    out: &mut impl Write,
) -> io::Result<()> {
    let of = &review.node;
    let reason = choices.reason;
    writeln!(out, "{}", consequence(of, by))?;
    // spec: UI#mesh
    match reason {
        Some(Reason::Retired) => {
            writeln!(out, "Replaced or returned: the nodes it let in stay.")?;
        }
        Some(Reason::Revoked) if review.admitted.is_empty() => {
            writeln!(
                out,
                "Lost or stolen: no node that this server trusts goes with it."
            )?;
        }
        Some(Reason::Revoked) => writeln!(
            out,
            "Lost or stolen: choose which of the nodes it let in stay, with --keep or --keep-all."
        )?,
        // spec: MSHM#reviewing-a-removal
        None if of.node_type.is_none() => writeln!(
            out,
            "It counts as lost or stolen unless --retired is given. No node that this server \
             trusts goes with it."
        )?,
        None => {}
    }
    // A member has neither let any node in nor removed one, and is given no reason.
    // spec: CLI#mesh
    let is_signer = of.node_type.is_none() || reason.is_some();
    if (is_unread || of.node_type.is_none()) && is_signer && reason != Some(Reason::Retired) {
        writeln!(
            out,
            "What it let in and removed is not settled here. A server on a newer version can \
             settle it, so remove it there instead if you have one."
        )?;
    }
    // Who let a node in, or removed it, is said where that isn't the node being
    // removed.
    let entry = |result, node: &NodeSummary, did, who: &NodeSummary| {
        let by = match who.node_id == of.node_id {
            true => String::new(),
            false => format!(", {did} by {}", name(who)),
        };
        let (called, of_type) = (name(node), node_type(node.node_type));
        let id = one_line(&node.node_id);
        format!("    {result}: {called}  {of_type}{by}  {id}")
    };
    // spec: MTRU#retired-and-revoked-signers
    if !review.unread.is_empty() {
        let only = match reason {
            Some(Reason::Retired) => "lets them in again or takes them over",
            Some(Reason::Revoked) | None => "lets them in again",
        };
        writeln!(
            out,
            "Nodes it let in with a newer version, which stay only where another server {only}:"
        )?;
    }
    for node in &review.unread {
        let of_type = node_type(node.node_type);
        writeln!(
            out,
            "    {}  {of_type}  {}",
            name(node),
            one_line(&node.node_id)
        )?;
    }
    and_more("    ", review.unread_unlisted, out)?;
    if !review.admitted.is_empty() {
        writeln!(out, "Nodes it let in:")?;
    }
    for let_in in &review.admitted {
        let result = match let_in.kept {
            true => "stays",
            false => "removed",
        };
        let line = entry(result, &let_in.node, "let in", &let_in.admitted_by);
        writeln!(out, "{line}")?;
    }
    let kept = review.admitted.iter().filter(|let_in| let_in.kept).count();
    and_more_of(
        review.admitted_unlisted,
        &choices.keep,
        kept,
        "removed",
        out,
    )?;
    if !review.removed.is_empty() {
        writeln!(out, "Nodes it removed, to undo with --undo or --undo-all:")?;
    }
    for removed in &review.removed {
        let result = match (removed.undone, removed.trusted_after) {
            (true, true) => "comes back",
            (true, false) => "stays removed, by another node as well",
            (false, _) => "stays removed",
        };
        let line = entry(result, &removed.node, "removed", &removed.removed_by);
        writeln!(out, "{line}")?;
    }
    let undone = review.removed.iter().filter(|removed| removed.undone);
    and_more_of(
        review.removed_unlisted,
        &choices.undo,
        undone.count(),
        "stays removed",
        out,
    )
}

// spec: CLI#mesh
pub(super) fn removals(listed: &RemovalsResult, out: &mut impl Write) -> io::Result<()> {
    let RemovalsResult { removals, unlisted } = listed;
    if removals.is_empty() && *unlisted == 0 {
        return writeln!(out, "No node has been removed.");
    }
    for removal in removals {
        let node = name(&removal.node);
        let has = if removal.signers.len() + removal.signers_unlisted == 1 {
            "has"
        } else {
            "have"
        };
        write!(
            out,
            "{} {has} removed {node}",
            names(&removal.signers, removal.signers_unlisted)
        )?;
        // spec: UI#mesh
        match removal.reason {
            Some(Reason::Retired) => writeln!(out, ", as replaced or returned.")?,
            Some(Reason::Revoked) => writeln!(out, ", as lost or stolen.")?,
            None => writeln!(out, ".")?,
        }
        writeln!(
            out,
            "    {}  {}",
            node_type(removal.node.node_type),
            one_line(&removal.node.node_id)
        )?;
        let so = match removal.state {
            RemovalState::Pending => "This server still trusts it, until you remove it here too.",
            RemovalState::Dismissed => "You kept it, so this server still trusts it.",
            RemovalState::Removed => "This server has cut it off.",
            RemovalState::Own => {
                "It is this server's own identity, which can come back only as a new node, with a \
                 new invite."
            }
        };
        writeln!(out, "    {so}")?;
        if matches!(removal.state, RemovalState::Pending) {
            writeln!(
                out,
                "    To keep it, run: seedling-ctl mesh removals dismiss {}",
                one_line(&removal.node.node_id)
            )?;
        }
        if matches!(
            removal.state,
            RemovalState::Pending | RemovalState::Dismissed
        ) {
            writeln!(
                out,
                "    To remove it here too, run: seedling-ctl mesh remove {}{}",
                one_line(&removal.node.node_id),
                chosen_by(removal)
            )?;
            // spec: MSHM#listing-removals
            if removal.choices_unlisted > 0 {
                writeln!(
                    out,
                    "    That leaves out {} more nodes that it kept or brought back.",
                    removal.choices_unlisted
                )?;
            }
        }
    }
    and_more("", *unlisted, out)
}

/// The options that start from what the signer of a removal chose.
fn chosen_by(removal: &Removal) -> String {
    let nodes = |option: &str, nodes: &[String]| -> String {
        let nodes = nodes.iter();
        nodes
            .map(|node| format!(" --{option} {}", one_line(node)))
            .collect()
    };
    let reason = removal
        .reason
        .map(|reason| format!(" --{}", reason.as_str()));
    format!(
        "{}{}{}",
        reason.unwrap_or_default(),
        nodes("keep", &removal.keep),
        nodes("undo", &removal.undo)
    )
}

/// Which peers heard that a node is gone.
// spec: CLI#mesh
pub(super) fn told(left: &LeaveResult, gone: &str, out: &mut impl Write) -> io::Result<()> {
    match left.told.as_deref() {
        // spec: MIDN#shared-identities
        None => writeln!(
            out,
            "No other server was told that {gone}, since another machine uses the same identity."
        ),
        // spec: MSHM#leaving
        Some([]) => writeln!(
            out,
            "No other server knows that {gone}, since none could be reached. They will go on \
             listing it as unreachable."
        ),
        Some(peers) => writeln!(
            out,
            "Told that {gone}: {}",
            names(peers, left.told_unlisted)
        ),
    }
}

// spec: CLI#mesh
pub(super) fn behind(status: &StatusResult, out: &mut impl Write) -> io::Result<()> {
    match status.secret_behind.as_deref() {
        None => writeln!(
            out,
            "Which nodes still have the old stealth secret is {UNDETERMINED}."
        ),
        Some([]) => writeln!(
            out,
            "Every node is known to have the current stealth secret."
        ),
        Some(nodes) => {
            writeln!(
                out,
                "These nodes still have the old stealth secret, as far as this server knows. Any \
                 that has not received the current one by the time the old one is dropped needs a \
                 new invite to come back:"
            )?;
            nodes
                .iter()
                .try_for_each(|node| writeln!(out, "    {}", name(node)))?;
            and_more("    ", status.secret_behind_unlisted.unwrap_or(0), out)
        }
    }
}
