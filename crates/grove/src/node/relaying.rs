//! Paths through relays: opening one, answering at the end of one, and joining
//! two hops of one that is for others.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use bytes::Bytes;
use noq::{PathId, SendStream};
use tokio::{
    io::AsyncBufReadExt,
    sync::{oneshot, watch},
    time::{Instant, timeout},
};
use tracing::debug;

pub(crate) use self::queue::Backlog;
use self::queue::{Carrier, Pair};
use super::{
    Changing, Connection, Event, Inner, Node,
    refusing::Why,
    services::Carrying,
    streams::{Reader, TwoWay, finish, kind, next_item},
};
pub use crate::relaying::PathUse;
use crate::{
    book::ConnectionNumber,
    fields::Unread,
    id::NodeId,
    relaying::{
        Cost, default_cost, names_twice,
        quality::{Packets, Quality},
        routes::{Around, Path, Paths, Table},
        wire::{MAX_REQUEST, Outcome, PathAnswer, PathRequest, Refusal, decode_use},
    },
    transport::{HOP_ROOM, Hop},
};

mod queue;

/// How often to measure each hop.
const MEASURE_EVERY: Duration = Duration::from_secs(5);

/// How long the node a path starts at waits for an answer, and how long to try
/// to reach the first relay for.
// spec: MWIR#paths-through-relays
const ANSWER_LIMIT: Duration = Duration::from_secs(10);

/// How long a hop that has just opened has to find out how large a packet it
/// can carry, and how often to help that along.
const ROOM_LIMIT: Duration = Duration::from_secs(4);
const ROOM_CHECK: Duration = Duration::from_millis(20);

/// How long to leave a path that was refused, unless its route changes.
// spec: MWIR#paths-through-relays
const PASSED_OVER: Duration = Duration::from_secs(30);

/// How long the other end of a path has to hear that the connection over it has
/// closed, before the path does, and how long whatever was said last on a path
/// has to reach whoever it is for, once the path has closed.
const LINGER: Duration = Duration::from_secs(3);

/// How a node relays for others.
// spec: MRLY#relaying
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RelaySettings {
    pub enabled: bool,
    /// The most to relay, in bits per second.
    pub limit: Option<u64>,
    /// What the node gives itself as its relay cost, in thousandths, where that
    /// is above the default for its kind of node.
    // spec: MRLY#relay-cost
    pub cost: Option<u64>,
}

impl Default for RelaySettings {
    fn default() -> Self {
        Self {
            enabled: true,
            limit: None,
            cost: None,
        }
    }
}

/// Two nodes that this one relays for.
// spec: MRLY#relay-activity
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RelayedPair {
    pub nodes: [NodeId; 2],
    pub usage: PathUse,
    /// How fast it has relayed for them over the last 10 seconds, in bits per
    /// second.
    pub rate: u64,
}

/// What a node has worked out of the paths there are.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Known {
    pub(super) paths: Paths,
    /// What this node costs as a relay, where it is one.
    pub(super) own_cost: Option<Cost>,
}

#[derive(Default)]
struct State {
    table: Table,
    quality: HashMap<NodeId, Quality>,
    /// Until when to pass over a path to a node, unless it is told of again.
    passed_over: HashMap<(NodeId, Vec<NodeId>), (Instant, u64)>,
    /// The paths that end here, by the address `noq` has for each.
    ends: HashMap<SocketAddr, Arc<PathEnd>>,
    /// The try at a hop to each node that one is being opened to, which goes
    /// off once that try is over.
    hopping: HashMap<NodeId, watch::Receiver<bool>>,
    /// How many paths each neighbour has asked to go through here.
    through: HashMap<NodeId, usize>,
}

pub(super) struct Relaying {
    state: Mutex<State>,
    carrier: Carrier,
    /// How this node relays, which goes off when it changes.
    // spec: MRLY#relaying
    settings: watch::Sender<RelaySettings>,
    /// Goes off when a neighbour has told of its routes.
    pub(super) told: watch::Sender<()>,
    pub(super) known: watch::Sender<Arc<Known>>,
    /// What a relay under test does with each packet, in place of nothing.
    #[cfg(test)]
    pub(super) meddles: Mutex<Option<Meddling>>,
}

#[cfg(test)]
pub(super) type Meddling = Box<dyn FnMut(Bytes) -> Bytes + Send>;

impl Relaying {
    pub(super) fn new(settings: RelaySettings, backlog: Arc<Backlog>) -> Self {
        Self {
            carrier: Carrier::new(settings.limit, backlog),
            state: Mutex::default(),
            settings: watch::Sender::new(settings),
            told: watch::Sender::new(()),
            known: watch::Sender::default(),
            #[cfg(test)]
            meddles: Mutex::new(None),
        }
    }

    pub(super) fn is_enabled(&self) -> bool {
        self.settings.borrow().enabled
    }

