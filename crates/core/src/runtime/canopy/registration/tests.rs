use secrecy::ExposeSecret as _;

use super::*;
use crate::runtime::{
    canopy::{link::testing::registration, not_enrolled, store},
    tls::{AttemptOutcome, AttemptTrigger, chain},
};

const SERVER: &str = "6f8a2b1c-0000-4000-8000-000000000000";

fn db() -> Db {
    Db::open_in_memory().expect("in-memory db")
}

fn sealed(cipher: &Cipher, server_id: &str) -> (Registration, Sealed) {
    let registration = registration(server_id);
    let sealed = Sealed::new(&registration, cipher, Timestamp::now(), None).unwrap();
    (registration, sealed)
}

fn held(db: &Db, cipher: &Cipher) -> Held {
    match load(db, cipher) {
        Loaded::Enrolled(held) => *held,
        other => panic!("expected a registration, found {other:?}"),
    }
}

fn active_kinds(db: &Db) -> Vec<String> {
    let mut kinds: Vec<String> = faults::list_active_faults(db, None)
        .unwrap()
        .into_iter()
        .map(|f| f.kind)
        .collect();
    kinds.sort();
    kinds
}

/// File `kind`, under each report's subject for the report fault.
fn file(db: &Db, kind: &str) {
    let keys = if kind == REPORT_FAILED {
        ReportKind::ALL.map(ReportKind::fault_key).to_vec()
    } else {
        vec![FaultKey::app_wide(&seedling_app(), kind)]
    };
    for key in keys {
        faults::file_once(db, &key, &FaultMeta::default(), "filed for the test").unwrap();
    }
}

fn outcome(at: &str, error: Option<&str>) -> ReportOutcome {
    ReportOutcome {
        at: at.parse().unwrap(),
        ok: error.is_none(),
        error: error.map(str::to_owned),
    }
}

// spec: CNPY#registration-storage
#[test]
fn nothing_stored_reads_as_not_enrolled() {
    assert!(matches!(
        load(&db(), &Cipher::for_tests()),
        Loaded::NotEnrolled
    ));
}

