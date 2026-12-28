//! The DNS state as an operator sees it.

use std::{
    collections::BTreeSet,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

use jiff::Timestamp;
use seedling_protocol::canopy::{
    DnsAccepted, DnsAddress, DnsAttempt, DnsName, DnsNameState, DnsOutcome, DnsStatus,
};

use super::{
    addresses::{canonical, same_set},
    candidates::Candidates,
    decide::{self, Intent},
    store::{NameRecord, Outcome, Settings},
};
use crate::runtime::canopy::link::Standing;

/// Whether the host is enrolled, as far as the status is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enrolment {
    Enrolled,
    NotEnrolled,
    Unreadable,
}

impl From<&Standing> for Enrolment {
    fn from(standing: &Standing) -> Self {
        match standing {
            Standing::Enrolled(_) => Self::Enrolled,
            Standing::NotEnrolled => Self::NotEnrolled,
            Standing::Unreadable(_) => Self::Unreadable,
        }
    }
}

/// The host's addresses, as last found, for telling a mismatch.
#[derive(Debug, Clone, Default)]
pub struct HostAddresses {
    pub public_v4: Option<Ipv4Addr>,
    pub public_v6: Option<Ipv6Addr>,
    /// `None` when the local addresses could not be determined.
    pub local: Option<Vec<IpAddr>>,
}

/// Whether `address` is reported as mismatched: the host has a public address
/// in its family, and it is neither that nor one of the host's local
/// addresses, compared canonically. Nothing is reported while the local
/// addresses are unknown.
// spec: CDNS#address-mismatch
pub fn mismatched(address: IpAddr, host: &HostAddresses) -> bool {
    let public = match address {
        IpAddr::V4(_) => host.public_v4.map(IpAddr::V4),
        IpAddr::V6(_) => host.public_v6.map(IpAddr::V6),
    };
    let Some(public) = public else {
        return false;
    };
    let Some(local) = &host.local else {
        return false;
    };
    address != public && !local.iter().any(|l| canonical(*l) == address)
}

fn timestamp(seconds: i64) -> Timestamp {
    Timestamp::from_second(seconds).unwrap_or(Timestamp::UNIX_EPOCH)
}

/// A hostname's state, the first of the table that applies.
// spec: CNPM#dns-status
fn state_of(
    enrolment: Enrolment,
    intent: &Intent,
    record: &NameRecord,
    settings: &Settings,
) -> DnsNameState {
    if enrolment == Enrolment::NotEnrolled || (!settings.enabled && !record.held()) {
        return DnsNameState::Off;
    }
    if let Intent::Withdraw { .. } = intent {
        return DnsNameState::Withdrawing;
    }
    if let Some(last) = record.last.as_ref().filter(|l| !l.withdrawal) {
        match last.outcome {
            Outcome::Refused => return DnsNameState::Refused,
            Outcome::Unavailable => return DnsNameState::Unavailable,
            Outcome::Accepted => {}
        }
    }
    let Some(accepted) = &record.accepted else {
        return DnsNameState::Pending;
    };
    if !same_set(&accepted.addresses, &settings.addresses) {
        return DnsNameState::Pending;
    }
    if accepted.published {
        DnsNameState::Published
    } else {
        DnsNameState::Publishing
    }
}

