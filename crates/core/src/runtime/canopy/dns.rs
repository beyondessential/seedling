//! Hostnames published through Canopy, driven by the report tick.
//!
//! An operator sets the addresses and turns publishing on; each tick after the
//! certificate work, the runtime registers the candidates that are due and
//! withdraws what it holds that is no longer wanted, from what is recorded and
//! within what the tick has left to spend.

pub mod addresses;
pub mod candidates;
pub mod decide;
pub mod relay;
pub mod status;
pub mod store;

use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
    sync::Arc,
};

use seedling_protocol::names::AppName;

use self::{
    candidates::Candidates,
    decide::{Intent, Request},
    relay::{Answer, CanopyNameRelay, NameRelay},
    store::{Answered, NameRecord, Settings},
};
use crate::{
    oi::state::OiState,
    runtime::{
        canopy::{
            budget::Budget,
            link::{self, Session, Standing},
        },
        db::Db,
        faults::{self, FaultKey, FaultMeta, FaultScope},
        tls::site,
    },
};

/// The fault kind for a hostname Canopy keeps answering with errors.
// spec: CDNS#failure-fault
pub const FAULT_KIND: &str = "canopy_dns_failed";

/// How long Canopy gives only errors about a hostname before the fault is
/// filed.
// spec: CDNS#failure-fault
const FAILING_SECS: i64 = 24 * 60 * 60;

/// The apps registered with a current definition, which the registry loads.
fn registered_apps(db: &Db) -> rusqlite::Result<Vec<String>> {
    let mut stmt = db
        .conn
        .prepare("SELECT name FROM registered_apps WHERE current_generation > 0")?;
    stmt.query_map([], |r| r.get(0))?.collect()
}

/// The candidates as the apps and site ingresses stand now.
// spec: CDNS#candidate
pub fn read_candidates(state: &OiState) -> Candidates {
    let registered = match state.db.call(registered_apps) {
        Ok(names) => Some(names),
        Err(e) => {
            tracing::error!(error = %e, "canopy dns: cannot read which apps are registered");
            None
        }
    };
    let sites = match state.db.call(site::list) {
        Ok(sites) => Some(sites),
        Err(e) => {
            tracing::error!(error = %e, "canopy dns: cannot read the site ingresses");
            None
        }
    };
    let registry = state.registry.read();
    candidates::candidates(&registry, registered.as_deref(), sites.as_deref())
}

/// The settings and records, or `None`, logged, when they cannot be read.
// spec: CDNS#withdrawing
fn read_records(state: &OiState) -> Option<(Settings, BTreeMap<String, NameRecord>)> {
    match state
        .db
        .call(|db| Ok::<_, rusqlite::Error>((store::load_settings(db)?, store::load_names(db)?)))
    {
        Ok(read) => Some(read),
        Err(e) => {
            tracing::error!(error = %e, "canopy dns: cannot read the DNS settings or records; no name is registered");
            None
        }
    }
}

/// Run one tick's name registrations, after the certificate work and within
/// what is left of the tick's `budget`.
// spec: CDNS#schedule
pub(crate) async fn run(state: &Arc<OiState>, session: &Session, budget: &mut Budget) {
    run_with(state, &CanopyNameRelay::new(session.clone()), budget).await;
}

pub(crate) async fn run_with<R: NameRelay>(state: &Arc<OiState>, relay: &R, budget: &mut Budget) {
    let Some((settings, names)) = read_records(state) else {
        return;
    };
    let candidates = read_candidates(state);
    let now = jiff::Timestamp::now().as_second();

    // spec: CDNS#schedule
    // Each tick starts after the hostname the last one stopped at, so a few
    // slow hostnames at the front cannot hold the whole budget.
    let ordered: Vec<&str> = {
        let all: BTreeSet<&str> = candidates
            .known
            .keys()
            .chain(names.keys())
            .map(String::as_str)
            .collect();
        let resume = state.canopy.dns_asked_through();
        let (before, from) = all
            .into_iter()
            .partition::<Vec<&str>, _>(|h| resume.as_deref().is_some_and(|r| *h <= r));
        from.into_iter().chain(before).collect()
    };

    let empty = NameRecord::default();
    for hostname in ordered {
        let record = names.get(hostname).unwrap_or(&empty);
        let Some(request) = decide::decide(
            candidates.known.get(hostname),
            candidates.complete,
            record,
            &settings,
            now,
        ) else {
            continue;
        };
        if budget.spent() {
            tracing::debug!(
                asked = budget.asked,
                "canopy dns: the rest of the hostnames are left to the next tick"
            );
            break;
        }
        budget.asked += 1;
        state.canopy.set_dns_asked_through(hostname);
        ask(state, relay, hostname, request).await;
    }

    if candidates.complete {
        let keep: BTreeSet<String> = candidates.known.into_keys().collect();
        if let Err(e) = state.db.call(move |db| store::prune(db, &keep)) {
            tracing::warn!(error = %e, "canopy dns: cannot forget the hostnames nothing is left to say about");
        }
    }
}

