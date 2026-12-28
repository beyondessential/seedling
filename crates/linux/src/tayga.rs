//! The host side of the NAT64 translator on Linux: the persistent TUN device
//! Tayga attaches to, the routes through it, and forwarding. Tayga itself runs
//! as an infrastructure container, which the core translator module manages.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use futures_util::{FutureExt, TryStreamExt};
use ipnet::IpNet;
use rtnetlink::{
    Handle, LinkUnspec, RouteMessageBuilder,
    packet_route::{
        address::AddressAttribute,
        link::{LinkAttribute, LinkFlags, LinkMessage},
        route::{RouteAddress, RouteAttribute, RouteMessage, RouteProtocol},
    },
};
use seedling_core::system::{BoxError, BoxFuture, TranslatorHost, TranslatorLink};
use snafu::prelude::*;

use crate::data_plane::routes::{MAIN_ROUTE_TABLE, effective_table};

/// The local routing table, which holds a route for every address the host
/// has. Those addresses are checked as addresses, not as routes.
const LOCAL_ROUTE_TABLE: u32 = 255;

#[derive(Debug, Snafu)]
pub enum TaygaError {
    #[snafu(display("{action}: {source}"))]
    Netlink {
        action: String,
        source: rtnetlink::Error,
    },
    #[snafu(display("opening rtnetlink: {source}"))]
    Connect { source: std::io::Error },
    #[snafu(display("{message}"))]
    CommandFailed { message: String },
    #[snafu(display("I/O error running {program}: {source}"))]
    Io {
        program: &'static str,
        source: std::io::Error,
    },
    #[snafu(display("there is no network device named {name}"))]
    NoLink { name: String },
}

pub(crate) fn handle() -> Result<Handle, TaygaError> {
    let (connection, handle, _) = rtnetlink::new_connection().context(ConnectSnafu)?;
    tokio::spawn(connection);
    Ok(handle)
}

fn link_name(message: &LinkMessage) -> Option<&str> {
    message.attributes.iter().find_map(|a| match a {
        LinkAttribute::IfName(name) => Some(name.as_str()),
        _ => None,
    })
}

/// Every network device on the host. Matched by exact name, never by its
/// shape: another device's name may share a prefix with the translator's.
async fn links(handle: &Handle) -> Result<Vec<LinkMessage>, TaygaError> {
    handle
        .link()
        .get()
        .execute()
        .try_collect()
        .await
        .context(NetlinkSnafu {
            action: "listing the host's network devices",
        })
}

/// The device named `name`, asked for by name so the kernel answers with it
/// alone: this is read on every poll of the waits in set-up and on every
/// inspection, and listing every device would make that cost what the host
/// has rather than what was asked.
///
/// A kernel that has no such device answers `ENODEV`, which is the device not
/// being there; every other failure is a listing that could not be read.
pub(crate) async fn find_link(
    handle: &Handle,
    name: &str,
) -> Result<Option<LinkMessage>, TaygaError> {
    let found: Result<Vec<LinkMessage>, _> = handle
        .link()
        .get()
        .match_name(name.to_owned())
        .execute()
        .try_collect()
        .await;
    match found {
        Ok(links) => Ok(links.into_iter().next()),
        Err(e) if is_no_such_device(&e) => Ok(None),
        Err(e) => Err(e).context(NetlinkSnafu {
            action: format!("reading the network device {name}"),
        }),
    }
}

/// Whether the kernel answered that there is no such device.
fn is_no_such_device(e: &rtnetlink::Error) -> bool {
    matches!(
        e,
        rtnetlink::Error::NetlinkError(msg)
            if msg.code.is_some_and(|c| c.get().unsigned_abs() == libc::ENODEV as u32)
    )
}

/// Every route of every table, IPv4 and IPv6. Only the conflict check wants
/// this much: it asks about every table the host holds.
async fn routes(handle: &Handle) -> Result<Vec<RouteMessage>, TaygaError> {
    let mut all = dump(
        handle,
        RouteMessageBuilder::<Ipv4Addr>::new().build(),
        "IPv4",
    )
    .await?;
    all.extend(
        dump(
            handle,
            RouteMessageBuilder::<Ipv6Addr>::new().build(),
            "IPv6",
        )
        .await?,
    );
    Ok(all)
}

