//! What waits to be passed on for others, and how much has been.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use bytes::Bytes;
use tokio::{sync::Notify, time::Instant};

use crate::{id::NodeId, relaying::PathUse, transport::Hop};

/// Two nodes that this one carries packets between, in order of their IDs.
pub(super) type Pair = [NodeId; 2];

/// How long a packet can wait. The two ends then take it to be lost, and send no
/// faster than what gets through.
// spec: MWIR#relayed-packets
const TOO_LONG: Duration = Duration::from_millis(200);

/// How much can wait for each pair, whatever its limit.
const MAX_WAITING: usize = 4 << 20;

/// How much can wait to be relayed over all the nodes of a port together, which
/// has to be held in memory. Beyond it a packet goes nowhere, as one offered to
/// a full socket does, unless its node has less waiting than its share.
// spec: MWIR#relayed-packets
#[derive(Debug)]
pub(crate) struct Backlog {
    most: usize,
    waiting: AtomicUsize,
    nodes: AtomicUsize,
}

impl Backlog {
    pub(crate) fn new(most: usize) -> Self {
        Self {
            most,
            waiting: AtomicUsize::new(0),
            nodes: AtomicUsize::new(0),
        }
    }
}

/// How much one node has waiting, for every pair together.
struct Held {
    size: usize,
    backlog: Arc<Backlog>,
}

impl Held {
    fn new(backlog: Arc<Backlog>) -> Self {
        backlog.nodes.fetch_add(1, Ordering::Relaxed);
        Self { size: 0, backlog }
    }

    /// Hold this much more, or say that there is no room for it.
    fn take(&mut self, size: usize) -> bool {
        let Backlog {
            most,
            waiting,
            nodes,
        } = &*self.backlog;
        let share = most / nodes.load(Ordering::Relaxed).max(1);
        if self.size + size > share && waiting.load(Ordering::Relaxed) + size > *most {
            return false;
        }
        waiting.fetch_add(size, Ordering::Relaxed);
        self.size += size;
        true
    }

    fn give_back(&mut self, size: usize) {
        self.backlog.waiting.fetch_sub(size, Ordering::Relaxed);
        self.size -= size;
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.give_back(self.size);
        self.backlog.nodes.fetch_sub(1, Ordering::Relaxed);
    }
}

/// How much a pair can send on each of its turns, which is a packet at least.
const TURN: usize = 1_500;

/// How long a limit can be left unused and still be caught up on.
const CATCH_UP: Duration = Duration::from_millis(10);

/// How long the rate shown is over.
// spec: MSHM#listing-what-is-relayed
const RATE_OVER: u64 = 10;

/// Where a packet that is passed on goes.
pub(super) trait Sends: Clone {
    /// Send a packet on, and say whether it fitted and has gone.
    fn send(&self, packet: &[u8]) -> bool;
}

impl Sends for Hop {
    fn send(&self, packet: &[u8]) -> bool {
        Hop::send(self, packet)
    }
}

struct Waiting<H> {
    packet: Bytes,
    hop: H,
    since: Instant,
}

/// How many bytes went in each second of late.
#[derive(Default)]
struct Rate(VecDeque<(u64, u64)>);

impl Rate {
    fn add(&mut self, ran: Duration, bytes: usize) {
        let second = ran.as_secs();
        match self.0.back_mut() {
            Some((last, sum)) if *last == second => *sum += bytes as u64,
            _ => self.0.push_back((second, bytes as u64)),
        }
        self.0.retain(|(at, _)| at + RATE_OVER > second);
    }

    /// In bits each second, over the seconds there have been where those are
    /// fewer.
    fn now(&self, ran: Duration) -> u64 {
        let since = (ran.as_secs() + 1).saturating_sub(RATE_OVER);
        let lately = self.0.iter().filter(|(at, _)| *at >= since);
        let bytes: u64 = lately.map(|(_, bytes)| bytes).sum();
        let over = ran.saturating_sub(Duration::from_secs(since));
        (bytes as f64 * 8.0 / over.as_secs_f64().max(1.0)) as u64
    }
}

/// How fast packets may be passed on.
struct Limit {
    bits: u64,
    /// The bytes that may go now.
    allowance: f64,
    at: Instant,
}

impl Limit {
    fn new(bits: u64) -> Self {
        Self {
            bits,
            allowance: 0.0,
            at: Instant::now(),
        }
    }

