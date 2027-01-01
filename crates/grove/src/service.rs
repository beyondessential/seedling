//! The services that nodes offer each other, and what they say of them on the
//! wire.

use std::{collections::BTreeSet, fmt, str::FromStr, time::Duration};

use minicbor::Decoder;
use snafu::Snafu;

use crate::{cbor, fields::Fields, id::NodeId, statement::Invalid, trust::NodeType};

pub(crate) mod compression;

/// How long a client's node waits for the answer to a request.
// spec: MSVC#traffic
pub const ANSWER_LIMIT: Duration = Duration::from_secs(20);

/// How long an exposing node waits for a target to accept.
// spec: MSVC#traffic
pub const TARGET_LIMIT: Duration = Duration::from_secs(10);

/// How long a UDP connection is quiet for before it closes.
// spec: MSVC#traffic
pub const QUIET_LIMIT: Duration = Duration::from_secs(2 * 60);

/// How long a client's node waits before asking again for a UDP client that it
/// was just refused for.
// spec: MWIR#udp-connections
pub const UDP_REFUSED_FOR: Duration = Duration::from_secs(1);

// spec: MSVC#exposed-services
pub const MAX_TAGS: usize = 16;

/// The longest payload a UDP packet can have.
// spec: MWIR#udp-connections
pub const MAX_PACKET: usize = 65_527;

// spec: MWIR#connection-requests
// spec: MWIR#service-queries
pub(crate) const MAX_REQUEST: usize = 65_536;
// spec: MWIR#service-queries
pub(crate) const MAX_OFFERED: usize = 1_048_576;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Protocol {
    Tcp,
    Udp,
}

impl Protocol {
    // spec: MWIR#service-queries
    fn number(self) -> u8 {
        match self {
            Self::Tcp => 6,
            Self::Udp => 17,
        }
    }

    fn from_number(number: u64) -> Option<Self> {
        [Self::Tcp, Self::Udp]
            .into_iter()
            .find(|protocol| u64::from(protocol.number()) == number)
    }
}

impl fmt::Display for Protocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        })
    }
}

/// What a service is called, or a word that describes one. Both are the word of
/// the node that exposes it, and prove nothing.
// spec: MSVC#exposed-services
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ServiceName(String);

#[derive(Debug, Snafu, PartialEq, Eq)]
#[snafu(display(
    "a name is 3 to 63 letters, digits and hyphens, begins with a letter, and doesn't end with a hyphen"
))]
pub struct ParseServiceNameError;

impl ServiceName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for ServiceName {
    type Err = ParseServiceNameError;

    fn from_str(text: &str) -> Result<Self, ParseServiceNameError> {
        let bytes = text.as_bytes();
        let is_name = (3..=63).contains(&bytes.len())
            && bytes[0].is_ascii_alphabetic()
            && bytes[bytes.len() - 1].is_ascii_alphanumeric()
            && bytes
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-');
        match is_name {
            true => Ok(Self(text.to_owned())),
            false => Err(ParseServiceNameError),
        }
    }
}

impl fmt::Display for ServiceName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Which nodes can use a service.
// spec: MSVC#exposed-services
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Access {
    Everyone,
    Hosts,
    // spec: MSVC#access
    Nodes(BTreeSet<NodeId>),
}

/// A service that this node offers to its peers.
// spec: MSVC#exposed-services
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exposed {
    pub name: ServiceName,
    pub port: u16,
    pub protocol: Protocol,
    pub tags: Vec<ServiceName>,
    pub access: Access,
    /// Whether to compress its traffic, which is for TCP alone.
    pub compression: bool,
}

impl Exposed {
    /// Whether a trusted node may use the service of one of type `own`.
    // spec: MSVC#access
    pub(crate) fn allows(&self, own: NodeType, node: NodeId, node_type: NodeType) -> bool {
        if !own.host && !node_type.host {
            return false;
        }
        match &self.access {
            Access::Everyone => true,
            Access::Hosts => node_type.host,
            Access::Nodes(nodes) => nodes.contains(&node),
        }
    }
}

/// A service that a peer says this node can use.
// spec: MSVC#discovery
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Offered {
    pub name: ServiceName,
    pub port: u16,
    pub protocol: Protocol,
    pub tags: Vec<ServiceName>,
}

