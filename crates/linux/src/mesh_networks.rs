//! The local networks a host is on, for the mesh process: every address the
//! host's interfaces hold, but for those on the interfaces that the runtime
//! excludes from the mesh. And which interface the host sends to an address by.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    pin::Pin,
};

use futures_util::{Stream, StreamExt, TryStreamExt};
use ipnet::IpNet;
use rtnetlink::{
    MulticastGroup, RouteMessageBuilder,
    packet_route::{
        address::{AddressAttribute, AddressFlags, AddressMessage},
        route::{RouteAttribute, RouteHeader, RouteMessage},
    },
};
use seedling_core::system::{mesh_link::MESH_LINK, translator::TRANSLATOR_LINK};
use seedling_protocol::mesh::ExcludedNetwork;
use tokio::task::JoinHandle;

use crate::host_report::addresses::{Link, address_of, links};

/// An address one of the host's interfaces holds, link-local ones included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct HeldAddress {
    pub interface: u32,
    pub ip: IpAddr,
    pub prefix: u8,
}

/// What tells the excluded interfaces from the rest, other than their names.
// spec: MPRC#excluded-interfaces
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExcludedBy {
    /// Those with an address in one of these are the containers'.
    pub container_networks: Vec<IpNet>,
    /// The one that holds any of these is Tailscale's.
    pub tailnet_addresses: BTreeSet<IpAddr>,
}

impl ExcludedBy {
    fn network_of(&self, ip: &IpAddr) -> Option<ExcludedNetwork> {
        let mut containers = self.container_networks.iter();
        match self.tailnet_addresses.contains(ip) {
            true => Some(ExcludedNetwork::Tailscale),
            false => containers
                .any(|network| network.contains(ip))
                .then_some(ExcludedNetwork::Containers),
        }
    }
}

/// The interfaces that the mesh does not use by itself, with the network each is
/// of.
// spec: MPRC#excluded-interfaces
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Excluded {
    pub interfaces: BTreeMap<u32, ExcludedNetwork>,
    /// Every address they hold, for however long.
    pub addresses: BTreeMap<IpAddr, ExcludedNetwork>,
}

/// What a host's interfaces hold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Networks {
    /// The addresses it can be reached at.
    pub addresses: Vec<HeldAddress>,
    pub excluded: Excluded,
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

/// Tell the excluded interfaces from the rest: each that `by` tells by an address
/// it has, any that is a port of one, and those the runtime gives a name of its
/// own.
// spec: MPRC#excluded-interfaces
fn select(links: &[Link], listed: &[Listed], by: &ExcludedBy) -> Networks {
    let mut interfaces: BTreeMap<u32, ExcludedNetwork> = BTreeMap::new();
    for Listed { held, .. } in listed {
        if let Some(network) = by.network_of(&held.ip) {
            interfaces.insert(held.interface, network);
        }
    }
    for link in links {
        if [TRANSLATOR_LINK, MESH_LINK].contains(&link.name.as_str()) {
            interfaces.insert(link.index, ExcludedNetwork::Containers);
        }
    }
    let ports: Vec<_> = links
        .iter()
        .filter_map(|link| Some((link.index, *interfaces.get(&link.controller?)?)))
        .collect();
    interfaces.extend(ports);

    // Nothing is reached by loopback, but nothing is kept off it either.
    let loopbacks: BTreeSet<_> = links
        .iter()
        .filter(|link| link.loopback)
        .map(|link| link.index)
        .collect();
    let (excluded, rest): (Vec<_>, Vec<_>) = listed
        .iter()
        .filter(|listed| !loopbacks.contains(&listed.held.interface))
        .partition(|listed| interfaces.contains_key(&listed.held.interface));
    let lasting = rest.into_iter().filter(|listed| listed.lasting);
    let addresses: BTreeSet<_> = lasting.map(|listed| listed.held).collect();
    interfaces.retain(|interface, _| !loopbacks.contains(interface));
    Networks {
        addresses: addresses.into_iter().collect(),
        excluded: Excluded {
            addresses: excluded
                .iter()
                .map(|listed| (listed.held.ip, interfaces[&listed.held.interface]))
                .collect(),
            interfaces,
        },
    }
}

