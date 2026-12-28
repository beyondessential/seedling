use super::*;

fn db() -> Db {
    Db::open_in_memory().expect("in-memory db")
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

fn ips(list: &[&str]) -> Vec<IpAddr> {
    list.iter().map(|s| s.parse().unwrap()).collect()
}

const HOST: &str = "app.example.com";

#[test]
fn settings_are_off_and_empty_until_changed() {
    let db = db();
    assert_eq!(load_settings(&db).unwrap(), Settings::default());
}

#[test]
fn a_change_is_stored_and_a_repeat_changes_nothing() {
    let db = db();
    let at = Timestamp::from_second(1_000).unwrap();
    let (after, changed) = change_settings(&db, Some(true), Some(&strings(&["203.0.113.7"])), at)
        .unwrap()
        .unwrap();
    assert!(changed);
    assert_eq!(after.updated_at, Some(at));
    assert_eq!(load_settings(&db).unwrap(), after);

    let later = Timestamp::from_second(2_000).unwrap();
    let (same, changed) = change_settings(&db, Some(true), Some(&strings(&["203.0.113.7"])), later)
        .unwrap()
        .unwrap();
    assert!(!changed);
    assert_eq!(same.updated_at, Some(at), "a no-op does not move the time");
}

#[test]
fn publishing_needs_an_address_either_way_round() {
    let db = db();
    let now = Timestamp::from_second(1_000).unwrap();
    assert_eq!(
        change_settings(&db, Some(true), None, now).unwrap(),
        Err(SetRefused::NeedsAddress)
    );
    change_settings(&db, Some(true), Some(&strings(&["203.0.113.7"])), now)
        .unwrap()
        .unwrap();
    assert_eq!(
        change_settings(&db, None, Some(&[]), now).unwrap(),
        Err(SetRefused::NeedsAddress)
    );
    assert!(load_settings(&db).unwrap().enabled);
}

#[test]
fn a_refused_change_changes_nothing() {
    let db = db();
    let now = Timestamp::from_second(1_000).unwrap();
    let refused = change_settings(&db, Some(true), Some(&strings(&["127.0.0.1"])), now).unwrap();
    assert!(matches!(refused, Err(SetRefused::Addresses(_))));
    assert_eq!(load_settings(&db).unwrap(), Settings::default());
}

#[test]
fn a_settings_change_clears_every_wait() {
    let db = db();
    let refused = Answered::Refused {
        withdrawal: false,
        reason: "no".into(),
        ends_accepted: false,
    };
    record_answer(&db, HOST, &refused, 100).unwrap();
    record_answer(&db, "other.example.com", &refused, 100).unwrap();
    assert!(load_names(&db).unwrap().values().all(|r| r.wait.is_some()));

    change_settings(
        &db,
        None,
        Some(&strings(&["203.0.113.7"])),
        Timestamp::now(),
    )
    .unwrap()
    .unwrap();
    assert!(load_names(&db).unwrap().values().all(|r| r.wait.is_none()));
}

#[test]
fn a_sent_registration_counts_as_held_until_answered() {
    let db = db();
    record_sending(&db, HOST, &ips(&["203.0.113.7"]), Some("tamanu")).unwrap();
    let record = &load_names(&db).unwrap()[HOST];
    assert!(record.held());
    assert!(record.accepted.is_none());
    assert_eq!(record.held_type(), Some("tamanu"));

    let unavailable = Answered::Unavailable {
        withdrawal: false,
        reason: "boom".into(),
        contact: false,
    };
    record_answer(&db, HOST, &unavailable, 100).unwrap();
    assert!(
        load_names(&db).unwrap()[HOST].held(),
        "an unread fate stays held"
    );

    record_answer(
        &db,
        HOST,
        &Answered::Registered {
            addresses: ips(&["203.0.113.7"]),
            app_type: Some("tamanu".into()),
            published: false,
        },
        200,
    )
    .unwrap();
    let record = &load_names(&db).unwrap()[HOST];
    assert!(record.sending.is_none());
    assert_eq!(
        record.accepted,
        Some(Accepted {
            addresses: ips(&["203.0.113.7"]),
            app_type: Some("tamanu".into()),
            at: 200,
            published: false,
        })
    );
    assert!(record.failing.is_none());
}

// spec: CDNS#accepted-name
#[test]
fn a_registration_without_a_type_keeps_the_type_the_name_is_held_under() {
    let db = db();
    let answer = |app_type: Option<&str>| Answered::Registered {
        addresses: ips(&["203.0.113.7"]),
        app_type: app_type.map(str::to_owned),
        published: true,
    };
    let held_type = || {
        load_names(&db).unwrap()[HOST]
            .held_type()
            .map(str::to_owned)
    };
    record_answer(&db, HOST, &answer(Some("tamanu")), 100).unwrap();
    record_sending(&db, HOST, &ips(&["203.0.113.7"]), None).unwrap();
    assert_eq!(held_type().as_deref(), Some("tamanu"));
    record_answer(&db, HOST, &answer(None), 200).unwrap();
    assert_eq!(held_type().as_deref(), Some("tamanu"));
}

#[test]
fn a_refusal_sets_a_wait_of_its_kind_and_may_end_the_accepted_name() {
    let db = db();
    record_answer(
        &db,
        HOST,
        &Answered::Registered {
            addresses: ips(&["203.0.113.7"]),
            app_type: None,
            published: true,
        },
        100,
    )
    .unwrap();
    record_answer(
        &db,
        HOST,
        &Answered::Refused {
            withdrawal: true,
            reason: "paused".into(),
            ends_accepted: false,
        },
        200,
    )
    .unwrap();
    let record = &load_names(&db).unwrap()[HOST];
    assert!(record.accepted.is_some());
    assert_eq!(
        record.wait,
        Some(Wait {
            until: 200 + REFUSAL_WAIT_SECS,
            withdrawal: true
        })
    );

    record_answer(
        &db,
        HOST,
        &Answered::Refused {
            withdrawal: false,
            reason: "denied".into(),
            ends_accepted: true,
        },
        300,
    )
    .unwrap();
    let record = &load_names(&db).unwrap()[HOST];
    assert!(record.accepted.is_none());
    assert!(!record.wait.unwrap().withdrawal);
}

#[test]
fn failures_other_than_contact_start_and_extend_the_failure_record() {
    let db = db();
    let failed = |reason: &str, contact| Answered::Unavailable {
        withdrawal: false,
        reason: reason.into(),
        contact,
    };
    record_answer(&db, HOST, &failed("down", true), 50).unwrap();
    assert!(load_names(&db).unwrap()[HOST].failing.is_none());
    record_answer(&db, HOST, &failed("500", false), 100).unwrap();
    record_answer(&db, HOST, &failed("502", false), 300).unwrap();
    record_answer(&db, HOST, &failed("down", true), 400).unwrap();
    assert_eq!(
        load_names(&db).unwrap()[HOST].failing,
        Some(Failing {
            since: 100,
            latest: 300,
            reason: "502".into()
        })
    );
}

#[test]
fn a_retry_clears_one_hostnames_wait() {
    let db = db();
    let refused = Answered::Refused {
        withdrawal: false,
        reason: "no".into(),
        ends_accepted: false,
    };
    record_answer(&db, HOST, &refused, 100).unwrap();
    record_answer(&db, "other.example.com", &refused, 100).unwrap();
    assert!(clear_wait(&db, HOST).unwrap());
    assert!(!clear_wait(&db, HOST).unwrap());
    let names = load_names(&db).unwrap();
    assert!(names[HOST].wait.is_none());
    assert!(names["other.example.com"].wait.is_some());
}

#[test]
fn a_partial_row_is_unreadable_rather_than_empty() {
    let db = db();
    db.conn
        .execute(
            "INSERT INTO canopy_dns_names (hostname, accepted_addresses) VALUES (?1, '[]')",
            [HOST],
        )
        .unwrap();
    assert!(load_names(&db).is_err());
}

#[test]
fn pruning_keeps_held_names_and_those_asked_to_be_kept() {
    let db = db();
    record_sending(&db, "held.example.com", &ips(&["203.0.113.7"]), None).unwrap();
    let refused = Answered::Refused {
        withdrawal: false,
        reason: "no".into(),
        ends_accepted: false,
    };
    record_answer(&db, "kept.example.com", &refused, 100).unwrap();
    record_answer(&db, "gone.example.com", &refused, 100).unwrap();
    prune(&db, &["kept.example.com".to_owned()].into()).unwrap();
    let names: Vec<String> = load_names(&db).unwrap().into_keys().collect();
    assert_eq!(names, ["held.example.com", "kept.example.com"]);
}

#[test]
fn one_hostname_reads_as_it_does_among_all() {
    let db = db();
    record_sending(&db, HOST, &ips(&["203.0.113.7"]), Some("tamanu")).unwrap();
    assert_eq!(
        load_name(&db, HOST).unwrap().as_ref(),
        load_names(&db).unwrap().get(HOST)
    );
    assert_eq!(load_name(&db, "other.example.com").unwrap(), None);
}

#[test]
fn discarding_keeps_the_settings() {
    let db = db();
    change_settings(
        &db,
        Some(true),
        Some(&strings(&["203.0.113.7"])),
        Timestamp::now(),
    )
    .unwrap()
    .unwrap();
    record_sending(&db, HOST, &ips(&["203.0.113.7"]), None).unwrap();
    discard_records(&db).unwrap();
    assert!(load_names(&db).unwrap().is_empty());
    assert!(load_settings(&db).unwrap().enabled);
}
