//! Where a node is: the addresses and names it is known and reached by.

use std::{
    collections::BTreeSet,
    fmt,
    net::{IpAddr, Ipv6Addr, SocketAddr},
    str::FromStr,
};

use snafu::{OptionExt, Snafu, ensure};

use crate::id::NodeId;

/// The UDP port on which a node accepts mesh connections.
// spec: MCON#port-reservation
pub const MESH_PORT: u16 = 6374;

/// The bytes that begin every mesh address.
// spec: MADR#mesh-addresses
pub(crate) const MESH_PREFIX: [u8; 8] = [0xfd, 0x6d, 0x65, 0x73, 0x68, 0, 0, 0];

/// How many of a node's own addresses, learned addresses, or names, an
/// announcement can give.
// spec: MWIR#announcements
pub const MAX_OWN: usize = 16;
pub const MAX_LEARNED: usize = 8;
pub const MAX_NAMES: usize = 8;

/// How many of the addresses that a name leads to are tried.
// spec: MCON#finding-peers
pub const MAX_LED_TO: usize = 8;

/// The IPv6 address of a node within its mesh.
// spec: MADR#mesh-addresses
pub fn mesh_address(node: NodeId) -> Ipv6Addr {
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&MESH_PREFIX);
    bytes[8..].copy_from_slice(&node.as_bytes()[..8]);
    bytes.into()
}

/// Whether an address means the same to another node as to this one, so that it
/// can be announced or put in a ticket.
// spec: MWIR#announcements
pub fn can_be_announced(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            !(ip.is_loopback()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_multicast()
                // No machine can have one of these, the broadcast address among
                // them, and paths through relays are numbered in them.
                || ip.octets()[0] >= 240)
        }
        IpAddr::V6(ip) => {
            !(ip.is_loopback()
                || ip.is_unicast_link_local()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.octets().starts_with(&MESH_PREFIX))
        }
    }
}

/// An address of this machine, and the local network that it's on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LocalAddress {
    /// The index of its network interface.
    pub interface: u32,
    pub ip: IpAddr,
    /// How many bits of the address are those of the network.
    pub prefix: u8,
}

impl LocalAddress {
    /// Whether an address is on the same local network.
    pub fn is_beside(&self, address: SocketAddr) -> bool {
        let scoped = match address {
            SocketAddr::V6(address) if address.scope_id() != 0 => {
                address.scope_id() == self.interface
            }
            _ => true,
        };
        let differing = match (self.ip.to_canonical(), address.ip().to_canonical()) {
            (IpAddr::V4(own), IpAddr::V4(other)) => {
                (own.to_bits() ^ other.to_bits()).leading_zeros()
            }
            (IpAddr::V6(own), IpAddr::V6(other)) => {
                (own.to_bits() ^ other.to_bits()).leading_zeros()
            }
            _ => return false,
        };
        scoped && differing >= self.prefix.into()
    }
}

/// The network interfaces that a node does not use by itself, such as one by
/// which the machine is administered.
// spec: MPRC#excluded-interfaces
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Excluded {
    /// Their indexes.
    pub interfaces: BTreeSet<u32>,
    /// Every address they hold.
    pub addresses: BTreeSet<IpAddr>,
}

impl Excluded {
    pub fn holds(&self, address: SocketAddr) -> bool {
        self.addresses.contains(&address.ip().to_canonical())
    }
}

/// An address in the one form it has here, where a socket for both versions of
/// IP gives those of version 4 inside version 6.
pub(crate) fn canonical(address: SocketAddr) -> SocketAddr {
    match address.ip().to_canonical() {
        ip @ IpAddr::V4(_) => SocketAddr::new(ip, address.port()),
        IpAddr::V6(_) => address,
    }
}

/// Those of `addresses` that can be announced, each once.
// spec: MWIR#announcements
pub(crate) fn announceable(addresses: impl IntoIterator<Item = SocketAddr>) -> Vec<SocketAddr> {
    let mut kept = Vec::new();
    for address in addresses {
        let address = SocketAddr::new(address.ip().to_canonical(), address.port());
        if can_be_announced(address.ip()) && !kept.contains(&address) {
            kept.push(address);
        }
    }
    kept
}

/// The part of a node ID that its mesh address holds, which people read as four
/// words.
// spec: MADR#mesh-names
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MeshName([u8; 8]);

const CONSONANTS: &[u8; 16] = b"bdfghjklmnprstvz";
const VOWELS: &[u8; 4] = b"aiou";
const MESH_SUFFIX: &str = ".mesh.internal";

impl MeshName {
    pub fn of(node: NodeId) -> Self {
        Self(
            *node
                .as_bytes()
                .first_chunk()
                .expect("a node ID is longer than eight bytes"),
        )
    }

    pub fn is_of(&self, node: NodeId) -> bool {
        node.as_bytes().starts_with(&self.0)
    }
}