    /// Let this many bytes go, or say how long it is until they may.
    fn take(&mut self, now: Instant, bytes: usize) -> Result<(), Duration> {
        let each_second = self.bits as f64 / 8.0;
        let most = (each_second * CATCH_UP.as_secs_f64()).max(2.0 * TURN as f64);
        let since = now.saturating_duration_since(self.at).as_secs_f64();
        self.allowance = most.min(self.allowance + since * each_second);
        self.at = now;
        let short = bytes as f64 - self.allowance;
        if short > 0.0 {
            let wait = (short / each_second).clamp(0.001, 1.0);
            return Err(Duration::from_secs_f64(wait));
        }
        self.allowance -= bytes as f64;
        Ok(())
    }
}

/// A pair with a path open.
struct Carried<H> {
    waiting: VecDeque<Waiting<H>>,
    size: usize,
    /// How much it may still send on this turn.
    credit: usize,
    paths: usize,
    in_use: usize,
    rate: Rate,
}

impl<H> Default for Carried<H> {
    fn default() -> Self {
        Self {
            waiting: VecDeque::new(),
            size: 0,
            credit: 0,
            paths: 0,
            in_use: 0,
            rate: Rate::default(),
        }
    }
}

impl<H> Carried<H> {
    /// Drop what has waited too long, and say how much that was.
    // spec: MWIR#relayed-packets
    fn expire(&mut self, now: Instant) -> usize {
        let mut gone = 0;
        while let Some(waiting) = self
            .waiting
            .pop_front_if(|waiting| now.saturating_duration_since(waiting.since) > TOO_LONG)
        {
            gone += waiting.packet.len();
        }
        self.size -= gone;
        gone
    }
}

struct Queues<H> {
    started: Instant,
    limit: Option<Limit>,
    pairs: BTreeMap<Pair, Carried<H>>,
    /// The pairs with something waiting, the one whose turn it is first.
    turns: VecDeque<Pair>,
    held: Held,
    rate: Rate,
    /// How much each pair has had carried since that was last asked for.
    untaken: BTreeMap<Pair, u64>,
}

enum Next<H> {
    Send(Pair, Waiting<H>),
    Wait(Duration),
    Nothing,
}

impl<H> Queues<H> {
    // spec: MRLY#relaying
    fn next(&mut self, now: Instant) -> Next<H> {
        let Self {
            limit,
            pairs,
            turns,
            held,
            ..
        } = self;
        while let Some(pair) = turns.front().copied() {
            let Some(carried) = pairs.get_mut(&pair) else {
                turns.pop_front();
                continue;
            };
            held.give_back(carried.expire(now));
            let Some(len) = carried.waiting.front().map(|first| first.packet.len()) else {
                carried.credit = 0;
                turns.pop_front();
                continue;
            };
            if carried.credit < len {
                carried.credit += TURN.max(len);
                turns.rotate_left(1);
                continue;
            }
            if let Some(limit) = limit
                && let Err(wait) = limit.take(now, len)
            {
                return Next::Wait(wait);
            }
            carried.credit -= len;
            carried.size -= len;
            held.give_back(len);
            let first = carried.waiting.pop_front().expect("just looked at");
            return Next::Send(pair, first);
        }
        Next::Nothing
    }

    fn count(&mut self, pair: Pair, bytes: usize) {
        let ran = self.started.elapsed();
        self.rate.add(ran, bytes);
        *self.untaken.entry(pair).or_default() += bytes as u64;
        if let Some(carried) = self.pairs.get_mut(&pair) {
            carried.rate.add(ran, bytes);
        }
    }
}

/// Passes packets on between other nodes, no faster than its limit.
pub(super) struct Carrier<H = Hop> {
    queues: Mutex<Queues<H>>,
    ready: Notify,
}

impl<H: Sends> Carrier<H> {
    pub(super) fn new(limit: Option<u64>, backlog: Arc<Backlog>) -> Self {
        Self {
            queues: Mutex::new(Queues {
                started: Instant::now(),
                limit: limit.map(Limit::new),
                pairs: BTreeMap::new(),
                turns: VecDeque::new(),
                held: Held::new(backlog),
                rate: Rate::default(),
                untaken: BTreeMap::new(),
            }),
            ready: Notify::new(),
        }
    }

    pub(super) fn set_limit(&self, limit: Option<u64>) {
        self.queues.lock().unwrap().limit = limit.map(Limit::new);
        self.ready.notify_one();
    }