/// Why a connection to a service did not open.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Refusal {
    /// The exposing node has no such service that the client's can use.
    NotOffered,
    TargetRefused,
    /// The target could not be reached, or there was none.
    TargetUnreachable,
    /// The exposing node could not be reached, or did not answer in time.
    NodeUnreachable,
    /// The request has something in it that the exposing node's version does not
    /// know and can't pass over.
    // spec: MWIR#unknown-fields
    NotUnderstood,
}

/// A compression format, by the number it has on the wire.
// spec: MWIR#compressed-traffic
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Format {
    Zstandard = 1,
}

/// The first of the other end's formats that this node has.
// spec: MWIR#compressed-traffic
pub(crate) fn choose(formats: &[u64]) -> Option<Format> {
    formats
        .contains(&(Format::Zstandard as u64))
        .then_some(Format::Zstandard)
}

mod request {
    pub(super) const PORT: i64 = 1;
    pub(super) const FORMATS: i64 = 2;
}

/// What a client's node asks for on the stream of a connection.
// spec: MWIR#connection-requests
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Asked {
    /// One above 65,535 is for a service that nodes have of themselves.
    // spec: MSVC#built-in-services
    pub(crate) port: u64,
    /// The numbers of the compression formats it has, for TCP.
    pub(crate) formats: Vec<u64>,
}

/// Why a request can't be gone by.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NotAsked {
    /// It is limited in a way not known here, and is for this port where it says
    /// which.
    // spec: MWIR#unknown-fields
    Limited(Option<u64>),
    Undecodable,
}

impl Asked {
    pub(crate) fn encode(port: u16, protocol: Protocol) -> Vec<u8> {
        cbor::encode(|out| match protocol {
            Protocol::Tcp => {
                out.map(2)?.i64(request::PORT)?.u16(port)?;
                out.i64(request::FORMATS)?.array(1)?;
                out.u8(Format::Zstandard as u8).map(drop)
            }
            Protocol::Udp => out.map(1)?.i64(request::PORT)?.u16(port).map(drop),
        })
    }

    pub(crate) fn decode(encoded: &[u8], protocol: Protocol) -> Result<Self, NotAsked> {
        let undecodable = |_: Invalid| NotAsked::Undecodable;
        let fields = Fields::decode_even_limited(encoded).map_err(undecodable)?;
        let port = fields.unsigned(request::PORT);
        if fields.is_limited() {
            return Err(NotAsked::Limited(port.ok()));
        }
        let formats = match protocol {
            Protocol::Tcp => fields.if_given(request::FORMATS, |fields, field| {
                fields.readable(field, |item| item.u64().map_err(|_| Invalid::Field))
            }),
            Protocol::Udp => Ok(None),
        };
        Ok(Self {
            port: port.map_err(undecodable)?,
            formats: formats.map_err(undecodable)?.unwrap_or_default(),
        })
    }
}

mod answer {
    pub(super) const RESULT: i64 = 1;
    pub(super) const NAME: i64 = 2;
    pub(super) const FORMAT: i64 = 3;
}

/// What the exposing node says to a request.
// spec: MWIR#connection-requests
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Answer {
    pub(crate) result: Result<(), Refusal>,
    pub(crate) name: Option<ServiceName>,
    pub(crate) format: Option<Format>,
}

impl Answer {
    pub(crate) fn encode(&self) -> Vec<u8> {
        let Self {
            result,
            name,
            format,
        } = self;
        let result = match result {
            Ok(()) => 0,
            Err(Refusal::NotOffered) => 1,
            Err(Refusal::TargetRefused) => 2,
            Err(Refusal::TargetUnreachable | Refusal::NodeUnreachable) => 3,
            Err(Refusal::NotUnderstood) => 4,
        };
        cbor::encode(|out| {
            out.map(1 + u64::from(name.is_some()) + u64::from(format.is_some()))?
                .i64(answer::RESULT)?
                .u8(result)?;
            if let Some(name) = name {
                out.i64(answer::NAME)?.str(name.as_str())?;
            }
            if let Some(format) = format {
                out.i64(answer::FORMAT)?.u8(*format as u8)?;
            }
            Ok(())
        })
    }

