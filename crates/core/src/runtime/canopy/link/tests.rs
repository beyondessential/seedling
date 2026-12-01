use std::{sync::Arc, time::Instant};

use bestool_canopy::{CanopyClient, CanopyTransport as _};
use secrecy::{ExposeSecret as _, SecretString};
use seedling_protocol::names::AppName;

use super::{
    testing::{EMPTY_STATUS, FakeCanopy, FakeEnroller, registration},
    *,
};
use crate::runtime::{
    canopy::{
        REPORT_FAILED_FAULT, ReportKind, registration::UNREADABLE_FAULT, seedling_app, unreachable,
    },
    db::DbHandle,
    faults::{self, FaultKey, FaultMeta},
};

const SERVER: &str = "6f8a2b1c-0000-4000-8000-000000000000";
const OTHER: &str = "7deb2793-0425-427e-8a19-7213946fa9be";

struct Harness {
    db: DbHandle,
    cipher: Arc<Cipher>,
    canopy: Arc<FakeCanopy>,
    link: CanopyLink,
}

fn harness_with(canopy: Arc<FakeCanopy>, enroller: Arc<FakeEnroller>) -> Harness {
    let db = DbHandle::open_in_memory().unwrap();
    let cipher = Arc::new(Cipher::for_tests());
    let link = CanopyLink::load_with(
        db.clone(),
        Arc::clone(&cipher),
        Instant::now(),
        Arc::clone(&canopy) as _,
        enroller,
    );
    Harness {
        db,
        cipher,
        canopy,
        link,
    }
}

fn harness(enroller: Arc<FakeEnroller>) -> Harness {
    harness_with(
        FakeCanopy::answering(|_| Ok((200, EMPTY_STATUS.as_bytes().to_vec()))),
        enroller,
    )
}

impl Harness {
    /// A second link over the same database, as after a restart.
    fn restarted(&self) -> CanopyLink {
        CanopyLink::load_with(
            self.db.clone(),
            Arc::clone(&self.cipher),
            Instant::now(),
            Arc::clone(&self.canopy) as _,
            FakeEnroller::answering([]),
        )
    }

    fn fault(&self, kind: &'static str) -> bool {
        self.db.call(move |db| {
            faults::list_active_faults(db, None)
                .unwrap()
                .iter()
                .any(|f| f.kind == kind)
        })
    }

    /// File `kind`, under each report's subject for the report fault.
    fn file(&self, kind: &'static str) {
        let keys = if kind == REPORT_FAILED_FAULT {
            ReportKind::ALL.map(ReportKind::fault_key).to_vec()
        } else {
            vec![FaultKey::app_wide(&seedling_app(), kind)]
        };
        self.db.call(move |db| {
            for key in keys {
                faults::file_once(db, &key, &FaultMeta::default(), "filed for the test").unwrap();
            }
        });
    }
}

fn passphrase() -> SecretString {
    SecretString::new("correct horse".into())
}

async fn ping(session: &Session) -> Result<CanopyResponse, Error> {
    session
        .call(
            http::Request::builder()
                .uri("/servers/self")
                .body(bestool_canopy::bytes::Bytes::new())
                .unwrap(),
        )
        .await
}

fn server_of(link: &CanopyLink) -> Option<String> {
    match link.standing() {
        Standing::Enrolled(active) => Some(active.registration().server_id.clone()),
        _ => None,
    }
}

// spec: CNPY#connection
#[tokio::test]
async fn nothing_is_sent_while_not_enrolled() {
    let h = harness(FakeEnroller::answering([]));
    assert!(matches!(h.link.standing(), Standing::NotEnrolled));
    assert_eq!(h.link.session().unwrap_err(), CanopyError::NotEnrolled);
    assert!(h.canopy.seen().is_empty());
    assert_eq!(
        h.canopy.connects.load(std::sync::atomic::Ordering::SeqCst),
        0
    );
}