/// The main table's routes through the device with index `index`.
///
/// The request asks the kernel for that device and that table. A kernel that
/// does not narrow a dump answers with more, so the same conditions are
/// checked again on what comes back: the filter is an optimisation, never the
/// judgement. Without it the cost of reading one device's routes is the cost
/// of the host's whole routing table, which this reads on every reconciliation
/// iteration, on every poll while set-up waits, and on every status request.
pub(crate) async fn routes_through(handle: &Handle, index: u32) -> Result<Vec<IpNet>, TaygaError> {
    let v4 = RouteMessageBuilder::<Ipv4Addr>::new()
        .output_interface(index)
        .table_id(MAIN_ROUTE_TABLE)
        .build();
    let v6 = RouteMessageBuilder::<Ipv6Addr>::new()
        .output_interface(index)
        .table_id(MAIN_ROUTE_TABLE)
        .build();
    let mut found = dump(handle, v4, "IPv4").await?;
    found.extend(dump(handle, v6, "IPv6").await?);
    Ok(found
        .iter()
        .filter(|r| effective_table(r) == MAIN_ROUTE_TABLE && output_interface(r) == Some(index))
        .filter_map(destination)
        .collect())
}

async fn dump(
    handle: &Handle,
    request: RouteMessage,
    family: &str,
) -> Result<Vec<RouteMessage>, TaygaError> {
    handle
        .route()
        .get(request)
        .execute()
        .try_collect()
        .await
        .context(NetlinkSnafu {
            action: format!("listing the host's {family} routes"),
        })
}

/// A route's destination, or `None` for a route this cannot read one from.
fn destination(route: &RouteMessage) -> Option<IpNet> {
    let len = route.header.destination_prefix_length;
    let addr = route
        .attributes
        .iter()
        .find_map(|a| match a {
            RouteAttribute::Destination(RouteAddress::Inet(v4)) => Some(IpAddr::V4(*v4)),
            RouteAttribute::Destination(RouteAddress::Inet6(v6)) => Some(IpAddr::V6(*v6)),
            _ => None,
        })
        .or_else(|| {
            (len == 0).then_some(match route.header.address_family {
                rtnetlink::packet_route::AddressFamily::Inet6 => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
                _ => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            })
        })?;
    IpNet::new(addr, len).ok()
}

fn output_interface(route: &RouteMessage) -> Option<u32> {
    route.attributes.iter().find_map(|a| match a {
        RouteAttribute::Oif(index) => Some(*index),
        _ => None,
    })
}

fn overlaps(a: &IpNet, b: &IpNet) -> bool {
    a.contains(&b.network()) || b.contains(&a.network())
}

/// The conflicts among `addresses` and `routes` with `prefixes`, leaving out
/// whatever is on the device with index `own`.
// spec: NAT64#translator-addresses
fn find_conflicts(
    prefixes: &[IpNet],
    own: Option<u32>,
    names: &dyn Fn(u32) -> String,
    addresses: &[(u32, IpAddr)],
    routes: &[(Option<u32>, u32, IpNet)],
) -> Vec<String> {
    let mut found = Vec::new();
    for (index, addr) in addresses {
        if Some(*index) != own && prefixes.iter().any(|p| p.contains(addr)) {
            found.push(format!("address {addr} on {}", names(*index)));
        }
    }
    for (oif, table, dest) in routes {
        if *table == LOCAL_ROUTE_TABLE || dest.prefix_len() == 0 {
            continue;
        }
        if oif.is_some() && *oif == own {
            continue;
        }
        if prefixes.iter().any(|p| overlaps(p, dest)) {
            let via = oif.map(names).unwrap_or_else(|| "no device".to_owned());
            found.push(format!("route to {dest} via {via} in table {table}"));
        }
    }
    found
}

async fn conflicts(own: Option<&str>, prefixes: &[IpNet]) -> Result<Vec<String>, TaygaError> {
    let handle = handle()?;
    let links = links(&handle).await?;
    let own_index = own.and_then(|name| {
        links
            .iter()
            .find(|l| link_name(l) == Some(name))
            .map(|l| l.header.index)
    });
    let names = |index: u32| {
        links
            .iter()
            .find(|l| l.header.index == index)
            .and_then(link_name)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("device {index}"))
    };
    let addresses: Vec<(u32, IpAddr)> = handle
        .address()
        .get()
        .execute()
        .try_filter_map(|message| async move {
            Ok(message.attributes.iter().find_map(|a| match a {
                AddressAttribute::Address(addr) => Some((message.header.index, *addr)),
                _ => None,
            }))
        })
        .try_collect()
        .await
        .context(NetlinkSnafu {
            action: "listing the host's addresses",
        })?;
    let routes: Vec<_> = routes(&handle)
        .await?
        .iter()
        .filter_map(|r| Some((output_interface(r), effective_table(r), destination(r)?)))
        .collect();
    Ok(find_conflicts(
        prefixes, own_index, &names, &addresses, &routes,
    ))
}