    /// Nothing where it makes no sense, or names a format this node hasn't.
    pub(crate) fn decode(encoded: &[u8], protocol: Protocol) -> Option<Self> {
        let fields = Fields::decode(encoded).ok()?;
        let (result, is_named) = match fields.unsigned(answer::RESULT).ok()? {
            0 => (Ok(()), true),
            1 => (Err(Refusal::NotOffered), false),
            2 => (Err(Refusal::TargetRefused), true),
            3 => (Err(Refusal::TargetUnreachable), true),
            4 => (Err(Refusal::NotUnderstood), false),
            // spec: MWIR#connection-requests
            _ => (Err(Refusal::TargetUnreachable), false),
        };
        let name = fields.if_given(answer::NAME, Fields::text).ok()?;
        if is_named && name.is_none() {
            return None;
        }
        let format = match protocol {
            Protocol::Tcp => fields.if_given(answer::FORMAT, Fields::unsigned).ok()?,
            Protocol::Udp => None,
        };
        Some(Self {
            result,
            // spec: MWIR#connection-requests
            name: name.and_then(|name| name.parse().ok()),
            format: match format {
                Some(format) => Some(choose(&[format])?),
                None => None,
            },
        })
    }
}

/// What to find among the services of other nodes, which is each that has all
/// of what is given here.
// spec: MSVC#searches
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wanted {
    pub name: Option<ServiceName>,
    pub tags: Vec<ServiceName>,
    pub protocol: Option<Protocol>,
}

impl Wanted {
    pub(crate) fn query(&self) -> Query<'_> {
        Query {
            name: self.name.as_ref().map(ServiceName::as_str),
            tags: self.tags.iter().map(ServiceName::as_str).collect(),
            protocol: self.protocol.map(|protocol| protocol.number().into()),
        }
    }
}

/// What a node asks a peer for. It can hold names that no service could have,
/// and protocols that aren't known here, and finds nothing then.
// spec: MWIR#service-queries
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Query<'a> {
    name: Option<&'a str>,
    /// Each once, however often it was asked for, so that a service is soon
    /// done with.
    tags: BTreeSet<&'a str>,
    protocol: Option<u64>,
}

mod entry {
    pub(super) const NAME: i64 = 1;
    pub(super) const TAGS: i64 = 2;
    pub(super) const PROTOCOL: i64 = 3;
}

impl<'a> Query<'a> {
    pub(crate) fn encode(&self) -> Vec<u8> {
        let Self {
            name,
            tags,
            protocol,
        } = self;
        let entries = [name.is_some(), !tags.is_empty(), protocol.is_some()];
        cbor::encode(|out| {
            out.map(entries.into_iter().filter(|given| *given).count() as u64)?;
            if let Some(name) = name {
                out.i64(entry::NAME)?.str(name)?;
            }
            if !tags.is_empty() {
                out.i64(entry::TAGS)?.array(tags.len() as u64)?;
                for tag in tags {
                    out.str(tag)?;
                }
            }
            if let Some(protocol) = protocol {
                out.i64(entry::PROTOCOL)?.u64(*protocol)?;
            }
            Ok(())
        })
    }

    /// Nothing where it makes no sense. A tag that can't be read is passed over,
    /// so that the answer is wider and not narrower for it.
    pub(crate) fn decode(encoded: &'a [u8]) -> Option<Self> {
        let fields = Fields::decode(encoded).ok()?;
        let tags = fields.if_given(entry::TAGS, |fields, field| {
            fields.readable(field, decode_text)
        });
        Some(Self {
            name: fields.if_given(entry::NAME, Fields::text).ok()?,
            tags: tags.ok()?.unwrap_or_default().into_iter().collect(),
            protocol: fields.if_given(entry::PROTOCOL, Fields::unsigned).ok()?,
        })
    }

    /// Whether a service has all that this asks for.
    // spec: MSVC#searches
    pub(crate) fn finds(
        &self,
        name: &ServiceName,
        protocol: Protocol,
        tags: &[ServiceName],
    ) -> bool {
        self.name.is_none_or(|wanted| wanted == name.as_str())
            && self
                .protocol
                .is_none_or(|wanted| wanted == protocol.number().into())
            && self
                .tags
                .iter()
                .all(|wanted| tags.iter().any(|tag| tag.as_str() == *wanted))
    }
}

