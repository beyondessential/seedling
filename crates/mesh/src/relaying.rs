//! How much this host has carried between other nodes over the last day.
//!
//! What passes is counted in memory and saved every few minutes, since saving
//! each packet as it passes would be a write for each.

use std::{
    collections::BTreeMap,
    ops::RangeInclusive,
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use grove::id::NodeId;
use tracing::{error, info};

use crate::store::{Store, StoreError};

/// Two nodes, in order of their IDs.
pub type Pair = [NodeId; 2];

/// How often to save, with time to spare for the saving.
// spec: MPRC#relayed-amounts
pub const SAVE_EVERY: Duration = Duration::from_secs(4 * 60);

/// How finely the time that something was carried at is kept.
const STEP: Duration = Duration::from_secs(10 * 60);

/// How far back to look.
// spec: MRLY#relay-activity
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// The step that a time falls in, by when it began.
fn step_of(now: SystemTime) -> SystemTime {
    let since = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let into = Duration::from_secs(since.as_secs() % STEP.as_secs());
    UNIX_EPOCH + Duration::from_secs(since.as_secs()) - into
}

/// The steps within the last day. One that is yet to come was counted before
/// the clock was put back, and is let be where that was by little.
// spec: MPRC#relayed-amounts
fn last_day(now: SystemTime) -> RangeInclusive<SystemTime> {
    now.checked_sub(DAY).unwrap_or(UNIX_EPOCH)..=now + STEP
}

#[derive(Default)]
pub struct Relayed(Mutex<Counted>);

#[derive(Default)]
struct Counted {
    unsaved: BTreeMap<(SystemTime, Pair), u64>,
    /// Whether the last save failed.
    failing: bool,
}

impl Relayed {
    /// Count what a node has carried since it was last asked.
    pub fn count(&self, carried: BTreeMap<Pair, u64>, now: SystemTime) {
        let unsaved = &mut self.0.lock().unwrap().unsaved;
        for (pair, bytes) in carried {
            *unsaved.entry((step_of(now), pair)).or_default() += bytes;
        }
    }

    /// Save what has been counted, or hold on to it for the next time.
    // spec: MPRC#relayed-amounts
    pub fn save(&self, store: &Store, now: SystemTime) {
        let mut counted = self.0.lock().unwrap();
        let days = last_day(now);
        counted.unsaved.retain(|(at, _), _| days.contains(at));
        match store.add_relayed(&counted.unsaved, &days) {
            Ok(()) => {
                counted.unsaved.clear();
                if std::mem::take(&mut counted.failing) {
                    info!("how much this host relays is saved again");
                }
            }
            Err(error) if !counted.failing => {
                counted.failing = true;
                error!("cannot save how much this host relays, and will try again: {error}");
            }
            Err(_) => {}
        }
    }

    /// How many bytes were carried for each pair over the last day.
    // spec: MSHM#listing-what-is-relayed
    pub fn over_a_day(
        &self,
        store: &Store,
        now: SystemTime,
    ) -> Result<BTreeMap<Pair, u64>, StoreError> {
        // Held throughout, so that what is being saved is counted once.
        let counted = self.0.lock().unwrap();
        let days = last_day(now);
        let mut sums = store.relayed(&days)?;
        for ((at, pair), bytes) in &counted.unsaved {
            if days.contains(at) {
                *sums.entry(*pair).or_default() += bytes;
            }
        }
        Ok(sums)
    }
}

#[cfg(test)]
mod tests;
