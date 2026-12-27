//! One reconciliation's worth of the chains: recording where each hostname has
//! got to, and starting what is due.

use std::{collections::BTreeMap, sync::Arc};

use super::{
    ChainState, Coordinator,
    faults::{self, IssueFaults},
};
use crate::runtime::{
    db::Db,
    tls::{
        AttemptOutcome, TlsChainRow,
        chain::{self, Cycle, Identity, Strategy},
        state::{
            self, ChainAct, ChainDecision, Decision, DnsCover, HostnameState, Obstacle,
            ServingSource, Snapshot,
        },
        store,
    },
};

/// How much earlier than its issuance a public CA dates a certificate, at most.
const BACKDATING_SECS: i64 = 3600;

/// A change to what is recorded for a hostname that its decision calls for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Upkeep {
    /// Canopy is no longer in the chain, so its open order goes.
    // spec: CHAIN#fall-through
    DiscardOrder,
    /// The cycle is at this position, which the row does not say.
    // spec: CHAIN#cycles
    Record {
        identity: Identity,
        strategy: Strategy,
        since: i64,
    },
    /// The cycle the row recorded is over.
    Forget,
    /// Nothing else will take the operator's queued retry, so its cycle starts
    /// here.
    // spec: TLS#retry-blocks-and-retries
    StartRetry {
        replacing: Identity,
        first: Strategy,
        now: i64,
    },
}

impl Coordinator {
    /// Act on the decision for every managed hostname.
    ///
    /// Issuances run in the background, one at a time, and at most one for each
    /// hostname. Does nothing when the decisions cannot be made.
    // spec: TLS#issuance
    pub fn drive(self: &Arc<Self>) {
        let Some(state) = self.chain_state() else {
            return;
        };
        let mut upkeep = Vec::new();
        let mut held = IssueFaults::default();
        let mut due = Vec::new();
        let mut waiting = BTreeMap::new();
        for hostname in state.hostnames() {
            let st = state::compute_state(&state.snapshot, hostname);
            let Decision::Chain(c) = &st.decision else {
                continue;
            };
            let row = recorded(&state, hostname);
            if let Some(change) = upkeep_for(&state.snapshot, &st, c, row) {
                upkeep.push((hostname.to_owned(), row.cloned(), change));
            }
            note_faults(&mut held, state.snapshot.now, &st, c);
            match c.act {
                ChainAct::Issue => due.push(hostname.to_owned()),
                ChainAct::Undetermined => {
                    if let Some(requested_at) = st.force_retry_at {
                        waiting.insert(hostname.to_owned(), requested_at);
                    }
                }
                _ => {}
            }
        }
        // spec: TLS#dns-providers
        if self.asks_for_a_read(&state.snapshot, waiting) {
            self.read_zones_soon();
        }

        let written = self.db.call(move |db| {
            faults::sync(db, &held)?;
            let mut written = false;
            for (hostname, seen, change) in upkeep {
                written |= apply(db, &hostname, seen.as_ref(), change)?;
            }
            Ok::<_, rusqlite::Error>(written)
        });
        match written {
            Ok(true) => self.forget_chain_state(),
            Ok(false) => {}
            Err(e) => {
                tracing::error!(error = %e, "cannot record where the hostnames' chains have got to");
            }
        }
        for hostname in due {
            self.start_issuance(&hostname);
        }
    }
}

impl Coordinator {
    /// Whether any of `waiting`, the operator retries waiting to learn whether a
    /// provider covers their hostname and when each was requested, has yet to
    /// have the zones read for it.
    ///
    /// A retry stays queued until the cover is known, so it asks once: a read
    /// that fails is repeated by the reader, at its own pace.
    // spec: TLS#dns-providers
    fn asks_for_a_read(&self, snap: &Snapshot, waiting: BTreeMap<String, i64>) -> bool {
        let mut read_for = self.zones_read_for.lock();
        read_for.retain(|hostname, requested_at| {
            snap.force_retries
                .iter()
                .any(|r| r.hostname == *hostname && r.requested_at == *requested_at)
        });
        let mut asks = false;
        for (hostname, requested_at) in waiting {
            asks |= read_for.insert(hostname, requested_at).is_none();
        }
        asks
    }
}

fn recorded<'a>(state: &'a ChainState, hostname: &str) -> Option<&'a TlsChainRow> {
    state
        .snapshot
        .chain_rows
        .iter()
        .find(|r| r.hostname == hostname)
}