    /// Change what is held of the routes that others have told of.
    pub(super) fn table<T>(&self, change: impl FnOnce(&mut Table) -> T) -> T {
        change(&mut self.state.lock().unwrap().table)
    }

    /// The path that ends here at an address of `noq`'s, while it's open.
    pub(super) fn end_at(&self, address: SocketAddr) -> Option<Arc<PathEnd>> {
        self.state.lock().unwrap().ends.get(&address).cloned()
    }

    /// Pass over a path until it's told of again, or for a while.
    // spec: MWIR#paths-through-relays
    fn pass_over(&self, node: NodeId, path: &Path) {
        let now = Instant::now();
        let passed_over = &mut self.state.lock().unwrap().passed_over;
        passed_over.retain(|_, (until, _)| *until > now);
        passed_over.insert(
            (node, path.relays.clone()),
            (now + PASSED_OVER, path.version),
        );
    }

    /// Every path through relays to a node that isn't being passed over, the
    /// best of them first, and when the next of those passed over could be
    /// tried.
    // spec: MWIR#paths-through-relays
    fn to_try(&self, node: NodeId) -> (Vec<Path>, Option<Instant>) {
        let known = self.known.borrow().clone();
        let now = Instant::now();
        let state = self.state.lock().unwrap();
        let (mut to_try, mut again) = (Vec::new(), None);
        for path in known.paths.to(node) {
            if path.relays.is_empty() {
                continue;
            }
            match state.passed_over.get(&(node, path.relays.clone())) {
                Some((until, version)) if *until > now && *version == path.version => {
                    again = Some(again.map_or(*until, |again: Instant| again.min(*until)));
                }
                _ => to_try.push(path.clone()),
            }
        }
        (to_try, again)
    }

    /// The best path through relays to a node that isn't being passed over, or
    /// when there next could be one.
    // spec: MWIR#paths-through-relays
    pub(super) fn next_path(&self, node: NodeId) -> Result<Path, Option<Instant>> {
        let (to_try, again) = self.to_try(node);
        to_try.into_iter().next().ok_or(again)
    }

    /// The paths through relays to a node to have a go at now, the best first.
    // spec: MWIR#paths-through-relays
    pub(super) fn paths_to_try(&self, node: NodeId) -> Vec<Path> {
        self.to_try(node).0
    }
}

/// One end of a path through relays.
pub(super) struct PathEnd {
    address: SocketAddr,
    /// In order from this node.
    relays: Vec<NodeId>,
    over: watch::Sender<bool>,
}

impl PathEnd {
    pub(super) fn relays(&self) -> &[NodeId] {
        &self.relays
    }

    /// Wait until the path has closed.
    pub(super) async fn over(&self) {
        let _ = self.over.subscribe().wait_for(|over| *over).await;
    }
}

/// A path that this node has opened, which closes when this is dropped.
pub(super) struct OpenPath {
    end: Arc<PathEnd>,
    _wanted: oneshot::Sender<()>,
}

impl OpenPath {
    pub(super) fn address(&self) -> SocketAddr {
        self.end.address
    }

    /// Hold the path open for as long as a connection over it lasts, and a
    /// little longer.
    pub(super) fn hold_for(self, connection: &Connection) {
        let connection = connection.clone();
        tokio::spawn(async move {
            connection.closed().await;
            drop(connection);
            tokio::time::sleep(LINGER).await;
            drop(self);
        });
    }
}

/// Where the packets of a path go that come over one of its hops.
#[derive(Clone)]
pub(super) enum Onward {
    /// The path ends here, at this address.
    Here(SocketAddr),
    /// To another node, for these two.
    To(Pair, Hop),
}

/// Where the packets of each path on a hop go, by its number there.
pub(super) type Onwards = Mutex<HashMap<u64, Onward>>;

/// Act on a packet of a path.
// spec: MWIR#relayed-packets
pub(super) fn pass_on(inner: &Inner, connection: &Connection, number: u64, packet: Bytes) {
    let onward = connection.onwards().lock().unwrap().get(&number).cloned();
    match onward {
        Some(Onward::Here(address)) => inner.transport.relayed().arrived(address, packet),
        Some(Onward::To(pair, hop)) => {
            #[cfg(test)]
            let packet = match inner.relaying.meddles.lock().unwrap().as_mut() {
                Some(meddles) => meddles(packet),
                None => packet,
            };
            inner.relaying.carrier.carry(pair, &hop, packet);
        }
        None => {}
    }
}

/// Has the packets of one path on one hop go where they are to, until dropped.
struct Joined {
    connection: Connection,
    number: u64,
}

impl Joined {
    fn new(connection: &Connection, number: u64, onward: Onward) -> Self {
        let mut onwards = connection.onwards().lock().unwrap();
        onwards.insert(number, onward);
        drop(onwards);
        Self {
            connection: connection.clone(),
            number,
        }
    }
}

