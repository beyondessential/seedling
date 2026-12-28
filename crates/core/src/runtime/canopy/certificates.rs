//! Certificates from Canopy, driven by the report tick.
//!
//! Canopy answers a first request as pending and delivers the chain when asked
//! again, so the runtime asks on the cadence it already reports on. Each tick:
//!
//! 1. revoked certificates and condemned keys, learnt from the held-certificate
//!    list in the report's answer, are replaced;
//! 2. every hostname whose decision says Canopy is to be asked is asked.
//!
//! The faults for Canopy trouble are brought into line with what is now so on
//! every tick, whether or not a report got through: see [`sync_all_faults`].
//!
//! The decision is [`crate::runtime::tls::state::compute_state`]'s alone: this
//! module acts on it and never makes a decision of its own about which strategy
//! is responsible.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use bestool_canopy::schema::Entitlements;
use tokio_util::sync::CancellationToken;

use crate::{
    oi::state::OiState,
    runtime::{
        canopy::{
            budget::Budget,
            link::{self, Session},
            store as canopy_store,
        },
        faults::{self, FaultKey, FaultMeta, FaultScope},
        tls::{
            AttemptOutcome, AttemptTrigger,
            canopy::{self, Ask, CanopyRelay, CertificateRelay, Engine},
            chain::{self, Identity, Strategy},
            site,
            state::{
                self, AUTO_RETRY_DEBOUNCE_SECS, CanopyStanding, ChainAct, ChainDecision, Decision,
                HostnameState, ManagedIngress, Obstacle, Snapshot,
            },
            store,
        },
    },
};

/// The fault kind for a Canopy certificate that cannot be had.
// spec: TCAN#faults
pub const FAULT_KIND: &str = "canopy_certificate_failed";

/// What one tick's certificate work did.
pub struct Tick {
    /// The ingresses the tick decided for.
    managed: Vec<ManagedIngress>,
    /// The state as it was read for the tick.
    snapshot: Snapshot,
    /// Whether anything a decision rests on was written.
    wrote: bool,
}

/// Run one tick's worth of certificate work, drawing on the tick's `budget`.
///
/// `None` when there was nothing to do, or when the state could not be read.
pub(crate) async fn run(
    state: &Arc<OiState>,
    session: &Session,
    names: &Entitlements,
    budget: &mut Budget,
) -> Option<Tick> {
    // Before anything is read: on an install Canopy plays no part in, the rest
    // of this walks the proxy's cache and loads every certificate row for a
    // tick that can only decide to do nothing. The fault sync asks the same
    // narrow question for the same reason, and three small queries twice a
    // minute is what that costs.
    if !canopy_is_in_play(state) {
        return None;
    }
    let managed = managed(state)?;
    let engine = Engine::new(
        state.db.clone(),
        Arc::clone(&state.cipher),
        CanopyRelay::new(session.clone()),
    );

    // One reading for both phases, and the hostnames the first wrote for are
    // left out of the second: a decision made from this reading would not know
    // the revocation had passed the hostname on, and asking again would put it
    // back on Canopy and overwrite the reason. They are asked on the next tick,
    // which decides from what the revocation recorded.
    let snapshot = snapshot(state, &managed)?;
    let asked_before = budget.asked;
    let replaced = replace_condemned(state, &engine, &managed, &snapshot, names, budget).await;
    ask_canopy(state, &engine, &managed, &snapshot, &replaced, budget).await;

    let wrote = !replaced.is_empty() || budget.asked > asked_before;
    if wrote {
        // The decisions have moved on, and the gate and the proxy's renewal
        // points are answered from a reading of them: a revocation is exactly
        // where the gate's answer flips, so it must not be answered from before
        // it for the rest of the window.
        state.tls_coordinator.forget_chain_state();
    }
    Some(Tick {
        managed,
        snapshot,
        wrote,
    })
}

/// Bring the Canopy faults into line after a tick's certificate work.
///
/// Reuses the tick's own reading where it wrote nothing. Where it wrote, what
/// it wrote is what the faults describe, so the rows are read again — but only
/// the rows: a tick writes to the database alone, and the facts around them
/// (whether the host is enrolled, which apps declare what, what the proxy holds in
/// its cache) are not changed by it, so the reading of those is kept rather
/// than walking the proxy's cache a second time in the same minute.
pub fn sync_faults_after(state: &Arc<OiState>, tick: Option<Tick>) {
    let Some(tick) = tick else {
        return sync_all_faults(state);
    };
    if !tick.wrote {
        return sync_faults(state, &tick.managed, &tick.snapshot);
    }
    let env = tick.snapshot.env.clone();
    match state.db.call(move |db| Snapshot::load(db, env)) {
        Ok(snapshot) => sync_faults(state, &tick.managed, &snapshot),
        Err(e) => {
            tracing::error!(error = %e, "canopy certificates: cannot read the TLS state the faults describe");
        }
    }
}

/// Bring the Canopy faults into line with the hostnames' conditions now.
///
/// Run on every report tick, including ticks that reach no one: see the caller.
pub fn sync_all_faults(state: &Arc<OiState>) {
    if !canopy_is_in_play(state) {
        return;
    }
    let Some(managed) = managed(state) else {
        return;
    };
    let Some(snapshot) = snapshot(state, &managed) else {
        return;
    };
    sync_faults(state, &managed, &snapshot);
}

/// Every ingress and site ingress declaring a managed hostname, or `None` when
/// they cannot be read.
fn managed(state: &Arc<OiState>) -> Option<Vec<ManagedIngress>> {
    state
        .managed_ingresses()
        .inspect_err(|e| {
            tracing::error!(error = %e, "canopy certificates: cannot read what declares the hostnames");
        })
        .ok()
}

/// Whether Canopy has anything to do with this instance's certificates.
///
/// Asked before the whole chain machinery runs, every minute, on an install
/// where Canopy may play no part at all: no app declaring a type, no site
/// ingress, no policy naming it, and no fault of its left to clear. One narrow
/// question, so the
/// common case costs that rather than a reading of the world.
///
/// Errs towards doing the work: a question that could not be answered is not an
/// answer of no, and a fault left filed would misdescribe the hostname for as
/// long as it went unasked.
fn canopy_is_in_play(state: &Arc<OiState>) -> bool {
    state.db.call(|db| {
        let typed_app = match canopy_store::list_apps(db) {
            Ok(apps) => !apps.is_empty(),
            Err(e) => {
                tracing::warn!(error = %e, "canopy certificates: cannot read the apps' types");
                return true;
            }
        };
        let pinned = match store::any_canopy_pin(db) {
            Ok(any) => any,
            Err(e) => {
                tracing::warn!(error = %e, "canopy certificates: cannot read the pins");
                return true;
            }
        };
        // spec: TCAN#applicability-and-availability
        let site_ingress = match site::list(db) {
            Ok(sites) => sites.iter().any(|s| s.declares() && !s.tailnet),
            Err(e) => {
                tracing::warn!(error = %e, "canopy certificates: cannot read the site ingresses");
                return true;
            }
        };
        let filed = match faults::any_active_fault_of_kind(db, FAULT_KIND) {
            Ok(filed) => filed,
            Err(e) => {
                tracing::warn!(error = %e, "canopy certificates: cannot read the faults");
                return true;
            }
        };
        typed_app || pinned || site_ingress || filed
    })
}

/// Load a snapshot with the facts the chain depends on.
fn snapshot(state: &Arc<OiState>, managed: &[ManagedIngress]) -> Option<Snapshot> {
    let env = match state.chain_env(managed) {
        Ok(env) => env,
        Err(e) => {
            tracing::error!(error = %e, "canopy certificates: cannot read the facts a chain depends on");
            return None;
        }
    };
    match state.db.call(move |db| Snapshot::load(db, env)) {
        Ok(snapshot) => Some(snapshot),
        Err(e) => {
            tracing::error!(error = %e, "canopy certificates: cannot read the TLS state");
            None
        }
    }
}

/// What to say to Canopy for a hostname whose decision is `c`, or `None` when
/// Canopy is not to be asked about it.
fn ask_for(hostname: &str, c: &ChainDecision, forced: bool, now: i64) -> Option<Ask> {
    let CanopyStanding::Applies { app_type } = &c.canopy else {
        return None;
    };
    let (replacing, strategy, since, running) = match (&c.cycle, &c.row) {
        (chain::Cycle::Running(running), _) => {
            (running.identity, running.responsible, running.since, true)
        }
        (
            chain::Cycle::Idle {
                open_order: true, ..
            },
            Some(row),
        ) => match c.renewal {
            // spec: TCAN#collection
            // An order open ahead of the cycle it is for, which starts at the
            // renewal point of what serves the hostname meanwhile.
            Some((renewal_point, _)) if row.identity != c.replacing() || !row.begun(now) => {
                (c.replacing(), *c.strategies.first()?, renewal_point, false)
            }
            // spec: CHAIN#cycles
            // Nothing known serves the hostname, or its cycle has begun, so
            // where the order was recorded is where the hostname still stands.
            _ => (row.identity, row.strategy, row.since, false),
        },
        (chain::Cycle::Idle { .. }, _) => return None,
    };
    let trigger = if forced {
        AttemptTrigger::Manual
    } else if replacing.is_none() {
        AttemptTrigger::OnDemand
    } else {
        AttemptTrigger::Renewal
    };
    Some(Ask {
        hostname: hostname.to_owned(),
        app_type: app_type.clone(),
        replacing,
        strategy,
        since,
        chain: c.strategies.clone(),
        canopy_responsible: running && strategy == Strategy::Canopy,
        trigger,
    })
}

