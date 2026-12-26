//! What the runtime is told of as it happens.

use grove::trust::EntryState;
use seedling_core::runtime::mesh::control::{
    Blocked, Conditions, Standing, WATCH_FOR, WatchParams, Watched,
};
use sha2::{Digest, Sha256};
use tokio::time::{Instant, sleep_until};

use super::{Live, Process, State};
use crate::{forms, store::StoreError};

/// How many reports to hand over at once.
const REPORTS: usize = 100;

impl Process {
    /// Forget what the runtime has recorded, and wait until there is something
    /// it hasn't seen.
    // spec: MPRC#reports
    pub(super) async fn watch(&self, params: WatchParams) -> Result<Watched, StoreError> {
        if let (Some(taken), State::Running(live)) = (params.taken, self.state()) {
            live.store.store.take_reports(taken)?;
        }
        let until = Instant::now() + WATCH_FOR;
        let mut stirred = self.stirred.subscribe();
        loop {
            stirred.borrow_and_update();
            let watched = self.watched()?;
            if params.seen != Some(watched.seen) || Instant::now() >= until {
                return Ok(watched);
            }
            tokio::select! {
                _ = stirred.changed() => {}
                () = sleep_until(until) => {}
            }
        }
    }

    fn watched(&self) -> Result<Watched, StoreError> {
        let mut watched = Watched {
            seen: 0,
            standing: Standing::Waiting,
            conditions: Conditions::default(),
            series: 0,
            reports: Vec::new(),
        };
        match self.state() {
            State::Waiting => {}
            State::Unreadable(fault) => {
                watched.standing = Standing::Unreadable {
                    file: fault.file,
                    problem: fault.problem,
                };
            }
            State::Running(live) => {
                watched.standing = Standing::Running;
                watched.conditions = self.conditions(&live);
                watched.series = live.store.store.report_series()?;
                watched.reports = live.store.store.reports(REPORTS)?;
            }
        }
        // It stands for what is said, so that a later process says something
        // new only where there is something new to say.
        let said = serde_json::to_vec(&watched).unwrap_or_default();
        watched.seen = Sha256::digest(said)
            .first_chunk()
            .map_or(0, |first| u64::from_be_bytes(*first));
        Ok(watched)
    }

    // spec: FLT#mesh-faults
    fn conditions(&self, live: &Live) -> Conditions {
        let node = &live.node;
        let mut conditions = Conditions {
            shared: self
                .shared(live)
                .into_iter()
                .map(|shared| forms::summary(node, shared))
                .collect(),
            ..Conditions::default()
        };
        for held in node.entries() {
            let into = match held.state {
                EntryState::Pending => &mut conditions.pending,
                EntryState::AgainstSelf => &mut conditions.distrusted,
                EntryState::Applied | EntryState::Dismissed | EntryState::Disregarded => continue,
            };
            into.push(forms::statement(node, &held));
        }
        conditions.blocked = self
            .blocked
            .borrow()
            .iter()
            .map(|(peer, address)| Blocked {
                node: forms::summary(node, *peer),
                address: address.to_string(),
            })
            .collect();
        conditions
    }
}
