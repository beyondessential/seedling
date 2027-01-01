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
use tokio::{
    sync::{Notify, oneshot},
    time::Instant,
};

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
    /// Whether it carries a packet as long as this.
    fn fits(&self, len: usize) -> bool;

    /// Send a packet on, and say whether it fitted and has gone.
    fn send(&self, packet: &[u8]) -> bool;
}

impl Sends for Hop {
    fn fits(&self, len: usize) -> bool {
        Hop::fits(self, len)
    }

    fn send(&self, packet: &[u8]) -> bool {
        Hop::send(self, packet)
    }
}

struct Waiting<H> {
    packet: Bytes,
    hop: H,
    since: Instant,
}

/// Something said on an open path, which is paid for a turn at a time.
struct Saying {
    left: usize,
    /// Goes off once it may go. It is closed where nobody waits for it now.
    paid: oneshot::Sender<()>,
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
    ///
    /// More than two turns could have to wait for ever, and nothing asks for that:
    /// no hop has room for a packet so long.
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
    saying: VecDeque<Saying>,
    waiting: VecDeque<Waiting<H>>,
    /// How much the packets that wait come to.
    size: usize,
    /// How much more has gone of what is said than of packets, since both last
    /// began to wait.
    said_more: isize,
    /// How much it may still send on this turn.
    credit: usize,
    /// How many it has open. One that has closed can have something left to say.
    paths: usize,
    in_use: usize,
    rate: Rate,
}

