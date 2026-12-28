//! What nodes say to each other of routes and of paths.

use minicbor::Decoder;

use super::{Cost, PathUse};
use crate::{
    cbor,
    fields::{Fields, decode_array},
    id::NodeId,
    statement::Invalid,
};

/// The longest a change to the routes of a node can be, and all of its routes.
// spec: MWIR#routes
pub(crate) const MAX_CHANGE: usize = 1_048_576;
pub(crate) const MAX_ROUTES: usize = 16_777_216;

/// The longest a request for a path, or an answer to one, can be.
// spec: MWIR#paths-through-relays
pub(crate) const MAX_REQUEST: usize = 65_536;

/// How much to send in one change, short of the limit.
const CHANGE_SIZE: usize = MAX_CHANGE / 2;

/// One node's word that it has a path to another.
// spec: MWIR#routes
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Route {
    pub(crate) node: NodeId,
    /// In order from the node that gives its word.
    pub(crate) relays: Vec<NodeId>,
    pub(crate) cost: Cost,
}

impl Route {
    fn encode(&self) -> Vec<u8> {
        cbor::encode(|out| {
            out.array(3)?.bytes(self.node.as_bytes())?;
            out.array(self.relays.len() as u64)?;
            for relay in &self.relays {
                out.bytes(relay.as_bytes())?;
            }
            out.u64(self.cost)?;
            Ok(())
        })
    }

    pub(crate) fn encoded_len(&self) -> usize {
        self.encode().len()
    }

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, Invalid> {
        let len = begin_array(decoder, 3)?;
        let route = Self {
            node: NodeId::from_bytes(decode_array(decoder)?),
            relays: decode_nodes(decoder)?,
            cost: decoder.u64().map_err(|_| Invalid::Field)?,
        };
        skip(decoder, len - 3)?;
        Ok(route)
    }
}

/// A change to what a node has said of its routes.
// spec: MWIR#routes
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Change {
    pub(crate) relay_cost: Option<Cost>,
    pub(crate) routes: Vec<Route>,
    pub(crate) gone: Vec<NodeId>,
}

impl Change {
    pub(crate) fn is_empty(&self) -> bool {
        self.relay_cost.is_none() && self.routes.is_empty() && self.gone.is_empty()
    }

    /// The maps to send for it, which is one unless there is a great deal.
    pub(crate) fn encode(&self) -> Vec<Vec<u8>> {
        let mut maps = Vec::new();
        let mut cost = self.relay_cost;
        let mut routes = self.routes.iter().map(Route::encode).peekable();
        let mut gone = self.gone.as_slice();
        loop {
            let mut size = 0;
            let mut sent = Vec::new();
            while let Some(route) =
                routes.next_if(|route| size == 0 || size + route.len() <= CHANGE_SIZE)
            {
                size += route.len();
                sent.push(route);
            }
            let room = CHANGE_SIZE.saturating_sub(size) / (NodeId::LEN + 2);
            let (now, later) = gone.split_at(room.min(gone.len()));
            gone = later;
            maps.push(encode_change(cost.take(), &sent, now));
            if routes.peek().is_none() && gone.is_empty() {
                return maps;
            }
        }
    }

    pub(crate) fn decode(encoded: &[u8]) -> Result<Self, Invalid> {
        let fields = Fields::decode(encoded)?;
        Ok(Self {
            relay_cost: fields.has(1).then(|| fields.unsigned(1)).transpose()?,
            routes: match fields.has(2) {
                true => fields.list(2, Route::decode)?,
                false => Vec::new(),
            },
            gone: match fields.has(3) {
                true => fields.list(3, |item| decode_array(item).map(NodeId::from_bytes))?,
                false => Vec::new(),
            },
        })
    }
}

fn encode_change(cost: Option<Cost>, routes: &[Vec<u8>], gone: &[NodeId]) -> Vec<u8> {
    let fields = [cost.is_some(), !routes.is_empty(), !gone.is_empty()];
    cbor::encode(|out| {
        out.map(fields.into_iter().filter(|field| *field).count() as u64)?;
        if let Some(cost) = cost {
            out.u8(1)?.u64(cost)?;
        }
        if !routes.is_empty() {
            out.u8(2)?.array(routes.len() as u64)?;
            for route in routes {
                out.writer_mut().extend_from_slice(route);
            }
        }
        if !gone.is_empty() {
            out.u8(3)?.array(gone.len() as u64)?;
            for node in gone {
                out.bytes(node.as_bytes())?;
            }
        }
        Ok(())
    })
}

fn begin_array(decoder: &mut Decoder<'_>, least: u64) -> Result<u64, Invalid> {
    match decoder.array() {
        Ok(Some(len)) if len >= least => Ok(len),
        _ => Err(Invalid::Field),
    }
}

// spec: MWIR#relaying
fn skip(decoder: &mut Decoder<'_>, items: u64) -> Result<(), Invalid> {
    (0..items).try_for_each(|_| decoder.skip().map_err(|_| Invalid::Field))
}