// spec: TCAN#revocation
async fn replace_condemned<R: CertificateRelay>(
    state: &Arc<OiState>,
    engine: &Engine<R>,
    managed: &[ManagedIngress],
    snap: &Snapshot,
    names: &Entitlements,
    budget: &mut Budget,
) -> BTreeSet<String> {
    let mut replaced = BTreeSet::new();
    let held = names.certificates.clone();
    let condemned = match state.db.call(move |db| canopy::condemned_by(db, &held)) {
        Ok(condemned) => condemned,
        Err(e) => {
            tracing::error!(error = %e, "canopy certificates: cannot compare held certificates");
            return replaced;
        }
    };
    // Every hostname with a condemned certificate is kept out of the asking that
    // follows, including those this tick has no budget for: asking about one
    // would be asking with the key that was condemned.
    replaced.extend(condemned.iter().map(|c| c.hostname.clone()));
    for c in condemned {
        let st = state::compute_state(snap, &c.hostname);
        let ask = match &st.decision {
            Decision::Chain(chain) => revocation_ask(&c.hostname, chain, snap.now),
            Decision::Undecided => None,
        };
        tracing::warn!(
            hostname = %c.hostname,
            reason = %c.reason,
            "Canopy certificate no longer to be served; replacing its key"
        );
        match ask {
            // Stopping the certificate being served reaches no Canopy, so it is
            // not what the budget bounds, and a revoked certificate must not go
            // on being served because a tick was full. Only the request for the
            // replacement waits, and the open order the revocation records is
            // what carries it to a later tick.
            Some(ask) if budget.spent() => {
                if let Err(e) = engine.revoke(&ask, c.cert_id, c.reason.clone()) {
                    if !matches!(e, canopy::Error::Discarded) {
                        tracing::error!(hostname = %c.hostname, error = %e, "canopy certificates: stopping a revoked certificate failed");
                    }
                } else {
                    tracing::debug!(
                        hostname = %c.hostname,
                        "canopy certificates: the replacement is left to a later tick"
                    );
                }
            }
            Some(ask) => {
                budget.asked += 1;
                if let Err(e) = engine
                    .revoke_and_reorder(ask, c.cert_id, c.reason.clone())
                    .await
                {
                    record_engine_failure(state, engine.registration(), &e);
                }
            }
            // Canopy is not in the hostname's chain: the certificate must still
            // stop being served, and what replaces it is the chain's to obtain.
            None => {
                let (id, hostname, now) = (c.cert_id, c.hostname.clone(), snap.now);
                let cycle = managed
                    .iter()
                    .any(|m| m.hostname == c.hostname)
                    .then_some(&st.decision)
                    .and_then(cycle_for_a_revocation);
                let registration = engine.registration();
                // spec: TCAN#registration-changes
                if let Err(e) = link::write_if_current(&state.db, registration, move |db| {
                    canopy::revoke_outside_the_chain(db, &hostname, id, cycle, now)
                })
                .unwrap_or(Ok(()))
                {
                    tracing::error!(hostname = %c.hostname, error = %e, "canopy certificates: stopping a revoked certificate failed");
                }
            }
        }
    }
    replaced
}

/// The strategy that takes over a hostname whose chain does not hold Canopy when
/// Canopy condemns its certificate, or `None` where a cycle is running already.
// spec: TCAN#revocation
fn cycle_for_a_revocation(decision: &Decision) -> Option<Strategy> {
    match decision {
        Decision::Chain(c) if matches!(c.cycle, chain::Cycle::Idle { .. }) => {
            c.strategies.first().copied()
        }
        Decision::Chain(_) | Decision::Undecided => None,
    }
}

/// What to say to Canopy for a hostname whose certificate it has revoked, or
/// `None` where Canopy is not in its chain.
///
/// A revocation starts a cycle whenever it finds one not already running: the
/// certificate it condemns was the one serving the hostname, so the hostname has
/// something to replace and passes to the next strategy at once. Without this a
/// revocation before the renewal point would record nothing, and the hostname
/// would read as never having had a certificate and stay with Canopy.
// spec: TCAN#revocation
fn revocation_ask(hostname: &str, c: &ChainDecision, now: i64) -> Option<Ask> {
    if !c.strategies.contains(&Strategy::Canopy) {
        return None;
    }
    match &c.cycle {
        chain::Cycle::Running(_) => ask_for(hostname, c, false, now),
        chain::Cycle::Idle { .. } => {
            let CanopyStanding::Applies { app_type } = &c.canopy else {
                return None;
            };
            Some(Ask {
                hostname: hostname.to_owned(),
                app_type: app_type.clone(),
                // The cycle starts now, with the condemned certificate as what
                // is being replaced: `apply_revocation` reads it from the row it
                // is given rather than from here.
                replacing: Identity::NONE,
                strategy: Strategy::Canopy,
                since: now,
                chain: c.strategies.clone(),
                canopy_responsible: true,
                trigger: AttemptTrigger::Renewal,
            })
        }
    }
}

async fn ask_canopy<R: CertificateRelay>(
    state: &Arc<OiState>,
    engine: &Engine<R>,
    managed: &[ManagedIngress],
    snap: &Snapshot,
    skip: &BTreeSet<String>,
    budget: &mut Budget,
) {
    // The reading as it stands, amended in place by an operator retry's write
    // rather than loaded again.
    let mut snap = std::borrow::Cow::Borrowed(snap);
    // Each tick starts after the hostname the last one stopped at, so a few
    // whose orders stay open cannot hold the whole budget: in name order alone,
    // eight slow hostnames at the front would be re-asked every tick and the
    // rest never reached.
    let names: Vec<&str> = {
        let sorted: BTreeSet<&str> = managed.iter().map(|m| m.hostname.as_str()).collect();
        let resume = state.canopy.asked_through();
        let (before, from) = sorted
            .iter()
            .partition::<Vec<&str>, _>(|h| resume.as_deref().is_some_and(|r| **h <= r));
        from.into_iter().chain(before).collect()
    };

    for hostname in names {
        if skip.contains(hostname) {
            // A revocation wrote for this hostname after the reading below was
            // taken, so nothing here knows where it now stands.
            continue;
        }
        if budget.spent() {
            // The rest are asked on the next tick, which starts from here: the
            // decision is made again from what is recorded, so nothing is lost
            // by stopping, and a Canopy that answers slowly cannot make one tick
            // run for the sum of every hostname's wait while the revocations and
            // the faults wait behind it.
            tracing::debug!(
                asked = budget.asked,
                "canopy certificates: the rest of the hostnames are left to the next tick"
            );
            break;
        }
        // What the decision says, taken out of it so that the reading can be
        // amended below without a borrow of it outstanding.
        let (due, retry_queued, start, unforced) = {
            let st = state::compute_state(&snap, hostname);
            let Decision::Chain(c) = &st.decision else {
                continue;
            };
            // spec: TLS#retry-blocks-and-retries
            let due =
                st.retry_block.is_none() && (c.act == ChainAct::AskCanopy || c.collect_canopy);
            (
                due,
                st.force_retry_at.is_some(),
                match &c.cycle {
                    chain::Cycle::Running(running) => Some((running.identity, running.responsible)),
                    chain::Cycle::Idle { .. } => None,
                },
                ask_for(hostname, c, false, snap.now),
            )
        };
        if !due {
            continue;
        }

        // An operator retry is consumed here, in the same write that records
        // the cycle it starts, so a restart cannot lose it.
        let forced = if retry_queued && let Some((replacing, first)) = start {
            let now = snap.now;
            let host = hostname.to_owned();
            match state.db.call(move |db| {
                let queued = store::start_cycle_for_force_retry(db, &host, replacing, first, now)?;
                let row = store::get_chain_row(db, &host)?;
                Ok::<_, rusqlite::Error>((queued, row))
            }) {
                Ok((queued, row)) => {
                    if queued {
                        // The retry has just written the position the cycle
                        // starts from, so the question to Canopy is built from
                        // what stands now and not from the decision made before
                        // it. Only that row changed, so it is all that is read.
                        snap.to_mut().with_cycle_started(hostname, row);
                    }
                    queued
                }
                Err(e) => {
                    tracing::error!(%hostname, error = %e, "canopy certificates: cannot start the cycle an operator retry asked for");
                    continue;
                }
            }
        } else {
            false
        };

        let ask = if forced {
            let st = state::compute_state(&snap, hostname);
            let Decision::Chain(c) = &st.decision else {
                continue;
            };
            ask_for(hostname, c, true, snap.now)
        } else {
            unforced
        };
        let Some(ask) = ask else {
            continue;
        };
        budget.asked += 1;
        state.canopy.set_asked_through(hostname);
        match engine.ask(ask).await {
            Ok(outcome) => tracing::debug!(%hostname, ?outcome, "asked Canopy"),
            Err(e) => record_engine_failure(state, engine.registration(), &e),
        }
    }
}