impl<H> Default for Carried<H> {
    fn default() -> Self {
        Self {
            saying: VecDeque::new(),
            waiting: VecDeque::new(),
            size: 0,
            said_more: 0,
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

    /// Whether the next of it to go is something said, and how much that comes
    /// to, if anything waits. Where both wait, each has as much of the pair's
    /// share as the other.
    // spec: MRLY#relaying
    fn next_up(&mut self) -> Option<(bool, usize)> {
        // One further back that has been given up on is dropped once it gets here.
        while self
            .saying
            .pop_front_if(|saying| saying.paid.is_closed())
            .is_some()
        {}
        let said = self.saying.front().map(|first| first.left.min(TURN));
        let packet = self.waiting.front().map(|first| first.packet.len());
        if said.is_none() || packet.is_none() {
            self.said_more = 0;
        }
        let packet = packet.map(|len| (false, len));
        match self.said_more > 0 {
            true => packet,
            false => said.map(|len| (true, len)).or(packet),
        }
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
            let Some((is_said, len)) = carried.next_up() else {
                carried.credit = 0;
                turns.pop_front();
                if carried.paths == 0 {
                    pairs.remove(&pair);
                }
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
            if is_said {
                carried.said_more += len as isize;
                let Saying { left, paid } = carried.saying.pop_front().expect("just looked at");
                if left > len {
                    let left = left - len;
                    carried.saying.push_back(Saying { left, paid });
                } else {
                    let _ = paid.send(());
                }
                continue;
            }
            carried.said_more -= len as isize;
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
        // One longer than a limit ever lets through at once would otherwise keep
        // its turn until it expired.
        // spec: MWIR#relayed-packets
        if !hop.fits(packet.len()) {
            return;
        }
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

    /// Wait until something of this length that is said on an open path may be
    /// passed on, and count it. It takes turns with the pair's own packets, and
    /// with what is said on the other paths of the pair.
    // spec: MRLY#relaying
    // spec: MWIR#paths-through-relays
    pub(super) async fn say(&self, pair: Pair, len: usize) {
        let paid = {
            let Queues {
                limit,
                pairs,
                turns,
                ..
            } = &mut *self.queues.lock().unwrap();
            (limit.is_some() || !turns.is_empty()).then(|| {
                let (paid, is_paid) = oneshot::channel();
                let saying = Saying { left: len, paid };
                pairs.entry(pair).or_default().saying.push_back(saying);
                if !turns.contains(&pair) {
                    turns.push_back(pair);
                }
                self.ready.notify_one();
                is_paid
            })
        };
        if let Some(paid) = paid {
            let _ = paid.await;
        }
        self.queues.lock().unwrap().count(pair, len);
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
                held.give_back(std::mem::take(&mut carried.size));
                carried.waiting.clear();
                if carried.saying.is_empty() {
                    pairs.remove(&pair);
                    turns.retain(|other| *other != pair);
                }
            }
        }
    }

    /// Every pair with a path open: whether it's using one, and how fast.
    pub(super) fn pairs(&self) -> Vec<(Pair, PathUse, u64)> {
        let queues = self.queues.lock().unwrap();
        let ran = queues.started.elapsed();
        let open = queues.pairs.iter().filter(|(_, carried)| carried.paths > 0);
        let pairs = open.map(|(pair, carried)| {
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

    /// A hop that a test never sends over, and how long a packet fits it.
    #[derive(Clone)]
    struct Nowhere(usize);

    const NOWHERE: Nowhere = Nowhere(1_400);

    impl Sends for Nowhere {
        fn fits(&self, len: usize) -> bool {
            len <= self.0
        }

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

    /// Offer a pair's packets for longer than any of them waits, and far more
    /// than a limit lets through.
    async fn floods(carrier: &Carrier<Nowhere>, pair: Pair, size: usize) {
        let packet = Bytes::from(vec![0; size]);
        loop {
            for _ in 0..100 {
                carrier.carry(pair, &NOWHERE, packet.clone());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    // spec: MRLY#relaying
    // spec: MRLY#relay-activity
    #[tokio::test(start_paused = true)]
    async fn what_is_said_on_a_path_has_its_pair_s_share_of_the_limit() {
        const LIMIT: u64 = 1_000_000;
        let backlog = Arc::new(Backlog::new(MOST));
        let carrier = Carrier::new(Some(LIMIT), backlog);
        let (talks, sends) = (pair(1), pair(3));
        opened(&carrier, talks);
        opened(&carrier, sends);
        let said = AtomicUsize::new(0);
        let saying = async {
            loop {
                carrier.say(talks, 65_536).await;
                said.fetch_add(65_536, Ordering::Relaxed);
            }
        };
        let both = async { tokio::join!(carrier.run(), saying, floods(&carrier, sends, 1_200)) };
        let _ = tokio::time::timeout(SECOND * 20, both).await;

        let carried = carrier.take();
        assert_eq!(carried[&talks], said.load(Ordering::Relaxed) as u64);
        let all = LIMIT / 8 * 20;
        assert!(carried.values().sum::<u64>() <= all, "{carried:?}");
        for pair in [talks, sends] {
            assert!(carried[&pair] > all * 2 / 5, "{carried:?}");
        }
        for (_, _, rate) in carrier.pairs() {
            assert!(rate.abs_diff(LIMIT / 2) < LIMIT / 10, "{rate}");
        }
    }

    // spec: MRLY#relaying
    // spec: MWIR#relayed-packets
    #[tokio::test(start_paused = true)]
    async fn packets_too_large_for_the_next_hop_hold_up_no_other_pair() {
        const LIMIT: u64 = 1_000_000;
        let carrier = Carrier::new(Some(LIMIT), Arc::new(Backlog::new(MOST)));
        let (large, sends) = (pair(1), pair(3));
        opened(&carrier, large);
        opened(&carrier, sends);
        let both = async {
            tokio::join!(
                carrier.run(),
                floods(&carrier, large, 13_000),
                floods(&carrier, sends, 1_200),
            )
        };
        let _ = tokio::time::timeout(SECOND * 20, both).await;

        let carried = carrier.take();
        assert_eq!(carried.get(&large), None);
        assert!(carried[&sends] > LIMIT / 8 * 20 * 9 / 10, "{carried:?}");
    }

    // spec: MRLY#relaying
    #[tokio::test(start_paused = true)]
    async fn a_pair_s_packets_and_what_is_said_for_it_take_turns() {
        const LIMIT: u64 = 1_000_000;
        for size in [100, 1_200] {
            let carrier = Carrier::new(Some(LIMIT), Arc::new(Backlog::new(MOST)));
            let (both, sends) = (pair(1), pair(3));
            opened(&carrier, both);
            opened(&carrier, sends);
            let said = AtomicUsize::new(0);
            let says = || async {
                loop {
                    carrier.say(both, 65_536).await;
                    said.fetch_add(65_536, Ordering::Relaxed);
                }
            };
            let all = async {
                tokio::join!(
                    carrier.run(),
                    says(),
                    says(),
                    floods(&carrier, both, size),
                    floods(&carrier, sends, 1_200),
                )
            };
            let _ = tokio::time::timeout(SECOND * 30, all).await;

            let carried = carrier.take();
            let said = said.load(Ordering::Relaxed) as u64;
            let packets = carried[&both] - said;
            let each = LIMIT / 8 * 30 / 4;
            assert!(said.abs_diff(each) < 3 * 65_536, "{said} of {each}");
            assert!(packets.abs_diff(each) < 3 * 65_536, "{packets} of {each}");
            assert!(carried[&sends] > each * 9 / 5, "{carried:?}");
        }
    }

    // spec: MRLY#relaying
    #[tokio::test(start_paused = true)]
    async fn a_change_of_use_goes_ahead_of_the_packets_that_wait() {
        let carrier = Carrier::new(Some(1_000_000), Arc::new(Backlog::new(MOST)));
        let pairs = [1, 3, 5].map(pair);
        for pair in pairs {
            opened(&carrier, pair);
        }
        let says = async {
            for _ in 0..20 {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let begun = Instant::now();
                carrier.say(pairs[0], 3).await;
                // The packets of one turn of each pair take 29 ms.
                let took = begun.elapsed();
                assert!(took < Duration::from_millis(50), "{took:?}");
            }
        };
        tokio::select! {
            () = says => {}
            () = carrier.run() => {}
            _ = async { tokio::join!(
                floods(&carrier, pairs[0], 1_200),
                floods(&carrier, pairs[1], 1_200),
                floods(&carrier, pairs[2], 1_200),
            ) } => {}
        }
    }

    // spec: MSHM#listing-what-is-relayed
    #[tokio::test(start_paused = true)]
    async fn what_is_left_to_say_on_a_path_that_closed_still_goes() {
        let carrier = Carrier::new(Some(1_000_000), Arc::new(Backlog::new(MOST)));
        let pair = pair(1);
        opened(&carrier, pair);
        carrier.carry(pair, &NOWHERE, Bytes::from_static(&[0; 1_000]));
        let close = async {
            carrier.close(pair, PathUse::InUse);
            assert_eq!(waiting(&carrier), 0);
            assert_eq!(carrier.pairs(), []);
        };
        tokio::select! {
            biased;
            _ = async { tokio::join!(carrier.say(pair, 60_000), close) } => {}
            () = carrier.run() => {}
        }
        assert_eq!(carrier.take(), BTreeMap::from([(pair, 60_000)]));
        let _ = tokio::time::timeout(SECOND, carrier.run()).await;
        assert!(carrier.queues.lock().unwrap().pairs.is_empty());

        // One that nobody waits for any more takes nothing.
        opened(&carrier, pair);
        let _ = tokio::time::timeout(SECOND, carrier.say(pair, 60_000)).await;
        carrier.close(pair, PathUse::InUse);
        let _ = tokio::time::timeout(SECOND, carrier.run()).await;
        assert!(carrier.queues.lock().unwrap().pairs.is_empty());
        assert_eq!(carrier.take(), BTreeMap::new());
    }

    // spec: MSHM#listing-what-is-relayed
    #[tokio::test(start_paused = true)]
    async fn one_given_up_on_behind_another_is_not_counted() {
        let carrier = Carrier::new(Some(1_000_000), Arc::new(Backlog::new(MOST)));
        let pair = pair(1);
        opened(&carrier, pair);
        let says = async {
            tokio::join!(
                carrier.say(pair, 60_000),
                tokio::time::timeout(Duration::ZERO, carrier.say(pair, 60_000)),
                carrier.say(pair, 30_000),
            )
        };
        tokio::select! {
            biased;
            _ = says => {}
            () = carrier.run() => {}
        }
        assert_eq!(carrier.take(), BTreeMap::from([(pair, 90_000)]));
        carrier.close(pair, PathUse::InUse);
        let _ = tokio::time::timeout(SECOND, carrier.run()).await;
        assert!(carrier.queues.lock().unwrap().pairs.is_empty());
    }

    // spec: MWIR#relayed-packets
    #[tokio::test(start_paused = true)]
    async fn a_pair_whose_turn_rarely_comes_drops_what_waited_too_long() {
        let carrier = carrier();
        let (busy, rare) = (pair(1), pair(3));
        opened(&carrier, busy);
        opened(&carrier, rare);
        let packet = Bytes::from_static(&[0; 1_000]);
        carrier.carry(rare, &NOWHERE, packet.clone());
        for _ in 0..10 {
            carrier.carry(busy, &NOWHERE, packet.clone());
        }
        assert_eq!(waiting(&carrier), 11_000);

        tokio::time::sleep(TOO_LONG * 2).await;
        carrier.carry(rare, &NOWHERE, Bytes::from_static(&[0; 100]));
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
                carrier.carry(*pair, &Nowhere(packet.len()), packet.clone());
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
            busy.carry(pair(1), &NOWHERE, packet.clone());
        }
        assert_eq!(waiting(&busy), 1_000_000);
        for _ in 0..500 {
            quiet.carry(pair(1), &NOWHERE, packet.clone());
        }
        assert_eq!(waiting(&quiet), 500_000);
        quiet.carry(pair(1), &NOWHERE, packet.clone());
        assert_eq!(waiting(&quiet), 500_000, "it has had its share");

        drop(busy);
        quiet.carry(pair(1), &NOWHERE, packet);
        assert_eq!(waiting(&quiet), 501_000);
    }
}