// spec: CNPY#unreadable-registration
// spec: CNPY#connection
#[tokio::test]
async fn nothing_is_sent_while_the_registration_cannot_be_read() {
    let h = harness(FakeEnroller::answering([Ok(registration(SERVER))]));
    h.link.enrol("ticket", passphrase()).await.unwrap();
    h.db.call(|db| {
        db.conn
            .execute(
                "UPDATE canopy_registration SET device_key_ciphertext = x'00'",
                [],
            )
            .unwrap();
    });

    let restarted = h.restarted();
    assert!(matches!(restarted.standing(), Standing::Unreadable(_)));
    assert!(matches!(restarted.session(), Err(CanopyError::Internal(_))));
    assert!(
        h.fault(UNREADABLE_FAULT),
        "the unreadable registration is faulted"
    );
    assert!(matches!(
        restarted.export().await,
        Err(CanopyError::Internal(_))
    ));
    assert!(h.canopy.seen().is_empty());
}

// spec: CNPY#unreadable-registration
// spec: FLT#reporting-faults
#[tokio::test]
async fn an_unreadable_registration_can_still_be_discarded_and_replaced() {
    let h = harness(FakeEnroller::answering([Ok(registration(SERVER))]));
    h.link.enrol("ticket", passphrase()).await.unwrap();
    h.db.call(|db| {
        db.conn
            .execute(
                "UPDATE canopy_registration SET registered_at = 'garbage'",
                [],
            )
            .unwrap();
    });
    let restarted = h.restarted();
    assert!(matches!(restarted.standing(), Standing::Unreadable(_)));

    assert_eq!(
        restarted.unenrol().await.unwrap().as_deref(),
        Some(SERVER),
        "the discarded server is still named"
    );
    assert!(matches!(restarted.standing(), Standing::NotEnrolled));
    assert!(!h.fault(UNREADABLE_FAULT), "discarding it clears the fault");

    // And a later read of nothing finds nothing, not something unreadable.
    assert!(matches!(h.restarted().standing(), Standing::NotEnrolled));
}

// spec: CNPY#unreadable-registration
#[tokio::test]
async fn a_registration_read_again_once_readable_is_taken_up() {
    let h = harness(FakeEnroller::answering([Ok(registration(SERVER))]));
    h.link.enrol("ticket", passphrase()).await.unwrap();
    let good: String = h.db.call(|db| {
        db.conn
            .query_row("SELECT registered_at FROM canopy_registration", [], |r| {
                r.get(0)
            })
            .unwrap()
    });
    h.db.call(|db| {
        db.conn
            .execute(
                "UPDATE canopy_registration SET registered_at = 'garbage'",
                [],
            )
            .unwrap();
    });
    let restarted = h.restarted();
    assert!(h.fault(UNREADABLE_FAULT));

    h.db.call(move |db| {
        db.conn
            .execute("UPDATE canopy_registration SET registered_at = ?1", [good])
            .unwrap();
    });
    restarted.reload_if_unreadable().await;
    assert_eq!(server_of(&restarted).as_deref(), Some(SERVER));
    assert!(!h.fault(UNREADABLE_FAULT));
}

// spec: CNPY#enrolment
// spec: CNPY#registration-storage
// spec: CNPY#contact
#[tokio::test]
async fn an_enrolment_is_held_durably_with_its_answer_as_first_contact() {
    let h = harness(FakeEnroller::answering([Ok(registration(SERVER))]));
    let before = jiff::Timestamp::now();
    assert_eq!(h.link.enrol("ticket", passphrase()).await.unwrap(), SERVER);

    let restarted = h.restarted();
    let Standing::Enrolled(active) = restarted.standing() else {
        panic!("the enrolment survives a restart");
    };
    assert_eq!(active.registration().server_id, SERVER);
    assert!(active.last_contact().is_some_and(|c| c >= before));
    assert!(active.registered_at() >= before);
    assert!(
        h.canopy.seen().is_empty(),
        "a registration waits on no request"
    );
}

// spec: CNPY#enrolment
// spec: CNPY#deregistration
#[tokio::test]
async fn an_enrolment_over_a_registration_replaces_it_and_cancels_its_requests() {
    let h = harness(FakeEnroller::answering([
        Ok(registration(SERVER)),
        Ok(registration(OTHER)),
    ]));
    h.link.enrol("first", passphrase()).await.unwrap();
    let old = h.link.session().unwrap();

    h.link.enrol("second", passphrase()).await.unwrap();
    assert_eq!(server_of(&h.link).as_deref(), Some(OTHER));
    assert!(
        ping(&old).await.is_err(),
        "a request bound to the old registration does not go out under the new one"
    );
    assert!(ping(&h.link.session().unwrap()).await.is_ok());
}

