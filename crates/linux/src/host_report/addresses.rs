//! The host's local addresses, read from the kernel's interface tables, and
//! its public addresses, looked up from a service outside the host.

use std::{
    collections::BTreeSet,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    time::Duration,
};

use futures_util::TryStreamExt;
use ipnet::{Ipv4Net, Ipv6Net};
use rtnetlink::packet_route::{
    address::{AddressAttribute, AddressMessage},
    link::{InfoKind, LinkAttribute, LinkFlags, LinkInfo, LinkMessage},
};
use seedling_core::system::{proxy_ipv4_subnet, resolver::resolver_ipv4_subnet};

/// The networks the runtime makes for its pods and its own infrastructure:
/// every one of them lies within the host prefix, and the infrastructure
/// networks alone also hold an IPv4 subnet.
#[derive(Debug, Clone)]
pub struct OwnNetworks {
    host_prefix: Ipv6Net,
    ipv4: [Ipv4Net; 2],
}

impl OwnNetworks {
    // spec: INFRA#pod-networks
    pub fn new(host_prefix: Ipv6Net) -> Self {
        Self {
            host_prefix,
            ipv4: [proxy_ipv4_subnet(), resolver_ipv4_subnet()],
        }
    }

    fn hold(&self, addr: IpAddr) -> bool {
        match addr {
            IpAddr::V4(v4) => self.ipv4.iter().any(|net| net.contains(&v4)),
            IpAddr::V6(v6) => self.host_prefix.contains(&v6),
        }
    }
}

/// The ranges Tailscale gives the addresses on a tailnet.
// spec: LINUX#host-reporting
fn on_tailnet(addr: IpAddr) -> bool {
    let v4: Ipv4Net = "100.64.0.0/10".parse().expect("valid IPv4 range");
    let v6: Ipv6Net = "fd7a:115c:a1e0::/48".parse().expect("valid IPv6 range");
    match addr {
        IpAddr::V4(a) => v4.contains(&a),
        IpAddr::V6(a) => v6.contains(&a),
    }
}