/// Make one request about `hostname` and record what came of it.
// spec: CDNS#requests
// spec: CDNS#answers
// spec: CDNS#records
async fn ask<R: NameRelay>(state: &OiState, relay: &R, hostname: &str, request: Request) {
    let registration = relay.registration();
    let (addresses, app_type, withdrawal): (Vec<IpAddr>, Option<String>, bool) = match request {
        Request::Register {
            addresses,
            app_type,
        } => (addresses, app_type, false),
        Request::Withdraw { app_type } => (Vec::new(), app_type, true),
    };

    if !withdrawal {
        // spec: CDNS#records
        // Recorded before it goes out, so a registration Canopy commits and
        // whose answer is lost is still withdrawn later.
        let (host, sent, kind) = (hostname.to_owned(), addresses.clone(), app_type.clone());
        match link::write_if_current(&state.db, registration.clone(), move |db| {
            store::record_sending(db, &host, &sent, kind.as_deref())
        }) {
            None => return,
            Some(Ok(())) => {}
            Some(Err(e)) => {
                tracing::error!(%hostname, error = %e, "canopy dns: cannot record the registration about to be sent; not sending it");
                return;
            }
        }
    }

    let outcome = relay
        .register(hostname, &addresses, app_type.as_deref())
        .await;
    let answered = match relay::classify(&outcome) {
        Answer::Accepted { .. } if withdrawal => Answered::Withdrawn,
        Answer::Accepted { published } => Answered::Registered {
            addresses,
            app_type,
            published,
        },
        // spec: CDNS#answers
        // A refusal files no fault: it is the operator's or Canopy's to act on.
        Answer::Refused { cause, reason } => {
            tracing::info!(%hostname, withdrawal, %reason, "canopy dns: Canopy refused the request");
            Answered::Refused {
                withdrawal,
                ends_accepted: relay::refusal_ends_accepted(&cause, withdrawal),
                reason,
            }
        }
        Answer::Unavailable { reason, contact } => {
            tracing::warn!(%hostname, withdrawal, %reason, "canopy dns: the request had no answer");
            Answered::Unavailable {
                withdrawal,
                reason,
                contact,
            }
        }
    };
    tracing::debug!(%hostname, ?answered, "canopy dns: asked Canopy");

    let now = jiff::Timestamp::now().as_second();
    let host = hostname.to_owned();
    // spec: CDNS#registration-changes
    // Nothing is recorded once the registration the request went out under is
    // discarded, which discarded what was recorded under it.
    if let Some(Err(e)) = link::write_if_current(&state.db, registration, move |db| {
        store::record_answer(db, &host, &answered, now)
    }) {
        tracing::error!(%hostname, error = %e, "canopy dns: cannot record Canopy's answer");
    }
}

/// Bring `canopy_dns_failed` into line with what is recorded.
///
/// Held for a hostname whose requests Canopy has answered only with errors for
/// a day, for as long as a request about it is left to make, against each app
/// that makes it a candidate or `_system` while none does. Nothing moves while
/// the registration, the records or the apps cannot be read.
// spec: CDNS#failure-fault
// spec: FLT#ingress-and-service-faults
pub fn sync_faults(state: &OiState) {
    let enrolled = match state.canopy.standing() {
        Standing::Enrolled(_) => true,
        Standing::NotEnrolled => false,
        Standing::Unreadable(_) => return,
    };
    let Some((settings, names)) = read_records(state) else {
        return;
    };
    let candidates = read_candidates(state);
    if !candidates.complete {
        return;
    }

    let mut desired: BTreeMap<FaultKey, (FaultMeta, String)> = BTreeMap::new();
    for (hostname, record) in &names {
        let Some(failing) = &record.failing else {
            continue;
        };
        if !enrolled || failing.latest - failing.since < FAILING_SECS {
            continue;
        }
        let candidate = candidates.known.get(hostname);
        let left = matches!(
            decide::intent(candidate, true, record, &settings),
            Intent::Publish { .. } | Intent::Withdraw { .. }
        );
        if !left {
            continue;
        }
        let description = format!(
            "Canopy has answered the requests to publish {hostname} only with errors for a day: {}",
            failing.reason
        );
        let apps: Vec<AppName> = match candidate {
            Some(c) if !c.apps.is_empty() => c.apps.keys().cloned().collect(),
            _ => vec![AppName::system()],
        };
        for app in apps {
            desired.insert(
                FaultKey::new(&app, FAULT_KIND, hostname.clone()),
                (FaultMeta::default(), description.clone()),
            );
        }
    }

    let result = state.db.call(move |db| {
        let filed: BTreeSet<FaultKey> =
            faults::list_active_faults_in_scope(db, &FaultScope::Kind(FAULT_KIND.to_owned()))?
                .into_iter()
                .map(|f| FaultKey::new(&f.app, f.kind, f.subject))
                .collect();
        faults::sync_faults(db, &FaultScope::Kind(FAULT_KIND.to_owned()), &desired)?;
        // spec: CDNS#failure-fault
        // The fault carries the latest reason, not the first.
        let mut new = Vec::new();
        for (key, (_, description)) in &desired {
            if filed.contains(key) {
                faults::update_description(db, key, description)?;
            } else {
                new.push(description.clone());
            }
        }
        Ok::<_, rusqlite::Error>(new)
    });
    match result {
        Ok(new) => {
            for description in new {
                tracing::error!("{description}");
            }
        }
        Err(e) => tracing::error!(error = %e, "canopy dns: cannot update the faults"),
    }
}

/// Discard what is recorded under a registration being discarded, keeping the
/// settings. Called inside the deregistration's own write.
// spec: CDNS#registration-changes
pub(crate) fn discard(db: &Db) -> rusqlite::Result<()> {
    store::discard_records(db)?;
    faults::clear_faults_in_scope(db, &FaultScope::Kind(FAULT_KIND.to_owned()))?;
    Ok(())
}

#[cfg(test)]
mod tests;