// spec: CNPY#enrolment
#[tokio::test]
async fn a_refused_or_unreachable_enrolment_leaves_the_registration_as_it_was() {
    let h = harness(FakeEnroller::answering([
        Ok(registration(SERVER)),
        Err(CanopyError::Refused("no".into())),
        Err(CanopyError::Unreachable("down".into())),
        Err(CanopyError::Invalid("bad ticket".into())),
    ]));
    h.link.enrol("first", passphrase()).await.unwrap();
    h.file(REPORT_FAILED_FAULT);
    let session = h.link.session().unwrap();

    for expected in [
        CanopyError::Refused("no".into()),
        CanopyError::Unreachable("down".into()),
        CanopyError::Invalid("bad ticket".into()),
    ] {
        assert_eq!(h.link.enrol("again", passphrase()).await, Err(expected));
        assert_eq!(server_of(&h.link).as_deref(), Some(SERVER));
        assert!(session.active().is_current(), "nothing was cancelled");
        assert!(h.fault(REPORT_FAILED_FAULT), "nothing was discarded");
    }
    assert_eq!(server_of(&h.restarted()).as_deref(), Some(SERVER));
}

// spec: CNPY#enrolment
#[tokio::test(start_paused = true)]
async fn an_exchange_that_runs_past_sixty_seconds_is_canopy_unreachable() {
    let h = harness(FakeEnroller::answering([Ok(registration(SERVER))]));
    h.link.enrol("first", passphrase()).await.unwrap();

    // The enroller has no more answers, so this one never completes.
    let err = h.link.enrol("again", passphrase()).await.unwrap_err();
    assert!(matches!(err, CanopyError::Unreachable(_)), "{err:?}");
    assert_eq!(server_of(&h.link).as_deref(), Some(SERVER));
}

// spec: CNPY#registration-changes
#[tokio::test]
async fn an_unenrolment_queued_behind_an_enrolment_finds_it_enrolled() {
    let h = Arc::new(harness(FakeEnroller::answering([])));
    let turn = h.link.changes.lock().await;

    let enrol_h = Arc::clone(&h);
    let registration = registration(SERVER);
    let enrolling = tokio::spawn(async move {
        let _turn = enrol_h.link.changes.lock().await;
        enrol_h.link.replace(Some((registration, None))).await
    });
    tokio::task::yield_now().await;
    let unenrol_h = Arc::clone(&h);
    let unenrolling = tokio::spawn(async move { unenrol_h.link.unenrol().await });
    tokio::task::yield_now().await;

    drop(turn);
    enrolling.await.unwrap().unwrap();
    assert_eq!(
        unenrolling.await.unwrap().unwrap().as_deref(),
        Some(SERVER),
        "the unenrolment ran after the enrolment it queued behind"
    );
}

// spec: CNPY#deregistration
#[tokio::test]
async fn a_request_in_flight_when_the_host_unenrols_is_cancelled_and_its_answer_ignored() {
    let canopy = FakeCanopy::holding(|_| Ok((200, b"{}".to_vec())));
    let h = Arc::new(harness_with(
        canopy,
        FakeEnroller::answering([Ok(registration(SERVER))]),
    ));
    h.link.enrol("ticket", passphrase()).await.unwrap();
    let session = h.link.session().unwrap();
    let contact_before = session.active().last_contact();

    let in_flight = tokio::spawn({
        let session = session.clone();
        async move { ping(&session).await }
    });
    while h.canopy.seen().is_empty() {
        tokio::task::yield_now().await;
    }

    h.link.unenrol().await.unwrap();
    let answer = in_flight.await.unwrap();
    assert!(answer.is_err(), "the request was cancelled");
    assert_eq!(
        session.active().last_contact(),
        contact_before,
        "no contact is recorded for it"
    );

    // Released now, its answer has nowhere to go.
    h.canopy.release();
    assert!(matches!(h.link.standing(), Standing::NotEnrolled));
}