/// Record a failure that stopped the question being put at all.
///
/// An error here happened before Canopy answered anything, so nothing of the
/// answer path ran: without this the hostname would be asked again every tick
/// with nothing recorded, no cadence and no fault — a condition that may never
/// pass (a key that no longer decrypts) retried for ever and visible only in the
/// log. Recorded where every answer is recorded, so the cadence and the fault
/// follow from it.
///
/// Against the position the engine hands back and never the one the caller
/// asked from: a revocation writes where the hostname now stands before the
/// replacement is asked for, and recording the earlier position would undo it.
// spec: TCAN#faults
fn record_engine_failure(
    state: &Arc<OiState>,
    registration: Option<CancellationToken>,
    failed: &canopy::Failed,
) {
    let canopy::Failed { ask, error } = failed;
    if matches!(error, canopy::Error::Discarded) {
        return;
    }
    let reason = format!("the request to Canopy could not be made: {error}");
    tracing::error!(hostname = %ask.hostname, "{reason}");
    let hostname = ask.hostname.clone();
    let (identity, strategy, since) = (ask.replacing, ask.strategy, ask.since);
    let now = jiff::Timestamp::now().as_second();
    // spec: TCAN#registration-changes
    // Nothing is recorded once the registration the request was to go out
    // under is discarded, which discarded what was recorded under it.
    if let Err(e) = link::write_if_current(&state.db, registration, move |db| {
        let open_order_since = store::get_chain_row(db, &hostname)?
            .filter(|row| row.row.identity == identity)
            .and_then(|row| row.row.open_order_since);
        store::put_chain_row(
            db,
            &hostname,
            &chain::Row {
                identity,
                strategy,
                since,
                // Nothing was learnt about an order already open, so it stays
                // open; a fresh question that could not be put opens none.
                open_order_since,
                retry_not_before: Some(now + AUTO_RETRY_DEBOUNCE_SECS),
            },
            Some(&reason),
        )
    })
    .unwrap_or(Ok(()))
    {
        tracing::error!(hostname = %ask.hostname, error = %e, "canopy certificates: cannot record why the request could not be made");
    }
}

/// Bring the Canopy faults into line with the decisions as they now stand.
///
/// One fault per ingress that declares a hostname Canopy cannot provide a
/// certificate for, keyed by the ingress, so it clears when the ingress no
/// longer needs it and never clears another kind of fault.
// spec: TCAN#faults
// spec: TCAN#hostnames-pinned-to-canopy
fn sync_faults(state: &Arc<OiState>, managed: &[ManagedIngress], snap: &Snapshot) {
    let mut desired: BTreeMap<FaultKey, (FaultMeta, String)> = BTreeMap::new();
    for ingress in managed {
        let st = state::compute_state(snap, &ingress.hostname);
        let Decision::Chain(c) = &st.decision else {
            continue;
        };
        let Some(description) = trouble(snap, &st, c) else {
            continue;
        };
        let (app, kind, name) = ingress.fault_resource();
        desired.insert(
            FaultKey::new(&app, FAULT_KIND, name),
            (FaultMeta::resource(kind, name), description),
        );
    }

    let descriptions: Vec<String> = desired.values().map(|(_, d)| d.clone()).collect();
    match state
        .db
        .call(move |db| faults::sync_faults(db, &FaultScope::Kind(FAULT_KIND.to_owned()), &desired))
    {
        Ok(outcome) if outcome.filed > 0 => {
            for description in descriptions {
                tracing::error!("{description}");
            }
        }
        Ok(_) => {}
        Err(e) => tracing::error!(error = %e, "canopy certificates: cannot update the faults"),
    }
}

/// Why Canopy cannot provide a hostname's certificate, if it cannot and an
/// operator should be told.
///
/// A hostname that is served a usable certificate while its responsible
/// strategy still has a fall-through point ahead is not in trouble: the chain
/// is still working on it.
// spec: TCAN#faults
fn trouble(snap: &Snapshot, st: &HostnameState<'_>, c: &ChainDecision) -> Option<String> {
    let hostname = &st.hostname;
    let canopy_only = c.strategies == [Strategy::Canopy];
    let (responsible, fall_through_ahead) = match &c.cycle {
        chain::Cycle::Running(r) => (r.responsible, r.fall_through_at.is_some()),
        // No cycle is running, so the strategy that will act is the first, and
        // its fall-through point is ahead if there is a next strategy.
        chain::Cycle::Idle { .. } => (*c.strategies.first()?, c.strategies.len() > 1),
    };
    if c.serving.is_some() && fall_through_ahead {
        return None;
    }

    let unaskable = if !c.canopy.applies() {
        Some(Obstacle::CanopyDoesNotApply.to_string())
    } else if snap.env.canopy_not_enrolled {
        Some(Obstacle::NotEnrolled.to_string())
    } else {
        None
    };
    if let Some(why) = unaskable
        && (canopy_only || responsible == Strategy::Canopy)
    {
        return Some(if canopy_only {
            format!("{hostname} is pinned to Canopy, which cannot be asked about it: {why}")
        } else {
            format!(
                "Canopy is the responsible strategy for {hostname} and cannot be asked about it: \
                 {why}"
            )
        });
    }
    if !c.strategies.contains(&Strategy::Canopy) {
        return None;
    }
    if c.csr_rejected {
        let reason = c.last_error.as_deref().unwrap_or("no reason was given");
        return Some(format!(
            "Canopy rejected the certificate signing request for {hostname}: {reason}"
        ));
    }
    let chain::Cycle::Running(running) = &c.cycle else {
        return None;
    };
    if c.serving.is_none()
        && let Some(reason) = last_failure_of(responsible, snap, c, hostname)
    {
        return Some(format!(
            "no certificate could be obtained for {hostname} over {responsible}: {reason}"
        ));
    }
    // The whole chain has been through and nothing before its last strategy
    // produced the replacement.
    // A hostname with nothing to replace that skipped Canopy because the host
    // is not enrolled has not been through Canopy at all, and is not in trouble.
    if !running.identity.is_none()
        && c.strategies.len() > 1
        && c.strategies.last() == Some(&responsible)
    {
        let reason = c
            .last_error
            .clone()
            .unwrap_or_else(|| "no certificate arrived in time".to_owned());
        return Some(format!(
            "Canopy did not provide a certificate for {hostname} before it fell through to \
             {responsible}: {reason}"
        ));
    }
    None
}