impl Drop for Joined {
    fn drop(&mut self) {
        self.connection
            .onwards()
            .lock()
            .unwrap()
            .remove(&self.number);
    }
}

/// An end of a path that is known to `noq`, until dropped.
struct Ended {
    inner: Arc<Inner>,
    end: Arc<PathEnd>,
    _joined: Joined,
}

impl Ended {
    fn new(inner: &Arc<Inner>, connection: &Connection, number: u64, relays: Vec<NodeId>) -> Self {
        let address = inner.transport.relayed().open(Hop {
            quic: connection.quic().clone(),
            number,
        });
        let end = Arc::new(PathEnd {
            address,
            relays,
            over: watch::Sender::new(false),
        });
        let mut state = inner.relaying.state.lock().unwrap();
        state.ends.insert(address, end.clone());
        drop(state);
        Self {
            inner: inner.clone(),
            end,
            _joined: Joined::new(connection, number, Onward::Here(address)),
        }
    }
}

impl Drop for Ended {
    fn drop(&mut self) {
        let address = self.end.address;
        let mut state = self.inner.relaying.state.lock().unwrap();
        state.ends.remove(&address);
        drop(state);
        self.inner.transport.relayed().close(address);
        self.end.over.send_replace(true);
    }
}

/// The stream of a path on one hop, whose connection is in use for as long as
/// there is something left to say on it.
// spec: MWIR#paths-through-relays
struct PathStream {
    two_way: TwoWay,
    _carrying: Carrying,
}

impl PathStream {
    fn new(inner: &Arc<Inner>, connection: &Connection, two_way: TwoWay) -> Self {
        Self {
            two_way,
            _carrying: Carrying::on(inner, connection),
        }
    }

    /// Ask a hop for a path and wait for its answer, with no limit of its own
    /// on the wait. Nothing where there was none.
    // spec: MWIR#paths-through-relays
    async fn ask(
        inner: &Arc<Inner>,
        connection: &Connection,
        request: &[u8],
    ) -> Option<(Self, Vec<u8>)> {
        let stream = TwoWay::open(connection, kind::PATH).await.ok()?;
        let mut stream = Self::new(inner, connection, stream);
        stream.two_way.write(request).await.ok()?;
        let answer = stream.item().await.ok()??;
        Some((stream, answer))
    }

    /// The next item that comes, or nothing once the other end has finished the
    /// stream or wants no more of it. It is reset where the other end reset it
    /// or sent what no version would.
    async fn item(&mut self) -> io::Result<Option<Vec<u8>>> {
        let stopped = self.two_way.send.stopped();
        tokio::select! {
            // One that refuses stops the stream once its answer has arrived.
            biased;
            item = self.two_way.item(MAX_REQUEST) => item,
            _ = stopped => Ok(None),
        }
    }

    /// Wait for the other end to end an open path, and say whether it did so
    /// without resetting it. No version has anything to say here that this one
    /// acts on.
    async fn ended(&mut self) -> bool {
        loop {
            match self.item().await {
                Ok(Some(_)) => {}
                ended => return ended.is_ok(),
            }
        }
    }

    /// Wait for the other end to end it before it has been answered. Anything
    /// it sends meanwhile is left to be read.
    async fn withdrawn(&mut self) {
        let TwoWay { send, receive, .. } = &mut self.two_way;
        let ended = async {
            let waits = receive.fill_buf().await.is_ok_and(|read| !read.is_empty());
            if waits && matches!(receive.get_mut().received_reset().await, Ok(None)) {
                std::future::pending().await
            }
        };
        tokio::select! {
            () = ended => {}
            _ = send.stopped() => {}
        }
    }

    /// Give an answer that is the last thing to say.
    async fn refuse(mut self, answer: &[u8]) {
        if self.two_way.write(answer).await.is_ok() {
            let _ = self.two_way.finish().await;
        }
    }
}

/// Whether what is said on a path is still to be passed on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Passing {
    On,
    /// One side said all it had to, and then finished.
    Finished,
    /// One side was ended in any other way, with nothing finished before it.
    Cut,
}

