//! How fast a connection sends.
//!
//! This is `noq`'s BBR, which works out how fast a link is from what gets
//! through, and so does better than anything that slows down for each packet
//! lost. That of `noq` 1.7.0 gets two things wrong, which are put right here:
//!
//! - What a connection sends while it has little to say is no measure of its
//!   link, and BBR is meant to leave it out. `noq` forgets that there was little
//!   to say on every other acknowledgement, so a connection that carries only
//!   keep-alives for a while takes its link to be thousands of times slower than
//!   it is, and one inside another can stay that slow. It has to be told of each
//!   such acknowledgement again.
//! - Packets are numbered from 0 at each of the three stages of a handshake, and
//!   `noq` doesn't tell them apart. It can take an acknowledgement of one for
//!   that of another sent a moment ago, and then has the round trip as far too
//!   short, and sends far too little, for the first 10 seconds. It has to be
//!   given numbers that are all different.

use std::{
    any::Any,
    sync::Arc,
    time::{Duration, Instant},
};

use noq::congestion::{Bbr3Config, Controller, ControllerFactory, ControllerMetrics};
use noq_proto::RttEstimator;

#[derive(Debug)]
pub struct Pacing(pub Arc<Bbr3Config>, pub Policy);

impl ControllerFactory for Pacing {
    fn build(self: Arc<Self>, now: Instant, current_mtu: u16) -> Box<dyn Controller> {
        Box::new(Paced {
            bbr: self.0.clone().build(now, current_mtu),
            early: Vec::new(),
            given: 0,
            mtu: current_mtu.into(), policy: self.1, rate: 0.0, nth: 0,
        })
    }
}

/// The packets of a handshake have numbers below this.
const EARLY: u64 = 256;

/// A packet that could be of any stage of a handshake.
#[derive(Clone, Copy, Debug)]
struct Early {
    pn: u64,
    sent: Instant,
    /// The number that it is given here.
    as_number: u64,
}

#[derive(Debug)]
struct Paced {
    bbr: Box<dyn Controller>,
    /// Those with no word of them yet.
    early: Vec<Early>,
    /// How many have been given numbers.
    given: u64,
    mtu: u64, policy: Policy, rate: f64, nth: u64,
}

impl Paced {
    /// The number for a packet that has just been sent.
    fn sent(&mut self, pn: u64, sent: Instant) -> u64 {
        if pn >= EARLY {
            return later(pn);
        }
        let as_number = self.given;
        self.given += 1;
        self.early.push(Early {
            pn,
            sent,
            as_number,
        });
        as_number
    }

    /// The number of a packet that there is word of, sent when it says where
    /// that is known.
    fn number(&mut self, pn: u64, sent: Option<Instant>) -> u64 {
        if pn >= EARLY {
            return later(pn);
        }
        let is_it = |early: &Early| early.pn == pn && sent.is_none_or(|sent| early.sent == sent);
        let found = self.early.iter().position(is_it);
        // One that isn't known counts only towards how much has arrived.
        found.map_or(u64::MAX, |at| self.early.remove(at).as_number)
    }
}

/// Later than any number given to an early packet, of which each stage has
/// `EARLY` at most.
fn later(pn: u64) -> u64 {
    pn + 3 * EARLY
}

impl Controller for Paced {
    fn on_sent(&mut self, now: Instant, bytes: u64, largest_pn: u64) {
        self.bbr.on_sent(now, bytes, largest_pn);
    }

    fn on_packet_sent(&mut self, now: Instant, bytes: u16, pn: u64) {
        let number = self.sent(pn, now);
        self.bbr.on_packet_sent(now, bytes, number);
    }

    fn on_cwnd_limited(&mut self) {
        self.bbr.on_cwnd_limited();
    }

    fn on_ack(
        &mut self,
        now: Instant,
        sent: Instant,
        bytes: u64,
        pn: u64,
        app_limited: bool,
        rtt: &RttEstimator,
    ) {
        self.rate -= self.rate / WINDOW;
        let number = self.number(pn, Some(sent));
        (self.bbr).on_ack(now, sent, bytes, number, app_limited, rtt);
    }

    fn on_end_acks(
        &mut self,
        now: Instant,
        in_flight: u64,
        app_limited: bool,
        largest_packet_num_acked: Option<u64>,
    ) {
        let app_limited = app_limited || self.bbr.window() <= 4 * self.mtu;
        let times = if app_limited { 2 } else { 1 };
        for _ in 0..times {
            (self.bbr).on_end_acks(now, in_flight, app_limited, largest_packet_num_acked);
        }
    }

    fn on_congestion_event(
        &mut self,
        now: Instant,
        sent: Instant,
        is_persistent_congestion: bool,
        is_ecn: bool,
        lost_bytes: u64,
        largest_lost_pn: u64,
    ) {
        let number = self.number(largest_lost_pn, Some(sent));
        self.bbr.on_congestion_event(
            now,
            sent,
            is_persistent_congestion,
            is_ecn,
            lost_bytes,
            number,
        );
    }

    fn on_packet_lost(&mut self, lost_bytes: u16, pn: u64, now: Instant) {
        let number = self.number(pn, None);
        self.rate += (1.0 - self.rate) / WINDOW;
        self.nth += 1;
        let tells = match self.policy {
            Policy::All => true,
            Policy::OneIn(n) => self.nth % n == 0,
            Policy::Over(limit) => self.rate > limit,
        };
        if !tells { return; }
        self.bbr.on_packet_lost(lost_bytes, number, now);
    }

    fn on_spurious_congestion_event(&mut self) {
        self.bbr.on_spurious_congestion_event();
    }

    fn on_mtu_update(&mut self, new_mtu: u16) {
        self.mtu = new_mtu.into();
        self.bbr.on_mtu_update(new_mtu);
    }

    fn on_ack_frequency_update(&mut self, threshold: u64, max_ack_delay: Duration) {
        self.bbr.on_ack_frequency_update(threshold, max_ack_delay);
    }

    fn window(&self) -> u64 {
        self.bbr.window()
    }

    fn metrics(&self) -> ControllerMetrics {
        self.bbr.metrics()
    }

    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(Self {
            bbr: self.bbr.clone_box(),
            early: self.early.clone(),
            given: self.given, mtu: self.mtu, policy: self.policy, rate: self.rate, nth: self.nth,
        })
    }

    fn initial_window(&self) -> u64 {
        self.bbr.initial_window()
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}

/// Over about how many packets the share lost is measured.
const WINDOW: f64 = 64.0;
#[derive(Clone, Copy, Debug)]
pub enum Policy { All, OneIn(u64), Over(f64) }