/// Why the strategy responsible for a hostname last failed, where that is known
/// and it has not succeeded since: nothing is, of an attempt the proxy makes.
// spec: TCAN#faults
fn last_failure_of<'a>(
    responsible: Strategy,
    snap: &'a Snapshot,
    c: &'a ChainDecision,
    hostname: &str,
) -> Option<&'a str> {
    match responsible {
        Strategy::Canopy => c.last_error.as_deref(),
        Strategy::Acme | Strategy::Tailscale => snap
            .finished_attempts(hostname)
            .find(|a| a.strategy == Some(responsible))
            .filter(|a| a.outcome == AttemptOutcome::Failure)
            .and_then(|a| a.error.as_deref()),
        Strategy::Internal | Strategy::Http01 => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::oi::test_support::TestOi;
    use crate::runtime::canopy::budget::MOST_ASKED_PER_TICK;
    use crate::runtime::tls::{
        KeyType, TlsCertOrigin, TlsCertState, chain,
        store::{self, CertMetadata, NewCertificate},
    };

    const TYPED: &str = r#"
        app.canopy_type("tamanu");
        let web = app.service("web", 80).exported().http();
        web.ingress("shop.example.com", 443).tls(Terminate.Https, Output.Http1);
        app.deployment("web").image("docker.io/library/nginx:1.29").http(80, web.route("/"));
    "#;

    const UNTYPED: &str = r#"
        let web = app.service("web", 80).exported().http();
        web.ingress("shop.example.com", 443).tls(Terminate.Https, Output.Http1);
        app.deployment("web").image("docker.io/library/nginx:1.29").http(80, web.route("/"));
    "#;

    /// Register and install an app declaring `shop.example.com`.
    fn shop(oi: &TestOi, script: &str) {
        oi.call("/apps/create", json!({ "app": "shop", "script": script }))
            .unwrap();
        oi.install("shop");
    }

    fn active_faults(oi: &TestOi) -> Vec<faults::FaultRecord> {
        oi.state.db.call(|db| {
            faults::list_active_faults(db, None)
                .unwrap()
                .into_iter()
                .filter(|f| f.kind == FAULT_KIND)
                .collect()
        })
    }

    fn record_failure(oi: &TestOi, reason: &str) {
        let reason = reason.to_owned();
        oi.state.db.call(move |db| {
            store::put_chain_row(
                db,
                "shop.example.com",
                &chain::Row {
                    identity: chain::Identity::NONE,
                    strategy: Strategy::Canopy,
                    since: 0,
                    open_order_since: None,
                    retry_not_before: None,
                },
                Some(&reason),
            )
            .unwrap();
        });
    }

    // spec: TCAN#faults
    #[test]
    fn a_strategys_recorded_failure_stands_until_it_finishes_another_attempt() {
        const HOST: &str = "shop.example.com";
        // Not enrolled, so Canopy is skipped and the hostname is ACME's.
        let oi = TestOi::new();
        shop(&oi, TYPED);
        oi.state.db.call(|db| {
            let config = r#"{"access_key_id":"AKIA","secret_access_key":"s","region":"r"}"#;
            store::upsert_dns_provider(
                db,
                &crate::runtime::secrets::Cipher::for_tests(),
                "p",
                crate::runtime::tls::DnsProviderKind::Route53,
                &config.to_owned().into(),
            )
            .unwrap();
            let raw = store::get_dns_provider_raw(db, "p").unwrap().unwrap();
            let zones = ["example.com".to_owned()];
            store::set_dns_provider_zones(db, "p", &raw.config_ciphertext, &zones).unwrap();
        });
        let attempt = |strategy, outcome: Option<(AttemptOutcome, Option<&'static str>)>| {
            oi.state.db.call(move |db| {
                let id =
                    store::insert_attempt(db, HOST, strategy, AttemptTrigger::OnDemand).unwrap();
                if let Some((outcome, error)) = outcome {
                    store::finalize_attempt(db, id, outcome, None, error).unwrap();
                }
            });
        };
        let faulted = || {
            oi.block_on(async { sync_all_faults(&oi.state) });
            active_faults(&oi)
        };

        attempt(
            Strategy::Acme,
            Some((AttemptOutcome::Failure, Some("the challenge timed out"))),
        );
        let filed = faulted();
        assert_eq!(filed.len(), 1);
        assert!(
            filed[0].description.contains("the challenge timed out"),
            "{}",
            filed[0].description
        );

        attempt(
            Strategy::Canopy,
            Some((AttemptOutcome::Failure, Some("no"))),
        );
        let standing = faulted();
        assert_eq!(standing.len(), 1, "another strategy's attempt ends nothing");
        assert_eq!(standing[0].id, filed[0].id);

        attempt(Strategy::Acme, None);
        let standing = faulted();
        assert_eq!(standing.len(), 1, "an attempt that runs has ended nothing");
        assert_eq!(standing[0].id, filed[0].id);

        attempt(Strategy::Acme, Some((AttemptOutcome::Success, None)));
        assert!(faulted().is_empty());
    }

    // spec: TCAN#hostnames-pinned-to-canopy
    // spec: TCAN#faults
    #[test]
    fn a_canopy_only_hostname_nothing_can_ask_about_is_faulted_until_it_can_be() {
        let oi = TestOi::new();
        shop(&oi, UNTYPED);
        oi.call(
            "/tls/policies/set",
            json!({ "hostname": "shop.example.com", "strategy": "canopy" }),
        )
        .unwrap();

        oi.block_on(async { sync_all_faults(&oi.state) });
        let filed = active_faults(&oi);
        assert_eq!(filed.len(), 1);
        assert_eq!(
            filed[0].resource_name.as_deref(),
            Some("shop.example.com:443")
        );
        assert!(
            filed[0]
                .description
                .contains("no app with a Canopy type and no site ingress declares"),
            "{}",
            filed[0].description
        );

        // Filing again is not filing twice.
        oi.block_on(async { sync_all_faults(&oi.state) });
        assert_eq!(active_faults(&oi).len(), 1);

        oi.call(
            "/tls/policies/clear",
            json!({ "hostname": "shop.example.com" }),
        )
        .unwrap();
        oi.block_on(async { sync_all_faults(&oi.state) });
        assert!(
            active_faults(&oi).is_empty(),
            "clearing the policy is one of the ways the fault goes"
        );
    }

    // spec: TCAN#faults
    #[test]
    fn a_hostname_with_no_certificate_whose_request_keeps_failing_is_faulted() {
        let oi = TestOi::enrolled_in_canopy();
        shop(&oi, TYPED);
        oi.call(
            "/tls/policies/set",
            json!({ "hostname": "shop.example.com", "strategy": "canopy" }),
        )
        .unwrap();
        record_failure(&oi, "dns challenge timed out");

        oi.block_on(async { sync_all_faults(&oi.state) });
        let filed = active_faults(&oi);
        assert_eq!(filed.len(), 1);
        assert!(
            filed[0].description.contains("dns challenge timed out"),
            "{}",
            filed[0].description
        );

        // A usable certificate arrives: the chain has done its job.
        let now = jiff::Timestamp::now().as_second();
        let pem = crate::runtime::tls::test_support::self_signed_pem(&["shop.example.com"]);
        oi.state.db.call(move |db| {
            store::insert_certificate(
                db,
                NewCertificate {
                    hostname: "shop.example.com",
                    requested_hostnames: None,
                    state: TlsCertState::Active,
                    origin: TlsCertOrigin::Canopy,
                    cert_pem: Some(&pem),
                    csr_pem: None,
                    key_ciphertext: &[0u8; 8],
                    key_type: KeyType::EcdsaP256,
                    metadata: CertMetadata {
                        not_before: Some(now - 86_400),
                        not_after: Some(now + 89 * 86_400),
                        ..Default::default()
                    },
                    note: None,
                    acme_account_id: None,
                    renews: None,
                },
            )
            .unwrap();
        });
        oi.block_on(async { sync_all_faults(&oi.state) });
        assert!(active_faults(&oi).is_empty());
    }

    fn serve_fresh_certificate(oi: &TestOi) {
        let now = jiff::Timestamp::now().as_second();
        let pem = crate::runtime::tls::test_support::self_signed_pem(&["shop.example.com"]);
        oi.state.db.call(move |db| {
            store::insert_certificate(
                db,
                NewCertificate {
                    hostname: "shop.example.com",
                    requested_hostnames: None,
                    state: TlsCertState::Active,
                    origin: TlsCertOrigin::Canopy,
                    cert_pem: Some(&pem),
                    csr_pem: None,
                    key_ciphertext: &[0u8; 8],
                    key_type: KeyType::EcdsaP256,
                    metadata: CertMetadata {
                        not_before: Some(now - 86_400),
                        not_after: Some(now + 89 * 86_400),
                        ..Default::default()
                    },
                    note: None,
                    acme_account_id: None,
                    renews: None,
                },
            )
            .unwrap();
        });
    }

    // spec: TCAN#faults
    #[test]
    fn a_canopy_only_hostname_nothing_can_ask_about_is_faulted_though_a_certificate_serves_it() {
        let oi = TestOi::new();
        shop(&oi, UNTYPED);
        oi.call(
            "/tls/policies/set",
            json!({ "hostname": "shop.example.com", "strategy": "canopy" }),
        )
        .unwrap();
        serve_fresh_certificate(&oi);

        oi.block_on(async { sync_all_faults(&oi.state) });
        let filed = active_faults(&oi);
        assert_eq!(
            filed.len(),
            1,
            "a Canopy-only chain has no fall-through point to wait for"
        );
        assert!(
            filed[0].description.contains("pinned to Canopy"),
            "{}",
            filed[0].description
        );
    }

    // spec: TCAN#faults
    #[test]
    fn a_hostname_pinned_to_canopy_on_a_host_not_enrolled_is_faulted() {
        let oi = TestOi::new();
        shop(&oi, TYPED);
        oi.call(
            "/tls/policies/set",
            json!({ "hostname": "shop.example.com", "strategy": "canopy" }),
        )
        .unwrap();

        oi.block_on(async { sync_all_faults(&oi.state) });
        let filed = active_faults(&oi);
        assert_eq!(filed.len(), 1);
        assert!(
            filed[0].description.contains("not enrolled in Canopy"),
            "{}",
            filed[0].description
        );
    }

    // spec: TCAN#faults
    // spec: TLS#managed-hostname
    #[test]
    fn a_site_ingresses_fault_is_held_against_the_site_ingress() {
        let oi = TestOi::new();
        oi.call(
            "/ingresses/site/create",
            json!({ "name": "portal", "hostname": "portal.example.com", "tls_provider": "canopy" }),
        )
        .unwrap();
        let faults = || {
            oi.block_on(async { sync_all_faults(&oi.state) });
            active_faults(&oi)
        };
        assert!(
            faults().is_empty(),
            "nothing is attached, so no certificate is needed"
        );

        oi.call(
            "/ingresses/site/attach/redirect",
            json!({
                "name": "portal",
                "port": 443,
                "protocol": "http",
                "redirect_url": "https://example.org",
            }),
        )
        .unwrap();
        let filed = faults();
        assert_eq!(filed.len(), 1, "{filed:?}");
        assert_eq!(filed[0].app, seedling_protocol::names::AppName::system());
        assert_eq!(filed[0].resource_type.as_deref(), Some("site_ingress"));
        assert_eq!(filed[0].resource_name.as_deref(), Some("portal"));

        oi.call("/ingresses/site/delete", json!({ "name": "portal" }))
            .unwrap();
        assert!(faults().is_empty());
    }

    // spec: TCAN#faults
    #[test]
    fn a_rejected_signing_request_is_faulted_until_a_later_answer_replaces_it() {
        let oi = TestOi::enrolled_in_canopy();
        shop(&oi, TYPED);
        oi.call(
            "/tls/policies/set",
            json!({ "hostname": "shop.example.com", "strategy": "canopy" }),
        )
        .unwrap();
        serve_fresh_certificate(&oi);
        oi.block_on(async { sync_all_faults(&oi.state) });
        assert!(active_faults(&oi).is_empty());

        let row = chain::Row {
            identity: chain::Identity::NONE,
            strategy: Strategy::Canopy,
            since: 0,
            open_order_since: None,
            retry_not_before: None,
        };
        let rejected = row.clone();
        oi.state.db.call(move |db| {
            store::put_chain_row(db, "shop.example.com", &rejected, Some("bad csr")).unwrap();
            store::set_csr_rejected(db, "shop.example.com").unwrap();
        });
        oi.block_on(async { sync_all_faults(&oi.state) });
        let filed = active_faults(&oi);
        assert_eq!(filed.len(), 1);
        assert!(
            filed[0].description.contains("rejected") && filed[0].description.contains("bad csr"),
            "{}",
            filed[0].description
        );

        oi.state.db.call(move |db| {
            store::put_chain_row(db, "shop.example.com", &row, Some("order failed")).unwrap();
        });
        oi.block_on(async { sync_all_faults(&oi.state) });
        assert!(
            active_faults(&oi).is_empty(),
            "a later answer is not a rejection"
        );
    }

    // spec: TCAN#faults
    #[test]
    fn trouble_while_a_certificate_is_still_usable_files_nothing() {
        let oi = TestOi::new();
        shop(&oi, TYPED);
        let now = jiff::Timestamp::now().as_second();
        let pem = crate::runtime::tls::test_support::self_signed_pem(&["shop.example.com"]);
        oi.state.db.call(move |db| {
            store::insert_certificate(
                db,
                NewCertificate {
                    hostname: "shop.example.com",
                    requested_hostnames: None,
                    state: TlsCertState::Active,
                    origin: TlsCertOrigin::Canopy,
                    cert_pem: Some(&pem),
                    csr_pem: None,
                    key_ciphertext: &[0u8; 8],
                    key_type: KeyType::EcdsaP256,
                    metadata: CertMetadata {
                        // Past its renewal point and inside Canopy's window.
                        not_before: Some(now - 70 * 86_400),
                        not_after: Some(now + 20 * 86_400),
                        ..Default::default()
                    },
                    note: None,
                    acme_account_id: None,
                    renews: None,
                },
            )
            .unwrap();
        });
        record_failure(&oi, "canopy is having a bad day");
        oi.block_on(async { sync_all_faults(&oi.state) });
        assert!(
            active_faults(&oi).is_empty(),
            "the certificate still serves and the chain is still working on it"
        );
    }

    // spec: TCAN#faults
    #[test]
    fn a_chain_that_ran_out_of_strategies_without_a_replacement_is_faulted() {
        let oi = TestOi::new();
        shop(&oi, TYPED);
        let now = jiff::Timestamp::now().as_second();
        let pem = crate::runtime::tls::test_support::self_signed_pem(&["shop.example.com"]);
        oi.state.db.call(move |db| {
            store::insert_certificate(
                db,
                NewCertificate {
                    hostname: "shop.example.com",
                    requested_hostnames: None,
                    state: TlsCertState::Active,
                    origin: TlsCertOrigin::Canopy,
                    cert_pem: Some(&pem),
                    csr_pem: None,
                    key_ciphertext: &[0u8; 8],
                    key_type: KeyType::EcdsaP256,
                    metadata: CertMetadata {
                        // Past the point Canopy falls through at.
                        not_before: Some(now - 80 * 86_400),
                        not_after: Some(now + 10 * 86_400),
                        ..Default::default()
                    },
                    note: None,
                    acme_account_id: None,
                    renews: None,
                },
            )
            .unwrap();
        });
        oi.block_on(async { sync_all_faults(&oi.state) });
        let filed = active_faults(&oi);
        assert_eq!(filed.len(), 1);
        assert!(
            filed[0].description.contains("fell through to http01"),
            "{}",
            filed[0].description
        );
    }

    /// A relay that records what it was asked and answers that the order is open.
    #[derive(Default)]
    struct Recorder(parking_lot::Mutex<Vec<(String, Option<String>)>>);

    impl CertificateRelay for &Recorder {
        async fn request(
            &self,
            name: &str,
            _csr_der_b64: &str,
            app_type: Option<&str>,
        ) -> Result<bestool_canopy::schema::CertificateResponse, canopy::RelayFailure> {
            self.0
                .lock()
                .push((name.to_owned(), app_type.map(str::to_owned)));
            Ok(bestool_canopy::schema::CertificateResponse::builder()
                .key_must_be_replaced(false)
                .key_should_be_replaced(false)
                .name(name.to_owned())
                .revoked(false)
                .state("pending".to_owned())
                .usable(false)
                .build())
        }
    }

    fn script_for(app_type: &str, hostname: &str, port: u16) -> String {
        format!(
            r#"
            app.canopy_type("{app_type}");
            let web = app.service("web", 80).exported().http();
            web.ingress("{hostname}", {port}).tls(Terminate.Https, Output.Http1);
            app.deployment("web").image("docker.io/library/nginx:1.29").http(80, web.route("/"));
            "#
        )
    }

    fn register(oi: &TestOi, app: &str, script: &str) {
        oi.call("/apps/create", json!({ "app": app, "script": script }))
            .unwrap();
        oi.install(app);
    }

    fn managed_in(oi: &TestOi) -> Vec<ManagedIngress> {
        oi.state.managed_ingresses().unwrap()
    }

    fn engine<'a>(oi: &TestOi, recorder: &'a Recorder) -> Engine<&'a Recorder> {
        Engine::new(oi.state.db.clone(), Arc::clone(&oi.state.cipher), recorder)
    }

    /// Ask Canopy about every due hostname, against the state as it stands.
    async fn asking(oi: &TestOi, recorder: &Recorder, managed: &[ManagedIngress]) {
        let snap = snapshot(&oi.state, managed).expect("the state can be read");
        ask_canopy(
            &oi.state,
            &engine(oi, recorder),
            managed,
            &snap,
            &BTreeSet::new(),
            &mut Budget::new(),
        )
        .await;
    }

    // spec: CHAIN#cycles
    // spec: TCAN#revocation
    #[test]
    fn asking_while_the_proxys_cache_is_unreadable_leaves_the_position_as_recorded() {
        let oi = TestOi::new();
        register(&oi, "shop", &script_for("tamanu", "shop.example.com", 443));
        let now = jiff::Timestamp::now().as_second();
        // What a revocation leaves behind: the replacement is outstanding and
        // the proxy is responsible meanwhile.
        let recorded = chain::Row {
            identity: Identity {
                cert_id: Some(7),
                not_after: Some(now + 30 * 86_400),
            },
            strategy: Strategy::Http01,
            since: now - 3600,
            open_order_since: Some(now - 3600),
            retry_not_before: None,
        };
        let row = recorded.clone();
        oi.state.db.call(move |db| {
            store::put_chain_row(db, "shop.example.com", &row, None).unwrap();
        });

        let recorder = Recorder::default();
        let managed = managed_in(&oi);
        oi.block_on(async {
            let mut snap = snapshot(&oi.state, &managed).expect("the state can be read");
            snap.env.proxy = crate::runtime::tls::env::proxy_holdings(&managed, None);
            snap.env.canopy_not_enrolled = false;
            ask_canopy(
                &oi.state,
                &engine(&oi, &recorder),
                &managed,
                &snap,
                &BTreeSet::new(),
                &mut Budget::new(),
            )
            .await;
        });

        assert_eq!(recorder.0.lock().len(), 1, "the open order is asked about");
        let after = oi
            .state
            .db
            .call(|db| store::get_chain_row(db, "shop.example.com").unwrap())
            .unwrap();
        assert_eq!(after.row, recorded);
    }

    // spec: CHAIN#cycles
    #[test]
    fn asking_ahead_of_a_cycle_leaves_one_that_has_begun_at_its_recorded_start() {
        let oi = TestOi::new();
        register(&oi, "shop", &script_for("tamanu", "shop.example.com", 443));
        let now = jiff::Timestamp::now().as_second();
        let until = now + 89 * 86_400;
        let cert_id = canopy_cert(&oi, "shop.example.com", now - 86_400, until);
        let managed = managed_in(&oi);
        let snap = oi.block_on(async { snapshot(&oi.state, &managed).unwrap() });

        // Idle while a certificate staged ahead of its validity waits.
        let asked_at = |since| {
            let mut snap = snap.clone();
            snap.env.canopy_not_enrolled = false;
            snap.chain_rows = vec![crate::runtime::tls::TlsChainRow {
                hostname: "shop.example.com".to_owned(),
                row: chain::Row {
                    identity: Identity {
                        cert_id: Some(cert_id),
                        not_after: Some(until),
                    },
                    strategy: Strategy::Http01,
                    since,
                    open_order_since: Some(now),
                    retry_not_before: None,
                },
                last_error: None,
                csr_rejected: false,
                updated_at: now,
            }];
            let st = state::compute_state(&snap, "shop.example.com");
            let Decision::Chain(mut c) = st.decision else {
                panic!("a chain is decided");
            };
            c.cycle = chain::Cycle::Idle {
                next_cycle_at: now + 600,
                open_order: true,
            };
            let ask = ask_for("shop.example.com", &c, false, now).unwrap();
            (ask.strategy, ask.since)
        };
        assert_eq!(asked_at(now - 60), (Strategy::Http01, now - 60));
        assert_eq!(
            asked_at(now + 60),
            (
                Strategy::Canopy,
                state::renewal_point_for(Some(now - 86_400), Some(until))
            )
        );
    }

    // spec: TCAN#requests
    #[test]
    fn one_request_is_made_for_a_hostname_however_many_apps_declare_it() {
        let oi = TestOi::enrolled_in_canopy();
        register(&oi, "shop", &script_for("tamanu", "shop.example.com", 443));
        register(
            &oi,
            "shop2",
            &script_for("tamanu", "shop.example.com", 8443),
        );
        oi.call(
            "/tls/policies/set",
            json!({ "hostname": "shop.example.com", "strategy": "canopy" }),
        )
        .unwrap();

        let recorder = Recorder::default();
        let managed = managed_in(&oi);
        oi.block_on(asking(&oi, &recorder, &managed));
        let asked = recorder.0.lock().clone();
        assert_eq!(
            asked,
            vec![("shop.example.com".to_owned(), Some("tamanu".to_owned()))],
            "one request, naming the type both apps share"
        );
    }

    // spec: TCAN#requests
    #[test]
    fn apps_of_different_types_on_one_hostname_send_no_type() {
        let oi = TestOi::enrolled_in_canopy();
        register(&oi, "shop", &script_for("tamanu", "shop.example.com", 443));
        register(&oi, "shop2", &script_for("other", "shop.example.com", 8443));
        oi.call(
            "/tls/policies/set",
            json!({ "hostname": "shop.example.com", "strategy": "canopy" }),
        )
        .unwrap();

        let recorder = Recorder::default();
        let managed = managed_in(&oi);
        oi.block_on(asking(&oi, &recorder, &managed));
        assert_eq!(
            recorder.0.lock().clone(),
            vec![("shop.example.com".to_owned(), None)]
        );
    }

    // spec: TCAN#requests
    // spec: TLS#policies
    #[test]
    fn a_wildcard_policy_asks_for_each_concrete_hostname_and_never_the_wildcard() {
        let oi = TestOi::enrolled_in_canopy();
        register(&oi, "one", &script_for("tamanu", "a.example.com", 443));
        register(&oi, "two", &script_for("tamanu", "b.example.com", 443));
        oi.call(
            "/tls/policies/set",
            json!({ "hostname": "*.example.com", "strategy": "canopy" }),
        )
        .unwrap();

        let recorder = Recorder::default();
        let managed = managed_in(&oi);
        oi.block_on(asking(&oi, &recorder, &managed));
        let mut names: Vec<String> = recorder.0.lock().iter().map(|(n, _)| n.clone()).collect();
        names.sort();
        assert_eq!(names, ["a.example.com", "b.example.com"]);
    }

    // spec: CHAIN#default-chain
    // spec: CHAIN#hostnames-with-no-certificate
    #[test]
    fn nothing_is_asked_of_canopy_for_a_hostname_the_proxy_alone_serves() {
        let oi = TestOi::new();
        register(&oi, "plain", UNTYPED);
        let recorder = Recorder::default();
        let managed = managed_in(&oi);
        oi.block_on(asking(&oi, &recorder, &managed));
        assert!(recorder.0.lock().is_empty());

        // And a typed one on a host that is not enrolled goes to the proxy
        // without waiting.
        let oi = TestOi::new();
        register(&oi, "shop", &script_for("tamanu", "shop.example.com", 443));
        let managed = managed_in(&oi);
        oi.block_on(asking(&oi, &recorder, &managed));
        assert!(recorder.0.lock().is_empty());
    }

    // spec: TLS#retry-blocks-and-retries
    // spec: CHAIN#return-to-the-first-strategy
    #[test]
    fn an_operator_retry_asks_canopy_again_for_a_hostname_a_refusal_moved_on() {
        let oi = TestOi::enrolled_in_canopy();
        register(&oi, "shop", &script_for("tamanu", "shop.example.com", 443));

        // A manual certificate past its renewal point, and a recorded refusal
        // that handed the hostname on to HTTP-01.
        let now = jiff::Timestamp::now().as_second();
        let pem = crate::runtime::tls::test_support::self_signed_pem(&["shop.example.com"]);
        let (id, not_after) = (now + 20 * 86_400, now + 20 * 86_400);
        let cert_id = oi.state.db.call(move |db| {
            let cert_id = store::insert_certificate(
                db,
                NewCertificate {
                    hostname: "shop.example.com",
                    requested_hostnames: None,
                    state: TlsCertState::Active,
                    origin: TlsCertOrigin::Manual,
                    cert_pem: Some(&pem),
                    csr_pem: None,
                    key_ciphertext: &[0u8; 8],
                    key_type: KeyType::EcdsaP256,
                    metadata: CertMetadata {
                        not_before: Some(now - 70 * 86_400),
                        not_after: Some(id),
                        ..Default::default()
                    },
                    note: None,
                    acme_account_id: None,
                    renews: None,
                },
            )
            .unwrap();
            store::put_chain_row(
                db,
                "shop.example.com",
                &chain::Row {
                    identity: chain::Identity {
                        cert_id: Some(cert_id),
                        not_after: Some(not_after),
                    },
                    strategy: Strategy::Http01,
                    since: now - 86_400,
                    open_order_since: None,
                    retry_not_before: Some(now + 3_600),
                },
                Some("refused"),
            )
            .unwrap();
            store::set_force_retry(db, "shop.example.com").unwrap();
            cert_id
        });

        let recorder = Recorder::default();
        let managed = managed_in(&oi);
        oi.block_on(asking(&oi, &recorder, &managed));

        assert_eq!(
            recorder.0.lock().len(),
            1,
            "the retry asks Canopy again although the refusal had moved the hostname on"
        );
        let (row, queued) = oi.state.db.call(|db| {
            (
                store::get_chain_row(db, "shop.example.com")
                    .unwrap()
                    .unwrap(),
                store::list_force_retries(db).unwrap().len(),
            )
        });
        assert_eq!(queued, 0, "the retry was consumed");
        assert_eq!(row.row.identity.cert_id, Some(cert_id));
        assert_eq!(
            row.row.strategy,
            Strategy::Canopy,
            "the cycle restarted from the first strategy"
        );
        assert!(row.row.open_order_since.is_some());
    }

    // spec: TCAN#hostnames-pinned-to-canopy
    // spec: TCAN#faults
    #[test]
    fn the_faults_follow_the_hostname_not_the_report() {
        let oi = TestOi::new();
        shop(&oi, UNTYPED);
        oi.call(
            "/tls/policies/set",
            json!({ "hostname": "shop.example.com", "strategy": "canopy" }),
        )
        .unwrap();
        oi.block_on(async { sync_all_faults(&oi.state) });
        assert_eq!(active_faults(&oi).len(), 1);

        // The host is not enrolled, so no report is made; clearing the policy
        // must still clear the fault.
        oi.call(
            "/tls/policies/clear",
            json!({ "hostname": "shop.example.com" }),
        )
        .unwrap();
        oi.block_on(async {
            let _ = crate::runtime::canopy::report(&oi.state).await;
        });
        assert!(active_faults(&oi).is_empty());
    }

    /// Store a Canopy certificate serving `hostname`, valid for the window given.
    fn canopy_cert(oi: &TestOi, hostname: &str, not_before: i64, not_after: i64) -> i64 {
        let pem = crate::runtime::tls::test_support::self_signed_pem(&[hostname]);
        let hostname = hostname.to_owned();
        oi.state.db.call(move |db| {
            store::insert_certificate(
                db,
                NewCertificate {
                    hostname: &hostname,
                    requested_hostnames: None,
                    state: TlsCertState::Active,
                    origin: TlsCertOrigin::Canopy,
                    cert_pem: Some(&pem),
                    csr_pem: None,
                    key_ciphertext: &[0u8; 8],
                    key_type: KeyType::EcdsaP256,
                    metadata: CertMetadata {
                        not_before: Some(not_before),
                        not_after: Some(not_after),
                        ..Default::default()
                    },
                    note: None,
                    acme_account_id: None,
                    renews: None,
                },
            )
            .unwrap()
        })
    }

    // spec: TCAN#revocation
    // spec: CHAIN#hostnames-with-no-certificate
    #[test]
    fn a_revocation_before_the_renewal_point_still_passes_the_hostname_on() {
        let oi = TestOi::new();
        register(&oi, "shop", &script_for("tamanu", "shop.example.com", 443));
        let now = jiff::Timestamp::now().as_second();
        // Well before its renewal point, so the cycle is idle.
        let cert_id = canopy_cert(&oi, "shop.example.com", now - 86_400, now + 89 * 86_400);

        let recorder = Recorder::default();
        let managed = managed_in(&oi);
        let names = Entitlements::builder()
            .certificates(vec![
                bestool_canopy::schema::HeldCertificate::builder()
                    .key_fingerprint(canopy_key_fingerprint(&oi, cert_id))
                    .key_must_be_replaced(false)
                    .name("shop.example.com".to_owned())
                    .revoked(true)
                    .usable(false)
                    .build(),
            ])
            .applications(vec![])
            .certificate_names(vec![])
            .domains(vec![])
            .may_manage_dns(false)
            .may_manage_tls(true)
            .paused(false)
            .registered_names(vec![])
            .build();
        oi.block_on(async {
            let snap = snapshot(&oi.state, &managed).expect("the state can be read");
            replace_condemned(
                &oi.state,
                &engine(&oi, &recorder),
                &managed,
                &snap,
                &names,
                &mut Budget::new(),
            )
            .await;
        });

        let (row, revoked) = oi.state.db.call(move |db| {
            (
                store::get_chain_row(db, "shop.example.com").unwrap(),
                store::get_certificate(db, cert_id).unwrap().unwrap().state,
            )
        });
        assert_eq!(revoked, TlsCertState::Revoked);
        let row = row.expect("a revocation records what the hostname is replacing");
        assert_eq!(
            row.row.identity.cert_id,
            Some(cert_id),
            "the revoked certificate is the one being replaced"
        );
        assert_eq!(
            row.row.strategy,
            Strategy::Http01,
            "and the hostname passes to the next strategy at once"
        );
        assert_eq!(recorder.0.lock().len(), 1, "a replacement was asked for");
    }

    // spec: TCAN#revocation
    #[test]
    fn a_revocation_leaves_a_canopy_only_hostname_with_canopy() {
        let oi = TestOi::new();
        register(&oi, "shop", &script_for("tamanu", "shop.example.com", 443));
        oi.call(
            "/tls/policies/set",
            json!({ "hostname": "shop.example.com", "strategy": "canopy" }),
        )
        .unwrap();
        let now = jiff::Timestamp::now().as_second();
        let cert_id = canopy_cert(&oi, "shop.example.com", now - 86_400, now + 89 * 86_400);

        let recorder = Recorder::default();
        let managed = managed_in(&oi);
        let names = revoking(&oi, cert_id, "shop.example.com");
        oi.block_on(async {
            let snap = snapshot(&oi.state, &managed).expect("the state can be read");
            replace_condemned(
                &oi.state,
                &engine(&oi, &recorder),
                &managed,
                &snap,
                &names,
                &mut Budget::new(),
            )
            .await;
        });

        let row = oi
            .state
            .db
            .call(|db| store::get_chain_row(db, "shop.example.com").unwrap())
            .expect("a revocation records what the hostname is replacing");
        assert_eq!(
            row.row.strategy,
            Strategy::Canopy,
            "a chain of Canopy alone has nowhere to pass to"
        );
        assert_eq!(
            recorder.0.lock().len(),
            1,
            "Canopy is asked for a replacement"
        );
    }

    /// The fingerprint Canopy names a stored certificate's key by.
    fn canopy_key_fingerprint(oi: &TestOi, cert_id: i64) -> String {
        let pem = oi
            .state
            .db
            .call(move |db| store::get_certificate(db, cert_id).unwrap().unwrap())
            .cert_pem
            .unwrap();
        let spki = crate::runtime::tls::parse::leaf_spki_der(&pem).unwrap();
        crate::runtime::tls::canopy::key_fingerprint(&spki)
    }

    /// A relay that is never reached, because the question cannot be put.
    struct Broken;
    impl CertificateRelay for &Broken {
        async fn request(
            &self,
            _name: &str,
            _csr_der_b64: &str,
            _app_type: Option<&str>,
        ) -> Result<bestool_canopy::schema::CertificateResponse, canopy::RelayFailure> {
            unreachable!("the engine fails before the relay is asked")
        }
    }

    // spec: TCAN#faults
    #[test]
    fn a_failure_before_the_question_is_put_is_recorded_and_faulted() {
        let oi = TestOi::enrolled_in_canopy();
        shop(&oi, TYPED);
        oi.call(
            "/tls/policies/set",
            json!({ "hostname": "shop.example.com", "strategy": "canopy" }),
        )
        .unwrap();

        // A key that no longer decrypts: the engine fails before it can ask.
        oi.state.db.call(|db| {
            store::insert_certificate(
                db,
                NewCertificate {
                    hostname: "shop.example.com",
                    requested_hostnames: Some(&["shop.example.com"]),
                    state: TlsCertState::CsrPending,
                    origin: TlsCertOrigin::Canopy,
                    cert_pem: None,
                    csr_pem: Some("not a signing request"),
                    key_ciphertext: b"not a key",
                    key_type: KeyType::EcdsaP256,
                    metadata: CertMetadata::default(),
                    note: None,
                    acme_account_id: None,
                    renews: None,
                },
            )
            .unwrap();
        });

        let engine = Engine::new(oi.state.db.clone(), Arc::clone(&oi.state.cipher), &Broken);
        let managed = managed_in(&oi);
        oi.block_on(async {
            let snap = snapshot(&oi.state, &managed).expect("the state can be read");
            ask_canopy(
                &oi.state,
                &engine,
                &managed,
                &snap,
                &BTreeSet::new(),
                &mut Budget::new(),
            )
            .await;
        });

        let row = oi
            .state
            .db
            .call(|db| store::get_chain_row(db, "shop.example.com").unwrap())
            .expect("the failure is recorded where an answer would be");
        assert!(
            row.last_error.unwrap().contains("could not be made"),
            "so the operator sees why"
        );
        assert!(
            row.row.retry_not_before.is_some(),
            "and it is not asked again every tick"
        );

        oi.block_on(async { sync_all_faults(&oi.state) });
        assert_eq!(
            active_faults(&oi).len(),
            1,
            "a condition that may never pass is faulted rather than retried in silence"
        );
    }

    /// The revocation writes where the hostname now stands and only then asks
    /// for the replacement. A failure in between belongs to what the revocation
    /// wrote: recorded against the position it was asked from, the hostname
    /// would read as back on Canopy with nothing to replace and no order
    /// outstanding, and would wait out the after-failure hour for a
    /// replacement it is supposed to be collecting every tick.
    // spec: TCAN#revocation
    // spec: TCAN#faults
    #[test]
    fn a_failure_after_a_revocation_does_not_undo_it() {
        let oi = TestOi::new();
        register(&oi, "shop", &script_for("tamanu", "shop.example.com", 443));
        let now = jiff::Timestamp::now().as_second();
        // Well inside its life, so no cycle is running and the revocation is
        // what starts one: the position it writes differs from the one it was
        // asked from in every field.
        let cert_id = canopy_cert(
            &oi,
            "shop.example.com",
            now - 10 * 86_400,
            now + 80 * 86_400,
        );
        // Newer than the revoked row and not revoked, so the replacement's key
        // is looked for here and cannot be read: the engine fails after the
        // revocation and before the relay.
        oi.state.db.call(|db| {
            store::insert_certificate(
                db,
                NewCertificate {
                    hostname: "shop.example.com",
                    requested_hostnames: Some(&["shop.example.com"]),
                    state: TlsCertState::CsrPending,
                    origin: TlsCertOrigin::Canopy,
                    cert_pem: None,
                    csr_pem: Some("not a signing request"),
                    key_ciphertext: b"not a key",
                    key_type: KeyType::EcdsaP256,
                    metadata: CertMetadata::default(),
                    note: None,
                    acme_account_id: None,
                    renews: None,
                },
            )
            .unwrap();
        });

        let managed = managed_in(&oi);
        let names = revoking(&oi, cert_id, "shop.example.com");
        oi.block_on(async {
            let snap = snapshot(&oi.state, &managed).expect("the state can be read");
            let engine = Engine::new(oi.state.db.clone(), Arc::clone(&oi.state.cipher), &Broken);
            replace_condemned(
                &oi.state,
                &engine,
                &managed,
                &snap,
                &names,
                &mut Budget::new(),
            )
            .await;
        });

        let row = oi
            .state
            .db
            .call(|db| store::get_chain_row(db, "shop.example.com").unwrap())
            .expect("the hostname records where it stands");
        assert_eq!(
            row.row.strategy,
            Strategy::Http01,
            "the revocation passed it to the next strategy, and the failure does not put it back"
        );
        assert!(
            row.row.open_order_since.is_some(),
            "the replacement is still outstanding, so it is collected rather than waited out"
        );
        assert_eq!(
            row.row.identity.cert_id,
            Some(cert_id),
            "and what it is replacing is the certificate that was revoked"
        );
        assert!(
            row.last_error.unwrap().contains("could not be made"),
            "with the failure itself recorded"
        );
    }

    /// Under a registration discarded since the report that named the
    /// revocation.
    struct Discarded(CancellationToken);
    impl CertificateRelay for &Discarded {
        async fn request(
            &self,
            _name: &str,
            _csr_der_b64: &str,
            _app_type: Option<&str>,
        ) -> Result<bestool_canopy::schema::CertificateResponse, canopy::RelayFailure> {
            unreachable!("nothing is asked under a discarded registration")
        }

        fn registration(&self) -> Option<CancellationToken> {
            Some(self.0.clone())
        }
    }

    /// A revocation learnt from a report under a registration that has since
    /// been discarded is one of that registration's answers, and changes
    /// nothing: the discard already cleared the orders it would write.
    // spec: TCAN#registration-changes
    #[test]
    fn a_revocation_under_a_discarded_registration_changes_nothing() {
        let oi = TestOi::new();
        register(&oi, "shop", &script_for("tamanu", "shop.example.com", 443));
        let now = jiff::Timestamp::now().as_second();
        let cert_id = canopy_cert(
            &oi,
            "shop.example.com",
            now - 10 * 86_400,
            now + 80 * 86_400,
        );

        let managed = managed_in(&oi);
        let names = revoking(&oi, cert_id, "shop.example.com");
        let relay = Discarded(CancellationToken::new());
        relay.0.cancel();
        oi.block_on(async {
            let snap = snapshot(&oi.state, &managed).expect("the state can be read");
            let engine = Engine::new(oi.state.db.clone(), Arc::clone(&oi.state.cipher), &relay);
            replace_condemned(
                &oi.state,
                &engine,
                &managed,
                &snap,
                &names,
                &mut Budget::new(),
            )
            .await;
        });

        let (row, state) = oi.state.db.call(move |db| {
            (
                store::get_chain_row(db, "shop.example.com").unwrap(),
                store::get_certificate(db, cert_id).unwrap().unwrap().state,
            )
        });
        assert_ne!(state, TlsCertState::Revoked);
        assert!(row.is_none(), "no order is opened for the replacement");
    }

    // spec: TCAN#requests
    #[test]
    fn each_tick_carries_on_from_where_the_last_one_stopped() {
        let oi = TestOi::enrolled_in_canopy();
        for i in 0..(MOST_ASKED_PER_TICK + 3) {
            register(
                &oi,
                &format!("app{i}"),
                &script_for("tamanu", &format!("h{i:02}.example.com"), 443),
            );
        }
        oi.call(
            "/tls/policies/set",
            json!({ "hostname": "*.example.com", "strategy": "canopy" }),
        )
        .unwrap();
        let managed = managed_in(&oi);

        let first = Recorder::default();
        oi.block_on(asking(&oi, &first, &managed));
        let second = Recorder::default();
        oi.block_on(asking(&oi, &second, &managed));

        let names = |r: &Recorder| {
            r.0.lock()
                .iter()
                .map(|(n, _)| n.clone())
                .collect::<Vec<_>>()
        };
        let (first, second) = (names(&first), names(&second));
        assert_eq!(first.len(), MOST_ASKED_PER_TICK);
        assert_eq!(second.len(), MOST_ASKED_PER_TICK);
        assert!(
            second.iter().any(|n| !first.contains(n)),
            "the hostnames after the first tick's fill are reached: {second:?}"
        );
        assert_eq!(
            second[0], "h08.example.com",
            "the second tick starts after the hostname the first stopped at"
        );
    }

    // spec: TCAN#requests
    #[test]
    fn one_tick_asks_about_no_more_hostnames_than_it_can_wait_for() {
        let oi = TestOi::enrolled_in_canopy();
        for i in 0..(MOST_ASKED_PER_TICK + 3) {
            register(
                &oi,
                &format!("app{i}"),
                &script_for("tamanu", &format!("h{i}.example.com"), 443),
            );
        }
        oi.call(
            "/tls/policies/set",
            json!({ "hostname": "*.example.com", "strategy": "canopy" }),
        )
        .unwrap();

        let recorder = Recorder::default();
        let managed = managed_in(&oi);
        oi.block_on(asking(&oi, &recorder, &managed));
        assert_eq!(recorder.0.lock().len(), MOST_ASKED_PER_TICK);
    }

    // spec: TCAN#revocation
    // spec: CHAIN#return-to-the-first-strategy
    #[test]
    fn a_hostname_a_revocation_touched_is_not_asked_again_in_the_same_tick() {
        let oi = TestOi::new();
        register(&oi, "shop", &script_for("tamanu", "shop.example.com", 443));
        let now = jiff::Timestamp::now().as_second();
        // Past its renewal point, so without the guard the second phase would
        // decide the hostname is Canopy's to ask about again.
        let cert_id = canopy_cert(
            &oi,
            "shop.example.com",
            now - 70 * 86_400,
            now + 20 * 86_400,
        );

        let recorder = Recorder::default();
        let managed = managed_in(&oi);
        let names = revoking(&oi, cert_id, "shop.example.com");
        oi.block_on(async {
            let snap = snapshot(&oi.state, &managed).expect("the state can be read");
            let engine = engine(&oi, &recorder);
            let mut budget = Budget::new();
            let replaced =
                replace_condemned(&oi.state, &engine, &managed, &snap, &names, &mut budget).await;
            assert!(replaced.contains("shop.example.com"));
            ask_canopy(&oi.state, &engine, &managed, &snap, &replaced, &mut budget).await;
        });

        assert_eq!(
            recorder.0.lock().len(),
            1,
            "the replacement was asked for once, and not asked again from the reading before it"
        );
        let row = oi
            .state
            .db
            .call(|db| store::get_chain_row(db, "shop.example.com").unwrap())
            .expect("the revocation recorded where the hostname stands");
        assert_eq!(
            row.row.strategy,
            Strategy::Http01,
            "and it is still passed to the next strategy"
        );
        assert!(
            row.row.open_order_since.is_some(),
            "with the one replacement order the revocation opened"
        );
    }

    /// What Canopy says of a certificate it has revoked.
    fn revoking(oi: &TestOi, cert_id: i64, hostname: &str) -> Entitlements {
        revoking_all(oi, &[(cert_id, hostname)])
    }

    /// What Canopy says of several certificates it has revoked.
    fn revoking_all(oi: &TestOi, held: &[(i64, &str)]) -> Entitlements {
        Entitlements::builder()
            .applications(vec![])
            .certificate_names(vec![])
            .certificates(
                held.iter()
                    .map(|(cert_id, hostname)| {
                        bestool_canopy::schema::HeldCertificate::builder()
                            .key_fingerprint(canopy_key_fingerprint(oi, *cert_id))
                            .key_must_be_replaced(false)
                            .name((*hostname).to_owned())
                            .revoked(true)
                            .usable(false)
                            .build()
                    })
                    .collect(),
            )
            .domains(vec![])
            .may_manage_dns(false)
            .may_manage_tls(true)
            .paused(false)
            .registered_names(vec![])
            .build()
    }

    // spec: TCAN#revocation
    #[test]
    fn a_revocation_stops_the_certificate_at_once_and_budgets_only_its_replacement() {
        let oi = TestOi::new();
        let now = jiff::Timestamp::now().as_second();
        let mut held = Vec::new();
        for i in 0..(MOST_ASKED_PER_TICK + 2) {
            let hostname = format!("h{i:02}.example.com");
            register(
                &oi,
                &format!("app{i}"),
                &script_for("tamanu", &hostname, 443),
            );
            let cert_id = canopy_cert(&oi, &hostname, now - 70 * 86_400, now + 20 * 86_400);
            held.push((cert_id, hostname));
        }
        let held: Vec<(i64, &str)> = held.iter().map(|(i, h)| (*i, h.as_str())).collect();
        let names = revoking_all(&oi, &held);

        let recorder = Recorder::default();
        let managed = managed_in(&oi);
        let replaced = oi.block_on(async {
            let snap = snapshot(&oi.state, &managed).expect("the state can be read");
            let engine = engine(&oi, &recorder);
            let mut budget = Budget::new();
            let replaced =
                replace_condemned(&oi.state, &engine, &managed, &snap, &names, &mut budget).await;
            ask_canopy(&oi.state, &engine, &managed, &snap, &replaced, &mut budget).await;
            replaced
        });

        assert_eq!(
            recorder.0.lock().len(),
            MOST_ASKED_PER_TICK,
            "revocations are not an unbounded phase ahead of the budgeted one"
        );
        assert_eq!(
            replaced.len(),
            MOST_ASKED_PER_TICK + 2,
            "every hostname with a condemned certificate stays out of the ordinary asking"
        );
        let still_active = oi
            .state
            .db
            .call(|db| store::list_active_canopy_certificates(db).unwrap().len());
        assert_eq!(
            still_active, 0,
            "a revoked certificate stops being served whether or not the tick had budget for its replacement"
        );
        for (_, hostname) in &held {
            let row = oi
                .state
                .db
                .call({
                    let hostname = (*hostname).to_owned();
                    move |db| store::get_chain_row(db, &hostname).unwrap()
                })
                .unwrap_or_else(|| panic!("{hostname} records where it stands"));
            assert!(
                row.row.open_order_since.is_some(),
                "{hostname} has a replacement outstanding, which is what a later tick asks for"
            );
        }
    }

    // spec: TCAN#faults
    #[test]
    fn an_install_canopy_plays_no_part_in_does_not_run_the_chain_machinery() {
        let oi = TestOi::with_canopy(
            crate::runtime::canopy::link::testing::FakeCanopy::answering(|_| {
                Err("no Canopy in this test".into())
            }),
            crate::runtime::canopy::link::testing::FakeEnroller::answering([]),
        );
        oi.block_on(oi.state.canopy.import_registration_for_tests(
            crate::runtime::canopy::link::testing::registration("server"),
        ));
        let session = oi.state.canopy.session().unwrap();
        shop(&oi, UNTYPED);
        assert!(
            !canopy_is_in_play(&oi.state),
            "no app declares a type, no policy names Canopy and no fault of its is filed"
        );
        let nothing_held = revoking_all(&oi, &[]);
        assert!(
            oi.block_on(async {
                run(&oi.state, &session, &nothing_held, &mut Budget::new()).await
            })
            .is_none(),
            "so the tick does not read the world to decide nothing"
        );

        // Any one of the three is enough to look.
        oi.call(
            "/tls/policies/set",
            json!({ "hostname": "shop.example.com", "strategy": "canopy" }),
        )
        .unwrap();
        assert!(canopy_is_in_play(&oi.state));
        assert!(
            oi.block_on(async {
                run(&oi.state, &session, &nothing_held, &mut Budget::new()).await
            })
            .is_some(),
            "and it does once Canopy has something to do with the install"
        );
        oi.call(
            "/tls/policies/clear",
            json!({ "hostname": "shop.example.com" }),
        )
        .unwrap();
        assert!(!canopy_is_in_play(&oi.state));

        // A fault of its own left filed is looked at, so it can be cleared.
        oi.block_on(async { sync_all_faults(&oi.state) });
        oi.state.db.call(|db| {
            faults::file_fault(
                db,
                &seedling_protocol::names::AppName::new_unchecked("shop"),
                Some("ingress"),
                Some("shop.example.com:443"),
                None,
                FAULT_KIND,
                "left over",
            )
            .unwrap();
        });
        assert!(canopy_is_in_play(&oi.state));
        oi.block_on(async { sync_all_faults(&oi.state) });
        assert!(active_faults(&oi).is_empty(), "and it is cleared");
    }
}