// spec: CNPY#registration-storage
#[test]
fn a_registration_round_trips_with_its_key_sealed_under_the_secret_key() {
    let db = db();
    let cipher = Cipher::for_tests();
    let (registration, sealed) = sealed(&cipher, SERVER);
    commit_change(&db, Some(&sealed)).unwrap();

    let held = held(&db, &cipher);
    assert_eq!(held.registration_id, sealed.registration_id);
    assert_eq!(held.registration.server_id, SERVER);
    assert_eq!(held.registration.device_id, registration.device_id);
    assert_eq!(held.registration.api_url, registration.api_url);
    assert_eq!(
        held.registration.device_key.expose_secret(),
        registration.device_key.expose_secret()
    );
    assert_eq!(held.registered_at, sealed.registered_at);
    assert_eq!(held.last_contact, None);
    assert_eq!(held.last_reports, LastReports::default());

    let stored: Vec<u8> = db
        .conn
        .query_row(
            "SELECT device_key_ciphertext FROM canopy_registration",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let pem = registration.device_key.expose_secret().as_bytes();
    assert!(
        !stored.windows(pem.len()).any(|w| w == pem),
        "the device key is not stored in the clear"
    );
}

// spec: CNPY#unreadable-registration
#[test]
fn a_key_sealed_under_another_secret_key_is_unreadable_not_absent() {
    let db = db();
    let (_, sealed) = sealed(&Cipher::for_tests(), SERVER);
    commit_change(&db, Some(&sealed)).unwrap();

    let other = Cipher::for_tests_with(&[7; 32]);
    match load(&db, &other) {
        Loaded::Unreadable { cause } => assert!(cause.contains("decrypted"), "{cause}"),
        other => panic!("expected an unreadable registration, found {other:?}"),
    }
}

// spec: CNPY#unreadable-registration
#[test]
fn a_row_that_cannot_be_read_is_unreadable_not_absent() {
    let db = db();
    let cipher = Cipher::for_tests();
    let (_, sealed) = sealed(&cipher, SERVER);
    commit_change(&db, Some(&sealed)).unwrap();
    db.conn
        .execute(
            "UPDATE canopy_registration SET last_contact_at = 'soon'",
            [],
        )
        .unwrap();
    assert!(matches!(load(&db, &cipher), Loaded::Unreadable { .. }));

    db.conn
        .execute(
            "UPDATE canopy_registration SET last_contact_at = NULL, report_ok = 1",
            [],
        )
        .unwrap();
    assert!(
        matches!(load(&db, &cipher), Loaded::Unreadable { .. }),
        "an outcome without its time is not read as no outcome"
    );

    db.conn
        .execute(
            "UPDATE canopy_registration SET report_ok = NULL, host_report_at = '2026-06-01T12:00:00Z'",
            [],
        )
        .unwrap();
    assert!(
        matches!(load(&db, &cipher), Loaded::Unreadable { .. }),
        "a host report outcome without its result is not read as no outcome"
    );

    db.conn
        .execute_batch("DROP TABLE canopy_registration")
        .unwrap();
    assert!(
        matches!(load(&db, &cipher), Loaded::Unreadable { .. }),
        "a failed query is not an empty one"
    );
}

// spec: CNPY#unreachable-fault
// spec: CNR#report-outcome
#[test]
fn contact_and_the_report_outcomes_are_kept_for_their_own_registration_only() {
    let db = db();
    let cipher = Cipher::for_tests();
    let (_, first) = sealed(&cipher, SERVER);
    commit_change(&db, Some(&first)).unwrap();

    let at: Timestamp = "2026-06-01T12:00:00Z".parse().unwrap();
    record_contact(&db, &first.registration_id, at).unwrap();
    let failed = outcome("2026-06-01T12:00:00Z", Some("canopy answered 500"));
    let reported = outcome("2026-06-01T12:00:20Z", None);
    record_report(&db, &first.registration_id, &ReportKind::Seedling, &failed).unwrap();
    record_report(&db, &first.registration_id, &ReportKind::Host, &reported).unwrap();
    let read = held(&db, &cipher);
    assert_eq!(read.last_contact, Some(at));
    assert_eq!(
        read.last_reports,
        LastReports {
            seedling: Some(failed.clone()),
            host: Some(reported.clone()),
            sources: Default::default(),
        },
        "each kind's outcome is read back from storage alone"
    );

    let (_, second) = sealed(&cipher, "7deb2793-0425-427e-8a19-7213946fa9be");
    commit_change(&db, Some(&second)).unwrap();
    record_contact(&db, &first.registration_id, at).unwrap();
    for kind in ReportKind::ALL {
        record_report(&db, &first.registration_id, &kind, &failed).unwrap();
    }
    let read = held(&db, &cipher);
    assert_eq!(
        (read.last_contact, read.last_reports),
        (None, LastReports::default()),
        "a write for a registration that is gone lands nowhere"
    );
}

// spec: CNR#report-outcome
#[test]
fn recording_one_kind_of_report_leaves_the_other_as_it_was() {
    let db = db();
    let cipher = Cipher::for_tests();
    let (_, sealed) = sealed(&cipher, SERVER);
    commit_change(&db, Some(&sealed)).unwrap();

    let host = outcome("2026-06-01T12:00:00Z", Some("canopy answered 500"));
    record_report(&db, &sealed.registration_id, &ReportKind::Host, &host).unwrap();
    let seedling = outcome("2026-06-01T12:01:00Z", None);
    record_report(
        &db,
        &sealed.registration_id,
        &ReportKind::Seedling,
        &seedling,
    )
    .unwrap();
    assert_eq!(held(&db, &cipher).last_reports.host, Some(host));

    let later = outcome("2026-06-01T12:02:00Z", None);
    record_report(&db, &sealed.registration_id, &ReportKind::Host, &later).unwrap();
    assert_eq!(
        held(&db, &cipher).last_reports,
        LastReports {
            seedling: Some(seedling),
            host: Some(later),
            sources: Default::default(),
        }
    );
}

// spec: CNPY#new-registration
#[test]
fn an_enrolment_records_its_answer_as_the_first_contact() {
    let db = db();
    let cipher = Cipher::for_tests();
    let registration = registration(SERVER);
    let at: Timestamp = "2026-06-01T12:00:00Z".parse().unwrap();
    let sealed = Sealed::new(&registration, &cipher, at, Some(at)).unwrap();
    commit_change(&db, Some(&sealed)).unwrap();
    assert_eq!(held(&db, &cipher).last_contact, Some(at));
}

/// Open a Canopy order for `hostname`, as a pending answer would.
fn open_order(db: &Db, hostname: &str) -> i64 {
    let attempt = tls::store::insert_attempt(
        db,
        hostname,
        chain::Strategy::Canopy,
        AttemptTrigger::OnDemand,
    )
    .unwrap();
    tls::store::put_chain_row(
        db,
        hostname,
        &chain::Row {
            identity: chain::Identity::NONE,
            strategy: chain::Strategy::Canopy,
            since: 100,
            open_order_since: Some(100),
            retry_not_before: None,
        },
        None,
    )
    .unwrap();
    attempt
}

// spec: CNPY#deregistration
// spec: CNPY#registration-changes
// spec: TCAN#registration-changes
// spec: TCAN#attempt-log-entries
#[test]
fn a_deregistration_discards_what_was_recorded_under_the_registration() {
    let db = db();
    let cipher = Cipher::for_tests();
    let (_, first) = sealed(&cipher, SERVER);
    commit_change(&db, Some(&first)).unwrap();
    record_contact(&db, &first.registration_id, Timestamp::now()).unwrap();
    for kind in ReportKind::ALL {
        record_report(
            &db,
            &first.registration_id,
            &kind,
            &outcome("2026-06-01T12:00:00Z", None),
        )
        .unwrap();
    }
    file(&db, REPORT_FAILED);
    file(&db, unreachable::FAULT_KIND);
    file(&db, UNREADABLE_FAULT);

    // Canopy state: an open order, a refusal that moved a hostname on, and a
    // rejected signing request, each with its wait; and a key with a
    // certificate.
    let attempt = open_order(&db, "open.example.com");
    let refused = chain::Row {
        identity: chain::Identity {
            cert_id: Some(1),
            not_after: Some(10_000),
        },
        strategy: chain::Strategy::Http01,
        since: 200,
        open_order_since: None,
        retry_not_before: Some(5_000),
    };
    tls::store::put_chain_row(&db, "refused.example.com", &refused, Some("not entitled")).unwrap();
    tls::store::put_chain_row(
        &db,
        "rejected.example.com",
        &chain::Row {
            retry_not_before: Some(5_000),
            ..refused.clone()
        },
        Some("bad csr"),
    )
    .unwrap();
    tls::store::set_csr_rejected(&db, "rejected.example.com").unwrap();

    let key = tls::store::insert_certificate(
        &db,
        tls::store::NewCertificate {
            hostname: "open.example.com",
            requested_hostnames: Some(&["open.example.com"]),
            state: tls::TlsCertState::CsrPending,
            origin: tls::TlsCertOrigin::Canopy,
            cert_pem: None,
            csr_pem: None,
            key_ciphertext: b"sealed key",
            key_type: tls::KeyType::EcdsaP256,
            metadata: tls::store::CertMetadata::default(),
            note: None,
            acme_account_id: None,
            renews: None,
        },
    )
    .unwrap();

    let discarded = commit_change(&db, None).unwrap();
    assert_eq!(
        tls::store::find_canopy_key(&db, "open.example.com")
            .unwrap()
            .map(|c| c.id),
        Some(key),
        "the hostname keeps its Canopy key"
    );
    assert_eq!(
        discarded,
        Some(Discarded {
            server_id: Some(SERVER.to_owned())
        })
    );
    assert!(matches!(load(&db, &cipher), Loaded::NotEnrolled));
    let (_, next) = sealed(&cipher, "7deb2793-0425-427e-8a19-7213946fa9be");
    commit_change(&db, Some(&next)).unwrap();
    assert_eq!(
        held(&db, &cipher).last_reports,
        LastReports::default(),
        "neither report's outcome outlives the registration it was made under"
    );
    commit_change(&db, None).unwrap();
    assert!(
        active_kinds(&db).is_empty(),
        "every fault the change ends is cleared: {:?}",
        active_kinds(&db)
    );

    for row in tls::store::list_chain_rows(&db).unwrap() {
        assert_eq!(row.row.open_order_since, None, "{}", row.hostname);
        assert_eq!(row.row.retry_not_before, None, "{}", row.hostname);
        assert_eq!(row.last_error, None, "{}", row.hostname);
        assert!(!row.csr_rejected, "{}", row.hostname);
    }
    let refused_row = tls::store::get_chain_row(&db, "refused.example.com")
        .unwrap()
        .unwrap();
    assert_eq!(
        (refused_row.row.strategy, refused_row.row.since),
        (chain::Strategy::Http01, 200),
        "the hostname keeps its place in its chain"
    );

    let log = tls::store::list_attempts(&db, Some("open.example.com"), 10).unwrap();
    let entry = log.iter().find(|a| a.id == attempt).unwrap();
    assert_eq!(entry.outcome, AttemptOutcome::Failure);
    assert_eq!(
        entry.error.as_deref(),
        Some(tls::store::REGISTRATION_DISCARDED)
    );
}

// spec: CNPY#registration-changes
#[test]
fn a_change_that_cannot_commit_changes_nothing() {
    let db = db();
    let cipher = Cipher::for_tests();
    let (_, first) = sealed(&cipher, SERVER);
    commit_change(&db, Some(&first)).unwrap();
    file(&db, REPORT_FAILED);
    let attempt = open_order(&db, "open.example.com");

    // The new registration cannot be stored, so the whole change fails.
    db.conn
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE INSERT ON canopy_registration
             BEGIN SELECT RAISE(ABORT, 'refused'); END;",
        )
        .unwrap();
    let (_, second) = sealed(&cipher, "7deb2793-0425-427e-8a19-7213946fa9be");
    assert!(commit_change(&db, Some(&second)).is_err());

    assert_eq!(held(&db, &cipher).registration.server_id, SERVER);
    assert_eq!(
        active_kinds(&db),
        [REPORT_FAILED, REPORT_FAILED],
        "one under each subject"
    );
    let row = tls::store::get_chain_row(&db, "open.example.com")
        .unwrap()
        .unwrap();
    assert!(
        row.row.open_order_since.is_some(),
        "the order is still open"
    );
    let log = tls::store::list_attempts(&db, Some("open.example.com"), 10).unwrap();
    assert_eq!(
        log.iter().find(|a| a.id == attempt).unwrap().outcome,
        AttemptOutcome::Pending
    );
}