/// Whether a translator is attached to the device, from the device's flags
/// alone: no routes are read, which is what makes this cheap enough to poll.
async fn attached(name: &str) -> Result<Option<bool>, TaygaError> {
    let handle = handle()?;
    Ok(find_link(&handle, name)
        .await?
        .map(|link| link.header.flags.contains(LinkFlags::LowerUp)))
}

async fn link_state(name: &str) -> Result<Option<TranslatorLink>, TaygaError> {
    let handle = handle()?;
    let Some(link) = find_link(&handle, name).await? else {
        return Ok(None);
    };
    let routes = routes_through(&handle, link.header.index).await?;
    Ok(Some(TranslatorLink {
        up: link.header.flags.contains(LinkFlags::Up),
        carrier: link.header.flags.contains(LinkFlags::LowerUp),
        routes,
    }))
}

pub(crate) async fn route_link(name: &str, routes: &[IpNet]) -> Result<(), TaygaError> {
    let handle = handle()?;
    let index = find_link(&handle, name)
        .await?
        .ok_or_else(|| TaygaError::NoLink {
            name: name.to_owned(),
        })?
        .header
        .index;
    handle
        .link()
        .set(
            rtnetlink::LinkMessageBuilder::<LinkUnspec>::new()
                .index(index)
                .up()
                .build(),
        )
        .execute()
        .await
        .context(NetlinkSnafu {
            action: format!("bringing {name} up"),
        })?;
    for route in routes {
        let message = match route {
            IpNet::V4(net) => RouteMessageBuilder::<Ipv4Addr>::new()
                .destination_prefix(net.network(), net.prefix_len())
                .output_interface(index)
                .protocol(RouteProtocol::Static)
                .table_id(MAIN_ROUTE_TABLE)
                .build(),
            IpNet::V6(net) => RouteMessageBuilder::<Ipv6Addr>::new()
                .destination_prefix(net.network(), net.prefix_len())
                .output_interface(index)
                .protocol(RouteProtocol::Static)
                .table_id(MAIN_ROUTE_TABLE)
                .build(),
        };
        handle
            .route()
            .add(message)
            .replace()
            .execute()
            .await
            .context(NetlinkSnafu {
                action: format!("routing {route} through {name}"),
            })?;
    }
    Ok(())
}

async fn remove_link(name: &str) -> Result<(), TaygaError> {
    let handle = handle()?;
    let Some(link) = find_link(&handle, name).await? else {
        return Ok(());
    };
    handle
        .link()
        .del(link.header.index)
        .execute()
        .await
        .context(NetlinkSnafu {
            action: format!("deleting {name}"),
        })?;
    tracing::info!(device = name, "deleted the NAT64 translator device");
    Ok(())
}

