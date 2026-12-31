use noq::VarInt;
use snafu::Snafu;

/// How much a node lets its peers have it hold, all of which is for one node
/// and not for every node of a program together.
///
/// The defaults suit a host with the peers of one mesh. A program with many
/// nodes, or with one that has thousands of peers, does better to give lower
/// ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// How many streams a peer may have open at once on a connection, in each
    /// direction. Each connection to a service takes one, and a DNS query is a
    /// connection for two minutes. So does each path through this node.
    pub streams: u32,
    /// How many bytes may wait to be read on one stream.
    pub stream_waiting: u32,
    /// How many bytes may wait to be read on all of a connection's streams
    /// together. It is what a peer can have a node hold for targets that have
    /// stalled, and has to leave room for the connection's other streams to go
    /// on.
    pub waiting: u32,
    /// How many connections to have open. Past it the node answers nobody who
    /// opens another, and still opens those it wants itself.
    pub connections: usize,
    /// How many of them may be with any one peer. Past it, the ones that are
    /// least wanted are closed.
    pub connections_each: usize,
    /// How many of them may be with nodes that aren't trusted, and are waited
    /// on to show admissions that would change that.
    // spec: MWIR#untrusted-nodes
    pub strangers: usize,
    /// How many handshakes to have under way with nodes that open a connection.
    /// Past it no other is answered, and whoever it is tries again.
    pub handshakes: usize,
    /// How many paths may go through this node for others.
    // spec: MWIR#paths-through-relays
    pub paths: usize,
    /// How many of them any one neighbour may ask for, which has to be fewer
    /// than its `streams`.
    pub paths_each: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            streams: 4096,
            stream_waiting: 1 << 20,
            waiting: 256 << 20,
            connections: usize::MAX,
            connections_each: 16,
            strangers: 64,
            handshakes: 1024,
            paths: 4096,
            paths_each: 512,
        }
    }
}

/// Limits that would keep a node from working.
#[derive(Clone, Debug, PartialEq, Eq, Snafu)]
pub enum LimitsError {
    #[snafu(display(
        "{streams} streams leave no room beside the {paths_each} paths that a peer may ask for"
    ))]
    TooFewStreams { streams: u32, paths_each: usize },
    #[snafu(display("a limit on {what} of {limit} is outside what a node can go by"))]
    OutOfRange { what: &'static str, limit: u64 },
}

/// What a peer may have waiting on a connection, and how many streams it may
/// have open there.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Allowance {
    pub(crate) streams: VarInt,
    pub(crate) stream_waiting: VarInt,
    pub(crate) waiting: VarInt,
}

/// What a peer may have until it is trusted, which is enough for it to show its
/// admissions, or to be admitted by ticket. Anyone may have this who holds a
/// stealth secret.
const STRANGER_STREAMS: u32 = 8;
const STRANGER_WAITING: u32 = 2 << 20;

/// Any less would have every transfer wait on its peer at each turn.
const LEAST_STREAM_WAITING: u32 = 1 << 16;

impl Limits {
    pub(super) fn check(&self) -> Result<(), LimitsError> {
        let least = [
            ("streams", self.streams.into(), STRANGER_STREAMS.into()),
            (
                "the bytes waiting on a stream",
                self.stream_waiting.into(),
                LEAST_STREAM_WAITING.into(),
            ),
            (
                "the bytes waiting on a connection",
                self.waiting.into(),
                self.stream_waiting.into(),
            ),
            ("connections", self.connections as u64, 1),
            ("connections with a peer", self.connections_each as u64, 2),
            ("handshakes", self.handshakes as u64, 1),
        ];
        for (what, limit, least) in least {
            if limit < least {
                return OutOfRangeSnafu { what, limit }.fail();
            }
        }
        if self.paths_each as u64 + u64::from(STRANGER_STREAMS) > self.streams.into() {
            return TooFewStreamsSnafu {
                streams: self.streams,
                paths_each: self.paths_each,
            }
            .fail();
        }
        Ok(())
    }

    /// What a peer may have once it is trusted.
    pub(super) fn for_peers(&self) -> Allowance {
        Allowance {
            streams: self.streams.into(),
            stream_waiting: self.stream_waiting.into(),
            waiting: self.waiting.into(),
        }
    }

    pub(super) fn for_strangers(&self) -> Allowance {
        Allowance {
            streams: self.streams.min(STRANGER_STREAMS).into(),
            stream_waiting: self.stream_waiting.into(),
            waiting: self.waiting.min(STRANGER_WAITING).into(),
        }
    }
}