/// What the host's interfaces hold now, where those that `by` tells are excluded.
pub async fn read(by: &ExcludedBy) -> Result<Networks, String> {
    let links = links().await?;
    let handle = open("read the host's addresses")?;
    let listed: Vec<_> = handle
        .address()
        .get()
        .execute()
        .try_filter_map(|message| async move { Ok(Listed::from_message(&message)) })
        .try_collect()
        .await
        .map_err(|e| format!("cannot list the host's addresses: {e}"))?;
    Ok(select(&links, &listed, by))
}

fn open(what_for: &str) -> Result<rtnetlink::Handle, String> {
    let (connection, handle, _) = rtnetlink::new_connection()
        .map_err(|e| format!("cannot open rtnetlink to {what_for}: {e}"))?;
    tokio::spawn(connection);
    Ok(handle)
}

/// The interface that the host would send to an address by now, or nothing where
/// it has no route there. The kernel answers for that one address, so whatever
/// policy routing the host has is followed.
// spec: MCON#finding-peers
pub async fn sends_by(ip: IpAddr) -> Result<Option<u32>, String> {
    let mut request = match ip.to_canonical() {
        IpAddr::V4(ip) => RouteMessageBuilder::<Ipv4Addr>::new()
            .destination_prefix(ip, 32)
            .build(),
        IpAddr::V6(ip) => RouteMessageBuilder::<Ipv6Addr>::new()
            .destination_prefix(ip, 128)
            .build(),
    };
    // The rest of the header describes a route to add.
    request.header = RouteHeader {
        address_family: request.header.address_family,
        destination_prefix_length: request.header.destination_prefix_length,
        ..RouteHeader::default()
    };
    let handle = open("look up a route")?;
    let mut answer = Box::pin(handle.route().get(request).execute());
    match answer.try_next().await {
        Ok(Some(route)) => match outgoing(&route) {
            Some(interface) => Ok(Some(interface)),
            None => Err(format!("the route to {ip} names no interface")),
        },
        Ok(None) => Err(format!("the kernel gave no answer for a route to {ip}")),
        Err(e) if is_no_route(&e) => Ok(None),
        Err(e) => Err(format!("cannot look up the route to {ip}: {e}")),
    }
}

fn outgoing(route: &RouteMessage) -> Option<u32> {
    let mut attributes = route.attributes.iter();
    attributes.find_map(|attribute| match attribute {
        RouteAttribute::Oif(interface) => Some(*interface),
        _ => None,
    })
}