impl fmt::Display for MeshName {
    // spec: MADR#mesh-names
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (nth, word) in self.0.as_chunks::<2>().0.iter().enumerate() {
            if nth > 0 {
                f.write_str("-")?;
            }
            let word = u16::from_be_bytes(*word);
            for (shift, letters) in [
                (12, &CONSONANTS[..]),
                (10, VOWELS),
                (6, CONSONANTS),
                (4, VOWELS),
                (0, CONSONANTS),
            ] {
                let letter = usize::from(word >> shift) % letters.len();
                write!(f, "{}", char::from(letters[letter]))?;
            }
        }
        f.write_str(MESH_SUFFIX)
    }
}

impl fmt::Debug for MeshName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MeshName({self})")
    }
}

#[derive(Debug, Snafu, PartialEq, Eq)]
#[snafu(display("not a mesh name, which is four words of five letters and then {MESH_SUFFIX}"))]
pub struct ParseMeshNameError;

impl FromStr for MeshName {
    type Err = ParseMeshNameError;

    fn from_str(text: &str) -> Result<Self, ParseMeshNameError> {
        let words = text
            .strip_suffix(MESH_SUFFIX)
            .context(ParseMeshNameSnafu)?
            .split('-')
            .map(|word| {
                let letters: [u8; 5] = word.as_bytes().try_into().ok()?;
                let place = |letters: &[u8], letter| {
                    let found = letters.iter().position(|other| *other == letter)?;
                    u16::try_from(found).ok()
                };
                let word = place(CONSONANTS, letters[0])? << 12
                    | place(VOWELS, letters[1])? << 10
                    | place(CONSONANTS, letters[2])? << 6
                    | place(VOWELS, letters[3])? << 4
                    | place(CONSONANTS, letters[4])?;
                Some(word.to_be_bytes())
            })
            .collect::<Option<Vec<_>>>()
            .context(ParseMeshNameSnafu)?;
        Ok(Self(
            words.concat().try_into().ok().context(ParseMeshNameSnafu)?,
        ))
    }
}

/// The name of a host in DNS, in lower case and with no dot at the end.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DnsName(String);

#[derive(Debug, Snafu, PartialEq, Eq)]
#[snafu(display("not a DNS name"))]
pub struct ParseDnsNameError;

impl DnsName {
    // spec: MWIR#announcements
    const MAX: usize = 253;

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for DnsName {
    type Err = ParseDnsNameError;

    // spec: MWIR#announcements
    fn from_str(text: &str) -> Result<Self, ParseDnsNameError> {
        let name = text.strip_suffix('.').unwrap_or(text);
        let is_label = |label: &str| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        };
        // What ends in a number is an attempt at an IPv4 address.
        let last = name.rsplit('.').next().unwrap_or_default();
        ensure!(
            name.len() <= Self::MAX
                && name.split('.').all(is_label)
                && !last.bytes().all(|byte| byte.is_ascii_digit()),
            ParseDnsNameSnafu
        );
        Ok(Self(name.to_ascii_lowercase()))
    }
}

impl fmt::Display for DnsName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for DnsName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DnsName({self})")
    }
}

/// A DNS name and a port, which is an address once the name is looked up.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NamedPort {
    pub name: DnsName,
    pub port: u16,
}

impl fmt::Display for NamedPort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.name, self.port)
    }
}

/// Somewhere to try a node, as an operator gives it.
// spec: MCON#finding-peers
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Place {
    Address(SocketAddr),
    Name(NamedPort),
}

#[derive(Debug, Snafu, PartialEq, Eq)]
pub enum ParsePlaceError {
    #[snafu(display("{text:?} is not an IP address or a DNS name, with or without a port"))]
    Form { text: String },
    #[snafu(display("{text:?} means nothing to another host"))]
    Local { text: String },
}

impl Place {
    /// Those of `places` that are addresses, and then those that are names.
    pub fn split(places: impl IntoIterator<Item = Self>) -> (Vec<SocketAddr>, Vec<NamedPort>) {
        let (mut addresses, mut names) = (Vec::new(), Vec::new());
        for place in places {
            match place {
                Self::Address(address) => addresses.push(address),
                Self::Name(name) => names.push(name),
            }
        }
        (addresses, names)
    }
}

impl FromStr for Place {
    type Err = ParsePlaceError;

    // spec: MSHM#shared-forms
    fn from_str(text: &str) -> Result<Self, ParsePlaceError> {
        let address = text
            .parse::<SocketAddr>()
            .or_else(|_| text.parse().map(|ip| SocketAddr::new(ip, MESH_PORT)));
        if let Ok(address) = address {
            let ip = address.ip().to_canonical();
            ensure!(can_be_announced(ip), LocalSnafu { text });
            return Ok(Self::Address(SocketAddr::new(ip, address.port())));
        }
        let (name, port) = match text.rsplit_once(':') {
            Some((name, port)) => (name, port.parse().ok()),
            None => (text, Some(MESH_PORT)),
        };
        match (name.parse(), port) {
            (Ok(name), Some(port)) if port != 0 => Ok(Self::Name(NamedPort { name, port })),
            _ => FormSnafu { text }.fail(),
        }
    }
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Address(address) => address.fmt(f),
            Self::Name(name) => name.fmt(f),
        }
    }
}