// spec: LINUX#forwarding
async fn ensure_forwarding_enabled() -> Result<(), TaygaError> {
    for key in [
        "net.ipv6.conf.all.forwarding",
        "net.ipv4.conf.all.forwarding",
    ] {
        let output = tokio::process::Command::new("sysctl")
            .args(["-w", &format!("{key}=1")])
            .output()
            .await
            .context(IoSnafu { program: "sysctl" })?;
        if !output.status.success() {
            return CommandFailedSnafu {
                message: format!(
                    "failed to set {key}: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
            }
            .fail();
        }
    }
    Ok(())
}

/// The host side of the Tayga translator.
// spec: LINUX#nat64-translator
pub struct TaygaHost;

impl TranslatorHost for TaygaHost {
    fn ensure_forwarding(&self) -> BoxFuture<'_, Result<(), BoxError>> {
        async { ensure_forwarding_enabled().await.map_err(Into::into) }.boxed()
    }

    fn conflicts<'a>(
        &'a self,
        own: Option<&'a str>,
        prefixes: &'a [IpNet],
    ) -> BoxFuture<'a, Result<Vec<String>, BoxError>> {
        async move { conflicts(own, prefixes).await.map_err(Into::into) }.boxed()
    }

    fn attached<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Option<bool>, BoxError>> {
        async move { attached(name).await.map_err(Into::into) }.boxed()
    }

    fn link<'a>(
        &'a self,
        name: &'a str,
    ) -> BoxFuture<'a, Result<Option<TranslatorLink>, BoxError>> {
        async move { link_state(name).await.map_err(Into::into) }.boxed()
    }

    fn route_link<'a>(
        &'a self,
        name: &'a str,
        routes: &'a [IpNet],
    ) -> BoxFuture<'a, Result<(), BoxError>> {
        async move { route_link(name, routes).await.map_err(Into::into) }.boxed()
    }

    fn remove_link<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        async move { remove_link(name).await.map_err(Into::into) }.boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads a device's routes against a real kernel, which is the only place
    /// the dump's narrowing can be shown to narrow to the right thing: a
    /// kernel that ignores the filter answers with every route instead.
    ///
    /// Needs its own network namespace and `CAP_NET_ADMIN`:
    /// `unshare -rn cargo test -p seedling-linux -- --ignored routes_through`
    #[tokio::test]
    #[ignore = "needs CAP_NET_ADMIN in a network namespace; see the doc comment"]
    async fn routes_through_the_device_are_its_main_table_routes() {
        let handle = handle().unwrap();
        handle
            .link()
            .add(rtnetlink::LinkDummy::new("h9dummy").up().build())
            .execute()
            .await
            .expect("a dummy device");
        let index = find_link(&handle, "h9dummy")
            .await
            .unwrap()
            .expect("the device just added")
            .header
            .index;

        let own = [net("192.0.0.0/29"), net("64:ff9b::/96")];
        route_link("h9dummy", &own).await.unwrap();
        // A route of another table through the same device, which is not the
        // main table's and so is not the translator's.
        handle
            .route()
            .add(
                RouteMessageBuilder::<Ipv4Addr>::new()
                    .destination_prefix(Ipv4Addr::new(203, 0, 113, 0), 24)
                    .output_interface(index)
                    .table_id(100)
                    .build(),
            )
            .execute()
            .await
            .unwrap();

        let found = routes_through(&handle, index).await.unwrap();
        for route in own {
            assert!(found.contains(&route), "{route} missing from {found:?}");
        }
        assert!(
            !found.contains(&net("203.0.113.0/24")),
            "another table's route is not the device's: {found:?}"
        );

        let link = link_state("h9dummy").await.unwrap().expect("the device");
        assert!(link.up);
        assert!(link.routes.contains(&own[0]));

        // The flag is the device's carrier, which a dummy device holds once
        // it is up, and which a tun device holds only while a process is
        // attached to it. A device that is not there is not the same answer.
        assert_eq!(attached("h9dummy").await.unwrap(), Some(true));
        // Asked for by name, a device that is not there is the kernel's
        // ENODEV, which is an absence rather than a listing that failed.
        assert_eq!(attached("h9absent").await.unwrap(), None);
    }

    fn net(s: &str) -> IpNet {
        s.parse().unwrap()
    }

    fn prefixes() -> Vec<IpNet> {
        vec![net("192.0.0.0/29"), net("64:ff9b::/96")]
    }

    fn names(index: u32) -> String {
        format!("if{index}")
    }

    // spec: NAT64#translator-addresses
    #[test]
    fn an_overlapping_route_on_another_device_conflicts() {
        let found = find_conflicts(
            &prefixes(),
            Some(7),
            &names,
            &[],
            &[(Some(3), MAIN_ROUTE_TABLE, net("192.0.0.0/24"))],
        );
        assert_eq!(found.len(), 1, "a wider route still overlaps: {found:?}");

        let found = find_conflicts(
            &prefixes(),
            Some(7),
            &names,
            &[],
            &[(Some(3), MAIN_ROUTE_TABLE, net("64:ff9b::/96"))],
        );
        assert_eq!(found.len(), 1);
    }

    // spec: NAT64#translator-addresses
    #[test]
    fn default_routes_and_the_translators_own_routes_do_not_conflict() {
        let found = find_conflicts(
            &prefixes(),
            Some(7),
            &names,
            &[],
            &[
                (Some(3), MAIN_ROUTE_TABLE, net("0.0.0.0/0")),
                (Some(3), MAIN_ROUTE_TABLE, net("::/0")),
                (Some(7), MAIN_ROUTE_TABLE, net("192.0.0.0/29")),
                (Some(7), MAIN_ROUTE_TABLE, net("64:ff9b::/96")),
                (Some(3), MAIN_ROUTE_TABLE, net("10.0.0.0/8")),
            ],
        );
        assert!(found.is_empty(), "{found:?}");
    }

    // spec: NAT64#translator-addresses
    // Without a recorded device nothing is the translator's own, so a route
    // through a device that happens to share its name still conflicts.
    #[test]
    fn without_a_recorded_device_every_route_counts() {
        let found = find_conflicts(
            &prefixes(),
            None,
            &names,
            &[],
            &[(Some(7), MAIN_ROUTE_TABLE, net("192.0.0.0/29"))],
        );
        assert_eq!(found.len(), 1);
    }

    // spec: NAT64#translator-addresses
    #[test]
    fn an_address_within_the_prefix_conflicts() {
        let found = find_conflicts(
            &prefixes(),
            Some(7),
            &names,
            &[
                (3, "192.0.0.4".parse().unwrap()),
                (3, "192.168.1.2".parse().unwrap()),
            ],
            &[],
        );
        assert_eq!(found, ["address 192.0.0.4 on if3"]);
    }
}