// spec: CNPY#new-registration
// spec: TCAN#registration-changes
#[test]
fn a_first_registration_discards_nothing() {
    let db = db();
    let cipher = Cipher::for_tests();
    open_order(&db, "open.example.com");
    let (_, sealed) = sealed(&cipher, SERVER);
    assert_eq!(commit_change(&db, Some(&sealed)).unwrap(), None);
    assert!(
        tls::store::get_chain_row(&db, "open.example.com")
            .unwrap()
            .unwrap()
            .row
            .open_order_since
            .is_some(),
        "nothing was deregistered, so nothing is discarded"
    );
}

// spec: CNPY#not-enrolled-fault
#[test]
fn a_change_brings_the_not_enrolled_faults_into_line() {
    let db = db();
    let cipher = Cipher::for_tests();
    store::sync_app_type(&db, "central", Some("tamanu-central")).unwrap();
    not_enrolled::sync(&db, false).unwrap();
    assert_eq!(active_kinds(&db), [not_enrolled::FAULT_KIND]);

    let (_, sealed) = sealed(&cipher, SERVER);
    commit_change(&db, Some(&sealed)).unwrap();
    assert!(active_kinds(&db).is_empty());

    commit_change(&db, None).unwrap();
    assert_eq!(active_kinds(&db), [not_enrolled::FAULT_KIND]);
}

const REPORT_FAILED: &str = crate::runtime::canopy::REPORT_FAILED_FAULT;
