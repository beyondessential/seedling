use seedling_protocol::names::AppName;

use super::*;
use crate::runtime::canopy::dns::store::{Accepted, Sending, Wait};

const NOW: i64 = 1_000_000;

fn ips(list: &[&str]) -> Vec<IpAddr> {
    list.iter().map(|s| s.parse().unwrap()).collect()
}

fn on(addresses: &[&str]) -> Settings {
    Settings {
        enabled: true,
        addresses: ips(addresses),
        updated_at: None,
    }
}

fn off() -> Settings {
    Settings {
        enabled: false,
        ..on(&["203.0.113.7"])
    }
}

fn typed(types: &[&str]) -> Candidate {
    Candidate {
        apps: types
            .iter()
            .enumerate()
            .map(|(i, t)| (AppName::new_unchecked(format!("app{i}")), (*t).to_owned()))
            .collect(),
        site_ingresses: Default::default(),
    }
}

fn accepted(addresses: &[&str], app_type: Option<&str>, at: i64, published: bool) -> NameRecord {
    NameRecord {
        accepted: Some(Accepted {
            addresses: ips(addresses),
            app_type: app_type.map(str::to_owned),
            at,
            published,
        }),
        ..NameRecord::default()
    }
}

fn register(addresses: &[&str], app_type: Option<&str>) -> Option<Request> {
    Some(Request::Register {
        addresses: ips(addresses),
        app_type: app_type.map(str::to_owned),
    })
}

fn withdraw(app_type: Option<&str>) -> Option<Request> {
    Some(Request::Withdraw {
        app_type: app_type.map(str::to_owned),
    })
}

#[test]
fn a_candidate_not_accepted_is_registered_under_its_shared_type() {
    let c = typed(&["tamanu", "tamanu"]);
    assert_eq!(
        decide(
            Some(&c),
            true,
            &NameRecord::default(),
            &on(&["203.0.113.7"]),
            NOW
        ),
        register(&["203.0.113.7"], Some("tamanu"))
    );
    let mixed = typed(&["tamanu", "tupaia"]);
    assert_eq!(
        decide(
            Some(&mixed),
            true,
            &NameRecord::default(),
            &on(&["203.0.113.7"]),
            NOW
        ),
        register(&["203.0.113.7"], None)
    );
}

#[test]
fn an_accepted_name_at_the_same_addresses_waits_for_its_day() {
    let c = typed(&["tamanu"]);
    let settings = on(&["203.0.113.7", "2001:db8::7"]);
    let fresh = accepted(
        &["2001:db8::7", "203.0.113.7"],
        Some("tamanu"),
        NOW - 60,
        true,
    );
    assert_eq!(decide(Some(&c), true, &fresh, &settings, NOW), None);
    let old = accepted(
        &["203.0.113.7", "2001:db8::7"],
        Some("tamanu"),
        NOW - REREGISTER_SECS,
        true,
    );
    assert!(decide(Some(&c), true, &old, &settings, NOW).is_some());
}

#[test]
fn changed_addresses_register_at_once() {
    let c = typed(&["tamanu"]);
    let record = accepted(&["198.51.100.1"], Some("tamanu"), NOW - 60, true);
    assert_eq!(
        decide(Some(&c), true, &record, &on(&["203.0.113.7"]), NOW),
        register(&["203.0.113.7"], Some("tamanu"))
    );
}

#[test]
fn an_unpublished_name_is_asked_about_hourly() {
    let c = typed(&["tamanu"]);
    let settings = on(&["203.0.113.7"]);
    let recent = accepted(&["203.0.113.7"], Some("tamanu"), NOW - 60, false);
    assert_eq!(decide(Some(&c), true, &recent, &settings, NOW), None);
    let hour = accepted(
        &["203.0.113.7"],
        Some("tamanu"),
        NOW - UNPUBLISHED_RECHECK_SECS,
        false,
    );
    assert!(decide(Some(&c), true, &hour, &settings, NOW).is_some());
}

#[test]
fn a_name_no_longer_a_candidate_is_withdrawn_under_its_type() {
    let record = accepted(&["203.0.113.7"], Some("tamanu"), NOW - 60, true);
    assert_eq!(
        decide(None, true, &record, &on(&["203.0.113.7"]), NOW),
        withdraw(Some("tamanu"))
    );
}