/// The DNS status from what is recorded and what the apps and site ingresses
/// declare.
// spec: CNPM#dns-status
pub fn build(
    enrolment: Enrolment,
    settings: &Settings,
    records: &std::collections::BTreeMap<String, NameRecord>,
    candidates: &Candidates,
    host: &HostAddresses,
    now: i64,
) -> DnsStatus {
    let hostnames: BTreeSet<&String> = candidates
        .known
        .keys()
        .chain(records.iter().filter(|(_, r)| r.held()).map(|(h, _)| h))
        .collect();
    let empty = NameRecord::default();
    let names = hostnames
        .into_iter()
        .map(|hostname| {
            let record = records.get(hostname).unwrap_or(&empty);
            let candidate = candidates.known.get(hostname);
            let intent = decide::intent(candidate, candidates.complete, record, settings);
            DnsName {
                hostname: hostname.clone(),
                apps: candidate
                    .map(|c| c.apps.keys().map(|a| a.as_str().to_owned()).collect())
                    .unwrap_or_default(),
                site_ingresses: candidate
                    .map(|c| {
                        let names = c.site_ingresses.iter();
                        names.map(|n| n.as_str().to_owned()).collect()
                    })
                    .unwrap_or_default(),
                state: state_of(enrolment, &intent, record, settings),
                held: record.held(),
                accepted: record.accepted.as_ref().map(|a| DnsAccepted {
                    addresses: a.addresses.iter().map(ToString::to_string).collect(),
                    application_type: a.app_type.clone(),
                    at: timestamp(a.at),
                    published: a.published,
                }),
                last_attempt: record.last.as_ref().map(|l| DnsAttempt {
                    at: timestamp(l.at),
                    withdrawal: l.withdrawal,
                    outcome: match l.outcome {
                        Outcome::Accepted => DnsOutcome::Accepted,
                        Outcome::Refused => DnsOutcome::Refused,
                        Outcome::Unavailable => DnsOutcome::Unavailable,
                    },
                    reason: l.reason.clone(),
                }),
                next_attempt: decide::held_back_until(&intent, record, now).map(timestamp),
            }
        })
        .collect();
    DnsStatus {
        enabled: settings.enabled,
        addresses: settings
            .addresses
            .iter()
            .map(|a| DnsAddress {
                address: a.to_string(),
                mismatched: mismatched(*a, host),
            })
            .collect(),
        updated_at: settings.updated_at,
        names,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use seedling_protocol::names::AppName;

    use super::*;
    use crate::runtime::canopy::dns::{
        candidates::Candidate,
        store::{Accepted, Attempt, Sending, Wait},
    };

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn on() -> Settings {
        Settings {
            enabled: true,
            addresses: vec![ip("203.0.113.7")],
            updated_at: None,
        }
    }

    fn candidate(app_type: &str) -> Candidate {
        Candidate {
            apps: [(AppName::new_unchecked("shop"), app_type.to_owned())].into(),
            ..Candidate::default()
        }
    }

    fn accepted(published: bool) -> NameRecord {
        NameRecord {
            accepted: Some(Accepted {
                addresses: vec![ip("203.0.113.7")],
                app_type: Some("tamanu".into()),
                at: 100,
                published,
            }),
            ..NameRecord::default()
        }
    }

    fn state(
        enrolment: Enrolment,
        c: Option<&Candidate>,
        r: &NameRecord,
        s: &Settings,
    ) -> DnsNameState {
        state_of(enrolment, &decide::intent(c, true, r, s), r, s)
    }

    #[test]
    fn the_first_state_that_applies_is_given() {
        use DnsNameState::*;
        let c = candidate("tamanu");
        let e = Enrolment::Enrolled;
        assert_eq!(
            state(Enrolment::NotEnrolled, Some(&c), &accepted(true), &on()),
            Off
        );
        let off = Settings {
            enabled: false,
            ..on()
        };
        assert_eq!(state(e, Some(&c), &NameRecord::default(), &off), Off);
        assert_eq!(state(e, Some(&c), &accepted(true), &off), Withdrawing);
        assert_eq!(state(e, None, &accepted(true), &on()), Withdrawing);
        assert_eq!(
            state(e, Some(&candidate("tupaia")), &accepted(true), &on()),
            Withdrawing
        );
        let mut refused = accepted(true);
        refused.last = Some(Attempt {
            at: 200,
            withdrawal: false,
            outcome: Outcome::Refused,
            reason: Some("no".into()),
        });
        assert_eq!(state(e, Some(&c), &refused, &on()), Refused);
        let mut unavailable = refused.clone();
        unavailable.last.as_mut().unwrap().outcome = Outcome::Unavailable;
        assert_eq!(state(e, Some(&c), &unavailable, &on()), Unavailable);
        assert_eq!(state(e, Some(&c), &NameRecord::default(), &on()), Pending);
        let moved = Settings {
            addresses: vec![ip("198.51.100.1")],
            ..on()
        };
        assert_eq!(state(e, Some(&c), &accepted(true), &moved), Pending);
        assert_eq!(state(e, Some(&c), &accepted(false), &on()), Publishing);
        assert_eq!(state(e, Some(&c), &accepted(true), &on()), Published);
        // While the registration cannot be read, the records still tell.
        assert_eq!(
            state(Enrolment::Unreadable, Some(&c), &accepted(true), &on()),
            Published
        );
    }

    #[test]
    fn a_name_held_only_by_an_unanswered_registration_is_listed() {
        let mut records = BTreeMap::new();
        records.insert(
            "gone.example.com".to_owned(),
            NameRecord {
                sending: Some(Sending {
                    addresses: vec![ip("203.0.113.7")],
                    app_type: None,
                }),
                ..NameRecord::default()
            },
        );
        records.insert("idle.example.com".to_owned(), NameRecord::default());
        let status = build(
            Enrolment::Enrolled,
            &on(),
            &records,
            &Candidates {
                known: BTreeMap::new(),
                complete: true,
            },
            &HostAddresses::default(),
            0,
        );
        let listed: Vec<&str> = status.names.iter().map(|n| n.hostname.as_str()).collect();
        assert_eq!(listed, ["gone.example.com"]);
        assert_eq!(status.names[0].state, DnsNameState::Withdrawing);
        assert!(status.names[0].held);
        assert_eq!(status.names[0].accepted, None);
    }

    // spec: CNPM#dns-status
    #[test]
    fn a_wait_is_given_only_while_it_holds_back_the_next_request() {
        let next = |withdrawal: bool, now: i64| {
            let mut records = BTreeMap::new();
            records.insert(
                "shop.example.com".to_owned(),
                NameRecord {
                    wait: Some(Wait {
                        until: 500,
                        withdrawal,
                    }),
                    ..accepted(true)
                },
            );
            // A candidate of the type it was accepted under: headed for
            // publishing.
            let candidates = Candidates {
                known: [("shop.example.com".to_owned(), candidate("tamanu"))].into(),
                complete: true,
            };
            build(
                Enrolment::Enrolled,
                &on(),
                &records,
                &candidates,
                &HostAddresses::default(),
                now,
            )
            .names[0]
                .next_attempt
        };
        assert_eq!(next(false, 499), Some(timestamp(500)));
        assert_eq!(next(false, 500), None, "the wait has passed");
        assert_eq!(next(true, 499), None, "a withdrawal's wait");
    }

    #[test]
    fn a_mismatch_needs_a_public_address_of_the_family_and_known_local_addresses() {
        let host = HostAddresses {
            public_v4: Some("203.0.113.7".parse().unwrap()),
            public_v6: None,
            local: Some(vec![ip("192.168.1.5")]),
        };
        assert!(!mismatched(ip("203.0.113.7"), &host));
        assert!(mismatched(ip("198.51.100.1"), &host));
        assert!(!mismatched(ip("192.168.1.5"), &host), "a local address");
        let mapped = HostAddresses {
            local: Some(vec![ip("::ffff:192.168.1.5")]),
            ..host.clone()
        };
        assert!(
            !mismatched(ip("192.168.1.5"), &mapped),
            "a local address given IPv4-mapped"
        );
        assert!(
            !mismatched(ip("2001:db8::1"), &host),
            "no public IPv6 address"
        );
        let unknown = HostAddresses {
            local: None,
            ..host
        };
        assert!(!mismatched(ip("198.51.100.1"), &unknown));
    }
}
