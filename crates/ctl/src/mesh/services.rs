//! The services this server exposes to its mesh, and those of its peers.

use std::io::{self, Write};

use clap::{ArgGroup, Args, Subcommand};
use seedling_protocol::{
    client::OiClient,
    mesh::{
        NodeSummary, NodeType,
        services::{
            Access, ChangeServiceParams, ExposeParams, ExposedService, FindParams, FindResult,
            FoundService, OfferedParams, OfferedResult, OfferedService, Protocol, UnexposeParams,
            UnexposeResult,
        },
    },
    names::ServiceRef,
};
use serde_json::json;

use super::{needs_yes, send, show, shown};
use crate::{output::one_line, request, services::target_of};

#[derive(Subcommand)]
pub(crate) enum ServicesCommand {
    /// The services this server exposes, and who can use each
    List,
    /// Expose a service to nodes of the mesh
    Expose(ExposeArgs),
    /// Change what is given of an exposed service, and nothing else
    Change(ChangeArgs),
    /// Stop exposing a service, closing what is connected to it
    Unexpose {
        name: String,
        /// Stop exposing it; without it, nothing is sent
        #[arg(long)]
        yes: bool,
    },
    /// Ask a node which of its services this server can use
    Offered {
        /// The node, by its mesh name or node ID
        node: String,
    },
    /// Ask every server of the mesh for services this server can use, and say
    /// which could not be asked
    Find(FindArgs),
}

#[derive(Args)]
pub(crate) struct FindArgs {
    /// Only services of exactly this name
    #[arg(long)]
    name: Option<String>,
    /// Only services that have this tag, and every other one given
    #[arg(long = "tag", value_name = "TAG")]
    tags: Vec<String>,
    /// Only services over `tcp` or `udp`
    #[arg(long, value_parser = protocol)]
    protocol: Option<Protocol>,
    /// Ask phones and laptops too, which wakes them
    #[arg(long)]
    devices: bool,
}

#[derive(Args)]
#[command(group(ArgGroup::new("access").args(["allow_hosts", "allow_all"]).conflicts_with("allow")))]
pub(crate) struct ExposeArgs {
    name: String,
    /// The port peers connect to it at, as `<port>/tcp` or `<port>/udp`
    #[arg(value_parser = port_and_protocol)]
    port: (u16, Protocol),
    /// Where its traffic goes: `_site/<name>` for a site service, or
    /// `<app>/<service>` for a service that an app exports
    #[arg(value_parser = target_of)]
    target: ServiceRef,
    /// The target's port, where it isn't the same one
    #[arg(long, value_name = "PORT")]
    target_port: Option<u16>,
    /// A tag for peers to find it by
    #[arg(long = "tag", value_name = "TAG")]
    tags: Vec<String>,
    /// A node to let use it, by its mesh name or node ID
    #[arg(long, value_name = "NODE")]
    allow: Vec<String>,
    /// Let every server of the mesh use it
    #[arg(long)]
    allow_hosts: bool,
    /// Let every node of the mesh use it, devices included
    #[arg(long)]
    allow_all: bool,
    /// Carry its traffic as it is
    #[arg(long)]
    no_compression: bool,
}

#[derive(Args)]
#[command(group(ArgGroup::new("access").args(["allow_hosts", "allow_all", "allow_none"])))]
pub(crate) struct ChangeArgs {
    name: String,
    /// Where its traffic goes: `_site/<name>` for a site service, or
    /// `<app>/<service>` for a service that an app exports
    #[arg(long, value_parser = target_of)]
    target: Option<ServiceRef>,
    #[arg(long, value_name = "PORT")]
    target_port: Option<u16>,
    /// A tag for peers to find it by; those given replace the ones it has
    #[arg(long = "tag", value_name = "TAG")]
    tags: Vec<String>,
    /// Have none
    #[arg(long, conflicts_with = "tags")]
    no_tags: bool,
    /// A node to let use it as well, by its mesh name or node ID
    #[arg(long, value_name = "NODE", conflicts_with_all = ["allow_hosts", "allow_all"])]
    allow: Vec<String>,
    /// A node to take it away from, by its mesh name or node ID
    #[arg(long, value_name = "NODE", conflicts_with_all = ["allow_hosts", "allow_all"])]
    disallow: Vec<String>,
    /// Let every server of the mesh use it
    #[arg(long)]
    allow_hosts: bool,
    /// Let every node of the mesh use it, devices included
    #[arg(long)]
    allow_all: bool,
    /// Let no node use it but those given with --allow
    #[arg(long)]
    allow_none: bool,
    /// Whether to compress its traffic
    #[arg(long, value_name = "on or off", value_parser = on_or_off)]
    compression: Option<bool>,
    /// Make a change that takes the service away from a node
    #[arg(long)]
    yes: bool,
}