#[test]
fn every_held_name_is_withdrawn_while_publishing_is_off() {
    let c = typed(&["tamanu"]);
    let record = accepted(&["203.0.113.7"], Some("tamanu"), NOW - 60, true);
    assert_eq!(
        decide(Some(&c), true, &record, &off(), NOW),
        withdraw(Some("tamanu"))
    );
    assert_eq!(
        decide(Some(&c), false, &record, &off(), NOW),
        withdraw(Some("tamanu"))
    );
    assert_eq!(
        decide(Some(&c), true, &NameRecord::default(), &off(), NOW),
        None
    );
}

#[test]
fn a_name_whose_answer_was_never_read_is_withdrawn_as_if_accepted() {
    let record = NameRecord {
        sending: Some(Sending {
            addresses: ips(&["203.0.113.7"]),
            app_type: None,
        }),
        ..NameRecord::default()
    };
    assert_eq!(
        decide(None, true, &record, &on(&["203.0.113.7"]), NOW),
        withdraw(None)
    );
}

#[test]
fn nothing_is_withdrawn_while_an_app_cannot_be_read() {
    let record = accepted(&["203.0.113.7"], Some("tamanu"), NOW - 60, true);
    assert_eq!(
        decide(None, false, &record, &on(&["203.0.113.7"]), NOW),
        None
    );
    assert_eq!(
        intent(None, false, &record, &on(&["203.0.113.7"])),
        Intent::Unknown
    );
}

#[test]
fn a_known_candidate_is_still_registered_while_another_app_cannot_be_read() {
    let c = typed(&["tamanu"]);
    assert_eq!(
        decide(
            Some(&c),
            false,
            &NameRecord::default(),
            &on(&["203.0.113.7"]),
            NOW
        ),
        register(&["203.0.113.7"], Some("tamanu"))
    );
}

#[test]
fn a_type_change_withdraws_under_the_old_type_first() {
    let c = typed(&["tupaia"]);
    let record = accepted(&["203.0.113.7"], Some("tamanu"), NOW - 60, true);
    assert_eq!(
        decide(Some(&c), true, &record, &on(&["203.0.113.7"]), NOW),
        withdraw(Some("tamanu"))
    );
    // Once the withdrawal is accepted nothing is held, so it is registered.
    assert_eq!(
        decide(
            Some(&c),
            true,
            &NameRecord::default(),
            &on(&["203.0.113.7"]),
            NOW
        ),
        register(&["203.0.113.7"], Some("tupaia"))
    );
    assert_eq!(
        decide(Some(&c), false, &record, &on(&["203.0.113.7"]), NOW),
        None
    );
}

// spec: CDNS#withdrawing
#[test]
fn a_name_is_not_withdrawn_for_gaining_or_losing_its_type() {
    let settings = on(&["198.51.100.1"]);
    let typed_name = accepted(&["203.0.113.7"], Some("tamanu"), NOW - 60, true);
    assert_eq!(
        decide(Some(&typed(&[])), true, &typed_name, &settings, NOW),
        register(&["198.51.100.1"], None)
    );
    let untyped_name = accepted(&["203.0.113.7"], None, NOW - 60, true);
    assert_eq!(
        decide(
            Some(&typed(&["tamanu"])),
            true,
            &untyped_name,
            &settings,
            NOW
        ),
        register(&["198.51.100.1"], Some("tamanu"))
    );
}

#[test]
fn a_refused_registration_waits_but_never_holds_a_withdrawal() {
    let c = typed(&["tamanu"]);
    let mut record = accepted(&["203.0.113.7"], Some("tamanu"), NOW - 60, true);
    record.wait = Some(Wait {
        until: NOW + 10,
        withdrawal: false,
    });
    let settings = on(&["198.51.100.1"]);
    assert_eq!(decide(Some(&c), true, &record, &settings, NOW), None);
    assert!(decide(Some(&c), true, &record, &settings, NOW + 10).is_some());
    assert_eq!(
        decide(None, true, &record, &settings, NOW),
        withdraw(Some("tamanu"))
    );
}

#[test]
fn a_refused_withdrawal_waits_but_does_not_hold_a_registration() {
    let c = typed(&["tamanu"]);
    let mut record = accepted(&["203.0.113.7"], Some("tamanu"), NOW - 60, true);
    record.wait = Some(Wait {
        until: NOW + 10,
        withdrawal: true,
    });
    let settings = on(&["198.51.100.1"]);
    assert_eq!(decide(None, true, &record, &settings, NOW), None);
    assert_eq!(
        decide(Some(&c), true, &record, &settings, NOW),
        register(&["198.51.100.1"], Some("tamanu"))
    );
}
