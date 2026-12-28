//! The local networks a host is on, for the mesh process: every address the
//! host's interfaces hold, but for those on interfaces the runtime made for
//! containers.

use std::{collections::BTreeSet, net::IpAddr, pin::Pin};

use futures_util::{Stream, StreamExt, TryStreamExt};
use ipnet::IpNet;
use rtnetlink::{
    MulticastGroup,
    packet_route::address::{AddressAttribute, AddressFlags, AddressMessage},
};
use seedling_core::system::{mesh_link::MESH_LINK, translator::TRANSLATOR_LINK};
use tokio::task::JoinHandle;

use crate::host_report::addresses::{Link, address_of, links};

/// An address one of the host's interfaces holds, link-local ones included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct HeldAddress {
    pub interface: u32,
    pub ip: IpAddr,
    pub prefix: u8,
}

/// An address as the kernel lists it, with whether it is one to be reached at:
/// not one the host has yet to make sure of, or lets go of before long.
struct Listed {
    held: HeldAddress,
    lasting: bool,
}

impl Listed {
    fn from_message(message: &AddressMessage) -> Option<Self> {
        let (interface, ip) = address_of(message)?;
        let flags = message
            .attributes
            .iter()
            .find_map(|attribute| match attribute {
                AddressAttribute::Flags(flags) => Some(*flags),
                _ => None,
            })
            .unwrap_or_else(|| AddressFlags::from_bits_retain(message.header.flags.bits().into()));
        // On IPv6 the kernel gives this flag to the temporary addresses that
        // privacy extensions draw anew each day.
        let temporary = ip.is_ipv6() && flags.contains(AddressFlags::Secondary);
        let unsettled =
            AddressFlags::Tentative | AddressFlags::Dadfailed | AddressFlags::Deprecated;
        Some(Self {
            held: HeldAddress {
                interface,
                ip,
                prefix: message.header.prefix_len,
            },
            lasting: !temporary && !flags.intersects(unsettled),
        })
    }
}

/// The addresses left once those on the runtime's own interfaces are taken
/// out: an interface with an address in a network the runtime made, and any
/// that is a port of one.
// spec: MPRC#direction
fn select(links: &[Link], listed: &[Listed], own: &[IpNet]) -> Vec<HeldAddress> {
    let in_own = |ip: &IpAddr| own.iter().any(|network| network.contains(ip));
    let mut left_out: BTreeSet<u32> = listed
        .iter()
        .filter(|listed| in_own(&listed.held.ip))
        .map(|listed| listed.held.interface)
        .collect();
    for link in links {
        if link.loopback || [TRANSLATOR_LINK, MESH_LINK].contains(&link.name.as_str()) {
            left_out.insert(link.index);
        }
    }
    let ports = links
        .iter()
        .filter(|link| link.controller.is_some_and(|of| left_out.contains(&of)))
        .map(|link| link.index);
    let ports: Vec<_> = ports.collect();
    left_out.extend(ports);

    listed
        .iter()
        .filter(|listed| listed.lasting && !left_out.contains(&listed.held.interface))
        .map(|listed| listed.held)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// The addresses the host's interfaces hold now, `own` being the networks that
/// the runtime makes for containers.
pub async fn read(own: &[IpNet]) -> Result<Vec<HeldAddress>, String> {
    let links = links().await?;
    let (connection, handle, _) = rtnetlink::new_connection()
        .map_err(|e| format!("cannot open rtnetlink to read the host's addresses: {e}"))?;
    tokio::spawn(connection);
    let listed: Vec<_> = handle
        .address()
        .get()
        .execute()
        .try_filter_map(|message| async move { Ok(Listed::from_message(&message)) })
        .try_collect()
        .await
        .map_err(|e| format!("cannot list the host's addresses: {e}"))?;
    Ok(select(&links, &listed, own))
}

/// Tells of changes to the host's interfaces and addresses, without saying
/// what they are.
pub struct Changes {
    messages: Pin<Box<dyn Stream<Item = ()> + Send>>,
    connection: JoinHandle<()>,
}

impl Changes {
    pub fn follow() -> Result<Self, String> {
        let (connection, _, messages) = rtnetlink::new_multicast_connection(&[
            MulticastGroup::Link,
            MulticastGroup::Ipv4Ifaddr,
            MulticastGroup::Ipv6Ifaddr,
        ])
        .map_err(|e| format!("cannot follow the host's network interfaces: {e}"))?;
        Ok(Self {
            messages: Box::pin(messages.map(drop)),
            connection: tokio::spawn(connection),
        })
    }

    /// Wait for a change, or for nothing where changes can no longer be told.
    pub async fn next(&mut self) -> Option<()> {
        self.messages.next().await
    }
}

impl Drop for Changes {
    fn drop(&mut self) {
        self.connection.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_report::addresses::Kind;

    fn link(index: u32, name: &str, controller: Option<u32>) -> Link {
        Link {
            index,
            name: name.into(),
            loopback: name == "lo",
            kind: Kind::Other,
            controller,
        }
    }

    fn listed(interface: u32, ip: &str, prefix: u8) -> Listed {
        Listed {
            held: HeldAddress {
                interface,
                ip: ip.parse().unwrap(),
                prefix,
            },
            lasting: true,
        }
    }

    // spec: MPRC#direction
    #[test]
    fn interfaces_made_for_containers_are_left_out() {
        let links = [
            link(1, "lo", None),
            link(2, "eth0", None),
            link(3, "podman1", None),
            link(4, "veth0", Some(3)),
            link(5, TRANSLATOR_LINK, None),
            link(6, "tailscale0", None),
            link(7, MESH_LINK, None),
        ];
        let mut addresses = vec![
            listed(1, "127.0.0.1", 8),
            listed(2, "192.0.2.7", 24),
            listed(2, "fe80::7", 64),
            listed(2, "2001:db8::7", 64),
            listed(3, "fd12:3456:789a:1::1", 64),
            listed(3, "10.89.0.1", 24),
            listed(4, "fe80::4", 64),
            listed(5, "fe80::5", 64),
            listed(6, "100.64.0.9", 32),
            listed(7, "fe80::7a", 64),
        ];
        addresses[3].lasting = false;
        let own = ["fd12:3456:789a::/48".parse().unwrap()];
        let held: Vec<_> = select(&links, &addresses, &own)
            .into_iter()
            .map(|held| held.ip.to_string())
            .collect();
        assert_eq!(held, ["192.0.2.7", "fe80::7", "100.64.0.9"]);
    }

    #[tokio::test]
    async fn the_kernel_can_be_asked_and_followed() {
        let _changes = Changes::follow().unwrap();
        for held in read(&[]).await.unwrap() {
            assert!(!held.ip.is_loopback());
        }
    }
}
