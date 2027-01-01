//! What nodes say to each other of routes and of paths.

use super::{Cost, PathUse};
use crate::{
    cbor::{self, Encoding, Writer},
    fields::{Fields, Unread},
    id::NodeId,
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

mod route {
    pub(super) const NODE: i64 = 1;
    pub(super) const RELAYS: i64 = 2;
    pub(super) const COST: i64 = 3;
}

impl Route {
    fn encode(&self) -> Vec<u8> {
        let Self { node, relays, cost } = self;
        cbor::encode(|out| {
            out.map(2 + u64::from(!relays.is_empty()))?;
            out.i64(route::NODE)?.bytes(node.as_bytes())?;
            if !relays.is_empty() {
                out.i64(route::RELAYS)?;
                encode_nodes(out, relays)?;
            }
            out.i64(route::COST)?.u64(*cost)?;
            Ok(())
        })
    }

    pub(crate) fn encoded_len(&self) -> usize {
        self.encode().len()
    }

    fn decode(encoded: &[u8]) -> Heard {
        let Ok(fields) = Fields::decode_even_limited(encoded) else {
            return Heard::Nothing;
        };
        let Ok(node) = fields.node(route::NODE) else {
            return Heard::Nothing;
        };
        let relays = fields.if_given(route::RELAYS, Fields::nodes);
        match (relays, fields.unsigned(route::COST)) {
            (Ok(relays), Ok(cost)) if !fields.is_limited() => Heard::Route(Self {
                node,
                relays: relays.unwrap_or_default(),
                cost,
            }),
            _ => Heard::NoRoute(node),
        }
    }
}

/// What one route of a change comes to.
enum Heard {
    Route(Route),
    /// It can't be gone by, and neither can whatever was said before of the way
    /// to this node.
    // spec: MWIR#unknown-fields
    // spec: MWIR#unknown-items
    NoRoute(NodeId),
    Nothing,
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

    pub(crate) fn decode(encoded: &[u8]) -> Result<Self, Unread> {
        let fields = Fields::decode(encoded)?;
        let heard = fields.if_given(change::ROUTES, Fields::items)?;
        // spec: MWIR#unknown-items
        let gone = fields.if_given(change::GONE, Fields::nodes)?;
        let mut read = Self {
            relay_cost: fields.if_given(change::RELAY_COST, Fields::unsigned)?,
            routes: Vec::new(),
            gone: gone.unwrap_or_default(),
        };
        for route in heard.unwrap_or_default() {
            match Route::decode(route) {
                Heard::Route(route) => read.routes.push(route),
                Heard::NoRoute(node) => read.gone.push(node),
                Heard::Nothing => {}
            }
        }
        Ok(read)
    }
}

mod change {
    pub(super) const RELAY_COST: i64 = 1;
    pub(super) const ROUTES: i64 = 2;
    pub(super) const GONE: i64 = 3;
}

fn encode_nodes(out: &mut Writer<'_>, nodes: &[NodeId]) -> Encoding {
    out.array(nodes.len() as u64)?;
    for node in nodes {
        out.bytes(node.as_bytes())?;
    }
    Ok(())
}

fn encode_change(cost: Option<Cost>, routes: &[Vec<u8>], gone: &[NodeId]) -> Vec<u8> {
    let fields = [cost.is_some(), !routes.is_empty(), !gone.is_empty()];
    cbor::encode(|out| {
        out.map(fields.into_iter().filter(|field| *field).count() as u64)?;
        if let Some(cost) = cost {
            out.i64(change::RELAY_COST)?.u64(cost)?;
        }
        if !routes.is_empty() {
            out.i64(change::ROUTES)?.array(routes.len() as u64)?;
            for route in routes {
                out.writer_mut().extend_from_slice(route);
            }
        }
        if !gone.is_empty() {
            out.i64(change::GONE)?;
            encode_nodes(out, gone)?;
        }
        Ok(())
    })
}

impl PathUse {
    fn number(self) -> u8 {
        match self {
            Self::InUse => 1,
            Self::Backup => 2,
        }
    }

    /// One that isn't known here counts as in use.
    // spec: MWIR#paths-through-relays
    fn from_number(number: u64) -> Self {
        match number {
            2 => Self::Backup,
            _ => Self::InUse,
        }
    }
}

mod path {
    pub(super) const NODES: i64 = 1;
    pub(super) const USE: i64 = 2;
}

/// What is sent of an open path when its use changes, which no node of this
/// version has a reason to send. Nothing where it is to be left as it was.
// spec: MWIR#paths-through-relays
pub(crate) fn decode_use(encoded: &[u8]) -> Option<PathUse> {
    let fields = Fields::decode(encoded).ok()?;
    fields.unsigned(path::USE).ok().map(PathUse::from_number)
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
            out.map(2)?.i64(path::NODES)?;
            encode_nodes(out, &self.nodes)?;
            out.i64(path::USE)?.u8(self.usage.number())?;
            Ok(())
        })
    }

    pub(crate) fn decode(encoded: &[u8]) -> Result<Self, Unread> {
        let fields = Fields::decode(encoded)?;
        Ok(Self {
            // spec: MWIR#unknown-items
            nodes: fields.nodes(path::NODES)?,
            usage: PathUse::from_number(fields.unsigned(path::USE)?),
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
    // spec: MWIR#unknown-fields
    NotUnderstood,
}

impl Refusal {
    const NUMBERED: [(u64, Self); 6] = [
        (1, Self::DoesNotRelay),
        (2, Self::NextUnreachable),
        (3, Self::NotTrusted),
        (4, Self::HopTooSmall),
        (5, Self::TooManyPaths),
        (6, Self::NotUnderstood),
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
            out.map(2)?.i64(answer::RESULT)?.u64(result)?;
            out.i64(answer::FROM)?.bytes(self.from.as_bytes()).map(drop)
        })
    }

    pub(crate) fn decode(encoded: &[u8]) -> Option<Self> {
        let fields = Fields::decode(encoded).ok()?;
        let outcome = match fields.unsigned(answer::RESULT).ok()? {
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
            from: fields.node(answer::FROM).ok()?,
        })
    }
}

