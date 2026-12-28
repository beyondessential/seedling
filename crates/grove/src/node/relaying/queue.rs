//! What waits to be passed on for others, and how much has been.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::Mutex,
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

/// How much a pair can send on each of its turns, which is a packet at least.
const TURN: usize = 1_500;

/// How long a limit can be left unused and still be caught up on.
const CATCH_UP: Duration = Duration::from_millis(10);

/// How long the rate shown is over.
// spec: MSHM#listing-what-is-relayed
const RATE_OVER: u64 = 10;

struct Waiting {
    packet: Bytes,
    hop: Hop,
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
#[derive(Default)]
struct Carried {
    waiting: VecDeque<Waiting>,
    size: usize,
    /// How much it may still send on this turn.
    credit: usize,
    paths: usize,
    in_use: usize,
    rate: Rate,
}

struct Queues {
    started: Instant,
    limit: Option<Limit>,
    pairs: BTreeMap<Pair, Carried>,
    /// The pairs with something waiting, the one whose turn it is first.
    turns: VecDeque<Pair>,
    rate: Rate,
    /// How much each pair has had carried since that was last asked for.
    untaken: BTreeMap<Pair, u64>,
}

enum Next {
    Send(Pair, Waiting),
    Wait(Duration),
    Nothing,
}

impl Queues {
    // spec: MRLY#relaying
    fn next(&mut self, now: Instant) -> Next {
        while let Some(pair) = self.turns.front().copied() {
            let Some(carried) = self.pairs.get_mut(&pair) else {
                self.turns.pop_front();
                continue;
            };
            while let Some(waiting) = carried
                .waiting
                .pop_front_if(|waiting| now.saturating_duration_since(waiting.since) > TOO_LONG)
            {
                carried.size -= waiting.packet.len();
            }
            let Some(len) = carried.waiting.front().map(|first| first.packet.len()) else {
                carried.credit = 0;
                self.turns.pop_front();
                continue;
            };
            if carried.credit < len {
                carried.credit += TURN.max(len);
                self.turns.rotate_left(1);
                continue;
            }
            if let Some(limit) = &mut self.limit
                && let Err(wait) = limit.take(now, len)
            {
                return Next::Wait(wait);
            }
            carried.credit -= len;
            carried.size -= len;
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
pub(super) struct Carrier {
    queues: Mutex<Queues>,
    ready: Notify,
}

impl Carrier {
    pub(super) fn new(limit: Option<u64>) -> Self {
        Self {
            queues: Mutex::new(Queues {
                started: Instant::now(),
                limit: limit.map(Limit::new),
                pairs: BTreeMap::new(),
                turns: VecDeque::new(),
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
    pub(super) fn carry(&self, pair: Pair, hop: &Hop, packet: Bytes) {
        {
            let queues = &mut *self.queues.lock().unwrap();
            if queues.limit.is_some() || !queues.turns.is_empty() {
                let Some(carried) = queues.pairs.get_mut(&pair) else {
                    return;
                };
                if carried.size + packet.len() > MAX_WAITING {
                    return;
                }
                if carried.waiting.is_empty() && !queues.turns.contains(&pair) {
                    queues.turns.push_back(pair);
                }
                carried.size += packet.len();
                carried.waiting.push_back(Waiting {
                    packet,
                    hop: hop.clone(),
                    since: Instant::now(),
                });
                self.ready.notify_one();
                return;
            }
        }
        self.send(pair, hop, &packet);
    }

    // spec: MSHM#listing-what-is-relayed
    fn send(&self, pair: Pair, hop: &Hop, packet: &[u8]) {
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
        let queues = &mut *self.queues.lock().unwrap();
        if let Some(carried) = queues.pairs.get_mut(&pair) {
            carried.paths -= 1;
            carried.in_use -= usize::from(usage == PathUse::InUse);
            if carried.paths == 0 {
                queues.pairs.remove(&pair);
                queues.turns.retain(|other| *other != pair);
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
}