/// What the row recorded for a hostname has to become for the decision made
/// from it to be made again after a restart.
fn upkeep_for(
    snap: &Snapshot,
    st: &HostnameState<'_>,
    c: &ChainDecision,
    row: Option<&TlsChainRow>,
) -> Option<Upkeep> {
    let now = snap.now;
    let order_open = row.is_some_and(|r| r.row.open_order_since.is_some());
    if order_open && !c.strategies.contains(&Strategy::Canopy) {
        return Some(Upkeep::DiscardOrder);
    }
    match &c.cycle {
        Cycle::Running(running) => {
            if st.force_retry_at.is_some() && !taken_elsewhere(c, running) {
                return Some(Upkeep::StartRetry {
                    replacing: running.identity,
                    first: running.responsible,
                    now,
                });
            }
            let at = chain::Row {
                identity: running.identity,
                strategy: running.responsible,
                since: running.since,
                open_order_since: None,
                retry_not_before: None,
            };
            let recorded = row.is_some_and(|r| {
                (r.row.identity, r.row.strategy, r.row.since)
                    == (at.identity, at.strategy, at.since)
            });
            // A cycle with nothing to replace has no clock and no position
            // beyond what Canopy answered, which is recorded with the answer. A
            // retry not yet taken is not a position the cycle has reached.
            if running.identity.is_none() || recorded || st.force_retry_at.is_some() {
                return None;
            }
            Some(Upkeep::Record {
                identity: at.identity,
                strategy: at.strategy,
                since: at.since,
            })
        }
        Cycle::Idle { next_cycle_at, .. } => {
            let row = row?;
            let serving = c.replacing();
            if c.serving.is_none() || row.row.identity == serving {
                return None;
            }
            // spec: TCAN#collection
            // The order goes on being asked about, for the cycle that starts
            // when what arrived ahead of it is due.
            if order_open {
                return Some(Upkeep::Record {
                    identity: serving,
                    strategy: *c.strategies.first()?,
                    since: *next_cycle_at,
                });
            }
            let waiting = row.row.retry_not_before.is_some_and(|until| until > now);
            (!waiting && !row.csr_rejected).then_some(Upkeep::Forget)
        }
    }
}

/// Whether a queued retry is consumed by whoever acts on this decision: the
/// issuance it starts, or the next question put to Canopy.
fn taken_elsewhere(c: &ChainDecision, running: &chain::Running) -> bool {
    match c.act {
        ChainAct::Issue
        | ChainAct::AskCanopy
        | ChainAct::Debounced { .. }
        | ChainAct::Blocked { .. } => true,
        // spec: TLS#dns-providers
        // Waiting to learn whether a provider covers the hostname, which the
        // retry has asked to be read again. One that has a certificate to
        // replace starts its cycle meanwhile, since the clock runs on it.
        ChainAct::Undetermined => running.identity.is_none(),
        ChainAct::Wait | ChainAct::NoContactEmail | ChainAct::CannotAsk(_) => c.collect_canopy,
    }
}

/// Make a change, unless the row is no longer the one the decision was made
/// from: an answer from Canopy recorded meanwhile is where the hostname stands.
fn apply(
    db: &Db,
    hostname: &str,
    seen: Option<&TlsChainRow>,
    change: Upkeep,
) -> rusqlite::Result<bool> {
    db.atomically(|db| {
        if store::get_chain_row(db, hostname)?.map(|r| r.row) != seen.map(|r| r.row.clone()) {
            return Ok(true);
        }
        match change {
            Upkeep::DiscardOrder => {
                store::discard_canopy_order(db, hostname)?;
            }
            Upkeep::Record {
                identity,
                strategy,
                since,
            } => store::record_position(db, hostname, identity, strategy, since)?,
            Upkeep::Forget => {
                store::clear_chain_row(db, hostname)?;
            }
            Upkeep::StartRetry {
                replacing,
                first,
                now,
            } => {
                store::start_cycle_for_force_retry(db, hostname, replacing, first, now)?;
            }
        }
        Ok(true)
    })
}

/// Note what a decision says of the hostname's `cert_issue_failed` fault.
// spec: FLT#certificate-faults
fn note_faults(held: &mut IssueFaults, now: i64, st: &HostnameState<'_>, c: &ChainDecision) {
    let hostname = &st.hostname;
    if c.strategies
        .iter()
        .any(|s| matches!(s, Strategy::Acme | Strategy::Tailscale))
    {
        held.needing.insert(hostname.clone());
    }
    if matches!(c.cycle, Cycle::Idle { .. }) && issued_since_the_last_failure(now, st, c) {
        held.issued.insert(hostname.clone());
    }
    if let Some((earliest, _)) = obtained(now, st, c) {
        held.obtained.insert(hostname.clone(), earliest);
    }
    if matches!(c.dns, DnsCover::Provider(_)) {
        held.covered.insert(hostname.clone());
    }
    if c.strategies == [Strategy::Acme] && c.dns == DnsCover::None {
        held.held
            .insert(hostname.clone(), faults::no_zone(hostname));
    } else if c.act == ChainAct::NoContactEmail {
        held.held
            .insert(hostname.clone(), faults::no_contact_email(hostname));
    }
}

/// The earliest and the latest the certificate serving the hostname can have
/// been obtained, whichever strategy it came by.
fn obtained(now: i64, st: &HostnameState<'_>, c: &ChainDecision) -> Option<(i64, i64)> {
    match (c.serving, st.active_cert, &c.proxy) {
        (Some(ServingSource::Store { .. }), Some(cert), _) => {
            Some((cert.created_at, cert.created_at))
        }
        (Some(ServingSource::Proxy), _, Some(state::ProxyHolding::Holds(cert))) => cert
            .not_before
            .map(|at| (at, (at + BACKDATING_SECS).min(now))),
        _ => None,
    }
}

/// Whether the certificate serving the hostname came after its latest failed
/// attempt.
fn issued_since_the_last_failure(now: i64, st: &HostnameState<'_>, c: &ChainDecision) -> bool {
    let failed = st
        .last_attempt
        .filter(|a| a.outcome == AttemptOutcome::Failure)
        .map(|a| a.started_at);
    match (obtained(now, st, c), failed) {
        (Some((_, latest)), Some(failed)) => latest > failed,
        (Some(_), None) => true,
        (None, _) => false,
    }
}
