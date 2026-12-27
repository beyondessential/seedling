//! How containers' traffic gets to the mesh process and back.

use std::net::{Ipv6Addr, SocketAddrV6};

use ipnet::Ipv6Net;

/// The network device that the mesh process reads and writes packets at.
// spec: LINUX#network-interfaces
pub const MESH_LINK: &str = "sdl-mesh";

/// What the addresses of every mesh's nodes begin with.
// spec: MADR#mesh-addresses
pub const MESH_PREFIX: Ipv6Net =
    Ipv6Net::new_assert(Ipv6Addr::new(0xfd6d, 0x6573, 0x6800, 0, 0, 0, 0, 0), 64);

/// Where the mesh process shows that containers' traffic reaches it.
// spec: INFRA#mesh-link-endpoint
pub const LINK_ENDPOINT: SocketAddrV6 = SocketAddrV6::new(
    Ipv6Addr::new(0xfd6d, 0x6573, 0x6800, 0, 0, 0, 0, 1),
    7895,
    0,
    0,
);
