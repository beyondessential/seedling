//! One reconciliation's worth of the chains: recording where each hostname has
//! got to, and starting what is due.

use std::{collections::BTreeMap, sync::Arc};

use super::{
    ChainState, Coordinator,
    faults::{self, Standing},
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
        let mut standings = BTreeMap::new();
        let mut due = Vec::new();
        for hostname in state.hostnames() {
            let st = state::compute_state(&state.snapshot, hostname);
            let Decision::Chain(c) = &st.decision else {
                continue;
            };
            let row = recorded(&state, hostname);
            if let Some(change) = upkeep_for(&state.snapshot, &st, c, row) {
                upkeep.push((hostname.to_owned(), row.cloned(), change));
            }
            standings.insert(hostname.to_owned(), standing(&state.snapshot, &st, c));
            if c.act == ChainAct::Issue {
                due.push(hostname.to_owned());
            }
        }

        let written = self.db.call(move |db| {
            faults::sync(db, &standings)?;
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
        Cycle::Idle { .. } => {
            let row = row?;
            let serving = c.replacing();
            let (renewal_point, _) = c.renewal?;
            let first = *c.strategies.first()?;
            // spec: CHAIN#cycles
            // A start left behind by the renewal point would pass for that of a
            // cycle that has begun, once its time came.
            if row.row.identity == serving {
                let stale = !row.row.begun(now)
                    && (row.row.strategy, row.row.since) != (first, renewal_point);
                return stale.then_some(Upkeep::Record {
                    identity: serving,
                    strategy: first,
                    since: renewal_point,
                });
            }
            // spec: TCAN#collection
            // The order goes on being asked about, for the cycle that starts
            // when what arrived ahead of it is due.
            if order_open {
                return Some(Upkeep::Record {
                    identity: serving,
                    strategy: first,
                    since: renewal_point,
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

/// What a decision says of the hostname's `cert_issue_failed` fault.
// spec: FLT#certificate-faults
fn standing(snap: &Snapshot, st: &HostnameState<'_>, c: &ChainDecision) -> Standing {
    let hostname = &st.hostname;
    Standing {
        needed: c
            .strategies
            .iter()
            .any(|s| matches!(s, Strategy::Acme | Strategy::Tailscale)),
        issued: matches!(c.cycle, Cycle::Idle { .. }) && issued_since_the_last_failure(snap, st, c),
        obtained: obtained(snap.now, st, c).map(|(earliest, _)| earliest),
        covered: matches!(c.dns, DnsCover::Provider(_)),
        held: if c.strategies == [Strategy::Acme] && c.dns == DnsCover::None {
            Some(faults::no_zone(hostname))
        } else if c.act == ChainAct::NoContactEmail {
            Some(faults::no_contact_email(hostname))
        } else {
            None
        },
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
fn issued_since_the_last_failure(
    snap: &Snapshot,
    st: &HostnameState<'_>,
    c: &ChainDecision,
) -> bool {
    let failed = snap
        .finished_attempts(&st.hostname)
        .next()
        .filter(|a| a.outcome == AttemptOutcome::Failure)
        .map(|a| a.started_at);
    match (obtained(snap.now, st, c), failed) {
        (Some((_, latest)), Some(failed)) => latest > failed,
        (Some(_), None) => true,
        (None, _) => false,
    }
}