fn decode_text<'a>(item: &mut Decoder<'a>) -> Result<&'a str, Invalid> {
    item.str().map_err(|_| Invalid::Field)
}

mod offered {
    pub(super) const NAME: i64 = 1;
    pub(super) const PORT: i64 = 2;
    pub(super) const PROTOCOL: i64 = 3;
    pub(super) const TAGS: i64 = 4;
}

// spec: MWIR#service-queries
pub(crate) fn encode_offered<'a>(services: impl ExactSizeIterator<Item = &'a Exposed>) -> Vec<u8> {
    cbor::encode(|out| {
        out.array(services.len() as u64)?;
        for service in services {
            let Exposed {
                name,
                port,
                protocol,
                tags,
                ..
            } = service;
            out.map(3 + u64::from(!tags.is_empty()))?;
            out.i64(offered::NAME)?.str(name.as_str())?;
            out.i64(offered::PORT)?.u16(*port)?;
            out.i64(offered::PROTOCOL)?.u8(protocol.number())?;
            if !tags.is_empty() {
                out.i64(offered::TAGS)?.array(tags.len() as u64)?;
                for tag in tags {
                    out.str(tag.as_str())?;
                }
            }
        }
        Ok(())
    })
}

/// The services of an answer, less any that no node could expose. Nothing where
/// the whole makes no sense.
// spec: MWIR#service-queries
// spec: MWIR#unknown-items
pub(crate) fn decode_offered(encoded: &[u8]) -> Option<Vec<Offered>> {
    let mut services: Vec<_> = cbor::items(encoded)?
        .into_iter()
        .filter_map(decode_one)
        .collect();
    services.sort();
    Some(services)
}

fn decode_one(encoded: &[u8]) -> Option<Offered> {
    let fields = Fields::decode(encoded).ok()?;
    let port = fields.unsigned(offered::PORT).ok()?;
    let tags = fields.if_given(offered::TAGS, |fields, field| {
        fields.readable(field, decode_text)
    });
    Some(Offered {
        name: fields.text(offered::NAME).ok()?.parse().ok()?,
        // One above 65,535 is of a service that nodes have of themselves.
        // spec: MSVC#built-in-services
        port: u16::try_from(port).ok().filter(|port| *port != 0)?,
        protocol: Protocol::from_number(fields.unsigned(offered::PROTOCOL).ok()?)?,
        tags: tags
            .ok()?
            .unwrap_or_default()
            .into_iter()
            .filter_map(|tag| tag.parse().ok())
            .take(MAX_TAGS)
            .collect(),
    })
}