/// Pass on everything said on one side of an open path to the other, each of the
/// maps once `carrier` has room for it, and read no more until then. `heard` is
/// shown each of them first. Where the side finished, this ends once the
/// other has all of it. Otherwise it says why to reset the side.
// spec: MWIR#paths-through-relays
async fn pass_on_said(
    from: &mut Reader,
    to: &mut SendStream,
    (carrier, pair): (&Carrier, Pair),
    mut heard: impl FnMut(&[u8]),
    passing: &watch::Sender<Passing>,
) -> Why {
    let why = loop {
        let next = async {
            let item = next_item(from, MAX_REQUEST).await?;
            if let Some(item) = &item {
                heard(item);
                carrier.say(pair, item.len()).await;
            }
            io::Result::Ok(item)
        };
        let item = tokio::select! {
            biased;
            item = next => item,
            _ = to.stopped() => break Why::Other,
        };
        match item {
            Ok(Some(item)) => {
                if to.write_all(&item).await.is_err() {
                    break Why::Other;
                }
            }
            Ok(None) => {
                passing.send_replace(Passing::Finished);
                let _ = finish(to).await;
                return Why::Other;
            }
            Err(error) => break Why::of(&error),
        }
    };
    passing.send_if_modified(|now| {
        let is_first = *now == Passing::On;
        if is_first {
            *now = Passing::Cut;
        }
        is_first
    });
    why
}

/// What a hop turned out to be able to do with the packets of a path.
// spec: MWIR#paths-through-relays
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Room {
    /// It can carry them.
    Enough,
    /// It settled on carrying less, or never settled at all.
    TooSmall,
    /// It closed before that could be found out, so nothing is known of it.
    Lost,
}

/// Wait for a hop to find out that it can carry the packets of a path, and say
/// what came of that.
// spec: MWIR#paths-through-relays
async fn has_room(connection: &Connection) -> Room {
    let quic = connection.quic();
    let found = async {
        while quic.max_datagram_size().is_none_or(|size| size < HOP_ROOM) {
            // It finds out from what comes back, so something has to be sent.
            if let Some(path) = quic.path(PathId::ZERO) {
                let _ = path.ping();
            }
            tokio::time::sleep(ROOM_CHECK).await;
        }
    };
    tokio::select! {
        found = timeout(ROOM_LIMIT, found) => match found {
            Ok(()) => Room::Enough,
            Err(_) => Room::TooSmall,
        },
        _ = connection.closed() => Room::Lost,
    }
}

/// Keeps count of a path that a neighbour has asked for.
struct Counted {
    inner: Arc<Inner>,
    by: NodeId,
}

impl Counted {
    fn new(inner: &Arc<Inner>, by: NodeId) -> Option<Self> {
        let through = &mut inner.relaying.state.lock().unwrap().through;
        if through.values().sum::<usize>() >= inner.limits.paths
            || through.get(&by).copied().unwrap_or(0) >= inner.limits.paths_each
        {
            return None;
        }
        *through.entry(by).or_default() += 1;
        Some(Self {
            inner: inner.clone(),
            by,
        })
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        let through = &mut self.inner.relaying.state.lock().unwrap().through;
        if let Some(count) = through.get_mut(&self.by) {
            *count -= 1;
            if *count == 0 {
                through.remove(&self.by);
            }
        }
    }
}

/// Counts a pair as being relayed for, until dropped.
struct Relayed<'a> {
    carrier: &'a Carrier,
    pair: Pair,
    usage: PathUse,
}

impl<'a> Relayed<'a> {
    fn new(carrier: &'a Carrier, pair: Pair, usage: PathUse) -> Self {
        carrier.open(pair, usage);
        Self {
            carrier,
            pair,
            usage,
        }
    }

    fn change(&mut self, usage: PathUse) {
        self.carrier.change(self.pair, self.usage, usage);
        self.usage = usage;
    }
}

impl Drop for Relayed<'_> {
    fn drop(&mut self) {
        self.carrier.close(self.pair, self.usage);
    }
}

/// Where a node is on a path that it is asked for.
enum Place {
    /// It is the far end, with these relays in order from it.
    End(Vec<NodeId>),
    Relay {
        next: NodeId,
    },
}

impl Node {
    /// Change how this node relays for others. Turning it off closes every path
    /// through it.
    // spec: MRLY#relaying
    pub fn set_relaying(&self, settings: RelaySettings) {
        let relaying = &self.inner.relaying;
        let mut before = settings;
        let changed = relaying.settings.send_if_modified(|held| {
            before = std::mem::replace(held, settings);
            before != settings
        });
        if before.limit != settings.limit {
            relaying.carrier.set_limit(settings.limit);
        }
        if changed {
            self.inner.stir();
        }
    }

    /// Every pair of nodes that this one has a path open for, the fastest now
    /// first.
    // spec: MRLY#relay-activity
    pub fn relayed(&self) -> Vec<RelayedPair> {
        let mut pairs: Vec<_> = self
            .inner
            .relaying
            .carrier
            .pairs()
            .into_iter()
            .map(|(nodes, usage, rate)| RelayedPair { nodes, usage, rate })
            .collect();
        pairs.sort_by_key(|pair| std::cmp::Reverse(pair.rate));
        pairs
    }

    /// How fast this node is relaying for everyone together, in bits per second.
    // spec: MRLY#relay-activity
    pub fn relaying_rate(&self) -> u64 {
        self.inner.relaying.carrier.rate()
    }