fn port_and_protocol(text: &str) -> Result<(u16, Protocol), String> {
    let expected = || format!("{text:?} is not a port and protocol, like 8080/tcp or 53/udp");
    let (port, of) = text.split_once('/').ok_or_else(expected)?;
    let of = protocol(of).map_err(|_| expected())?;
    Ok((port.parse().map_err(|_| expected())?, of))
}

fn protocol(text: &str) -> Result<Protocol, String> {
    match text {
        "tcp" => Ok(Protocol::Tcp),
        "udp" => Ok(Protocol::Udp),
        _ => Err("give tcp or udp".into()),
    }
}

fn on_or_off(text: &str) -> Result<bool, String> {
    match text {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err("give on or off".into()),
    }
}

// spec: CLI#mesh
pub(super) async fn dispatch(client: &OiClient, command: ServicesCommand) -> Result<(), String> {
    let out = &mut io::stdout();
    match command {
        ServicesCommand::List => shown(list(&listed(client).await?, out)),
        ServicesCommand::Expose(args) => {
            let expose = expose(args);
            let usable = expose.access != Access::Nodes || !expose.nodes.is_empty();
            let name = one_line(&expose.name);
            send(client, "/mesh/services/expose", expose).await?;
            if !usable {
                println!(
                    "No node can use {name} yet: let one with `mesh services change {name} \
                     --allow <node>`."
                );
            }
            Ok(())
        }
        ServicesCommand::Change(args) => {
            let services = listed(client).await?;
            let now = services
                .iter()
                .find(|service| service.name == args.name)
                .ok_or_else(|| format!("this server exposes no service named {}", args.name))?;
            let yes = args.yes;
            let change = change(args, now)?;
            if let Some(from) = taken_from(now, &change) {
                let name = one_line(&now.name);
                needs_yes(
                    yes,
                    &format!("{from} will lose {name}, and have its connections to it closed."),
                );
            }
            send(client, "/mesh/services/change", change).await
        }
        ServicesCommand::Unexpose { name, yes } => {
            needs_yes(
                yes,
                &format!(
                    "No node will be able to use {}, and every connection to it will close.",
                    one_line(&name)
                ),
            );
            let result: UnexposeResult =
                request(client, "/mesh/services/unexpose", UnexposeParams { name }).await?;
            println!("Connections closed: {}", result.closed);
            Ok(())
        }
        ServicesCommand::Offered { node } => {
            let services: OfferedResult =
                request(client, "/mesh/services/offered", OfferedParams { node }).await?;
            shown(offered(&services, out))
        }
        ServicesCommand::Find(args) => {
            let result: FindResult = request(client, "/mesh/services/find", find(args)).await?;
            shown(found(&result, out))
        }
    }
}

fn find(args: FindArgs) -> FindParams {
    let FindArgs {
        name,
        tags,
        protocol,
        devices,
    } = args;
    FindParams {
        name,
        tags,
        protocol,
        devices,
    }
}

async fn listed(client: &OiClient) -> Result<Vec<ExposedService>, String> {
    request(client, "/mesh/services/list", json!({})).await
}

fn expose(args: ExposeArgs) -> ExposeParams {
    let (port, protocol) = args.port;
    ExposeParams {
        name: args.name,
        port,
        protocol,
        target: args.target,
        target_port: args.target_port,
        tags: args.tags,
        access: match (args.allow_all, args.allow_hosts) {
            (true, _) => Access::All,
            (_, true) => Access::Hosts,
            _ => Access::Nodes,
        },
        nodes: args.allow,
        compression: args.no_compression.then_some(false),
    }
}

/// What a command comes to, for the service as it is.
// spec: CLI#mesh
fn change(args: ChangeArgs, now: &ExposedService) -> Result<ChangeServiceParams, String> {
    let names_nodes = !(args.allow.is_empty() && args.disallow.is_empty());
    let (access, nodes) = if args.allow_all {
        (Some(Access::All), None)
    } else if args.allow_hosts {
        (Some(Access::Hosts), None)
    } else if args.allow_none || names_nodes {
        if now.access != Access::Nodes && !args.allow_none {
            let who = who_can(now.access);
            return Err(format!(
                "{who} can use {}; give --allow-none as well, to let only the nodes given with \
                 --allow use it",
                now.name
            ));
        }
        let mut nodes: Vec<&NodeSummary> = match args.allow_none {
            true => Vec::new(),
            false => now.nodes.iter().collect(),
        };
        for gone in &args.disallow {
            let before = nodes.len();
            nodes.retain(|node| node.node_id != *gone && node.mesh_name != *gone);
            if nodes.len() == before {
                return Err(format!("{gone} is not among the nodes that can use it"));
            }
        }
        let kept = nodes.into_iter().map(|node| node.node_id.clone());
        (Some(Access::Nodes), Some(kept.chain(args.allow).collect()))
    } else {
        (None, None)
    };
    Ok(ChangeServiceParams {
        name: args.name,
        tags: (args.no_tags || !args.tags.is_empty()).then_some(args.tags),
        target: args.target,
        target_port: args.target_port,
        access,
        nodes,
        compression: args.compression,
    })
}