fn decode_nodes(decoder: &mut Decoder<'_>) -> Result<Vec<NodeId>, Invalid> {
    let len = begin_array(decoder, 0)?;
    (0..len)
        .map(|_| decode_array(decoder).map(NodeId::from_bytes))
        .collect()
}

impl PathUse {
    fn number(self) -> u8 {
        match self {
            Self::InUse => 1,
            Self::Backup => 2,
        }
    }

    fn from_number(number: u64) -> Option<Self> {
        [Self::InUse, Self::Backup]
            .into_iter()
            .find(|usage| u64::from(usage.number()) == number)
    }

    /// What is sent of an open path when its use changes.
    // spec: MWIR#paths-through-relays
    pub(crate) fn encode(self) -> Vec<u8> {
        cbor::encode(|out| out.u8(self.number()).map(drop))
    }

    pub(crate) fn decode(encoded: &[u8]) -> Option<Self> {
        if !cbor::is_deterministic(encoded) {
            return None;
        }
        Self::from_number(Decoder::new(encoded).u64().ok()?)
    }
}

/// A request to open a path, which each node on it passes to the next.
// spec: MWIR#paths-through-relays
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PathRequest {
    /// Every node on the path, in order from the one it starts at.
    pub(crate) nodes: Vec<NodeId>,
    pub(crate) usage: PathUse,
}

impl PathRequest {
    pub(crate) fn encode(&self) -> Vec<u8> {
        cbor::encode(|out| {
            out.array(2)?.array(self.nodes.len() as u64)?;
            for node in &self.nodes {
                out.bytes(node.as_bytes())?;
            }
            out.u8(self.usage.number())?;
            Ok(())
        })
    }

    pub(crate) fn decode(encoded: &[u8]) -> Option<Self> {
        let (mut decoder, len) = cbor::array(encoded)?;
        if len < 2 {
            return None;
        }
        Some(Self {
            nodes: decode_nodes(&mut decoder).ok()?,
            usage: PathUse::from_number(decoder.u64().ok()?)?,
        })
    }
}

/// What came of a request for a path.
// spec: MWIR#paths-through-relays
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Open,
    Refused(Refusal),
}

/// Why a node on a path did not open it.
// spec: MWIR#paths-through-relays
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    DoesNotRelay,
    NextUnreachable,
    NotTrusted,
    HopTooSmall,
    TooManyPaths,
}

impl Refusal {
    const NUMBERED: [(u64, Self); 5] = [
        (1, Self::DoesNotRelay),
        (2, Self::NextUnreachable),
        (3, Self::NotTrusted),
        (4, Self::HopTooSmall),
        (5, Self::TooManyPaths),
    ];
}

/// The answer to a request for a path, and the node it comes from.
// spec: MWIR#paths-through-relays
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PathAnswer {
    pub(crate) outcome: Outcome,
    pub(crate) from: NodeId,
}

impl PathAnswer {
    pub(crate) fn encode(&self) -> Vec<u8> {
        let result = match self.outcome {
            Outcome::Open => 0,
            Outcome::Refused(why) => {
                let mut numbered = Refusal::NUMBERED.into_iter();
                let found = numbered.find(|(_, refusal)| *refusal == why);
                found.expect("every refusal has a number").0
            }
        };
        cbor::encode(|out| {
            out.array(2)?
                .u64(result)?
                .bytes(self.from.as_bytes())
                .map(drop)
        })
    }