    /// How many bytes this node has relayed for each pair since this was last
    /// asked, for the program to keep.
    // spec: MRLY#relay-activity
    pub fn take_relayed(&self) -> BTreeMap<[NodeId; 2], u64> {
        self.inner.relaying.carrier.take()
    }
}

impl Changing {
    /// The connection that a hop to a node goes over, where there is one with a
    /// direct path in use.
    // spec: MWIR#relayed-packets
    pub(super) fn hop_with(&self, node: NodeId) -> Option<&Connection> {
        self.first_with(node, |connection| connection.is_direct())
    }

    /// What this node knows of its surroundings.
    fn around(&self, costs: &HashMap<NodeId, Quality>) -> Around {
        let trusted: BTreeMap<_, _> = self.book.others().collect();
        let direct = self.directly_connected();
        let connected = self.connected();
        // spec: MWIR#routes
        let within_reach = trusted.keys().copied().filter(|node| {
            direct.contains(node)
                || (!connected.contains(node)
                    && !self.reached_by_relays.contains(node)
                    && self.book.contact(*node).is_some_and(|last| last.idle))
        });
        let hops = within_reach
            .map(|node| (node, costs.get(&node).map_or(0, Quality::cost)))
            .collect();
        Around {
            own: self.book.identities().iter().copied().collect(),
            hops,
            trusted,
        }
    }
}

impl Inner {
    /// Pass on what waits for others.
    pub(super) async fn relay(self: Arc<Self>) {
        self.relaying.carrier.run().await;
    }

    /// Keep up with which paths there are.
    pub(super) async fn know_paths(self: Arc<Self>) {
        let mut stirred = self.stirred.subscribe();
        let mut told = self.relaying.told.subscribe();
        let mut measuring = tokio::time::interval(MEASURE_EVERY);
        measuring.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut all = true;
        loop {
            stirred.borrow_and_update();
            told.borrow_and_update();
            let measured = self.measure(all);
            let known = self.find_paths();
            self.relaying.known.send_if_modified(|now| {
                let changed = **now != known;
                if changed {
                    *now = Arc::new(known);
                }
                changed
            });
            all = tokio::select! {
                changed = stirred.changed() => match changed {
                    Ok(()) => false,
                    Err(_) => return,
                },
                changed = told.changed() => match changed {
                    Ok(()) => false,
                    Err(_) => return,
                },
                _ = measuring.tick(), if measured => true,
            };
        }
    }

    fn find_paths(&self) -> Known {
        let settings = *self.relaying.settings.borrow();
        let changing = self.changing.lock().unwrap();
        let state = self.relaying.state.lock().unwrap();
        let around = changing.around(&state.quality);
        let own_cost = changing.own_type().filter(|_| settings.enabled).map(|own| {
            let least = default_cost(own);
            settings.cost.map_or(least, |cost| cost.max(least))
        });
        Known {
            paths: state.table.paths(&around),
            own_cost,
        }
    }

    /// Measure every hop, or only those that never have been, and say whether
    /// there are any.
    // spec: MRLY#measured-quality
    fn measure(&self, all: bool) -> bool {
        let changing = self.changing.lock().unwrap();
        let mut state = self.relaying.state.lock().unwrap();
        let trusted: BTreeSet<_> = changing.book.others().map(|(node, _)| node).collect();
        state.quality.retain(|node, _| trusted.contains(node));
        let mut any = false;
        for node in changing.directly_connected() {
            any = true;
            if !all && state.quality.contains_key(&node) {
                continue;
            }
            let hop = changing.hop_with(node);
            let stats = hop.and_then(|hop| hop.quic().path_stats(PathId::ZERO));
            if let Some((hop, stats)) = hop.zip(stats) {
                let quality = state.quality.entry(node).or_default();
                quality.measure(hop.number(), stats.rtt, Packets::of(&stats));
            }
        }
        any
    }

    /// A connection to carry a path's packets to a node over, which is opened
    /// where there is none.
    ///
    /// The try at opening one runs to its own end, in a task of its own, so
    /// that a node that answers nothing is noted as out of reach even where
    /// everything that waits for the hop has given up first. One node is tried
    /// once at a time, and everything asking for a hop to it waits on that try.
    // spec: MRLY#relaying
    // spec: MWIR#paths-through-relays
    // spec: MWIR#routes
    async fn hop_to(self: &Arc<Self>, node: NodeId) -> Option<Connection> {
        let find = || self.changing.lock().unwrap().hop_with(node).cloned();
        if let Some(open) = find() {
            return Some(open);
        }
        let mut over = {
            let hopping = &mut self.relaying.state.lock().unwrap().hopping;
            match hopping.get(&node) {
                Some(going) => going.clone(),
                None => {
                    let (sender, receiver) = watch::channel(false);
                    hopping.insert(node, receiver.clone());
                    let inner = self.clone();
                    self.spawn(async move {
                        inner.open_hop_to(node).await;
                        let state = &mut inner.relaying.state.lock().unwrap();
                        state.hopping.remove(&node);
                        sender.send_replace(true);
                    });
                    receiver
                }
            }
        };
        let _ = over.wait_for(|over| *over).await;
        find()
    }