fn who_can(access: Access) -> &'static str {
    match access {
        Access::All => "every node",
        Access::Hosts => "every server",
        Access::Nodes => "only the nodes given",
    }
}

/// Who a change takes the service away from, if anyone.
// spec: CLI#mesh
fn taken_from(now: &ExposedService, change: &ChangeServiceParams) -> Option<String> {
    let of_nodes = |stays: &dyn Fn(&NodeSummary) -> bool| {
        let gone: Vec<_> = now.nodes.iter().filter(|node| !stays(node)).collect();
        (!gone.is_empty()).then(|| {
            let names: Vec<_> = gone.iter().map(|node| show::name(node)).collect();
            names.join(", ")
        })
    };
    match (now.access, change.access?) {
        (_, Access::All) | (Access::Hosts, Access::Hosts) => None,
        (Access::All, Access::Hosts) => Some("Every device".into()),
        (Access::All | Access::Hosts, Access::Nodes) => {
            Some("Every node but those given with --allow".into())
        }
        (Access::Nodes, Access::Hosts) => of_nodes(&|node| {
            matches!(
                node.node_type,
                Some(NodeType::HostSigner | NodeType::HostMember)
            )
        }),
        (Access::Nodes, Access::Nodes) => {
            let given = change.nodes.as_deref().unwrap_or_default();
            of_nodes(&|node| given.contains(&node.node_id) || given.contains(&node.mesh_name))
        }
    }
}

// spec: MSHM#listing-exposed-services
fn list(services: &[ExposedService], out: &mut impl Write) -> io::Result<()> {
    if services.is_empty() {
        return writeln!(out, "This server exposes no services.");
    }
    for service in services {
        let target = match &service.target {
            ServiceRef::Site { name } => format!("_site/{name}"),
            ServiceRef::App { app, service } => format!("{app}/{service}"),
        };
        writeln!(
            out,
            "{}  {}/{}  to {} port {}{}",
            one_line(&service.name),
            service.port,
            service.protocol,
            one_line(&target),
            service.target_port,
            match service.target_missing {
                true => ", which is missing",
                false => "",
            },
        )?;
        match service.access {
            Access::Nodes if service.nodes.is_empty() => {
                writeln!(out, "    no node can use it yet")?;
            }
            Access::Nodes => {
                for node in &service.nodes {
                    writeln!(out, "    used by {}", show::name(node))?;
                }
            }
            access => writeln!(out, "    used by {}", who_can(access))?,
        }
        tags(&service.tags, out)?;
        if service.compression == Some(false) {
            writeln!(out, "    not compressed")?;
        }
    }
    Ok(())
}

fn tags(tags: &[String], out: &mut impl Write) -> io::Result<()> {
    match tags.is_empty() {
        true => Ok(()),
        false => writeln!(out, "    tags: {}", one_line(&tags.join(", "))),
    }
}

// spec: MSHM#services-a-peer-offers
fn offered(result: &OfferedResult, out: &mut impl Write) -> io::Result<()> {
    let OfferedResult { services, unlisted } = result;
    if services.is_empty() {
        return writeln!(out, "The node offers this server no services.");
    }
    writeln!(out, "In the node's own words:")?;
    for service in services {
        writeln!(out, "{}", in_brief(service))?;
        tags(&service.tags, out)?;
    }
    show::and_more("", *unlisted, out)
}

fn in_brief(service: &OfferedService) -> String {
    let OfferedService {
        name,
        port,
        protocol,
        ..
    } = service;
    format!("{}  {port}/{protocol}", one_line(name))
}

// spec: MSHM#finding-services
// spec: CLI#mesh
fn found(result: &FindResult, out: &mut impl Write) -> io::Result<()> {
    let FindResult {
        services,
        not_asked,
        not_asked_unlisted,
        devices,
    } = result;
    match (services.is_empty(), not_asked.is_empty()) {
        (false, _) => writeln!(out, "In each node's own words:")?,
        (true, true) => writeln!(out, "No node that was asked offers such a service.")?,
        (true, false) => writeln!(
            out,
            "None of the nodes that answered offers such a service."
        )?,
    }
    for FoundService { node, service } in services {
        writeln!(out, "{}  at {}", in_brief(service), show::name(node))?;
        tags(&service.tags, out)?;
    }
    if !not_asked.is_empty() {
        writeln!(
            out,
            "These could not be asked, and may offer such a service:"
        )?;
    }
    for node in not_asked {
        writeln!(out, "    {}{}", show::name(node), show::dormant(node))?;
    }
    show::and_more("    ", *not_asked_unlisted, out)?;
    if !devices {
        writeln!(
            out,
            "Phones and laptops were not asked: give --devices to ask them."
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