/// Whether the kernel answered that there is no way to an address, or none that
/// may be used.
fn is_no_route(e: &rtnetlink::Error) -> bool {
    // The request is always well formed, so EINVAL is about the address: IPv4
    // under a blackhole route, or in 0.0.0.0/8.
    let none = [
        libc::ENETUNREACH,
        libc::EHOSTUNREACH,
        libc::EACCES,
        libc::EINVAL,
    ];
    matches!(
        e,
        rtnetlink::Error::NetlinkError(message)
            if message.code.is_some_and(|code| none.contains(&code.get().abs()))
    )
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
    use std::num::NonZeroI32;

    use rtnetlink::packet_core::ErrorMessage;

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

    fn held(networks: &Networks) -> Vec<String> {
        let addresses = networks.addresses.iter();
        addresses.map(|held| held.ip.to_string()).collect()
    }

    // spec: MPRC#excluded-interfaces
    #[test]
    fn interfaces_made_for_containers_are_left_out() {
        let links = [
            link(1, "lo", None),
            link(2, "eth0", None),
            link(3, "podman1", None),
            link(4, "veth0", Some(3)),
            link(5, TRANSLATOR_LINK, None),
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
            listed(7, "fe80::7a", 64),
        ];
        addresses[3].lasting = false;
        addresses[5].lasting = false;
        let told = ExcludedBy {
            container_networks: vec!["fd12:3456:789a::/48".parse().unwrap()],
            ..ExcludedBy::default()
        };
        let networks = select(&links, &addresses, &told);
        assert_eq!(held(&networks), ["192.0.2.7", "fe80::7"]);
        let excluded = networks.excluded;
        let containers = ExcludedNetwork::Containers;
        assert_eq!(
            excluded.interfaces,
            [3, 4, 5, 7].map(|index| (index, containers)).into()
        );
        // One that it will not hold for long is one of them all the same.
        let held = |ip: &str| excluded.addresses.get(&ip.parse().unwrap());
        assert_eq!(held("10.89.0.1"), Some(&containers));
        assert_eq!(held("127.0.0.1"), None);
        assert_eq!(excluded.addresses.len(), 5);
    }

    // spec: LINUX#tailnet-interface
    // spec: MPRC#excluded-interfaces
    #[test]
    fn a_tailnet_is_left_out_by_the_addresses_told_and_not_by_their_range() {
        let links = [
            link(2, "eth0", None),
            link(3, "wwan0", None),
            link(6, "tailscale0", None),
        ];
        let addresses = [
            listed(2, "192.0.2.7", 24),
            // A carrier's, which translates it.
            listed(3, "100.72.0.4", 10),
            listed(6, "100.64.0.9", 32),
            listed(6, "fd7a:115c:a1e0::9", 128),
            listed(6, "fe80::6", 64),
        ];
        let before = select(&links, &addresses, &ExcludedBy::default());
        assert_eq!(before.addresses.len(), 5);
        assert_eq!(before.excluded, Excluded::default());

        let told = ExcludedBy {
            tailnet_addresses: ["100.64.0.9".parse().unwrap()].into(),
            ..ExcludedBy::default()
        };
        let after = select(&links, &addresses, &told);
        assert_eq!(held(&after), ["192.0.2.7", "100.72.0.4"]);
        let tailscale = ExcludedNetwork::Tailscale;
        assert_eq!(after.excluded.interfaces, [(6, tailscale)].into());
        assert_eq!(after.excluded.addresses.len(), 3);
        assert!(after.excluded.addresses.values().all(|of| *of == tailscale));
    }

    // spec: MCON#finding-peers
    #[test]
    fn a_refusal_for_the_address_is_no_route() {
        let answered = |code: i32| {
            let mut message = ErrorMessage::default();
            message.code = NonZeroI32::new(-code);
            rtnetlink::Error::NetlinkError(message)
        };
        for code in [
            libc::ENETUNREACH,
            libc::EHOSTUNREACH,
            libc::EACCES,
            libc::EINVAL,
        ] {
            assert!(is_no_route(&answered(code)), "{code}");
        }
        assert!(!is_no_route(&answered(libc::ENOBUFS)));
    }

    #[tokio::test]
    async fn the_kernel_can_be_asked_and_followed() {
        let _changes = Changes::follow().unwrap();
        for held in read(&ExcludedBy::default()).await.unwrap().addresses {
            assert!(!held.ip.is_loopback());
        }
    }

    // spec: MCON#finding-peers
    #[tokio::test]
    async fn the_kernel_says_which_interface_an_address_is_reached_by() {
        let links = links().await.unwrap();
        let loopback = links.iter().find(|link| link.loopback).unwrap().index;
        let by = async |ip: &str| sends_by(ip.parse().unwrap()).await.unwrap();
        assert_eq!(by("127.0.0.1").await, Some(loopback));
        assert_eq!(by("::ffff:127.0.0.1").await, Some(loopback));
        assert_eq!(by("::1").await, Some(loopback));
        // Whatever way out the machine has, or none.
        by("192.0.2.1").await;
        by("2001:db8::1").await;
    }
}