mod answer {
    pub(super) const RESULT: i64 = 1;
    pub(super) const FROM: i64 = 2;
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
                format!("a3011927100282a201{a}031819a301{b}0282{a}{c}031908340381{c}"),
            ),
        ] {
            assert_eq!(change.encode(), [hex(&written)]);
            assert_eq!(Change::decode(&hex(&written)), Ok(change));
        }
        // Items and fields yet to be thought of.
        let read = Change::decode(&hex(&format!("a20281a401{a}028003001863f61863f6"))).unwrap();
        assert_eq!(read.routes.len(), 1);
        for (written, why) in [
            ("80".to_owned(), "not a map"),
            ("a10120".to_owned(), "a cost that is negative"),
            ("a103814101".to_owned(), "an ID too short"),
            ("a12000".to_owned(), "a limit that isn't known"),
            ("a1011800".to_owned(), "a longer number than needed"),
        ] {
            assert!(Change::decode(&hex(&written)).is_err(), "{why}");
        }
    }

    // spec: MWIR#unknown-fields
    // spec: MWIR#unknown-items
    #[test]
    fn a_route_that_cannot_be_gone_by_ends_what_was_said_of_its_node() {
        let (a, b) = (text(0xaa), text(0xbb));
        let good = format!("a201{b}0300");
        for (route, gone, why) in [
            (format!("a101{a}"), vec![node(0xaa)], "no cost"),
            (format!("a301{a}03002000"), vec![node(0xaa)], "a limit"),
            (format!("a301{a}028141010300"), vec![node(0xaa)], "a relay"),
            (
                format!("a301{a}02000300"),
                vec![node(0xaa)],
                "no array of relays",
            ),
            ("a20141010300".to_owned(), vec![], "whose it is"),
            ("05".to_owned(), vec![], "no map"),
        ] {
            let read = Change::decode(&hex(&format!("a10282{route}{good}"))).unwrap();
            assert_eq!(read.gone, gone, "{why}");
            assert_eq!(read.routes.len(), 1, "{why}");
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
            let written = hex(&format!("a20183{a}{b}{c}02{number}"));
            assert_eq!(request.encode(), written);
            assert_eq!(PathRequest::decode(&written), Ok(request));
            assert_eq!(decode_use(&hex(&format!("a102{number}"))), Some(usage));
        }
        for (written, why) in [
            (
                format!("a30182{a}{b}02011863f6"),
                "a field that isn't known",
            ),
            (format!("a20182{a}{b}021863"), "a use that isn't known"),
        ] {
            let read = PathRequest::decode(&hex(&written)).unwrap();
            assert_eq!(read.usage, PathUse::InUse, "{why}");
        }
        for (written, why) in [
            (format!("a10182{a}{b}"), "no use"),
            ("a2018141010201".to_owned(), "an ID too short"),
            ("a10201".to_owned(), "no nodes"),
            ("f6".to_owned(), "not a map"),
        ] {
            let read = PathRequest::decode(&hex(&written));
            assert_eq!(read, Err(Unread::Undecodable), "{why}");
        }
        for written in [format!("a30182{a}{b}02012000"), "a12000".to_owned()] {
            let read = PathRequest::decode(&hex(&written));
            assert_eq!(read, Err(Unread::Limited), "{written}");
        }
        for (written, expected) in [
            ("a1021863", Some(PathUse::InUse)),
            ("a202021863f5", Some(PathUse::Backup)),
            ("a202022000", None),
            ("a0", None),
            ("02", None),
        ] {
            assert_eq!(decode_use(&hex(written)), expected, "{written}");
        }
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
            (Outcome::Refused(Refusal::NotUnderstood), "06"),
        ] {
            let written = hex(&format!("a201{number}02{a}"));
            assert_eq!(answer(outcome).encode(), written);
            assert_eq!(PathAnswer::decode(&written), Some(answer(outcome)));
        }
        assert_eq!(
            PathAnswer::decode(&hex(&format!("a301186302{a}1863f6"))),
            Some(answer(Outcome::Refused(Refusal::NextUnreachable))),
            "a result that isn't known"
        );
        for undecodable in [
            "a10100".to_owned(),
            "a20100024101".to_owned(),
            format!("a3010002{a}2000"),
        ] {
            assert_eq!(PathAnswer::decode(&hex(&undecodable)), None);
        }
    }
}