// spec: CNPY#contact
// spec: CNPY#unreachable-fault
#[tokio::test]
async fn an_error_status_is_contact_and_is_made_durable_by_the_flush() {
    let h = harness_with(
        FakeCanopy::answering(|_| Ok((500, b"{}".to_vec()))),
        FakeEnroller::answering([Ok(registration(SERVER))]),
    );
    h.link
        .import_registration_for_tests(registration(SERVER))
        .await;
    let session = h.link.session().unwrap();
    assert_eq!(session.active().last_contact(), None);

    let client = CanopyClient::new(session.clone());
    let answer: Result<serde_json::Value, _> = client
        .call_json(http::Method::GET, "/servers/self", None::<&()>)
        .await;
    assert_eq!(answer.unwrap_err().status().map(|s| s.as_u16()), Some(500));
    let contact = session.active().last_contact().expect("a 500 is contact");

    assert_eq!(
        h.restarted().quiet().unwrap().last_contact,
        None,
        "not durable until flushed"
    );
    h.link.flush_contact();
    assert_eq!(h.restarted().quiet().unwrap().last_contact, Some(contact));
}

// spec: CNPY#contact
#[tokio::test]
async fn no_answer_is_not_contact() {
    let h = harness_with(
        FakeCanopy::answering(|_| Err("connection refused".into())),
        FakeEnroller::answering([]),
    );
    h.link
        .import_registration_for_tests(registration(SERVER))
        .await;
    let session = h.link.session().unwrap();
    assert!(ping(&session).await.is_err());
    assert_eq!(session.active().last_contact(), None);
}

// spec: CNPY#unenrolment
#[tokio::test]
async fn unenrolling_a_host_that_is_not_enrolled_is_refused() {
    let h = harness(FakeEnroller::answering([]));
    assert_eq!(h.link.unenrol().await, Err(CanopyError::NotEnrolled));
}

// spec: CNPY#unenrolment
// spec: CNPY#deregistration
#[tokio::test]
async fn unenrolling_contacts_no_one_and_discards_the_faults_it_ends() {
    let h = harness(FakeEnroller::answering([Ok(registration(SERVER))]));
    h.link.enrol("ticket", passphrase()).await.unwrap();
    h.file(REPORT_FAILED_FAULT);
    h.file(unreachable::FAULT_KIND);

    assert_eq!(h.link.unenrol().await.unwrap().as_deref(), Some(SERVER));
    assert!(h.canopy.seen().is_empty());
    assert!(!h.fault(REPORT_FAILED_FAULT));
    assert!(!h.fault(unreachable::FAULT_KIND));
    assert!(matches!(h.restarted().standing(), Standing::NotEnrolled));
}

// spec: CNPY#export
// spec: CNPY#import
#[tokio::test]
async fn an_export_imports_on_another_host_and_leaves_this_one_enrolled() {
    let original = registration(SERVER);
    let h = harness(FakeEnroller::answering([Ok(original.clone())]));
    h.link.enrol("ticket", passphrase()).await.unwrap();

    let (server_id, export) = h.link.export().await.unwrap();
    assert_eq!(server_id, SERVER);
    assert!(export.passphrase.len() >= 22, "at least 128 bits of base64");
    assert_eq!(
        server_of(&h.link).as_deref(),
        Some(SERVER),
        "still enrolled"
    );

    let other = harness(FakeEnroller::answering([]));
    let imported = other
        .link
        .import(
            format!("\n  {}  \n", export.export),
            SecretString::new(export.passphrase.into()),
        )
        .await
        .unwrap();
    assert_eq!(imported, SERVER);
    let Standing::Enrolled(active) = other.restarted().standing() else {
        panic!("the import is durable");
    };
    let held = active.registration();
    assert_eq!(held.device_id, original.device_id);
    assert_eq!(held.api_url, original.api_url);
    assert_eq!(
        held.device_key.expose_secret(),
        original.device_key.expose_secret()
    );
    assert_eq!(active.last_contact(), None, "an import contacts no one");
    assert!(other.canopy.seen().is_empty());
}

// spec: CNPY#export
#[tokio::test]
async fn exporting_from_a_host_that_is_not_enrolled_is_refused() {
    let h = harness(FakeEnroller::answering([]));
    assert!(matches!(
        h.link.export().await,
        Err(CanopyError::NotEnrolled)
    ));
}