    /// Open a connection to carry a path's packets to a node over, and say
    /// whether the node turned out to be out of reach.
    // spec: MWIR#routes
    async fn open_hop_to(self: &Arc<Self>, node: NodeId) {
        let places = {
            let changing = self.changing.lock().unwrap();
            if changing.hop_with(node).is_some() || changing.book.standing(node).trusted().is_none()
            {
                return;
            }
            changing.places_of(node)
        };
        match self.connect(Some(node), &places).await {
            Ok(connection) => {
                self.tell(Event::Connected(connection)).await;
            }
            Err(error) => {
                debug!(%node, "could not connect for a path: {error}");
                self.note_unreached(node);
            }
        }
    }

    /// Open a path to a node through these relays.
    // spec: MWIR#paths-through-relays
    pub(super) async fn open_path(
        self: &Arc<Self>,
        node: NodeId,
        relays: &[NodeId],
    ) -> Result<OpenPath, PathAnswer> {
        let start = self.changing.lock().unwrap().primary().node_id();
        let refused = |why| PathAnswer {
            outcome: Outcome::Refused(why),
            from: start,
        };
        let unreachable = refused(Refusal::NextUnreachable);
        let first = relays.first().ok_or(unreachable)?;
        let connection = timeout(ANSWER_LIMIT, self.hop_to(*first)).await;
        let connection = connection.ok().flatten().ok_or(unreachable)?;
        match has_room(&connection).await {
            Room::Enough => {}
            Room::TooSmall => return Err(refused(Refusal::HopTooSmall)),
            // The first hop was lost before it could be told apart from one
            // that is too small.
            // spec: MWIR#paths-through-relays
            Room::Lost => return Err(unreachable),
        }
        let request = PathRequest {
            nodes: [&[start], relays, &[node]].concat(),
            usage: PathUse::InUse,
        };
        // Only the node a path starts at times the wait for an answer.
        // spec: MWIR#paths-through-relays
        let request = request.encode();
        let asked = PathStream::ask(self, &connection, &request);
        let asked = timeout(ANSWER_LIMIT, asked).await;
        let (mut stream, answer) = asked.ok().flatten().ok_or(unreachable)?;
        let Some(answer) = PathAnswer::decode(&answer) else {
            stream.two_way.cut_as(Why::Undecodable);
            return Err(unreachable);
        };
        if answer.outcome != Outcome::Open {
            return Err(answer);
        }

        let ended = Ended::new(self, &connection, stream.two_way.number(), relays.to_vec());
        let end = ended.end.clone();
        let (wanted, unwanted) = oneshot::channel();
        tokio::spawn(async move {
            tokio::select! {
                _ = stream.ended() => {}
                _ = connection.closed() => {}
                _ = unwanted => {}
            }
            drop(ended);
        });
        Ok(OpenPath {
            end,
            _wanted: wanted,
        })
    }

    /// Open the first of `paths` that will open, passing over each that is
    /// refused and leaving the rest of them to be tried.
    // spec: MWIR#paths-through-relays
    pub(super) async fn open_one_of(
        self: &Arc<Self>,
        node: NodeId,
        paths: &mut impl Iterator<Item = Path>,
    ) -> Option<(Path, OpenPath)> {
        for path in paths {
            match self.open_path(node, &path.relays).await {
                Ok(open) => return Some((path, open)),
                Err(answer) => {
                    debug!(%node, by = %answer.from, "a path was refused: {:?}", answer.outcome);
                    self.relaying.pass_over(node, &path);
                }
            }
        }
        None
    }

    /// Leave a path alone for a while that opened and led to nothing.
    pub(super) fn pass_over(&self, node: NodeId, path: &Path) {
        self.relaying.pass_over(node, path);
    }

    /// Where this node is on a path that it is asked for, and which of its
    /// identities is.
    // spec: MWIR#paths-through-relays
    fn place_on(&self, request: &PathRequest) -> Result<(NodeId, Place), Refusal> {
        let nodes = &request.nodes;
        let changing = self.changing.lock().unwrap();
        let is_own = |node: &NodeId| changing.identity(*node).is_some();
        let at = nodes.iter().position(is_own).ok_or(Refusal::NotTrusted)?;
        if at == 0 || names_twice(nodes) {
            return Err(Refusal::NotTrusted);
        }
        let own = nodes[at];
        let place = match nodes.get(at + 1) {
            Some(next) => Place::Relay { next: *next },
            None => Place::End(nodes[1..at].iter().rev().copied().collect()),
        };
        drop(changing);
        if matches!(place, Place::Relay { .. }) && !self.relaying.is_enabled() {
            return Err(Refusal::DoesNotRelay);
        }
        match self.trusts_ends(request, &place) {
            true => Ok((own, place)),
            false => Err(Refusal::NotTrusted),
        }
    }