    /// Pass a packet on, or have it wait its turn.
    pub(super) fn carry(&self, pair: Pair, hop: &H, packet: Bytes) {
        {
            let Queues {
                limit,
                pairs,
                turns,
                held,
                ..
            } = &mut *self.queues.lock().unwrap();
            if limit.is_some() || !turns.is_empty() {
                let Some(carried) = pairs.get_mut(&pair) else {
                    return;
                };
                // A pair whose turn comes around rarely would otherwise hold
                // packets long after both ends have given up on them.
                // spec: MWIR#relayed-packets
                let now = Instant::now();
                held.give_back(carried.expire(now));
                if carried.size + packet.len() > MAX_WAITING || !held.take(packet.len()) {
                    return;
                }
                if carried.waiting.is_empty() && !turns.contains(&pair) {
                    turns.push_back(pair);
                }
                carried.size += packet.len();
                carried.waiting.push_back(Waiting {
                    packet,
                    hop: hop.clone(),
                    since: now,
                });
                self.ready.notify_one();
                return;
            }
        }
        self.send(pair, hop, &packet);
    }

    // spec: MSHM#listing-what-is-relayed
    fn send(&self, pair: Pair, hop: &H, packet: &[u8]) {
        if hop.send(packet) {
            self.queues.lock().unwrap().count(pair, packet.len());
        }
    }

    /// Pass on what waits, as each comes up.
    pub(super) async fn run(&self) {
        loop {
            let next = self.queues.lock().unwrap().next(Instant::now());
            match next {
                Next::Send(pair, Waiting { packet, hop, .. }) => self.send(pair, &hop, &packet),
                Next::Wait(wait) => {
                    tokio::select! {
                        () = tokio::time::sleep(wait) => {}
                        () = self.ready.notified() => {}
                    }
                }
                Next::Nothing => self.ready.notified().await,
            }
        }
    }

    pub(super) fn open(&self, pair: Pair, usage: PathUse) {
        let mut queues = self.queues.lock().unwrap();
        let carried = queues.pairs.entry(pair).or_default();
        carried.paths += 1;
        carried.in_use += usize::from(usage == PathUse::InUse);
    }

    // spec: MRLY#relay-activity
    pub(super) fn change(&self, pair: Pair, before: PathUse, now: PathUse) {
        let mut queues = self.queues.lock().unwrap();
        if let Some(carried) = queues.pairs.get_mut(&pair) {
            carried.in_use += usize::from(now == PathUse::InUse);
            carried.in_use -= usize::from(before == PathUse::InUse);
        }
    }

    pub(super) fn close(&self, pair: Pair, usage: PathUse) {
        let Queues {
            pairs, turns, held, ..
        } = &mut *self.queues.lock().unwrap();
        if let Some(carried) = pairs.get_mut(&pair) {
            carried.paths -= 1;
            carried.in_use -= usize::from(usage == PathUse::InUse);
            if carried.paths == 0 {
                held.give_back(carried.size);
                pairs.remove(&pair);
                turns.retain(|other| *other != pair);
            }
        }
    }

    /// Every pair with a path open: whether it's using one, and how fast.
    pub(super) fn pairs(&self) -> Vec<(Pair, PathUse, u64)> {
        let queues = self.queues.lock().unwrap();
        let ran = queues.started.elapsed();
        let pairs = queues.pairs.iter().map(|(pair, carried)| {
            let usage = match carried.in_use {
                0 => PathUse::Backup,
                _ => PathUse::InUse,
            };
            (*pair, usage, carried.rate.now(ran))
        });
        pairs.collect()
    }

    /// How fast it is passing on packets for every pair together.
    pub(super) fn rate(&self) -> u64 {
        let queues = self.queues.lock().unwrap();
        queues.rate.now(queues.started.elapsed())
    }

