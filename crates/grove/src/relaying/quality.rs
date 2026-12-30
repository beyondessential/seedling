//! What the measured quality of a path adds to its cost.

use std::{collections::VecDeque, time::Duration};

use super::Cost;

/// How many delays the one that counts is the middle of, so that one far from
/// the others changes nothing.
const DELAYS: usize = 5;

/// How many packets to judge the loss of a path by.
const ENOUGH_PACKETS: u64 = 100;

/// How much each new judgement of the loss counts for against those before.
const NEWEST_LOSS: f64 = 0.25;

/// What a round trip and a proportion of packets lost add to a cost: 1 for each
/// 200 ms, and 1 for each 2%.
// spec: MRLY#measured-quality
fn added_by(delay: Duration, loss: f64) -> Cost {
    let cost = delay.as_secs_f64() / 0.2 + loss / 0.02;
    (cost * 1_000.0).round() as Cost
}

/// The packets that a connection has sent since it opened, and those of them
/// that were lost, leaving out any sent to find how large one can be.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Packets {
    pub(crate) sent: u64,
    pub(crate) lost: u64,
}

impl Packets {
    pub(crate) fn of(stats: &noq::PathStats) -> Self {
        Self {
            sent: stats.sent_packets.saturating_sub(stats.sent_plpmtud_probes),
            lost: stats.lost_packets.saturating_sub(stats.lost_plpmtud_probes),
        }
    }

    fn since(self, before: Self) -> Self {
        Self {
            sent: self.sent.saturating_sub(before.sent),
            lost: self.lost.saturating_sub(before.lost),
        }
    }
}

/// How well one hop has done of late.
// spec: MRLY#measured-quality
#[derive(Clone, Debug, Default)]
pub(crate) struct Quality {
    delays: VecDeque<Duration>,
    loss: Option<f64>,
    /// The connection last measured, and how far it had got when its loss was
    /// last judged.
    judged: Option<(u64, Packets)>,
}

impl Quality {
    /// Take in how `connection` is doing now.
    pub(crate) fn measure(&mut self, connection: u64, delay: Duration, packets: Packets) {
        self.delays.push_back(delay);
        if self.delays.len() > DELAYS {
            self.delays.pop_front();
        }

        let judged = match self.judged {
            Some((of, judged)) if of == connection => judged,
            _ => Packets::default(),
        };
        let since = packets.since(judged);
        if since.sent < ENOUGH_PACKETS {
            self.judged = Some((connection, judged));
            return;
        }
        let loss = (since.lost as f64 / since.sent as f64).min(1.0);
        self.loss = Some(match self.loss {
            Some(before) => before + (loss - before) * NEWEST_LOSS,
            None => loss,
        });
        self.judged = Some((connection, packets));
    }

    pub(crate) fn cost(&self) -> Cost {
        let mut delays: Vec<_> = self.delays.iter().copied().collect();
        delays.sort();
        let delay = delays.get(delays.len() / 2).copied().unwrap_or_default();
        added_by(delay, self.loss.unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{relaying::default_cost, trust::NodeType};

    const MS: Duration = Duration::from_millis(1);

    fn measured(delays: &[u32], sent: u64, lost: u64) -> Quality {
        let mut quality = Quality::default();
        for delay in delays {
            quality.measure(1, MS * *delay, Packets { sent, lost });
        }
        quality
    }

    // spec: MRLY#measured-quality
    #[test]
    fn delay_and_loss_cost_what_every_node_says_they_do() {
        assert_eq!(Quality::default().cost(), 0);
        for (delay, sent, lost, cost) in [
            (0, 100, 0, 0),
            (200, 100, 0, 1_000),
            (50, 100, 0, 250),
            (0, 100, 2, 1_000),
            (0, 1000, 5, 250),
            (600, 100, 10, 8_000),
        ] {
            assert_eq!(measured(&[delay], sent, lost).cost(), cost);
        }
    }

    // spec: MRLY#measured-quality
    #[test]
    fn a_direct_link_loses_to_a_clean_relay_once_it_loses_over_2_percent() {
        let relay = default_cost(NodeType::HOST_MEMBER);
        assert!(measured(&[0], 1000, 19).cost() < relay);
        assert!(measured(&[0], 1000, 21).cost() > relay);
    }

    // spec: MRLY#measured-quality
    #[test]
    fn one_delay_far_from_the_others_changes_nothing() {
        let steady = measured(&[20, 20, 20], 0, 0).cost();
        assert_eq!(measured(&[20, 20, 5000], 0, 0).cost(), steady);
        assert_eq!(measured(&[20, 20, 5000, 20], 0, 0).cost(), steady);
        assert!(measured(&[20, 20, 500, 500, 500], 0, 0).cost() > steady);
    }

    #[test]
    fn a_few_packets_say_nothing_of_the_loss() {
        let mut quality = measured(&[0], 1000, 20);
        let before = quality.cost();
        let few = Packets {
            sent: 1050,
            lost: 60,
        };
        quality.measure(1, Duration::ZERO, few);
        assert_eq!(quality.cost(), before);
        // They count once there are enough with them.
        let more = Packets {
            sent: 1100,
            lost: 60,
        };
        quality.measure(1, Duration::ZERO, more);
        assert!(quality.cost() > before);
        // Another connection counts from nothing again.
        let before = quality.cost();
        let clean = Packets { sent: 100, lost: 0 };
        quality.measure(2, Duration::ZERO, clean);
        assert!(quality.cost() < before);
    }

    #[test]
    fn packets_sent_to_find_how_large_one_can_be_are_not_loss() {
        let mut stats = noq::PathStats::default();
        stats.sent_packets = 120;
        stats.lost_packets = 9;
        stats.sent_plpmtud_probes = 20;
        stats.lost_plpmtud_probes = 9;
        assert_eq!(Packets::of(&stats), Packets { sent: 100, lost: 0 });
    }
}