    pub(crate) fn decode(encoded: &[u8]) -> Option<Self> {
        let (mut decoder, len) = cbor::array(encoded)?;
        if len < 2 {
            return None;
        }
        let outcome = match decoder.u64().ok()? {
            0 => Outcome::Open,
            result => {
                let mut numbered = Refusal::NUMBERED.into_iter();
                let found = numbered.find(|(number, _)| *number == result);
                // One that isn't known counts as the next node being out of reach.
                Outcome::Refused(found.map_or(Refusal::NextUnreachable, |(_, why)| why))
            }
        };
        Some(Self {
            outcome,
            from: NodeId::from_bytes(decode_array(&mut decoder).ok()?),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(byte: u8) -> NodeId {
        NodeId::from_bytes([byte; 32])
    }

    fn text(byte: u8) -> String {
        format!("5820{}", format!("{byte:02x}").repeat(32))
    }

    fn hex(text: &str) -> Vec<u8> {
        hex::decode(text).unwrap()
    }

    // spec: MWIR#routes
    #[test]
    fn a_change_is_written_and_read() {
        let (a, b, c) = (text(0xaa), text(0xbb), text(0xcc));
        for (change, written) in [
            (
                Change {
                    relay_cost: Some(1_000),
                    ..Change::default()
                },
                "a1011903e8".to_owned(),
            ),
            (
                Change {
                    relay_cost: Some(10_000),
                    routes: vec![
                        Route {
                            node: node(0xaa),
                            relays: vec![],
                            cost: 25,
                        },
                        Route {
                            node: node(0xbb),
                            relays: vec![node(0xaa), node(0xcc)],
                            cost: 2_100,
                        },
                    ],
                    gone: vec![node(0xcc)],
                },
                format!("a301192710028283{a}80181983{b}82{a}{c}1908340381{c}"),
            ),
        ] {
            assert_eq!(change.encode(), [hex(&written)]);
            assert_eq!(Change::decode(&hex(&written)), Ok(change));
        }
        // Items and fields yet to be thought of.
        let read = Change::decode(&hex(&format!("a2028184{a}8000f61863f6"))).unwrap();
        assert_eq!(read.routes.len(), 1);
        for (written, why) in [
            ("80".to_owned(), "not a map"),
            ("a10120".to_owned(), "a cost that is negative"),
            (format!("a1028182{a}80"), "a route with no cost"),
            ("a102818341018000".to_owned(), "an ID too short"),
            ("a103814101".to_owned(), "another ID too short"),
            ("a1011800".to_owned(), "a longer number than needed"),
        ] {
            assert!(Change::decode(&hex(&written)).is_err(), "{why}");
        }
    }

    // spec: MWIR#routes
    #[test]
    fn a_great_many_changes_go_in_several_maps_within_the_limit() {
        let many = |tag: u8| {
            (0..20_000u32).map(move |n| {
                let mut bytes = [tag; 32];
                bytes[..4].copy_from_slice(&n.to_be_bytes());
                NodeId::from_bytes(bytes)
            })
        };
        let change = Change {
            relay_cost: Some(1_000),
            routes: many(1)
                .map(|node| Route {
                    node,
                    relays: vec![node; 3],
                    cost: 5,
                })
                .collect(),
            gone: many(2).collect(),
        };
        let maps = change.encode();
        assert!(maps.len() > 1);
        assert!(maps.iter().all(|map| map.len() <= MAX_CHANGE));
        let mut read = Change::default();
        for map in &maps {
            let map = Change::decode(map).unwrap();
            read.relay_cost = read.relay_cost.or(map.relay_cost);
            read.routes.extend(map.routes);
            read.gone.extend(map.gone);
        }
        assert_eq!(read, change);
    }

    // spec: MWIR#paths-through-relays
    #[test]
    fn a_request_for_a_path_is_written_and_read() {
        let (a, b, c) = (text(0xaa), text(0xbb), text(0xcc));
        for (usage, number) in [(PathUse::InUse, "01"), (PathUse::Backup, "02")] {
            let request = PathRequest {
                nodes: vec![node(0xaa), node(0xbb), node(0xcc)],
                usage,
            };
            let written = hex(&format!("8283{a}{b}{c}{number}"));
            assert_eq!(request.encode(), written);
            assert_eq!(PathRequest::decode(&written), Some(request));
            assert_eq!(PathUse::decode(&hex(number)), Some(usage));
            assert_eq!(usage.encode(), hex(number));
        }
        assert!(PathRequest::decode(&hex(&format!("8382{a}{b}01f6"))).is_some());
        for (written, why) in [
            (format!("8182{a}{b}"), "no use"),
            (format!("8282{a}{b}03"), "a use that isn't known"),
            ("8281410101".to_owned(), "an ID too short"),
            ("f6".to_owned(), "not an array"),
        ] {
            assert_eq!(PathRequest::decode(&hex(&written)), None, "{why}");
        }
        assert_eq!(PathUse::decode(&hex("1801")), None);
        assert_eq!(PathUse::decode(&hex("0101")), None);
    }

    // spec: MWIR#paths-through-relays
    #[test]
    fn an_answer_about_a_path_is_written_and_read() {
        let a = text(0xaa);
        let answer = |outcome| PathAnswer {
            outcome,
            from: node(0xaa),
        };
        for (outcome, number) in [
            (Outcome::Open, "00"),
            (Outcome::Refused(Refusal::DoesNotRelay), "01"),
            (Outcome::Refused(Refusal::NextUnreachable), "02"),
            (Outcome::Refused(Refusal::NotTrusted), "03"),
            (Outcome::Refused(Refusal::HopTooSmall), "04"),
            (Outcome::Refused(Refusal::TooManyPaths), "05"),
        ] {
            let written = hex(&format!("82{number}{a}"));
            assert_eq!(answer(outcome).encode(), written);
            assert_eq!(PathAnswer::decode(&written), Some(answer(outcome)));
        }
        assert_eq!(
            PathAnswer::decode(&hex(&format!("831863{a}f6"))),
            Some(answer(Outcome::Refused(Refusal::NextUnreachable))),
            "a result that isn't known"
        );
        assert_eq!(PathAnswer::decode(&hex("8100")), None);
        assert_eq!(PathAnswer::decode(&hex("82004101")), None);
    }
}