    fn trusts_ends(&self, request: &PathRequest, place: &Place) -> bool {
        let changing = self.changing.lock().unwrap();
        let trusts = |node: NodeId| {
            let standing = changing.book.standing(node);
            changing.identity(node).is_none() && standing.trusted().is_some()
        };
        let start = request.nodes.first().copied();
        let end = request.nodes.last().copied();
        start.is_some_and(trusts)
            && match place {
                Place::End(_) => true,
                Place::Relay { next } => trusts(*next) && end.is_some_and(trusts),
            }
    }

    /// Wait until this node may no longer have its part in a path.
    ///
    /// Only trust and the relay settings bear on the answer, so this waits on
    /// the book's revision and on the settings, rather than on everything that
    /// stirs the node: a connection parted would otherwise wake every path
    /// through it. A connection met wakes them still, by way of the judgement
    /// that follows it.
    // spec: MWIR#paths-through-relays
    async fn disallowed(&self, request: &PathRequest, place: &Place) {
        let mut judged = self.revision.subscribe();
        let mut settings = self.relaying.settings.subscribe();
        loop {
            judged.borrow_and_update();
            settings.borrow_and_update();
            let is_allowed = match place {
                Place::End(_) => true,
                Place::Relay { .. } => self.relaying.is_enabled(),
            };
            if !is_allowed || !self.trusts_ends(request, place) {
                return;
            }
            let changed = tokio::select! {
                changed = judged.changed() => changed,
                changed = settings.changed() => changed,
            };
            if changed.is_err() {
                return;
            }
        }
    }

    /// Answer a neighbour that asks for a path, and have this node's part in it
    /// for as long as it's open.
    // spec: MWIR#paths-through-relays
    pub(super) async fn answer_path(self: Arc<Self>, connection: &Connection, stream: TwoWay) {
        let mut stream = PathStream::new(&self, connection, stream);
        let Ok(Some(asked)) = stream.item().await else {
            return;
        };
        let request = match PathRequest::decode(&asked) {
            Ok(request) => Ok(request),
            // spec: MWIR#unknown-fields
            Err(Unread::Limited) => Err(Refusal::NotUnderstood),
            Err(Unread::Undecodable) => return stream.two_way.cut_as(Why::Undecodable),
        };
        let placed = request.and_then(|request| {
            let (own, place) = self.place_on(&request)?;
            Ok((request, own, place))
        });
        let (request, own, place) = match placed {
            Ok(placed) => placed,
            Err(why) => {
                let answer = PathAnswer {
                    outcome: Outcome::Refused(why),
                    from: connection.local(),
                };
                return stream.refuse(&answer.encode()).await;
            }
        };
        match &place {
            Place::End(relays) => {
                self.end_path(connection, stream, &request, own, relays, &place)
                    .await;
            }
            Place::Relay { next } => {
                let asked = (&request, &asked[..]);
                self.relay_path(connection, stream, asked, own, *next, &place)
                    .await;
            }
        }
    }

    async fn end_path(
        self: &Arc<Self>,
        connection: &Connection,
        mut stream: PathStream,
        request: &PathRequest,
        own: NodeId,
        relays: &[NodeId],
        place: &Place,
    ) {
        match has_room(connection).await {
            Room::Enough => {}
            Room::TooSmall => {
                let answer = PathAnswer {
                    outcome: Outcome::Refused(Refusal::HopTooSmall),
                    from: own,
                };
                return stream.refuse(&answer.encode()).await;
            }
            // There is no longer anyone to answer.
            Room::Lost => return,
        }
        // The first packet can come as soon as the answer has gone.
        let ended = Ended::new(self, connection, stream.two_way.number(), relays.to_vec());
        let answer = PathAnswer {
            outcome: Outcome::Open,
            from: own,
        };
        if stream.two_way.write(&answer.encode()).await.is_err() {
            return;
        }
        let is_finished = tokio::select! {
            is_finished = stream.ended() => is_finished,
            _ = connection.closed() => false,
            () = self.disallowed(request, place) => false,
        };
        drop(ended);
        // The answer may not have arrived yet.
        if is_finished {
            let _ = timeout(LINGER, stream.two_way.finish()).await;
        }
    }

