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

/// The address of a node in its mesh, or nothing for what is not a node ID.
// spec: MADR#mesh-addresses
pub fn address_of(node_id: &str) -> Option<Ipv6Addr> {
    if node_id.len() != 64 || !node_id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let node = u64::from_str_radix(node_id.get(..16)?, 16).ok()?;
    Some(Ipv6Addr::from_bits(
        MESH_PREFIX.network().to_bits() | u128::from(node),
    ))
}
