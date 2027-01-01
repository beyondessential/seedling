//! What the runtime is told of as it happens.

use std::collections::BTreeSet;

use grove::node::{HeldRemoval, RemovalState};
use seedling_core::runtime::mesh::control::{
    Blocked, Conditions, Standing, WATCH_FOR, WatchParams, Watched,
};
use sha2::{Digest, Sha256};
use tokio::time::{Instant, sleep_until};
use tracing::warn;

use super::{Live, Process, State};
use crate::{
    files::Fault,
    forms,
    listing::{self, Long, ROOM, shares},
    store::StoreError,
};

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
        // One that fails is told of again.
        if let Some(taken) = params.discards_taken
            && let Err(error) = self.log.take_discards(taken).await
        {
            warn!("cannot forget what the connection log discarded: {error}");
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
            discards: None,
        };
        match self.state() {
            State::Waiting => {}
            State::Stopped(Fault::Unreadable { file, problem }) => {
                watched.standing = Standing::Unreadable { file, problem };
            }
            State::Stopped(Fault::Unusable { problem }) => {
                watched.standing = Standing::Unusable { problem };
            }
            State::Running(live) => {
                watched.standing = Standing::Running;
                watched.conditions = self.conditions(&live);
                watched.series = live.store.store.report_series()?;
                watched.reports = live.store.store.reports(REPORTS)?;
            }
        }
        // The log is there whether or not the node is.
        // spec: MPRC#connection-log-storage
        let log = self.log.standing().borrow().clone();
        watched.conditions.log_failed = log.problem;
        watched.discards = log.discards;
        // spec: INFRA#mesh-link-endpoint
        watched.conditions.no_device = self.link.problem().borrow().clone();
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
        // Nobody confirms a removal from here.
        let removal = |held: &HeldRemoval| forms::removal(node, held);
        let mut pending = Vec::new();
        for held in node.removals() {
            match held.state {
                RemovalState::Pending => pending.push(held),
                RemovalState::Own => conditions.removed.push(removal(&held)),
                RemovalState::Removed | RemovalState::Dismissed => {}
            }
        }
        listing::by_weight(node, &mut pending, |held| held.node);
        let pending = Long::of(pending, |held| removal(&held));
        let given = node.environments();
        let mixed = match given.values().collect::<BTreeSet<_>>().len() {
            0 | 1 => Vec::new(),
            _ => given.into_keys().collect(),
        };
        let mixed = Long::of(mixed, |of| forms::summary(node, of));
        conditions.refused = self.refused_links(live);
        conditions.untrusted = self.untrusted_links(live);
        let blocked = self.blocked.lock().unwrap().clone();
        let mut blocked: Vec<_> = blocked.into_iter().collect();
        listing::by_weight(node, &mut blocked, |(peer, _)| *peer);
        let blocked = Long::of(blocked, |(peer, address)| Blocked {
            node: forms::summary(node, peer),
            address: address.to_string(),
        });
        // A peer can make these long. The rest of the room is for what comes of
        // what this host is set to do, and for the reports.
        // spec: MPRC#reports
        let [for_pending, for_mixed, for_blocked] =
            shares(ROOM / 2, [pending.size, mixed.size, blocked.size]);
        let pending = pending.within(for_pending);
        (conditions.pending, conditions.pending_unlisted) = (pending.listed, pending.unlisted);
        let mixed = mixed.within(for_mixed);
        (conditions.mixed, conditions.mixed_unlisted) = (mixed.listed, mixed.unlisted);
        let blocked = blocked.within(for_blocked);
        (conditions.blocked, conditions.blocked_unlisted) = (blocked.listed, blocked.unlisted);
        conditions
    }
}