    // spec: MRLY#relaying
    async fn relay_path(
        self: &Arc<Self>,
        connection: &Connection,
        mut near: PathStream,
        // What was asked for, and the bytes that said so.
        (request, asked): (&PathRequest, &[u8]),
        own: NodeId,
        next: NodeId,
        place: &Place,
    ) {
        let refused = |why| PathAnswer {
            outcome: Outcome::Refused(why),
            from: own,
        };
        let Some(counted) = Counted::new(self, connection.peer()) else {
            return near.refuse(&refused(Refusal::TooManyPaths).encode()).await;
        };
        // Nothing to answer where the answer could no longer be heard.
        let onward = async {
            let unreachable = || Some(refused(Refusal::NextUnreachable).encode());
            let too_small = || Some(refused(Refusal::HopTooSmall).encode());
            let far = self.hop_to(next).await.ok_or_else(unreachable)?;
            // Each end of a hop finds out for itself how much it can carry, and
            // packets are to go both ways.
            match has_room(&far).await {
                Room::Enough => {}
                Room::TooSmall => return Err(too_small()),
                // The hop to the next node was lost before the answer came.
                // spec: MWIR#paths-through-relays
                Room::Lost => return Err(unreachable()),
            }
            match has_room(connection).await {
                Room::Enough => {}
                Room::TooSmall => return Err(too_small()),
                Room::Lost => return Err(None),
            }
            // Both go as they came, so that what is in them of a later version
            // reaches whoever it is for.
            // spec: MWIR#paths-through-relays
            let (stream, answer) = PathStream::ask(self, &far, asked)
                .await
                .ok_or_else(unreachable)?;
            match PathAnswer::decode(&answer).map(|read| read.outcome) {
                Some(Outcome::Open) => Ok((far, stream, answer)),
                Some(Outcome::Refused(_)) | None => Err(Some(answer)),
            }
        };
        let onward = tokio::select! {
            onward = onward => onward,
            () = near.withdrawn() => return,
            _ = connection.closed() => return,
            () = self.disallowed(request, place) => return,
        };
        let (far, mut far_stream, answer) = match onward {
            Ok(onward) => onward,
            Err(Some(answer)) => return near.refuse(&answer).await,
            Err(None) => return,
        };

        let mut pair = [request.nodes[0], request.nodes[request.nodes.len() - 1]];
        pair.sort();
        let (near, far_stream) = (&mut near.two_way, &mut far_stream.two_way);
        let (near_number, far_number) = (near.number(), far_stream.number());
        let hop = |connection: &Connection, number| Hop {
            quic: connection.quic().clone(),
            number,
        };
        let carrier = &self.relaying.carrier;
        let relayed = Relayed::new(carrier, pair, request.usage);
        let relayed = Mutex::new(Some(relayed));
        let joined = [
            Joined::new(
                connection,
                near_number,
                Onward::To(pair, hop(&far, far_number)),
            ),
            Joined::new(
                &far,
                far_number,
                Onward::To(pair, hop(connection, near_number)),
            ),
        ];
        self.stir();
        // Where it can't be written, that shows below as well.
        let _ = near.write(&answer).await;

        let (mut near_why, mut far_why) = (Why::Other, Why::Other);
        {
            let note_use = |said: &[u8]| {
                if let Some(usage) = decode_use(said)
                    && let Some(relayed) = &mut *relayed.lock().unwrap()
                {
                    relayed.change(usage);
                }
            };
            let passing = watch::Sender::new(Passing::On);
            let mut over = passing.subscribe();
            let onward = async {
                let (from, to) = (&mut near.receive, &mut far_stream.send);
                near_why = pass_on_said(from, to, (carrier, pair), note_use, &passing).await;
            };
            let back = async {
                let (from, to) = (&mut far_stream.receive, &mut near.send);
                far_why = pass_on_said(from, to, (carrier, pair), |_| {}, &passing).await;
            };
            let both = async { tokio::join!(onward, back) };
            tokio::pin!(both);
            let is_done = tokio::select! {
                // What has come ahead of an end is passed on first.
                biased;
                _ = &mut both => true,
                _ = over.wait_for(|passing| *passing != Passing::On) => false,
                _ = connection.closed() => false,
                _ = far.closed() => false,
                () = self.disallowed(request, place) => false,
            };
            drop((joined, counted, relayed.lock().unwrap().take()));
            self.stir();
            // Whatever either side said before it finished is still to arrive.
            // spec: MWIR#paths-through-relays
            if !is_done && *passing.borrow() == Passing::Finished {
                tokio::select! {
                    _ = timeout(LINGER, both) => {}
                    () = self.disallowed(request, place) => {}
                }
            }
        }
        near.cut_as(near_why);
        far_stream.cut_as(far_why);
    }
}

/// Which connection a number is of matters to nobody but a table of routes.
pub(super) fn open_numbers(changing: &Changing) -> BTreeSet<ConnectionNumber> {
    changing.connections.keys().copied().collect()
}