/// What a QUIC datagram holds.
// spec: MWIR#service-datagrams
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Datagram<'a> {
    /// A packet of the UDP connection with this number.
    Packet(u64, &'a [u8]),
    Icmp(&'a [u8]),
    /// A packet between two nodes, on the path with this number.
    // spec: MWIR#relayed-packets
    Relayed(u64, &'a [u8]),
}

mod datagram {
    pub(super) const PACKET: u8 = 1;
    pub(super) const ICMP: u8 = 2;
    pub(super) const RELAYED: u8 = 3;
}

impl<'a> Datagram<'a> {
    pub(crate) fn encode(&self) -> Vec<u8> {
        let numbered = |kind, number| cbor::encode(|out| out.u8(kind)?.u64(number).map(drop));
        let (mut encoded, rest) = match self {
            Self::Packet(number, payload) => (numbered(datagram::PACKET, *number), payload),
            Self::Relayed(number, packet) => (numbered(datagram::RELAYED, *number), packet),
            Self::Icmp(message) => (
                cbor::encode(|out| out.u8(datagram::ICMP).map(drop)),
                message,
            ),
        };
        encoded.extend_from_slice(rest);
        encoded
    }

    /// Nothing for one to drop.
    pub(crate) fn decode(encoded: &'a [u8]) -> Option<Self> {
        let (kind, rest) = split_number(encoded)?;
        match u8::try_from(kind).ok()? {
            datagram::PACKET => split_number(rest).map(|(number, rest)| Self::Packet(number, rest)),
            datagram::ICMP => Some(Self::Icmp(rest)),
            datagram::RELAYED => {
                split_number(rest).map(|(number, rest)| Self::Relayed(number, rest))
            }
            _ => None,
        }
    }
}

/// A CBOR unsigned integer in deterministic encoding, and what follows it.
fn split_number(encoded: &[u8]) -> Option<(u64, &[u8])> {
    let mut decoder = Decoder::new(encoded);
    let number = decoder.u64().ok()?;
    let (head, rest) = encoded.split_at_checked(decoder.position())?;
    cbor::is_deterministic(head).then_some((number, rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &str) -> ServiceName {
        text.parse().unwrap()
    }

    fn hex(text: &str) -> Vec<u8> {
        hex::decode(text).unwrap()
    }

    // spec: MSVC#exposed-services
    #[test]
    fn a_name_keeps_to_the_rules_for_names() {
        for text in ["abc", "a-b", "Postgres15", &"a".repeat(63)] {
            assert_eq!(text.parse::<ServiceName>().unwrap().as_str(), text);
        }
        for text in [
            "",
            "ab",
            "1bc",
            "-bc",
            "ab-",
            "a_b",
            "a b",
            "caf\u{e9}",
            &"a".repeat(64),
        ] {
            assert!(text.parse::<ServiceName>().is_err(), "{text}");
        }
    }

    // spec: MWIR#connection-requests
    #[test]
    fn a_request_is_written_and_read() {
        for (protocol, port, written) in [
            (Protocol::Tcp, 5432, "a201191538028101"),
            (Protocol::Udp, 53, "a1011835"),
        ] {
            assert_eq!(hex::encode(Asked::encode(port, protocol)), written);
            let read = Asked::decode(&hex(written), protocol).unwrap();
            assert_eq!(read.port, port.into());
        }
        for (text, port, formats, why) in [
            ("a20118350283070201", 53, &[7, 2, 1][..], "other formats"),
            ("a1011835", 53, &[], "no formats"),
            (
                "a201183502820af6",
                53,
                &[10],
                "a format that isn't a number",
            ),
            ("a201183518c800", 53, &[], "a field that isn't known"),
            ("a1011a00010000", 65_536, &[], "a port that no app has"),
        ] {
            let read = Asked::decode(&hex(text), Protocol::Tcp);
            let formats = formats.to_vec();
            assert_eq!(read, Ok(Asked { port, formats }), "{why}");
        }
        for (text, why) in [
            ("", "nothing"),
            ("a0", "no port"),
            ("80", "no map"),
            ("a10120", "a port that isn't one"),
            ("a20118350201", "formats that aren't an array"),
            ("a101190035", "a longer number than needed"),
            ("a101183500", "more after the end"),
        ] {
            let read = Asked::decode(&hex(text), Protocol::Tcp);
            assert_eq!(read, Err(NotAsked::Undecodable), "{why}");
        }
        for (text, port) in [
            ("a20118352000", Some(53)),
            ("a12000", None),
            ("a201f62000", None),
        ] {
            let read = Asked::decode(&hex(text), Protocol::Udp);
            assert_eq!(read, Err(NotAsked::Limited(port)), "{text}");
        }
    }

    // spec: MWIR#connection-requests
    #[test]
    fn an_answer_is_written_and_read() {
        let answer = |result, name: Option<&str>, format| Answer {
            result,
            name: name.map(|name| name.parse().unwrap()),
            format,
        };
        for (protocol, answer, written) in [
            (
                Protocol::Tcp,
                answer(Ok(()), Some("central"), Some(Format::Zstandard)),
                "a30100026763656e7472616c0301",
            ),
            (
                Protocol::Tcp,
                answer(Ok(()), Some("abc"), None),
                "a201000263616263",
            ),
            (
                Protocol::Tcp,
                answer(Err(Refusal::NotOffered), None, None),
                "a10101",
            ),
            (
                Protocol::Udp,
                answer(Err(Refusal::TargetRefused), Some("abc"), None),
                "a201020263616263",
            ),
            (
                Protocol::Udp,
                answer(Err(Refusal::TargetUnreachable), Some("abc"), None),
                "a201030263616263",
            ),
            (
                Protocol::Udp,
                answer(Err(Refusal::NotUnderstood), None, None),
                "a10104",
            ),
        ] {
            assert_eq!(hex::encode(answer.encode()), written);
            assert_eq!(Answer::decode(&hex(written), protocol), Some(answer));
        }
        let read = |text, protocol| Answer::decode(&hex(text), protocol);
        for (text, expected, why) in [
            (
                "a1011863",
                answer(Err(Refusal::TargetUnreachable), None, None),
                "a result that isn't known",
            ),
            (
                "a2010002623d3d",
                answer(Ok(()), None, None),
                "a name that breaks the rules",
            ),
            (
                "a30100026361626318c800",
                answer(Ok(()), Some("abc"), None),
                "a field that isn't known",
            ),
        ] {
            assert_eq!(read(text, Protocol::Tcp), Some(expected), "{why}");
        }
        for (text, why) in [
            ("a30100026361626303182a", "a format nobody offered"),
            ("a10100", "no name"),
            ("a2010002f6", "a name that isn't text"),
            ("a10263616263", "no result"),
            ("a30100026361626320f5", "a limit that isn't known"),
        ] {
            assert_eq!(read(text, Protocol::Tcp), None, "{why}");
        }
    }

    // spec: MWIR#service-queries
    #[test]
    fn a_query_is_written_and_read() {
        let named = Wanted {
            name: Some(name("web")),
            ..Wanted::default()
        };
        let tagged = Wanted {
            tags: vec![name("tamanu"), name("abc")],
            ..Wanted::default()
        };
        let over_udp = Wanted {
            protocol: Some(Protocol::Udp),
            ..Wanted::default()
        };
        let all = Wanted {
            name: named.name.clone(),
            tags: vec![name("abc")],
            protocol: Some(Protocol::Tcp),
        };
        for (wanted, written) in [
            (Wanted::default(), "a0"),
            (named, "a10163776562"),
            (tagged, "a10282636162636674616d616e75"),
            (over_udp, "a10311"),
            (all, "a301637765620281636162630306"),
        ] {
            assert_eq!(hex::encode(wanted.query().encode()), written);
            assert_eq!(Query::decode(&hex(written)), Some(wanted.query()));
        }
        let repeated = Wanted {
            tags: vec![name("abc"), name("abc")],
            ..Wanted::default()
        };
        assert_eq!(hex::encode(repeated.query().encode()), "a1028163616263");
        assert_eq!(
            Query::decode(&hex("a102826361626363616263")),
            Query::decode(&hex("a1028163616263")),
        );
        for (ignored, why) in [
            ("a10063616263", "a key that isn't known"),
            ("a10280", "no tags"),
            ("a1028101", "a tag that isn't text"),
        ] {
            assert_eq!(
                Query::decode(&hex(ignored)),
                Some(Query::default()),
                "{why}"
            );
        }
        for (refused, why) in [
            ("80", "no map"),
            ("a100", "cut short"),
            ("", "nothing"),
            ("a203060163616263", "keys out of order"),
            ("a10143616263", "a name that isn't text"),
            ("a10263616263", "tags that are no array"),
            ("a1636162630a", "a key that isn't a number"),
            ("a12000", "a limit that isn't known"),
            ("a10363746370", "a protocol that isn't a number"),
            ("a10320", "a protocol below nothing"),
        ] {
            assert_eq!(Query::decode(&hex(refused)), None, "{why}");
        }
    }

    // spec: MSVC#searches
    // spec: MWIR#service-queries
    #[test]
    fn a_query_finds_what_has_all_that_it_asks_for() {
        let finds = |written: &str| {
            let query = hex(written);
            let query = Query::decode(&query).unwrap();
            query.finds(
                &name("web"),
                Protocol::Tcp,
                &[name("tamanu"), name("central")],
            )
        };
        for (written, found, why) in [
            ("a0", true, "anything"),
            ("a10163776562", true, "its name"),
            ("a10163576562", false, "its name in another case"),
            ("a101627765", false, "the start of its name"),
            ("a102816674616d616e75", true, "one of its tags"),
            ("a102826763656e7472616c6674616d616e75", true, "both"),
            ("a102826674616d616e7563616263", false, "a tag it lacks"),
            ("a10306", true, "its protocol"),
            ("a10311", false, "another protocol"),
            ("a103190106", false, "a protocol nobody knows"),
            ("a201637765620311", false, "its name and another protocol"),
        ] {
            assert_eq!(finds(written), found, "{why}");
        }
    }

    // spec: MWIR#service-queries
    #[test]
    fn what_is_offered_is_written_and_read() {
        let exposed = Exposed {
            name: name("central"),
            port: 443,
            protocol: Protocol::Udp,
            tags: vec![name("tamanu"), name("sync")],
            access: Access::Hosts,
            compression: false,
        };
        let written = encode_offered([&exposed].into_iter());
        assert_eq!(
            hex::encode(&written),
            "81a4016763656e7472616c021901bb031104826674616d616e756473796e63"
        );
        let Exposed {
            name: called,
            port,
            protocol,
            tags,
            ..
        } = exposed;
        let offered = Offered {
            name: called,
            port,
            protocol,
            tags,
        };
        assert_eq!(decode_offered(&written), Some(vec![offered]));
    }

    // spec: MWIR#service-queries
    #[test]
    fn what_no_node_could_expose_is_left_out_by_itself() {
        let offered = |services: &[&str]| {
            let text = format!("{:02x}{}", 0x80 + services.len(), services.concat());
            decode_offered(&hex(&text)).map(|offered| offered.len())
        };
        let good = "a301636162630218350306";
        for (bad, why) in [
            ("a3016261620218350306", "its name"),
            ("a30163616263021a000100000306", "a port that no app has"),
            ("a301636162630218350301", "its protocol"),
            ("a20163616263021835", "no protocol"),
            ("a4016361626302183503062000", "a limit that isn't known"),
            ("01", "no map"),
        ] {
            assert_eq!(offered(&[good, bad]), Some(1), "{why}");
        }
        for (kept, why) in [
            ("a4016361626302183503060480", "no tags"),
            ("a401636162630218350306048201f6", "tags that aren't text"),
            ("a4016361626302183503061863f5", "a field that isn't known"),
        ] {
            assert_eq!(offered(&[good, kept]), Some(2), "{why}");
        }
        assert_eq!(decode_offered(&hex("a0")), None);
    }

    // spec: MWIR#service-queries
    #[test]
    fn a_service_keeps_the_first_tags_that_are_in_the_form_of_one() {
        let tags = |count: usize| {
            let tags: String = (0..count)
                .map(|n| format!("637461{:02x}", 0x61 + n))
                .collect();
            format!("81a401636162630218350306049{}6161{tags}", (count + 1) - 16)
        };
        let read = decode_offered(&hex(&tags(20))).unwrap();
        assert_eq!(read[0].tags.len(), 16);
        assert_eq!(read[0].tags[0].as_str(), "taa");
    }

    // spec: MWIR#service-datagrams
    #[test]
    fn a_datagram_is_written_and_read() {
        for (datagram, written) in [
            (Datagram::Packet(4, b"hi"), "01046869"),
            (Datagram::Packet(1000, b""), "011903e8"),
            (Datagram::Icmp(&[128, 0]), "028000"),
            (Datagram::Relayed(300, &[64, 1]), "0319012c4001"),
        ] {
            assert_eq!(hex::encode(datagram.encode()), written);
            assert_eq!(Datagram::decode(&hex(written)), Some(datagram));
        }
        for text in ["", "01", "03", "0400", "18010400", "011804", "191900"] {
            assert_eq!(Datagram::decode(&hex(text)), None, "{text}");
        }
    }

    // spec: MSVC#access
    #[test]
    fn a_service_is_for_those_its_access_names() {
        let node = |seed| NodeId::from_bytes([seed; 32]);
        let service = |access| Exposed {
            name: name("abc"),
            port: 1,
            protocol: Protocol::Tcp,
            tags: vec![],
            access,
            compression: true,
        };
        let (host, device) = (NodeType::HOST_MEMBER, NodeType::DEVICE_SIGNER);
        let everyone = service(Access::Everyone);
        assert!(everyone.allows(host, node(1), device));
        assert!(everyone.allows(device, node(1), host));
        // spec: MESH#node-types
        assert!(!everyone.allows(device, node(1), device));
        assert!(!service(Access::Hosts).allows(host, node(1), device));
        assert!(service(Access::Hosts).allows(host, node(1), host));
        let listed = service(Access::Nodes([node(1)].into()));
        assert!(listed.allows(host, node(1), device));
        assert!(!listed.allows(host, node(2), host));
    }
}
