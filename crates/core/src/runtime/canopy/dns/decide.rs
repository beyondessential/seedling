//! What to ask Canopy about one hostname, decided from what is recorded.
//!
//! Pure, so the report tick and the operator's status read the same answer.

use std::net::IpAddr;

use super::{
    addresses::same_set,
    candidates::Candidate,
    store::{NameRecord, Settings},
};

/// How long after an accepted registration the runtime registers the name
/// again, so a name Canopy lost is restored.
// spec: CDNS#publishing
pub const REREGISTER_SECS: i64 = 24 * 60 * 60;

/// How long after Canopy answers that it has not yet published a name the
/// runtime asks again.
// spec: CDNS#publishing
pub const UNPUBLISHED_RECHECK_SECS: i64 = 60 * 60;

/// Where a hostname is headed, before any wait or schedule is applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Intent {
    /// To be published under the type the candidate's apps share, if any.
    Publish { app_type: Option<String> },
    /// To be withdrawn under the type it was sent under.
    Withdraw { app_type: Option<String> },
    /// Whether it is a candidate cannot be told, so nothing is to be done.
    Unknown,
    /// Neither a candidate to publish nor anything held to withdraw.
    Idle,
}

/// Where `hostname` is headed.
///
/// `candidate` is the hostname's entry among the candidates, and `complete`
/// whether every app was read, so that its absence means it is no candidate.
// spec: CDNS#publishing
// spec: CDNS#withdrawing
pub fn intent(
    candidate: Option<&Candidate>,
    complete: bool,
    record: &NameRecord,
    settings: &Settings,
) -> Intent {
    let held = record.held();
    let withdraw = || Intent::Withdraw {
        app_type: record.held_type().map(str::to_owned),
    };
    if !settings.enabled {
        // Every name held is withdrawn while publishing is off, whatever
        // declares it, so whether the hostname is a candidate does not bear on
        // it.
        return if held { withdraw() } else { Intent::Idle };
    }
    match candidate {
        Some(candidate) => {
            let app_type = candidate.app_type().map(str::to_owned);
            if held && record.held_type() != app_type.as_deref() {
                // spec: CDNS#withdrawing
                // Released from the application holding it before it is
                // claimed for the next. While an app cannot be read, the type
                // it would add is unknown, so the name is left where it is.
                if !complete {
                    return Intent::Unknown;
                }
                return withdraw();
            }
            Intent::Publish { app_type }
        }
        None if !complete => Intent::Unknown,
        None if held => withdraw(),
        None => Intent::Idle,
    }
}

/// A request to make about a hostname.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Register {
        addresses: Vec<IpAddr>,
        app_type: Option<String>,
    },
    Withdraw {
        app_type: Option<String>,
    },
}

/// Whether a registration of a hostname headed for publishing at `addresses`
/// is due, the waits aside.
// spec: CDNS#publishing
pub fn registration_due(record: &NameRecord, addresses: &[IpAddr], now: i64) -> bool {
    let Some(accepted) = &record.accepted else {
        return true;
    };
    let age = now - accepted.at;
    !same_set(&accepted.addresses, addresses)
        || age >= REREGISTER_SECS
        || (!accepted.published && age >= UNPUBLISHED_RECHECK_SECS)
}

/// The request to make about a hostname now, if any.
// spec: CDNS#publishing
// spec: CDNS#withdrawing
// spec: CDNS#answers
pub fn decide(
    candidate: Option<&Candidate>,
    complete: bool,
    record: &NameRecord,
    settings: &Settings,
    now: i64,
) -> Option<Request> {
    // A wait holds back only requests of the kind that was refused.
    let waiting = |withdrawal: bool| {
        record
            .wait
            .is_some_and(|w| w.withdrawal == withdrawal && now < w.until)
    };
    match intent(candidate, complete, record, settings) {
        Intent::Publish { app_type } => {
            if waiting(false) || !registration_due(record, &settings.addresses, now) {
                return None;
            }
            Some(Request::Register {
                addresses: settings.addresses.clone(),
                app_type,
            })
        }
        Intent::Withdraw { app_type } => (!waiting(true)).then_some(Request::Withdraw { app_type }),
        Intent::Unknown | Intent::Idle => None,
    }
}

#[cfg(test)]
mod tests;