fn is_link_local(addr: IpAddr) -> bool {
    match addr {
        IpAddr::V4(a) => a.is_link_local(),
        IpAddr::V6(a) => a.is_unicast_link_local(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Bridge,
    /// A link that only ever joins a container or a virtual machine to the
    /// host: a veth pair's end, or a tun or tap device.
    Virtual,
    Other,
}

#[derive(Debug, Clone)]
pub(crate) struct Link {
    pub(crate) index: u32,
    pub(crate) name: String,
    pub(crate) loopback: bool,
    pub(crate) kind: Kind,
    /// The bridge or bond the link is a port of.
    pub(crate) controller: Option<u32>,
}

impl Link {
    fn from_message(message: &LinkMessage) -> Self {
        let mut kind = Kind::Other;
        let mut controller = None;
        let mut name = String::new();
        for attribute in &message.attributes {
            match attribute {
                LinkAttribute::IfName(link_name) => name = link_name.clone(),
                LinkAttribute::LinkInfo(infos) => {
                    for info in infos {
                        if let LinkInfo::Kind(info_kind) = info {
                            kind = match info_kind {
                                InfoKind::Bridge => Kind::Bridge,
                                // spec: HOST#local-addresses
                                // A tun device is a container's or the NAT64
                                // translator's, never the host's own network.
                                InfoKind::Veth | InfoKind::Tun => Kind::Virtual,
                                _ => Kind::Other,
                            };
                        }
                    }
                }
                LinkAttribute::Controller(index) => controller = Some(*index),
                _ => {}
            }
        }
        Self {
            index: message.header.index,
            name,
            loopback: message.header.flags.contains(LinkFlags::Loopback),
            kind,
            controller,
        }
    }
}

/// The address an interface holds: its local end, which on a point-to-point
/// IPv4 link differs from the peer address the kernel also gives.
pub(crate) fn address_of(message: &AddressMessage) -> Option<(u32, IpAddr)> {
    let local = message.attributes.iter().find_map(|a| match a {
        AddressAttribute::Local(addr) => Some(*addr),
        _ => None,
    });
    let address = message.attributes.iter().find_map(|a| match a {
        AddressAttribute::Address(addr) => Some(*addr),
        _ => None,
    });
    local.or(address).map(|addr| (message.header.index, addr))
}

/// Whether `link` is a virtual link of containers, or a bridge whose ports
/// are all such links, as every container bridge's are, and a bridge carrying
/// the host's own network's are not.
pub(crate) fn of_containers(link: &Link, links: &[Link]) -> bool {
    match link.kind {
        Kind::Virtual => true,
        Kind::Bridge => links
            .iter()
            .filter(|port| port.controller == Some(link.index))
            .all(|port| port.kind == Kind::Virtual),
        Kind::Other => false,
    }
}

/// The host's local addresses among `addresses`, in order and without
/// repeats.
// spec: HOST#local-addresses
fn select(links: &[Link], addresses: &[(u32, IpAddr)], own: &OwnNetworks) -> Vec<IpAddr> {
    addresses
        .iter()
        .filter(|(index, _)| {
            !links
                .iter()
                .any(|link| link.index == *index && of_containers(link, links))
        })
        .map(|(_, addr)| *addr)
        .filter(|addr| {
            !addr.is_loopback()
                && !addr.is_unspecified()
                && !addr.is_multicast()
                && !is_link_local(*addr)
                && !on_tailnet(*addr)
                && !own.hold(*addr)
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// The host's network interfaces, as the kernel lists them now.
pub(crate) async fn links() -> Result<Vec<Link>, String> {
    let (connection, handle, _) = rtnetlink::new_connection()
        .map_err(|e| format!("cannot open rtnetlink to read the host's interfaces: {e}"))?;
    tokio::spawn(connection);

    handle
        .link()
        .get()
        .execute()
        .map_ok(|message| Link::from_message(&message))
        .try_collect()
        .await
        .map_err(|e| format!("cannot list the host's interfaces: {e}"))
}

/// The host's local addresses, as its network interfaces hold them now.
// spec: HOST#local-addresses
pub async fn local_addresses(own: &OwnNetworks) -> Result<Vec<IpAddr>, String> {
    let links = links().await?;
    let (connection, handle, _) = rtnetlink::new_connection()
        .map_err(|e| format!("cannot open rtnetlink to read the host's addresses: {e}"))?;
    tokio::spawn(connection);

    let addresses: Vec<(u32, IpAddr)> = handle
        .address()
        .get()
        .execute()
        .try_filter_map(|message| async move { Ok(address_of(&message)) })
        .try_collect()
        .await
        .map_err(|e| format!("cannot list the host's addresses: {e}"))?;
    Ok(select(&links, &addresses, own))
}

/// How long one request for a public address may take, connecting included.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);

/// The services that answer a request with the address it came from, as plain
/// text, tried in turn until one answers: the services and order bestool's
/// alertd uses.
// spec: HOST#public-addresses
const IPV4_SERVICES: &[&str] = &[
    "https://ipv4.icanhazip.com",
    "https://api4.ipify.org",
    "https://ifconfig.me/ip",
];
// spec: HOST#public-addresses
const IPV6_SERVICES: &[&str] = &[
    "https://ipv6.icanhazip.com",
    "https://api6.ipify.org",
    "https://ifconfig.me/ip",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    V4,
    V6,
}

impl Family {
    fn unspecified(self) -> IpAddr {
        match self {
            Self::V4 => Ipv4Addr::UNSPECIFIED.into(),
            Self::V6 => Ipv6Addr::UNSPECIFIED.into(),
        }
    }
}

/// The address `service` says a request over `family` came from, taking at
/// most [`LOOKUP_TIMEOUT`].
// spec: HOST#public-addresses
async fn look_up(service: &str, family: Family) -> Result<IpAddr, String> {
    // Bound to the family's unspecified address, the client connects over
    // that family alone.
    let client = reqwest::Client::builder()
        .local_address(family.unspecified())
        .timeout(LOOKUP_TIMEOUT)
        .no_proxy()
        .build()
        .map_err(|e| format!("cannot build the lookup's client: {e}"))?;
    let body = client
        .get(service)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| format!("cannot look up the public address from {service}: {e}"))?
        .text()
        .await
        .map_err(|e| format!("cannot read the public address from {service}: {e}"))?;
    let addr: IpAddr = body
        .trim()
        .parse()
        .map_err(|e| format!("{service} gave {:?}, not an address: {e}", body.trim()))?;
    let matches = match family {
        Family::V4 => addr.is_ipv4(),
        Family::V6 => addr.is_ipv6(),
    };
    if !matches {
        return Err(format!(
            "{service} gave {addr} for a request over IPv{}",
            match family {
                Family::V4 => 4,
                Family::V6 => 6,
            }
        ));
    }
    Ok(addr)
}

/// The address the first of `services` to answer says a request over
/// `family` came from.
// spec: HOST#public-addresses
async fn look_up_first(services: &[&str], family: Family) -> Result<IpAddr, String> {
    let mut failures = Vec::new();
    for service in services {
        match look_up(service, family).await {
            Ok(addr) => return Ok(addr),
            Err(why) => failures.push(why),
        }
    }
    Err(failures.join("; "))
}

/// The host's public IPv4 address.
// spec: HOST#public-addresses
pub async fn public_ipv4() -> Result<Ipv4Addr, String> {
    match look_up_first(IPV4_SERVICES, Family::V4).await? {
        IpAddr::V4(addr) => Ok(addr),
        IpAddr::V6(addr) => Err(format!("{addr} is not an IPv4 address")),
    }
}

/// The host's public IPv6 address.
// spec: HOST#public-addresses
pub async fn public_ipv6() -> Result<Ipv6Addr, String> {
    match look_up_first(IPV6_SERVICES, Family::V6).await? {
        IpAddr::V6(addr) => Ok(addr),
        IpAddr::V4(addr) => Err(format!("{addr} is not an IPv6 address")),
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;

    fn own() -> OwnNetworks {
        OwnNetworks::new("fd12:3456:789a::/48".parse().unwrap())
    }

    fn link(index: u32, kind: Kind, controller: Option<u32>) -> Link {
        Link {
            index,
            name: String::new(),
            loopback: false,
            kind,
            controller,
        }
    }

    fn addr(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    // spec: HOST#local-addresses
    // spec: LINUX#host-reporting
    #[test]
    fn loopback_link_local_and_tailnet_addresses_are_not_local() {
        let links = [link(1, Kind::Other, None), link(2, Kind::Other, None)];
        let addresses = [
            (1, addr("127.0.0.1")),
            (1, addr("::1")),
            (2, addr("192.168.1.20")),
            (2, addr("169.254.3.4")),
            (2, addr("fe80::1")),
            (2, addr("2001:db8::20")),
            (2, addr("100.101.102.103")),
            (2, addr("fd7a:115c:a1e0::1234")),
            (2, addr("100.63.0.1")),
        ];

        assert_eq!(
            select(&links, &addresses, &own()),
            [
                addr("100.63.0.1"),
                addr("192.168.1.20"),
                addr("2001:db8::20")
            ]
        );
    }

    // spec: HOST#local-addresses
    #[test]
    fn the_runtimes_own_networks_are_not_local() {
        let links = [link(1, Kind::Other, None)];
        let addresses = [
            (1, addr("10.0.0.5")),
            (1, addr("fd12:3456:789a:1::1")),
            (1, addr("fd12:3456:789a:ff::1")),
            (1, addr("10.89.255.1")),
            (1, addr("10.89.254.1")),
            (1, addr("fd12:3456:789b::1")),
        ];

        assert_eq!(
            select(&links, &addresses, &own()),
            [addr("10.0.0.5"), addr("fd12:3456:789b::1")]
        );
    }

    // spec: HOST#local-addresses
    #[test]
    fn container_bridges_and_virtual_links_are_not_local() {
        let links = [
            link(2, Kind::Other, Some(3)),
            link(3, Kind::Bridge, None),
            link(4, Kind::Bridge, None),
            link(5, Kind::Virtual, Some(4)),
            link(6, Kind::Virtual, Some(4)),
            link(8, Kind::Bridge, None),
            link(9, Kind::Virtual, None),
        ];
        let addresses = [
            (3, addr("192.168.1.20")),
            (4, addr("172.17.0.1")),
            (8, addr("10.88.0.1")),
            (9, addr("10.200.0.1")),
        ];

        assert_eq!(select(&links, &addresses, &own()), [addr("192.168.1.20")]);
    }

    // spec: HOST#local-addresses
    #[test]
    fn the_translators_tun_device_is_not_local() {
        let mut message = LinkMessage::default();
        message.header.index = 7;
        message.attributes = vec![
            LinkAttribute::IfName("sdl-nat64".to_owned()),
            LinkAttribute::LinkInfo(vec![LinkInfo::Kind(InfoKind::Tun)]),
        ];
        let tun = Link::from_message(&message);
        assert_eq!(tun.kind, Kind::Virtual);

        let links = [link(1, Kind::Other, None), tun];
        let addresses = [(1, addr("192.168.1.20")), (7, addr("192.0.0.5"))];
        assert_eq!(select(&links, &addresses, &own()), [addr("192.168.1.20")]);
    }

    #[test]
    fn an_addresss_local_end_is_the_one_held() {
        let mut message = AddressMessage::default();
        message.header.index = 3;
        message
            .attributes
            .push(AddressAttribute::Address(addr("10.0.0.2")));
        message
            .attributes
            .push(AddressAttribute::Local(addr("10.0.0.1")));
        assert_eq!(address_of(&message), Some((3, addr("10.0.0.1"))));

        let mut message = AddressMessage::default();
        message.header.index = 4;
        message
            .attributes
            .push(AddressAttribute::Address(addr("2001:db8::1")));
        assert_eq!(address_of(&message), Some((4, addr("2001:db8::1"))));
    }

    /// A service on loopback answering every request with `body`.
    ///
    /// It answers for as long as the test runs, rather than closing after one
    /// request: a listener dropped part-way through frees its port back to the
    /// ephemeral range, where the next service of the same test can be given
    /// it, and a connection to the port the last one closed meets what is
    /// left of that connection rather than the new listener. The task and its
    /// listener go when the test's runtime does.
    async fn serve(body: &'static str) -> String {
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    if stream.read_exact(&mut byte).await.is_err() {
                        break;
                    }
                    request.push(byte[0]);
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            }
        });
        format!("http://127.0.0.1:{port}/")
    }

    // spec: HOST#public-addresses
    #[tokio::test]
    async fn the_public_address_is_the_one_the_service_gives() {
        let service = serve("203.0.113.7\n").await;
        assert_eq!(look_up(&service, Family::V4).await, Ok(addr("203.0.113.7")));
    }

    // spec: HOST#public-addresses
    #[tokio::test]
    async fn a_failed_service_is_followed_by_the_next() {
        let unanswered = {
            let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
                .await
                .unwrap();
            format!("http://{}/", listener.local_addr().unwrap())
        };
        let wrong = serve("not an address").await;
        let right = serve("203.0.113.9").await;

        assert_eq!(
            look_up_first(&[&unanswered, &wrong, &right], Family::V4).await,
            Ok(addr("203.0.113.9"))
        );

        let wrong = serve("2001:db8::9").await;
        let err = look_up_first(&[&unanswered, &wrong], Family::V4)
            .await
            .unwrap_err();
        assert!(err.contains(&unanswered) && err.contains(&wrong), "{err}");
    }

    // spec: HOST#public-addresses
    #[tokio::test]
    async fn an_answer_that_is_not_an_address_of_the_family_is_a_failed_lookup() {
        let service = serve("not an address").await;
        let err = look_up(&service, Family::V4).await.unwrap_err();
        assert!(err.contains("not an address"), "{err}");

        let service = serve("2001:db8::7").await;
        let err = look_up(&service, Family::V4).await.unwrap_err();
        assert!(err.contains("over IPv4"), "{err}");
    }
}