    /// How much was carried for each pair since this was last asked.
    pub(super) fn take(&self) -> BTreeMap<Pair, u64> {
        std::mem::take(&mut self.queues.lock().unwrap().untaken)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    /// A hop that a test never sends over.
    #[derive(Clone)]
    struct Nowhere;

    impl Sends for Nowhere {
        fn send(&self, _: &[u8]) -> bool {
            true
        }
    }

    fn pair(first: u8) -> Pair {
        [first, first + 1].map(|byte| NodeId::from_bytes([byte; NodeId::LEN]))
    }

    const MOST: usize = 64 << 20;

    fn sharing(backlog: &Arc<Backlog>) -> Carrier<Nowhere> {
        Carrier::new(Some(1_000), backlog.clone())
    }

    /// A carrier with a limit, so that everything offered to it waits.
    fn carrier() -> Carrier<Nowhere> {
        sharing(&Arc::new(Backlog::new(MOST)))
    }

    fn opened(carrier: &Carrier<Nowhere>, pair: Pair) {
        carrier.open(pair, PathUse::InUse);
    }

    /// How much is waiting for every pair together.
    fn waiting(carrier: &Carrier<Nowhere>) -> usize {
        carrier.queues.lock().unwrap().held.size
    }

    // spec: MSHM#listing-what-is-relayed
    #[test]
    fn a_rate_is_over_ten_seconds_and_falls_to_nothing() {
        let mut rate = Rate::default();
        assert_eq!(rate.now(Duration::ZERO), 0);
        for second in 100..120 {
            rate.add(SECOND * second, 125_000);
        }
        let now = rate.now(SECOND * 120 - Duration::from_millis(1));
        assert!((990_000..=1_010_000).contains(&now), "{now}");
        assert!(rate.now(SECOND * 125) < 600_000);
        assert_eq!(rate.now(SECOND * 129), 0);
    }

    // spec: MRLY#relaying
    #[tokio::test(start_paused = true)]
    async fn a_limit_lets_through_what_it_says_and_no_more() {
        for bits in [100_000, 10_000_000, 1_000_000_000] {
            let mut limit = Limit::new(bits);
            let begun = Instant::now();
            let mut sent = 0u64;
            while begun.elapsed() < SECOND * 5 {
                match limit.take(Instant::now(), 1_250) {
                    Ok(()) => sent += 1_250,
                    Err(wait) => tokio::time::sleep(wait).await,
                }
            }
            let rate = sent * 8 / 5;
            assert!(rate <= bits, "{rate} of {bits}");
            assert!(rate >= bits * 9 / 10, "{rate} of {bits}");
        }
    }

    // spec: MWIR#relayed-packets
    #[tokio::test(start_paused = true)]
    async fn a_pair_whose_turn_rarely_comes_drops_what_waited_too_long() {
        let carrier = carrier();
        let (busy, rare) = (pair(1), pair(3));
        opened(&carrier, busy);
        opened(&carrier, rare);
        let packet = Bytes::from_static(&[0; 1_000]);
        carrier.carry(rare, &Nowhere, packet.clone());
        for _ in 0..10 {
            carrier.carry(busy, &Nowhere, packet.clone());
        }
        assert_eq!(waiting(&carrier), 11_000);

        tokio::time::sleep(TOO_LONG * 2).await;
        carrier.carry(rare, &Nowhere, Bytes::from_static(&[0; 100]));
        let queues = carrier.queues.lock().unwrap();
        assert_eq!(queues.pairs[&rare].size, 100, "only the new packet is left");
        assert_eq!(queues.turns.iter().filter(|at| **at == rare).count(), 1);
        drop(queues);
        assert_eq!(waiting(&carrier), 10_100, "the other pair keeps its own");
    }

    // spec: MWIR#relayed-packets
    #[tokio::test(start_paused = true)]
    async fn no_more_waits_for_every_pair_together_than_the_whole_carrier_holds() {
        let carrier = carrier();
        let packet = Bytes::from_static(&[0; 1 << 20]);
        let pairs: Vec<_> = (0..40).map(|nth| pair(nth * 2)).collect();
        for pair in &pairs {
            opened(&carrier, *pair);
            for _ in 0..MAX_WAITING / packet.len() {
                carrier.carry(*pair, &Nowhere, packet.clone());
            }
        }
        assert_eq!(
            waiting(&carrier),
            MOST,
            "{} pairs offered more",
            pairs.len()
        );
        let first = carrier.queues.lock().unwrap().pairs[&pairs[0]].size;
        assert_eq!(first, MAX_WAITING, "the first pair filled its own share");

        carrier.close(pairs[0], PathUse::InUse);
        assert_eq!(waiting(&carrier), MOST - MAX_WAITING);
    }

    // spec: MWIR#relayed-packets
    #[tokio::test(start_paused = true)]
    async fn a_node_that_fills_the_backlog_costs_no_other_its_share() {
        let backlog = Arc::new(Backlog::new(1_000_000));
        let (busy, quiet) = (sharing(&backlog), sharing(&backlog));
        let packet = Bytes::from_static(&[0; 1_000]);
        for carrier in [&busy, &quiet] {
            opened(carrier, pair(1));
        }
        for _ in 0..2_000 {
            busy.carry(pair(1), &Nowhere, packet.clone());
        }
        assert_eq!(waiting(&busy), 1_000_000);
        for _ in 0..500 {
            quiet.carry(pair(1), &Nowhere, packet.clone());
        }
        assert_eq!(waiting(&quiet), 500_000);
        quiet.carry(pair(1), &Nowhere, packet.clone());
        assert_eq!(waiting(&quiet), 500_000, "it has had its share");

        drop(busy);
        quiet.carry(pair(1), &Nowhere, packet);
        assert_eq!(waiting(&quiet), 501_000);
    }
}