/// What a node says of itself to people.
// spec: MADR#descriptions
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Description(String);

#[derive(Debug, Snafu, PartialEq, Eq)]
#[snafu(display("a description is from 1 to 64 bytes, with no control character"))]
pub struct ParseDescriptionError;

impl Description {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Description {
    type Err = ParseDescriptionError;

    // spec: MWIR#announcements
    fn from_str(text: &str) -> Result<Self, ParseDescriptionError> {
        ensure!(
            (1..=64).contains(&text.len()) && !text.chars().any(char::is_control),
            ParseDescriptionSnafu
        );
        Ok(Self(text.to_owned()))
    }
}

impl fmt::Display for Description {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The words are from the reference encoder of the proquint proposal, whose
    // own examples give 127.0.0.1 as lusab-babad and 63.84.220.193 as
    // gutih-tugad.
    // spec: MADR#mesh-names
    // spec: MADR#mesh-addresses
    #[test]
    fn a_node_is_known_by_a_name_and_address_worked_out_from_its_id() {
        let mut bytes = [0xee; 32];
        bytes[..8].copy_from_slice(&[127, 0, 0, 1, 63, 84, 220, 193]);
        let node = NodeId::from_bytes(bytes);
        let name = MeshName::of(node);
        assert_eq!(name.to_string(), "lusab-babad-gutih-tugad.mesh.internal");
        assert_eq!(name.to_string().parse(), Ok(name));
        assert!(name.is_of(node));
        assert!(!name.is_of(NodeId::from_bytes([0xee; 32])));

        assert_eq!(
            mesh_address(node),
            "fd6d:6573:6800:0:7f00:1:3f54:dcc1"
                .parse::<Ipv6Addr>()
                .unwrap()
        );
    }

    // spec: MADR#mesh-names
    #[test]
    fn a_name_in_any_other_form_is_not_a_mesh_name() {
        for text in [
            "",
            "lusab-babad-gutih-tugad",
            "lusab-babad-gutih.mesh.internal",
            "lusab-babad-gutih-tugad-babab.mesh.internal",
            "Lusab-babad-gutih-tugad.mesh.internal",
            "lusab-babad-gutih-tugae.mesh.internal",
            "lusab-babad-gutih-tuga\u{e9}.mesh.internal",
        ] {
            assert!(text.parse::<MeshName>().is_err(), "{text}");
        }
    }

    // spec: MSHM#shared-forms
    #[test]
    fn a_place_is_an_address_or_a_name_with_or_without_a_port() {
        for (text, read) in [
            ("192.0.2.1", "192.0.2.1:6374"),
            ("192.0.2.1:7000", "192.0.2.1:7000"),
            ("2001:db8::1", "[2001:db8::1]:6374"),
            ("[2001:db8::1]:7000", "[2001:db8::1]:7000"),
            ("::ffff:192.0.2.1", "192.0.2.1:6374"),
            ("Central.example.org", "central.example.org:6374"),
            ("central.example.org.:7000", "central.example.org:7000"),
            ("central", "central:6374"),
        ] {
            assert_eq!(text.parse::<Place>().unwrap().to_string(), read, "{text}");
        }
        for text in [
            "",
            " ",
            "192.0.2",
            "192.0.2.256",
            "central.example.org:0",
            "central.example.org:65536",
            "central example",
            "-central",
            "a..b",
            "http://central",
        ] {
            assert!(
                matches!(text.parse::<Place>(), Err(ParsePlaceError::Form { .. })),
                "{text}"
            );
        }
    }

    // spec: MWIR#announcements
    #[test]
    fn an_address_that_means_nothing_elsewhere_is_no_place() {
        for text in [
            "127.0.0.1",
            "169.254.1.1",
            "0.0.0.0",
            "255.255.255.255",
            "240.0.0.2",
            "::ffff:254.1.1.1",
            "::1",
            "::ffff:127.0.0.1",
            "[fe80::1]:6374",
            "ff02::1",
            "fd6d:6573:6800:0:1::1",
        ] {
            assert!(
                matches!(text.parse::<Place>(), Err(ParsePlaceError::Local { .. })),
                "{text}"
            );
        }
        assert!("fd6d:6573:6812::1".parse::<Place>().is_ok());
    }

    // spec: MWIR#announcements
    #[test]
    fn a_dns_name_has_a_limit() {
        let label = "a".repeat(63);
        let name = [&label[..], &label, &label, &label[..61]].join(".");
        assert_eq!(name.len(), 253);
        assert!(name.parse::<DnsName>().is_ok());
        assert!(format!("{name}a").parse::<DnsName>().is_err());
        assert!("a".repeat(64).parse::<DnsName>().is_err());
    }

    // spec: MWIR#announcements
    #[test]
    fn a_description_has_limits() {
        for good in ["a", "Central, Suva", &"\u{101}".repeat(32)] {
            assert!(good.parse::<Description>().is_ok(), "{good}");
        }
        for bad in ["", &"a".repeat(65), "two\nlines", "\u{7}"] {
            assert!(bad.parse::<Description>().is_err(), "{bad:?}");
        }
    }
}