// spec: CNPY#import
#[tokio::test]
async fn a_refused_import_leaves_the_registration_as_it_was() {
    let h = harness(FakeEnroller::answering([Ok(registration(SERVER))]));
    h.link.enrol("ticket", passphrase()).await.unwrap();
    let err = h
        .link
        .import("not an export".into(), passphrase())
        .await
        .unwrap_err();
    assert!(matches!(err, CanopyError::Invalid(_)), "{err:?}");
    assert_eq!(server_of(&h.link).as_deref(), Some(SERVER));
}

// spec: CNPY#connection
#[tokio::test]
async fn the_transport_is_built_on_the_first_request_and_renewed_when_due() {
    let h = harness(FakeEnroller::answering([Ok(registration(SERVER))]));
    h.link.enrol("ticket", passphrase()).await.unwrap();
    assert_eq!(
        h.canopy.connects.load(std::sync::atomic::Ordering::SeqCst),
        0
    );

    let session = h.link.session().unwrap();
    ping(&session).await.unwrap();
    ping(&session).await.unwrap();
    assert_eq!(
        h.canopy.connects.load(std::sync::atomic::Ordering::SeqCst),
        1
    );

    h.link.renew_if_due().await;
    assert_eq!(
        h.canopy.renewals.load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    *session.active().renewed.lock() = Some(Instant::now() - bestool_canopy::CERT_RENEW_AFTER);
    h.link.renew_if_due().await;
    assert_eq!(
        h.canopy.renewals.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
}

// spec: CNPY#unreachable-fault
#[tokio::test]
async fn the_quiet_period_runs_from_a_registration_made_since_the_start() {
    let h = harness(FakeEnroller::answering([]));
    assert!(
        h.link.quiet().is_none(),
        "nothing is measured while not enrolled"
    );
    h.link
        .import_registration_for_tests(registration(SERVER))
        .await;
    let quiet = h.link.quiet().unwrap();
    assert!(quiet.since_registration.is_some());
    assert!(quiet.last_contact.is_none());

    let restarted = h.restarted().quiet().unwrap();
    assert!(
        restarted.since_registration.is_none(),
        "a registration from before the start is covered by the start"
    );
}

// spec: CNPY#not-enrolled-fault
#[tokio::test]
async fn enrolling_clears_the_not_enrolled_faults_and_unenrolling_files_them() {
    let h = harness(FakeEnroller::answering([Ok(registration(SERVER))]));
    h.db.call(|db| {
        crate::runtime::canopy::store::sync_app_type(db, "central", Some("tamanu-central"))
            .unwrap();
        crate::runtime::canopy::not_enrolled::sync(db, false).unwrap();
    });
    let held = |h: &Harness| {
        h.db.call(|db| {
            faults::list_active_faults(db, Some(&AppName::new_unchecked("central")))
                .unwrap()
                .len()
        })
    };
    assert_eq!(held(&h), 1);

    h.link.enrol("ticket", passphrase()).await.unwrap();
    assert_eq!(held(&h), 0);

    h.link.unenrol().await.unwrap();
    assert_eq!(held(&h), 1);
}

// spec: CNPY#deregistration
#[tokio::test]
async fn a_report_cut_short_by_a_change_records_no_outcome() {
    let h = harness(FakeEnroller::answering([Ok(registration(SERVER))]));
    h.link.enrol("ticket", passphrase()).await.unwrap();
    let session = h.link.session().unwrap();
    let reported = ReportOutcome {
        at: "2026-06-01T12:00:00Z".parse().unwrap(),
        ok: true,
        error: None,
    };
    h.link
        .record_report(&session, ReportKind::Seedling, reported.clone());

    session.active().token().cancel();
    h.link.record_report(
        &session,
        ReportKind::Host,
        ReportOutcome {
            at: "2026-06-01T12:05:00Z".parse().unwrap(),
            ok: false,
            error: Some("the registration was discarded".to_owned()),
        },
    );

    let recorded = LastReports {
        seedling: Some(reported),
        host: None,
    };
    assert_eq!(session.active().last_reports(), recorded);
    let Standing::Enrolled(restarted) = h.restarted().standing() else {
        panic!("the registration is still held");
    };
    assert_eq!(restarted.last_reports(), recorded);
}
